//! What older messages shown from this device rest on (Story 5.6, FR-17): the SDK's
//! event cache is on as soon as a client is built, before any sync, so every batch is
//! written into the `SqliteEventCacheStore` that `.sqlite_store()` makes. keeper turned
//! it on by hand until matrix-sdk 0.20; were it off, nobody would notice but offline.

use matrix_sdk::Client;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_keeps_what_it_syncs_from_the_start() {
    let folder = tempfile::tempdir().expect("a folder");
    // Nothing resolves that name, and nothing is asked of it.
    let client = Client::builder()
        .homeserver_url("https://example.invalid")
        .sqlite_store(folder.path(), None)
        .build()
        .await
        .expect("a client, offline");
    assert!(client.event_cache().is_some());
}
