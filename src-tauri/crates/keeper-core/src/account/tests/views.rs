//! D-52 (Companion E05 S1, E05-REQ-07): one room open in more than one view.
//! Every act carries the view it was made in and meets the message that view
//! shows; a key of another view or a closed view changes nothing; an act made
//! in no view never borrows one that shows a thread.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::homeserver::{
    bring, decoded, in_thread, message, page, picture, room_state, sync, text, Homeserver, Person,
    View, BEN, ME,
};
use crate::account::AccountManager;
use crate::drafts::draft_mirror_batch;
use crate::error::{CoreError, SendError, TimelineError};
use crate::forges::testing::Seen;
use crate::media::MediaVariant;
use crate::registry;
use crate::send::MessageKind;
use crate::timeline::Shows;
use crate::vm::{SendState, TimelineItemVm};

const ACCOUNT: &str = "acct";
const ROOM: &str = "!r:h";

/// A room whose newest page fills a window, so no view pages on its own: ten
/// messages of Ben's, one of the person's (`mine`, `$m20:h`) and a picture
/// (`near`, `$m21:h`). Behind it, older ones: `mine before` (`$m2:h`) and
/// `far` (`$m3:h`).
async fn room() -> (Homeserver, Person, Client) {
    let server = Homeserver::new();
    let mut newest: Vec<Value> = (10..20)
        .map(|n| message(BEN, text(&format!("ben {n}")), n))
        .collect();
    newest.push(message(ME, text("mine"), 20));
    newest.push(message(BEN, picture("near"), 21));
    server.serve_page(
        "p1",
        page(
            vec![
                message(BEN, text("ben 1"), 1),
                message(ME, text("mine before"), 2),
                message(BEN, picture("far"), 3),
            ],
            None,
        ),
    );
    server.picture("near", "the near picture");
    server.picture("far", "the far picture");
    let first = sync(1, ROOM, room_state(BEN), newest, true);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    (server, person, client)
}

/// The room in two views, the second paged further back.
async fn two_views() -> (Homeserver, Person, View, View) {
    let (server, person, _client) = room().await;
    let first = person.open(ACCOUNT, ROOM, Shows::Room).await;
    let second = person.open(ACCOUNT, ROOM, Shows::Room).await;
    first.key("mine").await;
    second.key("mine").await;
    person
        .manager
        .paginate_backwards(ACCOUNT, ROOM, second.id, 40)
        .await
        .expect("paged back");
    second.key("mine before").await;
    (server, person, first, second)
}

fn body(seen: &Seen) -> Value {
    seen.json()
}

/// The render key of the picture `name` in `view`.
fn picture_key(view: &View, name: &str) -> Option<String> {
    view.drawn.items().into_iter().find_map(|item| match item {
        TimelineItemVm::Message {
            key,
            media: Some(media),
            ..
        } if media.filename == name => Some(key),
        _ => None,
    })
}

fn state_of(view: &View, said: &str) -> Option<Option<SendState>> {
    view.drawn.items().into_iter().find_map(|item| match item {
        TimelineItemVm::Message {
            body, send_state, ..
        } if body == said => Some(send_state),
        _ => None,
    })
}

/// A render key names a message in one view only: each begins with its own
/// view's id. Without it one key would be two messages here: the views number
/// the older page's differently.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_views_of_a_room_share_no_key() {
    let (_server, _person, first, second) = two_views().await;
    let (one, two) = (
        first.key("mine before").await,
        second.key("mine before").await,
    );
    let number = |view: &View, key: &str| -> String {
        let begins = format!("v{}-", view.id);
        key.strip_prefix(&begins)
            .expect("its view's key")
            .to_owned()
    };
    assert_ne!(number(&first, &one), number(&second, &two));
    let keys = |view: &View| -> Vec<String> {
        let items = view.drawn.items().into_iter();
        let messages = items.filter_map(|item| match item {
            TimelineItemVm::Message { key, .. } => Some(key),
            _ => None,
        });
        messages.collect()
    };
    let (one, two) = (keys(&first), keys(&second));
    assert!(one.iter().all(|key| !two.contains(key)), "{one:?} {two:?}");
}

