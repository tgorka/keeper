use super::*;
use crate::mcp::{context_only, door::Door};
use keeper_files_api::{catalogue::EVIDENCE_OPERATIONS, evidence::Citation};
use keeper_runtime_api::{Effect, Kind, ProposalForm};
use std::fs;

const SERVER: &str = "https://example.test";
const EXEC: &str = "12345678-0000-4000-8000-000000000001";
const REV: &str = "12345678-0000-4000-8000-000000000002";
const KEY: &str = "12345678-0000-4000-8000-000000000003";
const ENTRY: &str = "01J00000000000000000000000";

fn ready() -> Value {
    json!({"status":"ready","target":{"pair":EXEC,"device":KEY,"window":REV,"surface":"atlas"},
        "revision":REV,"items":[{"entry_id":ENTRY,"revision":"7"}],"expires_at_ms":now_ms().expect("clock")+60000})
}

fn intent() -> Value {
    json!({"request_id":KEY,"revision":REV,"entry_id":ENTRY,"expires_at_ms":now_ms().expect("clock")+14000})
}

fn receipt() -> Value {
    json!({"status":"highlighted","target":ready()["target"],"request_id":KEY,"revision":REV,"entry_id":ENTRY})
}

fn packet() -> Value {
    let citation = Citation {
        entry_id: ENTRY.into(),
        revision: "7".into(),
        content_id: format!("sha256:{}", "a".repeat(64)),
        byte_start: 0,
        byte_end: 4,
    };
    let revision = "b".repeat(64);
    json!({"domain":"private","revision":revision,"graph_revision":KEY,"profile":"kce-test-16-v1",
        "complete":true,"omissions":[],"budget":4096,"exact":null,
        "items":[{"title":"Rail","citation":citation,"handle":citation.handle(&revision),"reasons":["lexical"],"excerpt":"rail"}]})
}

fn assembly() -> Value {
    json!({"view_revision":REV,"query":"rail","budget":4096})
}

fn call(name: &'static str, args: Value) -> CallToolRequestParams {
    CallToolRequestParams::new(name).with_arguments(args.as_object().expect("args").clone())
}

type Step = (&'static str, Value, Value);

fn step(name: &'static str, mut input: Value, row: Value) -> Step {
    input["target"] = json!({"server":SERVER,"domain":"private"});
    input["execution_id"] = json!(EXEC);
    (name, input, row)
}

fn check(selected: Value) -> Step {
    step("files.view_selection", json!({"revision":REV}), selected)
}

fn door(script: Vec<Step>) -> (tempfile::TempDir, ContextDoor) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("binding");
    fs::write(
        &path,
        json!({"server":SERVER,"domain":"private","execution_id":EXEC,"surface":"view"})
            .to_string(),
    )
    .expect("binding");
    let mut door = ContextDoor::load(Door::new(dir.path().into()), &path).expect("load");
    door.script = Some(std::sync::Mutex::new(script.into()));
    (dir, door)
}

async fn run(script: Vec<Step>, name: &'static str, args: Value) -> Option<Value> {
    let (_dir, door) = door(script);
    let answer = door.read(call(name, args)).await;
    assert!(door
        .script
        .as_ref()
        .expect("script")
        .lock()
        .expect("lock")
        .is_empty());
    let result = answer?;
    let value = result.structured_content?;
    assert_eq!(
        json!(result.content),
        json!([{"type":"text","text":value.to_string()}])
    );
    let tool = tools()
        .into_iter()
        .find(|tool| tool.name == name)
        .expect("tool");
    assert!(
        jsonschema::is_valid(&json!(tool)["outputSchema"], &value),
        "{value}"
    );
    Some(value)
}

