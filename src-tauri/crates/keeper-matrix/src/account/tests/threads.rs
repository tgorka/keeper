//! Companion E05 S3 (E05-REQ-02, E05-REQ-07): a room's threads, read and
//! answered. What is sent from a thread's view carries that thread's root, at
//! once and after Undo Send and a restart; what the room shows of a thread.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::homeserver::{
    bring, in_thread, message, page, room_state, sync, text, Drawn, Homeserver, Person, View, BEN,
    ME,
};
use crate::account::{AccountManager, Answers};
use crate::send::MessageKind;
use crate::testing::Seen;
use crate::timeline::Shows;
use keeper_core::error::{CoreError, SendError};
use keeper_core::registry;
use keeper_core::vm::{
    HeldStuck, PaginationState, ThreadLastVm, ThreadVm, TimelineBatch, TimelineItemVm,
};

const ACCOUNT: &str = "acct";
const ROOM: &str = "!r:h";
/// The message the thread begins with, by Ben.
const ROOT: &str = "$m10:h";
/// The last of the older answers in a long thread.
const OLDER: u64 = 205;

/// The messages sent so far, once there are `count`.
async fn messages_sent(server: &Homeserver, count: usize) -> Vec<Value> {
    let sent = server.until_asked("/send/m.room.message/", count).await;
    sent.iter().map(Seen::json).collect()
}

/// The person's account live, showing nothing.
async fn go_live(person: &Person) -> Client {
    let sink = Box::new(|_| true);
    person
        .manager
        .subscribe_outbox(&person.platform(), ACCOUNT, "!none:h", sink)
        .await
        .expect("live");
    person.live(ACCOUNT).await
}

/// A thread of `ROOT` with three answers — Ben's, the person's, Ben's — in a room
/// that says something else too.
async fn a_whole_thread() -> (Homeserver, Person, Client) {
    let server = Homeserver::new();
    let first = vec![
        message(BEN, text("the question"), 10),
        message(BEN, in_thread(text("one"), ROOT), 11),
        message(BEN, text("by the way"), 12),
        message(ME, in_thread(text("two"), ROOT), 13),
        message(BEN, in_thread(text("three"), ROOT), 14),
    ];
    let (person, client) = Person::with_rooms(
        &server,
        ACCOUNT,
        sync(1, ROOM, room_state(BEN), first, true),
    )
    .await;
    (server, person, client)
}

/// [`a_whole_thread`], the last of its answers deleted.
async fn a_thread() -> (Homeserver, Person, Client) {
    let (server, person, client) = a_whole_thread().await;
    delete(&server, &client, 2, "$m14:h").await;
    (server, person, client)
}

/// Ben deletes `event`, in sync `n`.
async fn delete(server: &Homeserver, client: &Client, n: u64, event: &str) {
    let deleted = json!({
        "type": "m.room.redaction", "sender": BEN, "content": { "redacts": event },
        "event_id": format!("$d{n}:h"), "origin_server_ts": 5_000 + n,
    });
    let deletion = sync(n, ROOM, Vec::new(), vec![deleted], false);
    bring(server, client, deletion).await;
}

/// The thread of the message `view` draws under `key`, open.
async fn open_thread(person: &Person, view: u64, key: &str) -> (View, String) {
    let batches: Arc<Mutex<Vec<TimelineBatch>>> = Arc::default();
    let sink = Arc::clone(&batches);
    let sink = Box::new(move |batch| {
        sink.lock().expect("batches").push(batch);
        true
    });
    let platform = person.platform();
    let opened = person
        .manager
        .subscribe_thread(&platform, ACCOUNT, ROOM, view, key, sink)
        .await
        .expect("the thread");
    let drawn = Drawn { batches };
    let name = |drawn: &Drawn| {
        drawn
            .batches
            .lock()
            .expect("batches")
            .first()?
            .thread
            .clone()
    };
    drawn.until("its name", |drawn| name(drawn).is_some()).await;
    let name = name(&drawn).expect("just said");
    (View { id: opened, drawn }, name)
}

async fn say(person: &Person, view: u64, said: &str) {
    person
        .manager
        .send_text(
            &person.platform(),
            ACCOUNT,
            ROOM,
            view,
            said,
            MessageKind::Text,
            said,
        )
        .await
        .expect("sent");
}

/// What the message `said` is to a thread, as `view` draws it.
fn thread_of(view: &View, said: &str) -> Option<ThreadVm> {
    view.drawn.items().into_iter().find_map(|item| match item {
        TimelineItemVm::Message { body, thread, .. } if body == said => thread.map(|t| *t),
        _ => None,
    })
}

/// The words `view` draws, in order.
fn words(drawn: &Drawn) -> Vec<String> {
    let items = drawn.items().into_iter();
    items
        .filter_map(|item| match item {
            TimelineItemVm::Message { body, .. } => Some(body),
            _ => None,
        })
        .collect()
}

/// What the boundary of `drawn` says now.
fn boundary(drawn: &Drawn) -> Option<(PaginationState, bool)> {
    let batches = drawn.batches.lock().expect("batches");
    let status = batches.iter().rev().find_map(|batch| batch.pagination)?;
    Some((status.state, status.hit_start))
}

#[track_caller]
fn lands_in(sent: &Value, root: &str) {
    assert_eq!(sent["m.relates_to"]["rel_type"], "m.thread", "{sent}");
    assert_eq!(sent["m.relates_to"]["event_id"], root, "{sent}");
}

/// `sent` is in its thread and answers no message of it: its reply is there for clients
/// that know no threads, and it mentions nobody.
#[track_caller]
fn falls_back(sent: &Value) {
    let relation = &sent["m.relates_to"];
    assert_eq!(relation["is_falling_back"], true, "{sent}");
    assert!(relation["m.in_reply_to"]["event_id"].is_string(), "{sent}");
    assert_eq!(sent.get("m.mentions"), None, "{sent}");
}

