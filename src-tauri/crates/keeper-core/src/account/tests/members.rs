//! Who is in the small rooms is read in the background (Companion E05 S6): which
//! rooms, in what order, how gently, and that nobody who is looked at has a part in
//! it. The server names nobody of a room with a name, as Synapse does.

use matrix_sdk::ruma::RoomId;
use serde_json::{json, Value};

use super::*;
use crate::account::tests::homeserver::{
    bridge_state, member, room_state, state, Homeserver, Person, BEN, ME,
};

const ACCOUNT: &str = "acct";
const CY: &str = "@cy:h";

/// As gentle as [`Pace::GENTLE`], in a test's time.
const PACE: Pace = Pace {
    settle: Duration::from_millis(10),
    between: Duration::from_millis(20),
    rest: Duration::from_millis(300),
    wait: Duration::from_secs(5),
    back_off: (Duration::from_millis(100), Duration::from_millis(400)),
    a_day: 300,
};

/// A room a sliding sync brings: called `name`, of `joined` people, where something
/// happened at `stamp`. Who else is in it no sync says; the server knows `others`.
fn room(server: &Homeserver, id: &str, name: &str, others: &[&str], at: (u64, u64)) -> Value {
    let (joined, stamp) = at;
    for (n, user) in (100..).zip(others) {
        server.knows(id, &member(user, user, "join", n));
    }
    let mut held = room_state(ME);
    held.push(state("m.room.name", "", ME, json!({ "name": name }), 5));
    json!({
        "initial": true, "required_state": held, "timeline": [], "bump_stamp": stamp,
        "joined_count": joined, "invited_count": 0,
        "heroes": others.iter().map(|user| json!({ "user_id": user })).collect::<Vec<_>>(),
    })
}

