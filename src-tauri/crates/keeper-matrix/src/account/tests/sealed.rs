//! A server that says what suits it, and what keeper does not let it have
//! (companion E05): messages of a group made here.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::*;
use crate::account::tests::homeserver::{
    bring, member, message, room_state, state, sync, text, Homeserver, Person, View, BEN, ME,
};
use crate::send::MessageKind;
use crate::testing::Seen;
use crate::timeline::Shows;
use keeper_core::error::CoreError;
use keeper_core::registry;
use keeper_core::vm::{HeldSendVm, HeldStuck};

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

    // With Undo Send on, it is said at once too: nothing is held to be refused later.
    registry::set_undo_send_window(&person.platform.data_dir, 1).expect("a window");
    not_encrypted(say(&person, &id, &view).await);
    let held = registry::list_outbox_rows(&person.platform.data_dir);
    assert!(held.expect("read").is_empty());
    assert_eq!(told(&server).len(), 0);
}

/// The rows of `table`, and what is staged in `folder`: as an earlier keeper finds them.
fn held_in(data: &std::path::Path, table: &str, folder: &str) -> (u32, usize) {
    let rows = rusqlite::Connection::open(data.join("keeper.db"))
        .expect("keeper's file")
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("counted");
    let files = std::fs::read_dir(data.join(folder));
    (rows, files.into_iter().flatten().count())
}