#[test]
fn only_three_tools_and_no_general_discovery_or_local_verb() {
    let tools = tools();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        [SELECT, ASSEMBLE, PRESENT]
    );
    for (index, args) in [json!({}), assembly(), intent()].into_iter().enumerate() {
        let tool = json!(tools[index]);
        assert_eq!(tool["annotations"]["readOnlyHint"], index != 2);
        let schema = &tool["inputSchema"];
        assert!(jsonschema::is_valid(schema, &args), "{schema}");
        for field in [
            "action",
            "window",
            "device",
            "target",
            "execution_id",
            "domain",
            "url",
            "approval",
        ] {
            let mut bad = args.clone();
            bad[field] = json!(KEY);
            assert!(!jsonschema::is_valid(schema, &bad));
        }
    }
    for (id, kind, effect, proposal, input, output) in [
        (
            "files.view_selection",
            Kind::Query,
            Effect::Read,
            ProposalForm::None,
            json!({"revision":null}),
            ready(),
        ),
        (
            "files.view_present",
            Kind::Command,
            Effect::Write,
            ProposalForm::Itself,
            json!({"intent":intent()}),
            receipt(),
        ),
    ] {
        assert!(context_only(id));
        assert!(!crate::compose::linked().iter().any(|spec| spec.id == id));
        let spec = EVIDENCE_OPERATIONS
            .iter()
            .find(|spec| spec.id == id)
            .expect("daemon");
        assert_eq!(
            (spec.kind, spec.effect, spec.proposal),
            (kind, effect, proposal)
        );
        let schema = (spec.input)();
        assert!(jsonschema::is_valid(
            schema.as_value(),
            &step(id, input, Value::Null).1
        ));
        assert!(!jsonschema::is_valid(
            schema.as_value(),
            &step(id, json!({}), Value::Null).1
        ));
        assert!(jsonschema::is_valid((spec.output)().as_value(), &output));
    }
}

#[tokio::test]
async fn malformed_calls_and_other_tools_never_dispatch() {
    let (_dir, door) = door(vec![]);
    for name in [
        "context_search",
        "context_expand",
        "memory_propose",
        "memory_review",
        "call_operation",
        "files.view_present",
    ] {
        assert!(door.read(call(name, intent())).await.is_none());
    }
    for (name, args) in [
        (SELECT, json!({})),
        (ASSEMBLE, assembly()),
        (PRESENT, intent()),
    ] {
        for field in [
            "target",
            "execution_id",
            "action",
            "pair",
            "window",
            "surface",
            "domain",
            "predicate",
        ] {
            let mut bad = args.clone();
            bad[field] = json!(KEY);
            assert!(door.read(call(name, bad)).await.is_none());
        }
    }
    for (field, value) in [
        ("request_id", json!("bad")),
        ("revision", json!("bad")),
        ("entry_id", json!("bad")),
        ("expires_at_ms", json!(now_ms().expect("clock") + 30000)),
    ] {
        let mut bad = intent();
        bad[field] = value;
        assert!(door.read(call(PRESENT, bad)).await.is_none());
    }
    for args in [json!({"revision":null}), json!({"revision":"bad"})] {
        assert!(door.read(call(SELECT, args)).await.is_none());
    }
    for args in [
        json!({"view_revision":REV,"budget":1}),
        json!({"query":"rail","budget":1}),
        json!({"view_revision":REV,"budget":1,"predicate":{"root":ENTRY,"relation":"links","direction":"out"}}),
    ] {
        assert!(door.read(call(ASSEMBLE, args)).await.is_none());
    }
}

#[tokio::test]
async fn selection_rechecks_the_first_revision_and_withholds_replacements() {
    let selected = ready();
    let initial = step(
        "files.view_selection",
        json!({"revision":null}),
        selected.clone(),
    );
    assert_eq!(
        run(
            vec![initial.clone(), check(selected.clone())],
            SELECT,
            json!({})
        )
        .await,
        Some(selected)
    );
    let mut changed = ready();
    changed["revision"] = json!(KEY);
    assert_eq!(
        run(vec![initial, check(changed)], SELECT, json!({})).await,
        Some(json!({"status":"stale"}))
    );
    let closed = json!({"status":"closed"});
    assert_eq!(
        run(vec![check(closed.clone())], SELECT, json!({"revision":REV})).await,
        Some(closed)
    );
}

#[tokio::test]
async fn presentation_requires_selected_entry_and_an_exact_recipient_receipt() {
    let args = intent();
    let send = |row| step("files.view_present", json!({"intent":args}), row);
    // The request can outlast the pairing while both are still live.
    let mut selected = ready();
    selected["expires_at_ms"] = json!(now_ms().expect("clock") + 10000);
    assert_eq!(
        run(
            vec![check(selected), send(receipt())],
            PRESENT,
            args.clone()
        )
        .await,
        Some(receipt())
    );
    let mut bad = receipt();
    bad["target"]["window"] = json!(KEY);
    assert!(run(vec![check(ready()), send(bad)], PRESENT, args.clone())
        .await
        .is_none());
    assert_eq!(
        run(
            vec![check(ready()), send(json!({"status":"declined"}))],
            PRESENT,
            args.clone()
        )
        .await,
        Some(json!({"status":"declined"}))
    );
    let mut empty = ready();
    empty["items"] = json!([]);
    assert_eq!(
        run(vec![check(empty)], PRESENT, args).await,
        Some(json!({"status":"stale"}))
    );
    let mut expired = intent();
    expired["expires_at_ms"] = json!(1);
    assert_eq!(
        run(vec![], PRESENT, expired).await,
        Some(json!({"status":"expired"}))
    );
}

