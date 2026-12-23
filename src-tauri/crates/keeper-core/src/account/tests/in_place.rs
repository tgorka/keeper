//! A message that came is in this device's copy of its room, however keeper ends.
//!
//! The SDK keeps how far the sync came, and the messages in a cache of their own. Until
//! matrix-sdk 0.20 the cache took them in on another task: a keeper that ended in between
//! kept the first without the second, and that message was never shown on this device
//! again. 0.20 takes them in first, and does not go on where that fails. Nothing of
//! keeper's sees to it, so this holds the next SDK to it.

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::runtime::Runtime;

use super::homeserver::{message, room_state, text, Homeserver, Person, BEN};
use crate::timeline::Shows;

const ACCOUNT: &str = "acct";
const ROOM: &str = "!r:h";

/// What a sliding sync says of [`ROOM`]: `events`, and with `all` its state too.
fn said(events: Vec<Value>, all: bool) -> Value {
    let state = if all { room_state(BEN) } else { Vec::new() };
    json!({ ROOM: {
        "initial": all, "required_state": state, "timeline": events, "joined_count": 2,
    } })
}

fn life() -> Runtime {
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    runtime
        .worker_threads(3)
        .enable_all()
        .build()
        .expect("runtime")
}

/// `person`'s account live and syncing by itself.
async fn start(person: &Person) {
    let platform = person.platform();
    let live = person
        .manager
        .subscribe_outbox(&platform, ACCOUNT, "!none:h", Box::new(|_| true));
    live.await.expect("live");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !Person::holds(&client(person).await, ROOM) {
        assert!(Instant::now() < deadline, "the room never came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn client(person: &Person) -> matrix_sdk::Client {
    let accounts = person.manager.accounts.lock().await;
    accounts.get(ACCOUNT).expect("live").client.clone()
}

/// A keeper started anew over what `person`'s left.
fn again(person: &Person) -> Person {
    let platform = person.platform.clone();
    let manager = crate::account::AccountManager::new(platform.as_ref(), &platform.data_dir);
    Person { platform, manager }
}

/// Which positions the room list was asked from.
fn asked_from(server: &Homeserver) -> Vec<String> {
    let mut asked = server.asked("msc3575");
    asked.retain(|seen| {
        let connection = seen.json()["conn_id"].as_str().map(str::to_owned);
        connection.is_some_and(|connection| connection.starts_with("room-list"))
    });
    asked
        .iter()
        .map(|seen| seen.query.get("pos").cloned().unwrap_or_default())
        .collect()
}

/// The disk is slow as a message comes, and keeper ends as in a crash before the message
/// has its place. The next one shows it. On matrix-sdk 0.19.1 this fails.
#[test]
fn a_message_that_came_as_keeper_ended_is_shown_by_the_next() {
    let server = Homeserver::new();
    server.name_everybody();
    server.slide(said(vec![message(BEN, text("the first"), 10)], true));
    let person = Person::new();
    person.sign_in_at(ACCOUNT, server.base(), 1);
    let first = life();
    first.block_on(async {
        start(&person).await;
        let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
        view.key("the first").await;
    });

    // Nobody writes into the cache's file for as long as this is held.
    let file = format!("accounts/{ACCOUNT}/sdk/matrix-sdk-event-cache.sqlite3");
    let file = person.platform.data_dir.join(file);
    let disk = rusqlite::Connection::open(file).expect("the cache");
    disk.execute_batch("BEGIN IMMEDIATE").expect("held");
    server.slide(said(vec![message(BEN, text("the second"), 11)], false));
    let until = |what: &str, longest: Duration, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + longest;
        while !done() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(what.is_empty() || done(), "{what}");
    };
    until("it was never given out", Duration::from_secs(10), &|| {
        server.slid() == 2
    });
    // keeper goes as far with it as it can: 0.19.1 as far as asking for what comes next.
    until("", Duration::from_secs(1), &|| {
        asked_from(&server).iter().any(|from| from == "p2")
    });
    // As a crash: nobody is told, and nothing is put away.
    let manager = std::mem::ManuallyDrop::new(person);
    first.shutdown_timeout(Duration::from_secs(20));
    disk.execute_batch("ROLLBACK").expect("let go");
    drop(disk);

    server.slide(said(vec![message(BEN, text("the third"), 12)], false));
    life().block_on(async {
        let next = again(&manager);
        start(&next).await;
        let view = next.open(ACCOUNT, ROOM, Shows::Room).await;
        view.key("the third").await;
        let bodies: Vec<_> = ["the first", "the second", "the third"]
            .into_iter()
            .filter(|body| view.drawn.key(body).is_some())
            .collect();
        assert_eq!(
            bodies,
            ["the first", "the second", "the third"],
            "{:?}",
            asked_from(&server)
        );
    });
}
