//! A server that says what suits it, and what keeper does not let it have
//! (companion E05): messages of a group made here.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::account::tests::homeserver::{
    bring, member, message, room_state, state, sync, text, Homeserver, Person, View, BEN, ME,
};
use crate::error::CoreError;
use crate::forges::testing::Seen;
use crate::registry;
use crate::send::MessageKind;
use crate::timeline::Shows;
use crate::vm::{HeldSendVm, HeldStuck};

pub(crate) const GROUP: &str = "Lock keepers";
pub(crate) const WORDS: &str = "the spare key is under the third stone";

/// A sync that begins the account and brings no room.
pub(crate) fn nothing() -> Value {
    json!({ "next_batch": "s0" })
}

pub(crate) fn encrypted(n: u64) -> Value {
    let how = json!({ "algorithm": "m.megolm.v1.aes-sha2" });
    state("m.room.encryption", "", ME, how, n)
}

/// The state of a room of `by`'s that is called `name`, with no word of encryption.
pub(crate) fn called(by: &str, name: &str) -> Vec<Value> {
    let mut all = room_state(by);
    all.push(state("m.room.name", "", by, json!({ "name": name }), 5));
    all.push(member(BEN, by, "join", 6));
    all
}

pub(crate) fn room(client: &Client, id: &str) -> Room {
    let id = RoomId::parse(id).expect("a room id");
    client.get_room(&id).expect("the room")
}

fn not_encrypted<T: std::fmt::Debug>(answer: Result<T, CoreError>) {
    assert!(
        matches!(answer, Err(CoreError::Send(SendError::NotEncrypted))),
        "{answer:?}"
    );
}

/// The person's sends into `id` leave at once, encrypted or not: what the server got.
async fn sent(server: &Homeserver, person: &Person, id: &str, view: &View) -> Seen {
    say(person, id, view).await.expect("sent");
    let part = "/send/m.room.";
    let mut seen = server.until_asked(part, 1).await;
    seen.pop().expect("one")
}

/// Whom the person invites.
pub(crate) fn guests() -> [String; 1] {
    [BEN.to_owned()]
}

#[track_caller]
fn none(seen: Vec<Seen>) {
    assert!(seen.is_empty(), "{seen:#?}");
}

/// This device learns that the room is not encrypted, by the server's word: the room
/// list does that in the sync a test has not, for every room.
pub(crate) async fn unencrypted(client: &Client, id: &str) {
    let room = room(client, id);
    room.request_encryption_state().await.expect("asked");
    assert_eq!(room.encryption_state(), EncryptionState::NotEncrypted);
}

async fn say(person: &Person, id: &str, view: &View) -> Result<(), CoreError> {
    let (manager, platform) = (&person.manager, person.platform());
    manager
        .send_text(&platform, "a", id, view.id, WORDS, MessageKind::Text, WORDS)
        .await
}

/// `/send/`, `/upload` and account data: everything a word of the person's could be in.
fn told(server: &Homeserver) -> Vec<Seen> {
    let mut seen = server.requests();
    seen.retain(|seen| {
        let ways = ["/send/", "/upload", "/account_data/"];
        seen.method != "GET"
            && ways.iter().any(|way| seen.path.contains(way))
            && !seen.path.contains("/keys/")
    });
    seen
}

/// The server makes the group, and says afterwards that it is not encrypted. Whatever
/// the person does with words there is refused and says why; none of them leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_said_in_a_group_the_server_calls_unencrypted() {
    let server = Homeserver::new();
    let (person, client) = Person::with_rooms(&server, "a", nothing()).await;
    let manager = &person.manager;
    let made = manager.create_room("a", GROUP, &guests()).await;
    let id = made.expect("made").room_id;
    let mine = message(ME, text("an older word of mine"), 10);
    bring(
        &server,
        &client,
        sync(1, &id, called(ME, GROUP), vec![mine], false),
    )
    .await;

    let platform = person.platform();
    let view = person.open("a", &id, Shows::Room).await;
    let mine = view.key("an older word of mine").await;
    not_encrypted(say(&person, &id, &view).await);
    let reply = manager.send_reply(&platform, "a", &id, view.id, &mine, WORDS);
    not_encrypted(reply.await);
    let edit = manager.edit_message("a", &id, view.id, &mine, WORDS);
    not_encrypted(edit.await);
    let file = manager.send_attachment_bytes(
        &platform,
        "a",
        &id,
        view.id,
        WORDS.as_bytes().to_vec(),
        "stone.txt",
        "text/plain",
        Some(WORDS),
        None,
    );
    not_encrypted(file.await);
    not_encrypted(manager.send_approval(&platform, "a", &id, WORDS).await);
    let refused = SendError::NotEncrypted.to_string();
    assert!(refused.contains("Nothing was sent"), "{refused}");
    none(told(&server));

    // Held for Undo, it stays held and says why, and Undo gives it back.
    registry::set_undo_send_window(&person.platform.data_dir, 1).expect("a window");
    let shown: Arc<Mutex<Vec<HeldSendVm>>> = Arc::default();
    let sink = Arc::clone(&shown);
    manager
        .subscribe_outbox(
            &platform,
            "a",
            &id,
            Box::new(move |outbox| {
                *sink.lock().expect("held") = outbox.rows;
                true
            }),
        )
        .await
        .expect("the held ones");
    say(&person, &id, &view).await.expect("held");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let stuck = loop {
        let row = shown.lock().expect("held").first().cloned();
        match row {
            Some(row) if row.stuck.is_some() => break row,
            _ => assert!(std::time::Instant::now() < deadline, "never said why"),
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(stuck.stuck, Some(HeldStuck::NotEncrypted));
    let back = manager.cancel_held_send(&platform, "a", &id, Some(view.id), &stuck.id);
    assert_eq!(back.await.expect("undone").line, WORDS);
    none(told(&server));
}

/// The same group at a server that means well: written to before its first sync, and
/// after the one that says it is encrypted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_made_here_is_written_to_encrypted() {
    let server = Homeserver::new();
    server.name_everybody();
    let (person, client) = Person::with_rooms(&server, "a", nothing()).await;
    let whom = guests();
    let made = person.manager.create_room("a", GROUP, &whom);
    let id = made.await.expect("made").room_id;
    let view = person.open("a", &id, Shows::Room).await;
    let first = sent(&server, &person, &id, &view).await;
    assert!(first.path.contains("/send/m.room.encrypted/"), "{first:?}");
    assert!(!first.body.contains("stone"), "{first:?}");

    let mut said = called(ME, GROUP);
    said.push(encrypted(7));
    bring(&server, &client, sync(1, &id, said, Vec::new(), false)).await;
    say(&person, &id, &view).await.expect("sent");
    let both = server.until_asked("/send/m.room.encrypted/", 2).await;
    assert!(both.iter().all(|seen| !seen.body.contains("stone")));
    none(server.asked("/send/m.room.message/"));
}

