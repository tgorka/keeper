//! What the person types and does not send, before a server that must not read it
//! (companion E05). Two rules, in this order: no word of theirs is lost, and none is
//! readable at the server but of a room that is known to be unencrypted.
//!
//! The account is a live one: what a sync brings here is what makes keeper look.

use std::time::{Duration, Instant};

use matrix_sdk::{Client, RoomState};
use serde_json::{json, Value};

use crate::account::sealed::tests::{
    called, calls, encrypted, guests, nothing, room, unencrypted, GROUP, WORDS,
};
use crate::account::tests::homeserver::{bring, decoded, sync, Homeserver, Person, BEN, ME};
use keeper_core::registry;

/// The rooms of [`person_with`], by what this device knows of each.
const OPEN: &str = "!open:h";
const SEALED: &str = "!sealed:h";
const INVITED: &str = "!invited:h";
const DRAFT: &str = "dev.keeper.draft";
const HOW: &str = "m.megolm.v1.aes-sha2";

/// What another device, called PHONE, left as a draft.
fn content(body: &str) -> Value {
    from("PHONE", body, 5)
}

fn from(origin: &str, body: &str, at: u64) -> Value {
    json!({ "body": body, "updated_ts": at, "origin": origin })
}

/// A sync that says what a room's draft is now.
fn told(n: u64, id: &str, draft: Value) -> Value {
    let mut said = sync(n, id, Vec::new(), Vec::new(), false);
    said["rooms"]["join"][id]["account_data"] =
        json!({ "events": [{ "type": DRAFT, "content": draft }] });
    said
}

/// The server's draft of `id` is `draft`, and a sync says so.
async fn arrives(server: &Homeserver, client: &Client, n: u64, id: &str, draft: Value) {
    server.holds_data(id, DRAFT, draft.clone());
    bring(server, client, told(n, id, draft)).await;
}

/// A person in an unencrypted room, an encrypted one, one they are only invited to,
/// and a group made here that the server calls unencrypted: its id.
async fn person_with(server: &Homeserver) -> (Person, Client, String) {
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

/// Wait until the server's draft of `id` is empty.
async fn until_emptied(server: &Homeserver, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while server
        .data(id, DRAFT)
        .is_some_and(|held| held["body"] != "")
    {
        assert!(Instant::now() < deadline, "the text stayed at the server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Everything of a room's draft this device can show the person: what is kept as its
/// draft, and what is offered beside it.
async fn shown(person: &Person, id: &str) -> String {
    let data = &person.platform.data_dir;
    let kept = registry::get_draft(data, "a", id).expect("read");
    let offered = person.offered(id).await;
    format!(
        "{} | {}",
        kept.unwrap_or_default(),
        offered.unwrap_or_default()
    )
}

impl Person {
    /// What the composer of `id` is offered as another device's text.
    async fn offered(&self, id: &str) -> Option<String> {
        let platform = self.platform();
        let offer = self.manager.load_remote_draft(&platform, "a", id);
        offer.await.expect("read").map(|offer| offer.body)
    }
}

/// What the person types follows them to their other devices only from a room known to
/// be unencrypted; the server is not even told that they write in another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_leaves_only_for_a_room_known_to_be_unencrypted() {
    let server = Homeserver::new();
    let (person, client, made) = person_with(&server).await;
    let manager = &person.manager;
    let before = server.requests().len();
    for id in [SEALED, &made] {
        manager.mirror_draft("a", id, WORDS).await.expect("kept");
        manager.clear_draft_mirror("a", id).await.expect("cleared");
    }
    assert_eq!(server.requests().len(), before, "the server was asked");
    for id in [INVITED, OPEN] {
        manager.mirror_draft("a", id, WORDS).await.expect("kept");
    }
    assert_eq!(drafts_at(&server), [(OPEN.to_owned(), WORDS.to_owned())]);
    assert_eq!(room(&client, INVITED).state(), RoomState::Invited);
}

/// A room that was unencrypted when the person left it, and is encrypted by the time
/// they are back: until this device was told so, nothing says that it may be written to
/// in the open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_joined_again_is_not_known_by_what_it_was() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    let mut left = nothing();
    left["rooms"]["leave"][OPEN] = json!({ "timeline": { "events": [
        crate::account::tests::homeserver::member(ME, ME, "leave", 20)
    ]}});
    bring(&server, &client, left).await;
    assert_eq!(room(&client, OPEN).state(), RoomState::Left);

    server.holds_state(OPEN, "m.room.encryption", json!({ "algorithm": HOW }));
    room(&client, OPEN).join().await.expect("joined");
    assert_eq!(room(&client, OPEN).state(), RoomState::Joined);
    let _ = person.manager.mirror_draft("a", OPEN, WORDS).await;
    assert_eq!(drafts_at(&server), Vec::new());
}

/// A draft an older keeper left at the server: here whole, and there no more. It does
/// not matter when this device hears of it, nor of the room's encryption.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_the_server_must_not_have_is_taken_back_whenever_it_is_heard_of() {
    let server = Homeserver::new();
    let (person, client, made) = person_with(&server).await;
    for (n, id) in [(2, SEALED), (3, &made)] {
        arrives(&server, &client, n, id, content(WORDS)).await;
        until_emptied(&server, id).await;
        assert!(shown(&person, id).await.contains(WORDS));
    }

    // The one of an unencrypted room stays, until the room is no such room any more.
    arrives(&server, &client, 4, OPEN, content(WORDS)).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(server.data(OPEN, DRAFT), Some(content(WORDS)));
    let now = sync(5, OPEN, vec![encrypted(30)], Vec::new(), false);
    bring(&server, &client, now).await;
    until_emptied(&server, OPEN).await;
    assert!(shown(&person, OPEN).await.contains(WORDS));
}

/// The other device goes on writing, and each of its words is taken; keeper's own
/// answer, heard back, is no reason to write again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_goes_on_writing_is_followed_and_not_answered_for_ever() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    for (n, body) in [
        (2, "the spare key"),
        (3, "the spare key is under"),
        (4, WORDS),
    ] {
        arrives(&server, &client, n, SEALED, content(body)).await;
        until_emptied(&server, SEALED).await;
    }
    assert!(shown(&person, SEALED).await.contains(WORDS));
    let own = server.data(SEALED, DRAFT).expect("emptied");
    for n in 5..8 {
        bring(&server, &client, told(n, SEALED, own.clone())).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(drafts_at(&server).len(), 3);
}