/// Held for Undo while all was well, and then the server says that the group is not
/// encrypted: both stay held and say why. They wait where an earlier keeper, which would
/// send them, does not look, nor clear the file away. Undo gives them back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_held_when_the_server_turns_waits_where_no_earlier_keeper_looks() {
    let server = Homeserver::new();
    let (person, client) = Person::with_rooms(&server, "a", nothing()).await;
    let data = person.platform.data_dir.clone();
    let (manager, platform, whom) = (&person.manager, person.platform(), guests());
    let made = manager.create_room("a", GROUP, &whom).await;
    let id = made.expect("made").room_id;
    let view = person.open("a", &id, Shows::Room).await;
    registry::set_undo_send_window(&data, 3).expect("a window");
    say(&person, &id, &view).await.expect("held");
    let bytes = WORDS.as_bytes().to_vec();
    let file = manager.send_attachment_bytes(
        &platform,
        "a",
        &id,
        view.id,
        bytes,
        "stone.txt",
        "text/plain",
        None,
        None,
    );
    file.await.expect("held");
    assert_eq!(held_in(&data, "outbox", "outbox-files"), (2, 1));
    let turned = sync(1, &id, called(ME, GROUP), Vec::new(), false);
    bring(&server, &client, turned).await;

    let shown: Arc<Mutex<Vec<HeldSendVm>>> = Arc::default();
    let sink = Arc::clone(&shown);
    let heard = manager.subscribe_outbox(
        &platform,
        "a",
        &id,
        Box::new(move |outbox| {
            *sink.lock().expect("held") = outbox.rows;
            true
        }),
    );
    heard.await.expect("the held ones");
    let deadline = Instant::now() + Duration::from_secs(20);
    let why = Some(HeldStuck::NotEncrypted);
    let stuck = loop {
        let rows = shown.lock().expect("held").clone();
        if rows.len() == 2 && rows.iter().all(|row| row.stuck == why) {
            break rows;
        }
        assert!(Instant::now() < deadline, "never said why: {rows:#?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(held_in(&data, "outbox", "outbox-files"), (0, 0));
    assert_eq!(held_in(&data, "thread_outbox", "thread-files"), (0, 0));
    assert_eq!(held_in(&data, "sealed_outbox", "sealed-files"), (2, 1));
    assert_eq!(told(&server).len(), 0);
    for row in &stuck {
        let back = manager.cancel_held_send(&platform, "a", &id, Some(view.id), &row.id);
        let back = back.await.expect("undone");
        let file = back
            .attachment
            .map(|file| std::fs::read(file.path).expect("there"));
        assert!(back.line == WORDS || file.is_some_and(|held| held == WORDS.as_bytes()));
    }
    assert_eq!(held_in(&data, "sealed_outbox", "sealed-files").0, 0);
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

/// Somebody whose older keeper left [`WORDS`] in the queue of such a group, `!mine:h`,
/// whose server never said that it is encrypted; keeper is closed.
async fn with_words_in_the_queue(server: &Homeserver) -> Person {
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;

    server.name_everybody();
    let (person, id) = (Person::new(), "!mine:h");
    person.sign_in_at("a", server.base(), 1);
    server.queue_sync(sync(1, id, called(ME, GROUP), Vec::new(), false));
    person.warm("a", server.base()).await;
    let client = Client::builder()
        .homeserver_url(server.base())
        .sqlite_store(sdk_of(&person), None)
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
    person
}

fn sdk_of(person: &Person) -> std::path::PathBuf {
    person.platform.data_dir.join("accounts/a/sdk")
}

async fn start(person: &Person) -> Client {
    let platform = person.platform();
    let heard = person
        .manager
        .subscribe_outbox(&platform, "a", "!none:h", Box::new(|_| true));
    heard.await.expect("live");
    person.live("a").await
}

/// What waited for a group made here, whose server never said that it is encrypted, goes
/// out encrypted when this keeper starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_waited_for_a_group_made_here_goes_out_encrypted() {
    let server = Homeserver::new();
    let person = with_words_in_the_queue(&server).await;
    start(&person).await;
    let seen = server.until_asked("/send/", 1).await;
    assert!(seen[0].path.contains("/send/m.room.encrypted/"), "{seen:?}");
    assert!(!seen[0].body.contains("stone"), "{seen:?}");
}

/// Wait until whoever shows what is held was told last that nothing is sent, or that it is.
async fn until_said(silent: &Mutex<Vec<bool>>, nothing: bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while silent.lock().expect("heard").last() != Some(&nothing) {
        assert!(Instant::now() < deadline, "never said: {nothing}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Where the account's store does not say what waits, or does not take that a room is
/// encrypted, the whole account sends nothing: not at its start, not after a reconnect,
/// not in another room, and the person is told. Once the store does, it all goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_cannot_seal_what_waits_sends_nothing() {
    let refuses =
        "CREATE TRIGGER no BEFORE INSERT ON room_info BEGIN SELECT RAISE(ABORT, 'no'); END;
        CREATE TRIGGER nor BEFORE UPDATE ON room_info BEGIN SELECT RAISE(ABORT, 'no'); END;";
    let takes = "DROP TRIGGER no; DROP TRIGGER nor;";
    let gone = "ALTER TABLE send_queue_events RENAME TO away;";
    let there = "ALTER TABLE away RENAME TO send_queue_events;";
    for (broken, mended) in [(refuses, takes), (gone, there)] {
        let server = Homeserver::new();
        let person = with_words_in_the_queue(&server).await;
        registry::set_undo_send_window(&person.platform.data_dir, 0).expect("no window");
        let store = sdk_of(&person).join("matrix-sdk-state.sqlite3");
        let store = rusqlite::Connection::open(store).expect("the store");
        store.execute_batch(broken).expect("broken");
        let client = start(&person).await;
        let silent: Arc<Mutex<Vec<bool>>> = Arc::default();
        let sink = Arc::clone(&silent);
        let platform = person.platform();
        let heard = person.manager.subscribe_outbox(
            &platform,
            "a",
            "!mine:h",
            Box::new(move |outbox| {
                sink.lock().expect("heard").push(outbox.silent);
                true
            }),
        );
        heard.await.expect("what is held");
        until_said(&silent, true).await;
        // A reconnect, and the person's own Retry and Send.
        for _ in 0..2 {
            let again = start_sending(&client).await;
            assert!(matches!(again, Err(SendError::NotSure)), "{again:?}");
        }
        // What stands before every send of theirs, in any room.
        let said = check(&room(&client, "!mine:h")).await;
        assert!(matches!(said, Err(SendError::NotSure)), "{said:?}");
        if broken == refuses {
            let view = person.open("a", "!mine:h", Shows::Room).await;
            let said = say(&person, "!mine:h", &view).await.expect_err("refused");
            assert!(said.to_string().contains("sends nothing"), "{said}");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(server.asked("/send/").len(), 0);

        // Mended, it goes by itself: nobody sends anything, and no connection was lost.
        store.execute_batch(mended).expect("mended");
        let seen = server.until_asked("/send/", 1).await;
        assert!(seen[0].path.contains("/send/m.room.encrypted/"), "{seen:?}");
        until_said(&silent, false).await;
    }
}

/// A keeper of the days between marked such a row where the earlier one reads it, and
/// sends it: it is moved as soon as this one opens the file.
#[test]
fn what_was_held_back_where_the_earlier_keeper_looks_is_moved() {
    let data = tempfile::tempdir().expect("a folder");
    let kind = MessageKind::Text;
    for (id, stuck) in [
        ("one", Some("not encrypted")),
        ("two", None),
        ("three", Some("gone")),
    ] {
        registry::insert_outbox(data.path(), id, "a", "!r:h", WORDS, kind, WORDS, 1, 2)
            .expect("held");
        let file = rusqlite::Connection::open(data.path().join("keeper.db")).expect("the file");
        file.execute("UPDATE outbox SET stuck = ?2 WHERE id = ?1", (id, stuck))
            .expect("marked");
    }
    let held = registry::list_outbox_rows(data.path()).expect("read");
    let one = held.iter().find(|row| row.id == "one").expect("there");
    assert_eq!(one.stuck, Some(HeldStuck::NotEncrypted));
    assert_eq!((held.len(), one.body.as_str()), (3, WORDS));
    assert_eq!(held_in(data.path(), "outbox", "").0, 2);
    assert_eq!(held_in(data.path(), "sealed_outbox", "").0, 1);
}

/// One that the person took back in a thread is moved as that, and never sent.
#[test]
fn what_was_taken_back_in_a_thread_is_moved_as_taken_back() {
    let folder = tempfile::tempdir().expect("a folder");
    let data = folder.path();
    let kind = MessageKind::Text;
    registry::insert_outbox(data, "one", "a", "!r:h", WORDS, kind, WORDS, 1, 2).expect("held");
    let mut row = registry::held_row(data, "one")
        .expect("read")
        .expect("there");
    registry::delete_outbox(data, "one").expect("deleted");
    row.thread_root = Some("$root:h".to_owned());
    registry::insert_held(data, &row).expect("held");
    registry::take_back(data, "one").expect("taken back");
    let file = rusqlite::Connection::open(data.join("keeper.db")).expect("the file");
    file.execute("UPDATE thread_outbox SET stuck = 'not encrypted'", [])
        .expect("marked");
    let sent = registry::list_outbox_rows_for_account(data, "a").expect("read");
    assert!(sent.is_empty(), "{sent:?}");
    let back = registry::list_taken_back(data, "a", "!r:h", "$root:h").expect("read");
    assert_eq!(back.len(), 1);
    assert_eq!(held_in(data, "sealed_outbox", "").0, 1);
}

/// The account sent nothing as it started, and the first try after that is well: that is
/// a change, and whoever says that nothing goes hears of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_try_that_is_well_is_told_too() {
    let server = Homeserver::new();
    let (_person, client) = Person::with_rooms(&server, "a", nothing()).await;
    client.send_queue().set_enabled(false).await;
    let told = Arc::new(tokio::sync::Notify::new());
    let changed = Arc::clone(&told);
    let trying = tokio::spawn(keep_trying(client.clone(), move || changed.notify_one()));
    let heard = tokio::time::timeout(Duration::from_secs(3), told.notified()).await;
    trying.abort();
    heard.expect("nobody was told");
    assert!(client.send_queue().is_enabled());
}

/// A store that does not say what the server told is no server that denied nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_store_that_does_not_tell_is_no_leave_to_send() {
    let server = Homeserver::new();
    let (person, client) = Person::with_rooms(&server, "a", nothing()).await;
    let whom = guests();
    let made = person.manager.create_room("a", GROUP, &whom).await;
    let made = room(&client, &made.expect("made").room_id);
    check(&made).await.expect("sends");
    let store = client.state_store();
    let written = store.set_custom_value(b"keeper.bridge-state-told", b"?".to_vec());
    written.await.expect("written");
    let answer = check(&made).await;
    assert!(matches!(answer, Err(SendError::NotSure)), "{answer:?}");

    // A sync tells of another room: what cannot be read is not written over.
    let more = sync(2, "!other:h", called(BEN, "Other"), Vec::new(), false);
    bring(&server, &client, more).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let kept = store.get_custom_value(b"keeper.bridge-state-told").await;
    assert_eq!(kept.expect("read").as_deref(), Some(b"?".as_slice()));
    let answer = check(&made).await;
    assert!(matches!(answer, Err(SendError::NotSure)), "{answer:?}");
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
    for sources in [
        "src",
        "../keeper-core/src",
        "../keeper-notes/src",
        "../keeper-agents/src",
        "../keeper-recordings/src",
        "../keeper-sessions/src",
        "../keeper-hq-client/src",
        "../keeper-oidc/src",
        "../keeper-telemetry/src",
        "../keeper-document/src",
        "../keeper-recorder/src",
        "../keeper/src",
        "../keeperd/src",
    ] {
        let dir = here.join(sources);
        assert!(dir.is_dir(), "expected {}", dir.display());
        look(&dir, &format!(".{name}("), &mut found);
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