/// The account live, holding what the room list's sliding sync brought of `rooms`,
/// and its own sync at rest.
async fn with(server: &Homeserver, rooms: Value) -> (Person, Client) {
    let ids: Vec<String> = rooms.as_object().expect("rooms").keys().cloned().collect();
    server.slide(rooms);
    let person = Person::new();
    person.sign_in_at(ACCOUNT, server.base(), 1);
    person
        .manager
        .subscribe_outbox(&person.platform(), ACCOUNT, "!none:h", Box::new(|_| true))
        .await
        .expect("live");
    let client = {
        let accounts = person.manager.accounts.lock().await;
        accounts.get(ACCOUNT).expect("live").client.clone()
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    let here = |id: &String| {
        let room = client.get_room(&RoomId::parse(id).expect("a room id"));
        room.is_some_and(|room| room.joined_members_count() > 0)
    };
    while !ids.iter().all(here) {
        assert!(Instant::now() < deadline, "the rooms never came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    person.live(ACCOUNT).await;
    (person, client)
}

/// The rooms whose people were asked for, in order.
fn asked(server: &Homeserver) -> Vec<String> {
    let seen = server.asked("/members");
    let room = |path: &str| {
        let (_, room) = path.split_once("/rooms/").expect("of a room");
        let id = room.split('/').next().unwrap_or_default();
        crate::account::tests::homeserver::decoded(id)
    };
    seen.iter().map(|seen| room(&seen.path)).collect()
}

async fn rooms_of(person: &Person, handle: &str) -> (Vec<String>, u32) {
    let handles = [handle.to_owned()];
    let platform = person.platform();
    let read = person.manager.people_rooms(&platform, &handles).await;
    let read = read.expect("read");
    let rooms = read[0].rooms.iter().map(|room| room.room_id.clone());
    (rooms.collect(), read[0].unread)
}

/// What a run against a real server found: a Slack channel has a name, so no sync says
/// who is in it. Until it was read the note says that it does not know; then it finds
/// them, and opening it asked nothing either time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn somebody_in_a_named_channel_is_found_once_it_was_read() {
    let server = Homeserver::new();
    let mut channel = room(&server, "!c:h", "berths", &["@slack_t1-u2:h", BEN], (3, 5));
    let events = channel["required_state"].as_array_mut().expect("state");
    events.push(bridge_state("slack", "Slack", 30));
    let (person, client) = with(&server, json!({ "!c:h": channel })).await;

    assert_eq!(rooms_of(&person, "slack:T1/U2").await, (vec![], 1));
    assert_eq!(asked(&server), Vec::<String>::new(), "a note asks nothing");
    Reader::new(client, None, PACE).read_on().await;
    assert_eq!(asked(&server), ["!c:h"]);
    let found = rooms_of(&person, "slack:T1/U2").await;
    assert_eq!(found, (vec!["!c:h".to_owned()], 0));
    assert_eq!(asked(&server), ["!c:h"]);
}

/// Small rooms alone, the one something happened in last first, one after another;
/// and a note that is opened over and over meanwhile, of somebody who is only in the
/// last of them, changes neither which are asked for, nor their order, nor when.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_is_looked_at_has_no_part_in_what_is_asked() {
    let server = Homeserver::new();
    let mut rooms = serde_json::Map::new();
    for (id, others, at) in [
        ("!old:h", &[CY][..], (2, 10)),
        ("!mid:h", &[BEN][..], (2, 20)),
        ("!new:h", &[BEN][..], (2, 30)),
        ("!full:h", &[BEN][..], (20, 15)),
        ("!large:h", &[CY][..], (21, 40)),
    ] {
        rooms.insert(id.to_owned(), room(&server, id, id, others, at));
    }
    let (person, client) = with(&server, Value::Object(rooms)).await;
    let slow = Pace {
        between: Duration::from_millis(150),
        ..PACE
    };
    let mut reader = Reader::new(client, None, slow);
    let looked = async {
        for _ in 0..30 {
            rooms_of(&person, CY).await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let began = Instant::now();
    tokio::join!(reader.read_on(), looked);
    let took = began.elapsed();
    assert_eq!(asked(&server), ["!new:h", "!mid:h", "!full:h", "!old:h"]);
    assert!(took >= slow.between * 4, "a pause after each: {took:?}");
    let known = rooms_of(&person, CY).await;
    assert_eq!(known, (vec!["!old:h".to_owned()], 0));
    // What was read is held: nothing is asked again, by this reader or the next one.
    reader.read_on().await;
    assert_eq!(asked(&server).len(), 4);
}

/// A number a day, counted over restarts, and begun anew the day after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_day_has_only_so_many_readings() {
    let server = Homeserver::new();
    let mut rooms = serde_json::Map::new();
    for (n, id) in ["!a:h", "!b:h", "!c:h"].into_iter().enumerate() {
        let at = (2, 10 - n as u64);
        rooms.insert(id.to_owned(), room(&server, id, id, &[BEN], at));
    }
    let (_person, client) = with(&server, Value::Object(rooms)).await;
    let two = Pace { a_day: 2, ..PACE };
    Reader::new(client.clone(), None, two).read_on().await;
    assert_eq!(asked(&server), ["!a:h", "!b:h"]);
    // Started again it goes on where it stopped, with what is left of the day.
    Reader::new(client.clone(), None, two).read_on().await;
    assert_eq!(asked(&server).len(), 2);

    let yesterday = Today {
        day: day() - 1,
        read: 2,
    };
    let yesterday = serde_json::to_vec(&yesterday).expect("json");
    let store = client.state_store();
    let kept = store.set_custom_value(TODAY, yesterday).await;
    kept.expect("kept");
    Reader::new(client.clone(), None, two).read_on().await;
    assert_eq!(asked(&server), ["!a:h", "!b:h", "!c:h"]);
}

/// A server that fails is left alone for longer and longer, and the room is read when
/// it answers; one that does not tell this account is not asked about it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failure_waits_and_a_refusal_ends_it() {
    let server = Homeserver::new();
    let rooms = json!({
        "!shut:h": room(&server, "!shut:h", "Shut", &[BEN], (2, 20)),
        "!open:h": room(&server, "!open:h", "Open", &[CY], (2, 10)),
    });
    let (person, client) = with(&server, rooms).await;
    server.refuse("shut:h/members", 403, "M_FORBIDDEN", "not yours");
    server.refuse("%21shut%3Ah/members", 403, "M_FORBIDDEN", "not yours");
    let mut reader = Reader::new(client.clone(), None, PACE);
    reader.read_on().await;
    assert_eq!(rooms_of(&person, CY).await.0, ["!open:h"]);
    tokio::time::sleep(PACE.rest).await;
    let before = asked(&server).len();
    reader.read_on().await;
    assert_eq!(asked(&server).len(), before, "it says the same again");

    // Each wait is longer than the one before, up to the most.
    server.allow("shut:h/members");
    server.allow("%21shut%3Ah/members");
    server.refuse("/members", 400, "M_UNKNOWN", "broken");
    let mut reader = Reader::new(client.clone(), None, PACE);
    let room = client.get_room(&RoomId::parse("!shut:h").expect("an id"));
    let room = room.expect("held");
    let mut waits = Vec::new();
    for _ in 0..4 {
        waits.push(reader.read(&room).await.as_millis());
    }
    assert_eq!(waits, [100, 200, 400, 400]);
    assert!(reader.read_at.is_empty(), "the room is not to blame");
    server.allow("/members");
    assert_eq!(reader.read(&room).await, PACE.between);
    assert_eq!(reader.failures, 0);
}

/// A room whose people changed while nobody here heard of it is read again, once it
/// rested; until then nobody is said to be in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_whose_people_may_have_changed_is_read_again() {
    let server = Homeserver::new();
    let held = room(&server, "!a:h", "Crew", &[CY], (2, 10));
    let (person, client) = with(&server, json!({ "!a:h": held })).await;
    let mut reader = Reader::new(client.clone(), None, PACE);
    reader.read_on().await;
    assert_eq!(rooms_of(&person, CY).await, (vec!["!a:h".to_owned()], 0));

    // As the SDK does for a sync that may have missed something.
    server.knows("!a:h", &member(CY, CY, "leave", 200));
    server.knows("!a:h", &member(BEN, BEN, "join", 201));
    let room = client.get_room(&RoomId::parse("!a:h").expect("an id"));
    room.expect("held").mark_members_missing();
    assert_eq!(rooms_of(&person, CY).await, (vec![], 1));
    reader.read_on().await;
    assert_eq!(asked(&server).len(), 1, "it was read a moment ago");
    tokio::time::sleep(PACE.rest).await;
    reader.read_on().await;
    assert_eq!(asked(&server).len(), 2);
    assert_eq!(rooms_of(&person, CY).await, (vec![], 0));
    assert_eq!(rooms_of(&person, BEN).await, (vec!["!a:h".to_owned()], 0));
}

/// Nothing is asked while the account does not sync, and an account that is up reads
/// by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_reads_by_itself_and_only_while_the_account_syncs() {
    let server = Homeserver::new();
    let held = room(&server, "!a:h", "Crew", &[CY], (2, 10));
    let (person, client) = with(&server, json!({ "!a:h": held })).await;
    let sync = {
        let accounts = person.manager.accounts.lock().await;
        Arc::clone(&accounts.get(ACCOUNT).expect("live").sync)
    };
    let reader = Reader::new(client, Some(Arc::clone(&sync)), PACE);
    let task = MemberReader(tokio::spawn(reader.run()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(asked(&server), Vec::<String>::new(), "its sync rests");
    sync.start().await;
    server.until_asked("/members", 1).await;
    task.stop().await;
    sync.stop().await;
}