/// E05-REQ-07: an edit, a reply, a reaction, a deletion and a picture made in
/// each view meet the message of that view, and the other one is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_act_meets_the_message_of_its_own_view() {
    let (server, person, first, second) = two_views().await;
    let (manager, platform) = (&person.manager, person.platform());
    let mut asked = 0;
    for (view, mine, event, shot, bytes) in [
        (&first, "mine", "$m20:h", "near", "the near picture"),
        (&second, "mine before", "$m2:h", "far", "the far picture"),
    ] {
        let key = view.key(mine).await;
        manager
            .edit_message(ACCOUNT, ROOM, view.id, &key, "mended")
            .await
            .expect("edited");
        manager
            .send_reply(&platform, ACCOUNT, ROOM, view.id, &key, "answered")
            .await
            .expect("answered");
        manager
            .toggle_reaction(ACCOUNT, ROOM, view.id, &key, "👍")
            .await
            .expect("reacted");
        asked += 2;
        let sent = server.until_asked("/send/m.room.message/", asked).await;
        let edit = body(&sent[asked - 2]);
        assert_eq!(edit["m.relates_to"]["rel_type"], "m.replace");
        assert_eq!(edit["m.relates_to"]["event_id"], event);
        let answer = body(&sent[asked - 1]);
        assert_eq!(answer["m.relates_to"]["m.in_reply_to"]["event_id"], event);
        let reactions = server.until_asked("/send/m.reaction/", asked / 2).await;
        let reaction = body(&reactions[asked / 2 - 1]);
        assert_eq!(reaction["m.relates_to"]["event_id"], event);

        let picture = picture_key(view, shot).expect("the picture is drawn");
        let got = manager
            .fetch_media(ACCOUNT, ROOM, view.id, &picture, MediaVariant::Full)
            .await
            .expect("the picture");
        assert_eq!(got.bytes, bytes.as_bytes());

        manager
            .redact_message(ACCOUNT, ROOM, view.id, &key, None)
            .await
            .expect("deleted");
        let deletions = server.until_asked("/redact/", asked / 2).await;
        let path = decoded(&deletions[asked / 2 - 1].path);
        assert!(path.contains(&format!("/redact/{event}/")), "{path}");
    }
    assert_eq!(server.said().len(), 8, "nothing more was said");
}

/// E05-REQ-07: a message that failed is tried again, and taken away, from the
/// view that shows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_message_is_retried_from_its_own_view() {
    let (server, person, first, second) = two_views().await;
    let (manager, platform) = (&person.manager, person.platform());
    server.refuse("/send/m.room.message/", 403, "M_FORBIDDEN", "muted");
    let said = "not yet";
    manager
        .send_text(
            &platform,
            ACCOUNT,
            ROOM,
            first.id,
            said,
            MessageKind::Text,
            said,
        )
        .await
        .expect("queued");
    for view in [&first, &second] {
        view.drawn
            .until("the refused message", |_| {
                state_of(view, said) == Some(Some(SendState::Failed))
            })
            .await;
    }
    let (own, other) = (first.key(said).await, second.key(said).await);
    let refused = server.asked("/send/m.room.message/").len();
    server.allow("/send/m.room.message/");
    for (view, key) in [(second.id, &own), (first.id, &other)] {
        let retried = manager.retry_send(ACCOUNT, ROOM, view, key).await;
        assert!(
            matches!(retried, Err(CoreError::Send(SendError::EchoNotFound))),
            "{retried:?}"
        );
        let cancelled = manager.cancel_send(ACCOUNT, ROOM, view, key).await;
        assert!(cancelled.is_err(), "{cancelled:?}");
    }
    manager
        .retry_send(ACCOUNT, ROOM, second.id, &other)
        .await
        .expect("retried");
    let sent = server
        .until_asked("/send/m.room.message/", refused + 1)
        .await;
    assert_eq!(body(&sent[refused])["body"], said);
}