/// The person types here while another device's words are still at the server: theirs
/// are written down beside, and offered, whichever is saved first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typing_here_loses_no_words_of_another_device() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    let data = person.platform.data_dir.clone();
    server.stall("/account_data/", true);
    arrives(&server, &client, 2, SEALED, content(WORDS)).await;
    let typing = person.manager.mirror_draft("a", SEALED, "my own words");
    let typing = tokio::time::timeout(Duration::from_secs(1), typing).await;
    server.stall("/account_data/", false);
    drop(typing);
    until_emptied(&server, SEALED).await;
    let own = server.data(SEALED, DRAFT).expect("emptied");
    bring(&server, &client, told(3, SEALED, own)).await;
    // The composer saves over whatever is kept as the room's draft.
    registry::set_draft(&data, "a", SEALED, "my own words", 9).expect("saved");
    assert_eq!(person.offered(SEALED).await.as_deref(), Some(WORDS));

    // Taken over into the composer and written on, they are nobody else's any more.
    let both = format!("my own words\n\n{WORDS}");
    let typing = person.manager.mirror_draft("a", SEALED, &both);
    typing.await.expect("kept");
    registry::set_draft(&data, "a", SEALED, "all of it said anew", 10).expect("saved");
    assert_eq!(person.offered(SEALED).await, None);
}

/// What this device was told of a draft may be yesterday's. What the server holds now
/// is what is kept; where that cannot be read, nothing is emptied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_kept_is_what_the_server_holds_now() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    server.holds_data(SEALED, DRAFT, content(WORDS));
    server.refuse(
        "/account_data/",
        403,
        "M_FORBIDDEN",
        "the third stone, you say?",
    );
    bring(&server, &client, told(2, SEALED, content("yesterday's"))).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(drafts_at(&server), Vec::new());

    server.allow("/account_data/");
    bring(&server, &client, told(3, SEALED, content("yesterday's"))).await;
    until_emptied(&server, SEALED).await;
    assert!(shown(&person, SEALED).await.contains(WORDS));
}

/// Longer than what keeper keeps as a room's draft, it is kept whole all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_draft_is_taken_back_whole() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    let long = format!(
        "{}{WORDS}",
        "word ".repeat(registry::MAX_DRAFT_BODY_CHARS / 4)
    );
    arrives(&server, &client, 2, SEALED, content(&long)).await;
    until_emptied(&server, SEALED).await;
    assert_eq!(person.offered(SEALED).await, Some(long));
}

/// This device wrote it itself, and what it kept of it was cut: the rest stands nowhere
/// but at the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rest_of_this_devices_own_long_draft_is_not_lost() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    let long = format!(
        "{}{WORDS}",
        "word ".repeat(registry::MAX_DRAFT_BODY_CHARS / 4)
    );
    registry::set_draft(&person.platform.data_dir, "a", SEALED, &long, 4).expect("saved");
    arrives(&server, &client, 2, SEALED, from("MAC", &long, 5)).await;
    until_emptied(&server, SEALED).await;
    let own = server.data(SEALED, DRAFT).expect("emptied");
    bring(&server, &client, told(3, SEALED, own)).await;
    assert_eq!(person.offered(SEALED).await, Some(long));
}

