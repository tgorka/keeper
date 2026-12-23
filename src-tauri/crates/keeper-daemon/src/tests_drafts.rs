//! A program's draft of a message over a running `keeperd` (D-53, Companion E05
//! S5): what each door gets in each write mode, what is kept, what a program can
//! learn of it, and what keeper's stop leaves. Who reaches which operation is
//! `tests_messages.rs`'s; every bound of the module itself is `keeper-messages`'.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use keeper_messages_api::{
    MessagesDoor, MessagesDraftState, MessagesDraftVm, MessagesDraftsVm, DRAFT, DRAFTS,
    MAX_TEXT_BYTES, MAX_WAITING, NEXT, SETTLE,
};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, DataLock, Door, WireError};
use serde_json::{json, Value};

use crate::headless::Headless;
use crate::state::StateStore;

/// `keeperd` in daemon mode on `dir`, its socket on, under `values`.
fn start_on(dir: &Path, values: &[(&str, &str)]) -> Headless {
    let lock = Arc::new(DataLock::acquire(dir, "drafts test").expect("the lock"));
    let store = StateStore::open(&lock).expect("the store");
    let mut all = vec![("daemon.mode", "daemon"), ("wire.enabled", "1")];
    all.extend_from_slice(values);
    let all: Vec<(&str, String)> = all.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
    store.set_many(&all).expect("seeded");
    drop(store);
    let limits = keeper_wire::Limits::default();
    Headless::start_with(lock, "test-build".into(), limits, None).expect("keeperd starts")
}

fn directory() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    dir
}

fn start(values: &[(&str, &str)]) -> (tempfile::TempDir, Headless) {
    let dir = directory();
    let headless = start_on(dir.path(), values);
    (dir, headless)
}

async fn client(dir: &Path) -> Client {
    Client::connect(dir, "drafts-test").await.expect("connects")
}

async fn call(wire: &Client, door: Door, id: &str, input: Value) -> Result<Value, WireError> {
    let options = CallOptions {
        door: Some(door),
        ..CallOptions::default()
    };
    wire.call(id, input, options).await
}

/// A draft of `text` for a room nobody here is in.
fn draft_of(text: &str) -> Value {
    json!({"room": "matrix:roomid/made-up:example.org", "text": text})
}

/// What waits, as the person's window reads it.
async fn waiting(headless: &Headless) -> Vec<MessagesDraftVm> {
    let answer = headless.local().call(DRAFTS, json!({})).await;
    let read: MessagesDraftsVm = serde_json::from_value(answer.expect("read")).expect("a list");
    read.drafts
}

/// Tell keeper `step` as the person's window does: the hold that beginning gave,
/// for whoever ends it.
async fn settle(headless: &Headless, draft: &str, step: &str, hold: &Value) -> Value {
    let mut input = json!({"draft": draft, "step": step});
    if !hold.is_null() {
        input["hold"] = hold.clone();
    }
    let answer = headless.local().call(SETTLE, input).await;
    answer.expect("settled")["hold"].take()
}

/// E05-REQ-03: refused and not kept while the person refuses writes; kept and
/// waiting in both other modes, applying among them; never through the browser's
/// door. The person sees which door it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_waits_in_every_mode_that_admits_it() {
    for writes in ["refuse", "propose", "apply"] {
        let (dir, headless) = start(&[("wire.web", "on"), ("wire.writes", writes)]);
        let wire = client(dir.path()).await;
        for (door, named) in [
            (Door::Cli, Some(MessagesDoor::Cli)),
            (Door::Mcp, Some(MessagesDoor::Mcp)),
            (Door::Web, None),
        ] {
            let text = format!("{writes} {door:?}");
            let answer = call(&wire, door, DRAFT, draft_of(&text)).await;
            let drafts = waiting(&headless).await;
            let kept: Vec<_> = drafts.iter().filter(|draft| draft.text == text).collect();
            let Some(named) = named.filter(|_| writes != "refuse") else {
                assert!(answer.is_err(), "{text}");
                assert!(kept.is_empty(), "{text}");
                continue;
            };
            let answer = answer.expect("kept");
            assert_eq!(kept.len(), 1, "{text}");
            assert_eq!(
                answer,
                json!({"draft": kept[0].id, "state": "waiting"}),
                "{text}"
            );
            assert_eq!(kept[0].door, named, "{text}");
            assert_eq!(kept[0].state, MessagesDraftState::Waiting, "{text}");
        }
        drop(headless.stop().await);
    }
}

