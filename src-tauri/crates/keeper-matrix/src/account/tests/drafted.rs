//! D-53 (Companion E05 S5, E05-REQ-11): the last step of a program's draft, the
//! person's Send in Approvals, over the loopback homeserver. The draft names a
//! room by its address; what goes there is the text that was approved, as text
//! and once, whatever is written in it.

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::homeserver::{bring, member, room_state, sync, Homeserver, Person, BEN, ME};
use keeper_core::error::{CoreError, SendError};
use keeper_core::registry;

const ACCOUNT: &str = "acct";
const ROOM: &str = "!team:h";
const SENT: &str = "/send/m.room.message/";

const ADDRESS: &str = "matrix:roomid/team:h";

async fn in_the_room() -> (Homeserver, Person, Client) {
    let server = Homeserver::new();
    let first = sync(1, ROOM, room_state(BEN), Vec::new(), false);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    registry::set_undo_send_window(&person.platform.data_dir, 0).expect("no window");
    (server, person, client)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_draft_goes_word_for_word_and_as_text() {
    let (server, person, _client) = in_the_room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let read = manager.rooms_at(&[ADDRESS.to_owned()]).await;
    let [room] = read[0].rooms.as_slice() else {
        panic!("one account: {:?}", read[0]);
    };
    assert!(server.said().is_empty(), "looking a room up sends nothing");
    // A command, an action, a call and markup are words here.
    let texts = [
        "/leave",
        "//etc\nand more",
        "/me waves",
        "@room <b>done</b> [x](https://example.org) \u{1f468}\u{200d}\u{1f4bb}",
    ];
    for (n, text) in texts.into_iter().enumerate() {
        let (account, room) = (&room.account_id, &room.room_id);
        let approved = manager.send_drafted(&platform, ADDRESS, account, room, text);
        approved.await.expect("approved");
        let sent = server.until_asked(SENT, n + 1).await;
        let content = sent[n].json();
        assert_eq!(content["body"], text);
        assert_eq!(content["msgtype"], "m.text", "{text}");
        for more in ["formatted_body", "m.mentions", "m.relates_to"] {
            assert_eq!(content.get(more), None::<&Value>, "{more} of {text}");
        }
    }
    assert_eq!(server.asked(SENT).len(), texts.len(), "each once");
}

/// Held for Undo Send like any message: nothing leaves while the person may take
/// it back, and taken back it is their own text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_draft_can_be_taken_back() {
    let (server, person, _client) = in_the_room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let data_dir = &person.platform.data_dir;
    registry::set_undo_send_window(data_dir, 60).expect("a window");
    let text = "The build is green.";
    let approved = manager.send_drafted(&platform, ADDRESS, ACCOUNT, ROOM, text);
    approved.await.expect("held");
    let rows = registry::list_outbox_rows_for_account(data_dir, ACCOUNT).expect("the outbox");
    assert_eq!(rows.len(), 1);
    let back = manager
        .cancel_held_send(&platform, ACCOUNT, ROOM, None, &rows[0].id)
        .await
        .expect("taken back");
    assert_eq!(back.line, "The build is green.");
    assert!(server.asked(SENT).is_empty(), "nothing left");
}

/// What the person writes in that chat meanwhile is kept there, whichever window
/// shows it or none: what is taken back comes before it, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draft_taken_back_replaces_nothing_of_the_persons() {
    let (_server, person, _client) = in_the_room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let data_dir = &person.platform.data_dir;
    registry::set_undo_send_window(data_dir, 60).expect("a window");
    let text = "The build is green.";
    let both = "The build is green.\n\nMine, not sent";
    for (kept, after) in [
        (None, text),
        (Some(""), text),
        (Some("Mine, not sent"), both),
        (Some(text), text),
        (Some(both), both),
    ] {
        registry::delete_draft(data_dir, ACCOUNT, ROOM).expect("none");
        if let Some(kept) = kept {
            registry::set_draft(data_dir, ACCOUNT, ROOM, kept, 1).expect("kept");
        }
        let approved = manager.send_drafted(&platform, ADDRESS, ACCOUNT, ROOM, text);
        approved.await.expect("held");
        let rows = registry::list_outbox_rows_for_account(data_dir, ACCOUNT).expect("the outbox");
        let back = manager.cancel_held_send(&platform, ACCOUNT, ROOM, None, &rows[0].id);
        assert_eq!(back.await.expect("taken back").line, text);
        let now = registry::get_draft(data_dir, ACCOUNT, ROOM).expect("read");
        assert_eq!(now.as_deref(), Some(after), "{kept:?}");
    }
}

/// What is sent goes to the account and the room the person was shown, or nowhere:
/// refused, and not held for Undo either, once the account left the room or signed
/// out, and where the draft's address leads to another room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draft_goes_where_the_person_was_shown_or_nowhere() {
    let (server, person, client) = in_the_room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let data_dir = &person.platform.data_dir;
    let refused = |address: &'static str, account: &'static str| {
        let platform = &platform;
        async move {
            let sent = manager.send_drafted(platform, address, account, ROOM, "hi");
            let error = sent.await.expect_err("refused");
            assert!(
                matches!(error, CoreError::Send(SendError::RoomNotFound)),
                "{error:?}"
            );
        }
    };
    for window in [0, 60] {
        registry::set_undo_send_window(data_dir, window).expect("a window");
        refused("matrix:roomid/other:h", ACCOUNT).await;
        refused("matrix:u/ben:h", ACCOUNT).await;
        refused(ADDRESS, "signed-out").await;
    }
    let left = vec![member(ME, ME, "leave", 9)];
    let mut gone = sync(2, ROOM, Vec::new(), left, false);
    let room = gone["rooms"]["join"].take();
    gone["rooms"] = json!({ "leave": room });
    bring(&server, &client, gone).await;
    refused(ADDRESS, ACCOUNT).await;
    let held = registry::list_outbox_rows_for_account(data_dir, ACCOUNT).expect("the outbox");
    assert!(held.is_empty(), "nothing waits to go either");
    assert!(server.asked(SENT).is_empty(), "nothing went");
}
