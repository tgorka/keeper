//! Story 3.3 (`CompanionServer::neighbour_facts`): one-shot opening-snapshot
//! reads against the local scripted T3 socket, recorded empty fixture replays,
//! and clearly synthetic positive, hostile and bounded-decoding tests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_ports::companion::{
    AboutSubjectLink, CompanionError, CompanionServer, NeighbourCheckpointFile, NeighbourFacts,
    NeighbourNoteToken, NeighbourPull, Redacted, Redactor, WorktreeBase,
};
use serde_json::{json, Value};

use super::fake::{at, body, fixture, ENVIRONMENT};
use super::{connected, provider_timed};
use crate::neighbours::{decode_projection, decode_snapshot};

const THREAD_ID: &str = "00000000-0000-4000-8000-000000000011";
const PROJECT_ID: &str = "00000000-0000-4000-8000-000000000001";
const SCOPE_ID: &str = "checkpoint-scope:synthetic:root";
const SCOPE_CWD: &str = "/synthetic/workspace/demo";
const DEFAULT_DEADLINE: Duration = Duration::from_secs(10);

fn always_eligible() -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(|| true)
}

fn synthetic_scope(id: &str, thread_id: &str, kind: &str, cwd: &str) -> Value {
    json!({
        "id": id,
        "threadId": thread_id,
        "runId": "run:1",
        "kind": kind,
        "cwd": cwd,
        "createdAt": "2026-12-22T10:00:00.000Z"
    })
}

fn synthetic_checkpoint(
    id: &str,
    thread_id: &str,
    scope_id: &str,
    run_id: &str,
    status: &str,
    files: &[&str],
    captured_at: &str,
) -> Value {
    let entries: Vec<Value> = files
        .iter()
        .map(|path| json!({ "path": path, "kind": "modified", "additions": 3, "deletions": 1 }))
        .collect();
    json!({
        "id": id,
        "threadId": thread_id,
        "scopeId": scope_id,
        "runId": run_id,
        "status": status,
        "files": entries,
        "capturedAt": captured_at
    })
}

fn synthetic_checkpoint_item(
    position: u64,
    thread_id: &str,
    checkpoint_id: &str,
    scope_id: &str,
    run_id: &str,
    at_iso: &str,
) -> Value {
    json!({
        "position": position,
        "visibility": "local",
        "sourceThreadId": thread_id,
        "item": {
            "id": format!("ti-cp-{position}"),
            "threadId": thread_id,
            "runId": run_id,
            "type": "checkpoint",
            "status": "completed",
            "checkpointId": checkpoint_id,
            "scopeId": scope_id,
            "startedAt": at_iso,
            "completedAt": at_iso,
            "updatedAt": at_iso,
            "files": []
        }
    })
}

fn synthetic_user_item(
    position: u64,
    thread_id: &str,
    source: &str,
    text: &str,
    at_iso: &str,
) -> Value {
    json!({
        "position": position,
        "visibility": "local",
        "sourceThreadId": thread_id,
        "item": {
            "id": format!("ti-msg-{position}"),
            "threadId": thread_id,
            "type": "user_message",
            "status": "completed",
            "createdBy": "user",
            "creationSource": source,
            "text": text,
            "createdAt": at_iso,
            "attachments": []
        }
    })
}

fn snapshot_frame(projection: Value) -> Value {
    json!({
        "kind": "snapshot",
        "snapshotSequence": 11,
        "projection": projection
    })
}

// ---- Recorded empty fixture replays ----------------------------------------

/// Replays the recorded T3 0.1.17 empty fixtures (`ws-launch-thread-retry.json`,
/// `ws-subscribe-thread-whole-items.json` snapshot envelope keys, and
/// `http-shell.json` thread shape): missing checkpoints and `command_execution`'s
/// `outputOmitted` yield empty facts with `partial == false`.
#[test]
fn recorded_empty_fixtures_decode_cleanly_with_no_facts() {
    let subscribe_shape = fixture("ws-subscribe-thread-whole-items");
    assert_eq!(subscribe_shape["first"][0]["kind"], "snapshot");
    assert_eq!(
        subscribe_shape["first"][0]["keys"],
        json!(["kind", "snapshotSequence", "projection"])
    );

    let launch = fixture("ws-launch-thread-retry");
    let projection = launch[1]["frame"]["exit"]["value"]["projection"].clone();
    assert_eq!(projection["thread"]["id"], THREAD_ID);
    assert_eq!(projection["thread"]["projectId"], PROJECT_ID);

    let frame = snapshot_frame(projection);
    let facts = decode_snapshot(THREAD_ID, PROJECT_ID, &frame).expect("recorded projection");
    assert_eq!(facts, NeighbourFacts::default());
    assert!(!facts.partial);

    // Recorded shell thread shape (null worktreePath, empty pullRequests).
    let shell_thread = body("http-shell")["threads"][0].clone();
    let shell_thread_id = shell_thread["id"].as_str().expect("thread id");
    let shell_project_id = shell_thread["projectId"].as_str().expect("project id");
    let shell_projection = json!({
        "thread": shell_thread,
        "visibleTurnItems": [],
        "checkpoints": [],
        "checkpointScopes": [],
    });
    let shell_facts = decode_projection(shell_thread_id, shell_project_id, &shell_projection)
        .expect("recorded shell thread");
    assert_eq!(shell_facts, NeighbourFacts::default());
}

/// Sends one matching `orchestration.subscribeThread` request, reads the
/// recorded empty projection as the opening `kind == "snapshot"` chunk, and
/// immediately closes the socket WITHOUT waiting for `synchronized` or calling
/// HTTP transcript routes.
#[tokio::test]
async fn recorded_opening_snapshot_over_socket_closes_immediately_without_synchronized() {
    let (scene, provider) = connected().await;
    let projection =
        fixture("ws-launch-thread-retry")[1]["frame"]["exit"]["value"]["projection"].clone();
    let closed = Arc::new(AtomicBool::new(false));
    let closed_ws = Arc::clone(&closed);

    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        if frame["tag"] != "orchestration.subscribeThread" {
            return;
        }
        // Send ONLY the opening snapshot — never send `synchronized` or events.
        ws.chunk(&frame["id"], json!([snapshot_frame(projection.clone())]));
        ws.hold();
        closed_ws.store(true, Ordering::SeqCst);
    });

    let facts = provider
        .neighbour_facts(
            ENVIRONMENT,
            THREAD_ID,
            PROJECT_ID,
            DEFAULT_DEADLINE,
            always_eligible(),
        )
        .await
        .expect("opening snapshot decoded");
    assert_eq!(facts, NeighbourFacts::default());

    let subs = scene.server.requested("orchestration.subscribeThread");
    assert_eq!(subs.len(), 1);
    assert_eq!(
        subs[0]["payload"],
        json!({
            "threadId": THREAD_ID,
            "requestCompletionMarker": true,
        })
    );
    assert!(
        scene
            .server
            .requests()
            .iter()
            .all(|req| !req.path().contains("/transcript")),
        "neighbour_facts must never call HTTP transcript"
    );

    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("socket stayed open after opening snapshot was received");
}

// ---- Input validation & wire identity / error handling ---------------------

/// Invalid or empty ids are refused BEFORE opening any HTTP or WebSocket
/// connection.
#[tokio::test]
async fn invalid_inputs_are_rejected_before_any_socket_or_http_request() {
    let (scene, provider) = connected().await;
    let before = scene.server.requests().len();

    let too_long_thread = "t".repeat(513);
    for bad_thread in ["", ".", "..", "bad\nthread", too_long_thread.as_str()] {
        assert_eq!(
            provider
                .neighbour_facts(
                    ENVIRONMENT,
                    bad_thread,
                    PROJECT_ID,
                    DEFAULT_DEADLINE,
                    always_eligible(),
                )
                .await,
            Err(CompanionError::ThreadNotFound),
            "bad thread {bad_thread:?}"
        );
    }

    for bad_env in ["", "   ", "..", "env/slash", "env with spaces"] {
        assert_eq!(
            provider
                .neighbour_facts(
                    bad_env,
                    THREAD_ID,
                    PROJECT_ID,
                    DEFAULT_DEADLINE,
                    always_eligible(),
                )
                .await,
            Err(CompanionError::Protocol),
            "bad env {bad_env:?}"
        );
    }

    for bad_project in ["", "   ", ".", "..", "proj\x07bell"] {
        assert_eq!(
            provider
                .neighbour_facts(
                    ENVIRONMENT,
                    THREAD_ID,
                    bad_project,
                    DEFAULT_DEADLINE,
                    always_eligible(),
                )
                .await,
            Err(CompanionError::Protocol),
            "bad project {bad_project:?}"
        );
    }

    assert_eq!(scene.server.requests().len(), before);
    assert!(scene
        .server
        .requested("orchestration.subscribeThread")
        .is_empty());
}

/// Discovered environment mismatch aborts BEFORE sending
/// `orchestration.subscribeThread` (zero subscriptions) and drops the socket.
#[tokio::test]
async fn discovered_environment_mismatch_aborts_before_subscribing() {
    let (scene, provider) = connected().await;
    let closed = Arc::new(AtomicBool::new(false));
    let closed_ws = Arc::clone(&closed);

    scene.server.on_ws(move |ws| {
        ws.hold();
        closed_ws.store(true, Ordering::SeqCst);
    });

    let err = provider
        .neighbour_facts(
            "99999999-0000-4000-8000-000000000099",
            THREAD_ID,
            PROJECT_ID,
            DEFAULT_DEADLINE,
            always_eligible(),
        )
        .await
        .expect_err("environment mismatch must fail");
    assert_eq!(err, CompanionError::Protocol);
    assert!(
        scene
            .server
            .requested("orchestration.subscribeThread")
            .is_empty(),
        "must not subscribe when discovered environment does not match"
    );

    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("socket stayed open after environment mismatch");
}

/// Missing or mismatched `projection.thread.id` / `projection.thread.projectId`
/// fails closed with `CompanionError::Protocol` (no fallback to caller id).
#[tokio::test]
async fn mismatched_or_missing_snapshot_thread_or_project_id_returns_protocol() {
    let bad_threads = [
        json!({ "id": "other-thread-id", "projectId": PROJECT_ID }),
        json!({ "projectId": PROJECT_ID }),
        json!({ "id": THREAD_ID, "projectId": "other-project-id" }),
        json!({ "id": THREAD_ID }),
        json!({ "id": "", "projectId": PROJECT_ID }),
    ];

    for thread_obj in bad_threads {
        let (scene, provider) = connected().await;
        let payload = thread_obj.clone();
        scene.server.on_ws(move |ws| {
            let Some(frame) = ws.request() else { return };
            ws.chunk(
                &frame["id"],
                json!([snapshot_frame(json!({ "thread": payload }))]),
            );
            ws.hold();
        });
        assert_eq!(
            provider
                .neighbour_facts(
                    ENVIRONMENT,
                    THREAD_ID,
                    PROJECT_ID,
                    DEFAULT_DEADLINE,
                    always_eligible(),
                )
                .await,
            Err(CompanionError::Protocol),
            "thread object {thread_obj}"
        );
    }
}

/// Maps `"not found"` Exit refusal to `ThreadNotFound`, other Exit refusals to
/// `Refused`, `synchronized` without an opening snapshot to `Protocol`, ignores
/// unrelated frames before the snapshot, and honours the request deadline.
#[tokio::test]
async fn exit_refusals_missing_snapshot_unrelated_frames_and_deadline() {
    // 1. "not found" Exit -> ThreadNotFound.
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        let Some(frame) = ws.request() else { return };
        ws.send(&json!({
            "_tag": "Exit",
            "requestId": frame["id"],
            "exit": {
                "_tag": "Failure",
                "cause": [{ "_tag": "Fail", "error": { "message": "Thread not found" } }]
            }
        }));
    });
    assert_eq!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                DEFAULT_DEADLINE,
                always_eligible(),
            )
            .await,
        Err(CompanionError::ThreadNotFound)
    );

    // 2. Other Exit failure -> Refused.
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        let Some(frame) = ws.request() else { return };
        ws.send(&json!({
            "_tag": "Exit",
            "requestId": frame["id"],
            "exit": {
                "_tag": "Failure",
                "cause": [{ "_tag": "Fail", "error": { "message": "Insufficient scope" } }]
            }
        }));
    });
    assert!(matches!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                DEFAULT_DEADLINE,
                always_eligible(),
            )
            .await,
        Err(CompanionError::Refused(_))
    ));

    // 3. `synchronized` with no opening snapshot -> Protocol.
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        let Some(frame) = ws.request() else { return };
        ws.chunk(&frame["id"], json!([{ "kind": "synchronized" }]));
        ws.hold();
    });
    assert_eq!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                DEFAULT_DEADLINE,
                always_eligible(),
            )
            .await,
        Err(CompanionError::Protocol)
    );

    // 4. Unrelated Pong and foreign requestId Chunk are ignored before our snapshot.
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        let Some(frame) = ws.request() else { return };
        ws.send(&json!({ "_tag": "Pong" }));
        ws.send(&json!({
            "_tag": "Chunk",
            "requestId": "other-request",
            "values": [snapshot_frame(json!({
                "thread": { "id": "wrong", "projectId": "wrong" }
            }))]
        }));
        ws.chunk(
            &frame["id"],
            json!([snapshot_frame(json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID }
            }))]),
        );
        ws.hold();
    });
    assert_eq!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                DEFAULT_DEADLINE,
                always_eligible(),
            )
            .await,
        Ok(NeighbourFacts::default())
    );

    // 5. Silent peer hits deadline promptly.
    let (scene, _) = connected().await;
    scene.server.on_ws(|ws| {
        if ws.request().is_none() {
            return;
        }
        ws.hold();
    });
    let timed = provider_timed(&scene, |timing| {
        timing.request = Duration::from_millis(300);
    });
    let started = Instant::now();
    assert_eq!(
        timed
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                DEFAULT_DEADLINE,
                always_eligible(),
            )
            .await,
        Err(CompanionError::Unreachable)
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

// ---- Synthetic positive test over local test socket ------------------------

