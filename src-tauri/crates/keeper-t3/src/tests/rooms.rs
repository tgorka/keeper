//! Tests for `keeper_t3::rooms` against the scripted T3 v0.1.17 server.

use std::sync::{Arc, Mutex};

use keeper_ports::companion::CompanionError;
use serde_json::{json, Value};
use tempfile::tempdir;

use super::connected;
use super::fake::{lock, Resp};
use crate::rooms::{
    verify_empty_rooms_dir, verify_room_thread_fence, ModelSelectionSpec, ROOM_RUNTIME_MODE,
};

fn thread_projection_json(
    thread_id: &str,
    project_id: &str,
    runtime_mode: &str,
    extra_thread: Value,
    runs: Value,
    runtime_requests: Value,
    messages: Value,
) -> Value {
    let mut thread = json!({
        "id": thread_id,
        "projectId": project_id,
        "title": "Room Alpha",
        "providerInstanceId": "mock",
        "modelSelection": { "instanceId": "mock", "model": "mock-1" },
        "runtimeMode": runtime_mode,
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
        "activeProviderThreadId": null,
        "lineage": { "rootThreadId": thread_id, "parentThreadId": null, "depth": 0, "relationshipToParent": "root" },
        "forkedFrom": null,
        "createdAt": "2026-10-20T00:00:00.000Z",
        "updatedAt": "2026-10-20T00:00:00.000Z",
        "archivedAt": null,
        "deletedAt": null,
    });
    if let (Some(dst), Some(src)) = (thread.as_object_mut(), extra_thread.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    json!({
        "snapshotSequence": 1,
        "projection": {
            "thread": thread,
            "runs": runs,
            "attempts": [],
            "nodes": [],
            "subagents": [],
            "providerSessions": [],
            "providerThreads": [],
            "providerTurns": [],
            "runtimeRequests": runtime_requests,
            "messages": messages,
            "plans": [],
            "turnItems": [],
            "checkpointScopes": [],
            "checkpoints": [],
            "contextHandoffs": [],
            "contextTransfers": [],
            "visibleTurnItems": [],
            "updatedAt": "2026-10-20T00:00:00.000Z",
        }
    })
}

#[tokio::test]
async fn refuses_when_t3_has_active_laptop_peer_links() {
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.request() {
            match frame["tag"].as_str() {
                Some("server.getConfig") => ws.exit(&frame["id"], &json!({ "settings": {} })),
                Some("peerLinks.names") => ws.exit(
                    &frame["id"],
                    &json!({ "links": [{ "environmentId": "laptop-1", "label": "Laptop" }] }),
                ),
                _ => ws.exit(&frame["id"], &json!({})),
            };
        }
    });
    let err = provider
        .verify_no_laptop_links()
        .await
        .expect_err("active laptop link must be refused");
    assert!(matches!(err, CompanionError::Refused(_)), "err={err:?}");
}

#[tokio::test]
async fn allows_when_managed_policy_disables_linked_environments() {
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.request() {
            match frame["tag"].as_str() {
                Some("server.getConfig") => ws.exit(
                    &frame["id"],
                    &json!({
                        "managedPolicy": { "limits": { "linkedEnvironments": false } },
                        "settings": {}
                    }),
                ),
                _ => ws.exit(&frame["id"], &json!({})),
            };
        }
    });
    provider
        .verify_no_laptop_links()
        .await
        .expect("managed policy disabled links");
}

