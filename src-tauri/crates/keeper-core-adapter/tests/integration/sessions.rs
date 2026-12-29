//! Story 123.8 over a real `Hq` on real local replicas (link down), behind
//! keeper's wire dispatcher:
//!
//! - AC2: `sessions.list` answers the checked domain's sessions as the `Hq`
//!   lists them, in order, none of the other domain; an unlisted domain is
//!   `NOT_FOUND`.
//! - AC3: `sessions.read` oldest first; 120 messages by cursor; the held month
//!   named and earlier ones said; an unknown session and an unlisted domain
//!   answer the same bytes.
//! - AC10: no read moves the read point or writes a commit, again after 1 s.
//! - AC11 as replaced (MA/OQ-9): a session with another domain's drive
//!   ticked is listed and read, and names that drive.
//! - MA/OQ-8: `sessions.send` refused, refused as needing a proposal form,
//!   then sent as the person, by write mode.
//! - `sessions.follow`: later messages in order, none of another session;
//!   unlisting ends it `NOT_FOUND`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::support;

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use keeper_ports::Replica as _;
use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, ErrorCode, OpError, WriteMode};
use serde_json::{json, Value};
use support::{
    compose, days_ago, message, quiet_world, session, target, ticked, world, DirVaults, TestHost,
    World, ANA, NEURADRIVE, TGDRIVE,
};

fn no_vaults() -> Arc<DirVaults> {
    Arc::new(DirVaults { vaults: Vec::new() })
}

/// One call, under a call id of its own (a command's id is its idempotency
/// key).
async fn call(d: &WireDispatcher, id: &str, input: Value) -> Result<Value, OpError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call_id = NEXT
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .to_string();
    d.call(Door::Cli, &call_id, id, input).await
}

async fn setup(listed: &[&str]) -> (World, Arc<TestHost>, WireDispatcher) {
    let world = world().await;
    let host = TestHost::new(listed);
    let (_, dispatcher) = compose(&world, no_vaults(), Arc::clone(&host));
    (world, host, dispatcher)
}

