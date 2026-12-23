//! Companion E05 S6 (E05-REQ-04): what a note's handles are, and the rooms each
//! leads to: the direct chats with it and the rooms of at most 20 people it is
//! in, over Matrix and through the stand-ins of a Slack and a Discord bridge.

use std::time::{Duration, Instant};

use matrix_sdk::Client;
use serde_json::{json, Value};

use super::*;
use crate::account::tests::homeserver::{
    bridge_state, member, room_state, state, sync, Homeserver, Person, BEN, ME,
};

const ACCOUNT: &str = "acct";
const SLACK: &str = "@slack_t0abc-u0def:h";
const DISCORD: &str = "@discord_123:h";

/// One room of a sync: its state, how many the server says are in it and, as a
/// server does, the first five of the others by name.
fn room(id: &str, state: Vec<Value>, joined: u64) -> (String, Value) {
    let there = state.iter().filter(|event| {
        event["type"] == "m.room.member" && event["content"]["membership"] == "join"
    });
    let heroes = there.filter_map(|event| event["state_key"].as_str());
    let heroes: Vec<&str> = heroes.filter(|user| *user != ME).take(5).collect();
    let said = json!({
        "summary": {
            "m.heroes": heroes,
            "m.joined_member_count": joined,
            "m.invited_member_count": 0,
        },
        "state": { "events": state },
        "timeline": { "events": [], "limited": false, "prev_batch": "p" },
    });
    (id.to_owned(), said)
}

/// The state of a room called `name`, of the person, Ben as its maker, and `others`.
fn held(name: &str, others: &[&str]) -> Vec<Value> {
    let mut held = room_state(BEN);
    held.push(state("m.room.name", "", BEN, json!({ "name": name }), 5));
    for (n, user) in (10..).zip(others) {
        held.push(member(user, user, "join", n));
    }
    held
}

/// The state of a room the person made, so Ben is not in it.
fn mine(name: &str, others: &[&str]) -> Vec<Value> {
    let mut held = held(name, others);
    held.retain(|event| event["state_key"] != BEN);
    held
}

/// A sync of `rooms`, and the person's own list of who each direct chat is with.
fn brings(rooms: Vec<(String, Value)>, direct: Value) -> Value {
    json!({
        "next_batch": "s1",
        "account_data": { "events": [{ "type": "m.direct", "content": direct }] },
        "rooms": { "join": serde_json::Map::from_iter(rooms) },
    })
}

async fn with(server: &Homeserver, first: Value) -> (Person, Client) {
    Person::with_rooms(server, ACCOUNT, first).await
}

/// What `handles` lead to. Whatever is asked, no server hears of it.
async fn ask(server: &Homeserver, person: &Person, handles: &[&str]) -> Vec<HandleRoomsVm> {
    let handles: Vec<String> = handles.iter().map(|&handle| handle.to_owned()).collect();
    let platform = person.platform();
    let before = server.requests().len();
    let read = person.manager.people_rooms(&platform, &handles).await;
    let asked = &server.requests()[before..];
    let asked: Vec<&str> = asked.iter().map(|seen| seen.path.as_str()).collect();
    assert!(asked.is_empty(), "a server was asked: {asked:?}");
    read.expect("the rooms are read")
}

/// How many rooms were not read, and how many hold somebody who may be them.
fn unsure(read: &HandleRoomsVm) -> (u32, u32) {
    (read.unread, read.unproven)
}

/// Each room's id, and whether it is a chat with them alone.
fn ids(read: &HandleRoomsVm) -> Vec<(&str, bool)> {
    let rooms = read.rooms.iter();
    rooms
        .map(|room| (room.room_id.as_str(), room.direct))
        .collect()
}

