//! Companion E05 S3 (E05-REQ-02, E05-REQ-07): a room's threads, read and
//! answered. What is sent from a thread's view carries that thread's root, at
//! once and after Undo Send and a restart; what the room shows of a thread.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::homeserver::{
    bring, in_thread, message, room_state, sync, text, Drawn, Homeserver, Person, View, BEN, ME,
};
use crate::account::AccountManager;
use crate::error::{CoreError, SendError};
use crate::forges::testing::{self, Reply, Seen};
use crate::registry;
use crate::send::MessageKind;
use crate::timeline::Shows;
use crate::vm::{PaginationState, ThreadLastVm, ThreadVm, TimelineBatch, TimelineItemVm};

const ACCOUNT: &str = "acct";
const ROOM: &str = "!r:h";
/// The message the thread begins with, by Ben.
const ROOT: &str = "$m10:h";

/// The homeserver as the person's client reaches it: `/relations` is answered
/// here, as the SDK asks for a thread — by its root alone, a page at a time — and
/// everything else is the shared homeserver's.
struct Front {
    server: Homeserver,
    fake: testing::Fake,
    relations: Arc<Mutex<Relations>>,
}

#[derive(Default)]
struct Relations {
    refused: bool,
    /// The thread's answers, oldest first: what a page not among `pages` holds.
    answers: Vec<Value>,
    /// Pages by the `from` they answer (`""`: none), oldest event first, and
    /// where the next begins.
    pages: HashMap<String, (Vec<Value>, Option<String>)>,
}

impl Front {
    fn new() -> Front {
        let server = Homeserver::new();
        let relations: Arc<Mutex<Relations>> = Arc::default();
        let (behind, known) = (server.base().to_owned(), Arc::clone(&relations));
        let fake = testing::serve(move |seen| {
            if !seen.path.contains("/relations/") {
                return forward(&behind, seen);
            }
            let known = known.lock().expect("relations");
            if known.refused {
                return Reply::json(403, r#"{"errcode":"M_FORBIDDEN","error":"no"}"#);
            }
            let from = seen.query.get("from").map_or("", String::as_str);
            let page = known.pages.get(from).cloned();
            let (events, next) = page.unwrap_or_else(|| (known.answers.clone(), None));
            let mut said = json!({ "chunk": events.into_iter().rev().collect::<Vec<_>>() });
            if let Some(next) = next {
                said["next_batch"] = json!(next);
            }
            Reply::json(200, &said.to_string())
        });
        Front {
            server,
            fake,
            relations,
        }
    }

    fn page(&self, from: &str, events: Vec<Value>, next: Option<&str>) {
        let mut known = self.relations.lock().expect("relations");
        let page = (events, next.map(str::to_owned));
        known.pages.insert(from.to_owned(), page);
    }

    /// Take in files: what the server says of its limit, and of a file it was given.
    fn take_files(&self) {
        self.server
            .picture("config", r#"{"m.upload.size":1000000}"#);
        self.server
            .picture("upload", r#"{"content_uri":"mxc://h/note"}"#);
    }

    fn refuse_relations(&self, refused: bool) {
        self.relations.lock().expect("relations").refused = refused;
    }

    /// `account` live here with what `first` brings and Undo Send off.
    async fn person(&self, first: Value) -> (Person, Client) {
        let person = Person::new();
        registry::set_undo_send_window(&person.platform.data_dir, 0).expect("no window");
        person.sign_in_at(ACCOUNT, &self.fake.base, 1);
        let client = go_live(&person).await;
        bring(&self.server, &client, first).await;
        (person, client)
    }

    /// The messages sent so far, once there are `count`.
    async fn sent(&self, count: usize) -> Vec<Value> {
        let sent = self
            .server
            .until_asked("/send/m.room.message/", count)
            .await;
        sent.iter().map(Seen::json).collect()
    }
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

/// `seen` asked of the server at `base`.
fn forward(base: &str, seen: &Seen) -> Reply {
    let query: Vec<String> = seen
        .query
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{}", query.join("&"))
    };
    let mut stream = TcpStream::connect(base.trim_start_matches("http://")).expect("the server");
    let head = format!(
        "{} {}{query} HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n",
        seen.method,
        seen.path,
        seen.body.len()
    );
    stream.write_all(head.as_bytes()).expect("asked");
    stream.write_all(seen.body.as_bytes()).expect("asked");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).expect("answered");
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").expect("an answer");
    let status = head.split(' ').nth(1).and_then(|code| code.parse().ok());
    Reply::json(status.expect("a status"), body)
}

/// A thread of `ROOT` with three answers — Ben's, the person's, Ben's — in a room
/// that says something else too.
async fn a_whole_thread() -> (Front, Person, Client) {
    let front = Front::new();
    let first = vec![
        message(BEN, text("the question"), 10),
        message(BEN, in_thread(text("one"), ROOT), 11),
        message(BEN, text("by the way"), 12),
        message(ME, in_thread(text("two"), ROOT), 13),
        message(BEN, in_thread(text("three"), ROOT), 14),
    ];
    let answers = vec![first[1].clone(), first[3].clone()];
    let (person, client) = front
        .person(sync(1, ROOM, room_state(BEN), first, true))
        .await;
    // A server says a deleted answer is in no thread any more.
    front.relations.lock().expect("relations").answers = answers;
    (front, person, client)
}

/// [`a_whole_thread`], the last of its answers deleted.
async fn a_thread() -> (Front, Person, Client) {
    let (front, person, client) = a_whole_thread().await;
    delete(&front, &client, 2, "$m14:h").await;
    (front, person, client)
}

/// Ben deletes `event`, in sync `n`.
async fn delete(front: &Front, client: &Client, n: u64, event: &str) {
    let deleted = json!({
        "type": "m.room.redaction", "sender": BEN, "content": { "redacts": event },
        "event_id": format!("$d{n}:h"), "origin_server_ts": 5_000 + n,
    });
    let deletion = sync(n, ROOM, Vec::new(), vec![deleted], false);
    bring(&front.server, client, deletion).await;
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
    let view = View {
        id: opened.view,
        drawn: Drawn { batches },
    };
    (view, opened.thread)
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

/// Counted, Marked, Opened, Read quietly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_room_counts_a_thread_and_marks_its_answers_and_the_thread_reads_in_order() {
    let (front, person, _client) = a_thread().await;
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
    assert!(front.server.said().is_empty(), "opening it says nothing");
}

/// Answered: a message, an action, a reply and a file sent from a thread each
/// carry its root, also where the newest answer was deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_sent_from_a_thread_lands_in_it() {
    let (front, person, _client) = a_thread().await;
    front.take_files();
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    let one = thread.key("one").await;
    let (manager, platform) = (&person.manager, person.platform());

    say(&person, thread.id, "three again").await;
    let sent = front.sent(1).await;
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
    let sent = front.sent(2).await;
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
        )
        .await
        .expect("attached");
    let sent = front.sent(3).await;
    assert_eq!(sent[2]["msgtype"], "m.file");
    lands_in(&sent[2], ROOT);
}

