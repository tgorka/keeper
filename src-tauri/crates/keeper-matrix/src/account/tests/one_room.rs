//! D-53 (Companion E05 S2, E05-REQ-01): the one row of a window that holds no
//! inbox. It is the inbox's own row of that room, the inbox goes on beside two
//! views of the room that both send, and both the row and what is heard of the
//! room end when the person is no longer in it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use matrix_sdk::ruma::RoomId;
use matrix_sdk::Client;
use serde_json::{json, Value};

use crate::account::tests::homeserver::{
    bridge_state, bring, cached, message, room_state, sent_back, state, sync, text, Homeserver,
    Person, BEN, ME,
};
use crate::send::MessageKind;
use crate::timeline::Shows;
use keeper_core::registry;
use keeper_core::vm::{InboxBatch, InboxOp, InboxRoomVm, NetworksSnapshot, SpacesSnapshot};

const ACCOUNT: &str = "acct";
const ROOM: &str = "!team:h";

/// A room a Slack bridge made, that holds one message of Ben's.
async fn room() -> (Homeserver, Person, Client) {
    let server = Homeserver::new();
    let mut held = room_state(BEN);
    held.push(state("m.room.name", "", BEN, json!({ "name": "Team" }), 5));
    held.push(bridge_state("slackgo", "Slack", 6));
    let said = vec![message(BEN, text("morning"), 7)];
    let first = sync(1, ROOM, held, said, false);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    (server, person, client)
}

/// The rows an inbox window shows, as the frontend's store folds its batches.
#[derive(Clone, Default)]
struct Rows(Arc<Mutex<Vec<InboxRoomVm>>>);

impl Rows {
    fn fold(&self, batch: InboxBatch) {
        let mut rows = self.0.lock().expect("rows");
        for op in batch.ops {
            match op {
                InboxOp::Reset { rooms } => *rows = rooms,
                InboxOp::Append { rooms } => rows.extend(rooms),
                InboxOp::Clear => rows.clear(),
                InboxOp::Insert { index, room } => rows.insert(index as usize, room),
                InboxOp::Set { index, room } => rows[index as usize] = room,
                InboxOp::Remove { index } => drop(rows.remove(index as usize)),
            }
        }
    }

    fn row(&self) -> Option<InboxRoomVm> {
        let rows = self.0.lock().expect("rows");
        rows.iter().find(|row| row.room_id == ROOM).cloned()
    }
}

/// keeper's main window: the merged inbox.
async fn main_window(person: &Person) -> Rows {
    let rows = Rows::default();
    let into = rows.clone();
    person
        .manager
        .subscribe_inbox(
            &person.platform(),
            Box::new(move |batch| {
                into.fold(batch);
                true
            }),
            Box::new(|_: InboxBatch| true),
            Box::new(|_: InboxBatch| true),
            Box::new(|_: InboxBatch| true),
            Box::new(|_: SpacesSnapshot| true),
            Box::new(|_: NetworksSnapshot| true),
        )
        .await
        .expect("the inbox");
    rows
}

fn id_of(event: &Value) -> String {
    event["event_id"].as_str().expect("an event id").to_owned()
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The room open in the main window and in the messages window: both send, the
/// main window's list still moves, and the one row is that list's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_windows_send_and_the_list_goes_on() {
    let (server, person, client) = room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let inbox = main_window(&person).await;
    until("the room's row", || inbox.row().is_some()).await;
    let chats = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let window = person.open(ACCOUNT, ROOM, Shows::Room).await;
    for (view, said) in [(&chats, "from chats"), (&window, "from the window")] {
        manager
            .send_text(
                &platform,
                ACCOUNT,
                ROOM,
                view.id,
                said,
                MessageKind::Text,
                said,
            )
            .await
            .expect("sent");
    }
    let sent = server.until_asked("/send/m.room.message/", 2).await;
    let said: Vec<_> = sent
        .iter()
        .map(|seen| seen.json()["body"].clone())
        .collect();
    assert_eq!(said, ["from chats", "from the window"]);

    // The SDK takes in what was sent a moment after the server's answer. Ben's message comes
    // after that here; what happens when it comes before is the test below.
    let mut more: Vec<_> = sent
        .iter()
        .zip(20..)
        .map(|(seen, n)| sent_back(seen, n))
        .collect();
    let ids: Vec<_> = more.iter().map(id_of).collect();
    cached(&client, &RoomId::parse(ROOM).expect("a room id"), &ids).await;
    more.push(message(BEN, text("and the list?"), 30));
    bring(&server, &client, sync(2, ROOM, Vec::new(), more, false)).await;
    let newest = |row: Option<InboxRoomVm>| row.and_then(|row| row.last_message);
    until("the list moves", || {
        newest(inbox.row()).as_deref() == Some("and the list?")
    })
    .await;

    let one = manager
        .conversation_room(&platform, ACCOUNT, ROOM)
        .await
        .expect("read")
        .expect("in the room");
    assert_eq!(one.account_user_id, ME);
    assert_eq!(Some(&one.room), inbox.row().as_ref());
    assert_eq!(
        (one.room.display_name.as_str(), one.room.network.as_deref()),
        ("Team", Some("Slack"))
    );
    assert_eq!(one.room.network_id.as_deref(), Some("slack"));
    assert!(one.room.is_unread, "{:?}", one.room);

    // What the list adds to a room itself: its account's hue and the pin.
    registry::set_pin(&person.platform.data_dir, ACCOUNT, ROOM, 0).expect("pinned");
    let hue = registry::list_accounts(&person.platform.data_dir).expect("accounts")[0].hue_index;
    let pinned = manager
        .conversation_room(&platform, ACCOUNT, ROOM)
        .await
        .expect("read")
        .expect("in the room");
    assert!(pinned.room.is_pinned);
    assert_eq!(Some(pinned.room.hue_index), hue);
}

