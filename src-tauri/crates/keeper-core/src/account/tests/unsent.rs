//! What the person types and does not send, before a server that must not read it
//! (companion E05).

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::*;
use crate::account::sealed::is_open;
use crate::account::sealed::tests::{
    called, calls, encrypted, guests, nothing, room, unencrypted, GROUP, WORDS,
};
use crate::account::tests::homeserver::{bring, decoded, sync, Homeserver, Person, BEN, ME};

/// The rooms of [`drafts_of`], by what this device knows of each.
const OPEN: &str = "!open:h";
const SEALED: &str = "!sealed:h";
const INVITED: &str = "!invited:h";

/// `body` as a draft in a room's account data, from another device.
fn draft(body: &str) -> Value {
    let content = json!({ "body": body, "updated_ts": 5, "origin": "PHONE" });
    json!({ "events": [{ "type": "dev.keeper.draft", "content": content }] })
}

/// A person in an unencrypted room, an encrypted one, one they are only invited to,
/// and a group made here that the server calls unencrypted: its id. With `held`, the
/// server has that as the draft of each.
async fn drafts_of(server: &Homeserver, held: Option<&str>) -> (Person, Client, String) {
    let (person, client) = Person::with_rooms(server, "a", nothing()).await;
    let whom = guests();
    let made = person.manager.create_room("a", GROUP, &whom);
    let made = made.await.expect("made").room_id;
    let mut sealed = called(BEN, "Sealed");
    sealed.push(encrypted(7));
    let mut all = sync(1, OPEN, called(BEN, "Open"), Vec::new(), false);
    let more = sync(1, SEALED, sealed, Vec::new(), false);
    all["rooms"]["join"][SEALED] = more["rooms"]["join"][SEALED].clone();
    let more = sync(1, &made, called(ME, GROUP), Vec::new(), false);
    all["rooms"]["join"][&made] = more["rooms"]["join"][&made].clone();
    let asked = json!({ "events": [
        { "type": "m.room.member", "state_key": ME, "sender": BEN,
          "content": { "membership": "invite" } },
    ]});
    all["rooms"]["invite"][INVITED] = json!({ "invite_state": asked });
    if let Some(held) = held {
        for id in [OPEN, SEALED, &made] {
            all["rooms"]["join"][id]["account_data"] = draft(held);
        }
    }
    bring(server, &client, all).await;
    unencrypted(&client, OPEN).await;
    (person, client, made)
}

/// What the server was given as a draft, by its room.
fn drafts_at(server: &Homeserver) -> Vec<(String, String)> {
    let seen = server.asked("/account_data/dev.keeper.draft");
    let put = seen.iter().filter(|seen| seen.method == "PUT");
    put.map(|seen| {
        let (_, room) = seen.path.split_once("/rooms/").expect("a room's");
        let room = room.split('/').next().unwrap_or_default();
        let body = seen.json()["body"].as_str().unwrap_or_default().to_owned();
        (decoded(room), body)
    })
    .collect()
}

/// What the person types follows them to their other devices only from a room known to
/// be unencrypted; the server is not even told that they write in another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_leaves_only_for_a_room_known_to_be_unencrypted() {
    let server = Homeserver::new();
    let (person, client, made) = drafts_of(&server, None).await;
    let manager = &person.manager;
    for id in [SEALED, INVITED, &made, OPEN] {
        manager.mirror_draft("a", id, WORDS).await.expect("kept");
    }
    assert_eq!(drafts_at(&server), [(OPEN.to_owned(), WORDS.to_owned())]);
    for id in [SEALED, INVITED, &made] {
        manager.clear_draft_mirror("a", id).await.expect("cleared");
    }
    assert_eq!(drafts_at(&server).len(), 1);
    assert!(is_open(&room(&client, OPEN)).await);
    assert!(!is_open(&room(&client, &made)).await);
}

/// A draft that an older keeper left at the server is emptied as the person writes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writing_on_empties_a_draft_the_server_must_not_have() {
    let server = Homeserver::new();
    let (person, _client, _made) = drafts_of(&server, Some("half a word")).await;
    let written = person.manager.mirror_draft("a", SEALED, WORDS);
    written.await.expect("kept");
    assert_eq!(drafts_at(&server), [(SEALED.to_owned(), String::new())]);
}

/// Without anybody writing, the drafts at the server are kept here and emptied there,
/// but those of unencrypted rooms. One that this device has a draft of its own for keeps
/// that; one that the server does not empty is tried again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drafts_the_server_must_not_have_are_taken_back() {
    let server = Homeserver::new();
    let (person, client, made) = drafts_of(&server, Some(WORDS)).await;
    let data = &person.platform.data_dir;
    registry::set_draft(data, "a", &made, "my own", 9).expect("a draft");
    let part = "/account_data/dev.keeper.draft";
    server.refuse(part, 403, "M_FORBIDDEN", "later");
    let left = take_back(client.rooms(), "a", data).await;
    assert_eq!(left.len(), 2, "{left:?}");
    let kept = |id: &str| registry::get_draft(data, "a", id).expect("read");
    assert_eq!(kept(SEALED).as_deref(), Some(WORDS));
    assert_eq!(kept(&made).as_deref(), Some("my own"));
    assert_eq!(kept(OPEN), None);

    server.allow(part);
    let before = drafts_at(&server).len();
    let left = take_back(left, "a", data).await;
    assert!(left.is_empty(), "{left:?}");
    let mut emptied = drafts_at(&server).split_off(before);
    emptied.sort();
    let mut wanted = [SEALED.to_owned(), made].map(|id| (id, String::new()));
    wanted.sort();
    assert_eq!(emptied, wanted);
}

/// One place in keeper writes a room's data at a server, and it decides what may stand
/// there: nobody writes past it.
#[test]
fn account_data_is_written_in_one_place() {
    assert_eq!(calls("set_account_data"), ["drafts.rs"]);
    assert_eq!(calls("set_account_data_raw"), Vec::<String>::new());
}