/// Every act of view `view`, with `key`: what refused it, or that nothing did.
async fn every_act(
    person: &Person,
    view: u64,
    key: &str,
) -> Vec<(&'static str, Option<CoreError>)> {
    let (manager, platform) = (&person.manager, person.platform());
    let file = person.platform.data_dir.join("note.txt");
    std::fs::write(&file, "a note").expect("a file");
    let mut acts = by_key(person, view, key).await;
    acts.extend([
        (
            "send",
            manager
                .send_text(
                    &platform,
                    ACCOUNT,
                    ROOM,
                    view,
                    "hi",
                    MessageKind::Text,
                    "hi",
                )
                .await
                .err(),
        ),
        (
            "reply by event",
            manager
                .send_reply_to_event(&platform, ACCOUNT, ROOM, view, "$m20:h", "hi")
                .await
                .err(),
        ),
        (
            "attach a file",
            manager
                .send_attachment_path(&platform, ACCOUNT, ROOM, view, &file, None)
                .await
                .err(),
        ),
        (
            "attach bytes",
            manager
                .send_attachment_bytes(
                    &platform,
                    ACCOUNT,
                    ROOM,
                    view,
                    b"bytes".to_vec(),
                    "a.png",
                    "image/png",
                    None,
                )
                .await
                .err(),
        ),
        (
            "page",
            manager
                .paginate_backwards(ACCOUNT, ROOM, view, 40)
                .await
                .err(),
        ),
        (
            "load earlier",
            manager
                .load_earlier_messages(ACCOUNT, ROOM, view)
                .await
                .err(),
        ),
        (
            "mark read",
            manager
                .mark_room_read(&platform, ACCOUNT, ROOM, Some(view))
                .await
                .err(),
        ),
        (
            "mark read publicly",
            manager.release_receipt(ACCOUNT, ROOM, view).await.err(),
        ),
    ]);
    acts
}

/// The acts of [`every_act`] that name a message.
async fn by_key(person: &Person, view: u64, key: &str) -> Vec<(&'static str, Option<CoreError>)> {
    let (manager, platform) = (&person.manager, person.platform());
    vec![
        (
            "reply",
            manager
                .send_reply(&platform, ACCOUNT, ROOM, view, key, "hi")
                .await
                .err(),
        ),
        (
            "edit",
            manager
                .edit_message(ACCOUNT, ROOM, view, key, "hi")
                .await
                .err(),
        ),
        (
            "react",
            manager
                .toggle_reaction(ACCOUNT, ROOM, view, key, "👍")
                .await
                .err(),
        ),
        (
            "delete",
            manager
                .redact_message(ACCOUNT, ROOM, view, key, None)
                .await
                .err(),
        ),
        (
            "retry",
            manager.retry_send(ACCOUNT, ROOM, view, key).await.err(),
        ),
        (
            "cancel",
            manager.cancel_send(ACCOUNT, ROOM, view, key).await.err(),
        ),
        (
            "picture",
            manager
                .fetch_media(ACCOUNT, ROOM, view, key, MediaVariant::Full)
                .await
                .err(),
        ),
    ]
}

/// E05-REQ-07: a key of the other view, and any act of a view that is closed,
/// belongs to another room or never was, is refused: no request leaves, and
/// nothing is held for Undo Send either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_of_another_view_and_a_closed_view_change_nothing() {
    let (server, person, first, second) = two_views().await;
    let (own, other) = (first.key("mine").await, second.key("mine").await);
    let shot = picture_key(&first, "near").expect("the picture");
    person.close(ACCOUNT, &first).await;
    let before = server.requests().len();
    for window in [0, 10] {
        registry::set_undo_send_window(&person.platform.data_dir, window).expect("window");
        // The first view's keys in the second, still open.
        for key in [&own, &shot] {
            for (act, refused) in by_key(&person, second.id, key).await {
                assert!(refused.is_some(), "{act} with another view's key");
            }
        }
        // The first view, closed; one that never was.
        for view in [first.id, u64::MAX] {
            for key in [&own, &other] {
                for (act, refused) in every_act(&person, view, key).await {
                    assert!(refused.is_some(), "{act} in a closed view");
                }
            }
        }
        let manager = &person.manager;
        assert_eq!(
            manager
                .resolve_timeline_event_key(ACCOUNT, ROOM, first.id, "$m20:h")
                .await
                .expect("not loaded"),
            None
        );
        assert!(manager
            .edit_history(&person.platform(), ACCOUNT, ROOM, first.id, &own)
            .await
            .expect("no history")
            .is_empty());
    }
    // A view of this room is no view of another one.
    let elsewhere = person
        .manager
        .edit_message(ACCOUNT, "!other:h", second.id, &other, "hi")
        .await;
    assert!(matches!(
        elsewhere,
        Err(CoreError::Send(SendError::NoOpenTimeline))
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after = server.requests();
    assert_eq!(after.len(), before, "{:#?}", &after[before..]);
    let held = registry::list_outbox_rows_for_account(&person.platform.data_dir, ACCOUNT);
    assert!(held.expect("the outbox").is_empty());
}

/// E05-REQ-07: one of two views closes; the other goes on receiving, sending
/// and marking read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_view_goes_on_when_the_other_closes() {
    let (server, person, first, second) = two_views().await;
    let client = person.live(ACCOUNT).await;
    // The newer one closes: what acts by the newest view would lose the older.
    person.close(ACCOUNT, &second).await;
    let more = vec![message(BEN, text("still here?"), 30)];
    bring(&server, &client, sync(2, ROOM, Vec::new(), more, false)).await;
    first.key("still here?").await;
    let platform = person.platform();
    for (act, refused) in [
        (
            "send",
            person
                .manager
                .send_text(
                    &platform,
                    ACCOUNT,
                    ROOM,
                    first.id,
                    "yes",
                    MessageKind::Text,
                    "yes",
                )
                .await
                .err(),
        ),
        (
            "mark read",
            person
                .manager
                .mark_room_read(&platform, ACCOUNT, ROOM, Some(first.id))
                .await
                .err(),
        ),
    ] {
        assert!(refused.is_none(), "{act}: {refused:?}");
    }
    let sent = server.until_asked("/send/m.room.message/", 1).await;
    assert_eq!(body(&sent[0])["body"], "yes");
    first.key("yes").await;
    server.until_asked("/receipt/", 1).await;
}