fn assembly_steps(selected: &Value, data: Value, allowed: bool, last: Value) -> Vec<Step> {
    vec![
        check(selected.clone()),
        step(
            "files.context_evidence",
            json!({"request":{"action":"assemble","query":"rail","budget":4096,"limit":5}}),
            data,
        ),
        step(
            "files.context_release",
            json!({"revision":packet()["revision"]}),
            json!({"allowed":allowed}),
        ),
        check(last),
    ]
}

#[tokio::test]
async fn refused_release_reports_only_a_changed_view_or_the_original_refusal() {
    let selected = ready();
    let script = |last| assembly_steps(&selected, packet(), false, last);
    let stale = json!({"status":"stale"});
    let mut replacement = selected.clone();
    replacement["revision"] = json!(KEY);
    for last in [replacement, stale.clone()] {
        assert_eq!(
            run(script(last), ASSEMBLE, assembly()).await,
            Some(stale.clone())
        );
    }
    assert!(run(script(selected.clone()), ASSEMBLE, assembly())
        .await
        .is_none());
}

#[tokio::test]
async fn packet_release_rechecks_selection_after_the_evidence_decision() {
    let selected = ready();
    let script = |last| assembly_steps(&selected, packet(), true, last);
    assert_eq!(
        run(script(selected.clone()), ASSEMBLE, assembly()).await,
        Some(packet())
    );
    for status in ["stale", "closed", "offline", "expired", "declined"] {
        let failure = json!({"status":status});
        assert_eq!(
            run(script(failure.clone()), ASSEMBLE, assembly()).await,
            Some(failure)
        );
    }
    let mut changed = selected.clone();
    changed["items"][0]["revision"] = json!("8");
    assert_eq!(
        run(script(changed.clone()), ASSEMBLE, assembly()).await,
        Some(json!({"status":"stale"}))
    );
    // A citation outside the selection fails before release, but still rechecks the view.
    let mut invalid = assembly_steps(&changed, packet(), true, changed.clone());
    invalid.remove(2);
    assert!(run(invalid, ASSEMBLE, assembly()).await.is_none());
}

#[tokio::test]
async fn view_assembly_releases_only_memories_citing_the_selected_revision() {
    let selected = ready();
    let mut data = packet();
    data["memories"] = json!([{"id":KEY,"kind":"decision","topic":"rail","statement":"Use rail",
        "citation":data["items"][0]["citation"]}]);
    // The memory source need not be a ranked hit. Only selection coverage can reject it here.
    data["items"] = json!([]);
    let script = |row| assembly_steps(&selected, row, true, selected.clone());
    assert_eq!(
        run(script(data.clone()), ASSEMBLE, assembly()).await,
        Some(data.clone())
    );
    for (field, value) in [
        ("revision", "8"),
        ("entry_id", "01J00000000000000000000001"),
    ] {
        let mut outside = data.clone();
        outside["memories"][0]["citation"][field] = json!(value);
        let mut steps = script(outside);
        steps.remove(2); // Refuse before requesting release.
        assert!(run(steps, ASSEMBLE, assembly()).await.is_none());
    }
}

#[tokio::test]
async fn view_assembly_preserves_memory_budget_omissions() {
    let selected = ready();
    let mut data = packet();
    data["items"] = json!([]);
    data["complete"] = json!(false);
    data["omissions"] = json!(["memory_budget"]);
    let steps = assembly_steps(&selected, data.clone(), true, selected.clone());
    assert_eq!(run(steps, ASSEMBLE, assembly()).await, Some(data));
}