/// `sent` answers `event`, whose author it mentions, unless that is the person.
#[track_caller]
fn answers(sent: &Value, event: &str, author: Option<&str>) {
    let relation = &sent["m.relates_to"];
    assert_eq!(relation["m.in_reply_to"]["event_id"], event, "{sent}");
    assert_ne!(relation["is_falling_back"], true, "{sent}");
    let mentioned = author.map(|author| json!({ "user_ids": [author] }));
    assert_eq!(sent.get("m.mentions"), mentioned.as_ref(), "{sent}");
}

/// A file from bytes, sent in `view` as an answer to `to`.
async fn attach(person: &Person, view: u64, to: Option<Answers<'_>>) -> Result<(), CoreError> {
    let bytes = b"a note".to_vec();
    person
        .manager
        .send_attachment_bytes(
            &person.platform(),
            ACCOUNT,
            ROOM,
            view,
            bytes,
            "note.txt",
            "text/plain",
            Some("read this"),
            to,
        )
        .await
}

/// A file that answers a message in the room goes where a reply to it would: into the
/// message's thread, or to the room as a reply; at once and held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_answers_the_message_the_person_answers() {
    let (server, person, _client) = a_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let in_a_thread = room.key("one").await;
    let own = room.key("two").await;
    let plain = room.key("by the way").await;
    let mut count = 0;
    for window in [0, 1] {
        registry::set_undo_send_window(&person.platform.data_dir, window).expect("window");
        for (key, event, author) in [
            (&in_a_thread, "$m11:h", Some(BEN)),
            (&own, "$m13:h", None),
            (&plain, "$m12:h", Some(BEN)),
        ] {
            attach(&person, room.id, Some(Answers::Key(key)))
                .await
                .expect("attached");
            count += 1;
            let sent = &messages_sent(&server, count).await[count - 1];
            assert_eq!(sent["msgtype"], "m.file");
            answers(sent, event, author);
            if key == &plain {
                assert_eq!(sent["m.relates_to"].get("rel_type"), None, "{sent}");
            } else {
                lands_in(sent, ROOT);
            }
        }
    }

    // Held for a message of a thread, and undone: the file comes back answering it, and
    // is the room's, where it was attached. Sent again by its event, it still answers.
    registry::set_undo_send_window(&person.platform.data_dir, 30).expect("window");
    attach(&person, room.id, Some(Answers::Key(&in_a_thread)))
        .await
        .expect("held");
    let data_dir = &person.platform.data_dir;
    let rows = registry::list_outbox_rows_for_account(data_dir, ACCOUNT).expect("the outbox");
    let platform = person.platform();
    let undone = person
        .manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, Some(room.id), &rows[0].id)
        .await
        .expect("undone");
    assert_eq!(undone.thread, None);
    assert!(undone.attachment.is_some());
    let reply = undone.reply.expect("still an answer");
    assert!(reply.into_thread, "it says where the reply goes");
    let event = reply.event_id;
    registry::set_undo_send_window(data_dir, 0).expect("no window");
    // Two files answer it, and the last of the send uses up what Undo gave back.
    for more in [true, false] {
        assert_eq!(person.manager.restored_replies.len(), 1);
        let event = &event;
        attach(&person, room.id, Some(Answers::Event { event, more }))
            .await
            .expect("attached");
        count += 1;
        let sent = &messages_sent(&server, count).await[count - 1];
        lands_in(sent, ROOT);
        answers(sent, "$m11:h", Some(BEN));
    }

    assert_eq!(person.manager.restored_replies.len(), 0);

    // A message the view does not show, and none given back: nothing is sent.
    let nowhere = Answers::Event {
        event: "$nowhere:h",
        more: false,
    };
    let nowhere = attach(&person, room.id, Some(nowhere)).await;
    assert!(matches!(
        nowhere,
        Err(CoreError::Send(SendError::TargetNotFound))
    ));
}

/// A reply made in the room to an answer waits out Undo Send, and the answer is deleted
/// meanwhile: words and file still go to the thread they were promised to. One whose
/// original nobody can place goes nowhere, and stays held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_reply_goes_to_its_thread_though_its_original_is_deleted() {
    let (server, person, client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    registry::set_undo_send_window(&data_dir, 2).expect("window");
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("three").await;
    person
        .manager
        .send_reply(&person.platform(), ACCOUNT, ROOM, room.id, &key, "yes")
        .await
        .expect("held");
    attach(&person, room.id, Some(Answers::Key(&key)))
        .await
        .expect("held");
    // A row of a build that did not keep where its original stood.
    let mut old = AccountManager::held_row(ACCOUNT, ROOM, "from before", 0);
    old.reply_to = Some(registry::HeldReply::unshown("$m14:h"));
    delete(&server, &client, 2, "$m14:h").await;
    registry::insert_held(&data_dir, &old).expect("held");
    person.manager.notify_outbox(ACCOUNT).await;
    let held = registry::list_outbox_rows_for_account(&data_dir, ACCOUNT).expect("the outbox");
    assert!(
        held.iter().all(|row| row.thread_root.is_none()),
        "the room's"
    );

    for sent in &messages_sent(&server, 2).await {
        lands_in(sent, ROOT);
        falls_back(sent);
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(messages_sent(&server, 2).await.len(), 2, "not to the room");
    let held = registry::list_outbox_rows_for_account(&data_dir, ACCOUNT).expect("the outbox");
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].body, "from before");
    // The person is told that it cannot leave, and why.
    let shown = || crate::account::outbox_snapshot(&data_dir, ACCOUNT, ROOM).rows;
    assert_eq!(shown()[0].stuck, Some(HeldStuck::AnsweredGone));

    // One like it whose original is still there finds its place.
    old.id = "another".to_owned();
    old.reply_to = Some(registry::HeldReply::unshown("$m11:h"));
    registry::insert_held(&data_dir, &old).expect("held");
    person.manager.notify_outbox(ACCOUNT).await;
    lands_in(&messages_sent(&server, 3).await[2], ROOT);
}

