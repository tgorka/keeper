//! E01-REQ-08: the shell stream against the scripted server — the recorded
//! subscriptions, a dropped and a silent connection, a held Ack, a restart
//! on a new port, and the ends.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_ports::companion::{Change, CompanionError, CompanionServer, WatchEvent};
use serde_json::{json, Value};

use super::fake::{self, body, fixture, lock, me, Scene};
use super::{connected, next};

/// A whole row at `sequence`, as `thread.updated` carries it.
fn updated(sequence: u64, id: &str) -> Value {
    let mut row = body("http-shell")["threads"][0].clone();
    row["id"] = json!(id);
    json!({ "kind": "thread.updated", "sequence": sequence, "location": "active", "thread": row })
}

/// The recorded frames the server sent in `exchange`, for request `id`.
fn replay(ws: &mut fake::Ws, exchange: &Value, id: &Value) {
    for entry in exchange.as_array().expect("frames") {
        if entry["dir"] != "recv" {
            continue;
        }
        let mut frame = entry["frame"].clone();
        frame["requestId"] = id.clone();
        if !ws.send(&frame) {
            return;
        }
    }
}

fn provider_with_liveness(scene: &Scene, liveness: Duration) -> crate::T3Server {
    let mut timing = fake::timing();
    timing.liveness = liveness;
    crate::T3Server::with(
        scene.config(scene.environment()),
        timing,
        Some(me()),
        Arc::new(crate::peer::System),
    )
}

/// The recorded empty subscription: the payload as recorded plus the
/// resume fields, every chunk acknowledged, then `Live`.
#[tokio::test]
async fn the_recorded_empty_subscription_goes_live() {
    let (scene, provider) = connected().await;
    let recorded = fixture("ws-subscribe-shell-empty");
    let exchange = recorded.clone();
    scene.server.on_ws(move |ws| {
        if let Some(frame) = ws.request() {
            replay(ws, &exchange, &frame["id"]);
            ws.hold();
        }
    });
    let mut watch = provider.watch(0);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 0 })
    );
    let asked = scene.server.requested("orchestration.subscribeShell");
    let mut expected = recorded[0]["frame"]["payload"].clone();
    expected["afterSequence"] = json!(0);
    expected["httpSnapshotFallback"] = json!(true);
    assert_eq!(asked[0]["payload"], expected);
    assert_eq!(asked[0]["headers"], json!([]));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let acks = scene
        .server
        .received()
        .iter()
        .filter(|frame| frame["_tag"] == "Ack" && frame["requestId"] == asked[0]["id"])
        .count();
    assert_eq!(acks, 2, "one Ack per Chunk");
}

/// The recorded resume: the identity-only snapshot changes nothing, the
/// rows come as changes, and `Live` names the cursor.
#[tokio::test]
async fn the_recorded_resume_is_followed() {
    let (scene, provider) = connected().await;
    let recorded = fixture("ws-subscribe-shell-resume");
    let exchange = recorded.clone();
    scene.server.on_ws(move |ws| {
        if let Some(frame) = ws.request() {
            replay(ws, &exchange, &frame["id"]);
            ws.hold();
        }
    });
    let mut watch = provider.watch(281);
    let mut changes = Vec::new();
    let live = loop {
        match next(&mut watch).await.expect("an event") {
            WatchEvent::Changed { sequence, change } => changes.push((sequence, change)),
            WatchEvent::Live { sequence } => break sequence,
            other => panic!("{other:?}"),
        }
    };
    assert!(!changes.is_empty());
    assert!(changes.iter().all(|(sequence, _)| *sequence > 281));
    assert!(matches!(changes[0], (355, Change::Row(_))));
    assert_eq!(
        live,
        changes.iter().map(|(s, _)| *s).max().expect("a change")
    );
    let asked = scene.server.requested("orchestration.subscribeShell");
    assert_eq!(asked[0]["payload"]["afterSequence"], 281);
    assert_eq!(asked[0]["payload"]["httpSnapshotFallback"], true);
}

