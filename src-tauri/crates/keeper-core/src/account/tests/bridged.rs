//! D-53 (Companion E05 S6): whether a bridge made a room is said from this device
//! alone, in three answers, and one rule says who is a bridge's stand-in.

use std::time::{Duration, Instant};

use matrix_sdk::ruma::OwnedUserId;
use serde_json::json;

use super::*;
use crate::account::tests::homeserver::{
    bridge_state, member, message, room_state, sync, text, Homeserver, Person, BEN, ME,
};
use crate::forges::testing::Seen;

const ACCOUNT: &str = "acct";

fn id(user: &str) -> OwnedUserId {
    UserId::parse(user).expect("an id")
}

#[test]
fn a_stand_in_is_known_by_the_one_rule() {
    let rule = |user: &str| {
        let (user, me) = (id(user), id(ME));
        let found = stand_in(&user, &me)?;
        let person = found.id.map(str::to_owned);
        Some((found.network, found.self_hosted, person))
    };
    let person = |network, own, id: &str| Some((network, own, Some(id.to_owned())));
    assert_eq!(rule("@slack_t0-u0:h"), person("slack", false, "t0-u0"));
    assert_eq!(rule("@slackgo_t0-u0:h"), person("slack", false, "t0-u0"));
    assert_eq!(rule("@discordgo_123:h"), person("discord", false, "123"));
    assert_eq!(rule("@sh-discord_123:h"), person("discord", true, "123"));
    assert_eq!(rule("@googlechat_9_a:h"), person("google", false, "9_a"));
    assert_eq!(rule("@slackbot:h"), Some(("slack", false, None)));
    assert_eq!(rule("@sh-discordbot:h"), Some(("discord", true, None)));
    for nobody in [
        "@eve_123:h",
        "@eve:h",
        "@discord:h",
        "@discord_:h",
        "@matrix_ben:h",
        "@slack_t0-u0:elsewhere",
        "@xdiscord_123:h",
        ME,
    ] {
        assert_eq!(rule(nobody), None, "{nobody}");
    }
    let me = id("@discord_123:h");
    assert_eq!(stand_in(&me, &me), None, "the account itself");
}

/// Whoever may write state in a room can name a bridge there: the room is then said
/// to be bridged, and only the bridge's own word says who its stand-ins are.
#[test]
fn a_bridge_is_its_own_only_when_it_said_so_itself() {
    let me = id(ME);
    let own = |sender: &str, bot: &str, protocol: &str| {
        let content = json!({ "bridgebot": bot, "protocol": { "id": protocol } });
        let event = json!({ "type": "m.bridge", "sender": sender, "content": content });
        let bridge = read(&event, &me).expect("it names a network");
        (
            bridge.network,
            bridge.own.map(|own| (own.self_hosted, own.bot.to_string())),
        )
    };
    let slack = "@slackbot:h";
    let is = |network: &str, own: Option<(bool, &str)>| {
        let own = own.map(|(self_hosted, bot)| (self_hosted, bot.to_owned()));
        (network.to_owned(), own)
    };
    assert_eq!(
        own(slack, slack, "slackgo"),
        is("slack", Some((false, slack)))
    );
    // A stand-in may write it: the bot is the one it names, and never who wrote it.
    assert_eq!(
        own("@slack_t-u:h", slack, "slack"),
        is("slack", Some((false, slack)))
    );
    let run = "@sh-slackbot:h";
    assert_eq!(own(run, run, "slackgo"), is("slack", Some((true, run))));
    for (sender, bot, protocol, network) in [
        ("@eve:h", slack, "slackgo", "slack"),
        ("@eve:h", "@eve:h", "slackgo", "slack"),
        ("@slack_t-u:h", run, "slackgo", "slack"),
        (
            "@slackbot:elsewhere",
            "@slackbot:elsewhere",
            "slackgo",
            "slack",
        ),
        ("@discordbot:h", "@discordbot:h", "slackgo", "slack"),
        (slack, slack, "unheard-of", "unheard-of"),
    ] {
        assert_eq!(
            own(sender, bot, protocol),
            is(network, None),
            "{sender} {bot}"
        );
    }
    let left = json!({ "type": "m.bridge", "sender": slack, "content": {} });
    assert_eq!(read(&left, &me), None);
}

async fn asked(client: &Client, room: &str) -> Bridged {
    let room = RoomId::parse(room).expect("a room id");
    let room = client.get_room(&room).expect("held");
    bridged(&room, &id(ME)).await
}