/// OKR-3, E05-REQ-08: a program is answered alike of any room and any fate, and
/// asking for the drafts by any door is asking for what is not there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_learns_neither_the_room_nor_the_fate() {
    let (dir, headless) = start(&[("wire.web", "on"), ("wire.writes", "apply")]);
    let wire = client(dir.path()).await;
    let mut answers = Vec::new();
    for (room, step) in [
        ("matrix:roomid/team:example.org", Some("sent")),
        ("matrix:roomid/team:example.org", Some("discarded")),
        ("matrix:roomid/made-up:nowhere.example", None),
        ("matrix:roomid/x", None),
    ] {
        let input = json!({"room": room, "text": "the same words"});
        let mut answer = call(&wire, Door::Mcp, DRAFT, input).await.expect("kept");
        let id = answer["draft"].take();
        let id = id.as_str().expect("an id").to_owned();
        assert_eq!(id.len(), 26);
        answers.push(answer);
        let settled = match step {
            Some("sent") => {
                let hold = settle(&headless, &id, "sending", &Value::Null).await;
                settle(&headless, &id, "sent", &hold).await;
                true
            }
            Some(step) => {
                settle(&headless, &id, step, &Value::Null).await;
                true
            }
            None => false,
        };
        for door in [Door::Cli, Door::Mcp, Door::Web] {
            let unknown = call(&wire, door, "messages.nope", json!({})).await;
            let unknown = unknown.expect_err("no such operation");
            assert_eq!(unknown.code, Code::NotFound);
            for (operation, input) in [
                (DRAFTS, json!({})),
                (NEXT, json!({"revision": 0})),
                (SETTLE, json!({"draft": id, "step": "discarded"})),
            ] {
                let answer = call(&wire, door, operation, input).await;
                assert_eq!(answer, Err(unknown.clone()), "{operation} {door:?}");
            }
        }
        let still = waiting(&headless).await.iter().any(|one| one.id == id);
        assert_eq!(still, !settled, "no door settled it");
    }
    assert!(answers.iter().all(|answer| *answer == answers[0]));
    drop(headless.stop().await);
}

/// A draft the person discarded, or sent, is in no file of keeper's any more, while
/// keeperd still runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_that_is_gone_is_overwritten() {
    let (dir, headless) = start(&[("wire.writes", "propose")]);
    let wire = client(dir.path()).await;
    let words = ["never to be said", "said once"];
    for text in words {
        let left = call(&wire, Door::Cli, DRAFT, draft_of(text)).await;
        left.expect("kept");
    }
    let held = |word: &str| {
        let files = std::fs::read_dir(dir.path().join("wire")).expect("the folder");
        files.flatten().any(|file| {
            let held = std::fs::read(file.path()).unwrap_or_default();
            String::from_utf8_lossy(&held).contains(word)
        })
    };
    assert!(words.into_iter().all(held));
    let drafts = waiting(&headless).await;
    settle(&headless, &drafts[0].id, "discarded", &Value::Null).await;
    let hold = settle(&headless, &drafts[1].id, "sending", &Value::Null).await;
    settle(&headless, &drafts[1].id, "sent", &hold).await;
    assert!(!words.into_iter().any(held));
    drop(headless.stop().await);
}