#[tokio::test]
async fn refuses_thread_in_wrong_mode_or_wrong_project_or_with_handoff() {
    let (scene, provider) = connected().await;
    let mode = Arc::new(Mutex::new("full-access".to_owned()));
    let project = Arc::new(Mutex::new("proj-rooms".to_owned()));
    let extra = Arc::new(Mutex::new(json!({})));

    let mode_h = Arc::clone(&mode);
    let proj_h = Arc::clone(&project);
    let extra_h = Arc::clone(&extra);
    scene.server.on_http(move |req| {
        if req.path() == "/.well-known/t3/environment" {
            return Resp::recorded("environment");
        }
        if req.path() == "/api/orchestration/threads/room-t1" {
            let m = lock(&mode_h).clone();
            let p = lock(&proj_h).clone();
            let e = lock(&extra_h).clone();
            return Resp::json(
                200,
                &thread_projection_json("room-t1", &p, &m, e, json!([]), json!([]), json!([])),
            );
        }
        Resp::empty(404)
    });
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.request() {
            match frame["tag"].as_str() {
                Some("server.getConfig") => ws.exit(&frame["id"], &json!({ "settings": {} })),
                Some("peerLinks.names") => ws.exit(&frame["id"], &json!({ "links": [] })),
                _ => ws.exit(&frame["id"], &json!({ "sequence": 2 })),
            };
        }
    });

    // Wrong runtimeMode (`full-access`) refused before dispatch.
    let err = provider
        .send_room_message("proj-rooms", "room-t1", "cmd-1", "msg-1", "hello")
        .await
        .expect_err("full-access refused");
    assert!(matches!(err, CompanionError::Refused(_)));

    // Correct mode, wrong project refused.
    *lock(&mode) = ROOM_RUNTIME_MODE.to_owned();
    *lock(&project) = "proj-other".to_owned();
    let err = provider
        .send_room_message("proj-rooms", "room-t1", "cmd-1", "msg-1", "hello")
        .await
        .expect_err("wrong project refused");
    assert!(matches!(err, CompanionError::Refused(_)));

    // Correct project and mode, but thread has a handoff -> refused.
    *lock(&project) = "proj-rooms".to_owned();
    *lock(&extra) = json!({ "handoff": { "state": "proposed" } });
    let err = provider
        .send_room_message("proj-rooms", "room-t1", "cmd-1", "msg-1", "hello")
        .await
        .expect_err("handoff refused");
    assert!(matches!(err, CompanionError::Refused(_)));

    // Clean fenced thread succeeds!
    *lock(&extra) = json!({});
    let seq = provider
        .send_room_message("proj-rooms", "room-t1", "cmd-1", "msg-1", "hello")
        .await
        .expect("fenced thread succeeds");
    assert_eq!(seq, 2);
}

#[tokio::test]
async fn create_thread_enforces_approval_required_and_reads_back_pending_approval() {
    let (scene, provider) = connected().await;
    let dispatched: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let dispatched_ws = Arc::clone(&dispatched);

    scene.server.on_http(|req| {
        if req.path() == "/.well-known/t3/environment" {
            return Resp::recorded("environment");
        }
        if req.path() == "/api/orchestration/threads/room-t2" {
            return Resp::json(
                200,
                &thread_projection_json(
                    "room-t2",
                    "proj-rooms",
                    ROOM_RUNTIME_MODE,
                    json!({}),
                    json!([{ "id": "run-1", "ordinal": 1, "status": "waiting" }]),
                    json!([{
                        "id": "req-1",
                        "nodeId": "n-1",
                        "providerTurnId": "pt-1",
                        "nativeRequestRef": null,
                        "kind": "command",
                        "status": "pending",
                        "responseCapability": { "type": "live", "providerSessionId": "ps-1" },
                        "createdAt": "2026-10-20T00:00:01.000Z",
                        "resolvedAt": null
                    }]),
                    json!([]),
                ),
            );
        }
        Resp::empty(404)
    });
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            match frame["tag"].as_str() {
                Some("server.getConfig") => ws.exit(&frame["id"], &json!({ "settings": {} })),
                Some("peerLinks.names") => ws.exit(&frame["id"], &json!({ "links": [] })),
                Some("orchestration.dispatchCommand") => {
                    lock(&dispatched_ws).push(frame["payload"].clone());
                    ws.exit(&frame["id"], &json!({ "sequence": 3 }))
                }
                _ => ws.exit(&frame["id"], &json!({})),
            };
        }
    });

    let state = provider
        .create_room_thread(
            "proj-rooms",
            "room-t2",
            "cmd-create",
            "Room Alpha",
            &ModelSelectionSpec {
                instance_id: "mock".to_owned(),
                model: "mock-1".to_owned(),
            },
        )
        .await
        .expect("create room thread");

    verify_room_thread_fence(&state, "proj-rooms").expect("fenced");
    assert!(state.has_pending_approval);
    assert_eq!(state.active_run_id.as_deref(), Some("run-1"));

    let cmds = lock(&dispatched);
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0]["type"], "thread.create");
    assert_eq!(cmds[0]["runtimeMode"], "approval-required");
    assert_eq!(cmds[0]["projectId"], "proj-rooms");
    assert!(cmds[0]["branch"].is_null());
    assert!(cmds[0]["worktreePath"].is_null());
}

#[test]
fn rooms_dir_rejects_git_repository() {
    let dir = tempdir().unwrap();
    verify_empty_rooms_dir(dir.path()).expect("empty dir ok");
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    assert!(verify_empty_rooms_dir(dir.path()).is_err());
    let nested = dir.path().join("sub");
    std::fs::create_dir(&nested).unwrap();
    assert!(verify_empty_rooms_dir(&nested).is_err());
}