fn by_slack() -> Bridged {
    Bridged::By(Bridge {
        network: "slack".to_owned(),
        own: Some(Own {
            self_hosted: false,
            bot: id("@slackbot:h"),
        }),
    })
}

/// An account synced by the keeper before this one: its rooms are in the store and
/// their bridges are not. That is not "no bridge". The room list then asks for the
/// bridge state of every room, over a connection of a new name, so the server sends
/// each room once more; what it sends settles it, for the next launch too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_from_before_is_not_known_until_the_sync_told_it() {
    let server = Homeserver::new();
    let state = || {
        let mut held = room_state(BEN);
        held.push(member("@slack_t-u:h", BEN, "join", 9));
        held
    };
    let person = Person::new();
    person.sign_in_at(ACCOUNT, server.base(), 1);
    // The store as that keeper left it.
    let mut before = sync(1, "!slack:h", state(), Vec::new(), false);
    before["rooms"]["join"]["!own:h"] = before["rooms"]["join"]["!slack:h"].clone();
    before["rooms"]["join"]["!quiet:h"] = before["rooms"]["join"]["!slack:h"].clone();
    server.queue_sync(before);
    person.warm(ACCOUNT, server.base()).await;

    let sent = |state: Vec<Value>| json!({ "initial": true, "required_state": state, "timeline": [], "joined_count": 3 });
    let mut slack = state();
    slack.push(bridge_state("slack", "Slack", 30));
    // The first answer brings two of the three.
    server.hold_slides(true);
    server.slide(json!({ "!slack:h": sent(slack), "!own:h": sent(state()) }));
    person
        .manager
        .subscribe_outbox(&person.platform(), ACCOUNT, "!none:h", Box::new(|_| true))
        .await
        .expect("live");
    let client = {
        let accounts = person.manager.accounts.lock().await;
        accounts.get(ACCOUNT).expect("live").client.clone()
    };
    for room in ["!slack:h", "!own:h", "!quiet:h"] {
        assert_eq!(asked(&client, room).await, Bridged::NotKnown, "{room}");
    }

    server.hold_slides(false);
    let deadline = Instant::now() + Duration::from_secs(15);
    while asked(&client, "!own:h").await != Bridged::No {
        assert!(Instant::now() < deadline, "the sync never told");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(asked(&client, "!slack:h").await, by_slack());
    assert_eq!(asked(&client, "!quiet:h").await, Bridged::NotKnown);

    let lists = server.asked("msc3575");
    let lists = lists.iter().map(Seen::json);
    let lists: Vec<Value> = lists
        .filter(|body| !body["lists"]["all_rooms"].is_null())
        .collect();
    assert!(!lists.is_empty(), "the room list synced");
    for body in &lists {
        assert_eq!(body["conn_id"], super::super::ROOM_LIST_CONNECTION);
        assert_ne!(body["conn_id"], "room-list", "the SDK's own, of before");
        let wanted = body["lists"]["all_rooms"]["required_state"].as_array();
        let wanted = wanted.expect("a list");
        for kind in BRIDGE_EVENTS.iter().chain(&["m.room.create"]) {
            assert!(
                wanted.iter().any(|one| one[0] == *kind),
                "{kind}: {wanted:?}"
            );
        }
    }
    assert!(lists[0]["pos"].is_null(), "it began anew");

    // The next launch knows it from the store, before anything syncs.
    person.live(ACCOUNT).await;
    drop(client);
    let store = person.platform.data_dir.join("accounts").join(ACCOUNT);
    let next = Client::builder()
        .homeserver_url(server.base())
        .sqlite_store(store.join("sdk"), None)
        .build()
        .await
        .expect("client");
    crate::account::tests::homeserver::restore(&next).await;
    assert_eq!(asked(&next, "!own:h").await, Bridged::No);
    assert_eq!(asked(&next, "!slack:h").await, by_slack());
}

