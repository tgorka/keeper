//! Opening a room as the producer does it, against a loopback homeserver
//! (102.6, R468): the window filled from older history in Rust — one page at
//! a time until it draws enough, never again after a page failed. A
//! `/messages` with a `from` is a page of the fill; one without is answered
//! once released (`release_search`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::ruma::OwnedRoomId;
use matrix_sdk::Client;
use matrix_sdk_ui::Timeline;
use serde_json::{json, Value};

use super::{forward_timeline, open_timeline, HistoryAsks, Shows};
use crate::account::tests::homeserver::{
    self, message, page, room_state, state, sync, Drawn, Homeserver, BEN, ME, NEWEST,
};
use crate::forges::testing::Reply;
use crate::vm::{
    PaginationState, PaginationStatusBatch, TimelineBatch, TimelineItemVm, TimelineOp,
};

const ROOM: &str = "!open:h";

/// The view under test: its id, as an account's registry would give it.
const VIEW: u64 = 7;

/// What a producer sent, and the producer, which ends with it.
struct Opened {
    drawn: Drawn,
    producer: tokio::task::JoinHandle<()>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.producer.abort();
    }
}

impl std::ops::Deref for Opened {
    type Target = Drawn;
    fn deref(&self) -> &Drawn {
        &self.drawn
    }
}

/// A custom state event the timeline never draws (an agent host's claim
/// renewal, in the rooms of keeper before 108.2).
fn claim(n: u64) -> Value {
    state(
        "dev.keeper.agent.claim",
        "",
        BEN,
        json!({ "v": 1, "host": "desk", "agent": BEN, "renewed_at": n }),
        3_000 + n,
    )
}

fn said(text: &str, n: u64) -> Value {
    message(BEN, json!({ "msgtype": "m.text", "body": text }), n)
}

/// The room's homeserver and the person's client at it. The header's search —
/// `/messages` without a `from` — is held until [`Device::release_search`].
struct Device {
    server: Homeserver,
    client: Client,
}

impl Device {
    async fn new(pages: HashMap<String, Reply>) -> Device {
        let server = Homeserver::new();
        server.hold_page(NEWEST, true);
        for (from, page) in pages {
            server.serve_page(&from, page);
        }
        let client = Client::builder()
            .homeserver_url(server.base())
            .build()
            .await
            .expect("client");
        homeserver::restore(&client).await;
        client.event_cache().subscribe().expect("event cache");
        Device { server, client }
    }

    /// Sync `body`. The event cache takes it in on a task of its own, after
    /// `sync_once` returned, so a room opened right after may get its
    /// events through the stream rather than in the snapshot.
    async fn sync(&self, body: Value) {
        self.server.queue_sync(body);
        homeserver::sync_once(&self.client).await;
    }

    /// Sync `body` and wait until the room's event cache holds its timeline,
    /// for a test about what the snapshot (the first batch) carries.
    async fn sync_cached(&self, body: Value) {
        homeserver::bring(&self.server, &self.client, body).await;
    }

    fn release_search(&self) {
        self.server.hold_page(NEWEST, false);
    }

    /// How often the fill asked for the page at `from`.
    fn asked(&self, from: &str) -> usize {
        self.server
            .asked("/messages")
            .iter()
            .filter(|seen| seen.query.get("from").map(String::as_str) == Some(from))
            .count()
    }

    async fn open(&self) -> Opened {
        self.open_asking().await.0
    }

    /// Open the room, with where the person's asks for older history reach
    /// its producer and the timeline the person's own pagination pages.
    async fn open_asking(&self) -> (Opened, HistoryAsks, Arc<Timeline>) {
        let room: OwnedRoomId = ROOM.try_into().expect("room");
        let open = open_timeline(&self.client, &room, "acct", VIEW, &Shows::Room)
            .await
            .expect("timeline");
        let (asks, timeline) = (open.asks(), open.timeline());
        let batches: Arc<Mutex<Vec<TimelineBatch>>> = Arc::default();
        let sink = Arc::clone(&batches);
        let producer = tokio::spawn(forward_timeline(
            open,
            room,
            Box::new(move |batch| {
                sink.lock().expect("batches").push(batch);
                true
            }),
        ));
        let drawn = Drawn { batches };
        (Opened { drawn, producer }, asks, timeline)
    }
}

fn messages(drawn: &Drawn) -> usize {
    drawn
        .items()
        .iter()
        .filter(|item| matches!(item, TimelineItemVm::Message { .. }))
        .count()
}