/// E05-REQ-03, INV-4: what is refused is said, about the input and the limits and
/// nothing else, and is not kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_over_a_limit_is_refused_and_not_kept() {
    let (dir, headless) = start(&[("wire.writes", "propose")]);
    let wire = client(dir.path()).await;
    let key = format!("syt_{}", "a".repeat(24));
    let cut = format!("syt_{}\u{200b}{}", "a".repeat(8), "a".repeat(16));
    for (input, code, reason, field) in [
        (
            draft_of(&"x".repeat(MAX_TEXT_BYTES + 1)),
            Code::Refused,
            Some("draft_too_long"),
            None,
        ),
        (
            draft_of(&format!("log in with {key}")),
            Code::Refused,
            Some("draft_secret"),
            None,
        ),
        (draft_of(&cut), Code::Refused, Some("draft_secret"), None),
        (
            draft_of(" \u{202e} "),
            Code::InvalidArgument,
            None,
            Some("/text"),
        ),
        (
            json!({"room": "#general:example.org", "text": "hi"}),
            Code::InvalidArgument,
            None,
            Some("/room"),
        ),
        (
            json!({"room": "matrix:roomid/a:b", "text": "hi", "from": "x".repeat(41)}),
            Code::InvalidArgument,
            None,
            Some("/from"),
        ),
        (
            json!({"room": "matrix:roomid/a:b", "text": "hi", "session": "https://a.example"}),
            Code::InvalidArgument,
            None,
            Some("/session"),
        ),
    ] {
        let refused = call(&wire, Door::Cli, DRAFT, input).await;
        let refused = refused.expect_err("refused");
        assert_eq!(refused.code, code, "{reason:?} {field:?}");
        assert_eq!(refused.reason.as_deref(), reason);
        assert_eq!(refused.field.as_deref(), field);
    }
    assert!(waiting(&headless).await.is_empty());
    // A text as long as can be fits.
    let long = call(
        &wire,
        Door::Cli,
        DRAFT,
        draft_of(&"x".repeat(MAX_TEXT_BYTES)),
    )
    .await;
    long.expect("kept");
    drop(headless.stop().await);
}

/// E05-REQ-03: ten writes a minute whatever comes of them, and twenty that wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drafts_come_no_faster_and_no_more_than_the_limits() {
    let (dir, headless) = start(&[("wire.writes", "apply")]);
    let wire = client(dir.path()).await;
    for n in 0..10 {
        let door = if n % 2 == 0 { Door::Cli } else { Door::Mcp };
        let answer = call(&wire, door, DRAFT, draft_of(&n.to_string())).await;
        answer.expect("kept");
    }
    for door in [Door::Cli, Door::Mcp] {
        let refused = call(&wire, door, DRAFT, draft_of("too fast")).await;
        let refused = refused.expect_err("refused");
        assert_eq!(refused.reason.as_deref(), Some("burst"));
    }
    drop(wire);
    drop(headless.stop().await);

    let lock = DataLock::acquire(dir.path(), "drafts test").expect("the lock");
    let store = StateStore::open(&lock).expect("the store");
    store
        .sql(|conn| {
            for n in 10..MAX_WAITING {
                conn.execute(
                    "INSERT INTO messages_drafts SELECT id || ?1, room, body, session, name, \
                     door, at_ms, state FROM messages_drafts ORDER BY id LIMIT 1",
                    [n.to_string()],
                )?;
            }
            Ok(())
        })
        .expect("twenty wait");
    drop((store, lock));
    let headless = start_on(dir.path(), &[("wire.writes", "apply")]);
    let wire = client(dir.path()).await;
    let refused = call(&wire, Door::Mcp, DRAFT, draft_of("one more")).await;
    let refused = refused.expect_err("refused");
    assert_eq!(refused.code, Code::ResourceExhausted);
    assert_eq!(refused.reason.as_deref(), Some("drafts_waiting"));
    assert_eq!(waiting(&headless).await.len(), MAX_WAITING);
    drop(headless.stop().await);
}