/// The rooms one answer brings are written at once, before the second of them is
/// heard of, so before the sync keeps its place; what another keeper kept stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rooms_of_one_answer_are_told_at_once() {
    let server = Homeserver::new();
    let first = sync(1, "!old:h", room_state(BEN), Vec::new(), false);
    let (_person, client) = Person::with_rooms(&server, ACCOUNT, first).await;

    let heard: Arc<std::sync::Mutex<Vec<usize>>> = Arc::default();
    let hears = Arc::clone(&heard);
    // Who made a room is told of right before who is in it.
    client.add_event_handler(
        move |_: matrix_sdk::ruma::events::room::member::SyncRoomMemberEvent, client: Client| {
            let hears = Arc::clone(&hears);
            async move {
                let told = Told::load(&client).await.0.len();
                hears.lock().expect("heard").push(told);
            }
        },
    );
    let mut three = sync(2, "!a:h", room_state(BEN), Vec::new(), false);
    for room in ["!b:h", "!c:h"] {
        three["rooms"]["join"][room] = three["rooms"]["join"]["!a:h"].clone();
    }
    server.queue_sync(three);
    crate::account::tests::homeserver::sync_once(&client).await;
    let heard = heard.lock().expect("heard").clone();
    assert!(
        !heard.is_empty() && heard.iter().all(|told| *told == 4),
        "{heard:?}"
    );
}

/// Nothing is remembered for an account that was shut down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shut_down_account_remembers_no_more() {
    let server = Homeserver::new();
    let first = sync(1, "!a:h", room_state(BEN), Vec::new(), false);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    assert_eq!(asked(&client, "!a:h").await, Bridged::No);
    person.manager.shutdown(ACCOUNT).await;
    server.queue_sync(sync(2, "!b:h", room_state(BEN), Vec::new(), false));
    crate::account::tests::homeserver::sync_once(&client).await;
    assert_eq!(asked(&client, "!b:h").await, Bridged::NotKnown);
    assert_eq!(asked(&client, "!a:h").await, Bridged::No);
}

/// Every answer of the server is taken in as it comes, also while no room is made:
/// whole answers wait nowhere for the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_without_a_new_room_are_not_kept() {
    let server = Homeserver::new();
    let first = sync(1, "!a:h", room_state(BEN), Vec::new(), false);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    for n in 2..8 {
        let said = message(BEN, text("hello"), n);
        server.queue_sync(sync(n, "!a:h", Vec::new(), vec![said], false));
        crate::account::tests::homeserver::sync_once(&client).await;
    }
    let telling = {
        let accounts = person.manager.accounts.lock().await;
        let held = accounts.get(ACCOUNT).expect("live");
        Arc::clone(&held.bridge_teller.telling)
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let behind = telling.lock().await.updates.len();
        if behind == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "{behind} answers are kept");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A store that refuses what was told is tried again with the answers after it, over
/// the same connection: the room does not stay unknown until the server sends it
/// again, which it never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_the_store_refused_is_told_with_a_later_answer() {
    let server = Homeserver::new();
    let first = sync(1, "!a:h", room_state(BEN), Vec::new(), false);
    let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
    let sdk = person.platform.data_dir.join("accounts").join(ACCOUNT);
    let store = rusqlite::Connection::open(sdk.join("sdk").join("matrix-sdk-state.sqlite3"));
    let store = store.expect("the account's own store");
    store.busy_timeout(Duration::from_secs(5)).expect("waits");
    let refuse = "CREATE TRIGGER refuse BEFORE INSERT ON kv_blob \
                  WHEN NEW.key = CAST('custom:keeper.bridge-state-told' AS BLOB) \
                  BEGIN SELECT RAISE(ABORT, 'full'); END";
    store.execute_batch(refuse).expect("refuses");

    let mut two = sync(2, "!b:h", room_state(BEN), Vec::new(), false);
    two["rooms"]["join"]["!c:h"] = two["rooms"]["join"]["!b:h"].clone();
    server.queue_sync(two);
    let began = Instant::now();
    crate::account::tests::homeserver::sync_once(&client).await;
    // The sync is held up once for the answer, and not for each of its rooms.
    assert!(
        began.elapsed() < Duration::from_millis(1_400),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(asked(&client, "!b:h").await, Bridged::NotKnown);

    store
        .execute_batch("DROP TRIGGER refuse")
        .expect("takes it");
    // Nothing of either room: only that the server answered.
    let said = message(BEN, text("hello"), 9);
    server.queue_sync(sync(3, "!a:h", Vec::new(), vec![said], false));
    crate::account::tests::homeserver::sync_once(&client).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    for room in ["!b:h", "!c:h"] {
        while asked(&client, room).await != Bridged::No {
            assert!(Instant::now() < deadline, "{room} stays unknown");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert_eq!(asked(&client, "!a:h").await, Bridged::No);
}