#[test]
fn a_handle_is_read_by_its_form() {
    use HandleKindVm::{Discord, Mail, Matrix, Slack, Unknown};
    for (written, kind, address) in [
        ("matrix:u/ana:example.org", Matrix, "@ana:example.org"),
        (
            "matrix:u/ana:example.org?action=chat",
            Matrix,
            "@ana:example.org",
        ),
        (" @ana:example.org ", Matrix, "@ana:example.org"),
        ("mailto:ana@example.org", Mail, "ana@example.org"),
        ("MAILTO:Ana@example.org", Mail, "Ana@example.org"),
        ("ana@example.org", Mail, "ana@example.org"),
        ("slack:T0ABC/U0DEF", Slack, "slack:T0ABC/U0DEF"),
        ("discord:123", Discord, "discord:123"),
        // Shown as written: nothing is guessed out of any of these.
        (
            "matrix:roomid/abc:example.org",
            Unknown,
            "matrix:roomid/abc:example.org",
        ),
        (
            "matrix:r/general:example.org",
            Unknown,
            "matrix:r/general:example.org",
        ),
        (
            "https://matrix.to/#/@ana:example.org",
            Unknown,
            "https://matrix.to/#/@ana:example.org",
        ),
        (
            "mailto:ana@example.org?cc=ben@example.org",
            Unknown,
            "mailto:ana@example.org?cc=ben@example.org",
        ),
        (
            "ana@example.org, ben@example.org",
            Unknown,
            "ana@example.org, ben@example.org",
        ),
        ("mailto:", Unknown, "mailto:"),
        ("ana@", Unknown, "ana@"),
        ("slack:T0ABC", Unknown, "slack:T0ABC"),
        ("slack:T0ABC/U0DEF/x", Unknown, "slack:T0ABC/U0DEF/x"),
        ("slack:/U0DEF", Unknown, "slack:/U0DEF"),
        ("discord:ana", Unknown, "discord:ana"),
        ("discord:", Unknown, "discord:"),
        ("+48 600 000 000", Unknown, "+48 600 000 000"),
        ("", Unknown, ""),
    ] {
        let read = Handle::read(written);
        assert_eq!(
            (read.kind, read.address.as_str()),
            (kind, address),
            "{written:?}"
        );
    }
}

fn id(user: &str) -> OwnedUserId {
    UserId::parse(user).expect("an id")
}

