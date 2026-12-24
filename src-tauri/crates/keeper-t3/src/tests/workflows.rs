//! Story 5.4 (C5-REQ-10, C5-REQ-11, C5-REQ-12): protocol 2 workflow
//! subscription (`workflows.subscribe`), answering a local question
//! (`workflows.answer` with retry after a dropped socket), cancelling a local
//! run (`workflows.cancel`), and opening a linked environment's workflow run
//! (paired & reachable, unpaired -> LinkNotPaired, asleep -> PeerUnreachable).

use std::future::poll_fn;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_ports::companion::{
    BoxStream, CompanionError, CompanionServer, WindowTarget, WorkflowsWatchEvent,
};
use serde_json::json;

use super::connected;

async fn next_wf(
    stream: &mut BoxStream<'static, WorkflowsWatchEvent>,
) -> Option<WorkflowsWatchEvent> {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("the workflows stream answers")
}

/// `workflows.subscribe` decodes workflows, runs with step progress, questions
/// with choices/choiceDetails/safe links (rejecting unsafe schemes), and
/// incremental `_tag: "changed"` updates.
#[tokio::test]
async fn watch_workflows_decodes_snapshot_and_incremental_change() {
    let (scene, provider) = connected().await;
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        if frame["tag"] != "workflows.subscribe" {
            return;
        }
        let id = &frame["id"];
        ws.chunk(
            id,
            json!([{
                "workflows": [
                    {
                        "name": "inbox-triage",
                        "version": 2,
                        "triggers": ["every 1h"],
                        "asks": [{ "kind": "route", "label": "Route item" }]
                    }
                ],
                "runs": [
                    {
                        "runId": "wf_local_1",
                        "workflow": "inbox-triage",
                        "version": 2,
                        "title": "Triage alpha",
                        "status": "waiting",
                        "detail": "route",
                        "result": null,
                        "pauses": 0,
                        "retired": false,
                        "resumesAt": null,
                        "parentRunId": null,
                        "parentStep": null,
                        "progress": {
                            "done": 1,
                            "failed": 0,
                            "step": {
                                "name": "Pick folder",
                                "kind": "ask",
                                "status": "running",
                                "startedAt": "2026-12-24T12:00:00.000Z"
                            }
                        },
                        "startedAt": "2026-12-24T11:59:00.000Z",
                        "updatedAt": "2026-12-24T12:00:00.000Z",
                        "endedAt": null
                    }
                ],
                "questions": [
                    {
                        "runId": "wf_local_1",
                        "name": "route",
                        "kind": "route",
                        "request": {
                            "title": "Move invoice.pdf to Finance?",
                            "choices": ["Approve", "Hold"],
                            "choiceDetails": [
                                { "value": "Approve", "description": "Propose move" },
                                { "value": "Hold", "description": "Keep in inbox", "requireReason": true }
                            ],
                            "data": { "body": "Matched 2 rules." },
                            "links": [
                                { "label": "Docs", "url": "https://example.test/doc" },
                                { "label": "Bad", "url": "javascript:alert(1)" }
                            ]
                        },
                        "askedAt": "2026-12-24T12:00:01.000Z",
                        "thread": { "threadId": "t-1", "environmentId": null }
                    }
                ]
            }]),
        );
        ws.chunk(
            id,
            json!([{
                "_tag": "changed",
                "runs": [
                    {
                        "runId": "wf_local_1",
                        "workflow": "inbox-triage",
                        "version": 2,
                        "title": "Triage alpha",
                        "status": "completed",
                        "detail": "Done",
                        "result": "Moved 1 item",
                        "pauses": 0,
                        "retired": false,
                        "resumesAt": null,
                        "parentRunId": null,
                        "parentStep": null,
                        "startedAt": "2026-12-24T11:59:00.000Z",
                        "updatedAt": "2026-12-24T12:01:00.000Z",
                        "endedAt": "2026-12-24T12:01:00.000Z"
                    }
                ],
                "removed": [],
                "questions": [],
                "closed": [{ "runId": "wf_local_1", "name": "route" }]
            }]),
        );
        let _ = ws.request();
    });

    let mut stream = provider.watch_workflows();
    let WorkflowsWatchEvent::Snapshot(first) = next_wf(&mut stream).await.expect("first") else {
        panic!("expected opening snapshot");
    };
    assert_eq!(first.workflows.len(), 1);
    assert_eq!(first.workflows[0].name, "inbox-triage");
    assert_eq!(first.workflows[0].version, 2);
    assert_eq!(first.runs.len(), 1);
    assert_eq!(
        first.runs[0].current_step.as_ref().map(|s| s.name.as_str()),
        Some("Pick folder")
    );
    assert_eq!(first.questions.len(), 1);
    let q = &first.questions[0];
    assert_eq!(q.title, "Move invoice.pdf to Finance?");
    assert_eq!(q.choices.len(), 2);
    assert!(!q.choices[0].require_reason);
    assert!(q.choices[1].require_reason);
    assert_eq!(q.body.as_deref(), Some("Matched 2 rules."));
    // Unsafe `javascript:` link is stripped at decode time.
    assert_eq!(q.links.len(), 1);
    assert_eq!(q.links[0].url, "https://example.test/doc");

    assert!(matches!(
        next_wf(&mut stream).await,
        Some(WorkflowsWatchEvent::Live)
    ));

    let WorkflowsWatchEvent::Snapshot(updated) = next_wf(&mut stream).await.expect("updated")
    else {
        panic!("expected updated snapshot");
    };
    assert_eq!(updated.runs[0].status, "completed");
    assert!(updated.questions.is_empty());
}