/// E05-REQ-03: a stop between Send and its outcome leaves a draft that may have
/// gone; one that only waited waits on, word for word.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_sending_is_said_after_the_start() {
    let (dir, headless) = start(&[("wire.writes", "propose")]);
    let wire = client(dir.path()).await;
    let mut ids = Vec::new();
    for text in ["was being sent", "only\nwaits \u{1f468}\u{200d}\u{1f4bb}"] {
        let answer = call(&wire, Door::Mcp, DRAFT, draft_of(text)).await;
        let answer = answer.expect("kept");
        ids.push(answer["draft"].as_str().expect("an id").to_owned());
    }
    settle(&headless, &ids[0], "sending", &Value::Null).await;
    drop(wire);
    drop(headless.stop().await);
    let headless = start_on(dir.path(), &[]);
    let drafts = waiting(&headless).await;
    let states: Vec<_> = drafts.iter().map(|one| (&one.id, one.state)).collect();
    assert_eq!(
        states,
        [
            (&ids[0], MessagesDraftState::MaybeSent),
            (&ids[1], MessagesDraftState::Waiting)
        ]
    );
    assert_eq!(drafts[1].text, "only\nwaits \u{1f468}\u{200d}\u{1f4bb}");
    drop(headless.stop().await);
}

/// The person's own window leaves no draft, whatever let it ask: a page that could
/// would forge a program's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_person_leaves_no_draft() {
    let (_dir, headless) = start(&[("wire.writes", "apply")]);
    let refused = headless.local().call(DRAFT, draft_of("forged")).await;
    assert_eq!(refused.expect_err("refused").reason, "unknown_operation");
    assert!(waiting(&headless).await.is_empty());
    drop(headless.stop().await);
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("captured").extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// No draft's text, room, name or session is in any line `keeperd` logs of it, from
/// the door to the last step, however much is logged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_word_of_a_draft_is_logged() {
    let captured = Captured::default();
    let writer = captured.clone();
    // One process a test (nextest), so the global subscriber is this one's.
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .try_init();
    let (dir, headless) = start(&[("wire.writes", "propose")]);
    let wire = client(dir.path()).await;
    let whole = json!({
        "room": "matrix:roomid/sentinel:example.org",
        "text": "sentinel text",
        "session": "keeper://d/sentinel",
        "from": "sentinel name",
    });
    let answer = call(&wire, Door::Mcp, DRAFT, whole.clone()).await;
    let answer = answer.expect("kept");
    for (field, wrong) in [
        ("room", "sentinel".to_owned()),
        ("session", "sentinel".to_owned()),
        ("from", "sentinel ".repeat(9)),
        ("text", format!("sentinel syt_{}", "a".repeat(24))),
    ] {
        let mut input = whole.clone();
        input[field] = json!(wrong);
        let refused = call(&wire, Door::Mcp, DRAFT, input).await;
        refused.expect_err("refused");
    }
    let id = answer["draft"].as_str().expect("an id");
    assert_eq!(waiting(&headless).await.len(), 1);
    let hold = settle(&headless, id, "sending", &Value::Null).await;
    settle(&headless, id, "sent", &hold).await;
    drop(wire);
    drop(headless.stop().await);
    let logged = captured.0.lock().expect("captured").clone();
    let logged = String::from_utf8_lossy(&logged).to_lowercase();
    assert!(
        logged.contains("a program left a draft"),
        "the log was read"
    );
    let told = logged.lines().find(|line| line.contains("sentinel"));
    assert_eq!(told, None);
}

/// A row this keeper cannot read is an error: nothing is guessed of what may have
/// been sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_state_of_another_keepers_is_not_guessed() {
    let dir = directory();
    let lock = DataLock::acquire(dir.path(), "drafts test").expect("the lock");
    let store = StateStore::open(&lock).expect("the store");
    store
        .sql(|conn| {
            conn.execute(
                "INSERT INTO messages_drafts VALUES \
                 ('d1', 'matrix:roomid/a:b', 'hi', NULL, NULL, 'cli', 5, 'half_sent')",
                [],
            )
        })
        .expect("written");
    drop((store, lock));
    let headless = start_on(dir.path(), &[]);
    let refused = headless.local().call(DRAFTS, json!({})).await;
    let refused = refused.expect_err("not read");
    assert_eq!(refused.reason, "drafts_store");
    drop(headless.stop().await);
}
