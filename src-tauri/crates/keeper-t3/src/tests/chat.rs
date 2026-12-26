//! Story 2.4 (C2-REQ-10, C2-REQ-11, C2-REQ-12): sending with one command id
//! across a dropped connection, stopping a turn, and following a conversation's
//! protocol 2 live stream against the scripted fake T3.

use std::collections::HashSet;
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_ports::companion::{
    BoxStream, CompanionError, CompanionServer, Pending, Role, RunPhase, ThreadDelta, ThreadItem,
    ThreadWatchEvent, ToolCallStatus,
};
use serde_json::{json, Value};

use super::connected;
use super::fake::{fixture, lock};

async fn next_event(stream: &mut BoxStream<'static, ThreadWatchEvent>) -> Option<ThreadWatchEvent> {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("the thread stream answers")
}

/// C2-REQ-10: one command id per send; when the connection drops after the
/// server received (and applied) the first attempt, keeper retries with the
/// exact same `commandId` and `messageId` so the server sends the message once.
#[tokio::test]
async fn send_retries_with_same_command_id_after_dropped_connection_and_applies_once() {
    let (scene, provider) = connected().await;
    let applied = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_ids = Arc::new(Mutex::new(HashSet::<String>::new()));
    let attempts = Arc::new(AtomicUsize::new(0));

    let applied_ws = Arc::clone(&applied);
    let seen_ws = Arc::clone(&seen_ids);
    let attempts_ws = Arc::clone(&attempts);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        if frame["tag"] != "orchestration.dispatchCommand" {
            return;
        }
        let payload = &frame["payload"];
        let cmd_id = payload["commandId"].as_str().unwrap_or_default().to_owned();
        let text = payload["text"].as_str().unwrap_or_default().to_owned();
        // Simulate T3's command-id deduplication: record only on first sight.
        if lock(&seen_ws).insert(cmd_id.clone()) {
            lock(&applied_ws).push((cmd_id, text));
        }
        // First attempt: drop the socket before sending `Exit` (connection lost).
        if attempts_ws.fetch_add(1, Ordering::SeqCst) == 0 {
            return;
        }
        ws.exit(&frame["id"], &json!({ "sequence": 44 }));
    });

    let command_id = "10000000-0000-4000-8000-000000000099";
    let message_id = "00000000-0000-4000-8000-000000001099";
    let thread_id = "00000000-0000-4000-8000-000000000011";
    let seq = provider
        .send_message(thread_id, command_id, message_id, "Say hello again")
        .await
        .expect("retry succeeds");
    assert_eq!(seq, 44);

    // Exactly two wire attempts, both carrying the exact same commandId & messageId.
    let dispatches = scene.server.requested("orchestration.dispatchCommand");
    assert_eq!(dispatches.len(), 2);
    let recorded = &fixture("ws-message-dispatch")["call"][0]["frame"]["payload"];
    for dispatch in &dispatches {
        let payload = &dispatch["payload"];
        assert_eq!(payload["type"], recorded["type"]);
        assert_eq!(payload["createdBy"], recorded["createdBy"]);
        assert_eq!(payload["creationSource"], recorded["creationSource"]);
        assert_eq!(payload["attachments"], recorded["attachments"]);
        assert_eq!(payload["dispatchMode"], recorded["dispatchMode"]);
        assert_eq!(payload["threadId"], thread_id);
        assert_eq!(payload["commandId"], command_id);
        assert_eq!(payload["messageId"], message_id);
        assert_eq!(payload["text"], "Say hello again");
    }
    // Applied exactly once despite the dropped socket and retry.
    assert_eq!(
        *lock(&applied),
        vec![(command_id.to_owned(), "Say hello again".to_owned())]
    );
}