/// A reply held before keeper kept where its original stands, to a message that is there
/// and that nothing here loaded: while the server does not answer, the person is told
/// that it waits; once it does, it leaves. Undone first, it can be sent again, words and
/// file, each into the thread the original is in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_from_before_finds_where_an_original_nobody_loaded_stands() {
    let (server, person, _client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    let old = in_thread(text("long ago"), ROOT);
    server.serve_page("never asked for", page(vec![message(BEN, old, 5)], None));
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    room.key("one").await;
    let (manager, platform) = (&person.manager, person.platform());
    let row = |id: &str, window: u16| {
        let mut row = AccountManager::held_row(ACCOUNT, ROOM, id, window);
        id.clone_into(&mut row.id);
        row.reply_to = Some(registry::HeldReply::unshown("$m5:h"));
        row
    };

    server.refuse("/event/", 500, "M_UNKNOWN", "not now");
    registry::insert_held(&data_dir, &row("waits", 0)).expect("held");
    manager.notify_outbox(ACCOUNT).await;
    let shown = || crate::account::outbox_snapshot(&data_dir, ACCOUNT, ROOM).rows;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while shown().first().map(|row| row.stuck) != Some(Some(HeldStuck::AnsweredUnread)) {
        assert!(std::time::Instant::now() < deadline, "{:?}", shown());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.allow("/event/");
    let sent = messages_sent(&server, 1).await;
    lands_in(&sent[0], ROOT);
    answers(&sent[0], "$m5:h", Some(BEN));

    registry::insert_held(&data_dir, &row("undone", 60)).expect("held");
    let undone = manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, Some(room.id), "undone")
        .await
        .expect("undone");
    let event = undone.reply.expect("still a reply").event_id;
    let event = event.as_str();
    attach(&person, room.id, Some(Answers::Event { event, more: true }))
        .await
        .expect("attached");
    manager
        .send_reply_to_event(&platform, ACCOUNT, ROOM, room.id, event, "again")
        .await
        .expect("replied");
    for sent in &messages_sent(&server, 3).await[1..] {
        lands_in(sent, ROOT);
        answers(sent, "$m5:h", Some(BEN));
    }
    assert_eq!(manager.restored_replies.len(), 0);
}

/// What a keeper from before threads reads of the held sends, with its own query, and
/// clears of the staged files: what its outbox does not name.
fn the_version_before(data_dir: &std::path::Path) -> (Vec<String>, Vec<String>) {
    let conn = rusqlite::Connection::open(data_dir.join("keeper.db")).expect("keeper.db");
    let mut stmt = conn
        .prepare(
            "SELECT id, account_id, room_id, body, held_at_ts, dispatch_at_ts, kind, line, \
             reply_to, attachment FROM outbox ORDER BY held_at_ts ASC",
        )
        .expect("its query");
    let rows: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(3)?)))
        .expect("its rows")
        .collect::<Result<_, _>>()
        .expect("its rows");
    let (ids, bodies): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    if let Ok(staged) = std::fs::read_dir(data_dir.join("outbox-files")) {
        for folder in staged.flatten() {
            if !ids.contains(&folder.file_name().to_string_lossy().into_owned()) {
                std::fs::remove_dir_all(folder.path()).expect("cleared");
            }
        }
    }
    (ids, bodies)
}

/// The person after keeper quit and started again, on the same data.
async fn restarted(person: Person) -> (Person, Client) {
    person.manager.shutdown_all().await;
    let Person { platform, manager } = person;
    drop(manager);
    let manager = AccountManager::new(platform.as_ref(), &platform.data_dir);
    let person = Person { platform, manager };
    let client = go_live(&person).await;
    (person, client)
}

/// The owner goes back to the version before and comes forward again. That version sees
/// only what is the room's, and sends and clears nothing of a thread: words, a file, and
/// a file that answers a message of the thread from the room. All of it goes on into the
/// thread afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_thread_holds_waits_out_a_step_back_to_the_version_before() {
    let (server, person, _client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    registry::set_undo_send_window(&data_dir, 4).expect("window");
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("one").await;
    let plain = room.key("by the way").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    say(&person, thread.id, "for the thread").await;
    attach(&person, thread.id, None).await.expect("held");
    attach(&person, room.id, Some(Answers::Key(&key)))
        .await
        .expect("held");
    say(&person, room.id, "for the room").await;
    attach(&person, room.id, Some(Answers::Key(&plain)))
        .await
        .expect("held");
    person.manager.shutdown_all().await;

    let (ids, bodies) = the_version_before(&data_dir);
    assert_eq!(bodies, ["for the room", "read this"], "the room's alone");
    // It sends its two and deletes them, as it does.
    for id in &ids {
        let conn = rusqlite::Connection::open(data_dir.join("keeper.db")).expect("keeper.db");
        conn.execute("DELETE FROM outbox WHERE id = ?1", [id])
            .expect("deleted");
    }
    the_version_before(&data_dir);

    let (_person, _client) = restarted(person).await;
    let sent = messages_sent(&server, 3).await;
    for said in &sent {
        lands_in(said, ROOT);
    }
    let files = sent.iter().filter(|said| said["msgtype"] == "m.file");
    assert_eq!(files.count(), 2);
    assert!(sent.iter().any(|said| said["body"] == "for the thread"));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(messages_sent(&server, 3).await.len(), 3, "each once");
}