/// Synthetic positive snapshot over the local test socket: extracts worktree,
/// ready checkpoints (including multiple runs sharing one `root_run` scope)
/// newest-first, explicit PRs newest-first, and subject + parenthesised + bare
/// `keeper://d/…` tokens newest-first without corrupting valid link characters.
#[tokio::test]
async fn synthetic_positive_snapshot_extracts_all_neighbour_facts_newest_first() {
    let (scene, provider) = connected().await;
    let projection = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "worktreePath": "/synthetic/worktrees/feature-a",
            "pullRequests": [
                {
                    "host": "github.com",
                    "repository": "acme/older",
                    "number": 10,
                    "url": "https://github.com/acme/older/pull/10",
                    "source": "linked",
                    "linkedAt": "2026-12-22T10:01:00.000Z"
                },
                {
                    "host": "github.com",
                    "repository": "acme/newest",
                    "number": 42,
                    "url": "https://github.com/acme/newest/pull/42",
                    "source": "linked",
                    "linkedAt": "2026-12-22T10:00:00.000Z",
                    "snapshot": { "updatedAt": "2026-12-22T10:05:00.000Z" }
                },
                {
                    "host": null,
                    "repository": "acme/no-time",
                    "number": 7,
                    "url": "https://github.com/acme/no-time/pull/7",
                    "source": "linked"
                }
            ]
        },
        "checkpointScopes": [
            synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)
        ],
        "checkpoints": [
            synthetic_checkpoint(
                "cp-1",
                THREAD_ID,
                SCOPE_ID,
                "run:1",
                "ready",
                &["src/old.rs"],
                "2026-12-22T10:01:00.000Z",
            ),
            // Second run reuses the same root_run scope (scope.runId == "run:1"),
            // and omits `capturedAt` to exercise item-timestamp fallback.
            {
                "id": "cp-2",
                "threadId": THREAD_ID,
                "scopeId": SCOPE_ID,
                "runId": "run:2",
                "status": "ready",
                "files": [
                    { "path": "src/new_a.rs", "kind": "modified" },
                    { "path": "src/new_b.rs", "kind": "added" }
                ]
            }
        ],
        // Deliberately unsorted by `position` (contiguous 0..=3) to verify sorting before reverse walk.
        "visibleTurnItems": [
            synthetic_checkpoint_item(3, THREAD_ID, "cp-2", SCOPE_ID, "run:2", "2026-12-22T10:04:00.000Z"),
            synthetic_user_item(
                0,
                THREAD_ID,
                "web",
                "About \"Design Doc\" (keeper://d/work/node/01JNODE01):\n\nCompare keeper://d/work/path/docs/spec(1).md and keeper://d/work/path/notes/v1.2",
                "2026-12-22T10:00:30.000Z",
            ),
            synthetic_checkpoint_item(1, THREAD_ID, "cp-1", SCOPE_ID, "run:1", "2026-12-22T10:01:00.000Z"),
            synthetic_user_item(
                2,
                THREAD_ID,
                "mobile",
                "Check (keeper://d/work/node/01JNODE02), (keeper://d/work/node/01JNODE03). Also (keeper://d/work/path/dir/file(2).md):",
                "2026-12-22T10:03:00.000Z",
            )
        ]
    });

    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        ws.chunk(
            &frame["id"],
            json!([
                snapshot_frame(projection.clone()),
                { "kind": "synchronized" }
            ]),
        );
        ws.hold();
    });

    let facts = provider
        .neighbour_facts(
            ENVIRONMENT,
            THREAD_ID,
            PROJECT_ID,
            DEFAULT_DEADLINE,
            always_eligible(),
        )
        .await
        .expect("synthetic positive snapshot");

    assert_eq!(
        facts.worktree,
        WorktreeBase::Explicit("/synthetic/worktrees/feature-a".to_owned())
    );
    assert!(!facts.partial);

    assert_eq!(
        facts.checkpoint_files,
        vec![
            NeighbourCheckpointFile {
                scope_cwd: SCOPE_CWD.to_owned(),
                path: "src/new_a.rs".to_owned(),
                at_ms: at("2026-12-22T10:04:00.000Z"),
            },
            NeighbourCheckpointFile {
                scope_cwd: SCOPE_CWD.to_owned(),
                path: "src/new_b.rs".to_owned(),
                at_ms: at("2026-12-22T10:04:00.000Z"),
            },
            NeighbourCheckpointFile {
                scope_cwd: SCOPE_CWD.to_owned(),
                path: "src/old.rs".to_owned(),
                at_ms: at("2026-12-22T10:01:00.000Z"),
            },
        ]
    );

    assert_eq!(
        facts.pulls,
        vec![
            NeighbourPull {
                host: Some("github.com".to_owned()),
                repository: "acme/newest".to_owned(),
                number: 42,
                url: "https://github.com/acme/newest/pull/42".to_owned(),
                at_ms: at("2026-12-22T10:05:00.000Z"),
            },
            NeighbourPull {
                host: Some("github.com".to_owned()),
                repository: "acme/older".to_owned(),
                number: 10,
                url: "https://github.com/acme/older/pull/10".to_owned(),
                at_ms: at("2026-12-22T10:01:00.000Z"),
            },
            NeighbourPull {
                host: None,
                repository: "acme/no-time".to_owned(),
                number: 7,
                url: "https://github.com/acme/no-time/pull/7".to_owned(),
                at_ms: 0,
            },
        ]
    );

    assert_eq!(
        facts.note_tokens,
        vec![
            // Position 2 (newer mobile message) first:
            NeighbourNoteToken {
                token: "keeper://d/work/node/01JNODE02".to_owned(),
                at_ms: at("2026-12-22T10:03:00.000Z"),
            },
            NeighbourNoteToken {
                token: "keeper://d/work/node/01JNODE03".to_owned(),
                at_ms: at("2026-12-22T10:03:00.000Z"),
            },
            NeighbourNoteToken {
                token: "keeper://d/work/path/dir/file(2).md".to_owned(),
                at_ms: at("2026-12-22T10:03:00.000Z"),
            },
            // Position 0 (older web message) next:
            NeighbourNoteToken {
                token: "keeper://d/work/node/01JNODE01".to_owned(),
                at_ms: at("2026-12-22T10:00:30.000Z"),
            },
            NeighbourNoteToken {
                token: "keeper://d/work/path/docs/spec(1).md".to_owned(),
                at_ms: at("2026-12-22T10:00:30.000Z"),
            },
            NeighbourNoteToken {
                token: "keeper://d/work/path/notes/v1.2".to_owned(),
                at_ms: at("2026-12-22T10:00:30.000Z"),
            },
        ]
    );

    assert_eq!(
        facts.explicit_subjects,
        vec![AboutSubjectLink {
            domain: "work".to_owned(),
            node_id: "01JNODE01".to_owned(),
            uri: "keeper://d/work/node/01JNODE01".to_owned(),
        }]
    );
}

// ---- Hostile checkpoint filtering & omission flags -------------------------

/// Rejects `file_change` tools, diffs, `missing`/`error`/`stale` checkpoints,
/// `conversationOnly: true`, mismatched scopeId/runId/threadId, non-`root_run`
/// scopes, running checkpoint items, and inherited items.
#[test]
fn hostile_checkpoints_and_tool_diffs_are_filtered_out() {
    let other_thread = "00000000-0000-4000-8000-000000000099";
    let projection = json!({
        "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
        "checkpointScopes": [
            synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD),
            synthetic_scope("scope-nested", THREAD_ID, "subagent", SCOPE_CWD),
            synthetic_scope("scope-foreign-thread", other_thread, "root_run", SCOPE_CWD),
            synthetic_scope("scope-empty-cwd", THREAD_ID, "root_run", "   ")
        ],
        "checkpoints": [
            synthetic_checkpoint("cp-ok", THREAD_ID, SCOPE_ID, "run:ok", "ready", &["src/good.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-missing", THREAD_ID, SCOPE_ID, "run:m", "missing", &["src/missing.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-error", THREAD_ID, SCOPE_ID, "run:e", "error", &["src/error.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-stale", THREAD_ID, SCOPE_ID, "run:s", "stale", &["src/stale.rs"], "2026-12-22T10:00:00.000Z"),
            {
                "id": "cp-conv-only",
                "threadId": THREAD_ID,
                "scopeId": SCOPE_ID,
                "runId": "run:c",
                "status": "ready",
                "conversationOnly": true,
                "files": [{ "path": "src/conv.rs" }]
            },
            synthetic_checkpoint("cp-wrong-run", THREAD_ID, SCOPE_ID, "run:other", "ready", &["src/wrong_run.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-wrong-scope", THREAD_ID, "other-scope", "run:ws", "ready", &["src/wrong_scope.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-wrong-thread", other_thread, SCOPE_ID, "run:wt", "ready", &["src/wrong_thread.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-nested", THREAD_ID, "scope-nested", "run:n", "ready", &["src/nested.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-foreign-scope", THREAD_ID, "scope-foreign-thread", "run:fs", "ready", &["src/foreign_scope.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-empty-cwd", THREAD_ID, "scope-empty-cwd", "run:ec", "ready", &["src/empty_cwd.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-inherited", THREAD_ID, SCOPE_ID, "run:inh", "ready", &["src/inherited.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-running", THREAD_ID, SCOPE_ID, "run:run", "ready", &["src/running.rs"], "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint("cp-unreferenced", THREAD_ID, SCOPE_ID, "run:unref", "ready", &["src/unref.rs"], "2026-12-22T10:00:00.000Z")
        ],
        "visibleTurnItems": [
            // `file_change` tool item must be ignored completely.
            {
                "position": 0,
                "visibility": "local",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-fc",
                    "threadId": THREAD_ID,
                    "type": "file_change",
                    "status": "completed",
                    "fileName": "src/from_tool.rs",
                    "changes": [{ "operation": "edit", "path": "src/from_tool_change.rs" }],
                    "diff": "--- a/src/from_diff.rs\n+++ b/src/from_diff.rs"
                }
            },
            synthetic_checkpoint_item(1, THREAD_ID, "cp-ok", SCOPE_ID, "run:ok", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(2, THREAD_ID, "cp-missing", SCOPE_ID, "run:m", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(3, THREAD_ID, "cp-error", SCOPE_ID, "run:e", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(4, THREAD_ID, "cp-stale", SCOPE_ID, "run:s", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(5, THREAD_ID, "cp-conv-only", SCOPE_ID, "run:c", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(6, THREAD_ID, "cp-wrong-run", SCOPE_ID, "run:expected", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(7, THREAD_ID, "cp-wrong-scope", SCOPE_ID, "run:ws", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(8, THREAD_ID, "cp-wrong-thread", SCOPE_ID, "run:wt", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(9, THREAD_ID, "cp-nested", "scope-nested", "run:n", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(10, THREAD_ID, "cp-foreign-scope", "scope-foreign-thread", "run:fs", "2026-12-22T10:00:00.000Z"),
            synthetic_checkpoint_item(11, THREAD_ID, "cp-empty-cwd", "scope-empty-cwd", "run:ec", "2026-12-22T10:00:00.000Z"),
            // Inherited visibility or foreign sourceThreadId or foreign item.threadId.
            {
                "position": 12,
                "visibility": "inherited",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-inh-1",
                    "threadId": THREAD_ID,
                    "runId": "run:inh",
                    "type": "checkpoint",
                    "status": "completed",
                    "checkpointId": "cp-inherited",
                    "scopeId": SCOPE_ID
                }
            },
            {
                "position": 13,
                "visibility": "local",
                "sourceThreadId": other_thread,
                "item": {
                    "id": "ti-inh-2",
                    "threadId": THREAD_ID,
                    "runId": "run:inh",
                    "type": "checkpoint",
                    "status": "completed",
                    "checkpointId": "cp-inherited",
                    "scopeId": SCOPE_ID
                }
            },
            {
                "position": 14,
                "visibility": "local",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-inh-3",
                    "threadId": other_thread,
                    "runId": "run:inh",
                    "type": "checkpoint",
                    "status": "completed",
                    "checkpointId": "cp-inherited",
                    "scopeId": SCOPE_ID
                }
            },
            // Non-completed checkpoint item.
            {
                "position": 15,
                "visibility": "local",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-running",
                    "threadId": THREAD_ID,
                    "runId": "run:run",
                    "type": "checkpoint",
                    "status": "running",
                    "checkpointId": "cp-running",
                    "scopeId": SCOPE_ID
                }
            }
        ]
    });

    let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("decoded");
    assert_eq!(facts.checkpoint_files.len(), 1);
    assert_eq!(facts.checkpoint_files[0].path, "src/good.rs");
    assert!(!facts.partial);
}

/// `filesOmitted: true` and `filesTotal` (integer or `{ count: 99 }`) exceeding
/// `checkpoint.files.len()` mark `partial = true`; exact match stays `false`.
#[test]
fn checkpoint_files_omitted_and_files_total_mark_partial() {
    let base = |item_extra: Value, cp_extra: Value| {
        let mut item = synthetic_checkpoint_item(
            0,
            THREAD_ID,
            "cp-1",
            SCOPE_ID,
            "run:1",
            "2026-12-22T10:00:00.000Z",
        );
        if let Some(obj) = item_extra.as_object() {
            for (k, v) in obj {
                item["item"][k] = v.clone();
            }
        }
        let mut cp = synthetic_checkpoint(
            "cp-1",
            THREAD_ID,
            SCOPE_ID,
            "run:1",
            "ready",
            &["src/a.rs"],
            "2026-12-22T10:00:00.000Z",
        );
        if let Some(obj) = cp_extra.as_object() {
            for (k, v) in obj {
                cp[k] = v.clone();
            }
        }
        json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [cp],
            "visibleTurnItems": [item]
        })
    };

    // Exact match: not partial.
    let exact = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &base(json!({}), json!({ "filesTotal": { "count": 1 } })),
    )
    .expect("exact");
    assert_eq!(exact.checkpoint_files.len(), 1);
    assert!(!exact.partial);

    // `item.filesOmitted == true` -> partial.
    let omitted = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &base(json!({ "filesOmitted": true }), json!({})),
    )
    .expect("omitted");
    assert_eq!(omitted.checkpoint_files.len(), 1);
    assert!(omitted.partial);

    // `checkpoint.filesTotal: { count: 99 }` -> partial.
    let total_obj = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &base(json!({}), json!({ "filesTotal": { "count": 99 } })),
    )
    .expect("total obj");
    assert_eq!(total_obj.checkpoint_files.len(), 1);
    assert!(total_obj.partial);

    // `checkpoint.filesTotal: 5` -> partial.
    let total_int = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &base(json!({}), json!({ "filesTotal": 5 })),
    )
    .expect("total int");
    assert!(total_int.partial);

    // `item.filesTotal: { count: 3 }` -> partial.
    let item_total = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &base(json!({ "filesTotal": { "count": 3 } }), json!({})),
    )
    .expect("item total");
    assert!(item_total.partial);
}

// ---- Hostile PR filtering & legacy linkedPullRequest fallback --------------

/// Excludes `stack-dismissed`, ignores `branchPullRequest`, and falls back to
/// same-project `linkedPullRequest` ONLY when `pullRequests` is absent (not
/// empty or explicit `null`).
#[test]
fn pulls_filter_stack_dismissed_branch_pr_and_gate_linked_pull_request_fallback() {
    // 1. Explicit `pullRequests` excludes `stack-dismissed`, ignores `linkedPullRequest` & `branchPullRequest`.
    let explicit = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "pullRequests": [
                {
                    "host": "github.com",
                    "repository": "acme/repo",
                    "number": 12,
                    "url": "https://github.com/acme/repo/pull/12",
                    "source": "stack-dismissed",
                    "linkedAt": "2026-12-22T10:05:00.000Z"
                },
                {
                    "host": "github.com",
                    "repository": "acme/repo",
                    "number": 11,
                    "url": "https://github.com/acme/repo/pull/11",
                    "source": "linked",
                    "linkedAt": "2026-12-22T10:02:00.000Z"
                },
                // Malformed (zero number) skipped.
                {
                    "host": "github.com",
                    "repository": "acme/repo",
                    "number": 0,
                    "url": "https://github.com/acme/repo/pull/0"
                }
            ],
            "linkedPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/legacy",
                "number": 99,
                "url": "https://github.com/acme/legacy/pull/99"
            },
            "branchPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/branch",
                "number": 77,
                "url": "https://github.com/acme/branch/pull/77"
            }
        }
    });
    let facts = decode_projection(THREAD_ID, PROJECT_ID, &explicit).expect("explicit");
    assert_eq!(facts.pulls.len(), 1);
    assert_eq!(facts.pulls[0].number, 11);
    assert!(!facts.partial);

    // 2. Empty `pullRequests: []` MUST NOT fall back to `linkedPullRequest`.
    let empty_list = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "pullRequests": [],
            "linkedPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/legacy",
                "number": 99,
                "url": "https://github.com/acme/legacy/pull/99"
            }
        }
    });
    let facts = decode_projection(THREAD_ID, PROJECT_ID, &empty_list).expect("empty list");
    assert!(facts.pulls.is_empty());
    assert!(!facts.partial);

    // 3. Absent `pullRequests` falls back to same-project `linkedPullRequest`.
    let absent_case = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "linkedPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/legacy",
                "number": 99,
                "url": "https://github.com/acme/legacy/pull/99"
            },
            "branchPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/branch",
                "number": 77,
                "url": "https://github.com/acme/branch/pull/77"
            }
        }
    });
    let facts = decode_projection(THREAD_ID, PROJECT_ID, &absent_case).expect("legacy");
    assert_eq!(facts.pulls.len(), 1);
    assert_eq!(facts.pulls[0].repository, "acme/legacy");
    assert_eq!(facts.pulls[0].number, 99);
    assert_eq!(facts.pulls[0].host, None);
    assert!(!facts.partial);

    // 4. Explicit `pullRequests: null` MUST NOT fall back to `linkedPullRequest` and marks partial.
    let explicit_null = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "pullRequests": null,
            "linkedPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/legacy",
                "number": 99,
                "url": "https://github.com/acme/legacy/pull/99"
            }
        }
    });
    let facts = decode_projection(THREAD_ID, PROJECT_ID, &explicit_null).expect("explicit null");
    assert!(facts.pulls.is_empty());
    assert!(facts.partial);

    // 5. `linkedPullRequest` for another project is ignored.
    let wrong_project = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "linkedPullRequest": {
                "projectId": "other-project",
                "repository": "acme/legacy",
                "number": 99,
                "url": "https://github.com/acme/legacy/pull/99"
            }
        }
    });
    let facts = decode_projection(THREAD_ID, PROJECT_ID, &wrong_project).expect("wrong project");
    assert!(facts.pulls.is_empty());

    // 6. `branchPullRequest` alone is always ignored.
    let branch_only = json!({
        "thread": {
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "branchPullRequest": {
                "projectId": PROJECT_ID,
                "repository": "acme/branch",
                "number": 77,
                "url": "https://github.com/acme/branch/pull/77"
            }
        }
    });
    let facts = decode_projection(THREAD_ID, PROJECT_ID, &branch_only).expect("branch only");
    assert!(facts.pulls.is_empty());
}

// ---- Hostile user-message & note-token filtering ---------------------------