/// The recorded unreplayable cursor: `Resync`, then the end.
#[tokio::test]
async fn an_unreplayable_cursor_resyncs_and_ends() {
    let (scene, provider) = connected().await;
    let exchange = fixture("ws-subscribe-shell-unreplayable")["withHttpSnapshotFallback"].clone();
    scene.server.on_ws(move |ws| {
        if let Some(frame) = ws.request() {
            replay(ws, &exchange, &frame["id"]);
            ws.hold();
        }
    });
    let mut watch = provider.watch(9_999_999);
    assert_eq!(next(&mut watch).await, Some(WatchEvent::Resync));
    assert_eq!(next(&mut watch).await, None);
}

/// A partial snapshot is no state; a full one at or below the cursor is
/// passed by, one above it resyncs; every kind maps, unknown ones and other
/// locations are passed by.
#[tokio::test]
async fn snapshots_and_kinds_map_as_the_note_says() {
    let (scene, provider) = connected().await;
    scene.server.on_ws(|ws| {
        let Some(frame) = ws.request() else { return };
        let id = frame["id"].clone();
        let partial = json!({
            "kind": "snapshot",
            "snapshot": { "snapshotSequence": 900, "threads": [], "projects": [] },
            "resolvedRepositoryIdentityRoots": ["/home/user/work/demo"],
        });
        let older = json!({ "kind": "snapshot", "snapshot": { "snapshotSequence": 10, "threads": [] } });
        let project = body("http-shell")["projects"][0].clone();
        ws.chunk(&id, json!([partial, older, { "kind": "synchronized" }]));
        ws.chunk(
            &id,
            json!([
                { "kind": "thread.removed", "sequence": 11, "location": "active", "threadId": "t1" },
                { "kind": "project.updated", "sequence": 12, "project": project },
                { "kind": "project.removed", "sequence": 13, "projectId": "p9" },
                { "kind": "thread.patched", "threadId": "t1", "patch": {} },
                { "kind": "thread.updated", "sequence": 14, "location": "archived", "thread": { "id": "t2" } },
                { "kind": "snapshot", "snapshot": { "snapshotSequence": 99, "threads": [] } },
            ]),
        );
        ws.hold();
    });
    let mut watch = provider.watch(10);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 10 })
    );
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Changed {
            sequence: 11,
            change: Change::RowGone("t1".to_owned())
        })
    );
    assert!(matches!(
        next(&mut watch).await,
        Some(WatchEvent::Changed {
            sequence: 12,
            change: Change::Project(_)
        })
    ));
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Changed {
            sequence: 13,
            change: Change::ProjectGone("p9".to_owned())
        })
    );
    assert_eq!(next(&mut watch).await, Some(WatchEvent::Resync));
    assert_eq!(next(&mut watch).await, None);
}

/// Closed with 1000, 1001 or no close at all (1006): `Lost`, then found
/// again and resumed from the last change applied, with the fallback.
#[tokio::test]
async fn a_dropped_connection_is_resumed_from_its_cursor() {
    for close in [Some(1000), Some(1001), None] {
        let (scene, provider) = connected().await;
        let connections = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&connections);
        scene.server.on_ws(move |ws| {
            let Some(frame) = ws.request() else { return };
            let id = frame["id"].clone();
            if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                ws.chunk(&id, json!([updated(300, "t1")]));
                std::thread::sleep(Duration::from_millis(100));
                if let Some(code) = close {
                    ws.close(code);
                }
                return;
            }
            ws.chunk(
                &id,
                json!([{ "kind": "synchronized", "throughSequence": 300 }]),
            );
            ws.hold();
        });
        let mut watch = provider.watch(250);
        assert_eq!(
            next(&mut watch).await,
            Some(WatchEvent::Live { sequence: 250 })
        );
        assert!(matches!(
            next(&mut watch).await,
            Some(WatchEvent::Changed {
                sequence: 300,
                change: Change::Row(_)
            })
        ));
        assert_eq!(
            next(&mut watch).await,
            Some(WatchEvent::Lost(CompanionError::Unreachable)),
            "{close:?}"
        );
        assert_eq!(
            next(&mut watch).await,
            Some(WatchEvent::Live { sequence: 300 })
        );
        let asked = scene.server.requested("orchestration.subscribeShell");
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[1]["payload"]["afterSequence"], 300);
        assert_eq!(asked[1]["payload"]["httpSnapshotFallback"], true);
        // Discovery ran again before the credential went out again.
        let environment_asks = scene
            .server
            .requests()
            .iter()
            .filter(|req| req.path() == "/.well-known/t3/environment")
            .count();
        assert!(environment_asks >= 3, "{environment_asks}");
    }
}

