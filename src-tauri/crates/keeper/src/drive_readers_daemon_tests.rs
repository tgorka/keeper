//! Who reads a drive, in daemon mode (D-52): keeper's window attached to a real
//! keeperd over a real pair, with no agents server of its own. The commands the page
//! invokes answer from keeperd's replica, and a yes is in the one `wire/state.db`
//! that whoever hosts the core opens, so it holds in embedded mode too.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use keeper_daemon::drive_readers::DriveAt;
use keeper_daemon::test_support::{
    holding_tgdrive_routed, keeperd_holding_linked, seed_an_actor, Discovers,
};
use serde_json::{json, Value};

use super::{drive_readers, drive_readers_agree, readers_here};

fn actor(replica: &Path, id: &str, kind: &str, name: &str) {
    seed_an_actor(replica, "tgdrive", id, kind, name);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn keeperd_names_a_drives_readers_and_keeps_the_yes_for_both_modes() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut replica = std::path::PathBuf::new();
    let seed = |path: &Path| {
        replica = path.to_owned();
        actor(path, "scribe", "agent", "Scribe");
        actor(path, "ana", "person", "Ana");
    };
    let headless = keeperd_holding_linked(dir.path(), seed, Discovers::open()).await;
    crate::files_drives::daemon_tests::attach(&headless).await;
    assert!(crate::hq_ipc::in_daemon_mode());
    assert!(crate::hq_ipc::service().is_none(), "none of its own");

    // As the page asks: of a drive of a domain `app.domains` names.
    let named = crate::core_ipc::person_call("app.domains", json!({}))
        .await
        .expect("the domains");
    let server = named["domains"][0]["server"].as_str().expect("a server");
    assert_eq!(named["domains"][0]["domain"], "tgdrive");
    let on = |server: &str| (server.to_owned(), "tgdrive".to_owned(), "tg".to_owned());
    let asked = |server: &str| {
        let (server, domain, drive) = on(server);
        async move {
            let said = drive_readers(server, domain, drive).await;
            said.map(|said| serde_json::to_value(said).expect("json"))
        }
    };
    let agreed = |seen: &[&str]| {
        let (server, domain, drive) = on(server);
        let seen = seen.iter().map(|id| (*id).to_owned()).collect();
        async move {
            let said = drive_readers_agree(server, domain, drive, seen).await;
            serde_json::to_value(said.expect("keeperd answers")).expect("json")
        }
    };
    let who = |agreed: bool| {
        json!({
            "readers": [
                {"id": "ana", "name": "Ana", "agent": false},
                {"id": "scribe", "name": "Scribe", "agent": true},
            ],
            "agreed": agreed,
        })
    };
    assert_eq!(asked(server).await.expect("keeperd answers"), who(false));
    assert_eq!(agreed(&["ana"]).await, Value::Bool(false));
    assert_eq!(asked(server).await.expect("keeperd answers"), who(false));
    assert_eq!(agreed(&["scribe", "ana"]).await, Value::Bool(true));
    assert_eq!(asked(server).await.expect("keeperd answers"), who(true));
    // Another server's drive of that name is none of this person's, over the pair too.
    let refused = asked("https://other.example").await.expect_err("not held");
    assert_eq!(refused.message, keeper_daemon::drive_readers::NOT_HELD);
    // The window wrote none of it: it opened no store.
    assert!(crate::wire::state().is_none());

    // The person turns daemon mode off: the app hosts the core, over the same store.
    let at = DriveAt {
        server: server.to_owned(),
        domain: "tgdrive".to_owned(),
        drive: "tg".to_owned(),
    };
    let lock = headless.stop().await;
    crate::wire::open_state(lock).await;
    let hq = holding_tgdrive_routed(dir.path(), |_| {}, Discovers::open()).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while hq.domain_link("tgdrive").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "tgdrive was not linked"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let said = || readers_here(&hq, &at).expect("read");
    assert_eq!(serde_json::to_value(said()).expect("json"), who(true));
    actor(&replica, "bo", "person", "Bo");
    assert!(!said().agreed, "Bo was not named, in either mode");
}