/// Scans ONLY completed local `web`/`mobile` user messages without disallowed
/// provenance; ignores assistant messages, tools, attachments, inherited items,
/// non-`keeper://d/` links, and marks `partial = true` on `textOmitted`.
#[test]
fn note_tokens_filter_provenance_roles_attachments_inherited_and_omitted_text() {
    let other_thread = "00000000-0000-4000-8000-000000000099";
    let with_extra = |position: u64, key: &str, value: Value, token: &str| {
        let mut entry = synthetic_user_item(
            position,
            THREAD_ID,
            "web",
            token,
            "2026-12-22T10:00:00.000Z",
        );
        entry["item"][key] = value;
        entry
    };

    let mut allowed = synthetic_user_item(
        13,
        THREAD_ID,
        "web",
        "keeper://d/work/node/01JALLOWED keeper://view/river keeper://notes/1 prefix(keeper://d/work/node/embedded) (keeper://d/work/node/unclosed",
        "2026-12-22T10:02:00.000Z",
    );
    allowed["item"]["senderThreadId"] = Value::Null;
    allowed["item"]["linkedSender"] = Value::Null;
    allowed["item"]["scheduledTaskId"] = Value::Null;
    allowed["item"]["idleCompaction"] = json!(false);
    allowed["item"]["workflowScript"] = Value::Null;
    allowed["item"]["attachments"] = json!([{ "name": "keeper://d/work/node/from-attachment" }]);

    let projection = json!({
        "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
        "visibleTurnItems": [
            // Assistant message ignored.
            {
                "position": 0,
                "visibility": "local",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-a",
                    "threadId": THREAD_ID,
                    "type": "assistant_message",
                    "status": "completed",
                    "text": "keeper://d/work/node/assistant"
                }
            },
            // Tool output ignored.
            {
                "position": 1,
                "visibility": "local",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-t",
                    "threadId": THREAD_ID,
                    "type": "command_execution",
                    "status": "completed",
                    "output": "keeper://d/work/node/tool"
                }
            },
            // Inherited visibility / foreign sourceThreadId / foreign item.threadId.
            {
                "position": 2,
                "visibility": "inherited",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-inh1",
                    "threadId": THREAD_ID,
                    "type": "user_message",
                    "status": "completed",
                    "createdBy": "user",
                    "creationSource": "web",
                    "text": "keeper://d/work/node/inh1"
                }
            },
            {
                "position": 3,
                "visibility": "local",
                "sourceThreadId": other_thread,
                "item": {
                    "id": "ti-inh2",
                    "threadId": THREAD_ID,
                    "type": "user_message",
                    "status": "completed",
                    "createdBy": "user",
                    "creationSource": "web",
                    "text": "keeper://d/work/node/inh2"
                }
            },
            {
                "position": 4,
                "visibility": "local",
                "sourceThreadId": THREAD_ID,
                "item": {
                    "id": "ti-inh3",
                    "threadId": other_thread,
                    "type": "user_message",
                    "status": "completed",
                    "createdBy": "user",
                    "creationSource": "web",
                    "text": "keeper://d/work/node/inh3"
                }
            },
            // Non-completed, non-user, or non-web/mobile creationSource.
            with_extra(5, "status", json!("running"), "keeper://d/work/node/running"),
            with_extra(6, "createdBy", json!("agent"), "keeper://d/work/node/agent"),
            with_extra(7, "creationSource", json!("provider"), "keeper://d/work/node/provider"),
            // Disallowed provenance markers.
            with_extra(8, "senderThreadId", json!("other-thread"), "keeper://d/work/node/sender"),
            with_extra(9, "linkedSender", json!({ "environmentId": "env-2" }), "keeper://d/work/node/linked"),
            with_extra(10, "scheduledTaskId", json!("sched-1"), "keeper://d/work/node/sched"),
            with_extra(11, "idleCompaction", json!(true), "keeper://d/work/node/compact"),
            with_extra(12, "workflowScript", json!("wf-1"), "keeper://d/work/node/wf"),
            allowed
        ]
    });

    let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("filtered");
    assert_eq!(facts.note_tokens.len(), 1);
    assert_eq!(
        facts.note_tokens[0].token,
        "keeper://d/work/node/01JALLOWED"
    );
    assert!(!facts.partial);

    // `textOmitted: true` on an eligible user message marks partial and skips it.
    let omitted_proj = json!({
        "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
        "visibleTurnItems": [
            with_extra(0, "textOmitted", json!(true), "keeper://d/work/node/should-skip")
        ]
    });
    let omitted = decode_projection(THREAD_ID, PROJECT_ID, &omitted_proj).expect("omitted");
    assert!(omitted.note_tokens.is_empty());
    assert!(omitted.partial);
}

// ---- Bounds, truncation flags & oversize limits ----------------------------

/// Projection truncation flags (`historyTruncated`, `hasMore`, `omitted`) each
/// mark `partial = true`.
#[test]
fn projection_truncation_flags_mark_partial() {
    for flag in ["historyTruncated", "hasMore", "omitted"] {
        let projection = json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            flag: true
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect(flag);
        assert!(facts.partial, "{flag} must mark partial");
    }
}

/// Only the last 512 `visibleTurnItems` (by `position`) are inspected; > 512
/// marks `partial = true` and drops the oldest items, while == 512 stays exact.
#[test]
fn visible_turn_items_cap_512_keeps_newest_and_marks_partial() {
    // Exactly 512 items: not partial.
    let exact_items: Vec<Value> = (0..512u64)
        .map(|pos| {
            synthetic_user_item(
                pos,
                THREAD_ID,
                "web",
                if pos == 0 {
                    "keeper://d/work/node/pos0"
                } else {
                    "plain text"
                },
                "2026-12-22T10:00:00.000Z",
            )
        })
        .collect();
    let exact = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": exact_items
        }),
    )
    .expect("512 exact");
    assert!(!exact.partial);
    assert_eq!(exact.note_tokens.len(), 1);
    assert_eq!(exact.note_tokens[0].token, "keeper://d/work/node/pos0");

    // 520 items in wire order: tail 512 are sliced BEFORE sorting so pos 0 is
    // never inspected, pos 519 is kept, and partial == true.
    let over_items: Vec<Value> = (0..520u64)
        .map(|pos| {
            let text = match pos {
                0 => "keeper://d/work/node/oldest-dropped",
                519 => "keeper://d/work/node/newest-kept",
                _ => "plain text",
            };
            synthetic_user_item(pos, THREAD_ID, "web", text, "2026-12-22T10:00:00.000Z")
        })
        .collect();
    let over = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": over_items
        }),
    )
    .expect("520 over");
    assert!(over.partial);
    assert_eq!(over.note_tokens.len(), 1);
    assert_eq!(
        over.note_tokens[0].token,
        "keeper://d/work/node/newest-kept"
    );

    // Unsorted entries within the 512 bound are still sorted by `position`.
    let unsorted_small = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(2, THREAD_ID, "web", "keeper://d/work/node/p2", "2026-12-22T10:00:00.000Z"),
                synthetic_user_item(0, THREAD_ID, "web", "keeper://d/work/node/p0", "2026-12-22T10:00:00.000Z"),
                synthetic_user_item(1, THREAD_ID, "web", "keeper://d/work/node/p1", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("unsorted within 512");
    assert!(!unsorted_small.partial);
    assert_eq!(
        unsorted_small
            .note_tokens
            .iter()
            .map(|t| t.token.as_str())
            .collect::<Vec<_>>(),
        vec![
            "keeper://d/work/node/p2",
            "keeper://d/work/node/p1",
            "keeper://d/work/node/p0",
        ]
    );
}

/// keeper puts what the person has before them ahead of every message, so a
/// conversation is about whatever any of its messages names on line 1. All are
/// looked at, wherever they stand and however long they are; not known is only
/// what a message says that is not there or came without its text.
#[test]
fn what_a_conversation_is_about_is_read_of_every_message() {
    let at = "2026-12-22T10:00:00.000Z";
    let message = |position: usize, text: &str| {
        synthetic_user_item(position as u64, THREAD_ID, "web", text, at)
    };
    let about =
        |id: &str| format!("About \"{id}\" (keeper://d/work/node/{id}):\n\nWhat is missing?");
    // A long conversation: the agent's own words between the person's.
    let conversation = |named: &[(usize, &str)]| -> Vec<Value> {
        let mut items: Vec<Value> = (0..2_000).map(|n| message(n, "go on")).collect();
        for (n, item) in items.iter_mut().enumerate() {
            if n % 4 != 0 {
                item["item"]["createdBy"] = json!("agent");
            }
        }
        for (n, id) in named {
            items[*n] = message(*n, &about(id));
        }
        items
    };
    let read_all = |items: Vec<Value>, more: Value| {
        let mut frame = snapshot_frame(json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": items,
        }));
        frame["hasMoreHistory"] = more;
        let facts = decode_snapshot(THREAD_ID, PROJECT_ID, &frame).expect("decodes");
        let subjects = facts.explicit_subjects.into_iter();
        let subjects: Vec<String> = subjects.map(|subject| subject.node_id).collect();
        (subjects, facts.subjects_partial)
    };
    let read = |items: Vec<Value>| read_all(items, Value::Null);
    let named = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).to_owned()).collect() };

    // The fifth of 2,000 items, neither the first message nor a late one.
    assert_eq!(
        read(conversation(&[(4, "early")])),
        (named(&["early"]), false)
    );
    // Whatever the person turned to since, newest first, each once.
    let turns: Vec<String> = (0..10).map(|n| format!("turn-{n}")).collect();
    let mut turned: Vec<(usize, &str)> = (0..10).map(|n| (n * 190, turns[n].as_str())).collect();
    turned.push((1_996, "turn-3"));
    let newest_first = [3, 9, 8, 7, 6, 5, 4, 2, 1, 0].map(|n| turns[n].clone());
    assert_eq!(read(conversation(&turned)), (newest_first.to_vec(), false));
    assert_eq!(
        read(conversation(&[])),
        (named(&[]), false),
        "it names none"
    );
    assert_eq!(read(Vec::new()), (named(&[]), false), "nobody wrote yet");
    // However long the texts are, one or all of them together.
    let mut long = conversation(&[(4, "early"), (900, "later")]);
    for n in (0..2_000).step_by(4) {
        let text = long[n]["item"]["text"].as_str().expect("text");
        long[n]["item"]["text"] = json!(format!("{text}{}", "ż".repeat(9 * 1024)));
    }
    assert_eq!(read(long), (named(&["later", "early"]), false));

    // One message that may say more: its text did not come, it is not there, or
    // the server sent only the latest part.
    let with = |change: &dyn Fn(&mut Vec<Value>)| {
        let mut items = conversation(&[(4, "early"), (900, "later")]);
        change(&mut items);
        items
    };
    let known = || (named(&["later", "early"]), true);
    assert_eq!(
        read(with(
            &|items| items[400]["item"]["textOmitted"] = json!(true)
        )),
        known()
    );
    assert_eq!(read(with(&|items| drop(items.remove(400)))), known());
    assert_eq!(read(with(&|items| items[400] = json!("cut"))), known());
    assert_eq!(read_all(with(&|_| ()), json!(true)), known());
    // One that waits to be taken up, however the server calls that, is read
    // where its text is there; where it is not, it says nothing yet.
    for status in ["pending", "running", "waiting", "queued"] {
        let waits = |change: &dyn Fn(&mut Value)| {
            with(&|items| {
                items[1_996] = message(1_996, &about("waits"));
                items[1_996]["item"]["status"] = json!(status);
                change(&mut items[1_996]["item"]);
            })
        };
        let read_too = named(&["waits", "later", "early"]);
        assert_eq!(read(waits(&|_| ())), (read_too, false), "{status}");
        let not_yet = (named(&["later", "early"]), false);
        let omitted = waits(&|item| item["textOmitted"] = json!(true));
        assert_eq!(read(omitted), not_yet, "{status}");
        let none = waits(&|item| item["text"] = Value::Null);
        assert_eq!(read(none), not_yet, "{status}");
    }
    // Those that were called off, or an item of the agent's, say nothing more.
    let settled = |items: &mut Vec<Value>| {
        let over =
            ["cancelled", "failed", "interrupted", "rolled_back"].map(|status| json!(status));
        for (n, status) in (500..)
            .step_by(4)
            .zip(over.into_iter().chain([Value::Null]))
        {
            items[n] = message(n, &about("called-off"));
            items[n]["item"]["status"] = status;
        }
        items[401]["item"]["status"] = json!("running");
        items[402]["item"]["textOmitted"] = json!(true);
    };
    assert_eq!(read(with(&settled)), (named(&["later", "early"]), false));
}

/// Of more subjects than are read, the newest are, and what the first message
/// names; of more than are kept, that one stands last, where it is kept too.
#[test]
fn of_very_many_subjects_the_newest_are_read_and_the_first() {
    use keeper_ports::companion::{ABOUT_SUBJECTS_KEPT, ABOUT_SUBJECTS_READ};

    let read = |ids: Vec<usize>| {
        let items: Vec<Value> = (0..)
            .zip(&ids)
            .map(|(position, id)| {
                let text = format!("About \"N\" (keeper://d/work/node/n{id}):\n\nAnd this?");
                synthetic_user_item(
                    position,
                    THREAD_ID,
                    "web",
                    &text,
                    "2026-12-22T10:00:00.000Z",
                )
            })
            .collect();
        let projection = json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": items,
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("decodes");
        let ids: Vec<usize> = facts
            .explicit_subjects
            .iter()
            .map(|subject| subject.node_id[1..].parse().expect("its number"))
            .collect();
        (ids, facts.subjects_partial)
    };
    let newest = |from: usize, to: usize| (from..to).rev();

    let few = ABOUT_SUBJECTS_KEPT;
    // The first message's is named again at the end, and is the newest then.
    let again = (0..few).chain([0]).collect();
    let expected = [0].into_iter().chain(newest(1, few)).collect();
    assert_eq!(read(again), (expected, false));
    let many = ABOUT_SUBJECTS_READ;
    let again = (0..many).chain([0]).collect();
    assert_eq!(read(again), (newest(0, many).collect(), false));

    let over = many + 5;
    let expected = newest(over - many + 1, over).chain([0]).collect();
    assert_eq!(read((0..over).collect()), (expected, true));
}

/// Caps `checkpoints` at 128, `checkpointScopes` at 128 (suppressing file joins
/// on truncated join tables), and returned `checkpoint_files` at 128, marking
/// `partial = true` on every cut.
#[test]
fn checkpoint_tables_and_file_candidates_caps_128_mark_partial() {
    // 1. 130 checkpoints (> 128) -> truncated join table suppresses all file joins and marks partial.
    let checkpoints: Vec<Value> = (0..130usize)
        .map(|i| {
            let path = format!("src/f{i}.rs");
            synthetic_checkpoint(
                &format!("cp-{i}"),
                THREAD_ID,
                SCOPE_ID,
                &format!("run:{i}"),
                "ready",
                &[path.as_str()],
                "2026-12-22T10:00:00.000Z",
            )
        })
        .collect();
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": checkpoints,
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-0", SCOPE_ID, "run:0", "2026-12-22T10:00:00.000Z"),
                synthetic_checkpoint_item(1, THREAD_ID, "cp-129", SCOPE_ID, "run:129", "2026-12-22T10:01:00.000Z")
            ]
        }),
    )
    .expect("130 checkpoints");
    assert!(facts.partial);
    assert!(facts.checkpoint_files.is_empty());

    // 2. 130 checkpointScopes (> 128) -> truncated join table suppresses all file joins and marks partial.
    let scopes: Vec<Value> = (0..130usize)
        .map(|i| synthetic_scope(&format!("scope-{i}"), THREAD_ID, "root_run", SCOPE_CWD))
        .collect();
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": scopes,
            "checkpoints": [
                synthetic_checkpoint("cp-a", THREAD_ID, "scope-0", "run:0", "ready", &["src/dropped.rs"], "2026-12-22T10:00:00.000Z"),
                synthetic_checkpoint("cp-b", THREAD_ID, "scope-129", "run:1", "ready", &["src/kept.rs"], "2026-12-22T10:01:00.000Z")
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-a", "scope-0", "run:0", "2026-12-22T10:00:00.000Z"),
                synthetic_checkpoint_item(1, THREAD_ID, "cp-b", "scope-129", "run:1", "2026-12-22T10:01:00.000Z")
            ]
        }),
    )
    .expect("130 scopes");
    assert!(facts.partial);
    assert!(facts.checkpoint_files.is_empty());

    // 3. 135 files in ready checkpoints -> capped at 128 newest, partial == true.
    let file_names: Vec<String> = (0..135usize).map(|i| format!("src/file_{i}.rs")).collect();
    let file_refs: Vec<&str> = file_names.iter().map(String::as_str).collect();
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [
                synthetic_checkpoint("cp-big", THREAD_ID, SCOPE_ID, "run:1", "ready", &file_refs, "2026-12-22T10:00:00.000Z")
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-big", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("135 files");
    assert!(facts.partial);
    assert_eq!(facts.checkpoint_files.len(), 128);
    assert_eq!(facts.checkpoint_files[0].path, "src/file_0.rs");
    assert_eq!(facts.checkpoint_files[127].path, "src/file_127.rs");
}

/// Caps PR records at 32, retaining the 32 newest sorted newest-first and
/// marking `partial = true`.
#[test]
fn pulls_cap_32_keeps_newest_and_marks_partial() {
    let prs: Vec<Value> = (1..=40u64)
        .map(|n| {
            json!({
                "host": "github.com",
                "repository": "acme/repo",
                "number": n,
                "url": format!("https://github.com/acme/repo/pull/{n}"),
                "source": "linked",
                "linkedAt": format!("2026-12-22T10:{n:02}:00.000Z")
            })
        })
        .collect();
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": {
                "id": THREAD_ID,
                "projectId": PROJECT_ID,
                "pullRequests": prs
            }
        }),
    )
    .expect("40 pulls");
    assert!(facts.partial);
    assert_eq!(facts.pulls.len(), 32);
    assert_eq!(facts.pulls[0].number, 40);
    assert_eq!(facts.pulls[31].number, 9);
}

