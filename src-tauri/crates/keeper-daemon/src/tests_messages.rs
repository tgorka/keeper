//! Who reaches the messages module from outside keeper (D-52, Companion E05 S1,
//! E05-REQ-08): over a running `keeperd`'s real socket, every operation of its
//! catalogue through each door, in each write mode, the browser's door on and
//! off. Only `messages.draft`, and only through the command line and MCP.
//!
//! The drafts' story (Companion E05 S5) owns this file. What the module itself
//! answers is in [`the_modules_own`] alone: building the drafts changes that
//! function, and every matrix here goes on asking who reaches what.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use keeper_messages_api::{MessagesReason, DRAFT, DRAFTS, MODULE, NEXT, OPERATIONS, SETTLE};
use keeper_runtime_api::OpError;
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{sentence, Code, DataLock, Describe, Detail, Door, WireError};
use serde_json::{json, Value};

use crate::headless::Headless;
use crate::state::StateStore;

/// `keeperd` in daemon mode, its socket on, under `values`.
fn start(values: &[(&str, &str)]) -> (tempfile::TempDir, Headless) {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    let lock = Arc::new(DataLock::acquire(dir.path(), "messages test").expect("the lock"));
    let store = StateStore::open(&lock).expect("the store");
    let mut all = vec![("daemon.mode", "daemon"), ("wire.enabled", "1")];
    all.extend_from_slice(values);
    let all: Vec<(&str, String)> = all.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
    store.set_many(&all).expect("seeded");
    drop(store);
    let limits = keeper_wire::Limits::default();
    let headless =
        Headless::start_with(lock, "test-build".into(), limits, None).expect("keeperd starts");
    (dir, headless)
}

async fn client(dir: &Path) -> Client {
    Client::connect(dir, "messages-test")
        .await
        .expect("connects")
}

fn through(door: Door) -> CallOptions {
    CallOptions {
        door: Some(door),
        ..CallOptions::default()
    }
}

/// An input `id` takes: a refusal is never the input's.
fn input(id: &str) -> Value {
    match id {
        DRAFT => json!({"room": "matrix:roomid/made-up:example.org", "text": "hello"}),
        // Another than any list's here: a long poll answers it at once.
        NEXT => json!({"revision": 1_000_000}),
        SETTLE => json!({"draft": "d1", "step": "sent"}),
        _ => json!({}),
    }
}

/// The answer of an operation that reached the module: a refusal is its code, its
/// reason and its sentence, however it was asked.
type Answered = Result<Value, [String; 3]>;

/// What the module itself answers `id`, asked by a program or by the person, once
/// nothing in front of it refused: **the one place the drafts' story changes**.
/// A program's draft waits, and the person leaves none (`tests_drafts.rs` asks who
/// gets which); the person reads the list, and settles no draft that is not there.
fn the_modules_own(id: &str, answered: Answered) {
    let refused =
        |reason: &str, sentence: &str| Err(["NOT_FOUND", reason, sentence].map(str::to_owned));
    match (id, answered) {
        (DRAFT, Ok(answer)) => {
            let draft = answer["draft"].as_str().expect("an id");
            assert_eq!(answer, json!({"draft": draft, "state": "waiting"}));
        }
        (DRAFT, answer) => {
            let sentence = "a draft is left through the command line or MCP";
            assert_eq!(answer, refused("unknown_operation", sentence));
        }
        (SETTLE, answer) => {
            let unknown = MessagesReason::UnknownDraft;
            assert_eq!(answer, refused(unknown.as_str(), unknown.sentence()));
        }
        (_, answer) => {
            let answer = answer.expect("the list");
            assert!(answer["revision"].is_u64(), "{id}");
            assert_eq!(answer["drafts"], json!([]), "{id}");
        }
    }
}

async fn call(wire: &Client, id: &str, door: Door) -> Result<Value, WireError> {
    wire.call(id, input(id), through(door)).await
}

async fn refused(wire: &Client, id: &str, door: Door) -> WireError {
    call(wire, id, door).await.expect_err("refused")
}

/// What `describe` through `door` lists of the module.
async fn listed(wire: &Client, door: Door) -> Vec<(String, Option<String>)> {
    let described = wire
        .describe(Describe {
            door: Some(door),
            detail: Some(Detail::Concise),
            ..Describe::default()
        })
        .await
        .expect("describe");
    let operations = described.operations.into_iter();
    let own = operations.filter(|entry| entry.id.starts_with("messages."));
    own.map(|entry| (entry.id, entry.write_as)).collect()
}

