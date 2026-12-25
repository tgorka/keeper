use super::*;
use crate::grammar;
use crate::mcp::door::Door;
use keeper_files::module::{FilesBinding, FilesModule};
use keeper_files_api::evidence::Citation;
use keeper_runtime::{AppInfo, ClosedHost, Relayed, Runtime};
use keeper_runtime_api::{
    BoxFuture, Door as WireDoor, Effect, ErrorCode, Kind, Listener, ProposalForm, Reply,
};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_wire::{Dispatch, Hooks, Limits, Server, Stream};
use keeper_wire_api::{DataLock, Detail, OperationEntry};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const ID: &str = "00000000-0000-4000-8000-000000000001";
const SERVER: &str = "https://example.test";

fn proposal() -> Value {
    let citation = Citation {
        entry_id: "01J00000000000000000000000".into(),
        revision: "7".into(),
        content_id: format!("sha256:{}", "c".repeat(64)),
        byte_start: 0,
        byte_end: 4,
    };
    let revision = "a".repeat(64);
    json!({"id":ID, "kind":"preference","topic":"color","statement":"Use blue",
        "citation":citation,"revision":revision,"handle":citation.handle(&revision)})
}

#[test]
fn only_proposal_joins_the_evidence_tools_and_its_input_is_closed() {
    let tools = tools();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        [
            "context_search",
            "context_assemble",
            "context_expand",
            "memory_propose"
        ]
    );
    assert_eq!(evidence::tools().len(), 3);
    let tool = json!(tools[3]);
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    let schema = &tool["inputSchema"];
    let value = proposal();
    assert!(jsonschema::is_valid(schema, &value), "{schema}");
    for key in value.as_object().expect("proposal").keys() {
        let mut bad = value.clone();
        bad.as_object_mut().expect("object").remove(key);
        assert!(!jsonschema::is_valid(schema, &bad));
        assert!(decode::<Proposal>(&bad).is_none());
    }
    for key in [
        "execution_id",
        "target",
        "actor",
        "domain",
        "audience",
        "reviewer",
        "action",
        "destination",
    ] {
        let mut bad = value.clone();
        bad[key] = json!("injected");
        assert!(!jsonschema::is_valid(schema, &bad));
        assert!(decode::<Proposal>(&bad).is_none());
    }
    let mut bad = value;
    bad["citation"]["extra"] = json!(true);
    assert!(!jsonschema::is_valid(schema, &bad));
    assert!(decode::<Proposal>(&bad).is_none());
}

#[derive(Default)]
struct Fixture(AtomicUsize);

impl Dispatch for Fixture {
    fn app_version(&self) -> String {
        "fixture".into()
    }
    fn catalogue_digest(&self) -> String {
        "fixture".into()
    }
    fn kind(&self, _: WireDoor, _: &str) -> Option<Kind> {
        Some(Kind::Command)
    }
    fn describe(&self, _: WireDoor, _: Detail) -> Vec<OperationEntry> {
        vec![]
    }
    fn watch(&self, _: WireDoor, _: &str, _: Value) -> Stream {
        unreachable!()
    }

    fn call(
        &self,
        door: WireDoor,
        _: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        assert_eq!(door, WireDoor::Mcp);
        assert_eq!(operation, "files.memory_propose");
        assert_eq!(
            input,
            json!({"target":{"server":SERVER,"domain":"private"},"execution_id":"bound","proposal":proposal()})
        );
        let answer = match self.0.fetch_add(1, Ordering::SeqCst) {
            0 => json!({"id":ID}),
            1 => json!({"id":"wrong"}),
            _ => json!({"id":ID,"internal":"private"}),
        };
        Box::pin(async move { Ok(answer) })
    }
}

#[tokio::test]
async fn memory_door_binds_authority_and_releases_only_the_expected_id() {
    let dir = tempfile::tempdir().expect("state");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("mode");
    let lock = Arc::new(DataLock::acquire(dir.path(), "memory test").expect("lock"));
    let fixture = Arc::new(Fixture::default());
    let server =
        Server::start(lock, fixture.clone(), Limits::default(), Hooks::default()).expect("serve");
    let path = dir.path().join("binding");
    let load = |surface: &str| {
        fs::write(
            &path,
            json!({"server":SERVER,"domain":"private","execution_id":"bound","surface":surface})
                .to_string(),
        )
        .expect("binding");
        ContextDoor::load(Door::new(dir.path().into()), &path).expect("load")
    };
    let call = |name: &'static str, value: Value| {
        CallToolRequestParams::new(name).with_arguments(value.as_object().expect("object").clone())
    };
    let evidence = load("evidence");
    assert!(evidence.read(call(PROPOSE, proposal())).await.is_none());
    let memory = load("memory");
    for name in [
        "memory_review",
        "memory_inspect",
        "files.memory_review",
        "files.memory_inspect",
        "call_operation",
    ] {
        assert!(memory.read(call(name, proposal())).await.is_none());
    }
    for (key, value) in [
        ("execution_id", json!("other")),
        ("handle", json!("b".repeat(64))),
        ("revision", json!("f".repeat(64))),
        ("statement", json!(" trailing ")),
        ("id", json!("invalid")),
    ] {
        let mut bad = proposal();
        bad[key] = value;
        assert!(memory.read(call(PROPOSE, bad)).await.is_none());
    }
    assert_eq!(fixture.0.load(Ordering::SeqCst), 0);
    let result = memory
        .read(call(PROPOSE, proposal()))
        .await
        .expect("accepted");
    assert_eq!(result.structured_content, Some(json!({"id":ID})));
    assert!(memory.read(call(PROPOSE, proposal())).await.is_none());
    assert!(memory.read(call(PROPOSE, proposal())).await.is_none());
    fs::remove_file(path).expect("revoke");
    assert!(memory.read(call(PROPOSE, proposal())).await.is_none());
    assert_eq!(fixture.0.load(Ordering::SeqCst), 3);
    server.stop().await;
}