/// 102.6 #3: a window that draws nothing — the newest events are claim
/// renewals — pages back in Rust, page after page, and stops once it draws
/// a screen's start, without the webview asking.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_draws_nothing_fills_itself_and_stops_when_it_draws_enough() {
    let pages = HashMap::from([
        (
            "p1".to_owned(),
            page(
                (10..14).map(|n| said(&format!("m{n}"), n)).collect(),
                Some("q2"),
            ),
        ),
        (
            "q2".to_owned(),
            page(
                (20..28).map(|n| said(&format!("m{n}"), n)).collect(),
                Some("q3"),
            ),
        ),
        (
            "q3".to_owned(),
            page(
                (45..60).map(|n| said(&format!("m{n}"), n)).collect(),
                Some("q4"),
            ),
        ),
    ]);
    let device = Device::new(pages).await;
    device.release_search();
    device
        .sync(sync(
            1,
            ROOM,
            room_state(BEN),
            (1..=5).map(claim).collect(),
            true,
        ))
        .await;
    let drawn = device.open().await;
    drawn
        .until("a screen's start of messages", |drawn| {
            messages(drawn) >= 10
        })
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        (device.asked("p1"), device.asked("q2"), device.asked("q3")),
        (1, 1, 0),
        "two pages, and none once the window drew enough"
    );
    assert_eq!(messages(&drawn), 12);
}

/// 102.6 #3: a window that already draws enough — the SDK shows a room's
/// newest 20 items at first — asks the server for no older page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_draws_enough_asks_for_nothing_older() {
    let device = Device::new(HashMap::new()).await;
    device.release_search();
    device
        .sync_cached(sync(
            1,
            ROOM,
            room_state(BEN),
            (1..=30).map(|n| said(&format!("m{n}"), n)).collect(),
            true,
        ))
        .await;
    let drawn = device.open().await;
    drawn
        .until("the first batch", |drawn| messages(drawn) >= 10)
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(device.asked("p1"), 0, "no page was asked for");
}

/// 102.6 #3, R381: a fill page the server refuses is said where the person
/// looks — the boundary's failed state, with its Retry — and the window is
/// not filled again on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_fill_page_is_said_once_and_not_asked_again() {
    let pages = HashMap::from([(
        "p1".to_owned(),
        Reply::json(403, r#"{"errcode":"M_FORBIDDEN","error":"no"}"#),
    )]);
    let device = Device::new(pages).await;
    device.release_search();
    device
        .sync(sync(
            1,
            ROOM,
            room_state(BEN),
            (1..=5).map(claim).collect(),
            true,
        ))
        .await;
    let drawn = device.open().await;
    drawn
        .until("the failed fill said", |drawn| {
            drawn.batches.lock().expect("batches").iter().any(|batch| {
                batch
                    .pagination
                    .is_some_and(|status| status.state == PaginationState::Failed)
            })
        })
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(device.asked("p1"), 1, "the failed page is not asked again");
}

/// The newest pagination status the producer sent.
fn status(drawn: &Drawn) -> Option<PaginationStatusBatch> {
    drawn
        .batches
        .lock()
        .expect("batches")
        .iter()
        .rev()
        .find_map(|batch| batch.pagination)
}

fn drawn_text(drawn: &Drawn, text: &str) -> bool {
    drawn
        .items()
        .iter()
        .any(|item| matches!(item, TimelineItemVm::Message { body, .. } if body == text))
}

fn failed(drawn: &Drawn) -> bool {
    status(drawn).is_some_and(|status| status.state == PaginationState::Failed)
}

/// R509/01: the room's start is the SDK's current word, not a lasting fact.
/// The fill reaches the start; a limited sync of nothing but claims then
/// unloads the window to its last chunk, and the fill pages again on its
/// own — no renderer asks — until the earlier message shows once more. The
/// header's search is held unanswered the whole time and is no obstacle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_unloaded_after_reaching_its_start_fills_again() {
    let pages = HashMap::from([("p1".to_owned(), page(vec![said("early", 2)], None))]);
    let device = Device::new(pages).await;
    device
        .sync(sync(1, ROOM, room_state(BEN), vec![claim(1)], true))
        .await;
    let drawn = device.open().await;
    drawn
        .until("the fill reaches the start", |drawn| {
            drawn_text(drawn, "early")
                && status(drawn)
                    .is_some_and(|status| status.state == PaginationState::Idle && status.hit_start)
        })
        .await;
    let before = drawn.batches.lock().expect("batches").len();

    device
        .server
        .serve_page("p2", page(vec![said("early", 2), claim(1)], Some("p1")));
    device
        .sync(sync(
            2,
            ROOM,
            Vec::new(),
            (10..16).map(claim).collect(),
            true,
        ))
        .await;
    drawn
        .until("the window unloaded by the limited sync", |drawn| {
            drawn.batches.lock().expect("batches")[before..]
                .iter()
                .flat_map(|batch| &batch.ops)
                .any(|op| matches!(op, TimelineOp::Clear | TimelineOp::Reset { .. }))
        })
        .await;
    drawn
        .until("the earlier message drawn again", |drawn| {
            drawn_text(drawn, "early")
        })
        .await;
    assert!(device.asked("p2") >= 1, "the fill asked past the new gap");
}