/// E05-REQ-07: Undo Send holds what was sent in an open view, for that room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_send_from_an_open_view_waits_out_undo_send() {
    let (server, person, first, _second) = two_views().await;
    let (manager, platform) = (&person.manager, person.platform());
    registry::set_undo_send_window(&person.platform.data_dir, 30).expect("window");
    let key = first.key("mine").await;
    manager
        .send_reply(&platform, ACCOUNT, ROOM, first.id, &key, "held")
        .await
        .expect("held");
    let rows = registry::list_outbox_rows_for_account(&person.platform.data_dir, ACCOUNT)
        .expect("the outbox");
    assert_eq!(rows.len(), 1);
    assert!(server.said().is_empty(), "nothing left");
    // Undone, it answers the message by the key of the view it returns to.
    let back = manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, Some(first.id), &rows[0].id)
        .await
        .expect("undone");
    assert_eq!(back.reply.expect("still a reply").key, Some(key));
}

/// E05-REQ-07: with a thread's view the newest one open on the room, what is
/// approved, at once or after Undo Send, goes to the room and not into the
/// thread, and a receipt sent from no view is the room's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_act_without_a_view_never_borrows_a_threads() {
    let (server, person, client) = room().await;
    let root = "$m10:h";
    let answer = vec![message(BEN, in_thread(text("in the thread"), root), 40)];
    bring(&server, &client, sync(2, ROOM, Vec::new(), answer, false)).await;
    let (manager, platform) = (&person.manager, person.platform());
    let approve = |said: &'static str| manager.send_approval(&platform, ACCOUNT, ROOM, said);

    // The thread's is the only view: nothing whole to borrow.
    let shows = Shows::Thread(root.try_into().expect("an event id"));
    let alone = person.open(ACCOUNT, ROOM, shows.clone()).await;
    alone.key("in the thread").await;
    approve("alone").await.expect("approved");
    let sent = server.until_asked("/send/m.room.message/", 1).await;
    assert_eq!(body(&sent[0])["body"], "alone");
    assert_eq!(body(&sent[0]).get("m.relates_to"), None);

    // A whole view, and a thread's newer than it.
    let whole = person.open(ACCOUNT, ROOM, Shows::Room).await;
    whole.key("mine").await;
    let thread = person.open(ACCOUNT, ROOM, shows).await;
    assert!(thread.id > whole.id);
    approve("beside").await.expect("approved");
    let sent = server.until_asked("/send/m.room.message/", 2).await;
    assert_eq!(body(&sent[1])["body"], "beside");
    assert_eq!(body(&sent[1]).get("m.relates_to"), None);

    // Held first, the scheduler sends it.
    registry::set_undo_send_window(&person.platform.data_dir, 1).expect("window");
    approve("later").await.expect("held");
    let sent = server.until_asked("/send/m.room.message/", 3).await;
    assert_eq!(body(&sent[2])["body"], "later");
    assert_eq!(body(&sent[2]).get("m.relates_to"), None);

    manager
        .mark_room_read(&platform, ACCOUNT, ROOM, None)
        .await
        .expect("marked");
    let receipts = server.until_asked("/receipt/", 1).await;
    assert_eq!(body(&receipts[0]).get("thread_id"), None);

    // The thread's view is one: its own sends land in the thread.
    registry::set_undo_send_window(&person.platform.data_dir, 0).expect("no window");
    manager
        .send_text(
            &platform,
            ACCOUNT,
            ROOM,
            thread.id,
            "inside",
            MessageKind::Text,
            "inside",
        )
        .await
        .expect("sent");
    let sent = server.until_asked("/send/m.room.message/", 4).await;
    let relation = json!({ "rel_type": "m.thread", "event_id": root });
    for (key, value) in relation.as_object().expect("an object") {
        assert_eq!(&body(&sent[3])["m.relates_to"][key], value);
    }
}