fn ids(answer: &Value, field: &str, key: &str) -> Vec<String> {
    answer[field]
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item[key].as_str().expect("an id").to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_list_is_the_checked_domain_s_sessions_in_the_hq_s_order() {
    let (world, _host, d) = setup(&[TGDRIVE]).await;
    let mut ops = session("t-old", days_ago(3), None);
    ops.extend(session("t-new", days_ago(1), None));
    ops.extend(session("t-mid", days_ago(2), None));
    world.write(TGDRIVE, ops);
    world.write(NEURADRIVE, session("n-1", days_ago(1), None));

    let answer = call(&d, "sessions.list", json!({"target": target(TGDRIVE)}))
        .await
        .expect("listed");
    let expected: Vec<String> = world
        .hq
        .sessions()
        .into_iter()
        .filter(|row| row.database == TGDRIVE)
        .map(|row| row.session_id)
        .collect();
    assert_eq!(expected, ["t-new", "t-mid", "t-old"]);
    assert_eq!(ids(&answer, "sessions", "id"), expected);
    assert_eq!(answer["sessions"][0]["title"], "about t-new");
    assert_eq!(answer["sessions"][0]["agent"], "nixie");

    let other = call(&d, "sessions.list", json!({"target": target(NEURADRIVE)}))
        .await
        .expect_err("unlisted");
    assert_eq!(other.code, ErrorCode::NotFound);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_read_pages_oldest_first_and_names_the_held_month() {
    let (world, _host, d) = setup(&[TGDRIVE]).await;
    // 120 messages, one a second, all in the newest month.
    let base = days_ago(0) - 200_000;
    let mut ops = session("s", base, None);
    for i in 0..120 {
        ops.push(message(
            &format!("m{i:03}"),
            "s",
            i % 2 == 1,
            base + i * 1000,
        ));
    }
    world.write(TGDRIVE, ops);

    let mut cursor: Option<String> = None;
    let mut got = Vec::new();
    loop {
        let mut input = json!({"target": target(TGDRIVE), "session": "s", "limit": 50});
        if let Some(c) = &cursor {
            input["cursor"] = json!(c);
        }
        let page = call(&d, "sessions.read", input).await.expect("a page");
        got.extend(ids(&page, "messages", "id"));
        match page["next"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    let expected: Vec<String> = (0..120).map(|i| format!("m{i:03}")).collect();
    assert_eq!(got, expected, "none lost, none repeated, oldest first");

    // Created three months ago; the device's window holds its newest month
    // only, so the replica has that month's messages and no earlier one.
    let now = days_ago(0) - 60_000;
    let mut ops = support::session_since("old", days_ago(70), now, None);
    ops.push(message("o3", "old", true, now));
    world.write(TGDRIVE, ops);
    let read = call(
        &d,
        "sessions.read",
        json!({"target": target(TGDRIVE), "session": "old"}),
    )
    .await
    .expect("read");
    assert_eq!(read["held_from"], keeper_hq_client::sessions::month(now));
    assert_eq!(read["earlier"], true);
    assert_eq!(read["messages"][0]["body"], "body of o3");
    assert_eq!(read["messages"][0]["role"], "agent");

    // An unknown session and a session of an unlisted domain: one answer.
    world.write(NEURADRIVE, session("n-1", days_ago(1), None));
    let unknown = call(
        &d,
        "sessions.read",
        json!({"target": target(TGDRIVE), "session": "nope"}),
    )
    .await
    .expect_err("unknown");
    let unlisted = call(
        &d,
        "sessions.read",
        json!({"target": target(NEURADRIVE), "session": "n-1"}),
    )
    .await
    .expect_err("unlisted");
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert_eq!(unknown, unlisted, "the same answer, field for field");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac10_no_read_moves_the_read_point_or_writes_a_commit() {
    let (world, _host, d) = setup(&[TGDRIVE]).await;
    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, Some(at));
    ops.push(message("q", "s", false, at));
    // An answer newer than the person's read point: unread.
    ops.push(message("a", "s", true, at + 10_000));
    world.write(TGDRIVE, ops);
    // The directory's commit and this one.
    world.outbox_at(TGDRIVE, 2).await;
    let before = world.marks(TGDRIVE, "s");
    assert_eq!(before.0, json!(at));

    let reads = [
        ("sessions.list", json!({"target": target(TGDRIVE)})),
        (
            "sessions.read",
            json!({"target": target(TGDRIVE), "session": "s"}),
        ),
    ];
    for (id, input) in reads {
        call(&d, id, input).await.expect(id);
        assert_eq!(world.marks(TGDRIVE, "s"), before, "{id}");
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(world.marks(TGDRIVE, "s"), before, "after one second");

    // A follow that delivered a message.
    let mut stream = d.watch(
        Door::Cli,
        "sessions.follow",
        json!({"target": target(TGDRIVE), "session": "s"}),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.write(TGDRIVE, vec![message("a2", "s", true, at + 20_000)]);
    let event = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("an event")
        .expect("open")
        .expect("ok");
    assert_eq!(event["message"]["id"], "a2");
    world.outbox_at(TGDRIVE, 3).await;
    let after_write = world.marks(TGDRIVE, "s");
    assert_eq!(after_write.0, before.0, "the read point stays");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(world.marks(TGDRIVE, "s"), after_write, "after one second");
    drop(stream);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac11_another_domain_s_drive_is_served_and_named() {
    let (world, _host, d) = setup(&[TGDRIVE]).await;
    let mut ops = session("none", days_ago(3), None);
    ops.extend(session("own", days_ago(2), None));
    ops.extend(session("both", days_ago(1), None));
    ops.push(ticked("own", &[TGDRIVE], days_ago(2)));
    ops.push(ticked("both", &[TGDRIVE, NEURADRIVE], days_ago(1)));
    ops.push(message("b1", "both", true, days_ago(1)));
    world.write(TGDRIVE, ops);

    let list = call(&d, "sessions.list", json!({"target": target(TGDRIVE)}))
        .await
        .expect("listed");
    assert_eq!(ids(&list, "sessions", "id"), ["both", "own", "none"]);
    assert_eq!(list["sessions"][0]["other_drives"], json!([NEURADRIVE]));
    assert_eq!(list["sessions"][1]["other_drives"], json!([]));
    assert_eq!(list["sessions"][2]["other_drives"], json!([]));

    let read = call(
        &d,
        "sessions.read",
        json!({"target": target(TGDRIVE), "session": "both"}),
    )
    .await
    .expect("read");
    assert_eq!(read["other_drives"], json!([NEURADRIVE]));
    assert_eq!(ids(&read, "messages", "id"), ["b1"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_is_refused_then_needs_a_proposal_then_is_the_person_s() {
    let (world, host, d) = setup(&[TGDRIVE]).await;
    world.write(TGDRIVE, session("s", days_ago(1), None));
    let input = || json!({"target": target(TGDRIVE), "session": "s", "body": "hello there"});
    let bodies = |world: &World| -> Vec<Value> {
        world
            .source(TGDRIVE)
            .replica
            .query(
                "SELECT body, author_actor FROM messages WHERE session_id = 's'",
                &[],
            )
            .expect("read")
            .into_iter()
            .map(Value::Object)
            .collect()
    };

    let refused = call(&d, "sessions.send", input())
        .await
        .expect_err("refuse");
    assert_eq!(refused.code, ErrorCode::Refused);
    host.set_writes(WriteMode::Propose);
    let proposal = call(&d, "sessions.send", input())
        .await
        .expect_err("propose");
    assert_eq!(proposal.code, ErrorCode::Refused);
    assert_eq!(proposal.reason, "no_proposal_form");
    assert!(bodies(&world).is_empty(), "nothing written");

    host.set_writes(WriteMode::Apply);
    let sent = call(&d, "sessions.send", input()).await.expect("apply");
    assert_eq!(sent, json!({"session": "s", "sent": true}));
    assert_eq!(
        bodies(&world),
        vec![json!({"body": "hello there", "author_actor": ANA})]
    );

    // A session this domain does not hold, unknown or another domain's:
    // NOT_FOUND, and nothing is written to either replica.
    world.write(NEURADRIVE, session("theirs", days_ago(1), None));
    let outboxes =
        |world: &World| [TGDRIVE, NEURADRIVE].map(|database| world.marks(database, "s").1);
    world.outbox_at(TGDRIVE, 3).await;
    world.outbox_at(NEURADRIVE, 2).await;
    let before = outboxes(&world);
    for id in ["nope", "theirs"] {
        let unknown = call(
            &d,
            "sessions.send",
            json!({"target": target(TGDRIVE), "session": id, "body": "x"}),
        )
        .await
        .expect_err("not held here");
        assert_eq!(unknown.code, ErrorCode::NotFound, "{id}");
    }
    assert_eq!(outboxes(&world), before, "no commit written");
    for database in [TGDRIVE, NEURADRIVE] {
        let stray = world
            .source(database)
            .replica
            .query("SELECT id FROM messages WHERE body = 'x'", &[])
            .expect("read");
        assert!(stray.is_empty(), "{database}: nothing sent");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follow_sends_later_messages_in_order_and_ends_when_unlisted() {
    let (world, host, d) = setup(&[TGDRIVE]).await;
    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, None);
    ops.extend(session("other", at, None));
    ops.push(message("before", "s", true, at));
    world.write(TGDRIVE, ops);

    let mut stream = d.watch(
        Door::Cli,
        "sessions.follow",
        json!({"target": target(TGDRIVE), "session": "s"}),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.write(TGDRIVE, vec![message("x1", "other", true, at + 1000)]);
    world.write(TGDRIVE, vec![message("f1", "s", true, at + 2000)]);
    world.write(TGDRIVE, vec![message("f2", "s", false, at + 3000)]);
    let mut got = Vec::new();
    while got.len() < 2 {
        let event = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("an event")
            .expect("open")
            .expect("ok");
        got.push(event["message"]["id"].as_str().expect("id").to_owned());
    }
    assert_eq!(got, ["f1", "f2"]);

    host.list(&[]);
    let end = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("ended within the recheck")
        .expect("one answer");
    assert_eq!(end.expect_err("not found").code, ErrorCode::NotFound);
    assert!(stream.next().await.is_none());
}

/// A message landing between follow's first read and its wait for a change
/// is delivered at once, not at the next change. In a quiet world the hook
/// writes it inside that first read, after the read took its messages,
/// publishes it, and returns only once the `Hq` ticked for it: that tick is
/// the only one, so a follow that takes it as seen never delivers the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follow_delivers_a_message_written_during_its_first_read() {
    let world = quiet_world().await;
    let (_, d) = compose(&world, no_vaults(), TestHost::new(&[TGDRIVE]));
    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, None);
    ops.push(message("before", "s", true, at));
    world.write(TGDRIVE, ops);

    let hq = Arc::clone(&world.hq);
    let (written, was_written) = tokio::sync::oneshot::channel();
    world.arm(Box::new(move |replica| {
        let mut ticks = hq.changes();
        replica
            .mutate(vec![message("gap", "s", true, at + 1000)])
            .expect("written");
        replica.publish();
        tokio::runtime::Handle::current()
            .block_on(tokio::time::timeout(
                Duration::from_secs(5),
                ticks.changed(),
            ))
            .expect("the hq published the write")
            .expect("the hq is open");
        let _ = written.send(());
    }));
    let mut stream = d.watch(
        Door::Cli,
        "sessions.follow",
        json!({"target": target(TGDRIVE), "session": "s"}),
    );
    let first = tokio::spawn(async move { stream.next().await });
    tokio::time::timeout(Duration::from_secs(5), was_written)
        .await
        .expect("the first read ran the hook")
        .expect("the hook ran");
    let event = tokio::time::timeout(Duration::from_secs(2), first)
        .await
        .expect("delivered without a later change")
        .expect("the reader ran")
        .expect("open")
        .expect("ok");
    assert_eq!(event["message"]["id"], "gap");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_sessions_and_messages_stay_out_of_local_api() {
    let (world, _host, d) = setup(&[TGDRIVE]).await;
    let at = days_ago(0) - 60_000;
    let mut ops = session("live", at, None);
    ops.push(message("m-sent", "live", true, at + 1_000));
    world.write(TGDRIVE, ops);

    // Journal one refused plain message in `live` and one refused new
    // conversation `refused-chat` directly in the replica outcome table.
    let path = world.replica_path(TGDRIVE);
    let journal = |commit: &str, rows: &[(&str, Value)]| {
        let operations: Vec<Value> = rows
            .iter()
            .map(|(table, values)| {
                json!({
                    "table": table,
                    "rowId": values["id"].as_str().expect("id"),
                    "op": "upsert",
                    "baseVersion": null,
                    "values": values,
                    "insert": false,
                })
            })
            .collect();
        let results = json!([{
            "status": "error",
            "rejection": {
                "clientCommitId": commit,
                "opIndex": 0,
                "code": "sync.scope_revoked",
                "message": "scope revoked",
                "retryable": false,
                "details": null,
                "operation": null,
            }
        }]);
        let conn = rusqlite::Connection::open(&path).expect("db");
        conn.execute(
            "INSERT INTO _syncular_commit_outcomes(client_commit_id, status, resolution, \
             recorded_at_ms, results_json, operations_json) \
             VALUES (?1, 'rejected', 'active', 1, ?2, ?3)",
            rusqlite::params![
                commit,
                results.to_string(),
                Value::Array(operations).to_string()
            ],
        )
        .expect("journal");
    };

    let month = keeper_hq_client::sessions::month(at + 2_000);
    journal(
        "c-refused-msg",
        &[(
            "messages",
            json!({
                "id": "m-refused",
                "session_id": "live",
                "page_key": keeper_hq_client::sessions::page_key("live", &month),
                "role": "person",
                "body": "never reached server",
                "created_at_ms": at + 2_000,
                "author_actor": ANA,
                "author_client": "ana.1",
            }),
        )],
    );
    journal(
        "c-refused-session",
        &[
            (
                "sessions",
                json!({
                    "id": "refused-chat",
                    "title": "not sent chat",
                    "status": "open",
                    "agent_actor": "nixie",
                    "created_by_actor": ANA,
                    "created_by_client": "ana.1",
                    "parent_session": null,
                    "invite": "[]",
                    "archived": false,
                    "created_at_ms": at + 3_000,
                    "last_activity_ms": at + 3_000,
                    "author_actor": ANA,
                    "author_client": "ana.1",
                }),
            ),
            (
                "messages",
                json!({
                    "id": "m-refused-chat",
                    "session_id": "refused-chat",
                    "page_key": keeper_hq_client::sessions::page_key("refused-chat", &month),
                    "role": "person",
                    "body": "unsent first line",
                    "created_at_ms": at + 3_000,
                    "author_actor": ANA,
                    "author_client": "ana.1",
                }),
            ),
        ],
    );

    let list = call(&d, "sessions.list", json!({"target": target(TGDRIVE)}))
        .await
        .expect("listed");
    assert_eq!(
        ids(&list, "sessions", "id"),
        ["live"],
        "sessions.list must not expose refused new conversations as active sessions"
    );

    let read_live = call(
        &d,
        "sessions.read",
        json!({"target": target(TGDRIVE), "session": "live"}),
    )
    .await
    .expect("read live");
    assert_eq!(
        ids(&read_live, "messages", "id"),
        ["m-sent"],
        "sessions.read must not expose refused messages as sent messages"
    );

    let read_refused = call(
        &d,
        "sessions.read",
        json!({"target": target(TGDRIVE), "session": "refused-chat"}),
    )
    .await
    .expect_err("refused new conversation is NOT_FOUND");
    assert_eq!(read_refused.code, ErrorCode::NotFound);

    let mut follow_refused = d.watch(
        Door::Cli,
        "sessions.follow",
        json!({"target": target(TGDRIVE), "session": "refused-chat"}),
    );
    let err = tokio::time::timeout(Duration::from_secs(2), follow_refused.next())
        .await
        .expect("ends promptly")
        .expect("item")
        .expect_err("refused new conversation cannot be followed");
    assert_eq!(err.code, ErrorCode::NotFound);
}