/// R509/02: the person's Retry reaches the fill's owner. A failed fill page
/// is tried again; its page brings only claims, and the fill pages on
/// until the older message shows, with no second ask.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_after_a_failed_fill_pages_on_until_something_shows() {
    let pages = HashMap::from([(
        "p1".to_owned(),
        Reply::json(403, r#"{"errcode":"M_FORBIDDEN","error":"no"}"#),
    )]);
    let device = Device::new(pages).await;
    device
        .sync(sync(
            1,
            ROOM,
            room_state(BEN),
            (1..=5).map(claim).collect(),
            true,
        ))
        .await;
    let (drawn, asks, _timeline) = device.open_asking().await;
    drawn.until("the failed fill said", failed).await;

    device
        .server
        .serve_page("p1", page((20..30).map(claim).collect(), Some("q2")));
    device
        .server
        .serve_page("q2", page(vec![said("older", 3)], Some("q3")));
    asks.ask();
    drawn
        .until("the older message after one Retry", |drawn| {
            drawn_text(drawn, "older") && !failed(drawn)
        })
        .await;
}

/// R509/04: a window that draws enough is not filled on its own, but the
/// person's "Load earlier messages" pages it until something older shows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_earlier_brings_something_older_into_a_full_window() {
    let device = Device::new(HashMap::new()).await;
    device
        .sync_cached(sync(
            1,
            ROOM,
            room_state(BEN),
            (100..112).map(|n| said(&format!("m{n}"), n)).collect(),
            true,
        ))
        .await;
    let (drawn, asks, _timeline) = device.open_asking().await;
    drawn
        .until("the window at rest, more to load", |drawn| {
            messages(drawn) == 12
                && status(drawn).is_some_and(|status| {
                    status.state == PaginationState::Idle && !status.hit_start
                })
        })
        .await;
    assert_eq!(device.asked("p1"), 0, "a full window is not filled");

    device
        .server
        .serve_page("p1", page(vec![said("older", 3)], Some("q2")));
    asks.ask();
    drawn
        .until("the older message", |drawn| drawn_text(drawn, "older"))
        .await;
}

/// R509/03, R381: a fill page the server never answers is a failure the
/// person can retry once its deadline passes, not a window waiting for
/// good; the retried page then fills it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_fill_page_is_a_failure_the_person_can_retry() {
    let device = Device::new(HashMap::new()).await;
    device.release_search();
    device.server.hold_page("p1", true);
    device
        .sync(sync(
            1,
            ROOM,
            room_state(BEN),
            (1..=5).map(claim).collect(),
            true,
        ))
        .await;
    let (drawn, asks, _timeline) = device.open_asking().await;
    drawn.until("the stalled page said as failed", failed).await;

    device
        .server
        .serve_page("p1", page(vec![said("older", 3)], None));
    device.server.hold_page("p1", false);
    asks.ask();
    drawn
        .until("the older message after Retry", |drawn| {
            drawn_text(drawn, "older") && !failed(drawn)
        })
        .await;
}

/// The redacted stub of `key`'s item, by its send state, if it is one.
fn redacted(drawn: &Drawn, key: &str) -> Option<Option<crate::vm::SendState>> {
    drawn.items().into_iter().find_map(|item| match item {
        TimelineItemVm::Redacted {
            key: k, send_state, ..
        } if k == key => Some(send_state),
        _ => None,
    })
}

/// How many requests to `segment` the server has seen.
fn requests_to(device: &Device, segment: &str) -> usize {
    device.server.asked(segment).len()
}

/// The send state of the message drawn with `body`, if one is drawn.
fn message_state(drawn: &Drawn, body: &str) -> Option<Option<crate::vm::SendState>> {
    drawn.items().into_iter().find_map(|item| match item {
        TimelineItemVm::Message {
            body: b,
            send_state,
            ..
        } if b == body => Some(send_state),
        _ => None,
    })
}

/// The render key of the message drawn with `body`.
fn message_key(drawn: &Drawn, body: &str) -> String {
    drawn
        .key(body)
        .unwrap_or_else(|| panic!("no message {body:?} drawn"))
}

/// How many times each race test goes round: each round is one more
/// chance for the server's refusal to land in the SDK's gap.
const ROUNDS: usize = 4;