/// What [`registry`] holds of the person's in [`ROOM`]: the held rows' ids, and
/// the unsent text.
fn kept(person: &Person) -> (Vec<String>, Option<String>) {
    let data_dir = &person.platform.data_dir;
    let rows = registry::list_outbox_rows_for_account(data_dir, ACCOUNT).expect("the outbox");
    let draft = registry::get_draft(data_dir, ACCOUNT, ROOM).expect("the draft");
    (rows.into_iter().map(|row| row.id).collect(), draft)
}

/// E05-REQ-07: Undo pressed in a view that is closed, never was or shows another
/// room, or for another room than the row's, is refused before anything changes:
/// the message stays held and what stands in the composer's draft stays. Pressed
/// where no view is open yet, it takes the message back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_undo_in_a_closed_view_or_another_room_changes_nothing() {
    let (server, person, first, second) = two_views().await;
    let (manager, platform) = (&person.manager, person.platform());
    let data_dir = &person.platform.data_dir;
    registry::set_undo_send_window(data_dir, 60).expect("window");
    manager
        .send_text(
            &platform,
            ACCOUNT,
            ROOM,
            second.id,
            "held",
            MessageKind::Text,
            "held",
        )
        .await
        .expect("held");
    registry::set_draft(data_dir, ACCOUNT, ROOM, "typed since", 1).expect("a draft");
    let (rows, draft) = kept(&person);
    assert_eq!(rows.len(), 1);
    person.close(ACCOUNT, &first).await;

    for (room, view) in [
        (ROOM, Some(first.id)),
        (ROOM, Some(u64::MAX)),
        ("!other:h", Some(second.id)),
        ("!other:h", None),
    ] {
        let undone = manager
            .cancel_held_send(&platform, ACCOUNT, room, view, &rows[0])
            .await;
        assert!(
            matches!(undone, Err(CoreError::Send(_))),
            "{room} {view:?}: {undone:?}"
        );
        assert_eq!(
            kept(&person),
            (rows.clone(), draft.clone()),
            "{room} {view:?}"
        );
    }

    let undone = manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, None, &rows[0])
        .await
        .expect("no view was open where it was pressed");
    assert_eq!(undone.line, "held");
    // What was typed since stays, after it.
    let both = "held\n\ntyped since".to_owned();
    assert_eq!(kept(&person), (Vec::new(), Some(both)));
    assert!(server.said().is_empty(), "nothing left");
}

/// E05-REQ-07: a reply names a message its view does not show only while that is
/// the message of a reply Undo gave back. Any other absent target is refused, and
/// nothing is held for it; what Undo gave back is answered once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_to_a_message_not_shown_needs_the_undo_that_gave_it_back() {
    // `$m2:h`, `mine before`, is older than what the view loads.
    let absent = "$m2:h";
    let (server, person, _client) = room().await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    view.key("mine").await;
    let (manager, platform) = (&person.manager, person.platform());
    let data_dir = &person.platform.data_dir;
    let reply = |event: &'static str| {
        manager.send_reply_to_event(&platform, ACCOUNT, ROOM, view.id, event, "answered")
    };
    let refused = |answer: Result<(), CoreError>| {
        assert!(
            matches!(answer, Err(CoreError::Send(SendError::TargetNotFound))),
            "{answer:?}"
        );
    };
    for window in [0, 60] {
        registry::set_undo_send_window(data_dir, window).expect("window");
        for event in [absent, "$nowhere:h"] {
            refused(reply(event).await);
        }
        assert_eq!(kept(&person).0, Vec::<String>::new(), "nothing is held");
    }
    assert!(server.said().is_empty(), "nothing left");

    // A reply held while `mine before` was shown, and undone where it is not.
    let mut row = AccountManager::held_row(ACCOUNT, ROOM, "answered", 60);
    let quoted = registry::HeldReply {
        event_id: absent.to_owned(),
        sender: ME.to_owned(),
        sender_display_name: Some("Ana".to_owned()),
        body: "mine before".to_owned(),
    };
    row.reply_to = Some(quoted.clone());
    registry::insert_held(data_dir, &row).expect("held");
    let undone = manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, Some(view.id), &row.id)
        .await
        .expect("undone");
    let back = undone.reply.expect("still a reply");
    assert_eq!((back.event_id.as_str(), back.key), (absent, None));

    // That one, and no other, in that room; it is held as what it answers.
    refused(reply("$nowhere:h").await);
    reply(absent).await.expect("held again");
    let rows = registry::list_outbox_rows_for_account(data_dir, ACCOUNT).expect("the outbox");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].reply_to.as_ref(), Some(&quoted));
    refused(reply(absent).await);
    assert_eq!(kept(&person).0.len(), 1, "it was given back once");

    // Undone again and sent at once: a send that failed may be tried again.
    manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, Some(view.id), &rows[0].id)
        .await
        .expect("undone");
    registry::set_undo_send_window(data_dir, 0).expect("no window");
    server.refuse("/event/", 403, "M_FORBIDDEN", "not now");
    let failed = reply(absent).await;
    assert!(
        matches!(failed, Err(CoreError::Send(SendError::Dispatch(_)))),
        "{failed:?}"
    );
    server.allow("/event/");
    reply(absent).await.expect("sent");
    let sent = server.until_asked("/send/m.room.message/", 1).await;
    let relation = &body(&sent[0])["m.relates_to"];
    assert_eq!(relation["m.in_reply_to"]["event_id"], absent);
    refused(reply(absent).await);

    // A message the view shows needs no Undo.
    reply("$m20:h").await.expect("sent");
}