/// Words, a reply and a file taken back in a thread and not sent are there again after
/// keeper quit: once, with the first view of the thread. What is sent from the thread
/// then uses them up; nothing of it was sent by itself, or became the room's draft.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_taken_back_in_a_thread_outlives_keeper() {
    let (server, person, _client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    registry::set_undo_send_window(&data_dir, 60).expect("window");
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("one").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    let answered = thread.key("one").await;
    say(&person, thread.id, "words").await;
    let platform = person.platform();
    person
        .manager
        .send_reply(&platform, ACCOUNT, ROOM, thread.id, &answered, "a reply")
        .await
        .expect("held");
    attach(&person, thread.id, None).await.expect("held");
    let rows = registry::list_outbox_rows_for_account(&data_dir, ACCOUNT).expect("the outbox");
    for row in &rows {
        person
            .manager
            .cancel_held_send(&platform, ACCOUNT, ROOM, Some(thread.id), &row.id)
            .await
            .expect("taken back");
    }
    let held = || registry::list_outbox_rows_for_account(&data_dir, ACCOUNT).expect("the outbox");
    assert!(held().is_empty(), "not held any more");
    assert_eq!(
        registry::get_draft(&data_dir, ACCOUNT, ROOM).expect("read"),
        None
    );
    // The page has it while it runs: opened again, the thread does not say it twice.
    let first = |view: &View| {
        view.drawn.batches.lock().expect("batches")[0]
            .given_back
            .clone()
    };
    let (again, _) = open_thread(&person, room.id, &key).await;
    assert!(first(&again).is_empty());

    let (person, _client) = restarted(person).await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("one").await;
    let (thread, name) = open_thread(&person, room.id, &key).await;
    let back = first(&thread);
    let lines: Vec<&str> = back.iter().map(|back| back.line.as_str()).collect();
    assert_eq!(lines, ["words", "a reply", "read this"]);
    assert!(back
        .iter()
        .all(|back| back.thread.as_deref() == Some(&name)));
    let file = back[2].attachment.as_ref().expect("the file");
    assert_eq!(std::fs::read(&file.path).expect("its copy"), b"a note");
    let (again, _) = open_thread(&person, room.id, &key).await;
    assert!(first(&again).is_empty(), "once");

    // The reply can be sent as one, and all that was taken back is used up by it.
    let event = &back[1].reply.as_ref().expect("still a reply").event_id;
    registry::set_undo_send_window(&data_dir, 0).expect("no window");
    person
        .manager
        .send_reply_to_event(&person.platform(), ACCOUNT, ROOM, thread.id, event, "sent")
        .await
        .expect("sent");
    let sent = messages_sent(&server, 1).await;
    lands_in(&sent[0], ROOT);
    answers(&sent[0], "$m11:h", Some(BEN));
    assert!(
        registry::list_outbox_rows(&data_dir)
            .expect("all")
            .is_empty(),
        "used up"
    );
}

/// Undo while the scheduler already has the message and waits to learn where it goes:
/// the person has it back, and nothing leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_taken_back_while_it_is_on_its_way_does_not_leave() {
    let (server, person, _client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    let old = in_thread(text("long ago"), ROOT);
    server.serve_page("never asked for", page(vec![message(BEN, old, 5)], None));
    server.stall("/event/", true);
    let mut row = AccountManager::held_row(ACCOUNT, ROOM, "not that", 0);
    row.reply_to = Some(registry::HeldReply::unshown("$m5:h"));
    registry::insert_held(&data_dir, &row).expect("held");
    person.manager.notify_outbox(ACCOUNT).await;
    server.until_asked("/event/", 1).await;
    let platform = person.platform();
    let undone = person
        .manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, None, &row.id)
        .await
        .expect("undone");
    assert_eq!(undone.line, "not that");
    server.stall("/event/", false);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(server.said().is_empty(), "nothing left");
}

/// The same for any held send, and the other way round: who has the row acts, and the
/// other finds it gone. Undo gives nothing back of a message that went.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_send_is_in_one_hand_at_a_time() {
    let (server, person, _client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    let (first, second) = (
        AccountManager::held_row(ACCOUNT, ROOM, "taken back", 0),
        AccountManager::held_row(ACCOUNT, ROOM, "went", 60),
    );
    let hand = crate::account::in_hand::take(&first.id).await;
    registry::insert_held(&data_dir, &first).expect("held");
    person.manager.notify_outbox(ACCOUNT).await;
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    registry::delete_outbox(&data_dir, &first.id).expect("taken back");
    drop(hand);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert!(server.said().is_empty(), "nothing left");

    let hand = crate::account::in_hand::take(&second.id).await;
    registry::insert_held(&data_dir, &second).expect("held");
    let platform = person.platform();
    let undo = person
        .manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, None, &second.id);
    let mut undo = std::pin::pin!(undo);
    let early = tokio::time::timeout(Duration::from_millis(400), undo.as_mut()).await;
    assert!(early.is_err(), "Undo waits for who has it");
    registry::delete_outbox(&data_dir, &second.id).expect("sent");
    drop(hand);
    assert_eq!(undo.await.expect("answered").line, "", "it went");
}

