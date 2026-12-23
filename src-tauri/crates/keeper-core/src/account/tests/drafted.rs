//! D-52 (Companion E05 S5, E05-REQ-11): the last step of a program's draft, the
//! person's Send in Approvals, over the loopback homeserver. The draft names a
//! room by its address; what goes there is the text that was approved, as text
//! and once, whatever is written in it.

use serde_json::Value;

use super::homeserver::{room_state, sync, Homeserver, Person, BEN};
use crate::registry;

const ACCOUNT: &str = "acct";
const ROOM: &str = "!team:h";
const SENT: &str = "/send/m.room.message/";

async fn in_the_room() -> (Homeserver, Person) {
    let server = Homeserver::new();
    let first = sync(1, ROOM, room_state(BEN), Vec::new(), false);
    let (person, _client) = Person::with_rooms(&server, ACCOUNT, first).await;
    registry::set_undo_send_window(&person.platform.data_dir, 0).expect("no window");
    (server, person)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_draft_goes_word_for_word_and_as_text() {
    let (server, person) = in_the_room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let address = ["matrix:roomid/team:h".to_owned()];
    let read = manager.rooms_at(&address).await;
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
        let approved = manager.send_approval(&platform, account, room, text);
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
    let (server, person) = in_the_room().await;
    let (manager, platform) = (&person.manager, person.platform());
    let data_dir = &person.platform.data_dir;
    registry::set_undo_send_window(data_dir, 60).expect("a window");
    let approved = manager.send_approval(&platform, ACCOUNT, ROOM, "The build is green.");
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