/// Enforces the 32 note-token cap, the 16 KiB per-message skip, and the 128 KiB
/// cumulative user-message budget, marking `partial = true` on each limit.
#[test]
fn note_tokens_cap_32_and_user_message_16k_and_128k_budgets_mark_partial() {
    // 1. 35 tokens -> keeps 32 newest and marks partial.
    let items: Vec<Value> = (0..35u64)
        .map(|i| {
            synthetic_user_item(
                i,
                THREAD_ID,
                "web",
                &format!("keeper://d/work/node/n{i}"),
                "2026-12-22T10:00:00.000Z",
            )
        })
        .collect();
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": items
        }),
    )
    .expect("35 tokens");
    assert!(facts.partial);
    assert_eq!(facts.note_tokens.len(), 32);
    assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/n34");
    assert_eq!(facts.note_tokens[31].token, "keeper://d/work/node/n3");

    // 2. Single message > 16 KiB is skipped whole (marks partial), while older valid message still scans.
    let big_msg = format!("{} keeper://d/work/node/from-big", "x".repeat(16 * 1024));
    assert!(big_msg.len() > 16 * 1024);
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", "keeper://d/work/node/older-ok", "2026-12-22T10:00:00.000Z"),
                synthetic_user_item(1, THREAD_ID, "web", &big_msg, "2026-12-22T10:01:00.000Z")
            ]
        }),
    )
    .expect("16k skip");
    assert!(facts.partial);
    assert_eq!(facts.note_tokens.len(), 1);
    assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/older-ok");

    // 3. 9 messages of exactly 16 KiB each (144 KiB total): newest 8 (128 KiB) scan,
    //    oldest (pos 0) stops at budget and marks partial.
    let mut padded_items = Vec::new();
    for pos in 0..9u64 {
        let tok = format!("keeper://d/work/node/m{pos} ");
        let msg = format!("{tok}{}", "a".repeat(16 * 1024 - tok.len()));
        assert_eq!(msg.len(), 16 * 1024);
        padded_items.push(synthetic_user_item(
            pos,
            THREAD_ID,
            "web",
            &msg,
            "2026-12-22T10:00:00.000Z",
        ));
    }
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": padded_items
        }),
    )
    .expect("128k budget");
    assert!(facts.partial);
    assert_eq!(facts.note_tokens.len(), 8);
    assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/m8");
    assert_eq!(facts.note_tokens[7].token, "keeper://d/work/node/m1");
}

/// Oversized values (> 1,024 UTF-8 bytes or > 64 `/`-separated segments) for
/// `worktreePath`, `scope.cwd`, checkpoint file paths, PR fields, and note
/// tokens are skipped whole and mark `partial = true`.
#[test]
fn oversized_values_and_segment_depths_are_skipped_whole_and_mark_partial() {
    let over_bytes = format!("/{}", "a".repeat(1024));
    assert_eq!(over_bytes.len(), 1025);
    let over_segments = vec!["d"; 65].join("/");
    let ok_segments = vec!["d"; 64].join("/");
    let over_wt_segments = format!("/{over_segments}");

    // 1. Oversized worktreePath (> 1024 bytes) and (> 64 segments).
    for bad_wt in [over_bytes.as_str(), over_wt_segments.as_str()] {
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": {
                    "id": THREAD_ID,
                    "projectId": PROJECT_ID,
                    "worktreePath": bad_wt
                }
            }),
        )
        .expect("bad worktree");
        assert_eq!(facts.worktree, WorktreeBase::Invalid);
        assert!(facts.partial);
    }

    // 2. Oversized scope.cwd (> 1024 bytes) skips its checkpoint and marks partial.
    let bad_cwd = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", &over_bytes)],
            "checkpoints": [
                synthetic_checkpoint("cp-1", THREAD_ID, SCOPE_ID, "run:1", "ready", &["src/a.rs"], "2026-12-22T10:00:00.000Z")
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-1", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("bad scope cwd");
    assert!(bad_cwd.checkpoint_files.is_empty());
    assert!(bad_cwd.partial);

    // 3. Oversized checkpoint file paths (> 1024 bytes, > 64 segments) skipped while 64-segment path survives.
    let over_file = "x".repeat(1025);
    let cp_files = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [
                synthetic_checkpoint(
                    "cp-1",
                    THREAD_ID,
                    SCOPE_ID,
                    "run:1",
                    "ready",
                    &[&over_file, &over_segments, &ok_segments],
                    "2026-12-22T10:00:00.000Z"
                )
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-1", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("cp files");
    assert!(cp_files.partial);
    assert_eq!(cp_files.checkpoint_files.len(), 1);
    assert_eq!(cp_files.checkpoint_files[0].path, ok_segments);

    // 4. Oversized PR url, repository, and host each skip whole entry and mark partial.
    let over_url = format!("https://github.com/acme/repo/pull/{}", "9".repeat(1000));
    let over_repo = format!("acme/{}", "r".repeat(1024));
    let over_host = format!("{}.example", "h".repeat(1024));
    let pr_facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": {
                "id": THREAD_ID,
                "projectId": PROJECT_ID,
                "pullRequests": [
                    { "host": "github.com", "repository": "acme/repo", "number": 1, "url": over_url },
                    { "host": "github.com", "repository": over_repo, "number": 2, "url": "https://github.com/acme/repo/pull/2" },
                    { "host": over_host, "repository": "acme/repo", "number": 3, "url": "https://github.com/acme/repo/pull/3" },
                    { "host": "github.com", "repository": "acme/repo", "number": 4, "url": "https://github.com/acme/repo/pull/4" }
                ]
            }
        }),
    )
    .expect("oversized prs");
    assert!(pr_facts.partial);
    assert_eq!(pr_facts.pulls.len(), 1);
    assert_eq!(pr_facts.pulls[0].number, 4);

    // 5. Oversized keeper://d/ token (> 1024 UTF-8 bytes via multibyte chars, and > 64 path segments)
    //    skipped whole while sibling valid token survives.
    let over_utf8_token = format!("keeper://d/work/node/{}", "é".repeat(512));
    assert!(over_utf8_token.len() > 1024);
    let over_seg_token = format!("keeper://d/work/path/{over_segments}");
    let ok_seg_token = format!("keeper://d/work/path/{ok_segments}");
    let msg = format!("{over_utf8_token} {over_seg_token} {ok_seg_token}");
    let token_facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", &msg, "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("oversized tokens");
    assert!(token_facts.partial);
    assert_eq!(token_facts.note_tokens.len(), 1);
    assert_eq!(token_facts.note_tokens[0].token, ok_seg_token);
}

#[test]
fn recorded_populated_t3_0_1_17_snapshot_decodes_worktree_checkpoint_note_and_pr() {
    let raw = include_str!("../../tests/fixtures/ws-subscribe-thread-neighbours-populated.json");
    let frame: Value = serde_json::from_str(raw).expect("captured T3 0.1.17 snapshot json");
    let facts = decode_snapshot(
        "00000000-0000-4000-8000-000000000033",
        "00000000-0000-4000-8000-000000000001",
        &frame,
    )
    .expect("captured snapshot decodes");

    assert_eq!(
        facts.worktree,
        WorktreeBase::Explicit(
            "/home/user/.t3/worktrees/demo/t3-10f3b59a-ca2b2d2855e4fa5d".to_owned()
        )
    );
    assert!(!facts.partial);

    // Ready checkpoint on the worktree root_run scope reports the changed file relative to worktree cwd.
    assert_eq!(facts.checkpoint_files.len(), 1);
    assert_eq!(
        facts.checkpoint_files[0].scope_cwd,
        "/home/user/.t3/worktrees/demo/t3-10f3b59a-ca2b2d2855e4fa5d"
    );
    assert_eq!(facts.checkpoint_files[0].path, "src/app.ts");
    assert!(facts.checkpoint_files[0].at_ms > 0);

    // Manual PR #42 is kept; stack-dismissed PR #99 is excluded.
    assert_eq!(facts.pulls.len(), 1);
    assert_eq!(facts.pulls[0].host.as_deref(), Some("github.com"));
    assert_eq!(facts.pulls[0].repository, "example-org/demo-repo");
    assert_eq!(facts.pulls[0].number, 42);
    assert_eq!(
        facts.pulls[0].url,
        "https://github.com/example-org/demo-repo/pull/42"
    );

    // User-sent subject line's parenthesised keeper://d/ link is extracted cleanly.
    assert_eq!(facts.note_tokens.len(), 1);
    assert_eq!(
        facts.note_tokens[0].token,
        "keeper://d/work/node/01JNOTE0000000000000000001"
    );
    // The captured message goes on right behind the subject's colon, on line 1.
    assert_eq!(
        facts.explicit_subjects,
        [AboutSubjectLink {
            domain: "work".to_owned(),
            node_id: "01JNOTE0000000000000000001".to_owned(),
            uri: "keeper://d/work/node/01JNOTE0000000000000000001".to_owned(),
        }]
    );
}

// ---- B4: pre-subscribe eligibility revalidation after open_with_env --------

/// If `still_eligible` turns `false` while `open_with_env` is delayed, the
/// provider drops the newly opened socket cleanly and sends ZERO
/// `orchestration.subscribeThread` frames; if already `false`, it opens nothing.
#[tokio::test]
async fn b4_ineligibility_during_delayed_open_sends_zero_subscribe_frames() {
    // 1. Turns false during the WebSocket upgrade (inside `open_with_env`).
    let (scene, provider) = connected().await;
    let eligible = Arc::new(AtomicBool::new(true));
    let eligible_in_upgrade = Arc::clone(&eligible);
    let closed = Arc::new(AtomicBool::new(false));
    let closed_ws = Arc::clone(&closed);

    scene.server.on_upgrade(move |_req| {
        std::thread::sleep(Duration::from_millis(25));
        eligible_in_upgrade.store(false, Ordering::SeqCst);
        None
    });
    scene.server.on_ws(move |ws| {
        ws.hold();
        closed_ws.store(true, Ordering::SeqCst);
    });

    let eligible_check = Arc::clone(&eligible);
    let err = provider
        .neighbour_facts(
            ENVIRONMENT,
            THREAD_ID,
            PROJECT_ID,
            DEFAULT_DEADLINE,
            Arc::new(move || eligible_check.load(Ordering::SeqCst)),
        )
        .await
        .expect_err("ineligibility after open_with_env must abort");
    assert_eq!(err, CompanionError::ThreadNotFound);
    assert!(
        scene
            .server
            .requests()
            .iter()
            .any(|req| req.header("upgrade").is_some()),
        "upgrade must have completed to exercise post-open revalidation"
    );
    assert!(
        scene
            .server
            .requested("orchestration.subscribeThread")
            .is_empty(),
        "must send zero subscribeThread frames once ineligible"
    );
    assert!(
        scene.server.received().is_empty(),
        "must send zero WebSocket frames once ineligible"
    );

    let mut did_close = false;
    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) {
            did_close = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(did_close, "socket stayed open after pre-subscribe abort");

    // 2. Already false before `neighbour_facts` starts: zero new HTTP/WS traffic.
    let before = scene.server.requests().len();
    let err = provider
        .neighbour_facts(
            ENVIRONMENT,
            THREAD_ID,
            PROJECT_ID,
            DEFAULT_DEADLINE,
            Arc::new(|| false),
        )
        .await
        .expect_err("already ineligible must abort");
    assert_eq!(err, CompanionError::ThreadNotFound);
    assert_eq!(scene.server.requests().len(), before);
    assert!(scene
        .server
        .requested("orchestration.subscribeThread")
        .is_empty());
}

// ---- B5: invalid explicit worktrees & ambiguous duplicate join IDs ---------

/// Invalid explicit `worktreePath` values yield `WorktreeBase::Invalid`,
/// `partial = true`, and zero checkpoint files even when a `root_run` scope
/// matches the project workspace, while preserving independent PRs and notes.
#[test]
fn b5_invalid_explicit_worktree_suppresses_checkpoint_files_while_keeping_prs_and_notes() {
    let make_projection = |worktree_entry: Option<Value>| {
        let mut thread = json!({
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "pullRequests": [
                {
                    "host": "github.com",
                    "repository": "acme/repo",
                    "number": 42,
                    "url": "https://github.com/acme/repo/pull/42",
                    "source": "linked",
                    "linkedAt": "2026-12-22T10:01:00.000Z"
                }
            ]
        });
        if let Some(wt) = worktree_entry {
            thread["worktreePath"] = wt;
        }
        json!({
            "thread": thread,
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [
                synthetic_checkpoint(
                    "cp-1",
                    THREAD_ID,
                    SCOPE_ID,
                    "run:1",
                    "ready",
                    &["src/workspace_file.rs"],
                    "2026-12-22T10:01:00.000Z",
                )
            ],
            "visibleTurnItems": [
                synthetic_user_item(
                    0,
                    THREAD_ID,
                    "web",
                    "See keeper://d/work/node/01JKEEP01",
                    "2026-12-22T10:00:30.000Z",
                ),
                synthetic_checkpoint_item(
                    1,
                    THREAD_ID,
                    "cp-1",
                    SCOPE_ID,
                    "run:1",
                    "2026-12-22T10:01:00.000Z",
                )
            ]
        })
    };

    // Control: absent or null `worktreePath` yields `WorktreeBase::Absent` and extracts the file.
    for absent in [None, Some(Value::Null)] {
        let facts =
            decode_projection(THREAD_ID, PROJECT_ID, &make_projection(absent)).expect("absent");
        assert_eq!(facts.worktree, WorktreeBase::Absent);
        assert!(!facts.partial);
        assert_eq!(facts.checkpoint_files.len(), 1);
        assert_eq!(facts.checkpoint_files[0].path, "src/workspace_file.rs");
    }

    // Invalid present non-null values must suppress checkpoint files, mark partial,
    // and preserve independent PRs and user note tokens.
    let over_bytes = format!("/{}", "a".repeat(1024));
    let over_segments = format!("/{}", vec!["d"; 65].join("/"));
    let invalid_values = [
        json!(over_bytes),
        json!(over_segments),
        json!(123),
        json!(true),
        json!({}),
        json!([]),
        json!(""),
        json!("   "),
        json!(" /a "),
        json!("/a "),
        json!(" /a"),
        json!("/synthetic/wt\nbad"),
        json!("/synthetic/wt\0bad"),
    ];
    for bad_wt in invalid_values {
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &make_projection(Some(bad_wt.clone())),
        )
        .expect("invalid worktree decodes");
        assert_eq!(facts.worktree, WorktreeBase::Invalid, "worktree {bad_wt}");
        assert!(facts.partial, "worktree {bad_wt} must mark partial");
        assert!(
            facts.checkpoint_files.is_empty(),
            "worktree {bad_wt} must suppress all checkpoint files"
        );
        assert_eq!(facts.pulls.len(), 1, "worktree {bad_wt} must keep PRs");
        assert_eq!(facts.pulls[0].number, 42);
        assert_eq!(
            facts.note_tokens.len(),
            1,
            "worktree {bad_wt} must keep notes"
        );
        assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/01JKEEP01");
    }
}