/// An id is another one's end only by chance, and the account itself is nobody it
/// could be looking for.
#[test]
fn who_may_stand_for_an_id() {
    let may = |user: &str, of: &str, me: &str| may_stand_for(&id(user), of, &id(me));
    assert!(may("@discord_123:h", "123", ME));
    assert!(may("@eve_123:h", "123", ME));
    assert!(may("@123:h", "123", ME));
    assert!(!may("@discord_1123:h", "123", ME));
    assert!(!may("@discord_1234:h", "123", ME));
    assert!(!may("@discord_123:elsewhere", "123", ME));
    assert!(!may("@discord_123:h", "123", "@discord_123:h"));
    // Even in their own account's name, in a room their network's bridge made.
    let people = People {
        here: vec![id("@discord_123:h")],
        all: true,
    };
    let me = id("@discord_123:h");
    let bridge = Bridged::By(crate::account::bridged::Bridge {
        network: "discord".to_owned(),
        own: Some(false),
    });
    let found = |id| stands_in(("discord", id), &bridge, &people, Some(&me), &me);
    assert_eq!(found("123"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_handle_leads_to_its_rooms_and_a_wrong_one_to_none() {
    let server = Homeserver::new();
    let (cy, dot) = ("@cy:h", "@dot:h");
    let mut slack = mine("Harbour", &[SLACK]);
    slack.push(bridge_state("slack", "Slack", 30));
    let mut discord = mine("Games", &[DISCORD, "@discord_1123:h"]);
    discord.push(bridge_state("discord", "Discord", 31));
    let first = brings(
        vec![
            room("!cy:h", mine("Cy", &[cy]), 2),
            room("!crew:h", held("Crew", &[cy]), 3),
            room("!slack:h", slack, 2),
            room("!discord:h", discord, 3),
            room("!far:h", mine("Far", &["@discord_123:elsewhere"]), 2),
        ],
        json!({ cy: ["!cy:h"] }),
    );
    let (person, _client) = with(&server, first).await;
    let handles = [
        "matrix:u/cy:h",
        "mailto:cy@example.org",
        "slack:T0ABC/U0DEF",
        "discord:123",
        "fax 12",
        dot,
    ];
    let read = ask(&server, &person, &handles).await;

    let given: Vec<&str> = read.iter().map(|one| one.handle.as_str()).collect();
    assert_eq!(given, handles, "in the order given, as written");
    assert_eq!(ids(&read[0]), [("!cy:h", true), ("!crew:h", false)]);
    assert_eq!(read[0].rooms[1].name, "Crew");
    assert_eq!(read[0].rooms[1].network, None);
    assert_eq!((read[1].kind, ids(&read[1]).len()), (HandleKindVm::Mail, 0));
    assert_eq!(ids(&read[2]), [("!slack:h", false)]);
    assert_eq!(read[2].rooms[0].network.as_deref(), Some("Slack"));
    assert_eq!(read[2].rooms[0].account_id, ACCOUNT);
    assert_eq!(ids(&read[3]), [("!discord:h", false)]);
    assert_eq!(
        (read[4].kind, ids(&read[4]).len()),
        (HandleKindVm::Unknown, 0)
    );
    assert_eq!(
        (read[5].kind, ids(&read[5]).len()),
        (HandleKindVm::Matrix, 0)
    );
    assert!(
        read.iter().all(|one| unsure(one) == (0, 0)),
        "all was known"
    );
}

/// In a room a Discord bridge did make, somebody whose name merely ends in the id
/// is not them: it is said that they may be, and the room is not listed. So it is of
/// a room no bridge made. An alias of the network names a stand-in as its id does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_that_ends_as_the_id_does_is_not_them() {
    let server = Homeserver::new();
    let bridged = |name: &str, others: &[&str]| {
        let mut held = mine(name, others);
        held.push(bridge_state("discord", "Discord", 31));
        held
    };
    let first = brings(
        vec![
            room("!eve:h", bridged("Eve", &["@eve_123:h"]), 2),
            room("!plain:h", mine("Plain", &[DISCORD]), 2),
            room("!other:h", bridged("Other", &["@discord_9:h"]), 2),
            room("!alias:h", bridged("Alias", &["@discordgo_77:h"]), 2),
        ],
        json!({ "@eve_123:h": ["!eve:h"] }),
    );
    let (person, _client) = with(&server, first).await;
    let read = ask(
        &server,
        &person,
        &["discord:123", "slack:T/123", "discord:77"],
    )
    .await;
    assert!(read[0].rooms.is_empty(), "{:?}", read[0]);
    assert_eq!(unsure(&read[0]), (0, 2));
    assert_eq!((read[1].rooms.len(), unsure(&read[1])), (0, (0, 0)));
    assert_eq!(ids(&read[2]), [("!alias:h", false)]);
}

/// What the room list's own sync brings of every room is enough to name the network
/// of one (`rooms_at`) and to find a stand-in in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_rooms_bridge_comes_with_the_sync() {
    let server = Homeserver::new();
    let mut state = mine("Harbour", &[SLACK]);
    state.push(bridge_state("slack", "Slack", 30));
    server.slide(json!({ "!slack:h": {
        "initial": true, "required_state": state, "timeline": [],
        "joined_count": 2, "invited_count": 0, "heroes": [{ "user_id": SLACK }],
    }}));
    let person = Person::new();
    person.sign_in_at(ACCOUNT, server.base(), 1);
    person
        .manager
        .subscribe_outbox(&person.platform(), ACCOUNT, "!none:h", Box::new(|_| true))
        .await
        .expect("live");
    let handles = ["!slack:h".to_owned()];
    let deadline = Instant::now() + Duration::from_secs(15);
    let named = loop {
        let read = person.manager.rooms_at(&handles).await;
        // The room is there a moment before what the sync brought of it is stored.
        if let Some(network) = read[0].rooms.first().and_then(|room| room.network.clone()) {
            break network;
        }
        assert!(Instant::now() < deadline, "its network never came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(named, "Slack");
    person.live(ACCOUNT).await;
    let read = ask(&server, &person, &["slack:T0ABC/U0DEF"]).await;
    assert_eq!(ids(&read[0]), [("!slack:h", false)]);
}

/// A direct chat is one with them alone only while nobody else is in it. One of
/// more people than a room of theirs may hold is none, whatever the person's own
/// list of direct chats says, and neither is one they left to others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_room_is_nobodys_and_a_stale_direct_chat_no_longer_theirs() {
    let server = Homeserver::new();
    let (cy, dot) = ("@cy:h", "@dot:h");
    let first = brings(
        vec![
            room("!cy:h", mine("A Cy", &[cy]), 2),
            room("!bot:h", mine("B bridged", &[cy, "@slackbot:h"]), 3),
            room("!gone:h", mine("C gone", &[]), 1),
            room("!grown:h", mine("Grown", &[cy, dot]), 3),
            room("!two:h", mine("Two", &[cy, dot]), 3),
            room("!twenty:h", held("Twenty", &[cy]), 20),
            room("!huge:h", mine("Huge", &[cy]), 21),
            room("!left:h", held("Left", &[dot]), 21),
            room("!stale:h", mine("Stale", &[dot]), 2),
        ],
        json!({
            cy: ["!cy:h", "!bot:h", "!gone:h", "!grown:h", "!huge:h", "!left:h", "!stale:h", "!two:h"],
            dot: ["!two:h"],
        }),
    );
    let (person, _client) = with(&server, first).await;
    let read = ask(&server, &person, &[cy]).await;
    assert_eq!(
        ids(&read[0]),
        [
            ("!cy:h", true),
            ("!bot:h", true),
            ("!gone:h", true),
            ("!grown:h", false),
            ("!twenty:h", false),
            ("!two:h", false),
        ]
    );
    assert_eq!(unsure(&read[0]), (0, 0));
}

/// The person's own address is in every room of theirs: it finds none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_own_address_finds_no_room() {
    let server = Homeserver::new();
    let first = brings(vec![room("!crew:h", held("Crew", &[]), 2)], json!({}));
    let (person, _client) = with(&server, first).await;
    let read = ask(&server, &person, &[ME]).await;
    assert_eq!((read[0].rooms.len(), unsure(&read[0])), (0, (0, 0)));
}

/// Who is in a room this device knows in part is not asked for: it is counted for
/// whom it may be about, and takes nothing of what was found with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_known_in_part_is_said_and_never_asked_about() {
    let server = Homeserver::new();
    let cy = "@cy:h";
    // The server names five of the seven others, and not Cy.
    let seven = ["@a:h", "@b:h", "@c:h", "@d:h", "@e:h", cy];
    let first = brings(
        vec![
            room("!quiet:h", held("Quiet", &seven), 8),
            room("!cy:h", mine("Cy", &[cy]), 2),
        ],
        json!({}),
    );
    let (person, _client) = with(&server, first).await;
    let handles = [cy, "@a:h", "slack:T/U", "cy@example.org"];
    let read = ask(&server, &person, &handles).await;
    assert_eq!(
        (ids(&read[0]).as_slice(), unsure(&read[0])),
        (&[("!cy:h", false)][..], (1, 0))
    );
    assert_eq!(
        (ids(&read[1]).as_slice(), unsure(&read[1])),
        (&[("!quiet:h", false)][..], (0, 0))
    );
    // No Slack bridge made it, and a mail address is in no room.
    assert_eq!((unsure(&read[2]), unsure(&read[3])), ((0, 0), (0, 0)));
}