/// A server that refuses to make a group, makes it, and calls it unencrypted: keeper
/// was never told which room that is, and knows it by its name. Nobody else's room of
/// that name is meant, nor another of the person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_nobody_confirmed_is_one_all_the_same() {
    let server = Homeserver::new();
    server.refuse("/createRoom", 500, "M_UNKNOWN", "try later");
    let (person, client) = Person::with_rooms(&server, "a", nothing()).await;
    let whom = guests();
    let made = person.manager.create_room("a", GROUP, &whom);
    made.await.expect_err("refused");
    for (n, id, by, name) in [
        (1, "!mine:h", ME, GROUP),
        (2, "!other:h", ME, "Open house"),
        (3, "!bens:h", BEN, GROUP),
    ] {
        let brought = sync(n, id, called(by, name), Vec::new(), false);
        bring(&server, &client, brought).await;
    }
    let view = person.open("a", "!mine:h", Shows::Room).await;
    not_encrypted(say(&person, "!mine:h", &view).await);
    none(told(&server));
    for (id, count) in [("!other:h", 1), ("!bens:h", 2)] {
        let view = person.open("a", id, Shows::Room).await;
        say(&person, id, &view).await.expect("sent");
        server.until_asked("/send/m.room.message/", count).await;
    }

    // Once such a group is made, its name means nothing by itself.
    server.allow("/createRoom");
    let whom = guests();
    let made = person.manager.create_room("a", GROUP, &whom);
    made.await.expect("made");
    assert_eq!(asked(&client).await.expect("read"), [GROUP]);
}

/// What an older keeper left in the queue of such a group, whose server never said that
/// it is encrypted, goes out encrypted when this one starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_waited_for_a_group_made_here_goes_out_encrypted() {
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;

    let server = Homeserver::new();
    server.name_everybody();
    let (person, id) = (Person::new(), "!mine:h");
    person.sign_in_at("a", server.base(), 1);
    server.queue_sync(sync(1, id, called(ME, GROUP), Vec::new(), false));
    person.warm("a", server.base()).await;
    let sdk = person.platform.data_dir.join("accounts/a/sdk");
    let client = Client::builder()
        .homeserver_url(server.base())
        .sqlite_store(&sdk, None)
        .build()
        .await
        .expect("client");
    crate::account::tests::homeserver::restore(&client).await;
    client.send_queue().set_enabled(false).await;
    let kept = room(&client, id);
    unencrypted(&client, id).await;
    assert!(mark_made(&kept).await);
    let waits = RoomMessageEventContent::text_plain(WORDS).into();
    kept.send_queue().send(waits).await.expect("queued");
    client.pause().await.expect("closed");
    drop((kept, client));

    let platform = person.platform();
    person
        .manager
        .subscribe_outbox(&platform, "a", "!none:h", Box::new(|_| true))
        .await
        .expect("live");
    let seen = server.until_asked("/send/", 1).await;
    assert!(seen[0].path.contains("/send/m.room.encrypted/"), "{seen:?}");
    assert!(!seen[0].body.contains("stone"), "{seen:?}");
}

/// The files of keeper that call the method `name`, each as often as it does.
pub(crate) fn calls(name: &str) -> Vec<String> {
    fn look(folder: &std::path::Path, way: &str, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).expect("sources") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                look(&path, way, found);
            } else if path.extension().is_some_and(|kind| kind == "rs") {
                let source = std::fs::read_to_string(&path).expect("a source");
                let file = path.file_name().expect("a name").to_string_lossy();
                let calls = source.matches(way).count();
                found.extend(std::iter::repeat_n(file.into_owned(), calls));
            }
        }
    }
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for sources in ["src", "../keeper/src", "../keeperd/src"] {
        look(&here.join(sources), &format!(".{name}("), &mut found);
    }
    found
}

/// Whoever is invited is given no older message by keeper: it asks the server for the
/// invitation itself, where the SDK's own way would send the keys of the room's history
/// along (MSC4268, RUSTSEC-2026-0703) and nobody would have been told.
#[test]
fn an_invitation_shares_no_history() {
    assert_eq!(calls("invite_user_by_id"), Vec::<String>::new());
}