/// Duplicate conflicting `checkpointScopes` or `checkpoints` IDs reject both
/// copies regardless of arrival order, emit zero files for the ambiguous ID,
/// and mark `partial = true`.
#[test]
fn b5_ambiguous_duplicate_scope_and_checkpoint_ids_reject_in_both_orders() {
    let scope_a = synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", "/synthetic/workspace/a");
    let scope_b = synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", "/synthetic/workspace/b");

    for scopes in [
        vec![scope_a.clone(), scope_b.clone()],
        vec![scope_b.clone(), scope_a.clone()],
        vec![scope_a.clone(), scope_b.clone(), scope_a.clone()],
    ] {
        let projection = json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": scopes,
            "checkpoints": [
                synthetic_checkpoint(
                    "cp-1",
                    THREAD_ID,
                    SCOPE_ID,
                    "run:1",
                    "ready",
                    &["src/a.rs"],
                    "2026-12-22T10:00:00.000Z",
                )
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-1", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("dup scopes");
        assert!(facts.checkpoint_files.is_empty());
        assert!(facts.partial);
    }

    let cp_a = synthetic_checkpoint(
        "cp-dup",
        THREAD_ID,
        SCOPE_ID,
        "run:1",
        "ready",
        &["src/a.rs"],
        "2026-12-22T10:00:00.000Z",
    );
    let cp_b = synthetic_checkpoint(
        "cp-dup",
        THREAD_ID,
        SCOPE_ID,
        "run:1",
        "ready",
        &["src/b.rs"],
        "2026-12-22T10:01:00.000Z",
    );
    let cp_missing = synthetic_checkpoint(
        "cp-dup",
        THREAD_ID,
        SCOPE_ID,
        "run:1",
        "missing",
        &[],
        "2026-12-22T10:02:00.000Z",
    );

    for checkpoints in [
        vec![cp_a.clone(), cp_b.clone()],
        vec![cp_b.clone(), cp_a.clone()],
        vec![cp_a.clone(), cp_missing.clone()],
        vec![cp_missing, cp_a],
    ] {
        let projection = json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": checkpoints,
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-dup", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("dup checkpoints");
        assert!(facts.checkpoint_files.is_empty());
        assert!(facts.partial);
    }
}

/// Truncated `checkpointScopes` or `checkpoints` tables (> 128 entries) with
/// conflicting IDs at opposite ends (indices 0 and 128, in either order)
/// suppress all file joins and mark `partial = true` while preserving
/// independent notes and PRs; exact 128-entry unique tables still resolve.
#[test]
fn b5_truncated_scope_and_checkpoint_tables_suppress_file_joins_while_keeping_notes_and_prs() {
    let thread_with_pr = || {
        json!({
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "pullRequests": [
                {
                    "host": "github.com",
                    "repository": "acme/repo",
                    "number": 42,
                    "url": "https://github.com/acme/repo/pull/42",
                    "source": "linked",
                    "linkedAt": "2026-12-22T10:01:00.000Z"
                }
            ]
        })
    };

    // 1. 129 scopes with conflicting SCOPE_ID at indices 0 and 128, in both orders.
    let scope_a = synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", "/synthetic/workspace/a");
    let scope_b = synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", "/synthetic/workspace/b");
    for (first, last) in [(&scope_a, &scope_b), (&scope_b, &scope_a)] {
        let mut scopes = Vec::with_capacity(129);
        scopes.push(first.clone());
        for i in 1..128usize {
            scopes.push(synthetic_scope(
                &format!("scope-filler-{i}"),
                THREAD_ID,
                "root_run",
                SCOPE_CWD,
            ));
        }
        scopes.push(last.clone());
        assert_eq!(scopes.len(), 129);

        let projection = json!({
            "thread": thread_with_pr(),
            "checkpointScopes": scopes,
            "checkpoints": [
                synthetic_checkpoint(
                    "cp-1",
                    THREAD_ID,
                    SCOPE_ID,
                    "run:1",
                    "ready",
                    &["src/ambiguous_scope.rs"],
                    "2026-12-22T10:01:00.000Z",
                )
            ],
            "visibleTurnItems": [
                synthetic_user_item(
                    0,
                    THREAD_ID,
                    "web",
                    "See keeper://d/work/node/01JKEEP01",
                    "2026-12-22T10:00:30.000Z",
                ),
                synthetic_checkpoint_item(
                    1,
                    THREAD_ID,
                    "cp-1",
                    SCOPE_ID,
                    "run:1",
                    "2026-12-22T10:01:00.000Z",
                )
            ]
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("129 scopes");
        assert!(facts.checkpoint_files.is_empty());
        assert!(facts.partial);
        assert_eq!(facts.pulls.len(), 1);
        assert_eq!(facts.pulls[0].number, 42);
        assert_eq!(facts.note_tokens.len(), 1);
        assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/01JKEEP01");
    }

    // 2. 129 checkpoints with conflicting "cp-dup" at indices 0 and 128, in both orders.
    let cp_a = synthetic_checkpoint(
        "cp-dup",
        THREAD_ID,
        SCOPE_ID,
        "run:1",
        "ready",
        &["src/a.rs"],
        "2026-12-22T10:00:00.000Z",
    );
    let cp_b = synthetic_checkpoint(
        "cp-dup",
        THREAD_ID,
        SCOPE_ID,
        "run:1",
        "ready",
        &["src/b.rs"],
        "2026-12-22T10:01:00.000Z",
    );
    for (first, last) in [(&cp_a, &cp_b), (&cp_b, &cp_a)] {
        let mut checkpoints = Vec::with_capacity(129);
        checkpoints.push(first.clone());
        for i in 1..128usize {
            let path = format!("src/filler_{i}.rs");
            checkpoints.push(synthetic_checkpoint(
                &format!("cp-filler-{i}"),
                THREAD_ID,
                SCOPE_ID,
                &format!("run:filler:{i}"),
                "ready",
                &[path.as_str()],
                "2026-12-22T10:00:30.000Z",
            ));
        }
        checkpoints.push(last.clone());
        assert_eq!(checkpoints.len(), 129);

        let projection = json!({
            "thread": thread_with_pr(),
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": checkpoints,
            "visibleTurnItems": [
                synthetic_user_item(
                    0,
                    THREAD_ID,
                    "web",
                    "See keeper://d/work/node/01JKEEP01",
                    "2026-12-22T10:00:30.000Z",
                ),
                synthetic_checkpoint_item(
                    1,
                    THREAD_ID,
                    "cp-dup",
                    SCOPE_ID,
                    "run:1",
                    "2026-12-22T10:01:00.000Z",
                )
            ]
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &projection).expect("129 cps");
        assert!(facts.checkpoint_files.is_empty());
        assert!(facts.partial);
        assert_eq!(facts.pulls.len(), 1);
        assert_eq!(facts.pulls[0].number, 42);
        assert_eq!(facts.note_tokens.len(), 1);
        assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/01JKEEP01");
    }

    // 3. Control: exact 128 unique scopes and 128 unique checkpoints resolve cleanly without partial.
    let exact_scopes: Vec<Value> = (0..128usize)
        .map(|i| synthetic_scope(&format!("scope-ok-{i}"), THREAD_ID, "root_run", SCOPE_CWD))
        .collect();
    let exact_checkpoints: Vec<Value> = (0..128usize)
        .map(|i| {
            let path = format!("src/ok_{i}.rs");
            synthetic_checkpoint(
                &format!("cp-ok-{i}"),
                THREAD_ID,
                &format!("scope-ok-{i}"),
                &format!("run:{i}"),
                "ready",
                &[path.as_str()],
                "2026-12-22T10:01:00.000Z",
            )
        })
        .collect();
    let exact = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": exact_scopes,
            "checkpoints": exact_checkpoints,
            "visibleTurnItems": [
                synthetic_checkpoint_item(
                    0,
                    THREAD_ID,
                    "cp-ok-127",
                    "scope-ok-127",
                    "run:127",
                    "2026-12-22T10:01:00.000Z",
                )
            ]
        }),
    )
    .expect("exact 128 tables");
    assert!(!exact.partial);
    assert_eq!(exact.checkpoint_files.len(), 1);
    assert_eq!(exact.checkpoint_files[0].path, "src/ok_127.rs");
}

// ---- S2: pre-parse array bounds, malformed-entry budgets & shared deadline -

/// Oversized malformed arrays (`visibleTurnItems`, `pullRequests`, checkpoint
/// `files`) are bounded BEFORE sorting/parsing and count malformed entries
/// against the work budget while setting `partial = true`.
#[test]
fn s2_oversized_malformed_arrays_are_bounded_before_parsing_and_mark_partial() {
    // 1. 600 visibleTurnItems: valid item at index 0 followed by 599 malformed
    //    entries; tail 512 slice skips index 0 before parsing and marks partial.
    let mut visible = Vec::with_capacity(600);
    visible.push(synthetic_user_item(
        0,
        THREAD_ID,
        "web",
        "keeper://d/work/node/head-never-inspected",
        "2026-12-22T10:00:00.000Z",
    ));
    for _ in 1..600 {
        visible.push(json!({ "position": "bad" }));
    }
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": visible
        }),
    )
    .expect("600 malformed visible items");
    assert!(facts.partial);
    assert!(facts.note_tokens.is_empty());
    assert!(facts.checkpoint_files.is_empty());

    // 2. 100 pullRequests: valid PR at index 0 followed by 99 malformed entries;
    //    tail 32 slice skips index 0 before parsing and marks partial.
    let mut prs = Vec::with_capacity(100);
    prs.push(json!({
        "host": "github.com",
        "repository": "acme/head",
        "number": 1,
        "url": "https://github.com/acme/head/pull/1",
        "source": "linked",
        "linkedAt": "2026-12-22T10:00:00.000Z"
    }));
    for _ in 1..100 {
        prs.push(json!({ "number": 0 }));
    }
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": {
                "id": THREAD_ID,
                "projectId": PROJECT_ID,
                "pullRequests": prs
            }
        }),
    )
    .expect("100 malformed pulls");
    assert!(facts.partial);
    assert!(facts.pulls.is_empty());

    // 3. 200 checkpoint file entries: 128 malformed followed by 72 valid;
    //    counting examined entries stops at 128 before reaching the valid tail.
    let mut files = Vec::with_capacity(200);
    for _ in 0..128 {
        files.push(json!({ "path": 123 }));
    }
    for i in 0..72 {
        files.push(json!({ "path": format!("src/after_cap_{i}.rs") }));
    }
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [
                {
                    "id": "cp-malformed-files",
                    "threadId": THREAD_ID,
                    "scopeId": SCOPE_ID,
                    "runId": "run:1",
                    "status": "ready",
                    "files": files,
                    "capturedAt": "2026-12-22T10:00:00.000Z"
                }
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-malformed-files", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("200 malformed checkpoint files");
    assert!(facts.partial);
    assert!(facts.checkpoint_files.is_empty());

    // 4. 127 malformed + 2 valid file entries: slot 128 takes the 1st valid file
    //    and stops before the 2nd valid file.
    let mut boundary_files = Vec::with_capacity(129);
    for _ in 0..127 {
        boundary_files.push(json!({}));
    }
    boundary_files.push(json!({ "path": "src/slot_128.rs" }));
    boundary_files.push(json!({ "path": "src/slot_129_dropped.rs" }));
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [
                {
                    "id": "cp-boundary",
                    "threadId": THREAD_ID,
                    "scopeId": SCOPE_ID,
                    "runId": "run:1",
                    "status": "ready",
                    "files": boundary_files,
                    "capturedAt": "2026-12-22T10:00:00.000Z"
                }
            ],
            "visibleTurnItems": [
                synthetic_checkpoint_item(0, THREAD_ID, "cp-boundary", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("127 malformed + 2 valid");
    assert!(facts.partial);
    assert_eq!(facts.checkpoint_files.len(), 1);
    assert_eq!(facts.checkpoint_files[0].path, "src/slot_128.rs");
}

/// Note-token scanning bounds EXAMINED `keeper://` candidates at 32 (not just
/// accepted tokens): >32 malformed/rejected `keeper://` candidates before a
/// valid token exhaust the candidate budget, stop scanning, and mark `partial`.
#[test]
fn s2_note_token_candidate_cap_counts_examined_malformed_candidates_and_marks_partial() {
    // 1. 32 over-depth (>64 segments) `keeper://d/` tokens followed by a valid token
    //    within one bounded user message (< 16 KiB): candidate 33 stops scanning.
    let over_segments = vec!["d"; 65].join("/");
    let over_depth_token = format!("keeper://d/work/path/{over_segments}");
    let mut words = vec![over_depth_token; 32];
    words.push("keeper://d/work/node/after-over-depth-flood".to_owned());
    let msg = words.join(" ");
    assert!(msg.len() <= 16 * 1024);

    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", &msg, "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("32 over-depth + 1 valid");
    assert!(facts.note_tokens.is_empty());
    assert!(facts.partial);

    // 2. 32 rejected non-`keeper://d/` / malformed scheme candidates followed by a valid
    //    token: candidate budget stops scanning and marks partial even with no oversized token.
    let mut scheme_words: Vec<String> = (0..32)
        .map(|i| match i % 4 {
            0 => format!("keeper://view/river-{i}"),
            1 => "keeper://d/".to_owned(),
            2 => format!("(keeper://d/work/node/unclosed-{i}"),
            _ => format!("keeper://bad-{i}"),
        })
        .collect();
    scheme_words.push("keeper://d/work/node/after-scheme-flood".to_owned());
    let scheme_msg = scheme_words.join(" ");

    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", &scheme_msg, "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("32 malformed scheme + 1 valid");
    assert!(facts.note_tokens.is_empty());
    assert!(facts.partial);

    // 3. Boundary: 31 malformed candidates + 2 valid tokens -> slot 32 takes the 1st valid
    //    token and stops before the 2nd valid token with `partial == true`.
    let mut boundary_words: Vec<String> = (0..31)
        .map(|i| format!("keeper://view/noise-{i}"))
        .collect();
    boundary_words.push("keeper://d/work/node/slot-32".to_owned());
    boundary_words.push("keeper://d/work/node/slot-33-dropped".to_owned());
    let boundary_msg = boundary_words.join(" ");

    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", &boundary_msg, "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("31 malformed + 2 valid");
    assert!(facts.partial);
    assert_eq!(facts.note_tokens.len(), 1);
    assert_eq!(facts.note_tokens[0].token, "keeper://d/work/node/slot-32");

    // 4. Cross-message flood: newer message consumes all 32 candidate slots with
    //    malformed `keeper://` words; valid token in older message is never accepted.
    let newer_flood = (0..32)
        .map(|i| format!("keeper://view/flood-{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(
                    0,
                    THREAD_ID,
                    "web",
                    "keeper://d/work/node/older-after-flood",
                    "2026-12-22T10:00:00.000Z",
                ),
                synthetic_user_item(1, THREAD_ID, "web", &newer_flood, "2026-12-22T10:01:00.000Z")
            ]
        }),
    )
    .expect("cross-message candidate flood");
    assert!(facts.note_tokens.is_empty());
    assert!(facts.partial);
}

/// A caller-supplied short `deadline` bounds `open_with_env` and snapshot read
/// under one shared budget (and `Duration::ZERO` fails immediately without I/O).
#[tokio::test]
async fn s2_short_passed_deadline_bounds_open_and_snapshot_read_together() {
    // 1. Zero deadline rejects before any network I/O.
    let (scene, provider) = connected().await;
    let before = scene.server.requests().len();
    assert_eq!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                Duration::ZERO,
                always_eligible(),
            )
            .await,
        Err(CompanionError::Unreachable)
    );
    assert_eq!(scene.server.requests().len(), before);

    // 2. Short deadline cancels a slow `open_with_env` upgrade promptly.
    let (scene, provider) = connected().await;
    scene.server.on_upgrade(|_req| {
        std::thread::sleep(Duration::from_millis(250));
        None
    });
    scene.server.on_ws(|ws| ws.hold());
    let started = Instant::now();
    assert_eq!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                Duration::from_millis(80),
                always_eligible(),
            )
            .await,
        Err(CompanionError::Unreachable)
    );
    assert!(started.elapsed() < Duration::from_secs(1));

    // 3. Upgrade delay plus silent read share one remaining deadline budget.
    let (scene, provider) = connected().await;
    scene.server.on_upgrade(|_req| {
        std::thread::sleep(Duration::from_millis(70));
        None
    });
    scene.server.on_ws(|ws| {
        if ws.request().is_none() {
            return;
        }
        ws.hold();
    });
    let started = Instant::now();
    assert_eq!(
        provider
            .neighbour_facts(
                ENVIRONMENT,
                THREAD_ID,
                PROJECT_ID,
                Duration::from_millis(160),
                always_eligible(),
            )
            .await,
        Err(CompanionError::Unreachable)
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

// ---- S3: individual omission indicators, invalid types & history gaps ------

/// Every omission indicator, invalid field type, and wire position gap marks
/// `partial = true` when tested in isolation (with no other cap triggered).
#[test]
fn s3_individual_omission_and_history_gap_cases_each_mark_partial_alone() {
    // 1. `filesOmitted: true` on a completed local checkpoint item with a missing checkpoint record.
    let mut missing_cp_item = synthetic_checkpoint_item(
        0,
        THREAD_ID,
        "cp-not-in-table",
        SCOPE_ID,
        "run:1",
        "2026-12-22T10:00:00.000Z",
    );
    missing_cp_item["item"]["filesOmitted"] = json!(true);
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [],
            "visibleTurnItems": [missing_cp_item]
        }),
    )
    .expect("filesOmitted on missing checkpoint");
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 2. `filesOmitted: true` on a completed local checkpoint item whose checkpoint is `stale`.
    let mut stale_cp_item = synthetic_checkpoint_item(
        0,
        THREAD_ID,
        "cp-stale",
        SCOPE_ID,
        "run:1",
        "2026-12-22T10:00:00.000Z",
    );
    stale_cp_item["item"]["filesOmitted"] = json!(true);
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
            "checkpoints": [
                synthetic_checkpoint("cp-stale", THREAD_ID, SCOPE_ID, "run:1", "stale", &[], "2026-12-22T10:00:00.000Z")
            ],
            "visibleTurnItems": [stale_cp_item]
        }),
    )
    .expect("filesOmitted on stale checkpoint");
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 3. Invalid `item.filesTotal` (before checkpoint lookup) marks partial.
    for bad_total in [json!("bad"), json!({ "count": "bad" }), json!(-1)] {
        let mut item = synthetic_checkpoint_item(
            0,
            THREAD_ID,
            "cp-missing",
            SCOPE_ID,
            "run:1",
            "2026-12-22T10:00:00.000Z",
        );
        item["item"]["filesTotal"] = bad_total.clone();
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "checkpointScopes": [],
                "checkpoints": [],
                "visibleTurnItems": [item]
            }),
        )
        .expect("invalid item.filesTotal");
        assert!(
            facts.partial,
            "item.filesTotal {bad_total} must mark partial"
        );
    }

    // 4. Invalid `checkpoint.filesTotal` on a ready checkpoint marks partial.
    for bad_total in [json!("bad"), json!({}), json!({ "count": null }), json!(-5)] {
        let mut cp = synthetic_checkpoint(
            "cp-1",
            THREAD_ID,
            SCOPE_ID,
            "run:1",
            "ready",
            &["src/a.rs"],
            "2026-12-22T10:00:00.000Z",
        );
        cp["filesTotal"] = bad_total.clone();
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "checkpointScopes": [synthetic_scope(SCOPE_ID, THREAD_ID, "root_run", SCOPE_CWD)],
                "checkpoints": [cp],
                "visibleTurnItems": [
                    synthetic_checkpoint_item(0, THREAD_ID, "cp-1", SCOPE_ID, "run:1", "2026-12-22T10:00:00.000Z")
                ]
            }),
        )
        .expect("invalid checkpoint.filesTotal");
        assert!(
            facts.partial,
            "checkpoint.filesTotal {bad_total} must mark partial"
        );
    }

    // 5. Eligible local user message with missing or non-string `text` marks partial.
    for bad_text in [None, Some(Value::Null), Some(json!(123))] {
        let mut msg = synthetic_user_item(
            0,
            THREAD_ID,
            "web",
            "placeholder",
            "2026-12-22T10:00:00.000Z",
        );
        let obj = msg["item"].as_object_mut().expect("item object");
        match bad_text.clone() {
            None => {
                obj.remove("text");
            }
            Some(v) => {
                obj.insert("text".to_owned(), v);
            }
        }
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [msg]
            }),
        )
        .expect("missing or non-string user text");
        assert!(facts.note_tokens.is_empty());
        assert!(
            facts.partial,
            "bad user text {bad_text:?} must mark partial"
        );
    }

    // 6. Wire `position` starting at 5 (earlier items pruned) marks partial.
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(5, THREAD_ID, "web", "plain text", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("position starting at 5");
    assert!(facts.partial);

    // 7. Wire `position` gap `0 -> 3` marks partial.
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", "plain text", "2026-12-22T10:00:00.000Z"),
                synthetic_user_item(3, THREAD_ID, "web", "plain text", "2026-12-22T10:01:00.000Z")
            ]
        }),
    )
    .expect("position gap 0 -> 3");
    assert!(facts.partial);

    // 8. Invalid `position: "x"` marks partial and is NOT sorted as newest (`u64::MAX`).
    let mut bad_pos = synthetic_user_item(
        0,
        THREAD_ID,
        "web",
        "keeper://d/work/node/invalid-pos",
        "2026-12-22T10:05:00.000Z",
    );
    bad_pos["position"] = json!("x");
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                bad_pos,
                synthetic_user_item(0, THREAD_ID, "web", "keeper://d/work/node/valid-pos0", "2026-12-22T10:00:00.000Z")
            ]
        }),
    )
    .expect("invalid position");
    assert!(facts.partial);
    assert_eq!(facts.note_tokens.len(), 1);
    assert_eq!(
        facts.note_tokens[0].token,
        "keeper://d/work/node/valid-pos0"
    );
}