/// The module and its operations as `app.modules` and `app.capabilities` name
/// them to `door`.
async fn named(wire: &Client, door: Door) -> (bool, Vec<String>) {
    let ids = |answer: Value, list: &str| -> Vec<String> {
        let entries = answer[list].as_array().expect("a list").clone();
        let ids = entries
            .iter()
            .map(|entry| entry["id"].as_str().expect("an id"));
        ids.map(str::to_owned).collect()
    };
    let ask = |id: &'static str| wire.call(id, json!({}), through(door));
    let modules = ids(ask("app.modules").await.expect("modules"), "modules");
    assert!(modules.iter().any(|id| id == "app"), "{modules:?}");
    let mut operations = ids(ask("app.capabilities").await.expect("both"), "operations");
    assert!(operations.iter().any(|id| id == "app.version"));
    operations.retain(|id| id.starts_with("messages"));
    (modules.iter().any(|id| id == MODULE), operations)
}

/// E05-REQ-08, OKR-3: the matrix. What is no door's is the bytes of an unknown
/// id; `messages.draft` is refused while the person refuses writes, and is
/// otherwise the module's to answer, as a proposal even where writes apply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_reaches_the_draft_alone_and_a_browser_nothing() {
    for (writes, lands) in [
        ("refuse", "refused"),
        ("propose", "proposal"),
        ("apply", "proposal"),
    ] {
        let (dir, headless) = start(&[("wire.web", "on"), ("wire.writes", writes)]);
        let wire = client(dir.path()).await;
        for door in [Door::Cli, Door::Mcp, Door::Web] {
            let unknown = refused(&wire, "messages.nope", door).await;
            assert_eq!(unknown.code, Code::NotFound);
            for id in [DRAFTS, NEXT, SETTLE] {
                assert_eq!(refused(&wire, id, door).await, unknown, "{id} {door:?}");
            }
            let draft = call(&wire, DRAFT, door).await;
            if door == Door::Web {
                assert_eq!(draft.expect_err("refused"), unknown, "{writes}");
                assert_eq!(listed(&wire, door).await, []);
                assert_eq!(named(&wire, door).await, (false, Vec::new()));
                continue;
            }
            if writes == "refuse" {
                let draft = draft.expect_err("refused");
                let answered = (draft.code, draft.reason.as_deref());
                assert_eq!(answered, (Code::Refused, Some("writes_refused")));
            } else {
                let said = |error: WireError| {
                    let reason = error.reason.unwrap_or_default();
                    [error.code.as_str().to_owned(), reason, error.message]
                };
                the_modules_own(DRAFT, draft.map_err(said));
            }
            let only = (DRAFT.to_owned(), Some(lands.to_owned()));
            assert_eq!(listed(&wire, door).await, [only], "{writes} {door:?}");
            assert_eq!(named(&wire, door).await, (true, vec![DRAFT.to_owned()]));
        }
        drop(headless.stop().await);
    }
}

/// A frame of the wrong kind tells a browser no more than a right one: what a
/// stream's frame asks of the draft ends as it does for an unknown id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_learns_nothing_from_a_mismatched_frame() {
    let (dir, headless) = start(&[("wire.web", "on"), ("wire.writes", "apply")]);
    let wire = client(dir.path()).await;
    let mut ends = Vec::new();
    for id in ["messages.nope", DRAFT, DRAFTS] {
        let mut stream = wire.watch(id, input(id), through(Door::Web)).await;
        ends.push(stream.next().await.expect("an end").expect_err("refused"));
    }
    assert_eq!(ends[0].code, Code::NotFound);
    assert!(ends.iter().all(|end| *end == ends[0]), "{ends:?}");
    drop(headless.stop().await);
}

/// A door that is off refuses before anything is looked up, the module's
/// operations like any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browsers_door_that_is_off_refuses_them_all_alike() {
    let (dir, headless) = start(&[("wire.writes", "apply")]);
    let wire = client(dir.path()).await;
    for id in [DRAFT, DRAFTS, NEXT, SETTLE, "messages.nope", "app.version"] {
        let refused = refused(&wire, id, Door::Web).await;
        assert_eq!(refused.code, Code::Refused, "{id}");
        assert_eq!(refused.reason.as_deref(), Some("web_off"), "{id}");
    }
    drop(headless.stop().await);
}

/// The person's own windows reach the module itself, whatever a door is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_person_hears_the_module_itself() {
    let (_dir, headless) = start(&[]);
    for spec in OPERATIONS {
        let answer = headless.local().call(spec.id, input(spec.id)).await;
        let said = |error: OpError| [error.code.as_str().to_owned(), error.reason, error.detail];
        the_modules_own(spec.id, answer.map_err(said));
    }
    drop(headless.stop().await);
}

/// The runtime and the wire name the module and its refusals without depending
/// on its contract: here, where both are linked, they are held to it.
#[test]
fn the_runtime_and_the_wire_say_the_contracts_words() {
    assert_eq!(keeper_runtime::MESSAGES_MODULE, MODULE);
    for (reason, code) in [
        (MessagesReason::DraftsUnavailable, Code::Unavailable),
        (MessagesReason::DraftsWaiting, Code::ResourceExhausted),
        (MessagesReason::DraftTooLong, Code::Refused),
        (MessagesReason::DraftSecret, Code::Refused),
    ] {
        assert_eq!(sentence(code, reason.as_str()), reason.sentence());
    }
}