/// Of an original that is gone the server is asked once, not again on this run nor on
/// the next; of one it failed to give, again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_original_that_is_gone_is_asked_for_once() {
    let (server, person, _client) = a_whole_thread().await;
    let data_dir = person.platform.data_dir.clone();
    let asked = |event: &str| {
        let asked = server.asked("/event/").into_iter();
        asked
            .filter(|seen| super::homeserver::decoded(&seen.path).ends_with(event))
            .count()
    };
    let hold = |event: &str| {
        let mut row = AccountManager::held_row(ACCOUNT, ROOM, "waits", 0);
        row.reply_to = Some(registry::HeldReply::unshown(event));
        registry::insert_held(&data_dir, &row).expect("held");
    };
    // Unknown to the server; and one it knows and cannot give for now.
    hold("$nowhere:h");
    person.manager.notify_outbox(ACCOUNT).await;
    server.refuse("later", 500, "M_UNKNOWN", "not now");
    hold("$later:h");
    person.manager.notify_outbox(ACCOUNT).await;
    let stuck = || {
        let rows = registry::list_outbox_rows_for_account(&data_dir, ACCOUNT);
        let rows = rows.expect("the outbox").into_iter();
        rows.map(|row| row.stuck).collect::<Vec<_>>()
    };
    let both = [
        Some(HeldStuck::AnsweredGone),
        Some(HeldStuck::AnsweredUnread),
    ];
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while stuck() != both || asked("$later:h") < 3 {
        assert!(std::time::Instant::now() < deadline, "{:?}", stuck());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(asked("$nowhere:h"), 1);

    let (_person, _client) = restarted(person).await;
    let before = asked("$later:h");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while asked("$later:h") == before {
        assert!(std::time::Instant::now() < deadline, "asked again");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(asked("$nowhere:h"), 1, "nor after a restart");
    assert!(server.said().is_empty());
}

/// An account signs out: what it held for the room and for threads, and took back
/// there, goes with its files; another account's stays.
#[test]
fn nothing_held_outlives_its_account() {
    let person = Person::new();
    let data_dir = &person.platform.data_dir;
    let mut kept = Vec::new();
    for account in [ACCOUNT, "other"] {
        for (thread, taken) in [(None, false), (Some(ROOT), false), (Some(ROOT), true)] {
            let mut row = AccountManager::held_row(account, ROOM, "words", 60);
            row.thread_root = thread.map(str::to_owned);
            let staged = crate::account::staging_dir(data_dir, &row);
            std::fs::create_dir_all(&staged).expect("a folder");
            std::fs::write(staged.join("note.txt"), "a note").expect("a file");
            registry::insert_held(data_dir, &row).expect("held");
            if taken {
                registry::take_back(data_dir, &row.id).expect("taken back");
            }
            kept.push((account, staged));
        }
    }
    crate::account::forget_held(data_dir, ACCOUNT).expect("forgotten");
    for (account, staged) in kept {
        assert_eq!(staged.exists(), account == "other", "{staged:?}");
    }
    let rows = registry::list_outbox_rows(data_dir).expect("all");
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row.account_id == "other"));
}

/// Counted, Marked, Opened, Read quietly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_room_counts_a_thread_and_marks_its_answers_and_the_thread_reads_in_order() {
    let (server, person, _client) = a_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let the_last = Some(ThreadLastVm {
        sender: ME.to_owned(),
        sender_display_name: None,
        timestamp: 2_013,
    });
    room.drawn
        .until("two answers, the last the person's", |_| {
            matches!(
                thread_of(&room, "the question"),
                Some(ThreadVm::Begins { answers: 2, last, .. }) if last == the_last
            )
        })
        .await;

    // From its first message and from an answer it is one thread.
    let key = room.key("the question").await;
    let (thread, name) = open_thread(&person, room.id, &key).await;
    let key = room.key("two").await;
    let (again, same) = open_thread(&person, room.id, &key).await;
    assert_eq!(name, same);
    for said in ["the question", "one", "two"] {
        let called = match thread_of(&room, said) {
            Some(ThreadVm::Begins { name, .. } | ThreadVm::Answer { name }) => name,
            None => panic!("{said} is of no thread"),
        };
        assert_eq!(called, name, "{said}");
    }
    assert_eq!(thread_of(&room, "by the way"), None);
    assert!(!name.contains("$m10"), "no event id in {name}");
    for view in [&thread, &again] {
        view.drawn
            .until("the thread, oldest first", |drawn| {
                words(drawn) == ["the question", "one", "two"]
                    && boundary(drawn) == Some((PaginationState::Idle, true))
            })
            .await;
    }
    assert!(server.said().is_empty(), "opening it says nothing");
}

/// Answered: a message, an action, a reply and a file sent from a thread each
/// carry its root, also where the newest answer was deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_sent_from_a_thread_lands_in_it() {
    let (server, person, _client) = a_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    let one = thread.key("one").await;
    let (manager, platform) = (&person.manager, person.platform());

    say(&person, thread.id, "three again").await;
    let sent = messages_sent(&server, 1).await;
    assert_eq!(sent[0]["body"], "three again");
    lands_in(&sent[0], ROOT);
    // Beside it in the room, marked.
    room.key("three again").await;
    assert!(matches!(
        thread_of(&room, "three again"),
        Some(ThreadVm::Answer { .. })
    ));

    manager
        .send_reply(&platform, ACCOUNT, ROOM, thread.id, &one, "to one")
        .await
        .expect("replied");
    let sent = messages_sent(&server, 2).await;
    lands_in(&sent[1], ROOT);
    assert_eq!(
        sent[1]["m.relates_to"]["m.in_reply_to"]["event_id"],
        "$m11:h"
    );
    assert_ne!(sent[1]["m.relates_to"]["is_falling_back"], true);

    let bytes = b"a note".to_vec();
    manager
        .send_attachment_bytes(
            &platform,
            ACCOUNT,
            ROOM,
            thread.id,
            bytes,
            "note.txt",
            "text/plain",
            Some("read this"),
            None,
        )
        .await
        .expect("attached");
    let sent = messages_sent(&server, 3).await;
    assert_eq!(sent[2]["msgtype"], "m.file");
    lands_in(&sent[2], ROOT);
    falls_back(&sent[2]);
}

