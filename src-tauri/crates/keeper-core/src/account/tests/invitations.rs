//! A message into a room the person is only invited to: it joins them, and they never
//! see it fail once the server has. A sync that was under way during the join says
//! once more that they are invited, and the SDK's send queue goes by that.

use std::time::Duration;

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::homeserver::{
    bring, member, room_state, state, sync, sync_once, Homeserver, Person, View, BEN, ME,
};
use crate::send::MessageKind;
use crate::timeline::Shows;
use crate::vm::{SendState, TimelineItemVm, TimelineOp};

const ACCOUNT: &str = "acct";
const ROOM: &str = "!r:h";
const SEND: &str = "/send/m.room.encrypted/";

fn encrypted() -> Value {
    let sealing = json!({ "algorithm": "m.megolm.v1.aes-sha2" });
    state("m.room.encryption", "", BEN, sealing, 2)
}

/// Sync `n`: Ben invites the person to an encrypted room.
fn invited(n: u64) -> Value {
    let mut held = room_state(BEN);
    held.truncate(2);
    held.extend([encrypted(), member(ME, BEN, "invite", 6)]);
    json!({
        "next_batch": format!("s{n}"),
        "rooms": { "invite": { ROOM: { "invite_state": { "events": held } } } },
    })
}

/// Sync `n`: the person is in it.
fn joined(n: u64) -> Value {
    let mut held = room_state(BEN);
    held.push(encrypted());
    sync(n, ROOM, held, Vec::new(), false)
}

async fn say(person: &Person, view: &View, said: &str) {
    let platform = person.platform();
    let text = MessageKind::Text;
    let sent = person
        .manager
        .send_text(&platform, ACCOUNT, ROOM, view.id, said, text, said);
    sent.await.expect("taken");
}

/// Whether `view` ever drew a message as failed.
fn ever_failed(view: &View) -> bool {
    let failed = |item: &TimelineItemVm| {
        let TimelineItemVm::Message { send_state, .. } = item else {
            return false;
        };
        *send_state == Some(SendState::Failed)
    };
    let batches = view.drawn.batches.lock().expect("batches");
    let ops = batches.iter().flat_map(|batch| &batch.ops);
    ops.into_iter().any(|op| match op {
        TimelineOp::Reset { items } | TimelineOp::Append { items } => items.iter().any(failed),
        TimelineOp::PushFront { item }
        | TimelineOp::PushBack { item }
        | TimelineOp::Insert { item, .. }
        | TimelineOp::Set { item, .. } => failed(item),
        _ => false,
    })
}

/// What a sync says that the server answered before the join: invited, still. It
/// comes once the join is answered, and as far as a message gets by then.
async fn a_late_sync(server: &Homeserver, client: &Client) {
    server.until_asked("/join", 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    server.queue_sync(invited(2));
    sync_once(client).await;
    server.stall("/members", false);
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// Two messages, one right after the other, into a room the person is invited to:
/// both go, in their order, and neither is ever drawn as failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_to_an_invitation_goes_though_a_late_sync_forgets_the_join() {
    let server = Homeserver::new();
    server.name_everybody();
    let (person, client) = Person::with_rooms(&server, ACCOUNT, invited(1)).await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    server.stall("/members", true);
    let first = say(&person, &view, "I am coming");
    let second = async {
        server.until_asked("/join", 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        say(&person, &view, "with a rope").await;
    };
    let syncs = async {
        a_late_sync(&server, &client).await;
        assert!(!ever_failed(&view), "{:#?}", view.drawn.items());
        assert_eq!(server.asked(SEND).len(), 0, "nothing leaves on a guess");
        bring(&server, &client, joined(3)).await;
    };
    tokio::join!(first, second, syncs);
    server.until_asked(SEND, 2).await;
    view.key("with a rope").await;
    let items = view.drawn.items();
    let bodies = items.iter().filter_map(|item| match item {
        TimelineItemVm::Message { body, .. } => Some(body.as_str()),
        _ => None,
    });
    assert_eq!(bodies.collect::<Vec<_>>(), ["I am coming", "with a rope"]);
    assert!(!ever_failed(&view), "{items:#?}");
    assert_eq!(server.asked("/join").len(), 1);
}

/// No sync says it, for as long as keeper waits: the server's own answer to the join
/// is what counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_join_no_sync_tells_of_is_believed_in_the_end() {
    let server = Homeserver::new();
    server.name_everybody();
    let (person, client) = Person::with_rooms(&server, ACCOUNT, invited(1)).await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let late = a_late_sync(&server, &client);
    tokio::join!(say(&person, &view, "I am coming"), late);
    server.until_asked(SEND, 1).await;
    assert!(!ever_failed(&view), "{:#?}", view.drawn.items());
}

/// A room that was not encrypted when the person left it, and is by the time they answer
/// the next invitation to it. No sync has said so yet, nor does the invitation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_encrypted_since_the_person_left_it_is_answered_encrypted() {
    let server = Homeserver::new();
    server.name_everybody();
    let open = sync(1, ROOM, room_state(BEN), Vec::new(), false);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, open).await;
    let room = matrix_sdk::ruma::RoomId::parse(ROOM).expect("a room id");
    let room = client.get_room(&room).expect("the room");
    room.request_encryption_state().await.expect("asked");
    let left = json!({ "timeline": { "events": [member(ME, ME, "leave", 20)] } });
    let left = json!({ "next_batch": "s2", "rooms": { "leave": { ROOM: left } } });
    bring(&server, &client, left).await;
    let mut held = room_state(BEN);
    held.truncate(2);
    held.push(member(ME, BEN, "invite", 21));
    let again = json!({
        "next_batch": "s3",
        "rooms": { "invite": { ROOM: { "invite_state": { "events": held } } } },
    });
    bring(&server, &client, again).await;
    let sealing = json!({ "algorithm": "m.megolm.v1.aes-sha2" });
    server.holds_state(ROOM, "m.room.encryption", sealing);
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    say(&person, &view, "I am coming").await;
    server.until_asked(SEND, 1).await;
    assert_eq!(server.asked("/send/").len(), 1);
}