/// A `ready` checkpoint whose `scopeId` is missing still flags `partial = true`
/// when `filesOmitted` is true, `filesTotal` is positive or malformed, or
/// `files` is non-empty, while returning zero files for that checkpoint.
#[test]
fn s3_ready_checkpoint_with_missing_scope_flags_omitted_or_known_files_as_partial() {
    let missing_scope = "missing-scope";
    let decode_missing_scope = |cp_extra: Value, files: &[&str]| {
        let mut cp = synthetic_checkpoint(
            "cp-missing-scope",
            THREAD_ID,
            missing_scope,
            "run:1",
            "ready",
            files,
            "2026-12-22T10:00:00.000Z",
        );
        if let Some(obj) = cp_extra.as_object() {
            for (k, v) in obj {
                cp[k] = v.clone();
            }
        }
        decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "checkpointScopes": [],
                "checkpoints": [cp],
                "visibleTurnItems": [
                    synthetic_checkpoint_item(
                        0,
                        THREAD_ID,
                        "cp-missing-scope",
                        missing_scope,
                        "run:1",
                        "2026-12-22T10:00:00.000Z",
                    )
                ]
            }),
        )
        .expect("ready checkpoint with missing scope")
    };

    // 1. `filesTotal: 3`, `files: []`, unknown `scopeId: "missing-scope"` -> empty + partial.
    let facts = decode_missing_scope(json!({ "filesTotal": 3 }), &[]);
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 2. `filesTotal: { count: 3 }`, `files: []`, missing scope -> empty + partial.
    let facts = decode_missing_scope(json!({ "filesTotal": { "count": 3 } }), &[]);
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 3. Malformed `filesTotal`, `files: []`, missing scope -> empty + partial.
    let facts = decode_missing_scope(json!({ "filesTotal": "bad" }), &[]);
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 4. `filesOmitted: true`, `files: []`, missing scope -> empty + partial.
    let facts = decode_missing_scope(json!({ "filesOmitted": true }), &[]);
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 5. Non-empty `files` (no `filesTotal`), missing scope -> empty + partial.
    let facts = decode_missing_scope(json!({}), &["src/dropped.rs"]);
    assert!(facts.checkpoint_files.is_empty());
    assert!(facts.partial);

    // 6. Control: `files: []` with no omission flags or positive total -> empty, not partial.
    let facts = decode_missing_scope(json!({}), &[]);
    assert!(facts.checkpoint_files.is_empty());
    assert!(!facts.partial);
}

// ---- S7: PR host validation & legacy linkedPullRequest precision -----------

/// Explicit empty, whitespace-padded, control-containing, or non-string `host`
/// values are rejected (never collapsed to `None`); `linkedPullRequest` rejects
/// `stack-dismissed` and invalid hosts when `pullRequests` is absent; explicit
/// `null` or malformed `pullRequests` sets `partial` without falling back to
/// `linkedPullRequest`.
#[test]
fn s7_pr_host_validation_and_legacy_linked_pull_request_precision() {
    // 1. Bad present non-null `host` values on `pullRequests[]` are rejected, not collapsed to `None`.
    for bad_host in [
        json!(""),
        json!("   "),
        json!(" github.com "),
        json!("github.com\n"),
        json!(123),
        json!(true),
        json!({}),
    ] {
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": {
                    "id": THREAD_ID,
                    "projectId": PROJECT_ID,
                    "pullRequests": [
                        {
                            "host": bad_host.clone(),
                            "repository": "acme/repo",
                            "number": 10,
                            "url": "https://github.com/acme/repo/pull/10",
                            "source": "linked"
                        }
                    ]
                }
            }),
        )
        .expect("bad host");
        assert!(
            facts.pulls.is_empty(),
            "host {bad_host} must reject the PR entry instead of collapsing to None"
        );
    }

    // 2. Absent or null `host` stays `None`.
    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": {
                "id": THREAD_ID,
                "projectId": PROJECT_ID,
                "pullRequests": [
                    {
                        "repository": "acme/absent-host",
                        "number": 1,
                        "url": "https://github.com/acme/absent-host/pull/1",
                        "linkedAt": "2026-12-22T10:02:00.000Z"
                    },
                    {
                        "host": null,
                        "repository": "acme/null-host",
                        "number": 2,
                        "url": "https://github.com/acme/null-host/pull/2",
                        "linkedAt": "2026-12-22T10:01:00.000Z"
                    }
                ]
            }
        }),
    )
    .expect("absent and null host");
    assert!(!facts.partial);
    assert_eq!(facts.pulls.len(), 2);
    assert_eq!(facts.pulls[0].host, None);
    assert_eq!(facts.pulls[1].host, None);

    // 3. Legacy `linkedPullRequest` (only when `pullRequests` is absent) rejects
    //    `source: "stack-dismissed"` and bad hosts.
    for linked in [
        json!({
            "projectId": PROJECT_ID,
            "host": "github.com",
            "repository": "acme/legacy",
            "number": 55,
            "url": "https://github.com/acme/legacy/pull/55",
            "source": "stack-dismissed"
        }),
        json!({
            "projectId": PROJECT_ID,
            "host": "",
            "repository": "acme/legacy",
            "number": 56,
            "url": "https://github.com/acme/legacy/pull/56"
        }),
        json!({
            "projectId": PROJECT_ID,
            "host": 123,
            "repository": "acme/legacy",
            "number": 57,
            "url": "https://github.com/acme/legacy/pull/57"
        }),
    ] {
        let thread = json!({
            "id": THREAD_ID,
            "projectId": PROJECT_ID,
            "linkedPullRequest": linked.clone()
        });
        let facts = decode_projection(THREAD_ID, PROJECT_ID, &json!({ "thread": thread }))
            .expect("legacy linkedPullRequest");
        assert!(
            facts.pulls.is_empty(),
            "linkedPullRequest {linked} must be rejected"
        );
        assert!(
            !facts.partial,
            "rejected legacy linkedPullRequest {linked} stays non-partial"
        );
    }

    // 4. Explicit `null` or malformed `pullRequests` (`null`, `"bad"`, `{}`, `42`)
    //    sets `partial` and does NOT fall back to `linkedPullRequest`.
    for bad_list in [Value::Null, json!("bad"), json!({}), json!(42)] {
        let facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": {
                    "id": THREAD_ID,
                    "projectId": PROJECT_ID,
                    "pullRequests": bad_list.clone(),
                    "linkedPullRequest": {
                        "projectId": PROJECT_ID,
                        "host": "github.com",
                        "repository": "acme/legacy",
                        "number": 99,
                        "url": "https://github.com/acme/legacy/pull/99"
                    }
                }
            }),
        )
        .expect("malformed pullRequests");
        assert!(
            facts.pulls.is_empty(),
            "malformed pullRequests {bad_list} must not fall back"
        );
        assert!(
            facts.partial,
            "malformed pullRequests {bad_list} must mark partial"
        );
    }
}

// ---- M1: deterministic PR tiebreaking independent of arrival order ---------

/// Equal-timestamp PRs sort deterministically by
/// `(Reverse(at_ms), repository.to_ascii_lowercase(), number)`, yielding
/// identical output when the wire order is reversed or rotated.
#[test]
fn m1_equal_timestamp_pulls_sort_deterministically_regardless_of_arrival_order() {
    let entries = vec![
        json!({
            "host": "github.com",
            "repository": "Acme/Beta",
            "number": 2,
            "url": "https://github.com/Acme/Beta/pull/2",
            "linkedAt": "2026-12-22T10:05:00.000Z"
        }),
        json!({
            "host": "github.com",
            "repository": "acme/alpha",
            "number": 10,
            "url": "https://github.com/acme/alpha/pull/10",
            "linkedAt": "2026-12-22T10:05:00.000Z"
        }),
        json!({
            "host": "github.com",
            "repository": "acme/older",
            "number": 1,
            "url": "https://github.com/acme/older/pull/1",
            "linkedAt": "2026-12-22T10:01:00.000Z"
        }),
        json!({
            "host": "github.com",
            "repository": "Acme/Alpha",
            "number": 2,
            "url": "https://github.com/Acme/Alpha/pull/2",
            "linkedAt": "2026-12-22T10:05:00.000Z"
        }),
        json!({
            "host": "github.com",
            "repository": "acme/newest",
            "number": 99,
            "url": "https://github.com/acme/newest/pull/99",
            "linkedAt": "2026-12-22T10:09:00.000Z"
        }),
        json!({
            "host": "github.com",
            "repository": "acme/gamma",
            "number": 1,
            "url": "https://github.com/acme/gamma/pull/1",
            "linkedAt": "2026-12-22T10:05:00.000Z"
        }),
    ];

    let decode = |prs: Vec<Value>| {
        decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": {
                    "id": THREAD_ID,
                    "projectId": PROJECT_ID,
                    "pullRequests": prs
                }
            }),
        )
        .expect("decode pulls")
    };

    let forward = decode(entries.clone());
    let mut reversed_entries = entries.clone();
    reversed_entries.reverse();
    let reversed = decode(reversed_entries);
    let mut rotated_entries = entries;
    rotated_entries.rotate_left(3);
    let rotated = decode(rotated_entries);

    assert!(!forward.partial);
    assert_eq!(forward, reversed);
    assert_eq!(forward, rotated);

    let ordered: Vec<(&str, u64)> = forward
        .pulls
        .iter()
        .map(|pr| (pr.repository.as_str(), pr.number))
        .collect();
    assert_eq!(
        ordered,
        vec![
            ("acme/newest", 99),
            ("Acme/Alpha", 2),
            ("acme/alpha", 10),
            ("Acme/Beta", 2),
            ("acme/gamma", 1),
            ("acme/older", 1),
        ]
    );
}

// ---- Story 3.4: strict first-line subject parser, snapshot & HTTP decode ---