/// The newest answer is deleted while its thread is open: it says no thread any
/// more, and what is sent next still lands in this one, not in one of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_sent_after_a_deleted_answer_lands_in_the_open_thread() {
    let (server, person, client) = a_whole_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("two").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread.key("three").await;
    delete(&server, &client, 2, "$m14:h").await;
    thread
        .drawn
        .until("the newest answer gone", |drawn| {
            drawn.key("three").is_none()
        })
        .await;

    let file = person.platform.data_dir.join("note.txt");
    std::fs::write(&file, "a note").expect("a file");
    person
        .manager
        .send_attachment_path(
            &person.platform(),
            ACCOUNT,
            ROOM,
            thread.id,
            &file,
            None,
            None,
        )
        .await
        .expect("attached");
    lands_in(&messages_sent(&server, 1).await[0], ROOT);
}

/// An answer deleted while its thread is open stays in its place as deleted, as in the
/// room, and what comes after it comes after it; an act still meets its message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_answer_stays_in_the_open_thread_as_deleted() {
    let (server, person, client) = a_whole_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    // Loaded whole: a page on its way would bring the thread without the deleted one.
    thread
        .drawn
        .until("the whole thread", |drawn| {
            words(drawn) == ["the question", "one", "two", "three"]
                && boundary(drawn) == Some((PaginationState::Idle, true))
        })
        .await;
    let rows = |view: &View| -> Vec<String> {
        let items = view.drawn.items().into_iter();
        let rows = items.filter_map(|item| match item {
            TimelineItemVm::Message { body, .. } => Some(body),
            TimelineItemVm::Redacted { sender, .. } => Some(format!("deleted, {sender}")),
            _ => None,
        });
        rows.collect()
    };
    delete(&server, &client, 2, "$m11:h").await;
    let now = ["the question", "deleted, @ben:h", "two", "three"];
    let same = |view: &View, now: &[&str]| rows(view) == now;
    thread
        .drawn
        .until("the row stays", |_| same(&thread, &now))
        .await;
    let in_the_room = rows(&room);
    assert_eq!(
        in_the_room
            .iter()
            .filter(|row| row.starts_with("deleted"))
            .count(),
        1
    );

    let more = vec![message(BEN, in_thread(text("four"), ROOT), 15)];
    bring(&server, &client, sync(3, ROOM, Vec::new(), more, false)).await;
    delete(&server, &client, 4, "$m14:h").await;
    let now = [
        "the question",
        "deleted, @ben:h",
        "two",
        "deleted, @ben:h",
        "four",
    ];
    thread
        .drawn
        .until("both rows, in their places", |_| same(&thread, &now))
        .await;
    let key = thread.key("two").await;
    person
        .manager
        .edit_message(ACCOUNT, ROOM, thread.id, &key, "mended")
        .await
        .expect("edited");
    let sent = messages_sent(&server, 1).await;
    assert_eq!(sent[0]["m.relates_to"]["event_id"], "$m13:h");
    thread
        .drawn
        .until("the edit on its own row", |_| rows(&thread)[2] == "mended")
        .await;
}

/// The same for words.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_said_after_a_deleted_answer_lands_in_the_open_thread() {
    let (server, person, client) = a_whole_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("two").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread.key("three").await;
    delete(&server, &client, 2, "$m14:h").await;
    thread
        .drawn
        .until("the newest answer gone", |drawn| {
            drawn.key("three").is_none()
        })
        .await;
    say(&person, thread.id, "after it").await;
    lands_in(&messages_sent(&server, 1).await[0], ROOT);
}

/// Two threads of one room, the newest answer of each deleted. The SDK gives both
/// deletions to one of the threads; yet in each the answer is gone, the room counts
/// one less, and words, a file and a reply sent next land in that very thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_in_one_of_two_threads_is_seen_and_sends_nothing_astray() {
    let server = Homeserver::new();
    let of = |root: u64| format!("$m{root}:h");
    let mut first = Vec::new();
    for root in [10, 30] {
        first.push(message(BEN, text(&format!("question {root}")), root));
        for n in [1, 2] {
            let said = text(&format!("answer {root}-{n}"));
            first.push(message(BEN, in_thread(said, &of(root)), root + n));
        }
    }
    let first = sync(1, ROOM, room_state(BEN), first, true);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let mut threads = Vec::new();
    for root in [10, 30] {
        let key = room.key(&format!("question {root}")).await;
        let (thread, _) = open_thread(&person, room.id, &key).await;
        thread.key(&format!("answer {root}-2")).await;
        let answered = thread.key(&format!("answer {root}-1")).await;
        threads.push((root, thread, answered));
    }
    for (n, root) in [(2, 10), (3, 30)] {
        delete(&server, &client, n, &of(root + 2)).await;
    }
    let mut count = 0;
    for (root, thread, answered) in &threads {
        let gone = format!("answer {root}-2");
        thread
            .drawn
            .until("the deleted answer gone", |drawn| {
                drawn.key(&gone).is_none()
            })
            .await;
        let question = format!("question {root}");
        room.drawn
            .until("one answer counted", |_| {
                matches!(
                    thread_of(&room, &question),
                    Some(ThreadVm::Begins { answers: 1, last: Some(last), .. })
                        if last.sender == BEN && last.timestamp == 2_001 + i64::try_from(*root).expect("small")
                )
            })
            .await;

        say(&person, thread.id, "words").await;
        let platform = person.platform();
        let bytes = b"a note".to_vec();
        person
            .manager
            .send_attachment_bytes(
                &platform,
                ACCOUNT,
                ROOM,
                thread.id,
                bytes,
                "note.txt",
                "text/plain",
                None,
                None,
            )
            .await
            .expect("attached");
        person
            .manager
            .send_reply(&platform, ACCOUNT, ROOM, thread.id, answered, "a reply")
            .await
            .expect("replied");
        count += 3;
        let sent = &messages_sent(&server, count).await[count - 3..];
        for said in sent {
            lands_in(said, &of(*root));
        }
        // The words and the file answer nobody: for clients without threads they come
        // after the newest message left, and say that is all it means.
        let before = json!(of(root + 1));
        for said in &sent[..2] {
            falls_back(said);
        }
        assert_eq!(sent[0]["m.relates_to"]["m.in_reply_to"]["event_id"], before);
        answers(&sent[2], &of(root + 1), Some(BEN));
    }

    // A held answer finds its thread too, and one opened now shows no deleted one.
    registry::set_undo_send_window(&person.platform.data_dir, 1).expect("window");
    for (root, thread, _) in &threads {
        person.close(ACCOUNT, thread).await;
        let key = room.key(&format!("question {root}")).await;
        let (again, _) = open_thread(&person, room.id, &key).await;
        again.key(&format!("answer {root}-1")).await;
        assert!(again.drawn.key(&format!("answer {root}-2")).is_none());
        say(&person, again.id, "held").await;
        count += 1;
        let held = messages_sent(&server, count).await;
        lands_in(&held[count - 1], &of(*root));
    }
}

