//! Stage 0 end-to-end proof tests for account settings sync in daemon mode.
//!
//! No production behaviour is changed here. These tests run a fake account
//! (`ana`), a fake personal domain (`alpha`), a real in-memory settings-checked
//! Syncular server (`Hub::checking_settings()`), a real `Headless` (`keeperd`)
//! over a real `Hq`, and a real attached `ShellChannel` over separate temporary
//! data directories:
//!
//! 1. **A -> B (with positive control and two-stage `arrivals_read` proof):**
//!    Device A writes portable preferences and an account offer to
//!    `settings_values` on the shared Hub. Device B runs real `keeperd` linked
//!    to the same personal domain.
//!    - Proves `Hq::spec` does NOT subscribe `settings_owner`, so B pulls 0
//!      `settings_values` rows, never binds `settings_devices`, and applies
//!      nothing to `wire/state.db` or `keeper.db`.
//!    - Proves `arrivals_read` opportunistically subscribes `settings_owner`
//!      (first call fails because the grant has not pulled yet), AND even AFTER
//!      a pull brings all 7 `settings_values` rows onto B's replica (positive
//!      control proving the Hub delivers them!), a second `arrivals_read` STILL
//!      refuses because Device B is unbound in `settings_devices`, and `keeperd`
//!      STILL applies none of those pulled rows to `wire/state.db` or `keeper.db`.
//! 2. **B -> A + first-sync conflict hazard + zero-mutation preview proof:**
//!    Device B has a locally edited preference persisted in `keeper.db` with
//!    `account.acct.changed` (as `watch_settings` records on a moved install)
//!    and edits `agents.view_mode` via `window.call("agent_view_prefs_set")`
//!    (plus mirroring to `keeper.db` as the real window IPC `keep_here` does).
//!    Proves neither change reaches the Hub or Device A, `account.acct.changed`
//!    stays unflushed, and `keeper_settings::preview` inspects Device B's real
//!    WAL-mode databases with zero disk mutation while catching conflicts,
//!    blocked consents, active-work approval, and `protection.*` refusal.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keeper_ports::Replica as _;
use keeper_settings::device::ThisDevice;
use keeper_settings::moved;
use keeper_settings::preview::{
    diff, inspect_local_readonly, AccountRecord, DiffOutcome, FirstSyncPolicy, KeyCategory,
    RedactionMode, PROTECTION_REFUSAL,
};
use keeper_settings::records::VALUES;
use keeper_settings_api::record::Device;
use keeper_testkit::hub::{Hub, HubReplica};
use keeper_wire_api::DataLock;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::daemon_hq::DaemonHq;
use crate::headless::Headless;
use crate::state::StateStore;
use crate::test_support::{holding_opened, Discovers, TEST_SERVER};
use crate::tests_replicas::private_dir;
use crate::tests_window::{attach, call, report};

const DOMAIN: &str = "alpha";
const ACTOR: &str = "ana";
const ACCOUNT: &str = "acct";
const DEVICE_A_ID: &str = "01JDESKA000000000000000000";
const DEVICE_B_ID: &str = "01JDESKB000000000000000000";
const PORTABLE_EMBEDDING: &str =
    r#"{"provider":"provider:openai:https://api.example.test","model":"text-embedding-3-small"}"#;

/// Faithful [`keeper_ports::Opener`] over a shared [`Hub`]: subscribes ONLY the
/// units `Hq::spec` actually asks for (`spec.units`), never injecting
/// `settings_owner`, and records opened replicas so tests can inspect grants
/// and rows directly.
struct FaithfulHubOpener {
    hub: Hub,
    client_id: String,
    opened: Arc<Mutex<Vec<Arc<HubReplica>>>>,
}

impl FaithfulHubOpener {
    fn new(hub: Hub, client_id: &str) -> (Self, Arc<Mutex<Vec<Arc<HubReplica>>>>) {
        let opened = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                hub,
                client_id: client_id.to_owned(),
                opened: Arc::clone(&opened),
            },
            opened,
        )
    }
}

