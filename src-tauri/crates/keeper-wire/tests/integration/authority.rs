//! 123.4: the wire's rule over a real socket (MA/AD-5; T10, T4), with a recording fixture module.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::common;
use common::authority::{
    call, serve, serve_with_hooks, target, Served, TestHost, ACTOR, INELIGIBLE, LISTED, NOWHERE,
    OTHER_SERVER, SERVER, TTL_MS, UNHELD, UNLISTED,
};
use common::{Gate as OpenGate, Raw};
use keeper_runtime_api::{DomainRef, Door, Listener, OpenProposals, WireHost as _, WriteMode};
use keeper_wire::Hooks;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

const MSG_REFUSE: &str = "this device's wire does not accept changes";
const MSG_GROUP: &str = "a group's domain is only read through this device's wire, never changed";
const MSG_NO_FORM: &str = "this change cannot be made as a proposal";
const MSG_SERVE: &str =
    "keeper-cli serve makes no proposals: they are made where keeper itself listens.";
const MSG_NOT_FOUND: &str = "no such operation, domain or entity";
const MSG_VERIFY: &str = "a verification is a person's decision; it is never made from the wire";
const MSG_OPEN_CAP: &str = "too many open proposals: until you decide a proposal or one expires";
const MSG_BURST: &str = "too many changes this minute; try again shortly";
const MSG_WEB_OFF: &str = "keeper's browser door is off: switch it on in keeper's Settings";

const OPS: [&str; 7] = [
    "fx.app",
    "fx.read",
    "fx.write",
    "fx.propose",
    "fx.plain",
    "fx.decide",
    "fx.secret",
];

#[derive(Debug, PartialEq, Eq)]
enum Expect {
    Ran(&'static str),
    Refused(&'static str),
    NotFound,
}

fn mode_rank(mode: WriteMode) -> u8 {
    match mode {
        WriteMode::Refuse => 0,
        WriteMode::Propose => 1,
        WriteMode::Apply => 2,
    }
}

fn min_mode(a: WriteMode, b: WriteMode) -> WriteMode {
    if mode_rank(a) <= mode_rank(b) {
        a
    } else {
        b
    }
}

fn expected(listener: Listener, mode: WriteMode, door: &str, op: &str, domain: &str) -> Expect {
    let is_listed = domain == LISTED;
    // KD/AD-10: `keeper-cli serve` has no browser door; every Web call is
    // refused before anything is looked up (E04 S1).
    if door == "web" && listener == Listener::Serve {
        return Expect::Refused(MSG_WEB_OFF);
    }
    match op {
        "fx.decide" | "fx.secret" => Expect::NotFound,
        "fx.app" => Expect::Ran("fx.app"),
        "fx.read" => {
            if is_listed {
                Expect::Ran("fx.read")
            } else {
                Expect::NotFound
            }
        }
        "fx.write" | "fx.propose" | "fx.plain" => match listener {
            // `keeperd` answers as the app does (KD/AD-3, E02-REQ-21).
            Listener::App | Listener::Daemon => {
                // The Mcp and Web doors are capped at `propose` (KD/AD-10).
                let cap = if door == "cli" {
                    WriteMode::Apply
                } else {
                    WriteMode::Propose
                };
                match min_mode(mode, cap) {
                    WriteMode::Refuse => Expect::Refused(MSG_REFUSE),
                    WriteMode::Propose => match op {
                        "fx.plain" => Expect::Refused(MSG_NO_FORM),
                        _ if is_listed => Expect::Ran("fx.propose"),
                        _ => Expect::NotFound,
                    },
                    WriteMode::Apply => {
                        if is_listed {
                            match op {
                                "fx.write" => Expect::Ran("fx.write"),
                                "fx.propose" => Expect::Ran("fx.propose"),
                                "fx.plain" => Expect::Ran("fx.plain"),
                                _ => unreachable!("unexpected op {op}"),
                            }
                        } else {
                            Expect::NotFound
                        }
                    }
                }
            }
            Listener::Serve => match mode {
                WriteMode::Refuse => Expect::Refused(MSG_REFUSE),
                WriteMode::Apply => {
                    if !is_listed {
                        return Expect::NotFound;
                    }
                    if door == "mcp" {
                        Expect::Refused(MSG_SERVE)
                    } else {
                        match op {
                            "fx.write" => Expect::Ran("fx.write"),
                            "fx.plain" => Expect::Ran("fx.plain"),
                            "fx.propose" => Expect::Refused(MSG_SERVE),
                            _ => unreachable!("unexpected op {op}"),
                        }
                    }
                }
                WriteMode::Propose => unreachable!("Serve does not run in Propose mode"),
            },
        },
        _ => unreachable!("unexpected op {op}"),
    }
}

fn assert_not_found(frame: &Value) {
    let err = frame.get("error").expect("expected error object");
    assert_eq!(err["code"], "NOT_FOUND", "unexpected frame: {frame}");
    assert_eq!(err["message"], MSG_NOT_FOUND, "unexpected frame: {frame}");
    assert!(
        err.get("field").is_none(),
        "NOT_FOUND must not carry field: {frame}"
    );
}

fn assert_refused(frame: &Value, msg: &str) {
    let err = frame.get("error").expect("expected error object");
    assert_eq!(err["code"], "REFUSED", "unexpected frame: {frame}");
    assert_eq!(err["message"], msg, "unexpected frame: {frame}");
}

fn assert_invalid(frame: &Value, field: &str) {
    let err = frame.get("error").expect("expected error object");
    assert_eq!(err["code"], "INVALID_ARGUMENT", "unexpected frame: {frame}");
    assert_eq!(err["field"], field, "unexpected frame: {frame}");
}

fn assert_expect(frame: &Value, exp: &Expect, ran: &[(String, Value)], before: usize) -> bool {
    match exp {
        Expect::Ran(ran_op) => {
            assert!(
                frame.get("output").is_some(),
                "expected output, got {frame}"
            );
            assert!(frame.get("error").is_none(), "unexpected error: {frame}");
            assert_eq!(ran.len(), before + 1, "expected 1 new entry for {ran_op}");
            assert_eq!(ran[before].0, *ran_op);
            true
        }
        Expect::Refused(msg) => {
            assert_refused(frame, msg);
            assert_eq!(ran.len(), before, "refused call must not run handler");
            false
        }
        Expect::NotFound => {
            assert_not_found(frame);
            assert_eq!(ran.len(), before, "not-found call must not run handler");
            false
        }
    }
}

fn normalize_frame(mut frame: Value, is_ran: bool) -> Value {
    if let Some(obj) = frame.as_object_mut() {
        obj.remove("call_id");
    }
    if !is_ran {
        return frame;
    }
    if let Some(out) = frame.get_mut("output").and_then(Value::as_object_mut) {
        for key in ["input", "outcome"] {
            if let Some(sub) = out.get_mut(key).and_then(Value::as_object_mut) {
                sub.remove("proposal_id");
                sub.remove("expires_at_ms");
            }
        }
    }
    frame
}

fn op_id(entry: &Value) -> &str {
    entry
        .get("id")
        .or_else(|| entry.get("operation"))
        .or_else(|| entry.get("name"))
        .and_then(Value::as_str)
        .expect("operation entry has id")
}

fn find_op<'a>(ops: &'a [Value], name: &str) -> &'a Value {
    ops.iter()
        .find(|entry| op_id(entry) == name)
        .unwrap_or_else(|| panic!("missing operation {name} in describe output"))
}

