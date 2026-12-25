//! `serve_channel` (KD/AD-7, story E02 S3): one `keeper.wire.v1` connection
//! over a stream the caller hands it — `keeperd`'s end of the shell's
//! inherited socket pair — with the envelope's framing, limits, order and
//! cancellation, and no listener.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::common;

use std::sync::Arc;
use std::time::Duration;

use common::{eventually, id, Counts, Fixture, FixtureDispatch, Raw};
use keeper_wire::{serve_channel, Limits};
use serde_json::json;
use tokio::sync::watch;

/// A channel served over `tokio::io::duplex`, its client, the fixture and
/// the shutdown sender (kept alive: dropping it ends the channel).
fn channel(limits: Limits) -> (Raw, Arc<Fixture>, watch::Sender<bool>) {
    let fixture = Fixture::new(64);
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (read, write) = tokio::io::split(theirs);
    let (stop, stopping) = watch::channel(false);
    tokio::spawn(serve_channel(
        read,
        write,
        Arc::new(FixtureDispatch(Arc::clone(&fixture))),
        limits,
        stopping,
    ));
    (Raw::duplex(ours), fixture, stop)
}

#[tokio::test]
async fn hello_names_the_catalogue_and_no_launcher_state() {
    let (mut raw, _fixture, _stop) = channel(Limits::default());
    let hello = raw.hello().await;
    assert_eq!(hello["wire"], "keeper.wire.v1");
    assert_eq!(hello["catalogue_digest"], "fixture-digest");
    assert!(hello.get("state").is_none(), "{hello}");
}

#[tokio::test]
async fn a_call_a_watch_and_a_describe_are_answered() {
    let (mut raw, fixture, _stop) = channel(Limits::default());
    raw.hello().await;
    let call = id();
    raw.call(&call, "fx.echo", json!({"said": "hi"})).await;
    let reply = raw.terminal(&call, &mut Vec::new()).await;
    assert_eq!(reply["output"]["said"], "hi", "{reply}");

    let watch = id();
    raw.watch(&watch, "fx.stream", json!({"count": 3})).await;
    let mut events = Vec::new();
    let end = raw.terminal(&watch, &mut events).await;
    assert_eq!(end["type"], "end", "{end}");
    assert_eq!(events.len(), 3, "{events:?}");

    let describe = id();
    raw.send(&json!({"type": "describe", "call_id": describe}))
        .await;
    let described = raw.terminal(&describe, &mut Vec::new()).await;
    assert!(
        described["output"]["operations"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op["id"] == "fx.echo")),
        "{described}"
    );
    assert!(Counts::get(&fixture.counts.calls) >= 2);
}

#[tokio::test]
async fn a_line_past_the_limit_closes_the_channel() {
    let limits = Limits {
        max_line_bytes: 256,
        ..Limits::default()
    };
    let (mut raw, _fixture, _stop) = channel(limits);
    raw.hello().await;
    raw.send_bytes(&[b'x'; 400]).await;
    let bytes = raw.drain_bytes().await;
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"type\":\"close\""), "{text}");
    assert!(text.contains("line_too_long"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_ends_a_held_call() {
    let (mut raw, fixture, _stop) = channel(Limits::default());
    raw.hello().await;
    let held = id();
    raw.call(&held, "fx.held", json!({})).await;
    assert!(
        eventually(Duration::from_secs(2), || Counts::get(
            &fixture.counts.calls
        ) == 1)
        .await,
        "the held query runs"
    );
    raw.cancel(&held).await;
    let ended = raw.terminal(&held, &mut Vec::new()).await;
    assert_eq!(ended["error"]["code"], "CANCELLED", "{ended}");
    assert!(
        eventually(Duration::from_secs(2), || Counts::get(
            &fixture.counts.drops
        ) == 1)
        .await,
        "the handler is dropped"
    );
}

/// A window at its start: streams that stand, and every view asking at once.
/// A program's connection would refuse all past the 64th.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_s_views_all_find_a_place_at_its_start() {
    let (mut raw, fixture, _stop) = channel(Limits::default().of_the_window());
    assert_eq!(raw.hello().await["max_in_flight"], 256);
    let mut waiting = std::collections::HashSet::new();
    for _ in 0..60 {
        let standing = id();
        raw.watch(&standing, "fx.stream_held", json!({})).await;
        waiting.insert(standing);
    }
    for _ in 0..60 {
        let asked = id();
        raw.call(&asked, "fx.held", json!({})).await;
        waiting.insert(asked);
    }
    assert!(
        eventually(Duration::from_secs(5), || Counts::get(
            &fixture.counts.calls
        ) == 120)
        .await,
        "all 120 run at once"
    );
    fixture.gate.open();
    while !waiting.is_empty() {
        let frame = raw.frame().await.expect("an answer to each");
        assert!(frame.get("error").is_none(), "{frame}");
        if frame["type"] != "event" {
            assert!(waiting.remove(frame["call_id"].as_str().unwrap()));
        }
    }
}

#[tokio::test]
async fn a_shutdown_closes_the_channel() {
    let (mut raw, _fixture, stop) = channel(Limits::default());
    raw.hello().await;
    stop.send_replace(true);
    let bytes = raw.drain_bytes().await;
    assert!(
        String::from_utf8_lossy(&bytes).contains("\"type\":\"close\""),
        "the channel closes"
    );
}

/// Story 0.14.1 S1 (review F1): the person's own channel keeps a module's
/// error kind and sentence (`not_held`, `unknown_domain` reach keeper's
/// window as embedded mode words them); a door's socket still gets keeper's
/// fixed sentence alone (`envelope.rs`, m1). An unknown id keeps keeper's.
#[tokio::test]
async fn a_modules_refusal_keeps_its_kind_and_sentence_on_the_channel() {
    let (mut raw, _fixture, _stop) = channel(Limits::default());
    raw.hello().await;
    let call = id();
    raw.call(&call, "fx.fail_path", json!({})).await;
    let reply = raw.terminal(&call, &mut Vec::new()).await;
    let error = &reply["error"];
    assert_eq!(error["code"], "UNAVAILABLE", "{reply}");
    assert_eq!(error["reason"], "storage_unavailable", "{reply}");
    assert_eq!(
        error["message"],
        "cannot open /home/secret-person/.local/share/keeper.db"
    );

    // A client's own kind for a keeper that does not answer, said by a module
    // of something else: never keeper's sentence about itself.
    let neighbour = id();
    raw.call(&neighbour, "fx.neighbour", json!({})).await;
    let reply = raw.terminal(&neighbour, &mut Vec::new()).await;
    assert_eq!(reply["error"]["reason"], "not_running", "{reply}");
    assert_eq!(
        reply["error"]["message"], "The neighbour does not run.",
        "{reply}"
    );

    let unknown = id();
    raw.call(&unknown, "fx.no_such_operation", json!({})).await;
    let reply = raw.terminal(&unknown, &mut Vec::new()).await;
    assert_eq!(reply["error"]["code"], "NOT_FOUND", "{reply}");
    assert_eq!(reply["error"]["reason"], "unknown_operation", "{reply}");
    assert_eq!(
        reply["error"]["message"],
        keeper_wire_api::sentence(keeper_wire_api::Code::NotFound, "unknown_operation")
    );
}