impl keeper_ports::Opener for FaithfulHubOpener {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        let replica = self.hub.replica(&self.client_id);
        for unit in spec.units {
            replica.subscribe(unit)?;
        }
        replica.set_online(spec.link.is_some());
        if spec.link.is_some() {
            replica.sync_now();
        }
        self.opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&replica));
        Ok(replica)
    }

    fn remove(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

fn bind_device_a(hub: &Hub) -> (keeper_settings::Settings, Arc<HubReplica>) {
    let (source, replica) = hub.source(DOMAIN, ACTOR, "desk-a.1");
    let this = ThisDevice {
        device_id: DEVICE_A_ID.to_owned(),
        name: "desk-a".to_owned(),
        class: "desktop".to_owned(),
        platform: "linux".to_owned(),
        version: "0.14.0".to_owned(),
        machine: None,
    };
    assert!(
        moved::link(source.clone(), &this, 100)
            .expect("subscribe")
            .is_none(),
        "first link only subscribes settings_owner"
    );
    replica.sync_now();
    let (settings, bound) = moved::link(source, &this, 100)
        .expect("bind")
        .expect("granted after first pull");
    assert_eq!(bound.device_id, DEVICE_A_ID);
    replica.sync_now();
    (settings, replica)
}

async fn start_keeperd_for_alpha(
    dir: &Path,
    hub: Hub,
    extra_state: &[(&str, &str)],
) -> (
    Headless,
    Arc<keeper_hq_client::Hq>,
    Arc<Mutex<Vec<Arc<HubReplica>>>>,
) {
    let (opener, opened) = FaithfulHubOpener::new(hub, "dev1");
    let nobody = Arc::new(keeper_hq_client::signin::NoAccount);
    let discovers = Discovers::opening(ACTOR, "dev1", DOMAIN);
    let hq = holding_opened(
        (TEST_SERVER, "keeper-test"),
        dir,
        DOMAIN,
        |_| (),
        discovers,
        Arc::new(opener),
        nobody,
    )
    .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while hq.domain_link(DOMAIN).is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "keeperd Hq did not link personal domain {DOMAIN}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let server = keeper_core::registry::get_agents_server_url(dir)
        .expect("reads server url")
        .expect("server url set");
    let lock = Arc::new(DataLock::acquire(dir, "keeperd account settings proof").expect("lock"));
    let listed = json!([{"server": server, "domain": DOMAIN}]).to_string();
    let store = StateStore::open(&lock).expect("state store");
    let mut values: Vec<(&str, String)> = vec![
        ("daemon.mode", "daemon".to_owned()),
        ("wire.enabled", "1".to_owned()),
        ("wire.domains", listed),
    ];
    values.extend(extra_state.iter().map(|(k, v)| (*k, (*v).to_owned())));
    store.set_many(&values).expect("seed state store");
    drop(store);

    let headless = Headless::start_holding(
        lock,
        keeper_wire::Limits::default(),
        DaemonHq::started(Arc::clone(&hq), dir),
    )
    .expect("keeperd starts");
    assert!(
        headless.inner().bound(Duration::from_secs(10)).await,
        "keeperd inner core bound domains"
    );
    (headless, hq, opened)
}

fn hub_account_records(hub: &Hub) -> Vec<AccountRecord> {
    hub.rows(VALUES)
        .into_iter()
        .filter_map(|row| {
            let device_str = row.get("device").and_then(Value::as_str)?;
            let key = row.get("key").and_then(Value::as_str)?.to_owned();
            let value = row.get("value").and_then(Value::as_str).map(str::to_owned);
            let is_blob = value.is_none() && row.get("value_blob").is_some_and(|v| !v.is_null());
            let updated_by_client = row
                .get("updated_by_client")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let updated_at_ms = row
                .get("updated_at_ms")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let revision = row.get("revision").and_then(Value::as_i64).unwrap_or(0);
            let device = if device_str == "*" {
                Device::Person
            } else {
                Device::Device(device_str.to_owned())
            };
            Some(AccountRecord {
                device,
                key,
                value,
                is_blob,
                updated_by_client,
                updated_at_ms,
                revision,
            })
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum FsEntry {
    Dir,
    File(Vec<u8>, std::time::SystemTime),
}

fn dir_fingerprint(root: &Path) -> BTreeMap<PathBuf, FsEntry> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read_dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).expect("meta");
            let rel = path.strip_prefix(root).expect("rel").to_path_buf();
            if meta.is_dir() {
                out.insert(rel, FsEntry::Dir);
                stack.push(path);
            } else {
                let bytes = std::fs::read(&path).expect("read");
                let digest = Sha256::digest(&bytes).to_vec();
                out.insert(rel, FsEntry::File(digest, meta.modified().expect("mtime")));
            }
        }
    }
    out
}

