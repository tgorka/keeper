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

async fn ask(person: &Person, handles: &[&str]) -> Vec<HandleRoomsVm> {
    let handles: Vec<String> = handles.iter().map(|&handle| handle.to_owned()).collect();
    let platform = person.platform();
    let read = person.manager.people_rooms(&platform, &handles).await;
    read.expect("the rooms are read")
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

/// An id is another one's end only by chance: `1123` is not `123`.
#[test]
fn a_stand_in_ends_with_the_whole_id() {
    assert!(stands_for("discord_123", "123"));
    assert!(stands_for("bridge_discord_123", "123"));
    assert!(stands_for("123", "123"));
    assert!(!stands_for("discord_1123", "123"));
    assert!(!stands_for("discord_1234", "123"));
    assert!(stands_for("slack_t0abc-u0def", "t0abc-u0def"));
    assert!(!stands_for("slack_xt0abc-u0def", "t0abc-u0def"));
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
    let before = server.requests().len();
    let handles = [
        "matrix:u/cy:h",
        "mailto:cy@example.org",
        "slack:T0ABC/U0DEF",
        "discord:123",
        "fax 12",
        dot,
    ];
    let read = ask(&person, &handles).await;
    assert_eq!(server.requests().len(), before, "all of it was here");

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
}

/// A sliding sync brings no bridge's state: the server is asked for it, of the
/// rooms with somebody called as the stand-in is and of no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bridge_of_a_room_is_asked_for_where_no_sync_brought_it() {
    let server = Homeserver::new();
    let first = brings(
        vec![
            room("!slack:h", mine("Harbour", &[SLACK]), 2),
            // The same name in a room no bridge made.
            room("!plain:h", mine("Plain", &[SLACK]), 2),
            room("!crew:h", held("Crew", &[]), 2),
        ],
        json!({}),
    );
    let (person, _client) = with(&server, first).await;
    server.hold_state("!slack:h", &bridge_state("slack", "Slack", 30));
    let read = ask(&person, &["slack:T0ABC/U0DEF"]).await;
    assert_eq!(ids(&read[0]), [("!slack:h", false)]);
    assert_eq!(read[0].rooms[0].network.as_deref(), Some("Slack"));
    assert_eq!(server.asked("/state").len(), 2);

    server.refuse("/state", 500, "M_UNKNOWN", "no");
    let handles = ["slack:T0ABC/U0DEF".to_owned()];
    let platform = person.platform();
    let refused = person.manager.people_rooms(&platform, &handles).await;
    assert!(refused.is_err(), "not known is not none");
}

/// Whoever may write state in a room can name a bridge there. It is one only as
/// its own bot, or a stand-in under the bridge's name for them, says it.
#[test]
fn a_bridge_somebody_only_claims_is_none() {
    let me = UserId::parse(ME).expect("an id");
    let event = |sender: &str, bot: &str, id: &str| {
        let content = json!({
            "bridgebot": bot, "protocol": { "id": id, "displayname": "Slack" },
        });
        json!({ "type": "m.bridge", "sender": sender, "content": content })
    };
    let made = |sender: &str, bot: &str, id: &str| {
        bridged(&event(sender, bot, id), &me).map(|found| found.network)
    };
    assert_eq!(made("@slackbot:h", "@slackbot:h", "slackgo"), Some("slack"));
    assert_eq!(
        made("@sh-slackbot:h", "@sh-slackbot:h", "slackgo"),
        Some("slack")
    );
    assert_eq!(made(DISCORD, "@discordbot:h", "discordgo"), Some("discord"));
    for (sender, bot, id) in [
        ("@eve:h", "@slackbot:h", "slackgo"),
        ("@x_t0abc-u0def:h", "@slackbot:h", "slackgo"),
        ("@eve:h", "@eve:h", "slackgo"),
        ("@slackbot:elsewhere", "@slackbot:elsewhere", "slackgo"),
        ("@discordbot:h", "@discordbot:h", "slackgo"),
        ("@slackbot:h", "@slackbot:h", "unheard-of"),
    ] {
        assert_eq!(made(sender, bot, id), None, "{sender} {bot} {id}");
    }
}

