//! A server that refuses an account's sync is asked ever more rarely (`pacing.rs`).

use std::time::Duration;

use serde_json::json;

use super::homeserver::{Homeserver, Person};
use keeper_core::vm::{ConnectionStatus, ConnectionStatusBatch};

const ACCOUNT: &str = "acct";
/// The connection of the sync of keys, as the SDK names it.
const KEYS: &str = "encryption";

/// The person's account live and syncing by itself.
async fn syncing(server: &Homeserver) -> Person {
    server.slide(json!({}));
    let person = Person::new();
    person.sign_in_at(ACCOUNT, server.base(), 1);
    let platform = person.platform();
    let live = person
        .manager
        .subscribe_outbox(&platform, ACCOUNT, "!none:h", Box::new(|_| true));
    live.await.expect("live");
    server.until_asked("msc3575", 2).await;
    person
}

/// How often `server` was asked for the keys' sync.
fn keys(server: &Homeserver) -> usize {
    let mut asked = server.asked("msc3575");
    asked.retain(|seen| seen.json()["conn_id"] == KEYS);
    asked.len()
}

async fn wait(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// The server knows the account's token no more, and answers everything else.
fn forget_the_token(server: &Homeserver) {
    server.refuse(KEYS, 401, "M_UNKNOWN_TOKEN", "Invalid access token passed.");
}

/// Refused, it is asked a few times and then not for a while; let in again, it syncs
/// on by itself, and nobody was told that it is connected in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_refuses_is_asked_ever_more_rarely() {
    let server = Homeserver::new();
    let person = syncing(&server).await;
    let (told, mut said) = tokio::sync::mpsc::unbounded_channel();
    let platform = person.platform();
    let sink = Box::new(move |batch: ConnectionStatusBatch| told.send(batch.status).is_ok());
    let status = person
        .manager
        .subscribe_connection_status(&platform, ACCOUNT, sink);
    status.await.expect("a status");

    forget_the_token(&server);
    let before = keys(&server);
    wait(5).await;
    let asked = keys(&server) - before;
    // At once, and after one second, two and four.
    assert!(
        (2..=8).contains(&asked),
        "asked {asked} times in five seconds"
    );
    let mut heard = Vec::new();
    while let Ok(status) = said.try_recv() {
        heard.push(status);
    }
    assert_eq!(heard.last(), Some(&ConnectionStatus::Offline), "{heard:?}");

    // Only the keys are refused: what is said in a room comes all the same.
    let client = person.manager.client_for(ACCOUNT).await.expect("live");
    server.slide(json!({
        "!late:h": { "name": "late", "initial": true, "required_state": [], "membership": "join" }
    }));
    let begun = std::time::Instant::now();
    while !Person::holds(&client, "!late:h") {
        assert!(begun.elapsed() < Duration::from_secs(1), "no room came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    server.allow(KEYS);
    let refused = keys(&server);
    let begun = std::time::Instant::now();
    while keys(&server) < refused + 5 {
        assert!(
            begun.elapsed() < Duration::from_secs(15),
            "it stays refused"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    while let Ok(status) = said.try_recv() {
        heard.push(status);
    }
    assert_eq!(heard.last(), Some(&ConnectionStatus::Online), "{heard:?}");
    person.manager.shutdown_all().await;
}

/// Resting, it is started by nobody but whoever wants it: not after keeper went to
/// the background, and at once when it comes back or the person asks for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rest_ends_with_a_pause_and_with_a_start() {
    let server = Homeserver::new();
    let person = syncing(&server).await;
    forget_the_token(&server);
    let before = keys(&server);
    wait(2).await;
    assert!(keys(&server) > before, "it was refused");
    person.manager.pause_all().await;
    server.allow(KEYS);
    let paused = server.asked("msc3575").len();
    wait(6).await;
    assert_eq!(
        server.asked("msc3575").len(),
        paused,
        "keeper is in the background"
    );
    person.manager.sync_now().await;
    let begun = std::time::Instant::now();
    server.until_asked("msc3575", paused + 4).await;
    assert!(
        begun.elapsed() < Duration::from_secs(3),
        "{:?}",
        begun.elapsed()
    );

    // And an account that goes is not started again.
    forget_the_token(&server);
    wait(2).await;
    person.manager.shutdown_all().await;
    let gone = server.asked("msc3575").len();
    wait(5).await;
    assert_eq!(
        server.asked("msc3575").len(),
        gone,
        "nobody asks for it any more"
    );
}