/// Stage 0 proof (A -> B, with positive control and two-stage arrivals check):
/// Device A writes portable preferences and an offer into `settings_values`.
/// Device B runs real `keeperd` over the same Hub + separate temp data dir.
///
/// Proves:
/// 1. At startup/sync, `Hq::spec` does not subscribe `settings_owner`, so B's
///    replica holds 0 `settings_values` rows and `settings_devices` lacks B.
/// 2. Calling `arrivals_read` subscribes `settings_owner` opportunistically
///    (`arrivals.rs:73`), failing on the first call before the grant pulls;
///    after `sync_now()`, all 7 rows DO arrive on B's replica (positive control
///    proving Hub delivery!), yet a second `arrivals_read` STILL refuses
///    because B is unbound in `settings_devices`, and `keeperd` STILL applies
///    zero pulled settings to `wire/state.db` or `keeper.db`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_mode_does_not_apply_account_settings_from_device_a_to_device_b() {
    let hub = Hub::checking_settings();
    let (settings_a, replica_a) = bind_device_a(&hub);

    let writes = [
        ("favorites_collapsed", "true"),
        ("sync.list_folded", "12"),
        ("notify.dnd_global", "1"),
        ("agents.view_mode", "thinking"),
        ("telemetry.diagnostics", "1"),
        ("notes.embedding_model", PORTABLE_EMBEDDING),
        (
            "offer:provider:openai:https://api.example.test",
            r#"{"kind":"openai","name":"Example","base_url":"https://api.example.test","credential":"own"}"#,
        ),
    ];
    for (key, value) in writes {
        settings_a
            .write(&Device::Person, key, Some(value), 1_000)
            .expect("device A writes setting record");
    }
    replica_a.sync_now();
    assert_eq!(
        hub.rows(VALUES).len(),
        writes.len(),
        "hub holds A's records"
    );
    assert_eq!(
        hub.rows("settings_devices").len(),
        1,
        "only device A is bound in settings_devices"
    );

    // Seed Device B's separate temp data dir with valid local values in keeper.db.
    let dir_b = private_dir();
    keeper_core::registry::set_setting(dir_b.path(), "favorites_collapsed", "false")
        .expect("seed keeper.db");
    keeper_core::registry::set_setting(dir_b.path(), "sync.list_folded", "5")
        .expect("seed keeper.db");
    keeper_core::registry::set_setting(dir_b.path(), "agents.view_mode", "normal")
        .expect("seed keeper.db");

    let (headless_b, hq_b, opened_b) =
        start_keeperd_for_alpha(dir_b.path(), hub.clone(), &[]).await;
    let channel_b = attach(&headless_b, report()).await;

    let sync_b = || {
        let replicas = opened_b
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(
            !replicas.is_empty(),
            "keeperd opened personal domain replica"
        );
        for rep in replicas {
            rep.sync_now();
        }
    };
    sync_b();

    // 1. Before any `arrivals_read`, `Hq::spec` never subscribed `settings_owner`.
    let link_b = hq_b.domain_link(DOMAIN).expect("alpha linked");
    let granted_before = link_b
        .source
        .replica
        .granted(VALUES, "settings_owner")
        .expect("granted");
    assert!(
        granted_before.is_empty(),
        "PROVEN GAP: Hq::spec does not subscribe settings_owner, got {granted_before:?}"
    );
    let rows_before = link_b
        .source
        .replica
        .query(
            "SELECT id FROM settings_values WHERE owner_actor = ?1",
            &[json!(ACTOR)],
        )
        .expect("query settings_values");
    assert!(
        rows_before.is_empty(),
        "PROVEN GAP: B's replica holds 0 settings_values before arrivals_read"
    );

    // 2. First `arrivals_read` subscribes `settings_owner` opportunistically
    //    (`arrivals.rs:73`) and refuses because the grant hasn't pulled yet.
    let ask = serde_json::to_value(crate::window::arrivals::ArrivalsAsk {
        device: DEVICE_B_ID.to_owned(),
        recordings: false,
        folders: Vec::new(),
    })
    .expect("ask json");
    let refused_first = call(&channel_b, "arrivals_read", ask.clone())
        .await
        .expect_err("first arrivals_read refuses before grant pulls");
    assert!(
        refused_first["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("which of your devices transcribes"),
        "expected NOT_KNOWN on first call, got {refused_first}"
    );

    // 3. POSITIVE CONTROL: sync B's replica now that `arrivals_read` subscribed
    //    `settings_owner` -> all 7 rows DO arrive over the same Hub!
    sync_b();
    let granted_after = link_b
        .source
        .replica
        .granted(VALUES, "settings_owner")
        .expect("granted after sync");
    assert_eq!(
        granted_after,
        vec![ACTOR.to_owned()],
        "positive control: settings_owner is now granted after arrivals_read + sync"
    );
    let rows_after = link_b
        .source
        .replica
        .query(
            "SELECT id FROM settings_values WHERE owner_actor = ?1",
            &[json!(ACTOR)],
        )
        .expect("query settings_values after pull");
    assert_eq!(
        rows_after.len(),
        writes.len(),
        "positive control: Hub delivers all {} settings_values rows once subscribed",
        writes.len()
    );

    // 4. Even WITH settings_owner granted and all 7 rows pulled on B's replica:
    //    - Device B is STILL unbound in `settings_devices`, so a second
    //      `arrivals_read` STILL refuses (proving the unbound-device gap!).
    //    - `keeperd` STILL applied NONE of Device A's values to `wire/state.db`
    //      or `keeper.db`!
    let bound_clients: Vec<String> = hub
        .rows("settings_devices")
        .into_iter()
        .filter_map(|r| {
            r.get("client_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(
        bound_clients,
        vec!["desk-a.1".to_owned()],
        "PROVEN GAP: Device B (dev1) was never bound in settings_devices"
    );
    let refused_unbound = call(&channel_b, "arrivals_read", ask)
        .await
        .expect_err("second arrivals_read STILL refuses because Device B is unbound");
    assert!(
        refused_unbound["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("which of your devices transcribes"),
        "expected NOT_KNOWN for unbound device, got {refused_unbound}"
    );

    assert_eq!(
        headless_b
            .store()
            .get("agents.view_mode")
            .expect("read state.db")
            .as_deref(),
        Some("normal"),
        "PROVEN GAP: wire/state.db kept 'normal', never applied A's 'thinking'"
    );
    let stored_b = keeper_core::registry::stored_settings(
        dir_b.path(),
        &[
            "favorites_collapsed",
            "sync.list_folded",
            "notify.dnd_global",
        ],
    )
    .expect("read keeper.db");
    assert_eq!(
        stored_b.get("favorites_collapsed").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        stored_b.get("sync.list_folded").map(String::as_str),
        Some("5")
    );
    assert_eq!(stored_b.get("notify.dnd_global"), None);

    drop(channel_b);
    drop(headless_b.stop().await);
}

/// Stage 0 proof (B -> A + first-sync conflict hazard + zero-mutation preview):
/// Device B has a persisted local edit in `keeper.db` + `account.acct.changed`
/// (the state left by the window's settings observer on a moved install) and
/// changes `agents.view_mode` via `window.call("agent_view_prefs_set")` (and
/// mirrors it to `keeper.db` as the real shell IPC `keep_here` does).
///
/// Proves:
/// 1. Neither Device B's `sync.list_folded = "30"` nor `agents.view_mode =
///    "thinking"` reaches the Hub or Device A, and `account.acct.changed`
///    remains unflushed.
/// 2. Running `keeper_settings::preview::inspect_local_readonly` + `diff` on
///    Device B's live data dir leaves EVERY file (including `keeper.db`,
///    `wire/state.db`, and WAL/SHM files) bit-for-bit untouched while catching
///    the pending conflict, blocked consent, active-work approval, and
///    `protection.*` refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_mode_does_not_push_device_b_changes_and_preview_catches_first_sync_hazards() {
    let hub = Hub::checking_settings();
    let (settings_a, replica_a) = bind_device_a(&hub);

    settings_a
        .write(&Device::Person, "sync.list_folded", Some("12"), 1_000)
        .expect("write sync.list_folded");
    settings_a
        .write(&Device::Person, "agents.view_mode", Some("normal"), 1_000)
        .expect("write agents.view_mode");
    settings_a
        .write(&Device::Person, "telemetry.diagnostics", Some("1"), 1_000)
        .expect("write telemetry");
    settings_a
        .write(
            &Device::Person,
            "notes.embedding_model",
            Some(PORTABLE_EMBEDDING),
            1_000,
        )
        .expect("write embedding");
    replica_a.sync_now();

    let dir_b = private_dir();
    keeper_core::registry::set_setting(dir_b.path(), "account.acct.moved", "1")
        .expect("moved marker");
    keeper_core::registry::set_setting(dir_b.path(), "sync.list_folded", "30").expect("local edit");
    keeper_core::registry::set_setting(
        dir_b.path(),
        "account.acct.changed",
        r#"["sync.list_folded"]"#,
    )
    .expect("pending changed list");
    keeper_core::registry::set_setting(dir_b.path(), "agents.view_mode", "normal")
        .expect("initial view_mode in keeper.db");

    let (headless_b, _hq_b, opened_b) =
        start_keeperd_for_alpha(dir_b.path(), hub.clone(), &[]).await;
    let channel_b = attach(&headless_b, report()).await;

    // Window changes `agents.view_mode` through keeperd (`wire/state.db`), and
    // mirrors to `keeper.db` just as `hq_ipc.rs::keep_here` does in the real
    // window (which also records `agents.view_mode` in `account.acct.changed`
    // via `watch_settings`).
    let prefs = call(
        &channel_b,
        "agent_view_prefs_set",
        json!({"patch": {"viewMode": "thinking"}}),
    )
    .await
    .expect("agent_view_prefs_set succeeds on keeperd");
    assert_eq!(prefs["viewMode"], "thinking");
    keeper_core::registry::set_setting(dir_b.path(), "agents.view_mode", "thinking")
        .expect("real window keep_here mirrors agents.view_mode to keeper.db");
    keeper_core::registry::set_setting(
        dir_b.path(),
        "account.acct.changed",
        r#"["agents.view_mode","sync.list_folded"]"#,
    )
    .expect("observer notes agents.view_mode");
    assert_eq!(
        headless_b
            .store()
            .get("agents.view_mode")
            .expect("state.db")
            .as_deref(),
        Some("thinking")
    );

    for rep in opened_b
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        rep.sync_now();
    }
    replica_a.sync_now();

    // 1. Neither Device B edit reached the Hub or Device A.
    let hub_by_key: BTreeMap<String, String> = hub
        .rows(VALUES)
        .into_iter()
        .filter_map(|r| {
            Some((
                r.get("key")?.as_str()?.to_owned(),
                r.get("value")?.as_str()?.to_owned(),
            ))
        })
        .collect();
    assert_eq!(
        hub_by_key.get("sync.list_folded").map(String::as_str),
        Some("12"),
        "PROVEN GAP (B -> A): Hub still has Device A's '12', not Device B's '30'"
    );
    assert_eq!(
        hub_by_key.get("agents.view_mode").map(String::as_str),
        Some("normal"),
        "PROVEN GAP (B -> A): Hub still has Device A's 'normal', not Device B's 'thinking'"
    );

    // 2. `account.acct.changed` stayed unflushed.
    let stored_changed =
        keeper_core::registry::stored_settings(dir_b.path(), &["account.acct.changed"])
            .expect("read keeper.db");
    assert_eq!(
        stored_changed
            .get("account.acct.changed")
            .map(String::as_str),
        Some(r#"["agents.view_mode","sync.list_folded"]"#),
        "PROVEN HAZARD: account.acct.changed accumulates unflushed in keeper.db"
    );

    drop(channel_b);
    drop(headless_b.stop().await);

    // 3. Read-only preview MUST leave every file on disk bit-for-bit unchanged
    //    (hashes, mtimes, directory listing including wire/).
    let before = dir_fingerprint(dir_b.path());
    let local_snap =
        inspect_local_readonly(dir_b.path(), Some(ACCOUNT)).expect("read-only local inspect");
    let after = dir_fingerprint(dir_b.path());
    assert_eq!(
        before, after,
        "read-only preview must not create WAL/SHM or mutate any file on disk"
    );

    let mut remote_records = hub_account_records(&hub);
    remote_records.push(AccountRecord::inline(
        Device::Person,
        "protection.idle_minutes",
        "120",
        "rogue.1",
        2_000,
        1,
    ));

    let report = diff(
        &local_snap,
        &remote_records,
        FirstSyncPolicy::AccountWinsDefault,
        RedactionMode::Strict,
    );
    let by_key: BTreeMap<_, _> = report.entries.iter().map(|e| (e.key.as_str(), e)).collect();

    assert_eq!(
        by_key["sync.list_folded"].outcome,
        DiffOutcome::ConflictNeedsChoice
    );
    assert_eq!(
        by_key["agents.view_mode"].outcome,
        DiffOutcome::ConflictNeedsChoice
    );
    assert_eq!(
        by_key["telemetry.diagnostics"].outcome,
        DiffOutcome::BlockedConsent
    );
    assert_eq!(
        by_key["notes.embedding_model"].outcome,
        DiffOutcome::RequiresApproval
    );
    assert_eq!(
        by_key["protection.idle_minutes"].category,
        KeyCategory::Protection
    );
    assert_eq!(
        by_key["protection.idle_minutes"].outcome,
        DiffOutcome::Refused
    );
    assert_eq!(by_key["protection.idle_minutes"].reason, PROTECTION_REFUSAL);
    assert_eq!(
        by_key["protection.idle_minutes"].value_on_account, "set",
        "protection.* value must never be echoed verbatim"
    );
}