/// The answer to a message sent here is late, and a sync brings that message and Ben's
/// newer one first: Ben's stays the list's newest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "matrix-sdk 0.20.1 puts the own message behind Ben's when its answer comes; repaired by \
            matrix-org/matrix-rust-sdk#7418, which is in no release yet (28 Dec 2026)"]
async fn a_late_answer_leaves_the_newer_message_last() {
    let (server, person, client) = room().await;
    let inbox = main_window(&person).await;
    until("the room's row", || inbox.row().is_some()).await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    server.stall("/send/", true);
    person
        .manager
        .send_text(
            &person.platform(),
            ACCOUNT,
            ROOM,
            view.id,
            "mine",
            MessageKind::Text,
            "mine",
        )
        .await
        .expect("sent");
    let sent = server.until_asked("/send/m.room.message/", 1).await;
    let more = vec![
        sent_back(&sent[0], 20),
        message(BEN, text("and the list?"), 30),
    ];
    bring(&server, &client, sync(2, ROOM, Vec::new(), more, false)).await;
    server.stall("/send/", false);
    let newest = || inbox.row().and_then(|row| row.last_message);
    until("the list moves", || {
        newest().as_deref() == Some("and the list?")
    })
    .await;
    // Nothing says when the answer has been taken in.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(newest().as_deref(), Some("and the list?"));
    assert!(inbox.row().expect("the row").is_unread);
}

/// No room, no row: another account, a room it is not in, an id that is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_the_account_is_not_in_has_no_row() {
    let (server, person, _client) = room().await;
    let platform = person.platform();
    let before = server.requests().len();
    for (account, room) in [
        ("other", ROOM),
        (ACCOUNT, "!elsewhere:h"),
        (ACCOUNT, "nonsense"),
        (ACCOUNT, ""),
    ] {
        let read = person
            .manager
            .conversation_room(&platform, account, room)
            .await;
        assert_eq!(read.expect("read"), None, "{account} {room}");
    }
    assert_eq!(server.requests().len(), before, "no server was asked");
}

/// Told when it is dropped, as the shell's is.
struct Ended(Arc<Mutex<bool>>);

impl Drop for Ended {
    fn drop(&mut self) {
        *self.0.lock().expect("ended") = true;
    }
}

/// Hear the room through a view, and be told once nothing more will come.
async fn heard(person: &Person) -> Arc<Mutex<bool>> {
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let told: Arc<Mutex<bool>> = Arc::default();
    let ended = Ended(Arc::clone(&told));
    person
        .manager
        .subscribe_room_drafts(
            ACCOUNT,
            ROOM,
            view.id,
            Box::new(move |_| {
                let _held = &ended;
                true
            }),
        )
        .await
        .expect("heard");
    told
}

/// The person left the room, here or on another device: what is heard of it ends
/// though its view is open, and there is no row from then on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaving_the_room_ends_what_is_heard_of_it() {
    let (server, person, client) = room().await;
    let ended = heard(&person).await;
    // Anything else about the room ends nothing.
    let renamed = state("m.room.name", "", BEN, json!({ "name": "Crew" }), 40);
    bring(
        &server,
        &client,
        sync(2, ROOM, vec![renamed], Vec::new(), false),
    )
    .await;
    let platform = person.platform();
    let row = || person.manager.conversation_room(&platform, ACCOUNT, ROOM);
    let named = row().await.expect("read").expect("in the room");
    assert_eq!(named.room.display_name, "Crew");
    assert!(!*ended.lock().expect("ended"));

    let left = json!({
        "next_batch": "s3",
        "rooms": { "leave": { ROOM: { "timeline": { "events": [
            {
                "type": "m.room.member",
                "state_key": ME,
                "sender": ME,
                "event_id": "$left:h",
                "origin_server_ts": 41,
                "content": { "membership": "leave" },
            },
        ] } } } },
    });
    bring(&server, &client, left).await;
    until("the end of it", || *ended.lock().expect("ended")).await;
    assert_eq!(row().await.expect("read"), None);
}

/// The account signed out: the same, and by the time the end is told the row is
/// gone, so whoever reads it then reads that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signing_out_ends_what_is_heard_of_its_rooms() {
    let (_server, person, client) = room().await;
    drop(client);
    let ended = heard(&person).await;
    let platform = person.platform();
    person.manager.shutdown(ACCOUNT).await;
    until("the end of it", || *ended.lock().expect("ended")).await;
    let read = person.manager.conversation_room(&platform, ACCOUNT, ROOM);
    assert_eq!(read.await.expect("read"), None);
}