/// Begun: the first answer to a message makes its thread, and the room counts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_answer_begins_a_thread() {
    let server = Homeserver::new();
    let first = vec![message(BEN, text("anyone?"), 20)];
    let (person, client) = Person::with_rooms(
        &server,
        ACCOUNT,
        sync(1, ROOM, room_state(BEN), first, true),
    )
    .await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("anyone?").await;
    assert_eq!(thread_of(&room, "anyone?"), None);
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread.key("anyone?").await;
    say(&person, thread.id, "me").await;
    let sent = messages_sent(&server, 1).await;
    lands_in(&sent[0], "$m20:h");

    // The server says it back.
    let path = server.asked("/send/m.room.message/")[0].path.clone();
    let mut back = message(ME, in_thread(text("me"), "$m20:h"), 21);
    let txn = path.rsplit('/').next().expect("a transaction");
    back["event_id"] = json!(format!("$sent-{txn}:h"));
    let back = vec![back];
    bring(&server, &client, sync(2, ROOM, Vec::new(), back, false)).await;
    room.drawn
        .until("one answer", |_| {
            matches!(
                thread_of(&room, "anyone?"),
                Some(ThreadVm::Begins { answers: 1, .. })
            )
        })
        .await;
}

/// A reply in the room to a message of a thread goes to that thread, as the mark
/// on the message says.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_in_the_room_to_an_answer_goes_to_its_thread() {
    let (server, person, _client) = a_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let platform = person.platform();
    for (at, window) in [0, 1].into_iter().enumerate() {
        registry::set_undo_send_window(&person.platform.data_dir, window).expect("window");
        let key = room.key("one").await;
        person
            .manager
            .send_reply(&platform, ACCOUNT, ROOM, room.id, &key, "yes")
            .await
            .expect("replied");
        lands_in(&messages_sent(&server, at + 1).await[at], ROOT);
    }
}

/// Held: an answer, a reply and a file wait out Undo Send, keeper restarts
/// meanwhile, and each goes to its thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_answer_finds_its_thread_after_a_restart() {
    let (server, person, _client) = a_thread().await;
    let data_dir = person.platform.data_dir.clone();
    registry::set_undo_send_window(&data_dir, 4).expect("window");
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    let one = thread.key("one").await;
    let (manager, platform) = (&person.manager, person.platform());
    say(&person, thread.id, "held").await;
    manager
        .send_reply(&platform, ACCOUNT, ROOM, thread.id, &one, "held reply")
        .await
        .expect("held");
    manager
        .send_attachment_bytes(
            &platform,
            ACCOUNT,
            ROOM,
            thread.id,
            b"a note".to_vec(),
            "note.txt",
            "text/plain",
            None,
            None,
        )
        .await
        .expect("held");
    say(&person, room.id, "for the room").await;
    let held = registry::list_outbox_rows_for_account(&data_dir, ACCOUNT).expect("the outbox");
    let roots: Vec<Option<&str>> = held.iter().map(|row| row.thread_root.as_deref()).collect();
    assert_eq!(roots, [Some(ROOT), Some(ROOT), Some(ROOT), None]);
    manager.shutdown_all().await;
    assert!(server.said().is_empty(), "nothing left yet");

    let Person { platform, manager } = person;
    drop(manager);
    let manager = AccountManager::new(platform.as_ref(), &data_dir);
    let person = Person { platform, manager };
    let _client = go_live(&person).await;
    let sent = messages_sent(&server, 4).await;
    for said in &sent {
        if said["body"] == "for the room" {
            assert_eq!(said.get("m.relates_to"), None);
        } else {
            lands_in(said, ROOT);
        }
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(messages_sent(&server, 4).await.len(), 4, "each once");
}