/// The person takes over what was taken back while newer words are being taken back:
/// whichever comes first, the newer ones are not written over by the older.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn taking_over_and_taking_back_at_once_lose_nothing() {
    use crate::account::unsent::{keep, offered, written};
    use crate::drafts::KeeperDraftEventContent;

    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    let (data, sealed) = (&person.platform.data_dir, room(&client, SEALED));
    registry::set_draft(data, "a", SEALED, "my own", 1).expect("saved");
    let text = |n: u32, which: &str| KeeperDraftEventContent {
        body: format!("{which} words, {n}"),
        updated_ts: i64::from(n),
        origin: "PHONE".to_owned(),
    };
    for n in 0..150 {
        let (old, new) = (text(n, "older"), text(n, "newer"));
        keep(&sealed, "a", data, old.clone()).await.expect("kept");
        let taking = tokio::spawn({
            let (sealed, body) = (sealed.clone(), old.body);
            async move { written(&sealed, &body).await }
        });
        keep(&sealed, "a", data, new.clone()).await.expect("kept");
        taking.await.expect("ended");
        let offer = offered(&sealed, "a", data).await.expect("read");
        assert_eq!(offer.map(|offer| offer.body), Some(new.body));
    }
}

/// Two other devices left something, and the second revises its own: what is replaced is
/// its earlier text, never one that the first one's words were put together with. And
/// when it is done with its own, the first one's stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_revises_its_draft_does_not_take_anothers_words_away() {
    let server = Homeserver::new();
    let (person, client, _) = person_with(&server).await;
    let data = person.platform.data_dir.clone();
    registry::set_draft(&data, "a", SEALED, "my own", 1).expect("saved");
    let said = [
        from("PHONE", WORDS, 5),
        from("TABLET", "bring the rope", 6),
        from("TABLET", "bring a longer rope", 7),
        from("TABLET", "", 8),
    ];
    for (n, draft) in (2..).zip(said) {
        arrives(&server, &client, n, SEALED, draft).await;
        until_emptied(&server, SEALED).await;
        // The worker writes before it empties, and rests a second after.
        tokio::time::sleep(Duration::from_millis(1_100)).await;
    }
    let offer = person.offered(SEALED).await.expect("an offer");
    assert!(offer.contains(WORDS), "{offer}");
    assert!(offer.contains("bring a longer rope"), "{offer}");
}

/// A server that refuses is not asked at once about the next one, and what it says in
/// its refusal, which may be the person's own words, reaches no log and no page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_refuses_is_left_in_peace_and_not_quoted() {
    let server = Homeserver::new();
    let (person, client, made) = person_with(&server).await;
    server.refuse("/account_data/", 403, "M_FORBIDDEN", WORDS);
    let refused = person.manager.mirror_draft("a", OPEN, "an open word").await;
    let said = refused.expect_err("refused").to_string();
    assert!(!said.contains("stone"), "{said}");

    let before = server.asked("/account_data/").len();
    let begun = Instant::now();
    for id in [SEALED, &made] {
        bring(&server, &client, told(2, id, content(WORDS))).await;
    }
    server.until_asked("/account_data/", before + 2).await;
    assert!(begun.elapsed() >= Duration::from_millis(900), "{begun:?}");
}

/// The other device sent or threw away what was taken from it: it is no draft here
/// either, unless the person wrote on in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_other_device_is_done_with_is_no_draft_here() {
    let server = Homeserver::new();
    let (person, client, made) = person_with(&server).await;
    let data = person.platform.data_dir.clone();
    for (n, id) in [(2, SEALED), (3, &made)] {
        arrives(&server, &client, n, id, content(WORDS)).await;
        until_emptied(&server, id).await;
    }
    registry::set_draft(&data, "a", &made, "written on here", 9).expect("saved");
    for (n, id) in [(4, SEALED), (5, &made)] {
        arrives(&server, &client, n, id, content("")).await;
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while shown(&person, SEALED).await != " | " {
        assert!(
            Instant::now() < deadline,
            "{}",
            shown(&person, SEALED).await
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(shown(&person, &made).await.starts_with("written on here"));
}

/// One place in keeper writes a room's data at a server, and it decides what may stand
/// there: nobody writes past it.
#[test]
fn account_data_is_written_in_one_place() {
    assert_eq!(calls("set_account_data"), ["drafts.rs"]);
    assert_eq!(calls("set_account_data_raw"), Vec::<String>::new());
}