fn assert_common_describe(ops: &[Value]) {
    assert!(!ops
        .iter()
        .any(|e| matches!(op_id(e), "fx.decide" | "fx.secret")));
    for read_op in ["fx.app", "fx.read"] {
        let entry = find_op(ops, read_op);
        assert!(
            matches!(entry.get("write_as"), None | Some(Value::Null)),
            "{read_op} must not have write_as: {entry}"
        );
    }
}

macro_rules! run_matrix {
    ($served:expr, $client:expr, $listener:expr, $mode:expr, $domains:expr) => {{
        let mut frames = Vec::new();
        for door in ["cli", "mcp", "web"] {
            for op in OPS {
                for domain in $domains {
                    let input = if op == "fx.app" {
                        json!({})
                    } else {
                        json!({"target": target(SERVER, domain), "note": "x"})
                    };
                    let before = $served.recorder.ran().len();
                    let frame = call(&mut $client, door, op, input).await;
                    let exp = expected($listener, $mode, door, op, domain);
                    let is_ran = assert_expect(&frame, &exp, &$served.recorder.ran(), before);
                    frames.push(normalize_frame(frame, is_ran));
                }
            }
        }
        frames
    }};
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_matrix_answers_from_the_rules_table() {
    let domains = [LISTED, UNLISTED, NOWHERE];
    let configs = [
        (Listener::App, WriteMode::Refuse),
        (Listener::App, WriteMode::Propose),
        (Listener::App, WriteMode::Apply),
        (Listener::Serve, WriteMode::Refuse),
        (Listener::Serve, WriteMode::Apply),
    ];

    for (listener, mode) in configs {
        let served_sock = serve(TestHost::new(listener, mode));
        let mut sock = served_sock.raw().await;
        let sock_frames = run_matrix!(served_sock, sock, listener, mode, domains);

        let served_dup = serve(TestHost::new(listener, mode));
        let mut dup = served_dup.duplex().await;
        let dup_frames = run_matrix!(served_dup, dup, listener, mode, domains);

        assert_eq!(sock_frames.len(), dup_frames.len());
        for (i, (s, d)) in sock_frames.iter().zip(dup_frames.iter()).enumerate() {
            assert_eq!(
                s, d,
                "socket/duplex mismatch at {i} for ({listener:?}, {mode:?})"
            );
        }
    }
}

/// E02-REQ-21, E02-REQ-12: `keeperd`'s listener (`Listener::Daemon`)
/// under `mode`: every row answers the app's column, over the socket and in
/// memory alike, and the frames equal the app's own byte for byte.
async fn the_daemon_row(mode: WriteMode) {
    let domains = [LISTED, UNLISTED, NOWHERE];
    let daemon = serve(TestHost::new(Listener::Daemon, mode));
    let mut sock = daemon.raw().await;
    let daemon_frames = run_matrix!(daemon, sock, Listener::Daemon, mode, domains);
    let daemon_dup = serve(TestHost::new(Listener::Daemon, mode));
    let mut dup = daemon_dup.duplex().await;
    let dup_frames = run_matrix!(daemon_dup, dup, Listener::Daemon, mode, domains);
    assert_eq!(
        daemon_frames, dup_frames,
        "socket/duplex mismatch ({mode:?})"
    );
    let app = serve(TestHost::new(Listener::App, mode));
    let mut raw = app.raw().await;
    let app_frames = run_matrix!(app, raw, Listener::App, mode, domains);
    assert_eq!(
        daemon_frames, app_frames,
        "Daemon differs from App ({mode:?})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_listener_answers_the_apps_column_under_refuse() {
    the_daemon_row(WriteMode::Refuse).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_listener_answers_the_apps_column_under_propose() {
    the_daemon_row(WriteMode::Propose).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_listener_answers_the_apps_column_under_apply() {
    the_daemon_row(WriteMode::Apply).await;
}

/// E02-REQ-21: `describe` on `keeperd`'s listener lists what the app's
/// does, with the same `write_as`, on every door; no `decide` or `secret`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_on_the_daemon_listener_is_the_apps() {
    for mode in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
        for door in ["cli", "mcp", "web"] {
            let mut lists = Vec::new();
            for listener in [Listener::Daemon, Listener::App] {
                let served = serve(TestHost::new(listener, mode));
                let mut raw = served.raw().await;
                let id = common::id();
                raw.send(&json!({"type": "describe", "call_id": id, "door": door}))
                    .await;
                let frame = raw.terminal(&id, &mut Vec::new()).await;
                let ops = frame["output"]["operations"]
                    .as_array()
                    .expect("operations array")
                    .clone();
                assert_common_describe(&ops);
                lists.push(ops);
            }
            assert_eq!(lists[0], lists[1], "describe differs ({mode:?}, {door})");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn not_found_is_byte_identical_for_every_unreachable_domain() {
    let served = serve(TestHost::new(Listener::App, WriteMode::Apply));
    let mut raw = served.raw().await;
    let unreachable = [
        target(SERVER, UNLISTED),
        target(SERVER, UNHELD),
        target(SERVER, NOWHERE),
        target(SERVER, INELIGIBLE),
        target(OTHER_SERVER, LISTED),
    ];

    let mut reference_error: Option<Value> = None;
    for op in ["fx.read", "fx.write", "fx.propose", "fx.plain"] {
        let cid = common::id();
        let mut reference_wire: Option<String> = None;
        for dom in &unreachable {
            raw.send(&json!({
                "type": "call",
                "call_id": cid,
                "operation": op,
                "door": "cli",
                "input": {"target": dom}
            }))
            .await;
            let frame = raw.terminal(&cid, &mut Vec::new()).await;
            assert_not_found(&frame);
            let wire = serde_json::to_string(&frame).unwrap();
            match &reference_wire {
                Some(prev) => assert_eq!(&wire, prev, "not byte-identical for {op} on {dom}"),
                None => reference_wire = Some(wire),
            }
            match &reference_error {
                Some(prev) => assert_eq!(&frame["error"], prev),
                None => reference_error = Some(frame["error"].clone()),
            }
        }
    }

    let expected_error = reference_error.expect("at least one NOT_FOUND error");
    let nope = call(
        &mut raw,
        "cli",
        "fx.nope",
        json!({"target": target(SERVER, LISTED)}),
    )
    .await;
    assert_eq!(nope["error"], expected_error);

    let decide = call(
        &mut raw,
        "cli",
        "fx.decide",
        json!({"target": target(SERVER, LISTED)}),
    )
    .await;
    assert_eq!(decide["error"], expected_error);
    assert!(served.recorder.ran().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_domains_lists_the_visible_set_only() {
    let host = TestHost::new(Listener::App, WriteMode::Refuse);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;

    let frame = call(&mut raw, "cli", "app.domains", json!({})).await;
    assert_eq!(
        frame["output"]["domains"],
        json!([{"server": SERVER, "domain": LISTED}])
    );

    host.set_listed(vec![DomainRef::new(OTHER_SERVER, LISTED)]);
    let frame = call(&mut raw, "cli", "app.domains", json!({})).await;
    assert_eq!(
        frame["output"]["domains"],
        json!([{"server": OTHER_SERVER, "domain": LISTED}])
    );

    let nf = call(
        &mut raw,
        "cli",
        "fx.read",
        json!({"target": target(SERVER, LISTED)}),
    )
    .await;
    assert_not_found(&nf);

    let before = served.recorder.ran().len();
    let ok = call(
        &mut raw,
        "cli",
        "fx.read",
        json!({"target": target(OTHER_SERVER, LISTED)}),
    )
    .await;
    assert!(ok.get("output").is_some(), "expected output: {ok}");
    assert_eq!(served.recorder.ran().len(), before + 1);
    assert_eq!(served.recorder.ran()[before].0, "fx.read");

    host.ineligible
        .lock()
        .unwrap()
        .insert(DomainRef::new(OTHER_SERVER, LISTED));
    let frame = call(&mut raw, "cli", "app.domains", json!({})).await;
    assert_eq!(frame["output"]["domains"], json!([]));

    let nf_after = call(
        &mut raw,
        "cli",
        "fx.read",
        json!({"target": target(OTHER_SERVER, LISTED)}),
    )
    .await;
    assert_not_found(&nf_after);
    assert_eq!(served.recorder.ran().len(), before + 1);
}

/// D-52: a listed group's domain is read through every door and changed
/// through none, whatever the write mode, on every listener; nothing runs and
/// nothing is proposed. The person's own domain keeps its write mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listed_groups_domain_is_read_and_never_changed() {
    let group = DomainRef::new(SERVER, UNLISTED);
    for listener in [Listener::App, Listener::Daemon, Listener::Serve] {
        for writes in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
            let host = TestHost::new(listener, writes);
            host.groups.lock().unwrap().insert(group.clone());
            host.policy.lock().unwrap().group_domains = vec![group.clone()];
            let served = serve(Arc::clone(&host));
            let mut raw = served.raw().await;

            let frame = call(&mut raw, "mcp", "app.domains", json!({})).await;
            assert_eq!(
                frame["output"]["domains"],
                json!([{"server": SERVER, "domain": LISTED}, {"server": SERVER, "domain": UNLISTED}])
            );
            for door in ["cli", "mcp"] {
                let input = json!({"target": target(SERVER, UNLISTED)});
                let read = call(&mut raw, door, "fx.read", input.clone()).await;
                assert!(read.get("output").is_some(), "{door}: {read}");
                let ran = served.recorder.ran().len();
                for op in ["fx.write", "fx.propose", "fx.plain"] {
                    let frame = call(&mut raw, door, op, input.clone()).await;
                    let error = &frame["error"];
                    assert_eq!(
                        error["code"], "REFUSED",
                        "{listener:?} {writes:?} {door} {op}"
                    );
                    // Read-only is said where a change would else be made.
                    if writes == WriteMode::Apply && door == "cli" {
                        assert_eq!(error["message"], MSG_GROUP, "{listener:?} {op}");
                    }
                }
                assert_eq!(served.recorder.ran().len(), ran, "nothing ran");
            }
            assert!(host.proposals.lock().unwrap().is_empty());

            if writes == WriteMode::Apply {
                let own = json!({"target": target(SERVER, LISTED)});
                let frame = call(&mut raw, "cli", "fx.write", own).await;
                assert!(frame.get("output").is_some(), "{frame}");
            }
        }
    }
}

/// D-52: neither list stands in for the other. A group's domain in the
/// person's own list, the person's own in the groups' list, and a listed
/// group's that stopped being one are all an unknown domain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_domain_is_reached_only_through_the_list_of_its_kind() {
    let group = DomainRef::new(SERVER, UNLISTED);
    let own = DomainRef::new(SERVER, LISTED);
    let host = TestHost::new(Listener::App, WriteMode::Apply);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;
    host.groups.lock().unwrap().insert(group.clone());

    host.set_listed(vec![group.clone()]);
    host.policy.lock().unwrap().group_domains = vec![own];
    for domain in [UNLISTED, LISTED] {
        let input = json!({"target": target(SERVER, domain)});
        assert_not_found(&call(&mut raw, "cli", "fx.read", input).await);
    }

    host.policy.lock().unwrap().group_domains = vec![group.clone()];
    host.set_listed(Vec::new());
    let input = json!({"target": target(SERVER, UNLISTED)});
    let read = call(&mut raw, "cli", "fx.read", input.clone()).await;
    assert!(read.get("output").is_some(), "{read}");
    host.groups.lock().unwrap().remove(&group);
    assert_not_found(&call(&mut raw, "cli", "fx.read", input).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forbidden_fields_are_invalid_in_every_mode() {
    let listed = target(SERVER, LISTED);
    let forbidden_propose = [
        ("reviewers", json!(["bob"]), "/reviewers"),
        ("expires_at_ms", json!(5), "/expires_at_ms"),
        ("proposal_id", json!("x"), "/proposal_id"),
        ("base_revision", json!("1"), "/base_revision"),
    ];

    for mode in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
        let served = serve(TestHost::new(Listener::App, mode));
        let mut raw = served.raw().await;

        let frame = call(
            &mut raw,
            "cli",
            "fx.write",
            json!({"target": listed, "forbidden": 1}),
        )
        .await;
        assert_invalid(&frame, "/forbidden");

        for (key, val, ptr) in &forbidden_propose {
            let mut input = json!({"target": listed, "change": {}});
            input
                .as_object_mut()
                .unwrap()
                .insert((*key).to_owned(), val.clone());
            let frame = call(&mut raw, "cli", "fx.propose", input).await;
            assert_invalid(&frame, ptr);
        }

        assert!(served.recorder.ran().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wire_proposal_carries_only_the_fixed_fields() {
    let host = TestHost::new(Listener::App, WriteMode::Propose);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;
    let listed = target(SERVER, LISTED);

    let now = host.clock.load(Ordering::SeqCst);
    let frame = call(
        &mut raw,
        "cli",
        "fx.write",
        json!({"target": listed, "a": 1}),
    )
    .await;
    assert!(frame.get("output").is_some(), "expected output: {frame}");

    let ran = served.recorder.ran();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].0, "fx.propose");
    let input = &ran[0].1;
    assert_eq!(input["reviewers"], json!([ACTOR]));
    assert!(input["base_revision"].is_null());
    assert_eq!(input["expires_at_ms"], json!(now + TTL_MS));
    let pid = input["proposal_id"].as_str().expect("proposal_id string");
    assert_eq!(pid.len(), 26);
    assert_eq!(input["change"], json!({"a": 1}));

    {
        let proposals = host.proposals.lock().unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].0, "fx.write");
        assert!(!proposals[0].3);
    }

    host.set_writes(WriteMode::Apply);
    let frame = call(
        &mut raw,
        "cli",
        "fx.write",
        json!({"target": listed, "gate": "propose_only", "a": 2}),
    )
    .await;
    assert!(frame.get("output").is_some(), "expected output: {frame}");
    let ran = served.recorder.ran();
    assert_eq!(ran.len(), 2);
    assert_eq!(ran[1].0, "fx.propose");
    {
        let proposals = host.proposals.lock().unwrap();
        assert_eq!(proposals.len(), 2);
        assert_eq!(proposals[1].0, "fx.write");
        assert!(proposals[1].3);
    }

    for mode in [WriteMode::Propose, WriteMode::Apply] {
        host.set_writes(mode);
        let before = served.recorder.ran().len();
        let frame = call(
            &mut raw,
            "cli",
            "fx.write",
            json!({"target": listed, "gate": "refuse"}),
        )
        .await;
        assert_refused(&frame, MSG_VERIFY);
        assert_eq!(served.recorder.ran().len(), before);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_proposals_and_the_burst_are_bounded() {
    let listed = target(SERVER, LISTED);
    let host = TestHost::new(Listener::App, WriteMode::Propose);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;

    *host.open.lock().unwrap() = OpenProposals {
        count: 20,
        bytes: 0,
    };
    let frame = call(&mut raw, "cli", "fx.write", json!({"target": listed})).await;
    assert_eq!(frame["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(frame["error"]["message"], MSG_OPEN_CAP);
    assert_eq!(frame["error"]["retryable"], json!(true));
    assert!(served.recorder.ran().is_empty());

    *host.open.lock().unwrap() = OpenProposals {
        count: 19,
        bytes: 0,
    };
    let frame = call(&mut raw, "cli", "fx.write", json!({"target": listed})).await;
    assert!(frame.get("output").is_some(), "expected output: {frame}");
    assert_eq!(served.recorder.ran().len(), 1);

    *host.open.lock().unwrap() = OpenProposals {
        count: 0,
        bytes: 4 * 1024 * 1024,
    };
    let frame = call(&mut raw, "cli", "fx.write", json!({"target": listed})).await;
    assert_eq!(frame["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(frame["error"]["message"], MSG_OPEN_CAP);
    assert_eq!(frame["error"]["retryable"], json!(true));
    assert_eq!(served.recorder.ran().len(), 1);

    *host.open.lock().unwrap() = OpenProposals { count: 0, bytes: 0 };
    let frame = call(&mut raw, "cli", "fx.write", json!({"target": listed})).await;
    assert!(frame.get("output").is_some(), "expected output: {frame}");
    assert_eq!(served.recorder.ran().len(), 2);

    let burst_host = TestHost::new(Listener::App, WriteMode::Apply);
    let burst_served = serve(Arc::clone(&burst_host));
    let mut burst_raw = burst_served.raw().await;

    for i in 0..10 {
        let frame = call(
            &mut burst_raw,
            "cli",
            "fx.write",
            json!({"target": listed, "n": i}),
        )
        .await;
        assert!(frame.get("output").is_some(), "call {i} failed: {frame}");
    }
    assert_eq!(burst_served.recorder.ran().len(), 10);

    let eleventh = call(
        &mut burst_raw,
        "cli",
        "fx.write",
        json!({"target": listed, "n": 10}),
    )
    .await;
    assert_eq!(eleventh["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(eleventh["error"]["message"], MSG_BURST);
    assert_eq!(burst_served.recorder.ran().len(), 10);

    burst_host.advance(60_000);
    let twelfth = call(
        &mut burst_raw,
        "cli",
        "fx.write",
        json!({"target": listed, "n": 11}),
    )
    .await;
    assert!(
        twelfth.get("output").is_some(),
        "post-advance failed: {twelfth}"
    );
    assert_eq!(burst_served.recorder.ran().len(), 11);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_never_proposes() {
    let listed = target(SERVER, LISTED);
    let host = TestHost::new(Listener::Serve, WriteMode::Apply);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;

    let frame = call(
        &mut raw,
        "cli",
        "fx.write",
        json!({"target": listed, "gate": "propose_only"}),
    )
    .await;
    assert_refused(&frame, MSG_SERVE);
    assert!(served.recorder.ran().is_empty());

    let cli_refuse = call(
        &mut raw,
        "cli",
        "fx.write",
        json!({"target": listed, "gate": "refuse"}),
    )
    .await;
    assert_refused(&cli_refuse, MSG_VERIFY);

    let mcp_refuse = call(
        &mut raw,
        "mcp",
        "fx.write",
        json!({"target": listed, "gate": "refuse"}),
    )
    .await;
    assert_refused(&mcp_refuse, MSG_VERIFY);
    assert!(served.recorder.ran().is_empty());

    host.set_writes(WriteMode::Refuse);
    for door in ["cli", "mcp"] {
        let frame = call(&mut raw, door, "fx.write", json!({"target": listed})).await;
        assert_refused(&frame, MSG_REFUSE);
    }
    assert!(served.recorder.ran().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_says_how_each_write_lands() {
    let app_propose = serve(TestHost::new(Listener::App, WriteMode::Propose));
    let mut raw = app_propose.raw().await;
    let id = common::id();
    raw.send(&json!({"type": "describe", "call_id": id, "door": "mcp"}))
        .await;
    let frame = raw.terminal(&id, &mut Vec::new()).await;
    let ops = frame["output"]["operations"]
        .as_array()
        .expect("operations array");
    assert_common_describe(ops);
    assert_eq!(find_op(ops, "fx.write")["write_as"], "proposal");
    assert_eq!(find_op(ops, "fx.plain")["write_as"], "refused");

    let app_apply = serve(TestHost::new(Listener::App, WriteMode::Apply));
    let mut raw = app_apply.raw().await;
    let id = common::id();
    raw.send(&json!({"type": "describe", "call_id": id, "door": "cli"}))
        .await;
    let frame = raw.terminal(&id, &mut Vec::new()).await;
    let ops = frame["output"]["operations"]
        .as_array()
        .expect("operations array");
    assert_common_describe(ops);
    assert_eq!(find_op(ops, "fx.write")["write_as"], "change");
    assert_eq!(find_op(ops, "fx.propose")["write_as"], "proposal");

    let serve_apply = serve(TestHost::new(Listener::Serve, WriteMode::Apply));
    let mut raw = serve_apply.raw().await;
    let id = common::id();
    raw.send(&json!({"type": "describe", "call_id": id, "door": "mcp"}))
        .await;
    let frame = raw.terminal(&id, &mut Vec::new()).await;
    let ops = frame["output"]["operations"]
        .as_array()
        .expect("operations array");
    assert_common_describe(ops);
    for write_op in ["fx.write", "fx.propose", "fx.plain", "fx.slow"] {
        assert_eq!(find_op(ops, write_op)["write_as"], "refused");
    }
    for entry in ops {
        if let Some(wa) = entry.get("write_as").filter(|v| !v.is_null()) {
            assert_eq!(
                wa, "refused",
                "expected refused on Serve+Apply+mcp: {entry}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_repeated_by_call_id_runs_once() {
    let served = serve(TestHost::new(Listener::App, WriteMode::Apply));
    let mut raw_a = served.raw().await;
    let id = common::id();
    let req = json!({
        "type": "call",
        "call_id": id,
        "operation": "fx.slow",
        "door": "cli",
        "input": {"n": 1}
    });

    raw_a.send(&req).await;
    for _ in 0..400 {
        if served.recorder.slow_runs.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 1);

    raw_a.send(&json!({"type": "cancel", "call_id": id})).await;
    let cancelled = raw_a.terminal(&id, &mut Vec::new()).await;
    assert_eq!(cancelled["error"]["code"], "CANCELLED");

    let mut raw_b = served.raw().await;
    raw_b.send(&req).await;
    served.recorder.slow_gate.open();

    let b_frame = raw_b.terminal(&id, &mut Vec::new()).await;
    let b_output = b_frame
        .get("output")
        .expect("B terminal should have output");
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 1);
    assert_eq!(served.recorder.count("fx.slow"), 1);

    raw_a.send(&req).await;
    let a_frame = raw_a.terminal(&id, &mut Vec::new()).await;
    assert_eq!(a_frame.get("output"), Some(b_output));
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 1);
    assert_eq!(served.recorder.count("fx.slow"), 1);

    raw_a
        .send(&json!({
            "type": "call",
            "call_id": id,
            "operation": "fx.slow",
            "door": "cli",
            "input": {"n": 2}
        }))
        .await;
    let conflict = raw_a.terminal(&id, &mut Vec::new()).await;
    assert_invalid(&conflict, "/call_id");
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 1);
    assert_eq!(served.recorder.count("fx.slow"), 1);
}

/// `fx.slow` with input `{"n": 1}` under `call_id` `id`, through the CLI door.
fn slow_call(id: &str) -> Value {
    json!({
        "type": "call",
        "call_id": id,
        "operation": "fx.slow",
        "door": "cli",
        "input": {"n": 1}
    })
}

/// AC14: `req` sent again, while its one run is held, on `same` (when its
/// connection is still open) and on a new connection, and once more after
/// the run ended: every answer is that run's output, and the handler ran
/// once.
async fn sent_again_answers_the_first_outcome(served: &Served, same: Option<Raw>, req: &Value) {
    let id = req["call_id"].as_str().unwrap();
    let mut connections: Vec<Raw> = same.into_iter().collect();
    connections.push(served.raw().await);
    for raw in &mut connections {
        raw.send(req).await;
    }
    assert!(
        common::eventually(Duration::from_secs(2), || {
            served.recorder.slow_runs.load(Ordering::SeqCst) == 1
        })
        .await,
        "the command did not run"
    );
    served.recorder.slow_gate.open();
    let mut outputs = Vec::new();
    for raw in &mut connections {
        let frame = raw.terminal(id, &mut Vec::new()).await;
        let output = frame.get("output").cloned();
        outputs.push(output.unwrap_or_else(|| panic!("no output: {frame}")));
    }
    assert_eq!(outputs[0]["ran"], "fx.slow", "{}", outputs[0]);
    assert!(
        outputs.iter().all(|output| output == &outputs[0]),
        "{outputs:?}"
    );

    let mut late = served.raw().await;
    late.send(req).await;
    let frame = late.terminal(id, &mut Vec::new()).await;
    assert_eq!(frame.get("output"), Some(&outputs[0]), "{frame}");
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 1);
    assert_eq!(served.recorder.count("fx.slow"), 1);
}

/// AC14 (M-1): a command past its deadline keeps running; sent again with
/// the same `call_id` and input, it answers that run's outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_past_its_deadline_sent_again_runs_once() {
    let served = serve(TestHost::new(Listener::App, WriteMode::Apply));
    let mut raw = served.raw().await;
    let id = common::id();
    let req = slow_call(&id);
    let mut first = req.clone();
    first["deadline_ms"] = json!(100);

    raw.send(&first).await;
    let late = raw.terminal(&id, &mut Vec::new()).await;
    assert_eq!(late["error"]["code"], "DEADLINE_EXCEEDED", "{late}");
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 1);

    sent_again_answers_the_first_outcome(&served, Some(raw), &req).await;
}

/// AC14 (M-1): a command whose connection closed keeps running; sent again
/// on a new connection, it answers that run's outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_whose_connection_closed_sent_again_runs_once() {
    let served = serve(TestHost::new(Listener::App, WriteMode::Apply));
    let mut raw = served.raw().await;
    let id = common::id();
    let req = slow_call(&id);

    raw.send(&req).await;
    assert!(
        common::eventually(Duration::from_secs(2), || {
            served.recorder.slow_runs.load(Ordering::SeqCst) == 1
        })
        .await,
        "the command did not start"
    );
    drop(raw);

    sent_again_answers_the_first_outcome(&served, None, &req).await;
}

/// AC14 (M-1): a command cancelled before it started never ran; sent again
/// with the same `call_id` and input, it runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_cancelled_before_it_started_sent_again_runs_once() {
    let start = OpenGate::new();
    let gate = start.clone();
    let hooks = Hooks {
        start_gate: Some(Arc::new(move || {
            let gate = gate.clone();
            Box::pin(async move { gate.wait().await })
        })),
        ..Default::default()
    };
    let served = serve_with_hooks(TestHost::new(Listener::App, WriteMode::Apply), hooks);
    let mut raw = served.raw().await;
    let id = common::id();
    let req = slow_call(&id);

    raw.send(&req).await;
    assert!(
        common::eventually(Duration::from_secs(2), || {
            served.server.calls_in_flight() == 1
        })
        .await,
        "the command did not take its place at the start gate"
    );
    raw.send(&json!({"type": "cancel", "call_id": id})).await;
    let cancelled = raw.terminal(&id, &mut Vec::new()).await;
    assert_eq!(cancelled["error"]["code"], "CANCELLED", "{cancelled}");
    start.open();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(served.recorder.slow_runs.load(Ordering::SeqCst), 0);

    sent_again_answers_the_first_outcome(&served, Some(raw), &req).await;
}

/// AC6 (M-4): open proposals totalling 4 MiB refuse the next one until the
/// dispatcher's clock passes their expiry; the open set is read at that
/// clock's time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_open_bytes_clear_when_the_clock_passes_their_expiry() {
    let host = TestHost::new(Listener::App, WriteMode::Propose);
    host.records_open.store(true, Ordering::SeqCst);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;
    let blob = "x".repeat(600 * 1024);
    let input = |n: u32| json!({"target": target(SERVER, LISTED), "n": n, "blob": blob});

    for n in 0..6 {
        let frame = call(&mut raw, "cli", "fx.write", input(n)).await;
        assert!(frame.get("output").is_some(), "proposal {n}: {frame}");
    }
    assert_eq!(host.open_proposals(host.now_ms()).count, 6);
    let full = call(&mut raw, "cli", "fx.write", input(6)).await;
    assert_eq!(full["error"]["message"], MSG_OPEN_CAP, "{full}");

    host.advance(TTL_MS - 1);
    let still = call(&mut raw, "cli", "fx.write", input(7)).await;
    assert_eq!(still["error"]["message"], MSG_OPEN_CAP, "{still}");
    assert_eq!(served.recorder.count("fx.propose"), 6);

    host.advance(1);
    let cleared = call(&mut raw, "cli", "fx.write", input(8)).await;
    assert!(cleared.get("output").is_some(), "after expiry: {cleared}");
    assert_eq!(served.recorder.count("fx.propose"), 7);
}

#[tokio::test]
async fn direct_proposal_under_apply_is_recorded_and_capped() {
    let host = TestHost::new(Listener::App, WriteMode::Apply);
    let served = serve(host);
    let mut raw = served.raw().await;
    let input = json!({"target": target(SERVER, LISTED), "change": {"a": 1}});

    let first = call(&mut raw, "cli", "fx.propose", input.clone()).await;
    assert!(
        first.get("output").is_some(),
        "expected output, got {first}"
    );
    assert_eq!(served.recorder.count("fx.propose"), 1);
    assert_eq!(
        served.host.proposals.lock().unwrap().as_slice(),
        &[(
            "fx.propose".to_owned(),
            DomainRef::new(SERVER, LISTED),
            Door::Cli,
            false,
            Some(1_000_000 + TTL_MS),
        )]
    );

    *served.host.open.lock().unwrap() = OpenProposals {
        count: 20,
        bytes: 0,
    };
    let at_count = call(&mut raw, "cli", "fx.propose", input.clone()).await;
    assert_eq!(at_count["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(at_count["error"]["message"], MSG_OPEN_CAP);
    assert_eq!(at_count["error"]["retryable"], true);
    assert_eq!(served.recorder.count("fx.propose"), 1);
    assert_eq!(served.host.proposals.lock().unwrap().len(), 1);

    *served.host.open.lock().unwrap() = OpenProposals {
        count: 0,
        bytes: 4 * 1024 * 1024,
    };
    let at_bytes = call(&mut raw, "cli", "fx.propose", input).await;
    assert_eq!(at_bytes["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(at_bytes["error"]["message"], MSG_OPEN_CAP);
    assert_eq!(at_bytes["error"]["retryable"], true);
    assert_eq!(served.recorder.count("fx.propose"), 1);
    assert_eq!(served.host.proposals.lock().unwrap().len(), 1);
}

/// Send every input as one `operation` call, spread over eight connections
/// and all in flight at once, while the write handlers are held; once each
/// call has either entered its handler or answered, let the handlers go.
/// Returns how many entered while held, and every terminal frame.
async fn held_calls(
    served: &Served,
    operation: &'static str,
    inputs: Vec<Value>,
) -> (usize, Vec<Value>) {
    const CONNECTIONS: usize = 8;
    let n = inputs.len();
    let rec = Arc::clone(&served.recorder);
    rec.holding.store(true, Ordering::SeqCst);
    let answered = Arc::new(AtomicUsize::new(0));
    let mut chunks = vec![Vec::new(); CONNECTIONS];
    for (i, input) in inputs.into_iter().enumerate() {
        chunks[i % CONNECTIONS].push(input);
    }
    let mut tasks = Vec::new();
    for chunk in chunks {
        let mut raw = served.raw().await;
        let answered = Arc::clone(&answered);
        tasks.push(tokio::spawn(async move {
            let calls = chunk.len();
            for input in chunk {
                raw.send(&json!({"type": "call", "call_id": common::id(),
                    "operation": operation, "door": "cli", "input": input}))
                    .await;
            }
            let mut frames = Vec::new();
            while frames.len() < calls {
                let frame = raw.frame().await.expect("a terminal frame");
                if matches!(frame["type"].as_str(), Some("reply" | "end")) {
                    answered.fetch_add(1, Ordering::SeqCst);
                    frames.push(frame);
                }
            }
            frames
        }));
    }
    let settled = common::eventually(Duration::from_secs(10), || {
        answered.load(Ordering::SeqCst) + rec.entered.load(Ordering::SeqCst) >= n
    })
    .await;
    assert!(settled, "every call entered its handler or answered");
    let entered = rec.entered.load(Ordering::SeqCst);
    rec.hold.open();
    let mut frames = Vec::new();
    for task in tasks {
        frames.extend(task.await.unwrap());
    }
    rec.holding.store(false, Ordering::SeqCst);
    (entered, frames)
}

fn count_message(frames: &[Value], message: &str) -> usize {
    frames
        .iter()
        .filter(|f| f["error"]["message"] == message)
        .count()
}

fn count_output(frames: &[Value]) -> usize {
    frames.iter().filter(|f| f.get("output").is_some()).count()
}

/// M1: concurrent proposals reserve their slot before the handler runs, so
/// 17 open + 12 at once leaves 20 open, never 29 (DR-11).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_proposals_never_pass_the_open_count() {
    let host = TestHost::new(Listener::App, WriteMode::Propose);
    host.records_open.store(true, Ordering::SeqCst);
    *host.open.lock().unwrap() = OpenProposals {
        count: 17,
        bytes: 0,
    };
    let served = serve(Arc::clone(&host));
    let inputs = (0..12)
        .map(|n| json!({"target": target(SERVER, LISTED), "n": n}))
        .collect();
    let (entered, frames) = held_calls(&served, "fx.write", inputs).await;
    assert_eq!(entered, 3, "handlers in flight past the open count");
    assert_eq!(count_output(&frames), 3);
    assert_eq!(count_message(&frames, MSG_OPEN_CAP), 9);
    assert_eq!(host.proposals.lock().unwrap().len(), 3);
    assert_eq!(host.open_proposals(host.now_ms()).count, 20);

    let mut raw = served.raw().await;
    let next = call(
        &mut raw,
        "cli",
        "fx.write",
        json!({"target": target(SERVER, LISTED)}),
    )
    .await;
    assert_eq!(next["error"]["message"], MSG_OPEN_CAP);
}

/// M1: the open bytes hold for concurrent callers: ten changes of 600 KiB
/// at once leave six in flight, never 6 MiB.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_proposals_never_pass_the_open_bytes() {
    let host = TestHost::new(Listener::App, WriteMode::Propose);
    host.records_open.store(true, Ordering::SeqCst);
    let served = serve(Arc::clone(&host));
    let blob = "x".repeat(600 * 1024);
    let inputs = (0..10)
        .map(|_| json!({"target": target(SERVER, LISTED), "blob": blob}))
        .collect();
    let (entered, frames) = held_calls(&served, "fx.write", inputs).await;
    assert_eq!(entered, 6, "handlers in flight past the open bytes");
    assert_eq!(count_output(&frames), 6);
    assert_eq!(count_message(&frames, MSG_OPEN_CAP), 4);
    let open = host.open_proposals(host.now_ms());
    assert_eq!(open.count, 6);
    assert!(open.bytes <= 4 * 1024 * 1024, "open bytes {}", open.bytes);
}

/// M1: the burst holds for concurrent callers: 60 plain writes at once
/// reach the handler ten times.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_writes_never_pass_the_burst() {
    let host = TestHost::new(Listener::App, WriteMode::Apply);
    let served = serve(Arc::clone(&host));
    let inputs = (0..60)
        .map(|n| json!({"target": target(SERVER, LISTED), "n": n}))
        .collect();
    let (entered, frames) = held_calls(&served, "fx.plain", inputs).await;
    assert_eq!(entered, 10, "handlers in flight past the burst");
    assert_eq!(count_output(&frames), 10);
    assert_eq!(count_message(&frames, MSG_BURST), 50);
    assert_eq!(served.recorder.count("fx.plain"), 10);
}

/// M1: a reservation is released when its handler fails, and once its
/// answer is the host's record: at 19 open, each next proposal still fits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reservation_is_released_when_the_proposal_fails_or_is_recorded() {
    let host = TestHost::new(Listener::App, WriteMode::Propose);
    *host.open.lock().unwrap() = OpenProposals {
        count: 19,
        bytes: 0,
    };
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;
    let listed = target(SERVER, LISTED);
    for _ in 0..3 {
        let input = json!({"target": listed, "change": {"fail": true}});
        let frame = call(&mut raw, "cli", "fx.propose", input).await;
        assert_eq!(frame["error"]["code"], "UNAVAILABLE", "{frame}");
    }
    assert!(host.proposals.lock().unwrap().is_empty());
    for n in 0..3 {
        let input = json!({"target": listed, "change": {"n": n}});
        let frame = call(&mut raw, "cli", "fx.propose", input).await;
        assert!(frame.get("output").is_some(), "proposal {n}: {frame}");
    }
    assert_eq!(host.proposals.lock().unwrap().len(), 3);
}

/// Note 1: an unlisted domain is `NOT_FOUND` without asking the eligibility
/// rule, as a nonexistent one is.
#[tokio::test]
async fn an_unlisted_domain_is_not_found_before_eligibility_is_read() {
    let host = TestHost::new(Listener::App, WriteMode::Apply);
    let served = serve(Arc::clone(&host));
    let mut raw = served.raw().await;
    let before = host.eligible_calls.load(Ordering::SeqCst);
    let frame = call(
        &mut raw,
        "cli",
        "fx.read",
        json!({"target": target(SERVER, UNLISTED)}),
    )
    .await;
    assert_eq!(frame["error"]["message"], MSG_NOT_FOUND);
    assert_eq!(host.eligible_calls.load(Ordering::SeqCst), before);
    let frame = call(
        &mut raw,
        "cli",
        "fx.read",
        json!({"target": target(SERVER, LISTED)}),
    )
    .await;
    assert!(frame.get("output").is_some(), "{frame}");
    assert_eq!(host.eligible_calls.load(Ordering::SeqCst), before + 1);
}

/// Send `describe` through `door` and answer its terminal frame.
async fn describe_through(raw: &mut Raw, door: &str) -> Value {
    let id = common::id();
    raw.send(&json!({"type": "describe", "call_id": id, "door": door}))
        .await;
    raw.terminal(&id, &mut Vec::new()).await
}

/// E04-REQ-08 (OKR-3): on keeper's own listeners the Web door's `describe`
/// says what the Mcp door's says, write for write; on `serve` it is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_through_the_web_door_is_the_mcp_doors() {
    for listener in [Listener::App, Listener::Daemon] {
        for mode in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
            let served = serve(TestHost::new(listener, mode));
            let mut raw = served.raw().await;
            let web = describe_through(&mut raw, "web").await;
            let mcp = describe_through(&mut raw, "mcp").await;
            let ops = web["output"]["operations"]
                .as_array()
                .expect("operations array");
            assert_common_describe(ops);
            assert_eq!(
                web["output"], mcp["output"],
                "Web differs from Mcp ({listener:?}, {mode:?})"
            );
        }
    }
    let app_propose = serve(TestHost::new(Listener::App, WriteMode::Propose));
    let mut raw = app_propose.raw().await;
    let frame = describe_through(&mut raw, "web").await;
    let ops = frame["output"]["operations"]
        .as_array()
        .expect("operations array");
    assert_eq!(find_op(ops, "fx.write")["write_as"], "proposal");
    assert_eq!(find_op(ops, "fx.plain")["write_as"], "refused");

    let serve_apply = serve(TestHost::new(Listener::Serve, WriteMode::Apply));
    let mut raw = serve_apply.raw().await;
    let frame = describe_through(&mut raw, "web").await;
    assert_refused(&frame, MSG_WEB_OFF);
}

/// E04-REQ-08, INV-3: through the open Web door, `decide`, `secret` and an
/// unknown id answer the same bytes, as on the other doors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decide_and_secret_are_unknown_ids_through_the_web_door() {
    for listener in [Listener::App, Listener::Daemon] {
        let served = serve(TestHost::new(listener, WriteMode::Apply));
        let mut raw = served.raw().await;
        let input = json!({"target": target(SERVER, LISTED)});
        let cid = common::id();
        let mut reference: Option<String> = None;
        for op in ["fx.decide", "fx.secret", "fx.nope"] {
            raw.send(&json!({"type": "call", "call_id": cid, "operation": op,
                "door": "web", "input": input}))
                .await;
            let frame = raw.terminal(&cid, &mut Vec::new()).await;
            assert_not_found(&frame);
            let bytes = serde_json::to_string(&frame).unwrap();
            match &reference {
                Some(first) => assert_eq!(&bytes, first, "{op} ({listener:?})"),
                None => reference = Some(bytes),
            }
        }
        assert!(served.recorder.ran().is_empty());
    }
}

/// E04-REQ-06, Decision (b): with `wire.web` off every Web frame — every
/// operation of the matrix, an unknown id, a stream and `describe` — is
/// `REFUSED` `web_off`, the same bytes; the Cli and Mcp doors answer as
/// before, and once the switch is on the Web door answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shut_web_door_refuses_every_frame_alike() {
    for listener in [Listener::App, Listener::Daemon] {
        let host = TestHost::new(listener, WriteMode::Apply);
        host.set_web(false);
        let served = serve(Arc::clone(&host));
        let mut raw = served.raw().await;
        let cid = common::id();
        let mut reference: Option<String> = None;
        let input = json!({"target": target(SERVER, LISTED), "note": "x"});
        for op in OPS.iter().copied().chain(["fx.nope"]) {
            raw.send(&json!({"type": "call", "call_id": cid, "operation": op,
                "door": "web", "input": input}))
                .await;
            let frame = raw.terminal(&cid, &mut Vec::new()).await;
            assert_refused(&frame, MSG_WEB_OFF);
            assert_eq!(frame["error"]["reason"], "web_off", "{frame}");
            let bytes = serde_json::to_string(&frame).unwrap();
            match &reference {
                Some(first) => assert_eq!(&bytes, first, "{op} ({listener:?})"),
                None => reference = Some(bytes),
            }
        }
        let watch = common::id();
        raw.send(
            &json!({"type": "watch", "call_id": watch, "operation": "fx.read",
            "door": "web", "input": input}),
        )
        .await;
        let end = raw.terminal(&watch, &mut Vec::new()).await;
        assert_eq!(end["type"], "end", "{end}");
        assert_refused(&end, MSG_WEB_OFF);
        let described = describe_through(&mut raw, "web").await;
        assert_refused(&described, MSG_WEB_OFF);
        assert!(served.recorder.ran().is_empty());

        for door in ["cli", "mcp"] {
            let frame = call(&mut raw, door, "fx.app", json!({})).await;
            assert!(frame.get("output").is_some(), "{door}: {frame}");
        }
        host.set_web(true);
        let frame = call(&mut raw, "web", "fx.app", json!({})).await;
        assert!(frame.get("output").is_some(), "{frame}");
    }
}