struct SubstringRedactor(&'static str);

impl Redactor for SubstringRedactor {
    fn redact(&self, text: &str) -> Redacted {
        if text.contains(self.0) {
            Redacted {
                text: text.replace(self.0, "[redacted]"),
                count: 1,
            }
        } else {
            Redacted {
                text: text.to_owned(),
                count: 0,
            }
        }
    }
}

/// Shared positive and negative vectors for the strict byte-0 `readSubject`
/// parser (`parse_about_subject` and `parse_about_subject_redacted`, Story 3.4).
#[test]
fn story_3_4_subject_parser_positive_and_negative_vectors() {
    let expected = |domain: &str, node_id: &str, uri: &str| AboutSubjectLink {
        domain: domain.to_owned(),
        node_id: node_id.to_owned(),
        uri: uri.to_owned(),
    };

    // Positive vectors: LF, CRLF, trimmed EOF, single trailing newline, empty body,
    // canonical percent-encoded colon, Unicode/emoji/replacement-char titles,
    // and spoofed/renamed titles (equality is by canonical URI alone).
    let max_ascii_title = "a".repeat(120);
    let max_utf8_title = "🌊".repeat(120);
    let max_ascii_vec =
        format!("About \"{max_ascii_title}\" (keeper://d/work/node/n-max-a):\n\nHi");
    let max_utf8_vec =
        format!("About \"{max_utf8_title}\" (keeper://d/work/node/n-max-u):\r\n\r\nHi");

    let positives: Vec<(&str, AboutSubjectLink)> = vec![
        (
            "About \"Harbor walk\" (keeper://d/harbor/node/01JNOTE0000000000000000001):\n\nIs the tide right?",
            expected(
                "harbor",
                "01JNOTE0000000000000000001",
                "keeper://d/harbor/node/01JNOTE0000000000000000001",
            ),
        ),
        (
            "About \"Harbor walk\" (keeper://d/harbor/node/f-1):\r\n\r\nCRLF body",
            expected("harbor", "f-1", "keeper://d/harbor/node/f-1"),
        ),
        (
            "About \"Trimmed by T3\" (keeper://d/harbor/node/col-1):",
            expected("harbor", "col-1", "keeper://d/harbor/node/col-1"),
        ),
        (
            "About \"Blank line empty body\" (keeper://d/harbor/node/n4):\n\n",
            expected("harbor", "n4", "keeper://d/harbor/node/n4"),
        ),
        (
            "About \"CRLF empty body\" (keeper://d/harbor/node/n5):\r\n\r\n",
            expected("harbor", "n5", "keeper://d/harbor/node/n5"),
        ),
        // What a person types right behind keeper's line once its blank line
        // was cut off, and other ways to end that line.
        (
            "About \"Glued\" (keeper://d/harbor/node/n6):is the tide right?",
            expected("harbor", "n6", "keeper://d/harbor/node/n6"),
        ),
        (
            "About \"Below\" (keeper://d/harbor/node/n7):\nis the tide right?",
            expected("harbor", "n7", "keeper://d/harbor/node/n7"),
        ),
        (
            "About \"Double CR\" (keeper://d/harbor/node/n8):\r\rHi",
            expected("harbor", "n8", "keeper://d/harbor/node/n8"),
        ),
        (
            "About \"Spaces\" (keeper://d/harbor/node/n9):   \n \nHi",
            expected("harbor", "n9", "keeper://d/harbor/node/n9"),
        ),
        (
            "About \"Canonical encoded colon\" (keeper://d/work/node/node%3A123):\n\nCheck this",
            expected("work", "node:123", "keeper://d/work/node/node%3A123"),
        ),
        (
            "About \"Team 👨‍👩‍👧 & ⚓️ Tide\u{fffd} 'old' pier\" (keeper://d/work/node/p-9):\n\nHi",
            expected("work", "p-9", "keeper://d/work/node/p-9"),
        ),
        (
            "About \"\u{0628}\u{200c}\u{0647}\" (keeper://d/work/node/ar-1):\n\nHi",
            expected("work", "ar-1", "keeper://d/work/node/ar-1"),
        ),
        (
            "About \"👩\u{200d}🔬\" (keeper://d/work/node/em-1):\n\nHi",
            expected("work", "em-1", "keeper://d/work/node/em-1"),
        ),
        (
            "About \"☀\u{fe0f}\" (keeper://d/work/node/em-2):\n\nHi",
            expected("work", "em-2", "keeper://d/work/node/em-2"),
        ),
        (
            "About \"👩\u{1f3fd}\u{200d}🔬\" (keeper://d/work/node/em-3):\n\nHi",
            expected("work", "em-3", "keeper://d/work/node/em-3"),
        ),
        (
            "About \"🏳\u{fe0f}\u{200d}🌈\" (keeper://d/work/node/em-4):\n\nHi",
            expected("work", "em-4", "keeper://d/work/node/em-4"),
        ),
        (
            "About \"Completely different spoofed title\" (keeper://d/work/node/01JSPOOF):\n\nHi",
            expected("work", "01JSPOOF", "keeper://d/work/node/01JSPOOF"),
        ),
        (
            max_ascii_vec.as_str(),
            expected("work", "n-max-a", "keeper://d/work/node/n-max-a"),
        ),
        (
            max_utf8_vec.as_str(),
            expected("work", "n-max-u", "keeper://d/work/node/n-max-u"),
        ),
    ];
    for (input, want) in &positives {
        assert!(
            keeper_ports::companion::parse_about_subject_line(input).is_some(),
            "positive line vector failed: {input:?}"
        );
        assert_eq!(
            crate::parse_about_subject(input),
            Some(want.clone()),
            "positive vector failed: {input:?}"
        );
        let snap_facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [synthetic_user_item(0, THREAD_ID, "web", input, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("positive snapshot decode");
        assert_eq!(
            snap_facts.explicit_subjects,
            vec![want.clone()],
            "snapshot must accept positive vector: {input:?}"
        );
        let http_tx = crate::decode::transcript_for(
            THREAD_ID,
            &json!({
                "threadId": THREAD_ID,
                "title": "Pos corpus",
                "items": [synthetic_user_item(0, THREAD_ID, "web", input, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("positive http decode");
        assert_eq!(
            http_tx.messages[0].about_subject,
            Some(want.clone()),
            "HTTP decoder must accept positive vector: {input:?}"
        );
    }

    // Negative vectors (shared corpus with TypeScript `subject.ts`).
    let over_uri = format!(
        "About \"Over URI\" (keeper://d/work/node/{}):\n\nHi",
        "a".repeat(1024)
    );
    let over_title_scalars = format!(
        "About \"{}\" (keeper://d/work/node/n1):\n\nHi",
        "t".repeat(121)
    );
    let over_title_bytes = format!(
        "About \"{}\" (keeper://d/work/node/n1):\n\nHi",
        "🌊".repeat(121)
    );
    let negatives = [
        // Empty or whitespace-only titles (parity with TS `subject.ts`).
        "About \"\" (keeper://d/work/node/empty-title):\n\nHi",
        "About \"   \" (keeper://d/work/node/blank-title):\n\nHi",
        "About \"\t\" (keeper://d/work/node/tab-title):\n\nHi",
        // No colon right behind the link; and a first link that is none of
        // keeper's is not made good by a second one that is.
        "About \"Plan\" (keeper://d/work/node/n1) extra\n\nHi",
        "About \"Plan\" (keeper://d/work/node/n1)\n\nHi",
        "About \"Plan\" (keeper://d/work/node/n1)\n:Hi",
        "About \"Plan\" (https://example.org/x): About \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        "About \"Plan\" (https://example.org/x):\nAbout \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        // Not at byte 0 / blockquote / later line / BOM / wrong case.
        " About \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        "\u{feff}About \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        "> About \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        "Hello\n\nAbout \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        "about \"Plan\" (keeper://d/work/node/n1):\n\nHi",
        // Multiline title / embedded quote / nested Keeper URI.
        "About \"Line 1\nLine 2\" (keeper://d/work/node/n1):\n\nHi",
        "About \"Line 1\rLine 2\" (keeper://d/work/node/n1):\n\nHi",
        "About \"Say \"hi\"\" (keeper://d/work/node/n1):\n\nHi",
        "About \"See keeper://d/work/node/other\" (keeper://d/work/node/n1):\n\nHi",
        "About \"See KEEPER://d/work/node/other\" (keeper://d/work/node/n1):\n\nHi",
        "About \"See dev.tgorka.keeper:auth\" (keeper://d/work/node/n1):\n\nHi",
        "About \"T\" (keeper://d/work/node/n1) (keeper://d/work/node/n2):\n\nHi",
        // Invisible, bidi, control, line-sep, tag, and unpaired joiner chars in title.
        "About \"Tide\u{200b} tables\" (keeper://d/work/node/n1):\n\nHi",
        "About \"\u{202e}spoof\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{2066}b\u{2069}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{2028}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{2029}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{feff}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\x07b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{0085}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{2800}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{e0041}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"é\u{200d}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"é\u{200c}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"é\u{fe0f}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"é\u{fe0e}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{200d}b\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{fe0f}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{fe0e}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{fe00}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"a\u{fe0d}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"а\u{200d}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"α\u{200c}\" (keeper://d/work/node/n1):\n\nHi",
        "About \"👩\u{200d}\u{200d}🔬\" (keeper://d/work/node/n1):\n\nHi",
        "About \"x\u{061c}y\" (keeper://d/work/node/n1):\n\nHi",
        "About \"x\u{200e}y\" (keeper://d/work/node/n1):\n\nHi",
        "About \"x\u{200f}y\" (keeper://d/work/node/n1):\n\nHi",
        "About \"x\u{202a}y\" (keeper://d/work/node/n1):\n\nHi",
        "About \"x\u{00ad}y\" (keeper://d/work/node/n1):\n\nHi",
        "About \"\u{200d}b\" (keeper://d/work/node/n1):\n\nHi",
        // Wrong link kind or scheme.
        "About \"Path\" (keeper://d/work/path/docs/a.md):\n\nHi",
        "About \"View\" (keeper://view/river):\n\nHi",
        "About \"App\" (keeper://notes/1):\n\nHi",
        "About \"Web\" (https://example.org/x):\n\nHi",
        // Non-canonical URI encodings.
        "About \"Upper scheme\" (KEEPER://d/work/node/n1):\n\nHi",
        "About \"Upper d\" (keeper://D/work/node/n1):\n\nHi",
        "About \"Lower hex\" (keeper://d/work/node/node%3a123):\n\nHi",
        "About \"Raw colon\" (keeper://d/work/node/node:123):\n\nHi",
        "About \"Over-encoded unreserved\" (keeper://d/work/node/%61):\n\nHi",
        // Dot segments, encoded separators, double encoding, controls, invalid UTF-8, U+FFFD.
        "About \"Dot\" (keeper://d/work/node/.):\n\nHi",
        "About \"DotDot\" (keeper://d/work/node/..):\n\nHi",
        "About \"EncDot\" (keeper://d/work/node/%2E%2E):\n\nHi",
        "About \"EncSlash\" (keeper://d/work/node/a%2Fb):\n\nHi",
        "About \"EncBackslash\" (keeper://d/work/node/a%5Cb):\n\nHi",
        "About \"DoubleEnc\" (keeper://d/work/node/a%252Fb):\n\nHi",
        "About \"Nul\" (keeper://d/work/node/a%00b):\n\nHi",
        "About \"C1\" (keeper://d/work/node/a%C2%85b):\n\nHi",
        "About \"BadUtf8\" (keeper://d/work/node/a%FFb):\n\nHi",
        "About \"Replacement\" (keeper://d/work/node/a%EF%BF%BDb):\n\nHi",
        // Query, fragment, extra segment, invalid domain, empty id.
        "About \"Query\" (keeper://d/work/node/n1?x=1):\n\nHi",
        "About \"Frag\" (keeper://d/work/node/n1#top):\n\nHi",
        "About \"Extra\" (keeper://d/work/node/n1/extra):\n\nHi",
        "About \"BadDom\" (keeper://d/BAD_DOM/node/n1):\n\nHi",
        "About \"EmptyId\" (keeper://d/work/node/):\n\nHi",
        // Oversized URI or title.
        over_uri.as_str(),
        over_title_scalars.as_str(),
        over_title_bytes.as_str(),
    ];
    for input in negatives {
        assert_eq!(
            crate::parse_about_subject(input),
            None,
            "negative vector must be rejected: {input:?}"
        );
        // Also verify rejected vector produces zero subjects through BOTH snapshot AND HTTP decoder!
        let snap_facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [synthetic_user_item(0, THREAD_ID, "web", input, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("snapshot decode");
        assert!(
            snap_facts.explicit_subjects.is_empty(),
            "snapshot must reject negative vector: {input:?}"
        );
        let http_tx = crate::decode::transcript_for(
            THREAD_ID,
            &json!({
                "threadId": THREAD_ID,
                "title": "Neg corpus",
                "items": [synthetic_user_item(0, THREAD_ID, "web", input, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("http decode");
        assert_eq!(
            http_tx.messages[0].about_subject, None,
            "HTTP decoder must reject negative vector: {input:?}"
        );
    }

    // Redaction drops subjects if raw URI, domain, or decoded node id is redacted.
    let secret_msg = "About \"Plan\" (keeper://d/work/node/tok%3ASECRET):\n\nHi";
    assert_eq!(
        crate::parse_about_subject_redacted(secret_msg, &SubstringRedactor("NO_MATCH")),
        Some(expected(
            "work",
            "tok:SECRET",
            "keeper://d/work/node/tok%3ASECRET"
        ))
    );
    for needle in ["keeper://d/work", "work", "tok:SECRET", "tok%3ASECRET"] {
        assert_eq!(
            crate::parse_about_subject_redacted(secret_msg, &SubstringRedactor(needle)),
            None,
            "redaction of {needle:?} must drop subject"
        );
    }

    // Shared cross-language vector file (`subject_vectors.json`): every valid
    // vector (including `©\u{FE0F}`, `®\u{FE0F}`, `™\u{FE0E}`, Arabic ZWNJ,
    // emoji ZWJ/modifiers) must pass `parse_about_subject`, snapshot
    // `decode_projection`, AND HTTP `decode::transcript_for`, and every invalid
    // vector (including `x\u{0600}\u{200D}y`, `x\u{06DD}\u{200D}y`, regional
    // indicator `\u{1F1E6}\u{200D}`, `é\u{200D}`) must produce ZERO evidence.
    let shared: Value = serde_json::from_str(include_str!(
        "../../../keeper-ports/tests/subject_vectors.json"
    ))
    .expect("parse shared subject_vectors.json");
    let shared_valid = shared["valid"].as_array().expect("valid array");
    let shared_invalid = shared["invalid"].as_array().expect("invalid array");
    assert!(!shared_valid.is_empty());
    assert!(!shared_invalid.is_empty());

    for entry in shared_valid {
        let name = entry["name"].as_str().expect("name");
        let text = entry["text"].as_str().expect("text");
        let domain = entry["domain"].as_str().expect("domain");
        let node_id = entry["nodeId"].as_str().expect("nodeId");
        let want = expected(
            domain,
            node_id,
            &keeper_link_api::node_link(domain, node_id),
        );
        assert_eq!(
            crate::parse_about_subject(text),
            Some(want.clone()),
            "shared valid vector {name:?} failed parse_about_subject"
        );
        let snap_facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [synthetic_user_item(0, THREAD_ID, "web", text, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("shared valid snapshot decode");
        assert_eq!(
            snap_facts.explicit_subjects,
            vec![want.clone()],
            "shared valid vector {name:?} failed snapshot decode_projection"
        );
        let http_tx = crate::decode::transcript_for(
            THREAD_ID,
            &json!({
                "threadId": THREAD_ID,
                "title": "Shared valid",
                "items": [synthetic_user_item(0, THREAD_ID, "web", text, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("shared valid http decode");
        assert_eq!(
            http_tx.messages[0].about_subject,
            Some(want),
            "shared valid vector {name:?} failed HTTP decode::transcript_for"
        );
    }

    for entry in shared_invalid {
        let name = entry["name"].as_str().expect("name");
        let text = entry["text"].as_str().expect("text");
        assert_eq!(
            crate::parse_about_subject(text),
            None,
            "shared invalid vector {name:?} must be rejected by parse_about_subject"
        );
        let snap_facts = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [synthetic_user_item(0, THREAD_ID, "web", text, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("shared invalid snapshot decode");
        assert!(
            snap_facts.explicit_subjects.is_empty(),
            "shared invalid vector {name:?} must produce zero snapshot evidence"
        );
        let http_tx = crate::decode::transcript_for(
            THREAD_ID,
            &json!({
                "threadId": THREAD_ID,
                "title": "Shared invalid",
                "items": [synthetic_user_item(0, THREAD_ID, "web", text, "2026-12-22T10:00:00.000Z")]
            }),
        )
        .expect("shared invalid http decode");
        assert_eq!(
            http_tx.messages[0].about_subject, None,
            "shared invalid vector {name:?} must produce zero HTTP evidence"
        );
    }
}

/// Snapshot extraction extracts explicit canonical subjects for notes, files,
/// collections, and people before any Markdown filter, deduplicates newest-first,
/// enforces strict direct-user provenance on envelope and item, and finds them
/// outside the 512 items / 16 KiB / 128 KiB / 32 candidate budget of the links.
#[test]
fn story_3_4_snapshot_explicit_subjects_kinds_order_budget_and_provenance() {
    let other_thread = "00000000-0000-4000-8000-000000000099";
    let subject_msg = |title: &str, domain: &str, id: &str, body: &str| {
        format!("About \"{title}\" (keeper://d/{domain}/node/{id}):\n\n{body}")
    };
    let with_item_field = |pos: u64, key: &str, val: Value, id: &str| {
        let mut entry = synthetic_user_item(
            pos,
            THREAD_ID,
            "web",
            &subject_msg("Denied", "work", id, "hi"),
            "2026-12-22T10:00:00.000Z",
        );
        entry["item"][key] = val;
        entry
    };
    let with_env_field = |pos: u64, key: &str, val: Value, id: &str| {
        let mut entry = synthetic_user_item(
            pos,
            THREAD_ID,
            "web",
            &subject_msg("Denied", "work", id, "hi"),
            "2026-12-22T10:00:00.000Z",
        );
        entry[key] = val;
        entry
    };

    // 1. Positive kinds (note, file, collection, person) + dedup newest-first + spoofed title
    //    + edited-away link + every disallowed provenance vector on both item & envelope.
    let mut items = vec![
        // Older valid note subject (will be re-referenced at pos 24 with spoofed title -> newest wins).
        synthetic_user_item(
            0,
            THREAD_ID,
            "web",
            &subject_msg("Note alpha", "work", "note-1", "Discuss note"),
            "2026-12-22T10:00:00.000Z",
        ),
        // Non-Markdown file node subject (binary PDF/image).
        synthetic_user_item(
            1,
            THREAD_ID,
            "mobile",
            &subject_msg("invoice.pdf", "work", "file-pdf-2", "Check totals"),
            "2026-12-22T10:01:00.000Z",
        ),
        // Collection node subject (trimmed EOF after colon).
        synthetic_user_item(
            2,
            THREAD_ID,
            "web",
            "About \"Harbor collection\" (keeper://d/harbor/node/col-3):",
            "2026-12-22T10:02:00.000Z",
        ),
        // Person node subject with CRLF.
        synthetic_user_item(
            3,
            THREAD_ID,
            "web",
            "About \"Ada\" (keeper://d/harbor/node/person-4):\r\n\r\nPrepare notes",
            "2026-12-22T10:03:00.000Z",
        ),
        // Edited-away link (no subject).
        synthetic_user_item(
            4,
            THREAD_ID,
            "web",
            "About \"Note alpha\" — removed the link:\n\nHi",
            "2026-12-22T10:04:00.000Z",
        ),
        // Assistant message spoofing About prefix -> rejected.
        json!({
            "position": 5,
            "visibility": "local",
            "sourceThreadId": THREAD_ID,
            "item": {
                "id": "ti-asst",
                "threadId": THREAD_ID,
                "type": "assistant_message",
                "status": "completed",
                "text": subject_msg("Assistant", "work", "deny-asst", "hi")
            }
        }),
        // Tool item spoofing About prefix -> rejected.
        json!({
            "position": 6,
            "visibility": "local",
            "sourceThreadId": THREAD_ID,
            "item": {
                "id": "ti-tool",
                "threadId": THREAD_ID,
                "type": "command_execution",
                "status": "completed",
                "output": subject_msg("Tool", "work", "deny-tool", "hi")
            }
        }),
        // Inherited / mismatched thread IDs on envelope & item -> rejected.
        with_env_field(7, "visibility", json!("inherited"), "deny-vis"),
        with_env_field(8, "sourceThreadId", json!(other_thread), "deny-src"),
        with_env_field(9, "threadId", json!(other_thread), "deny-env-tid"),
        with_item_field(10, "threadId", json!(other_thread), "deny-item-tid"),
        // Runs still, its text there already -> read.
        with_item_field(11, "status", json!("running"), "runs-5"),
        // Wrong createdBy / creationSource -> rejected.
        with_item_field(12, "createdBy", json!("agent"), "deny-agent"),
        with_item_field(13, "creationSource", json!("provider"), "deny-provider"),
        // All 5 disqualifying markers on item -> rejected.
        with_item_field(14, "senderThreadId", json!("other"), "deny-i-sender"),
        with_item_field(15, "linkedSender", json!({"env": "e2"}), "deny-i-linked"),
        with_item_field(16, "scheduledTaskId", json!("sched-1"), "deny-i-sched"),
        with_item_field(17, "idleCompaction", json!(true), "deny-i-compact"),
        with_item_field(18, "workflowScript", json!("wf-1"), "deny-i-wf"),
        // All 5 disqualifying markers on envelope -> rejected.
        with_env_field(19, "senderThreadId", json!("other"), "deny-e-sender"),
        with_env_field(20, "linkedSender", json!({"env": "e2"}), "deny-e-linked"),
        with_env_field(21, "scheduledTaskId", json!("sched-1"), "deny-e-sched"),
        with_env_field(22, "idleCompaction", json!(true), "deny-e-compact"),
        with_env_field(23, "workflowScript", json!("wf-1"), "deny-e-wf"),
        // Re-reference `note-1` with a spoofed title -> moves `note-1` to newest slot!
        synthetic_user_item(
            24,
            THREAD_ID,
            "web",
            &subject_msg("Renamed title", "work", "note-1", "Follow-up"),
            "2026-12-22T10:10:00.000Z",
        ),
    ];
    // Attachment carrying an About line must not produce a subject.
    items[4]["item"]["attachments"] = json!([{
        "name": subject_msg("Att", "work", "deny-att", "hi")
    }]);

    let facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": items
        }),
    )
    .expect("snapshot with subjects");
    assert!(!facts.partial);
    assert!(!facts.subjects_partial);
    let uris: Vec<&str> = facts
        .explicit_subjects
        .iter()
        .map(|s| s.uri.as_str())
        .collect();
    assert_eq!(
        uris,
        vec![
            "keeper://d/work/node/note-1",
            "keeper://d/work/node/runs-5",
            "keeper://d/harbor/node/person-4",
            "keeper://d/harbor/node/col-3",
            "keeper://d/work/node/file-pdf-2",
        ]
    );

    // 2. Omitted / malformed `textOmitted` marks partial and drops subject.
    for omitted in [json!(true), json!("yes")] {
        let mut entry = synthetic_user_item(
            0,
            THREAD_ID,
            "web",
            &subject_msg("Omitted", "work", "omit-1", "hi"),
            "2026-12-22T10:00:00.000Z",
        );
        entry["item"]["textOmitted"] = omitted;
        let f = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [entry]
            }),
        )
        .expect("omitted");
        assert!(f.partial);
        assert!(f.subjects_partial);
        assert!(f.explicit_subjects.is_empty());
    }

    // 3. Budget: 35 distinct subject messages -> as links counted once each against the
    //    32-candidate cap, keeping the 32 newest and marking partial; as subjects all known.
    let many: Vec<Value> = (0..35u64)
        .map(|i| {
            synthetic_user_item(
                i,
                THREAD_ID,
                "web",
                &subject_msg(&format!("Item {i}"), "work", &format!("n{i}"), "hi"),
                "2026-12-22T10:00:00.000Z",
            )
        })
        .collect();
    let capped = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": many
        }),
    )
    .expect("capped subjects");
    assert!(capped.partial);
    assert_eq!(capped.note_tokens.len(), 32);
    assert_eq!(capped.explicit_subjects.len(), 35);
    assert_eq!(capped.explicit_subjects[0].node_id, "n34");
    assert_eq!(capped.explicit_subjects[31].node_id, "n3");
    assert_eq!(capped.explicit_subjects[34].node_id, "n0");
    assert!(!capped.subjects_partial);

    // 4. Single > 16 KiB message: its links are skipped whole and mark partial, its
    //    subject on line 1 is known.
    let huge = format!(
        "About \"Huge\" (keeper://d/work/node/huge-1):\n\n{}",
        "x".repeat(16 * 1024)
    );
    let huge_facts = decode_projection(
        THREAD_ID,
        PROJECT_ID,
        &json!({
            "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
            "visibleTurnItems": [
                synthetic_user_item(0, THREAD_ID, "web", &subject_msg("Ok", "work", "ok-1", "hi"), "2026-12-22T10:00:00.000Z"),
                synthetic_user_item(1, THREAD_ID, "web", &huge, "2026-12-22T10:01:00.000Z"),
            ]
        }),
    )
    .expect("16k subject skip");
    assert!(huge_facts.partial);
    assert_eq!(huge_facts.note_tokens.len(), 1);
    assert!(!huge_facts.subjects_partial);
    assert_eq!(huge_facts.explicit_subjects.len(), 2);
    assert_eq!(huge_facts.explicit_subjects[0].node_id, "huge-1");
    assert_eq!(huge_facts.explicit_subjects[1].node_id, "ok-1");
}

/// HTTP transcript decoder (`decode::transcript`) replays the recorded 0.1.17
/// fixture with `about_subject: None`, attaches canonical subjects ONLY to
/// non-inherited messages passing the shared direct-user provenance predicate,
/// and never prints subject tokens in `Message`'s `Debug`.
#[test]
fn story_3_4_http_transcript_decoder_subject_and_provenance() {
    // 1. Checked-in 0.1.17 HTTP transcript fixture has two local completed web
    //    user messages without subject prefixes -> all `about_subject == None`.
    let recorded = body("http-transcript");
    let decoded_recorded = crate::decode::transcript(&recorded).expect("recorded transcript");
    assert_eq!(decoded_recorded.messages.len(), 4);
    assert!(decoded_recorded
        .messages
        .iter()
        .all(|m| m.about_subject.is_none()));

    // 2. Synthetic transcript testing positive kinds + negative provenance vectors.
    let other_thread = "00000000-0000-4000-8000-000000000099";
    let user_entry = |pos: u64, source: &str, text: &str| {
        synthetic_user_item(pos, THREAD_ID, source, text, "2026-12-22T10:00:00.000Z")
    };
    let mut missing_vis = user_entry(
        4,
        "web",
        "About \"No vis\" (keeper://d/work/node/deny-vis):\n\nhi",
    );
    missing_vis
        .as_object_mut()
        .expect("obj")
        .remove("visibility");

    let mut missing_source = user_entry(
        5,
        "web",
        "About \"No source\" (keeper://d/work/node/deny-src):\n\nhi",
    );
    missing_source
        .as_object_mut()
        .expect("obj")
        .remove("sourceThreadId");

    let mut missing_creation = user_entry(
        6,
        "web",
        "About \"No creation\" (keeper://d/work/node/deny-cs):\n\nhi",
    );
    missing_creation["item"]
        .as_object_mut()
        .expect("obj")
        .remove("creationSource");

    let mut inherited_vis = user_entry(
        7,
        "web",
        "About \"Inherited\" (keeper://d/work/node/deny-inh):\n\nhi",
    );
    inherited_vis["visibility"] = json!("inherited");

    let mut foreign_src = user_entry(
        8,
        "web",
        "About \"Foreign\" (keeper://d/work/node/deny-for):\n\nhi",
    );
    foreign_src["sourceThreadId"] = json!(other_thread);

    let mut wrong_origin = user_entry(
        9,
        "provider",
        "About \"Provider\" (keeper://d/work/node/deny-prov):\n\nhi",
    );
    wrong_origin["item"]["createdBy"] = json!("user");

    let mut running = user_entry(
        10,
        "web",
        "About \"Running\" (keeper://d/work/node/deny-run):\n\nhi",
    );
    running["item"]["status"] = json!("running");

    let mut omitted = user_entry(
        11,
        "web",
        "About \"Omitted\" (keeper://d/work/node/deny-omit):\n\nhi",
    );
    omitted["item"]["textOmitted"] = json!(true);

    let mut env_marker = user_entry(
        12,
        "web",
        "About \"Scheduled\" (keeper://d/work/node/deny-sched):\n\nhi",
    );
    env_marker["scheduledTaskId"] = json!("sched-9");

    let mut item_marker = user_entry(
        13,
        "web",
        "About \"Linked\" (keeper://d/work/node/deny-linked):\n\nhi",
    );
    item_marker["item"]["linkedSender"] = json!({ "environmentId": "env-2" });

    let mut env_tid_mismatch = user_entry(
        14,
        "web",
        "About \"EnvTid\" (keeper://d/work/node/deny-etid):\n\nhi",
    );
    env_tid_mismatch["threadId"] = json!(other_thread);

    let assistant_spoof = json!({
        "position": 15,
        "visibility": "local",
        "sourceThreadId": THREAD_ID,
        "item": {
            "id": "ti-asst",
            "threadId": THREAD_ID,
            "type": "assistant_message",
            "status": "completed",
            "text": "About \"Model\" (keeper://d/work/node/deny-model):\n\nhi",
            "createdAt": "2026-12-22T10:00:00.000Z"
        }
    });

    let payload = json!({
        "threadId": THREAD_ID,
        "title": "Transcript subject proof",
        "items": [
            user_entry(0, "web", "About \"Tide note\" (keeper://d/harbor/node/note-1):\n\nExplain"),
            user_entry(1, "mobile", "About \"Deck.pdf\" (keeper://d/harbor/node/file-2):"),
            user_entry(2, "web", "About \"Spoofed\" (keeper://d/harbor/node/col-3):\r\n\r\nBody"),
            user_entry(3, "web", "No subject line here, only keeper://d/harbor/node/body-only"),
            missing_vis,
            missing_source,
            missing_creation,
            inherited_vis,
            foreign_src,
            wrong_origin,
            running,
            omitted,
            env_marker,
            item_marker,
            env_tid_mismatch,
            assistant_spoof,
        ]
    });

    let transcript = crate::decode::transcript(&payload).expect("synthetic transcript");
    assert_eq!(transcript.messages.len(), 16);

    assert_eq!(
        transcript.messages[0].about_subject,
        Some(AboutSubjectLink {
            domain: "harbor".to_owned(),
            node_id: "note-1".to_owned(),
            uri: "keeper://d/harbor/node/note-1".to_owned(),
        })
    );
    assert_eq!(
        transcript.messages[1].about_subject,
        Some(AboutSubjectLink {
            domain: "harbor".to_owned(),
            node_id: "file-2".to_owned(),
            uri: "keeper://d/harbor/node/file-2".to_owned(),
        })
    );
    assert_eq!(
        transcript.messages[2].about_subject,
        Some(AboutSubjectLink {
            domain: "harbor".to_owned(),
            node_id: "col-3".to_owned(),
            uri: "keeper://d/harbor/node/col-3".to_owned(),
        })
    );
    for (idx, msg) in transcript.messages.iter().enumerate().skip(3) {
        assert_eq!(
            msg.about_subject, None,
            "message index {idx} must not carry about_subject"
        );
    }

    // `Message` Debug redacts text, attachments, id, title, and URI canaries.
    let mut canary_entry = user_entry(
        0,
        "web",
        "About \"CANARY-TITLE\" (keeper://d/work/node/CANARY-NODE):\n\nCANARY-BODY",
    );
    canary_entry["item"]["id"] = json!("CANARY-ITEM-ID");
    canary_entry["item"]["attachments"] = json!([{ "name": "CANARY-ATTACH.png" }]);
    let canary_tx = crate::decode::transcript_for(
        THREAD_ID,
        &json!({
            "threadId": THREAD_ID,
            "title": "Canary",
            "items": [canary_entry],
        }),
    )
    .expect("canary transcript");
    assert!(canary_tx.messages[0].about_subject.is_some());
    let printed = format!("{:?}", canary_tx.messages[0]);
    for canary in [
        "CANARY-TITLE",
        "CANARY-NODE",
        "CANARY-BODY",
        "CANARY-ITEM-ID",
        "CANARY-ATTACH",
    ] {
        assert!(
            !printed.contains(canary),
            "Debug leaked {canary}: {printed}"
        );
    }
    assert!(printed.contains("has_about_subject: true"), "{printed}");

    // Story 3.4: Wrapper identity & provenance matrix across BOTH snapshot
    // and HTTP transcript decoders:
    // - Envelope threadId absent/null/empty/malformed/mismatched -> Protocol error
    // - Entry-level `threadId` absent (T3 0.1.17) or matching -> accepted;
    //   `null`, empty, numeric, or mismatched -> rejected!
    // - `sourceThreadId` and `item.threadId` absent/null/empty/numeric/mismatched -> rejected!
    // - All 5 provenance markers on BOTH entry and item -> rejected in BOTH decoders!
    let msg_text = "About \"Matrix\" (keeper://d/work/node/m-1):\n\nhi";
    let base_entry =
        || synthetic_user_item(0, THREAD_ID, "web", msg_text, "2026-12-22T10:00:00.000Z");

    // 1. Envelope-level threadId rejections.
    for bad_env_tid in [
        None,
        Some(json!(null)),
        Some(json!("")),
        Some(json!(42)),
        Some(json!(other_thread)),
    ] {
        let mut snap_thread = json!({ "projectId": PROJECT_ID });
        let mut http_body = json!({ "title": "Bad", "items": [base_entry()] });
        if let Some(val) = bad_env_tid {
            snap_thread["id"] = val.clone();
            http_body["threadId"] = val;
        }
        assert_eq!(
            decode_projection(
                THREAD_ID,
                PROJECT_ID,
                &json!({ "thread": snap_thread, "visibleTurnItems": [base_entry()] }),
            ),
            Err(CompanionError::Protocol)
        );
        assert_eq!(
            crate::decode::transcript_for(THREAD_ID, &http_body),
            Err(CompanionError::Protocol)
        );
    }

    // 2. Entry-level `threadId`: matching string is accepted; absent (0.1.17) is accepted;
    //    null / empty / non-string / mismatched MUST be rejected!
    {
        let mut explicit_match = base_entry();
        explicit_match["threadId"] = json!(THREAD_ID);
        let snap_ok = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [explicit_match.clone()]
            }),
        )
        .expect("explicit matching entry.threadId ok");
        assert_eq!(snap_ok.explicit_subjects.len(), 1);
        let http_ok = crate::decode::transcript_for(
            THREAD_ID,
            &json!({ "threadId": THREAD_ID, "title": "ok", "items": [explicit_match] }),
        )
        .expect("http matching entry.threadId ok");
        assert!(http_ok.messages[0].about_subject.is_some());
    }
    for bad_entry_tid in [
        json!(null),
        json!(""),
        json!(123),
        json!(true),
        json!(other_thread),
    ] {
        let mut bad = base_entry();
        bad["threadId"] = bad_entry_tid.clone();
        let snap = decode_projection(
            THREAD_ID,
            PROJECT_ID,
            &json!({
                "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                "visibleTurnItems": [bad.clone()]
            }),
        )
        .expect("bad entry.threadId");
        assert!(
            snap.explicit_subjects.is_empty(),
            "snapshot must reject entry.threadId={bad_entry_tid:?}"
        );
        let http = crate::decode::transcript_for(
            THREAD_ID,
            &json!({ "threadId": THREAD_ID, "title": "bad", "items": [bad] }),
        )
        .expect("http bad entry.threadId");
        assert_eq!(
            http.messages[0].about_subject, None,
            "http must reject entry.threadId={bad_entry_tid:?}"
        );
    }

    // 3. `sourceThreadId` and `item.threadId`: absent / null / empty / non-string / mismatched.
    for (layer, field) in [("entry", "sourceThreadId"), ("item", "threadId")] {
        for bad_val in [
            None,
            Some(json!(null)),
            Some(json!("")),
            Some(json!(7)),
            Some(json!(other_thread)),
        ] {
            let mut bad = base_entry();
            let obj = if layer == "entry" {
                bad.as_object_mut().expect("entry")
            } else {
                bad["item"].as_object_mut().expect("item")
            };
            match bad_val.clone() {
                None => {
                    obj.remove(field);
                }
                Some(v) => {
                    obj.insert(field.to_owned(), v);
                }
            }
            let snap = decode_projection(
                THREAD_ID,
                PROJECT_ID,
                &json!({
                    "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                    "visibleTurnItems": [bad.clone()]
                }),
            )
            .expect("bad id");
            assert!(
                snap.explicit_subjects.is_empty(),
                "snapshot must reject {layer}.{field}={bad_val:?}"
            );
            let http = crate::decode::transcript_for(
                THREAD_ID,
                &json!({ "threadId": THREAD_ID, "title": "bad", "items": [bad] }),
            )
            .expect("http bad id");
            assert_eq!(
                http.messages[0].about_subject, None,
                "http must reject {layer}.{field}={bad_val:?}"
            );
        }
    }

    // 4. All 5 provenance markers on BOTH entry and item in BOTH snapshot and HTTP decoder.
    let markers = [
        ("senderThreadId", json!("sender-1")),
        ("linkedSender", json!({"environmentId": "env-2"})),
        ("scheduledTaskId", json!("sched-1")),
        ("idleCompaction", json!(true)),
        ("workflowScript", json!("wf-1")),
    ];
    for (marker, value) in markers {
        for layer in ["entry", "item"] {
            let mut bad = base_entry();
            if layer == "entry" {
                bad[marker] = value.clone();
            } else {
                bad["item"][marker] = value.clone();
            }
            let snap = decode_projection(
                THREAD_ID,
                PROJECT_ID,
                &json!({
                    "thread": { "id": THREAD_ID, "projectId": PROJECT_ID },
                    "visibleTurnItems": [bad.clone()]
                }),
            )
            .expect("marker snap");
            assert!(
                snap.explicit_subjects.is_empty(),
                "snapshot must reject {layer}.{marker}"
            );
            let http = crate::decode::transcript_for(
                THREAD_ID,
                &json!({ "threadId": THREAD_ID, "title": "m", "items": [bad] }),
            )
            .expect("marker http");
            assert_eq!(
                http.messages[0].about_subject, None,
                "http must reject {layer}.{marker}"
            );
        }
    }
}