/// The newest answer is deleted while its thread is open: it says no thread any
/// more, and what is sent next still lands in this one, not in one of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_sent_after_a_deleted_answer_lands_in_the_open_thread() {
    let (front, person, client) = a_whole_thread().await;
    front.take_files();
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("two").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread.key("three").await;
    delete(&front, &client, 2, "$m14:h").await;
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
        .send_attachment_path(&person.platform(), ACCOUNT, ROOM, thread.id, &file, None)
        .await
        .expect("attached");
    lands_in(&front.sent(1).await[0], ROOT);
}

/// The same for words.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_said_after_a_deleted_answer_lands_in_the_open_thread() {
    let (front, person, client) = a_whole_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("two").await;
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread.key("three").await;
    delete(&front, &client, 2, "$m14:h").await;
    thread
        .drawn
        .until("the newest answer gone", |drawn| {
            drawn.key("three").is_none()
        })
        .await;
    say(&person, thread.id, "after it").await;
    lands_in(&front.sent(1).await[0], ROOT);
}

/// Begun: the first answer to a message makes its thread, and the room counts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_answer_begins_a_thread() {
    let front = Front::new();
    let first = vec![message(BEN, text("anyone?"), 20)];
    let (person, client) = front
        .person(sync(1, ROOM, room_state(BEN), first, true))
        .await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("anyone?").await;
    assert_eq!(thread_of(&room, "anyone?"), None);
    let (thread, _) = open_thread(&person, room.id, &key).await;
    thread.key("anyone?").await;
    say(&person, thread.id, "me").await;
    let sent = front.sent(1).await;
    lands_in(&sent[0], "$m20:h");

    // The server says it back.
    let path = front.server.asked("/send/m.room.message/")[0].path.clone();
    let mut back = message(ME, in_thread(text("me"), "$m20:h"), 21);
    let txn = path.rsplit('/').next().expect("a transaction");
    back["event_id"] = json!(format!("$sent-{txn}:h"));
    let back = vec![back];
    bring(
        &front.server,
        &client,
        sync(2, ROOM, Vec::new(), back, false),
    )
    .await;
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
    let (front, person, _client) = a_thread().await;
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
        lands_in(&front.sent(at + 1).await[at], ROOT);
    }
}