/// Somebody who left while this device was away is in no room of theirs, though
/// it still holds as many people as the server counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_left_unseen_is_not_there() {
    let server = Homeserver::new();
    let (cy, dot) = ("@cy:h", "@dot:h");
    let first = brings(vec![room("!crew:h", mine("Crew", &[cy]), 2)], json!({}));
    let (person, client) = with(&server, first).await;
    let mut later = brings(vec![room("!crew:h", Vec::new(), 2)], json!({}));
    later["next_batch"] = json!("s2");
    later["rooms"]["join"]["!crew:h"]["summary"]["m.heroes"] = json!([dot]);
    later["rooms"]["join"]["!crew:h"]["timeline"]["limited"] = json!(true);
    crate::account::tests::homeserver::bring(&server, &client, later).await;
    let read = ask(&server, &person, &[cy, dot]).await;
    assert!(read[0].rooms.is_empty());
    assert_eq!(ids(&read[1]), [("!crew:h", false)]);
}

/// Somebody who was asked in is in no room yet, and their chat is theirs already.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_was_only_asked_is_not_in_a_room() {
    let server = Homeserver::new();
    let cy = "@cy:h";
    let asked = |name: &str| {
        let mut held = mine(name, &[]);
        held.push(member(cy, ME, "invite", 40));
        let (_, mut said) = room("!", held, 1);
        said["summary"]["m.heroes"] = json!([cy]);
        said["summary"]["m.invited_member_count"] = json!(1);
        said
    };
    let first = brings(
        vec![
            ("!chat:h".to_owned(), asked("Chat")),
            ("!crew:h".to_owned(), asked("Crew")),
        ],
        json!({ cy: ["!chat:h"] }),
    );
    let (person, _client) = with(&server, first).await;
    let read = ask(&server, &person, &[cy]).await;
    assert_eq!(ids(&read[0]), [("!chat:h", true)]);
}