/// Taken back: an undone answer names its thread, keeps its words, and leaves the
/// room's own draft alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_undone_answer_goes_back_to_its_thread_and_not_to_the_rooms_draft() {
    let (server, person, _client) = a_thread().await;
    let data_dir = person.platform.data_dir.clone();
    registry::set_undo_send_window(&data_dir, 30).expect("window");
    registry::set_draft(&data_dir, ACCOUNT, ROOM, "the room's own", 1).expect("a draft");
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, name) = open_thread(&person, room.id, &key).await;
    let one = thread.key("one").await;
    let (manager, platform) = (&person.manager, person.platform());
    manager
        .send_reply(&platform, ACCOUNT, ROOM, thread.id, &one, "not yet")
        .await
        .expect("held");
    let shown = crate::account::outbox_snapshot(&data_dir, ACCOUNT, ROOM);
    assert_eq!(shown.rows[0].thread.as_deref(), Some(name.as_str()));

    let undone = manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, Some(thread.id), &shown.rows[0].id)
        .await
        .expect("undone");
    assert_eq!(undone.line, "not yet");
    assert_eq!(undone.thread.as_deref(), Some(name.as_str()));
    assert_eq!(undone.reply.expect("still a reply").key, Some(one));
    let draft = registry::get_draft(&data_dir, ACCOUNT, ROOM).expect("the draft");
    assert_eq!(draft.as_deref(), Some("the room's own"));

    // With the thread closed, its name opens it again from the room's view.
    person.close(ACCOUNT, &thread).await;
    let (again, same) = open_thread(&person, room.id, &name).await;
    assert_eq!(same, name);
    again.key("one").await;
    assert!(server.said().is_empty(), "nothing left");
}

/// E05-REQ-07: one message, shown in the room and in its thread, is edited and
/// deleted from each by that view's own key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_is_edited_from_the_room_and_from_its_thread() {
    let (server, person, _client) = a_thread().await;
    let manager = &person.manager;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    let (in_room, in_the_thread) = (room.key("two").await, thread.key("two").await);
    assert_ne!(in_room, in_the_thread);
    let crossed = manager
        .edit_message(ACCOUNT, ROOM, thread.id, &in_room, "no")
        .await;
    assert!(matches!(
        crossed,
        Err(CoreError::Send(SendError::TargetNotFound))
    ));
    for (at, (view, key, said)) in [
        (thread.id, &in_the_thread, "two, from the thread"),
        (room.id, &in_room, "two, from the room"),
    ]
    .into_iter()
    .enumerate()
    {
        manager
            .edit_message(ACCOUNT, ROOM, view, key, said)
            .await
            .expect("edited");
        let sent = messages_sent(&server, at + 1).await;
        assert_eq!(sent.len(), at + 1, "one edit each");
        assert_eq!(sent[at]["m.relates_to"]["rel_type"], "m.replace");
        assert_eq!(sent[at]["m.relates_to"]["event_id"], "$m13:h");
        assert_eq!(sent[at]["m.new_content"]["body"], said);
    }
}

/// Further back: a page of older answers that is refused is said, and asked for
/// again only by the person; then the thread is whole, from its first message,
/// though the room never loaded that one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn older_answers_that_cannot_be_read_are_said_and_asked_for_again() {
    let server = Homeserver::new();
    // More answers than one page of the fill holds. The server knows them and the
    // first message; the room's window shows the newest alone.
    let mut said = vec![message(BEN, text("long ago"), 1)];
    said.extend((2..=OLDER).map(|n| {
        let said = text(&format!("answer {n}"));
        message(BEN, in_thread(said, "$m1:h"), n)
    }));
    server.serve_page("never asked for", page(said, None));
    server.refuse("/relations/", 403, "M_FORBIDDEN", "no");
    let newest = vec![message(
        BEN,
        in_thread(text("the newest"), "$m1:h"),
        OLDER + 1,
    )];
    let first = sync(1, ROOM, room_state(BEN), newest, true);
    let (person, _client) = Person::with_rooms(&server, ACCOUNT, first).await;

    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the newest").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread
        .drawn
        .until("the refusal said", |drawn| {
            matches!(boundary(drawn), Some((PaginationState::Failed, false)))
        })
        .await;
    assert_eq!(words(&thread.drawn), ["the newest"]);

    server.allow("/relations/");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(words(&thread.drawn), ["the newest"], "only when asked");
    person
        .manager
        .load_earlier_messages(ACCOUNT, ROOM, thread.id)
        .await
        .expect("asked");
    let mut whole = vec!["long ago".to_owned()];
    whole.extend((2..=OLDER).map(|n| format!("answer {n}")));
    whole.push("the newest".to_owned());
    // Under load a page may outlast the fill's short deadline here: it is asked for
    // again then, as the person would.
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    while words(&thread.drawn) != whole
        || boundary(&thread.drawn) != Some((PaginationState::Idle, true))
    {
        assert!(std::time::Instant::now() < deadline, "never whole");
        if matches!(boundary(&thread.drawn), Some((PaginationState::Failed, _))) {
            let asked = person
                .manager
                .load_earlier_messages(ACCOUNT, ROOM, thread.id);
            asked.await.expect("asked");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A thread is opened by a key its view shows, or by its own name in its room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thread_is_opened_only_from_a_view_that_shows_it() {
    let (server, person, _client) = a_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, name) = open_thread(&person, room.id, &key).await;
    let before = server.requests().len();
    let platform = person.platform();
    for (view, root) in [
        (thread.id, key.as_str()),
        (room.id, "thread-99999"),
        (room.id, "$m10:h"),
        (u64::MAX, key.as_str()),
        (u64::MAX, name.as_str()),
    ] {
        let sink = Box::new(|_| true);
        let refused = person
            .manager
            .subscribe_thread(&platform, ACCOUNT, ROOM, view, root, sink)
            .await;
        assert!(refused.is_err(), "{view} {root}: {refused:?}");
    }
    let sink = Box::new(|_| true);
    let elsewhere = person
        .manager
        .subscribe_thread(&platform, ACCOUNT, "!other:h", room.id, &name, sink)
        .await;
    assert!(elsewhere.is_err());
    assert_eq!(server.requests().len(), before);
}