/// Answering a local workflow question retries after a dropped socket and
/// cancelling sends `workflows.cancel`.
#[tokio::test]
async fn answer_retries_on_disconnect_and_cancel_dispatches() {
    let (scene, provider) = connected().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_ws = Arc::clone(&attempts);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        match frame["tag"].as_str() {
            Some("workflows.answer") => {
                if attempts_ws.fetch_add(1, Ordering::SeqCst) == 0 {
                    return;
                }
                ws.exit(&frame["id"], &json!(null));
            }
            Some("workflows.cancel") => {
                ws.exit(&frame["id"], &json!(null));
            }
            _ => {}
        }
    });

    provider
        .answer_workflow_question("wf_local_1", "route", "Hold", Some("Check later"))
        .await
        .expect("answer succeeds on retry");
    let answers = scene.server.requested("workflows.answer");
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["payload"]["runId"], "wf_local_1");
    assert_eq!(answers[0]["payload"]["name"], "route");
    assert_eq!(answers[0]["payload"]["choice"], "Hold");
    assert_eq!(answers[0]["payload"]["reason"], "Check later");

    provider
        .cancel_workflow_run("wf_local_1", Some("Not needed"))
        .await
        .expect("cancel succeeds");
    let cancels = scene.server.requested("workflows.cancel");
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["payload"]["runId"], "wf_local_1");
    assert_eq!(cancels[0]["payload"]["reason"], "Not needed");
}

/// Opening a linked workflow run resolves by environmentId or label, checks
/// pairing (`LinkNotPaired`) and reachability (`PeerUnreachable`), and opens
/// the loopback `/workflows?env=...&run=...&view=queue` address.
#[tokio::test]
async fn linked_workflow_window_place_checks_pairing_and_reachability() {
    let (scene, provider) = connected().await;
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            match frame["tag"].as_str() {
                Some("peerLinks.names") => {
                    ws.exit(
                        &frame["id"],
                        &json!({
                            "links": [
                                { "environmentId": "env-remote-awake", "label": "remote-awake" },
                                { "environmentId": "env-remote-asleep", "label": "remote-asleep" }
                            ]
                        }),
                    );
                }
                Some("peerLinks.subscribeThread") => {
                    let env = frame["payload"]["environmentId"]
                        .as_str()
                        .unwrap_or_default();
                    let err = if env == "env-remote-awake" {
                        // Peer answered thread_not_found -> proves peer is awake & reachable.
                        json!({ "reason": "thread_not_found", "message": "not found" })
                    } else {
                        json!({ "reason": "unreachable", "message": "offline" })
                    };
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": frame["id"],
                        "exit": {
                            "_tag": "Failure",
                            "cause": { "_tag": "Fail", "error": err }
                        }
                    }));
                }
                _ => {}
            }
        }
    });

    // Paired & awake (resolved by label!) -> loopback /workflows URL with view=queue.
    let place = provider
        .window_place(WindowTarget::LinkedWorkflow {
            environment_id: "remote-awake".to_owned(),
            run_id: "wf_99".to_owned(),
            question_id: Some("q_1".to_owned()),
        })
        .await
        .expect("awake linked peer");
    assert_eq!(
        place.url,
        format!(
            "{}/workflows?env=env-remote-awake&run=wf_99&view=queue",
            place.origin
        )
    );

    // Unpaired peer -> LinkNotPaired.
    let err = provider
        .window_place(WindowTarget::LinkedWorkflow {
            environment_id: "unknown-box".to_owned(),
            run_id: "wf_99".to_owned(),
            question_id: None,
        })
        .await
        .expect_err("unpaired");
    assert_eq!(err, CompanionError::LinkNotPaired);

    // Paired but asleep -> PeerUnreachable.
    let err = provider
        .window_place(WindowTarget::LinkedWorkflow {
            environment_id: "remote-asleep".to_owned(),
            run_id: "wf_99".to_owned(),
            question_id: Some("q_1".to_owned()),
        })
        .await
        .expect_err("asleep");
    assert_eq!(err, CompanionError::PeerUnreachable);
}