/// What Undo gave back is the account's: it goes with it at a sign-out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_undone_reply_is_forgotten_with_its_account() {
    let (_server, person, _client) = room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let mut row = AccountManager::held_row(ACCOUNT, ROOM, "answered", 60);
    row.reply_to = Some(registry::HeldReply::unshown("$m2:h"));
    registry::insert_held(&person.platform.data_dir, &row).expect("held");
    manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, None, &row.id)
        .await
        .expect("undone");
    assert_eq!(manager.restored_replies.len(), 1);
    manager.shutdown(ACCOUNT).await;
    assert_eq!(manager.restored_replies.len(), 0);
}

/// E05-REQ-08: a window that shows one room hears of the drafts in that room, on
/// that account, and of no other; only through a view of it that is open, and no
/// longer than that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rooms_drafts_are_heard_while_its_view_shows_it() {
    let (_server, person, first, second) = two_views().await;
    let manager = &person.manager;
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let listen = || {
        let heard = Arc::clone(&heard);
        Box::new(move |edit: crate::vm::DraftMirrorBatch| {
            let body = edit.body.unwrap_or_default();
            let said = format!("{} {} {body}", edit.account_id, edit.room_id);
            heard.lock().expect("heard").push(said);
            true
        })
    };
    let edited = |account: &str, room: &str, body: &str| {
        let edit = draft_mirror_batch(account, room, body.to_owned(), 1);
        // No relay left is no failure here.
        let _ = manager.draft_mirror_tx.send(edit);
    };
    let relays = || manager.draft_mirror_tx.receiver_count();
    let before = relays();

    person.close(ACCOUNT, &second).await;
    for (account, room, view) in [
        (ACCOUNT, ROOM, second.id),
        (ACCOUNT, ROOM, u64::MAX),
        (ACCOUNT, "!other:h", first.id),
        (ACCOUNT, "no room", first.id),
        ("other", ROOM, first.id),
    ] {
        let refused = manager
            .subscribe_room_drafts(account, room, view, listen())
            .await;
        assert!(
            matches!(
                refused,
                Err(CoreError::Timeline(TimelineError::RoomNotFound))
            ),
            "{account} {room}: {refused:?}"
        );
    }
    assert_eq!(relays(), before, "a refused one hears nothing");

    manager
        .subscribe_room_drafts(ACCOUNT, ROOM, first.id, listen())
        .await
        .expect("heard");
    edited("other", ROOM, "another account's");
    edited(ACCOUNT, "!other:h", "another room's");
    edited(ACCOUNT, ROOM, "this one's");
    first
        .drawn
        .until("the draft", |_| !heard.lock().expect("heard").is_empty())
        .await;
    let only = vec![format!("{ACCOUNT} {ROOM} this one's")];
    assert_eq!(*heard.lock().expect("heard"), only);

    person.close(ACCOUNT, &first).await;
    first
        .drawn
        .until("the end of it", |_| relays() == before)
        .await;
    edited(ACCOUNT, ROOM, "after");
    assert_eq!(*heard.lock().expect("heard"), only);
}