#[tokio::test]
async fn reviewer_cli_is_local_only_and_offline_never_succeeds() {
    let dir = tempfile::tempdir().expect("state");
    let replica = FilesReplica::new(
        FilesServer::new("private"),
        "person",
        "device",
        keeper_accounts_api::Role::Owner,
    );
    replica.set_online(false);
    let layout = keeper_files::Layout::under(dir.path());
    let source = replica.source("private");
    let binding = FilesBinding {
        server: SERVER.into(),
        domain: "private".into(),
        open: Arc::new(move || {
            keeper_files::Files::new(SERVER, source.clone(), None, &layout)
                .map_err(|e| e.to_string())
        }),
    };
    let files = FilesModule::new(vec![binding]).with_evidence(|_, _, _, _| None);
    let (runtime, local) = Runtime::build(
        AppInfo {
            version: "fixture".into(),
            build: String::new(),
            snapshot_digest: String::new(),
            module_digests: std::collections::BTreeMap::new(),
            domains: vec![],
            reserved_actions: vec![],
        },
        vec![Arc::new(files)],
    )
    .expect("files module");
    let wire = runtime.wire_dispatcher(Arc::new(ClosedHost(Listener::Daemon)));
    let propose = wire.reachable("files.memory_propose").expect("proposal");
    assert_eq!(
        (propose.kind, propose.effect, propose.proposal),
        (Kind::Command, Effect::Write, ProposalForm::Itself)
    );
    let linked = crate::compose::linked();
    assert!(!linked.iter().any(|s| s.id == propose.id));
    let target = json!({"server":SERVER,"domain":"private"});
    for (id, effect, args) in [
        (
            "files.memory_inspect",
            Effect::Secret,
            json!({"execution_id":"reviewer","id":ID}),
        ),
        (
            "files.memory_review",
            Effect::Decide,
            json!({"execution_id":"reviewer","decision":{
                "id":ID,"request_id":"00000000-0000-4000-8000-000000000002",
                "expected":"e".repeat(64),"action":"approve","statement":null
            }}),
        ),
    ] {
        assert!(wire.reachable(id).is_none());
        let spec = linked.iter().find(|s| s.id == id).expect("standalone verb");
        assert_eq!(spec.effect, effect);
        let verb = grammar::Verb::linked(spec);
        let matches = grammar::verb_command(&verb)
            .try_get_matches_from([verb.word.as_str(), "--input", &args.to_string()])
            .expect("flags");
        let mut input = Value::Object(grammar::input(&verb, &matches).expect("parsed").input);
        assert_eq!(input, args);
        input["target"] = target.clone();
        assert!(jsonschema::is_valid((spec.input)().as_value(), &input));
        for door in [WireDoor::Mcp, WireDoor::Cli, WireDoor::Web] {
            let err = local
                .relayed(Relayed::Wire(door), id, input.clone())
                .await
                .expect_err("wire refused");
            assert_eq!(err.code, ErrorCode::NotFound);
        }
        let mut invalid = input.clone();
        if id == "files.memory_review" {
            invalid["decision"]
                .as_object_mut()
                .expect("decision")
                .remove("statement");
        } else {
            invalid["id"] = json!("not-an-id");
        }
        let before = replica.requests();
        let err = local.call(id, invalid).await.expect_err("invalid request");
        assert_eq!(err.detail, "Context unavailable");
        assert_eq!(replica.requests(), before);
        let err = local.call(id, input).await.expect_err("offline");
        assert_eq!(err.detail, "Context unavailable");
    }
    assert_eq!(replica.requests(), 2);
    let input = json!({"target":target,"execution_id":"producer","proposal":proposal()});
    assert!(jsonschema::is_valid((propose.input)().as_value(), &input));
    for (field, value) in [
        ("/target", json!([SERVER, "private"])),
        ("/execution_id", json!("")),
        ("/proposal/handle", json!("f".repeat(64))),
        ("/proposal/citation/byte_end", json!(0)),
    ] {
        let mut invalid = input.clone();
        *invalid.pointer_mut(field).expect("field") = value;
        let err = local
            .relayed(Relayed::Wire(WireDoor::Mcp), propose.id, invalid)
            .await
            .expect_err("invalid request");
        assert_eq!(err.detail, "Context unavailable");
    }
    assert_eq!(replica.requests(), 2);
    let err = local
        .relayed(Relayed::Wire(WireDoor::Mcp), propose.id, input)
        .await
        .expect_err("offline");
    assert_eq!(err.detail, "Context unavailable");
    assert_eq!(replica.requests(), 3);
}