/// matrix-sdk-ui 0.19 queues a deletion (#6428), and a refused request
/// holds the room's later sends behind it (#6843). The server refuses each
/// deletion at once, so on a busy device the refusal can reach the SDK's
/// queue before the queue said what it queued and the timeline draws the
/// stub as sending for good (`missed`). The stub shows a refused deletion
/// as failed all the same, never as deleted or sending; Cancel restores
/// the message and the held send goes out; Retry queues the deletion
/// again, and once the server takes it the stub is deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_deletion_says_so_and_cancel_or_retry_resolve_it() {
    use crate::send::{self, MessageKind, SendTrigger};
    use crate::vm::SendState;

    let device = Device::new(HashMap::new()).await;
    device.release_search();
    device
        .server
        .refuse("/redact/", 403, "M_FORBIDDEN", "not yours");
    device
        .sync_cached(sync(
            1,
            ROOM,
            room_state(BEN),
            vec![
                said("theirs", 1),
                message(ME, json!({ "msgtype": "m.text", "body": "mine" }), 2),
            ],
            false,
        ))
        .await;
    let (drawn, _asks, timeline) = device.open_asking().await;
    drawn
        .until("my message", |drawn| drawn_text(drawn, "mine"))
        .await;
    let key = message_key(&drawn, "mine");

    for round in 1..=ROUNDS {
        send::redact(&timeline, &key, None).await.expect("queued");
        drawn
            .until("the refused deletion", |drawn| {
                redacted(drawn, &key) == Some(Some(SendState::Failed))
            })
            .await;
        let after = format!("after {round}");
        send::submit(
            &timeline,
            &after,
            MessageKind::Text,
            None,
            SendTrigger::ComposerSend,
        )
        .await
        .expect("queued");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            requests_to(&device, "/send/m.room.message/"),
            round - 1,
            "a later send waits behind the refused deletion"
        );

        send::cancel(&timeline, &key).await.expect("cancelled");
        drawn
            .until("my message back, and the held send gone out", |drawn| {
                redacted(drawn, &key).is_none()
                    && drawn_text(drawn, "mine")
                    && requests_to(&device, "/send/m.room.message/") == round
            })
            .await;
    }

    send::redact(&timeline, &key, None).await.expect("queued");
    drawn
        .until("refused again", |drawn| {
            redacted(drawn, &key) == Some(Some(SendState::Failed))
        })
        .await;
    let refused = requests_to(&device, "/redact/");
    device.server.allow("/redact/");
    send::retry(&timeline, &key).await.expect("retried");
    drawn
        .until("deleted once the server took it", |drawn| {
            matches!(redacted(drawn, &key), Some(None | Some(SendState::Sent)))
                && requests_to(&device, "/redact/") > refused
        })
        .await;
}

/// A message the server refuses at once is drawn as failed, not as sending
/// for good (`missed`: the SDK's `send_raw` and `unwedge` wake the sending
/// task before they say what they queued), and it holds the room's later
/// sends. Cancel removes it and the held send goes out; Retry sends it once
/// the server takes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_message_says_so_and_cancel_or_retry_resolve_it() {
    use crate::send::{self, MessageKind, SendTrigger};
    use crate::vm::SendState;

    let device = Device::new(HashMap::new()).await;
    device.release_search();
    device
        .sync_cached(sync(
            1,
            ROOM,
            room_state(BEN),
            vec![said("theirs", 1)],
            false,
        ))
        .await;
    let (drawn, _asks, timeline) = device.open_asking().await;
    drawn
        .until("their message", |drawn| drawn_text(drawn, "theirs"))
        .await;
    let submit = |body: String| {
        let timeline = Arc::clone(&timeline);
        async move {
            send::submit(
                &timeline,
                &body,
                MessageKind::Text,
                None,
                SendTrigger::ComposerSend,
            )
            .await
            .expect("queued");
        }
    };
    let sent =
        |state: Option<Option<SendState>>| matches!(state, Some(None | Some(SendState::Sent)));

    for round in 1..=ROUNDS {
        let (refused, held) = (format!("refused {round}"), format!("held {round}"));
        device
            .server
            .refuse("/send/m.room.message/", 403, "M_FORBIDDEN", "muted");
        submit(refused.clone()).await;
        drawn
            .until("the refused message", |drawn| {
                message_state(drawn, &refused) == Some(Some(SendState::Failed))
            })
            .await;
        let asked = requests_to(&device, "/send/m.room.message/");
        submit(held.clone()).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            requests_to(&device, "/send/m.room.message/"),
            asked,
            "a later send waits behind the refused message"
        );
        device.server.allow("/send/m.room.message/");
        let key = message_key(&drawn, &refused);
        if round % 2 == 1 {
            send::cancel(&timeline, &key).await.expect("cancelled");
            drawn
                .until("the refused message gone, the held one sent", |drawn| {
                    !drawn_text(drawn, &refused) && sent(message_state(drawn, &held))
                })
                .await;
        } else {
            send::retry(&timeline, &key).await.expect("retried");
            drawn
                .until("the refused message sent, then the held one", |drawn| {
                    sent(message_state(drawn, &refused)) && sent(message_state(drawn, &held))
                })
                .await;
        }
    }
}