/// Held: an answer, a reply and a file wait out Undo Send, keeper restarts
/// meanwhile, and each goes to its thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_answer_finds_its_thread_after_a_restart() {
    let (front, person, _client) = a_thread().await;
    front.take_files();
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
        )
        .await
        .expect("held");
    say(&person, room.id, "for the room").await;
    let held = registry::list_outbox_rows_for_account(&data_dir, ACCOUNT).expect("the outbox");
    let roots: Vec<Option<&str>> = held.iter().map(|row| row.thread_root.as_deref()).collect();
    assert_eq!(roots, [Some(ROOT), Some(ROOT), Some(ROOT), None]);
    manager.shutdown_all().await;
    assert!(front.server.said().is_empty(), "nothing left yet");

    let Person { platform, manager } = person;
    drop(manager);
    let manager = AccountManager::new(platform.as_ref(), &data_dir);
    let person = Person { platform, manager };
    let _client = go_live(&person).await;
    let sent = front.sent(4).await;
    for said in &sent {
        if said["body"] == "for the room" {
            assert_eq!(said.get("m.relates_to"), None);
        } else {
            lands_in(said, ROOT);
        }
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(front.sent(4).await.len(), 4, "each once");
}

/// Taken back: an undone answer names its thread, keeps its words, and leaves the
/// room's own draft alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_undone_answer_goes_back_to_its_thread_and_not_to_the_rooms_draft() {
    let (front, person, _client) = a_thread().await;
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
    assert!(front.server.said().is_empty(), "nothing left");
}

/// E05-REQ-07: one message, shown in the room and in its thread, is edited and
/// deleted from each by that view's own key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_is_edited_from_the_room_and_from_its_thread() {
    let (front, person, _client) = a_thread().await;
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
        let sent = front.sent(at + 1).await;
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
    let front = Front::new();
    let root = message(BEN, text("long ago"), 1);
    let older: Vec<Value> = (2..6)
        .map(|n| message(BEN, in_thread(text(&format!("answer {n}")), "$m1:h"), n))
        .collect();
    // The server knows the first message; the room's window does not show it.
    front
        .server
        .queue_sync(sync(9, "!elsewhere:h", room_state(BEN), vec![root], true));
    front.refuse_relations(true);
    let person = Person::new();
    registry::set_undo_send_window(&person.platform.data_dir, 0).expect("no window");
    person.sign_in_at(ACCOUNT, &front.fake.base, 1);
    let client = go_live(&person).await;
    super::homeserver::sync_once(&client).await;
    let newest = vec![message(BEN, in_thread(text("the newest"), "$m1:h"), 6)];
    bring(
        &front.server,
        &client,
        sync(1, ROOM, room_state(BEN), newest, true),
    )
    .await;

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

    front.refuse_relations(false);
    front.page("p1", older[2..].to_vec(), Some("p0"));
    front.page("p0", older[..2].to_vec(), None);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(words(&thread.drawn), ["the newest"], "only when asked");
    person
        .manager
        .load_earlier_messages(ACCOUNT, ROOM, thread.id)
        .await
        .expect("asked");
    thread
        .drawn
        .until("the whole thread", |drawn| {
            words(drawn)
                == [
                    "long ago",
                    "answer 2",
                    "answer 3",
                    "answer 4",
                    "answer 5",
                    "the newest",
                ]
                && boundary(drawn) == Some((PaginationState::Idle, true))
        })
        .await;
}

/// A thread is opened by a key its view shows, or by its own name in its room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thread_is_opened_only_from_a_view_that_shows_it() {
    let (front, person, _client) = a_thread().await;
    let room = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let key = room.key("the question").await;
    let (thread, name) = open_thread(&person, room.id, &key).await;
    let before = front.server.requests().len();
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
    assert_eq!(front.server.requests().len(), before);
}