/// A connection that says nothing for the liveness bound is lost.
#[tokio::test]
async fn a_silent_connection_is_lost() {
    let (scene, _) = connected().await;
    let provider = provider_with_liveness(&scene, Duration::from_millis(400));
    let connections = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&connections);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        seen.fetch_add(1, Ordering::SeqCst);
        ws.chunk(&frame["id"], json!([{ "kind": "synchronized" }]));
        // Then silent: it reads, and answers nothing.
        ws.hold();
    });
    let mut watch = provider.watch(5);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 5 })
    );
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::Unreachable))
    );
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 5 })
    );
    assert!(connections.load(Ordering::SeqCst) >= 2);
}

/// A server that stalls after 8 unacknowledged chunks: keeper acknowledges
/// each at once, so every change arrives.
#[tokio::test]
async fn every_chunk_is_acknowledged_so_nothing_stalls() {
    let (scene, provider) = connected().await;
    let stalled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stalled);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        let id = frame["id"].clone();
        let mut unacked = 0;
        ws.chunk(&id, json!([{ "kind": "synchronized" }]));
        unacked += 1;
        for n in 1..=20u64 {
            while unacked >= 8 {
                match ws.recv() {
                    Some(frame) if frame["_tag"] == "Ack" => unacked -= 1,
                    Some(_) => {}
                    None => {
                        flag.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
            ws.chunk(&id, json!([updated(100 + n, &format!("t{n}"))]));
            unacked += 1;
        }
        ws.hold();
    });
    let mut watch = provider.watch(100);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 100 })
    );
    for n in 1..=20u64 {
        assert!(
            matches!(next(&mut watch).await, Some(WatchEvent::Changed { sequence, .. }) if sequence == 100 + n),
            "change {n}"
        );
    }
    assert!(!stalled.load(Ordering::SeqCst));
    let reference = fixture("ws-ack-withheld-default");
    assert_eq!(reference["chunksBeforeStall"], 8);
}

/// Killed (its runtime file left behind) and started on a new port: lost
/// while down, found on the new port, resumed from the cursor.
#[tokio::test]
async fn a_restarted_server_is_found_on_its_new_port() {
    let (mut scene, provider) = connected().await;
    let sequences = Arc::new(Mutex::new(vec![40u64, 41]));
    let next_sequence = Arc::clone(&sequences);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        let id = frame["id"].clone();
        ws.chunk(&id, json!([{ "kind": "synchronized" }]));
        let sequence = lock(&next_sequence).pop();
        if let Some(sequence) = sequence {
            ws.chunk(&id, json!([updated(sequence, "t1")]));
        }
        ws.hold();
    });
    let mut watch = provider.watch(30);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 30 })
    );
    assert!(matches!(
        next(&mut watch).await,
        Some(WatchEvent::Changed { sequence: 41, .. })
    ));
    let old_port = scene.server.port;
    scene.server.kill();
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::Unreachable))
    );
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::NotRunning))
    );
    scene.server.restart();
    assert_ne!(scene.server.port, old_port);
    scene.write_runtime(&scene.runtime_of(scene.server.port));
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 41 })
    );
    let asked = scene.server.requested("orchestration.subscribeShell");
    assert_eq!(
        asked.last().expect("resubscribed")["payload"]["afterSequence"],
        41
    );
    // `scene` must outlive the watch's server.
    drop(watch);
    drop(scene);
}

/// Revoked at the upgrade: `Lost(Revoked)`, the end, and the tombstone.
#[tokio::test]
async fn a_revoked_credential_ends_the_watch() {
    let (scene, provider) = connected().await;
    scene
        .server
        .on_upgrade(|_| Some(fake::Resp::recorded("http-401-revoked-token")));
    let mut watch = provider.watch(1);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::Revoked))
    );
    assert_eq!(next(&mut watch).await, None);
    assert_eq!(scene.record().expect("a tombstone")["revoked"], true);
}

