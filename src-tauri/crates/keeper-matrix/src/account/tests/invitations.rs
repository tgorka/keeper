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
use keeper_core::error::{CoreError, SendError};
use keeper_core::vm::{SendState, TimelineItemVm, TimelineOp};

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

/// Somebody invited again to a room they left, which was not encrypted then, and what
/// they were told of it since says nothing of that. With their view of it.
async fn invited_again(server: &Homeserver) -> (Person, Client, View) {
    server.name_everybody();
    let open = sync(1, ROOM, room_state(BEN), Vec::new(), false);
    let (person, client) = Person::with_rooms(server, ACCOUNT, open).await;
    let room = matrix_sdk::ruma::RoomId::parse(ROOM).expect("a room id");
    let room = client.get_room(&room).expect("the room");
    room.request_encryption_state().await.expect("asked");
    let left = json!({ "timeline": { "events": [member(ME, ME, "leave", 20)] } });
    let left = json!({ "next_batch": "s2", "rooms": { "leave": { ROOM: left } } });
    bring(server, &client, left).await;
    bring(server, &client, invited_in_the_open(3)).await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    (person, client, view)
}

/// Sync `n`: Ben invites the person to a room, with no word of encryption.
fn invited_in_the_open(n: u64) -> Value {
    let mut held = room_state(BEN);
    held.truncate(2);
    held.push(member(ME, BEN, "invite", 21));
    json!({
        "next_batch": format!("s{n}"),
        "rooms": { "invite": { ROOM: { "invite_state": { "events": held } } } },
    })
}

const STATE: &str = "/state/m.room.encryption";

fn seal_it(server: &Homeserver) {
    let sealing = json!({ "algorithm": "m.megolm.v1.aes-sha2" });
    server.holds_state(ROOM, "m.room.encryption", sealing);
}

/// The room was encrypted since the person left it. No sync has said so yet, nor does the
/// invitation; the server does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_encrypted_since_the_person_left_it_is_answered_encrypted() {
    let server = Homeserver::new();
    let (person, _client, view) = invited_again(&server).await;
    seal_it(&server);
    say(&person, &view, "I am coming").await;
    server.until_asked(SEND, 1).await;
    assert_eq!(server.asked("/send/").len(), 1);
}

/// The server does not answer whether it is: that is no "no", so nothing leaves until it
/// does, and then it goes by itself, encrypted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_does_not_say_gets_nothing_until_it_does() {
    let server = Homeserver::new();
    let (person, _client, view) = invited_again(&server).await;
    server.stall(STATE, true);
    say(&person, &view, "I am coming").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(server.asked("/send/").len(), 0);
    seal_it(&server);
    server.stall(STATE, false);
    server.until_asked(SEND, 1).await;
    assert_eq!(server.asked("/send/").len(), 1);
}

/// It says yes, and that cannot be written down here: the person is told that keeper is
/// not sure, nothing leaves, and what they send next goes encrypted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_cannot_be_written_down_is_not_sent_in_the_open() {
    let server = Homeserver::new();
    let (person, _client, view) = invited_again(&server).await;
    seal_it(&server);
    let store = format!("accounts/{ACCOUNT}/sdk/matrix-sdk-state.sqlite3");
    let store = person.platform.data_dir.join(store);
    let store = rusqlite::Connection::open(store).expect("the store");
    store
        .execute_batch(
            "CREATE TRIGGER no BEFORE INSERT ON room_info
             WHEN instr(CAST(NEW.data AS TEXT), 'megolm') > 0
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        )
        .expect("broken");
    let (platform, text) = (person.platform(), MessageKind::Text);
    let said = "I am coming";
    let sent = person
        .manager
        .send_text(&platform, ACCOUNT, ROOM, view.id, said, text, said)
        .await;
    let not_sure = CoreError::Send(SendError::NotSure).to_string();
    assert_eq!(sent.expect_err("not sent").to_string(), not_sure);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(server.asked("/send/").len(), 0);
    // It holds without having been written down.
    store.execute_batch("DROP TRIGGER no;").expect("mended");
    say(&person, &view, "with a rope").await;
    server.until_asked(SEND, 1).await;
    assert_eq!(server.asked("/send/").len(), 1);
}

/// The invitation says that the room is encrypted, and the server that there is no such
/// thing, as the room is opened, or as the person joins: the invitation holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invitation_that_names_encryption_holds_against_the_server() {
    for opened in [true, false] {
        let server = Homeserver::new();
        server.name_everybody();
        let (person, _client) = Person::with_rooms(&server, ACCOUNT, invited(1)).await;
        if opened {
            let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
            say(&person, &view, "I am coming").await;
        } else {
            let platform = person.platform();
            let sent = person
                .manager
                .send_approval(&platform, ACCOUNT, ROOM, "I am coming");
            sent.await.expect("taken");
        }
        server.until_asked(SEND, 1).await;
        assert_eq!(server.asked("/send/").len(), 1);
    }
}

/// A room that nobody encrypted, by the invitation's, the server's and every sync's word:
/// it is written to in the open at once, and after keeper was closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_that_is_not_encrypted_is_written_to_as_ever() {
    const OPEN: &str = "/send/m.room.message/";
    let server = Homeserver::new();
    server.name_everybody();
    let (person, _client) = Person::with_rooms(&server, ACCOUNT, invited_in_the_open(1)).await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    say(&person, &view, "I am coming").await;
    server.until_asked(OPEN, 1).await;
    person.manager.shutdown_all().await;

    let platform = person.platform.clone();
    let manager = crate::account::AccountManager::new(platform.as_ref(), &platform.data_dir);
    let again = Person { platform, manager };
    let platform = again.platform();
    let heard = again
        .manager
        .subscribe_outbox(&platform, ACCOUNT, "!none:h", Box::new(|_| true));
    heard.await.expect("live");
    again.live(ACCOUNT).await;
    let view = again.open(ACCOUNT, ROOM, Shows::Room).await;
    say(&again, &view, "with a rope").await;
    server.until_asked(OPEN, 2).await;
    assert_eq!(server.asked(SEND).len(), 0);
}