/// A direct chat stays theirs however many the server counts in it, and is a chat
/// with them alone only while nobody else is in it; somebody who left is in none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_chat_is_theirs_and_a_large_room_is_nobodys() {
    let server = Homeserver::new();
    let (cy, dot) = ("@cy:h", "@dot:h");
    let mut left = held("Left", &[]);
    left.push(member(cy, cy, "leave", 40));
    let first = brings(
        vec![
            room("!cy:h", mine("A Cy", &[cy]), 2),
            room("!bot:h", mine("B bridged", &[cy, "@slackbot:h"]), 3),
            room("!gone:h", mine("C gone", &[]), 1),
            room("!grown:h", mine("Grown", &[cy, dot]), 3),
            room("!huge:h", mine("Huge", &[cy]), 21),
            room("!two:h", mine("Two", &[cy, dot]), 3),
            room("!twenty:h", held("Twenty", &[cy]), 20),
            room("!large:h", held("Large", &[cy]), 21),
            room("!left:h", left, 2),
        ],
        json!({
            cy: ["!cy:h", "!bot:h", "!gone:h", "!grown:h", "!huge:h", "!two:h"],
            dot: ["!two:h"],
        }),
    );
    let (person, _client) = with(&server, first).await;
    let read = ask(&person, &[cy]).await;
    assert_eq!(
        ids(&read[0]),
        [
            ("!cy:h", true),
            ("!bot:h", true),
            ("!gone:h", true),
            ("!grown:h", false),
            ("!huge:h", false),
            ("!twenty:h", false),
            ("!two:h", false),
        ]
    );
    for asked in server.asked("/members") {
        assert!(
            !asked.path.contains("large"),
            "a large room's people are not read"
        );
    }
}

/// The person's own address is in every room of theirs: it finds none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_own_address_finds_no_room() {
    let server = Homeserver::new();
    let first = brings(vec![room("!crew:h", held("Crew", &[]), 2)], json!({}));
    let (person, _client) = with(&server, first).await;
    assert!(ask(&person, &[ME]).await[0].rooms.is_empty());
}

/// Who is in a small room is asked of the server once, where this device was
/// told of only some of them; where that fails nobody is said to be in none, and
/// a room the server says is not the account's to ask about keeps nobody waiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_known_in_part_is_read_once_and_a_failure_is_no_answer() {
    let server = Homeserver::new();
    let cy = "@cy:h";
    let seven = ["@a:h", "@b:h", "@c:h", "@d:h", "@e:h", cy];
    let first = brings(
        vec![
            room("!quiet:h", held("Quiet", &seven), 8),
            room("!cy:h", mine("Cy", &[cy]), 2),
        ],
        json!({}),
    );
    let (person, _client) = with(&server, first).await;
    let handles = [cy.to_owned()];
    let platform = person.platform();
    server.refuse("/members", 500, "M_UNKNOWN", "no");
    let refused = person.manager.people_rooms(&platform, &handles).await;
    let said = refused.expect_err("not known").to_string();
    assert!(!said.contains("quiet") && !said.contains("cy"), "{said}");

    server.allow("/members");
    server.refuse("/members", 403, "M_FORBIDDEN", "not yours");
    let known = ask(&person, &[cy]).await;
    assert_eq!(ids(&known[0]), [("!cy:h", false), ("!quiet:h", false)]);

    server.allow("/members");
    let before = server.asked("/members").len();
    ask(&person, &[cy]).await;
    ask(&person, &[cy]).await;
    assert_eq!(server.asked("/members").len(), before + 1, "read once");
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
    let read = ask(&person, &[cy, dot]).await;
    assert!(read[0].rooms.is_empty());
    assert_eq!(ids(&read[1]), [("!crew:h", false)]);
}

/// With no account up nothing was looked at: that is no answer either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_is_not_up_is_not_an_empty_one() {
    let person = Person::new();
    assert!(
        ask(&person, &["@cy:h"]).await[0].rooms.is_empty(),
        "no account at all"
    );
    person.sign_in_at(ACCOUNT, "http://127.0.0.1:9", 1);
    let handles = ["@cy:h".to_owned()];
    let refused = person
        .manager
        .people_rooms(&person.platform(), &handles)
        .await;
    assert!(refused.is_err());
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

/// The double's own sync has no summary: how many are in a room is then read
/// from who is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_nobody_counted_is_read() {
    let server = Homeserver::new();
    let first = sync(1, "!r:h", held("Uncounted", &["@cy:h"]), Vec::new(), false);
    let (person, _client) = with(&server, first).await;
    assert_eq!(ids(&ask(&person, &["@cy:h"]).await[0]), [("!r:h", false)]);
}