/// With no account up nothing was looked at: that is no answer either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_is_not_up_is_not_an_empty_one() {
    let (server, person) = (Homeserver::new(), Person::new());
    let read = ask(&server, &person, &["@cy:h"]).await;
    assert!(read[0].rooms.is_empty(), "no account at all");
    person.sign_in_at(ACCOUNT, "http://127.0.0.1:9", 1);
    let handles = ["@cy:h".to_owned()];
    let platform = person.platform();
    let refused = person.manager.people_rooms(&platform, &handles).await;
    let said = refused.expect_err("not known").to_string();
    assert!(!said.contains("cy"), "{said}");
}

/// 2,000 rooms and 100 people: the first answer within a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_rooms_and_people_are_answered_within_a_second() {
    let server = Homeserver::new();
    let rooms = (0..2_000).map(|n| {
        let user = format!("@p{}:h", n % 100);
        let small = n % 2 == 0;
        room(
            &format!("!r{n}:h"),
            mine(&format!("Room {n}"), &[&user]),
            if small { 2 } else { 500 },
        )
    });
    let (person, _client) = with(&server, brings(rooms.collect(), json!({}))).await;
    let handles: Vec<String> = (0..100).map(|n| format!("@p{n}:h")).collect();
    let began = Instant::now();
    let platform = person.platform();
    let read = person.manager.people_rooms(&platform, &handles).await;
    let read = read.expect("read");
    let took = began.elapsed();
    let found: usize = read.iter().map(|one| one.rooms.len()).sum();
    assert_eq!(found, 1_000);
    assert!(took < Duration::from_secs(1), "it took {took:?}");
}

/// How many are in a room no server counted is not known, so whether it is one of
/// at most twenty is not either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_nobody_counted_is_said_to_be_unread() {
    let server = Homeserver::new();
    let first = sync(1, "!r:h", held("Uncounted", &["@cy:h"]), Vec::new(), false);
    let (person, _client) = with(&server, first).await;
    let read = ask(&server, &person, &["@cy:h"]).await;
    assert_eq!((read[0].rooms.len(), unsure(&read[0])), (0, (1, 0)));
}