/// Dropping the stream closes its connection.
#[tokio::test]
async fn dropping_the_watch_closes_its_connection() {
    let (scene, provider) = connected().await;
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        ws.chunk(&frame["id"], json!([{ "kind": "synchronized" }]));
        ws.hold();
        flag.store(true, Ordering::SeqCst);
    });
    let mut watch = provider.watch(1);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Live { sequence: 1 })
    );
    drop(watch);
    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the connection stayed open");
}

/// With the server refusing, the pauses between attempts grow and stay
/// within the bound; after `Live` and a new loss they start again.
#[tokio::test]
async fn reconnect_pauses_grow_and_start_again_after_live() {
    let (scene, _) = connected().await;
    let first = Duration::from_millis(50);
    let bound = Duration::from_millis(800);
    let mut timing = fake::timing();
    timing.backoff_first = first;
    timing.backoff_max = bound;
    let provider = crate::T3Server::with(
        scene.config(scene.environment()),
        timing,
        Some(me()),
        // The pauses are measured, not how long this device takes to answer.
        Arc::new(fake::Owners::listening(Ok(vec![me()]))),
    );
    let attempts = Arc::new(Mutex::new(Vec::<std::time::Instant>::new()));
    let refuse = Arc::new(AtomicBool::new(true));
    let (seen, refusing) = (Arc::clone(&attempts), Arc::clone(&refuse));
    scene.server.on_upgrade(move |_| {
        lock(&seen).push(std::time::Instant::now());
        refusing
            .load(Ordering::SeqCst)
            .then(|| fake::Resp::empty(503))
    });
    let again = Arc::clone(&refuse);
    let live = Arc::new(Mutex::new(None::<usize>));
    let (went_live, seen) = (Arc::clone(&live), Arc::clone(&attempts));
    scene.server.on_ws(move |ws| {
        let Some(frame) = ws.request() else { return };
        // Live once, then lost, and refused again.
        again.store(true, Ordering::SeqCst);
        *lock(&went_live) = Some(lock(&seen).len() - 1);
        ws.chunk(&frame["id"], json!([{ "kind": "synchronized" }]));
        std::thread::sleep(Duration::from_millis(50));
    });
    let mut watch = provider.watch(1);
    let wait_for = |count: usize| {
        let attempts = Arc::clone(&attempts);
        async move {
            for _ in 0..500 {
                if lock(&attempts).len() >= count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("only {} attempts", lock(&attempts).len());
        }
    };
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::Unreachable))
    );
    let driving = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = next(&mut watch).await {
            events.push(event);
        }
        events
    });
    wait_for(7).await;
    let gaps = |from: usize, to: usize| -> Vec<Duration> {
        let at = lock(&attempts);
        at[from..to].windows(2).map(|w| w[1] - w[0]).collect()
    };
    // Each attempt waits out its pause, twice the last up to the bound. A busy
    // device makes it later, never earlier, so only the longest is held to a
    // time: without the bound it would be twice as long at least.
    let growing = gaps(0, 7);
    let pauses = [1, 2, 4, 8, 16, 16].map(|times| first * times);
    assert_eq!(pauses[5], bound);
    for (gap, pause) in growing.iter().zip(pauses) {
        assert!(*gap >= pause, "{growing:?}");
    }
    assert!(growing[5] < bound * 2, "{growing:?}");
    refuse.store(false, Ordering::SeqCst);
    let live_at = loop {
        if let Some(at) = *lock(&live) {
            break at;
        }
        let next = lock(&attempts).len() + 1;
        wait_for(next).await;
    };
    wait_for(live_at + 3).await;
    // The attempt that went live, then two refused: had the pauses not started
    // again, each would come the bound after the one before at the soonest.
    let after = gaps(live_at, live_at + 3);
    for (gap, pause) in after.iter().zip([first, first * 2]) {
        assert!(*gap >= pause && *gap < bound, "{after:?}");
    }
    driving.abort();
}