/// C2-REQ-12: stopping a turn dispatches `thread.stop` with one command id,
/// retrying after a dropped socket with the same id.
#[tokio::test]
async fn stop_thread_dispatches_and_retries_with_same_command_id() {
    let (scene, provider) = connected().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_ws = Arc::clone(&attempts);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        if attempts_ws.fetch_add(1, Ordering::SeqCst) == 0 {
            return;
        }
        ws.exit(&frame["id"], &json!({ "sequence": 115 }));
    });

    let command_id = "10000000-0000-4000-8000-000000000015";
    let thread_id = "00000000-0000-4000-8000-000000000013";
    let seq = provider
        .stop_thread(thread_id, command_id)
        .await
        .expect("stop succeeds");
    assert_eq!(seq, 115);

    let dispatches = scene.server.requested("orchestration.dispatchCommand");
    assert_eq!(dispatches.len(), 2);
    let recorded = &fixture("ws-thread-stop")["call"][0]["frame"]["payload"];
    for dispatch in &dispatches {
        assert_eq!(dispatch["payload"]["type"], recorded["type"]);
        assert_eq!(dispatch["payload"]["threadId"], thread_id);
        assert_eq!(dispatch["payload"]["commandId"], command_id);
    }
}

/// C2-REQ-11, C2-REQ-12: `watch_thread` decodes snapshots (messages, tool calls,
/// pending approvals, errors, skipping unknown items) and streams recorded
/// `text-delta`, `turn-item.updated`, and `run.updated` events, reconnecting
/// after a dropped socket and closing when dropped.
#[tokio::test]
async fn watch_thread_decodes_snapshot_and_streams_recorded_text_deltas() {
    let (scene, provider) = connected().await;
    let approval_item = fixture("ws-approval-respond")["transcriptItem"].clone();
    let live_items: Vec<Value> = fixture("ws-subscribe-thread-text-deltas")["live"]
        .as_array()
        .expect("live items")
        .clone();

    let connections = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicBool::new(false));
    let conn_ws = Arc::clone(&connections);
    let closed_ws = Arc::clone(&closed);
    let live_ws = live_items.clone();
    let approval_ws = approval_item.clone();

    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        if frame["tag"] != "orchestration.subscribeThread" {
            return;
        }
        let id = frame["id"].clone();
        if conn_ws.fetch_add(1, Ordering::SeqCst) == 0 {
            let snapshot = json!({
                "kind": "snapshot",
                "snapshotSequence": 500,
                "projection": {
                    "thread": {
                        "id": "00000000-0000-4000-8000-000000000011",
                        "title": "First thread",
                        "status": "running",
                        "activeRunId": "run:1"
                    },
                    "runs": [{ "id": "run:1", "ordinal": 1, "status": "running" }],
                    "visibleTurnItems": [
                        {
                            "position": 0,
                            "visibility": "local",
                            "sourceThreadId": "00000000-0000-4000-8000-000000000011",
                            "item": {
                                "id": "ti-1",
                                "type": "user_message",
                                "messageId": "m-user-1",
                                "text": "Inspect repo",
                                "createdAt": "2026-12-22T10:55:24.000Z",
                                "attachments": []
                            }
                        },
                        {
                            "position": 1,
                            "visibility": "local",
                            "sourceThreadId": "00000000-0000-4000-8000-000000000011",
                            "item": {
                                "id": "ti-tool-1",
                                "type": "command_execution",
                                "title": "List files",
                                "input": "ls -la",
                                "status": "completed",
                                "startedAt": "2026-12-22T10:55:25.000Z"
                            }
                        },
                        {
                            "position": 2,
                            "visibility": "local",
                            "sourceThreadId": "00000000-0000-4000-8000-000000000011",
                            "item": {
                                "id": "ti-unknown",
                                "type": "some_future_item_type"
                            }
                        },
                        approval_ws,
                    ]
                }
            });
            ws.chunk(&id, json!([snapshot, { "kind": "synchronized" }]));
            ws.chunk(&id, Value::Array(live_ws.clone()));
            std::thread::sleep(Duration::from_millis(80));
            // Drop socket to verify reconnect with afterSequence.
            return;
        }
        ws.chunk(&id, json!([{ "kind": "synchronized" }]));
        ws.hold();
        closed_ws.store(true, Ordering::SeqCst);
    });

    let mut stream = provider.watch_thread("00000000-0000-4000-8000-000000000011");

    // 1. Opening snapshot.
    let ThreadWatchEvent::Snapshot(snap) = next_event(&mut stream).await.expect("snapshot") else {
        panic!("expected snapshot first");
    };
    assert_eq!(snap.sequence, 500);
    assert_eq!(snap.title, "First thread");
    assert_eq!(snap.run_phase, RunPhase::Waiting);
    let pending = snap.pending.as_ref().expect("pending approval");
    assert_eq!(pending.kind, Pending::Approval);
    assert_eq!(pending.prompt.as_deref(), Some("ls"));
    assert_eq!(snap.items.len(), 3, "unknown item ignored");
    assert!(matches!(
        &snap.items[0],
        ThreadItem::Message { role: Role::Person, text, .. } if text == "Inspect repo"
    ));
    assert!(matches!(
        &snap.items[1],
        ThreadItem::ToolCall(tc)
            if tc.name == "command_execution"
                && tc.title.as_deref() == Some("List files")
                && tc.status == ToolCallStatus::Completed
    ));
    assert!(matches!(&snap.items[2], ThreadItem::PendingApproval(_)));

    // 2. Synchronized -> Live.
    assert_eq!(
        next_event(&mut stream).await,
        Some(ThreadWatchEvent::Live { sequence: 500 })
    );

    // 3. Recorded live text deltas & run transitions until socket drops.
    let mut text_chunks = Vec::new();
    let mut saw_completed_run = false;
    loop {
        match next_event(&mut stream).await.expect("event") {
            ThreadWatchEvent::Delta { delta, .. } => match delta {
                ThreadDelta::TextDelta { chunk, done, .. } => {
                    if !chunk.is_empty() {
                        text_chunks.push(chunk);
                    }
                    if done {
                        text_chunks.push("<done>".to_owned());
                    }
                }
                ThreadDelta::RunState {
                    phase: RunPhase::Completed,
                    ..
                } => {
                    saw_completed_run = true;
                }
                _ => {}
            },
            ThreadWatchEvent::Lost(CompanionError::Unreachable) => break,
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(saw_completed_run);
    assert_eq!(
        text_chunks,
        vec![
            "Part 2 of the answer.\n\n",
            "Part 3 of the answer.\n\nPart 4 of the answer.\n\n",
            "Part 5 of the answer.\n\n",
            "Part 6 of the answer.\n\n",
            "<done>",
        ]
    );

    // 4. Reconnected and resumed from last sequence.
    assert_eq!(
        next_event(&mut stream).await,
        Some(ThreadWatchEvent::Live { sequence: 547 })
    );
    let subs = scene.server.requested("orchestration.subscribeThread");
    assert_eq!(subs.len(), 2);
    assert_eq!(subs[0]["payload"]["acceptTextDeltas"], true);
    assert!(subs[0]["payload"].get("afterSequence").is_none());
    assert_eq!(subs[1]["payload"]["afterSequence"], 547);

    // 5. Dropping stream closes socket.
    drop(stream);
    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("thread watch socket stayed open after drop");
}

/// A4-REQ-01: every request that waits is named, not the one alone that the
/// row shows; one that was answered is not.
#[test]
fn a_snapshot_names_every_request_that_waits() {
    let frame = json!({
        "kind": "snapshot",
        "snapshotSequence": 7,
        "projection": {
            "thread": { "id": "t1" },
            "runtimeRequests": [
                { "id": "question", "kind": "user_input", "status": "pending" },
                { "id": "approval", "kind": "command", "status": "pending" },
                { "id": "answered", "kind": "command", "status": "resolved" },
                { "kind": "command", "status": "pending" }
            ],
            "visibleTurnItems": [
                { "position": 0, "item": { "id": "card", "type": "secret_request", "status": "waiting" } },
                { "position": 1, "item": { "id": "given", "type": "secret_request", "status": "completed" } },
                { "position": 2, "item": { "id": "tool", "type": "command_execution", "status": "waiting" } }
            ],
            "turnItems": [{ "id": "card", "type": "secret_request", "status": "waiting" }]
        }
    });
    let snapshot = crate::decode::thread_snapshot("t1", &frame).expect("read");
    assert_eq!(snapshot.waiting, ["approval", "card", "question"]);
}