#[tokio::test]
async fn only_the_mcp_proposal_reaches_the_paired_recipient() {
    use keeper_files::module::{FilesBinding, FilesModule};
    use keeper_graph::wire_host::{read_record, GraphWireHost, HeldDomain};
    use keeper_runtime::{AppInfo, ClosedHost, Runtime};
    use keeper_runtime_api::{DomainRef, Door as WireDoor, Listener, WirePolicy, WriteMode};
    use keeper_testkit::{
        files::{FilesReplica, FilesServer},
        scripted::Scripted,
    };
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("state");
    let server = FilesServer::new("private");
    server.set_role("person", keeper_accounts_api::Role::Owner);
    let root = server.create_drive("person", "main");
    let content = format!("sha256:{}", "a".repeat(64));
    server.add_object(&content);
    let entry = server.create_file("person", &root, "rail.bin", &content, 4);
    let replica = FilesReplica::new(server, "person", "device", keeper_accounts_api::Role::Owner);
    for unit in keeper_files::units("private", "person", "device") {
        keeper_ports::Replica::subscribe(replica.as_ref(), unit).expect("unit");
    }
    keeper_ports::Replica::subscribe(
        replica.as_ref(),
        keeper_ports::Unit::of(keeper_files::DRIVE_VARIABLE, "private/main"),
    )
    .expect("drive");
    replica.pull();
    let mut selected = ready();
    selected["items"][0]["entry_id"] = json!(&entry);
    let mut want_intent = intent();
    want_intent["entry_id"] = json!(&entry);
    let mut want_receipt = receipt();
    want_receipt["entry_id"] = json!(&entry);
    let mut source = replica.source("private");
    let remote = Arc::new(Scripted::new(replica.clone()));
    source.replica = remote.clone();
    let row = |value: Value| vec![value.as_object().expect("row").clone()];
    remote.set_granted(&["private"]);
    remote.set_rows("SELECT id FROM actors", row(json!({"id":"person"})));
    remote.set_answer("context.view_selection:", row(selected.clone()));
    remote.set_answer("context.view_receipt:", row(want_receipt.clone()));
    let domain = DomainRef::new(SERVER, "private");
    let layout = keeper_files::Layout::under(dir.path());
    let files_source = source.clone();
    let files = FilesModule::new(vec![FilesBinding {
        server: SERVER.into(),
        domain: "private".into(),
        open: Arc::new(move || {
            keeper_files::Files::new(SERVER, files_source.clone(), None, &layout)
                .map_err(|err| err.to_string())
        }),
    }])
    .with_evidence(|_, _, _, _| None);
    let door = files.door(None);
    let files = files.behind(door.clone());
    let host = GraphWireHost::new(
        || WirePolicy {
            domains: vec![DomainRef::new(SERVER, "private")],
            writes: WriteMode::Propose,
            ..WirePolicy::closed(Listener::Daemon)
        },
        vec![HeldDomain { domain, source }],
        |_| Ok(()),
        dir.path().into(),
        Arc::new(|| now_ms().expect("clock") as u64),
    )
    .behind(door);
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
    .expect("runtime");
    let closed = runtime.wire_dispatcher(Arc::new(ClosedHost(Listener::Daemon)));
    let wire = runtime.wire_dispatcher(Arc::new(host));
    let (name, input, _) = step(
        "files.view_present",
        json!({"intent": want_intent}),
        Value::Null,
    );
    let spec = wire.reachable(name).expect("visible");
    assert_eq!(closed.write_as(WireDoor::Mcp, spec), Some("refused"));
    assert_eq!(wire.write_as(WireDoor::Mcp, spec), Some("proposal"));
    assert!(closed
        .call(WireDoor::Mcp, "closed", name, input.clone())
        .await
        .is_err());
    for (id, args) in [
        (name, input.clone()),
        ("files.view_selection", check(selected.clone()).1),
    ] {
        assert!(local.call(id, args.clone()).await.is_err());
        assert!(wire.call(WireDoor::Cli, "cli", id, args).await.is_err());
    }
    let mut malformed = input.clone();
    malformed["intent"]["target"] = selected["target"].clone();
    assert!(wire
        .call(WireDoor::Mcp, "bad", name, malformed)
        .await
        .is_err());
    assert!(remote.remote_calls().is_empty());
    assert_eq!(replica.requests(), 0);
    assert_eq!(
        wire.call(WireDoor::Mcp, "consented", name, input).await,
        Ok(want_receipt)
    );
    assert_eq!(replica.requests(), 1);
    assert!(read_record(dir.path()).is_empty());
}
