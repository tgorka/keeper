//! Stopping an account's sync comes back, whatever the SDK does (`stopping.rs`).
//!
//! On one thread the SDK's supervisor hears a stop that follows a start before either
//! sync ran at all, every time: the stop is lost, as it was once in a while on many.

use std::time::Duration;

use serde_json::json;

use super::homeserver::{Homeserver, Person};
use crate::account::stopping::release;

const ACCOUNT: &str = "acct";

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

async fn in_time<T>(what: &str, act: impl std::future::Future<Output = T>) -> T {
    let bounded = tokio::time::timeout(Duration::from_secs(20), act).await;
    bounded.unwrap_or_else(|_| panic!("{what} never came back"))
}

/// Nobody asks `server` for a sync any more.
async fn is_quiet(server: &Homeserver) {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = server.asked("msc3575").len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(server.asked("msc3575").len(), before, "it syncs on");
}

/// keeper goes to the background right after it came to the front.
#[tokio::test]
async fn a_pause_right_after_a_start_comes_back() {
    let server = Homeserver::new();
    let person = syncing(&server).await;
    in_time("the first pause", person.manager.pause_all()).await;
    person.manager.sync_now().await;
    in_time("the pause", person.manager.pause_all()).await;
    is_quiet(&server).await;
    // And it can start again.
    let before = server.asked("msc3575").len();
    in_time("the start", person.manager.sync_now()).await;
    server.until_asked("msc3575", before + 2).await;
    in_time("the end", person.manager.shutdown_all()).await;
}

/// The person signs out right after a start: it comes back, and the account's files
/// are gone and stay gone.
#[tokio::test]
async fn a_sign_out_right_after_a_start_comes_back() {
    let server = Homeserver::new();
    let person = syncing(&server).await;
    in_time("the first pause", person.manager.pause_all()).await;
    person.manager.sync_now().await;
    let platform = person.platform();
    let out = person.manager.sign_out(&platform, ACCOUNT, None);
    in_time("the sign-out", out).await.expect("signed out");
    is_quiet(&server).await;
    let sdk = person.platform.data_dir.join("accounts").join(ACCOUNT);
    assert!(!sdk.join("sdk").exists(), "nothing wrote after it");
}

/// A sync that will not stop: the account's files are closed under it, so what still
/// runs is refused and writes nothing, not when they are deleted either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_will_not_stop_is_parted_from_its_files() {
    let server = Homeserver::new();
    let person = syncing(&server).await;
    let client = person.manager.client_for(ACCOUNT).await.expect("live");
    let store = client.state_store();
    let write = || store.set_custom_value(b"after", vec![1]);
    write().await.expect("open");
    in_time("the closing", release(&client)).await;
    assert!(write().await.is_err(), "closed");
    let sdk = person.platform.data_dir.join("accounts").join(ACCOUNT);
    std::fs::remove_dir_all(sdk.join("sdk")).expect("nobody holds them");
    // What a sync that runs on brings is refused.
    server.slide(json!({ "!r:h": { "name": "late", "initial": true, "required_state": [] } }));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(write().await.is_err(), "still closed");
    assert!(!sdk.join("sdk").exists(), "nothing wrote after it");
}
