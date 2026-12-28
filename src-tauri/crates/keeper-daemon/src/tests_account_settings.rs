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
use crate::tests_replicas::{private_dir, Captured};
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

    // 2. Unopted `arrivals_read` MUST refuse WITHOUT subscribing `settings_owner`
    //    (Story S2: unopted daemon never pulls `settings_owner` opportunistically).
    let ask = serde_json::to_value(crate::window::arrivals::ArrivalsAsk {
        device: DEVICE_B_ID.to_owned(),
        recordings: false,
        folders: Vec::new(),
    })
    .expect("ask json");
    let refused_first = call(&channel_b, "arrivals_read", ask.clone())
        .await
        .expect_err("unopted arrivals_read refuses without subscribing");
    assert!(
        refused_first["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("which of your devices transcribes"),
        "expected the refusal of a device without a record on unopted call, got {refused_first}"
    );

    // Syncing after unopted `arrivals_read` MUST STILL pull 0 settings rows!
    sync_b();
    assert!(
        link_b
            .source
            .replica
            .granted(VALUES, "settings_owner")
            .expect("granted after unopted arrivals_read")
            .is_empty(),
        "unopted arrivals_read must NOT subscribe settings_owner"
    );
    let rows_unopted = link_b
        .source
        .replica
        .query(
            "SELECT id FROM settings_values WHERE owner_actor = ?1",
            &[json!(ACTOR)],
        )
        .expect("query settings_values after unopted arrivals");
    assert!(
        rows_unopted.is_empty(),
        "unopted device must pull 0 settings_values rows even after arrivals_read + sync"
    );

    // 3. POSITIVE CONTROL: once `settings_owner` is explicitly subscribed on
    //    B's replica and synced, all 7 rows DO arrive over the same Hub!
    link_b
        .source
        .replica
        .subscribe(keeper_ports::Unit::of("settings_owner", ACTOR))
        .expect("explicit test subscribe");
    sync_b();
    let granted_after = link_b
        .source
        .replica
        .granted(VALUES, "settings_owner")
        .expect("granted after sync");
    assert_eq!(
        granted_after,
        vec![ACTOR.to_owned()],
        "positive control: settings_owner is now granted after explicit subscribe + sync"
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
        .expect_err("second arrivals_read STILL refuses because Device B is unopted/unbound");
    assert!(
        refused_unbound["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("which of your devices transcribes"),
        "expected the refusal of a device without a record for unbound device, got {refused_unbound}"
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

/// Story S2 E2E test:
/// - Default unopted daemon preview returns `UnknownNotSynced`, writes ZERO
///   `settings_devices` rows, never subscribes `settings_owner`, never creates
///   `settings-device-id`, and creates ZERO `.settings-preview-staging/` copies.
/// - Explicit opt-in (`window.call("account_settings_preview_opt_in")`)
///   subscribes `settings_owner`, binds `settings_devices` (preserving machine
///   fingerprint), fixes `arrivals_read`, and applies ZERO `settings_values`.
/// - Live in-process preview reads directly from already-open `StateStore` and
///   `Replica` handles with live file-layer pins and live catalog translation,
///   returning `AccountState::Synced` + `DeviceBindingStatus::BoundVerified`
///   with zero local mutations.
#[tokio::test]
async fn s2_live_preview_opt_in_binds_device_fixes_arrivals_and_applies_zero_values() {
    use keeper_settings::live_preview::{
        AccountSettingsPreviewAnswer, OptInAnswer, OptInBindStatus,
    };
    use keeper_settings::policy::{AccountState, DeviceBindingStatus, EMBEDDING_APPROVAL_NOTE};

    let hub = Hub::checking_settings();
    let (settings_a, replica_a) = bind_device_a(&hub);
    settings_a
        .write(&Device::Person, "favorites_collapsed", Some("true"), 200)
        .expect("write favorites_collapsed");
    settings_a
        .write(&Device::Person, "sync.list_folded", Some("12"), 201)
        .expect("write sync.list_folded");
    settings_a
        .write(&Device::Person, "agents.view_mode", Some("thinking"), 202)
        .expect("write agents.view_mode");
    settings_a
        .write(&Device::Person, "telemetry.diagnostics", Some("1"), 203)
        .expect("write telemetry.diagnostics");
    settings_a
        .write(
            &Device::Person,
            "notes.embedding_model",
            Some(PORTABLE_EMBEDDING),
            204,
        )
        .expect("write notes.embedding_model");
    // Seed a hostile `protection.*` row directly on the Hub to prove live
    // preview refuses it without echoing its value.
    let mut prot = serde_json::Map::new();
    prot.insert("id".into(), Value::String("*/protection.idle".into()));
    prot.insert("owner_actor".into(), Value::String(ACTOR.into()));
    prot.insert("device".into(), Value::String("*".into()));
    prot.insert("key".into(), Value::String("protection.idle".into()));
    prot.insert("value".into(), Value::String("TOP-SECRET-IDLE".into()));
    prot.insert("value_blob".into(), Value::Null);
    prot.insert("revision".into(), json!(1));
    prot.insert("updated_by_client".into(), Value::String("desk-a.1".into()));
    prot.insert("updated_at_ms".into(), json!(207));
    hub.put(VALUES, prot);
    replica_a.sync_now();

    let dir_b = private_dir();
    keeper_core::registry::set_setting(dir_b.path(), "agents.view_mode", "normal")
        .expect("seed agents.view_mode");
    keeper_core::registry::set_setting(dir_b.path(), "favorites_collapsed", "false")
        .expect("seed favorites_collapsed");
    keeper_core::registry::set_setting(dir_b.path(), "sync.list_folded", "5")
        .expect("seed sync.list_folded");

    let (headless_b, hq_b, opened_b) =
        start_keeperd_for_alpha(dir_b.path(), hub.clone(), &[]).await;
    let channel_b = attach(&headless_b, report()).await;

    // Seed a replica-listed `files_head` drive `"notes"` on the Hub with NO
    // local folder on disk so daemon catalog resolution proves it reads
    // `files_head` read-only (matching embedded `files_drives::references_in`)
    // without ever opening `Files::new` or `local.db`.
    let mut files_head = serde_json::Map::new();
    files_head.insert("id".into(), Value::String(DOMAIN.into()));
    files_head.insert("domain".into(), Value::String(DOMAIN.into()));
    files_head.insert(
        "drives".into(),
        json!([{"name": "notes", "root_id": "root-notes-1"}]),
    );
    hub.put("files_head", files_head);

    // 1. Default (unopted) live preview MUST NOT subscribe, bind, copy files,
    //    or mutate `keeper.db` / `wire/state.db`.
    let bound_before = call(&channel_b, "account_settings_bound_device", json!({}))
        .await
        .expect("bound_device before opt-in");
    assert!(
        bound_before.is_null(),
        "unopted device must report null bound device, got {bound_before}"
    );
    let keeper_db_before =
        std::fs::read(dir_b.path().join("keeper.db")).expect("read keeper.db before");
    let unopted_val = call(
        &channel_b,
        "account_settings_preview",
        json!({
            "policy": "account_wins_default",
            "redaction": "strict"
        }),
    )
    .await
    .expect("unopted preview succeeds read-only");
    let unopted: AccountSettingsPreviewAnswer =
        serde_json::from_value(unopted_val).expect("decode unopted answer");
    assert!(!unopted.opted_in);
    assert!(unopted.bound_device_id.is_none());
    assert!(matches!(
        unopted.report.account_state,
        AccountState::UnknownNotSynced(_)
    ));
    assert_eq!(unopted.report.device_binding, DeviceBindingStatus::Unknown);
    assert!(
        !dir_b.path().join(".settings-preview-staging").exists(),
        "live preview must NEVER stage SQLite copies"
    );
    assert_eq!(
        std::fs::read(dir_b.path().join("keeper.db")).expect("read keeper.db after"),
        keeper_db_before,
        "live preview in keeperd must NEVER touch keeper.db"
    );
    assert!(
        hub.rows("settings_devices")
            .iter()
            .all(|row| row.get("client_id").and_then(Value::as_str) != Some("dev1")),
        "unopted device must NEVER write settings_devices"
    );

    // 2. Reject invalid machine fingerprint on opt-in.
    let bad_machine = channel_b
        .call(
            "window.call",
            json!({
                "command": "account_settings_preview_opt_in",
                "args": {"enabled": true, "machine": "not-a-valid-hex-fingerprint"}
            }),
        )
        .await
        .expect_err("invalid machine fingerprint refused");
    assert_eq!(
        bad_machine.code,
        keeper_runtime_api::ErrorCode::InvalidArgument
    );

    // 3. Explicit opt-in subscribes `settings_owner` and returns
    //    `WaitingForGrant`; then after `sync_now()`, the background
    //    `follow_opt_in` task MUST AUTONOMOUSLY bind `settings_devices`
    //    (NO second opt-in call!) while applying ZERO `settings_values`.
    let fp = "a".repeat(64);
    let opt_in_val = call(
        &channel_b,
        "account_settings_preview_opt_in",
        json!({"enabled": true, "machine": fp}),
    )
    .await
    .expect("opt-in call succeeds");
    let opt_in: OptInAnswer = serde_json::from_value(opt_in_val).expect("decode opt-in");
    assert!(opt_in.opted_in);
    assert!(matches!(
        opt_in.status,
        OptInBindStatus::WaitingForGrant { .. }
    ));

    // Also subscribe `domain` on B's replica so `files_head` pulls into B.
    let link_b = hq_b.domain_link(DOMAIN).expect("link b");
    link_b
        .source
        .replica
        .subscribe(keeper_ports::Unit::of("domain", DOMAIN))
        .expect("subscribe domain for files_head");

    let sync_all_b = || {
        for rep in opened_b
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            rep.sync_now();
        }
    };
    sync_all_b();

    // Wait for `follow_opt_in` to AUTONOMOUSLY bind `settings_devices` (no
    // second `account_settings_preview_opt_in` call!).
    let mut bound_device_id: Option<String> = None;
    for _ in 0..100 {
        if let Ok(Value::String(id)) =
            call(&channel_b, "account_settings_bound_device", json!({})).await
        {
            if !id.is_empty() {
                bound_device_id = Some(id);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let bound_device_id = bound_device_id
        .expect("follow_opt_in must autonomously bind settings_devices after settings_owner pull");
    sync_all_b();

    // Verify `settings_devices` row carries `(bound_device_id, dev1, machine == Some(fp))`.
    let dev_b_row = hub
        .rows("settings_devices")
        .into_iter()
        .find(|row| row.get("device_id").and_then(Value::as_str) == Some(bound_device_id.as_str()))
        .expect("Device B bound in settings_devices");
    assert_eq!(
        dev_b_row.get("client_id").and_then(Value::as_str),
        Some("dev1")
    );
    assert_eq!(
        dev_b_row.get("machine").and_then(Value::as_str),
        Some(fp.as_str())
    );

    // Fingerprint preservation: calling opt-in again with a DIFFERENT machine
    // fingerprint while already bound must NOT overwrite the existing bound
    // row's fingerprint.
    let other_fp = "b".repeat(64);
    call(
        &channel_b,
        "account_settings_preview_opt_in",
        json!({"enabled": true, "machine": other_fp}),
    )
    .await
    .expect("idempotent opt-in succeeds");
    sync_all_b();
    let dev_b_row_after = hub
        .rows("settings_devices")
        .into_iter()
        .find(|row| row.get("device_id").and_then(Value::as_str) == Some(bound_device_id.as_str()))
        .expect("Device B still bound");
    assert_eq!(
        dev_b_row_after.get("machine").and_then(Value::as_str),
        Some(fp.as_str()),
        "existing bound row's machine fingerprint must be preserved"
    );

    // Seed two `ThisDevice` catalog-translated records for Device B on the Hub
    // (simulating prior records for this device ID) and pull them into B's
    // replica before running the live preview.
    let notes_drive_ref = format!("files:{TEST_SERVER}/{DOMAIN}/notes");
    let notes_drive_id =
        keeper_files_api::roles::FilesRef::new(TEST_SERVER, DOMAIN, "notes").drive_id();
    for (key, val, ts) in [
        ("notes.active_vault", notes_drive_ref.as_str(), 205),
        (
            "tasks.ledger_vault",
            &format!("files:{TEST_SERVER}/{DOMAIN}/missing"),
            206,
        ),
    ] {
        let mut row = serde_json::Map::new();
        row.insert(
            "id".into(),
            Value::String(format!("{bound_device_id}/{key}")),
        );
        row.insert("owner_actor".into(), Value::String(ACTOR.into()));
        row.insert("device".into(), Value::String(bound_device_id.clone()));
        row.insert("key".into(), Value::String(key.into()));
        row.insert("value".into(), Value::String(val.to_owned()));
        row.insert("value_blob".into(), Value::Null);
        row.insert("revision".into(), json!(1));
        row.insert("updated_by_client".into(), Value::String("dev1".into()));
        row.insert("updated_at_ms".into(), json!(ts));
        hub.put(VALUES, row);
    }
    sync_all_b();

    // Real arrivals workflow: with ZERO `account.<id>.device_id` in `keeper.db`,
    // the window fetches the bound ID via `account_settings_bound_device` and
    // `arrivals_read` succeeds end-to-end!
    assert!(
        keeper_core::registry::stored_settings(
            dir_b.path(),
            &[&format!("account.{ACCOUNT}.device_id")]
        )
        .expect("check keeper.db")
        .is_empty(),
        "fresh daemon install has no account.<id>.device_id in keeper.db"
    );
    let fetched_device = call(&channel_b, "account_settings_bound_device", json!({}))
        .await
        .expect("fetch bound device for arrivals");
    assert_eq!(fetched_device.as_str(), Some(bound_device_id.as_str()));
    let arrivals_res = call(
        &channel_b,
        "arrivals_read",
        json!({
            "device": fetched_device.as_str().expect("device str"),
            "recordings": false,
            "folders": []
        }),
    )
    .await
    .expect("arrivals_read succeeds once opted in and bound");
    assert!(
        arrivals_res.is_array(),
        "arrivals_read returns drives list: {arrivals_res:?}"
    );

    // ZERO `settings_values` applied to `wire/state.db` or `keeper.db`!
    assert_eq!(
        headless_b
            .store()
            .get("agents.view_mode")
            .expect("state.db")
            .as_deref(),
        Some("normal"),
        "S2 MUST apply zero settings_values to wire/state.db"
    );
    let keeper_b = keeper_core::registry::stored_settings(
        dir_b.path(),
        &[
            "favorites_collapsed",
            "sync.list_folded",
            "notes.embedding_model",
        ],
    )
    .expect("read keeper.db");
    assert_eq!(
        keeper_b.get("favorites_collapsed").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        keeper_b.get("sync.list_folded").map(String::as_str),
        Some("5")
    );
    assert!(!keeper_b.contains_key("notes.embedding_model"));

    // 4. Live in-process preview over open handles:
    //    - passes a STALE `local.device_id` to prove verified live
    //      `bound_for_client` ALWAYS wins when synced (Finding #5),
    //    - passes `files_drives: null` & `catalog_translated: false` with a
    //      machine-local `notes_drive_id` so `keeperd` resolves it directly
    //      from open `files_head` rows with ZERO `Files::new` / `local.db`
    //      (Finding #4),
    //    - accurately classifies every key and mutates nothing.
    let preview_val = call(
        &channel_b,
        "account_settings_preview",
        json!({
            "local": {
                "keeper_settings": {
                    "agents.view_mode": "normal",
                    "favorites_collapsed": "false",
                    "sync.list_folded": "5",
                    "notes.active_vault": notes_drive_id
                },
                "file_layer_pins": {
                    "favorites_collapsed": "user, this machine"
                },
                "file_layers_inspected": true,
                "catalog_translated": false,
                "catalog": {
                    "providers": [],
                    "files_drives": null,
                    "account_id": ACCOUNT,
                    "trusted_origins": [],
                    "forge_origins": []
                },
                "device_id": "01JSTALEWINDOWID0000000000",
                "moved": false,
                "restored": false
            },
            "policy": "account_wins_default",
            "redaction": "strict"
        }),
    )
    .await
    .expect("live synced preview succeeds");
    let preview: AccountSettingsPreviewAnswer =
        serde_json::from_value(preview_val).expect("decode live preview");
    assert!(preview.opted_in);
    assert_eq!(
        preview.bound_device_id.as_deref(),
        Some(bound_device_id.as_str())
    );
    assert_eq!(
        preview.report.device_id.as_deref(),
        Some(bound_device_id.as_str()),
        "verified live binding MUST override stale cached window device_id"
    );
    assert_eq!(preview.report.account_state, AccountState::Synced);
    assert_eq!(
        preview.report.device_binding,
        DeviceBindingStatus::BoundVerified
    );
    assert!(preview.report.file_layers_inspected);
    assert!(
        !dir_b.path().join(".settings-preview-staging").exists(),
        "live preview must NEVER copy SQLite files to staging"
    );

    let by_key: BTreeMap<_, _> = preview
        .report
        .entries
        .iter()
        .map(|e| (e.key.as_str(), e))
        .collect();
    assert_eq!(
        by_key["favorites_collapsed"].shadowed_by.as_deref(),
        Some("local file layer (user, this machine)")
    );
    assert_eq!(
        by_key["notes.active_vault"].outcome,
        DiffOutcome::Unchanged,
        "daemon replica_files_references from files_head matches portable active vault without local folder"
    );
    assert_eq!(
        by_key["tasks.ledger_vault"].outcome,
        DiffOutcome::RequiresApproval,
        "live catalog detects remote drive missing on this device"
    );
    assert_eq!(
        by_key["notes.embedding_model"].outcome,
        DiffOutcome::RequiresApproval
    );
    assert_eq!(
        by_key["notes.embedding_model"].reason,
        EMBEDDING_APPROVAL_NOTE
    );
    assert_eq!(
        by_key["telemetry.diagnostics"].outcome,
        DiffOutcome::BlockedConsent
    );
    assert_eq!(
        by_key["agents.view_mode"].outcome,
        DiffOutcome::ConflictNeedsChoice
    );
    assert_eq!(by_key["protection.idle"].outcome, DiffOutcome::Refused);
    assert_eq!(by_key["protection.idle"].reason, PROTECTION_REFUSAL);
    assert!(
        !preview.table.contains("TOP-SECRET-IDLE"),
        "protection.* value must NEVER appear in rendered live preview"
    );

    // 5. Follower detects binding reassignment/loss on `hq_changes` and re-binds!
    //    Reassign Device B's `settings_devices` row on the Hub to another client
    //    (keeping an adoptable fingerprint matching B's cached machine) and sync.
    let mut stolen = dev_b_row_after.clone();
    stolen.insert("client_id".into(), Value::String("reassigned.99".into()));
    stolen.insert("machine".into(), Value::String(other_fp.clone()));
    hub.put("settings_devices", stolen);
    sync_all_b();
    let mut rebound = false;
    for _ in 0..100 {
        sync_all_b();
        if hub
            .rows("settings_devices")
            .iter()
            .any(|row| row.get("client_id").and_then(Value::as_str) == Some("dev1"))
        {
            rebound = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        rebound,
        "follow_opt_in must detect binding loss on hq_changes and re-bind this client"
    );

    // 6. Opt-out clears `account.settings_preview_opt_in` & machine fingerprint
    //    AND unsubscribes `settings_owner` so subsequent records written on
    //    Device A are NEVER pulled onto Device B!
    let off_val = call(
        &channel_b,
        "account_settings_preview_opt_in",
        json!({"enabled": false}),
    )
    .await
    .expect("opt-out succeeds");
    let off: OptInAnswer = serde_json::from_value(off_val).expect("decode opt-out");
    assert!(!off.opted_in);
    assert_eq!(off.status, OptInBindStatus::NotOptedIn);
    assert!(!headless_b.store().account_settings_preview_opted_in());
    assert_eq!(
        headless_b
            .store()
            .account_settings_preview_opt_in_raw()
            .as_deref(),
        Some("0"),
        "explicit opt-out must persist '0' durably in wire/state.db"
    );
    assert!(headless_b
        .store()
        .account_settings_preview_machine()
        .is_none());
    // Calling arrivals_read after opt-out MUST NOT re-subscribe settings_owner.
    assert!(call(
        &channel_b,
        "arrivals_read",
        json!({"device": bound_device_id, "recordings": false, "folders": []}),
    )
    .await
    .is_err());
    assert!(
        link_b
            .source
            .replica
            .granted(VALUES, "settings_owner")
            .expect("granted after opt-out")
            .is_empty(),
        "opt-out must release settings_owner immediately"
    );
    let mut after_opt_out = serde_json::Map::new();
    after_opt_out.insert("id".into(), Value::String("*/post_opt_out_key".into()));
    after_opt_out.insert("owner_actor".into(), Value::String(ACTOR.into()));
    after_opt_out.insert("device".into(), Value::String("*".into()));
    after_opt_out.insert("key".into(), Value::String("post_opt_out_key".into()));
    after_opt_out.insert("value".into(), Value::String("never-pull".into()));
    after_opt_out.insert("value_blob".into(), Value::Null);
    after_opt_out.insert("revision".into(), json!(1));
    after_opt_out.insert("updated_by_client".into(), Value::String("desk-a.1".into()));
    after_opt_out.insert("updated_at_ms".into(), json!(999));
    hub.put(VALUES, after_opt_out);
    sync_all_b();
    let pulled_after_opt_out = link_b
        .source
        .replica
        .query(
            "SELECT id FROM settings_values WHERE id = ?1",
            &[json!("*/post_opt_out_key")],
        )
        .expect("query after opt-out");
    assert!(
        pulled_after_opt_out.is_empty(),
        "opted-out replica must NOT pull new settings_values rows"
    );
    let bound_after_opt_out = call(&channel_b, "account_settings_bound_device", json!({}))
        .await
        .expect("bound_device after opt-out");
    assert!(
        bound_after_opt_out.is_null(),
        "opted-out unsynced device must report null bound device"
    );

    drop(channel_b);
    drop(headless_b.stop().await);
}

/// Story S2 lock seam test: plain unprotected dirs always return `true`, and
/// when `may_work_now(data_dir)` is `false` (shut/locked), BOTH
/// `account_settings_preview` and `account_settings_preview_opt_in` fail closed
/// with `locked_sentence()`, mutating nothing.
#[tokio::test]
async fn s2_lock_gate_refuses_preview_and_opt_in_fail_closed() {
    let hub = Hub::checking_settings();
    let dir_b = private_dir();
    assert!(
        crate::state::may_work_now(dir_b.path()),
        "plain unprotected data directory must always return may_work_now == true"
    );

    let (headless_b, _hq_b, _opened_b) =
        start_keeperd_for_alpha(dir_b.path(), hub.clone(), &[]).await;
    let channel_b = attach(&headless_b, report()).await;

    {
        let _shut = crate::state::test_shut::shut(dir_b.path());
        assert!(!crate::state::may_work_now(dir_b.path()));

        let preview_err = call(&channel_b, "account_settings_preview", json!({}))
            .await
            .expect_err("locked preview must fail closed");
        assert_eq!(preview_err["reason"], "locked");
        assert_eq!(preview_err["detail"], crate::state::locked_sentence());

        let opt_in_err = call(
            &channel_b,
            "account_settings_preview_opt_in",
            json!({"enabled": true}),
        )
        .await
        .expect_err("locked opt-in must fail closed");
        assert_eq!(opt_in_err["reason"], "locked");
        assert_eq!(opt_in_err["detail"], crate::state::locked_sentence());
        assert!(
            !headless_b.store().account_settings_preview_opted_in(),
            "locked opt-in must not mutate wire/state.db"
        );

        let bound_err = call(&channel_b, "account_settings_bound_device", json!({}))
            .await
            .expect_err("locked bound_device must fail closed");
        assert_eq!(bound_err["reason"], "locked");
        assert_eq!(bound_err["detail"], crate::state::locked_sentence());

        let arrivals_err = call(
            &channel_b,
            "arrivals_read",
            json!({"device": DEVICE_B_ID, "recordings": false, "folders": []}),
        )
        .await
        .expect_err("locked arrivals_read must fail closed");
        assert_eq!(arrivals_err["reason"], "locked");
        assert_eq!(arrivals_err["detail"], crate::state::locked_sentence());
    }

    assert!(crate::state::may_work_now(dir_b.path()));
    call(&channel_b, "account_settings_preview", json!({}))
        .await
        .expect("unlocked preview succeeds again");

    drop(channel_b);
    drop(headless_b.stop().await);
}

/// Story S2 security boundary test: `wire.sock` (CLI/MCP doors) MUST NEVER
/// expose `account_settings_preview` or `account_settings_preview_opt_in` —
/// every attempt answers `NOT_FOUND` (`unknown_operation`), byte-identical to
/// an unknown id.
#[tokio::test]
async fn s2_wire_socket_refuses_preview_and_opt_in_with_not_found() {
    use keeper_runtime_api::{Door, ErrorCode};

    let hub = Hub::checking_settings();
    let dir_b = private_dir();
    let (headless_b, _hq_b, _opened_b) = start_keeperd_for_alpha(dir_b.path(), hub, &[]).await;
    let wire = headless_b.wire();

    for door in [Door::Cli, Door::Mcp] {
        for (op, input) in [
            (
                "window.call",
                json!({"command": "account_settings_preview", "args": {}}),
            ),
            (
                "window.call",
                json!({"command": "account_settings_preview_opt_in", "args": {"enabled": true}}),
            ),
            (
                "window.call",
                json!({"command": "account_settings_bound_device", "args": {}}),
            ),
            ("account_settings_preview", json!({})),
            ("account_settings_preview_opt_in", json!({"enabled": true})),
            ("account_settings_bound_device", json!({})),
        ] {
            let err = wire
                .call(door, "call-s2-wire-check", op, input)
                .await
                .expect_err("wire.sock must refuse preview and opt-in");
            assert_eq!(
                err.code,
                ErrorCode::NotFound,
                "{op} over {door:?} must return NOT_FOUND"
            );
            assert_eq!(err.reason, "unknown_operation");
        }
    }

    drop(headless_b.stop().await);
}

/// Direct read-only proof for `settings_preview::preview_live` (without
/// spawning `drive_settings::follow`): never creates `settings-device-id`,
/// never stages SQLite copies, and refuses a symlinked `settings-device-id`
/// fail-closed.
#[tokio::test]
async fn s2_preview_live_never_creates_device_id_and_refuses_symlinked_identity() {
    let hub = Hub::checking_settings();
    let dir = private_dir();
    let (opener, _opened) = FaithfulHubOpener::new(hub, "dev1");
    let hq = holding_opened(
        (TEST_SERVER, "keeper-test"),
        dir.path(),
        DOMAIN,
        |_| (),
        Discovers::opening(ACTOR, "dev1", DOMAIN),
        Arc::new(opener),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    let lock = DataLock::acquire(dir.path(), "preview_live unit test").expect("lock");
    let store = StateStore::open(&lock).expect("state store");

    let id_path = dir.path().join(keeper_settings::identity::IDENTITY_FILE);
    assert!(!id_path.exists());
    let ans = crate::window::settings_preview::preview_live(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
        None,
    )
    .expect("read-only preview succeeds without identity file");
    assert!(!ans.opted_in);
    assert!(
        !id_path.exists(),
        "preview_live must NEVER create settings-device-id on disk"
    );
    assert!(
        !dir.path().join(".settings-preview-staging").exists(),
        "preview_live must NEVER create a staging directory"
    );

    #[cfg(unix)]
    {
        let outside = private_dir();
        let decoy = outside.path().join("decoy-id");
        std::fs::write(&decoy, "01DECOY0000000000000000000").expect("seed decoy");
        std::os::unix::fs::symlink(&decoy, &id_path).expect("symlink settings-device-id");
        let err = crate::window::settings_preview::preview_live(
            &hq,
            &store,
            dir.path(),
            crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
            None,
        )
        .expect_err("symlinked settings-device-id must be refused fail-closed");
        assert!(
            err.contains("symbolic link"),
            "expected symlink refusal, got: {err}"
        );
        // Opt-in MUST also refuse a symlinked identity file before persisting opt-in.
        let opt_err = crate::window::settings_preview::set_opt_in(
            &hq,
            &store,
            dir.path(),
            crate::window::settings_preview::OptInAsk {
                enabled: true,
                machine: None,
                subject: None,
            },
            100,
            None,
        )
        .expect_err("symlinked settings-device-id must fail opt-in");
        assert!(
            opt_err.contains("symbolic link"),
            "expected symlink refusal on opt-in, got: {opt_err}"
        );
        assert!(
            !store.account_settings_preview_opted_in(),
            "refused opt-in must not persist opt-in flag"
        );
        std::fs::remove_file(&id_path).expect("cleanup symlink");
    }

    hq.shutdown().await;
}

/// Finding #4 + Round 4 #6 regression for `wire/state.db`: explicitly enables
/// and verifies WAL mode on `wire/state.db`, proves reading a checkpointed WAL
/// `wire/state.db` in a writable directory creates ZERO `-wal` or `-shm`
/// sidecars and leaves bytes and mtime untouched, AND proves an existing `-shm`
/// without `-wal` NEVER creates a `-wal` file.
#[test]
fn s2_state_read_setting_readonly_creates_zero_wal_sidecars() {
    let dir = private_dir();
    {
        let lock = DataLock::acquire(dir.path(), "seed state.db").expect("lock");
        let store = StateStore::open(&lock).expect("open state.db");
        store
            .set_account_settings_preview_opt_in(false, None)
            .expect("write opt-out");
    }
    let db_path = dir.path().join(crate::state::STATE_DB);
    // Explicitly enforce and verify WAL journal mode + clean checkpoint.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open state.db");
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("read journal_mode");
        if !mode.eq_ignore_ascii_case("wal") {
            let switched: String = conn
                .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                .expect("switch to WAL");
            assert!(switched.eq_ignore_ascii_case("wal"));
        }
        let _: (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .expect("checkpoint");
    }
    let wire_dir = dir.path().join("wire");
    let list_dir = |p: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(p)
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let entries_before = list_dir(&wire_dir);
    assert!(
        entries_before
            .iter()
            .all(|name| !name.ends_with("-wal") && !name.ends_with("-shm")),
        "expected cleanly checkpointed WAL wire/state.db without sidecars, got {entries_before:?}"
    );
    let bytes_before = std::fs::read(&db_path).expect("bytes before");
    let mtime_before = std::fs::metadata(&db_path)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    let val = crate::state::read_setting_readonly(
        dir.path(),
        crate::state::ACCOUNT_SETTINGS_PREVIEW_OPT_IN,
    )
    .expect("readonly read");
    assert_eq!(val.as_deref(), Some("0"));
    assert_eq!(
        list_dir(&wire_dir),
        entries_before,
        "state::read_setting_readonly must create ZERO -wal/-shm sidecars"
    );
    assert_eq!(
        std::fs::read(&db_path).expect("bytes after"),
        bytes_before,
        "wire/state.db bytes must remain untouched"
    );
    assert_eq!(
        std::fs::metadata(&db_path)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before,
        "wire/state.db mtime must remain untouched"
    );

    // Existing `-shm` with absent `-wal` must NEVER cause SQLite to create `-wal`!
    let mut shm_name = db_path.as_os_str().to_os_string();
    shm_name.push("-shm");
    let shm_path = std::path::PathBuf::from(shm_name);
    std::fs::write(&shm_path, []).expect("plant shm without wal");
    let entries_with_shm = list_dir(&wire_dir);
    let val2 = crate::state::read_setting_readonly(
        dir.path(),
        crate::state::ACCOUNT_SETTINGS_PREVIEW_OPT_IN,
    )
    .expect("readonly read with shm and no wal");
    assert_eq!(val2.as_deref(), Some("0"));
    assert_eq!(
        list_dir(&wire_dir),
        entries_with_shm,
        "existing state.db-shm without -wal must NEVER create state.db-wal"
    );
}

/// Finding #6 regression: forgetting preview state clears opt-in, machine
/// fingerprint, and bound device ID in `wire/state.db` and releases the
/// `settings_owner` subscription.
#[tokio::test]
async fn s2_forget_preview_state_clears_authoritative_opt_in_binding_and_fingerprint() {
    let hub = Hub::checking_settings();
    let dir = private_dir();
    let (opener, opened) = FaithfulHubOpener::new(hub, "dev1");
    let hq = holding_opened(
        (TEST_SERVER, "keeper-test"),
        dir.path(),
        DOMAIN,
        |_| (),
        Discovers::opening(ACTOR, "dev1", DOMAIN),
        Arc::new(opener),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while hq.domain_link(DOMAIN).is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Hq did not link personal domain {DOMAIN}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let lock = DataLock::acquire(dir.path(), "forget preview test").expect("lock");
    let store = StateStore::open(&lock).expect("state store");
    let fp = "c".repeat(64);
    crate::window::settings_preview::set_opt_in(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: Some(fp),
            subject: None,
        },
        100,
        None,
    )
    .expect("opt-in");
    for rep in opened
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        rep.sync_now();
    }
    let bound =
        crate::window::settings_preview::try_opt_in_bind(&hq, &store, dir.path(), 101, true, None)
            .expect("bind");
    assert!(matches!(
        bound,
        keeper_settings::live_preview::OptInBindStatus::Bound { .. }
    ));
    assert!(store.account_settings_preview_opted_in());
    assert!(store
        .try_account_settings_preview_machine()
        .expect("read machine")
        .is_some());
    assert!(store
        .try_account_settings_bound_device_id()
        .expect("read bound")
        .is_some());

    crate::window::settings_preview::forget_preview_state(&hq, &store, dir.path(), false)
        .expect("forget clears state");
    assert_eq!(
        store
            .try_account_settings_preview_opt_in_raw()
            .expect("read opt_in after forget")
            .as_deref(),
        Some("unset")
    );
    assert_eq!(
        store
            .try_account_settings_preview_machine()
            .expect("read machine after forget"),
        None
    );
    assert_eq!(
        store
            .try_account_settings_bound_device_id()
            .expect("read bound after forget"),
        None
    );
    assert!(!store.account_settings_preview_opted_in());
    let link = hq.domain_link(DOMAIN).expect("link");
    assert!(
        link.source
            .replica
            .granted(keeper_settings::records::VALUES, "settings_owner")
            .expect("granted")
            .is_empty(),
        "forget_preview_state must release settings_owner subscription"
    );

    hq.shutdown().await;
}

/// Round 6 & Round 7 (P0 #1, #2, #4): consenting principal hash durably binds
/// Story S2 consent to the signed-in person. Even if a hard crash leaves
/// Person A's `opt_in = "1"`, `bound_device_id`, `machine`, AND a live granted
/// `settings_owner` replica with Person A's `settings_values` rows on disk:
/// - Under Person B: `try_opt_in_bind` returns `NotOptedIn`, `bound_device_id`
///   returns `None`, `preview_live` returns a strictly local-only report
///   (`UnknownNotSynced`, zero remote records, no `Bound` status, and never
///   Person A's bound device ID).
/// - Accountless consent (`subject = None`) becomes ineligible once an account
///   is configured (`SignedOut` or `SignedIn(_)`), and `set_opt_in` refuses
///   `subject: None` whenever an account is configured.
#[tokio::test]
async fn s2_subject_mismatch_disqualifies_consent_binding_and_opt_in_in_daemon() {
    use crate::daemon_hq::AccountPrincipalState;

    let subject_a = crate::state::preview_subject_hash("https://id.example", "alice");
    let subject_b = crate::state::preview_subject_hash("https://id.example", "bob");
    let hub = Hub::new();
    let dir = private_dir();
    let (opener, opened) = FaithfulHubOpener::new(hub.clone(), "dev1");
    let hq = crate::test_support::holding_opened_with_subject(
        (TEST_SERVER, "keeper-test"),
        dir.path(),
        DOMAIN,
        |_| (),
        Discovers::opening(ACTOR, "dev1", DOMAIN),
        Arc::new(opener),
        Arc::new(keeper_hq_client::signin::NoAccount),
        Some(&subject_a),
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while hq.domain_link(DOMAIN).is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Hq did not link personal domain {DOMAIN}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let lock = DataLock::acquire(dir.path(), "subject mismatch test").expect("lock");
    let store = StateStore::open(&lock).expect("state store");

    let current = Arc::new(std::sync::Mutex::new(AccountPrincipalState::SignedIn(
        subject_a.clone(),
    )));
    let reader: crate::daemon_hq::SubjectReader = {
        let current = Arc::clone(&current);
        Arc::new(move || {
            Ok(current
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone())
        })
    };

    // Person A opts in and binds cleanly, and has a synced remote setting row
    // in the granted personal domain replica.
    crate::window::settings_preview::set_opt_in(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: Some("a".repeat(64)),
            subject: Some(subject_a.clone()),
        },
        100,
        Some(&reader),
    )
    .expect("Person A opt-in");
    for rep in opened
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        rep.sync_now();
    }
    let bound = crate::window::settings_preview::try_opt_in_bind(
        &hq,
        &store,
        dir.path(),
        101,
        true,
        Some(&reader),
    )
    .expect("Person A bind");
    let person_a_device_id = match bound {
        keeper_settings::live_preview::OptInBindStatus::Bound { device_id, .. } => device_id,
        other => panic!("expected Person A Bound, got {other:?}"),
    };
    {
        let mut row = serde_json::Map::new();
        row.insert("id".into(), Value::String("*/ui.start_view".into()));
        row.insert("owner_actor".into(), Value::String(ACTOR.into()));
        row.insert("device".into(), Value::String("*".into()));
        row.insert("key".into(), Value::String("ui.start_view".into()));
        row.insert("value".into(), Value::String("chat".into()));
        row.insert("value_blob".into(), Value::Null);
        row.insert("revision".into(), json!(1));
        row.insert("updated_by_client".into(), Value::String("dev1".into()));
        row.insert("updated_at_ms".into(), json!(102));
        hub.put(VALUES, row);
        // Also seed `files_head` on Person A's personal domain so we can prove
        // local-only disqualified preview NEVER enriches local vault IDs using
        // Person A's replica drive catalog (Round 10, P0 #2).
        let mut fhead = serde_json::Map::new();
        fhead.insert("id".into(), Value::String(DOMAIN.into()));
        fhead.insert("domain".into(), Value::String(DOMAIN.into()));
        fhead.insert("seq".into(), Value::String("1".into()));
        fhead.insert("event_id".into(), Value::String("e1".into()));
        fhead.insert("digest".into(), Value::String("d1".into()));
        fhead.insert(
            "drives".into(),
            Value::String("[{\"name\":\"workdrive\",\"root_id\":\"root1\"}]".into()),
        );
        fhead.insert("author_actor".into(), Value::String(ACTOR.into()));
        fhead.insert("author_client".into(), Value::String("dev1".into()));
        hub.put("files_head", fhead);
    }
    for rep in opened
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        rep.sync_now();
    }
    let workdrive_ref = keeper_files_api::roles::FilesRef::new(TEST_SERVER, DOMAIN, "workdrive");
    let workdrive_id = workdrive_ref.drive_id();
    let mut ask_a = crate::window::settings_preview::AccountSettingsPreviewAsk::default();
    ask_a
        .local
        .keeper_settings
        .insert("notes.active_vault".to_owned(), workdrive_id.clone());
    ask_a.local.catalog = Some(crate::window::settings_preview::LiveCatalogInputs::default());
    ask_a.redaction = keeper_settings::policy::RedactionMode::OwnerScreen;
    let preview_a = crate::window::settings_preview::preview_live(
        &hq,
        &store,
        dir.path(),
        ask_a,
        Some(&reader),
    )
    .expect("preview_live under Person A");
    assert!(preview_a.opted_in);
    assert!(matches!(
        preview_a.report.account_state,
        keeper_settings::policy::AccountState::Synced
    ));
    assert!(
        preview_a
            .report
            .entries
            .iter()
            .any(|e| e.key == "ui.start_view" && e.value_on_account == "chat"),
        "Person A preview should include Person A's synced remote row, got {:?}",
        preview_a.report.entries
    );
    let vault_a = preview_a
        .report
        .entries
        .iter()
        .find(|e| e.key == "notes.active_vault")
        .expect("positive control: notes.active_vault entry present under Person A");
    assert!(
        vault_a.value_here.contains("workdrive")
            && vault_a.value_here.contains(TEST_SERVER)
            && vault_a.value_here.contains(DOMAIN),
        "positive control: opted-in Person A OwnerScreen preview resolves workdrive from files_head, got: {vault_a:?}"
    );

    // Simulate a hard crash after Person B's session replaced Person A's in
    // the keychain while `wire/state.db` and the granted replica still hold
    // Person A's opt-in, binding, and remote settings_values rows.
    *current.lock().unwrap_or_else(PoisonError::into_inner) =
        AccountPrincipalState::SignedIn(subject_b.clone());

    assert_eq!(
        crate::window::settings_preview::try_opt_in_bind(
            &hq,
            &store,
            dir.path(),
            103,
            true,
            Some(&reader),
        )
        .expect("try_opt_in_bind under Person B"),
        keeper_settings::live_preview::OptInBindStatus::NotOptedIn,
        "mismatched subject must disqualify consent in try_opt_in_bind"
    );
    assert_eq!(
        crate::window::settings_preview::bound_device_id(&hq, &store, dir.path(), Some(&reader))
            .expect("bound_device_id under Person B"),
        None,
        "mismatched subject must never return Person A's bound device ID"
    );
    let mut ask_b = crate::window::settings_preview::AccountSettingsPreviewAsk::default();
    ask_b.local.device_id = Some("01JSTALEWINDOWID0000000000".to_owned());
    ask_b
        .local
        .keeper_settings
        .insert("notes.active_vault".to_owned(), workdrive_id);
    ask_b.local.catalog = Some(crate::window::settings_preview::LiveCatalogInputs::default());
    ask_b.redaction = keeper_settings::policy::RedactionMode::OwnerScreen;
    let preview = crate::window::settings_preview::preview_live(
        &hq,
        &store,
        dir.path(),
        ask_b,
        Some(&reader),
    )
    .expect("preview_live under Person B");
    assert!(
        !preview.opted_in,
        "mismatched subject must report opted_in = false in preview_live"
    );
    assert_eq!(
        preview.bound_device_id, None,
        "mismatched subject must report bound_device_id = None in preview_live"
    );
    assert!(
        matches!(
            preview.report.account_state,
            keeper_settings::policy::AccountState::UnknownNotSynced(_)
        ),
        "disqualified preview must be local-only UnknownNotSynced, got {:?}",
        preview.report.account_state
    );
    assert_eq!(
        preview.report.device_binding,
        keeper_settings::policy::DeviceBindingStatus::Unknown,
        "disqualified preview must report Unknown device binding, never Person A's Bound status"
    );
    assert!(
        preview
            .report
            .entries
            .iter()
            .all(|e| e.key != "ui.start_view" && e.value_on_account == "absent"),
        "disqualified preview must expose ZERO remote account records: {:?}",
        preview.report.entries
    );
    let vault_b = preview
        .report
        .entries
        .iter()
        .find(|e| e.key == "notes.active_vault")
        .expect("notes.active_vault entry present in disqualified local preview");
    assert!(
        !vault_b.value_here.contains("workdrive")
            && !vault_b.value_here.contains(TEST_SERVER)
            && !vault_b.value_here.contains(DOMAIN)
            && !vault_b.value_here.contains("files:"),
        "disqualified OwnerScreen preview must not resolve local vault ID via Person A's files_head, got: {vault_b:?}"
    );
    assert!(
        !preview.table.contains("ui.start_view")
            && !preview.table.contains("chat")
            && !preview.table.contains("workdrive")
            && !preview.table.contains(DOMAIN)
            && !preview.table.contains("files:"),
        "disqualified OwnerScreen preview must not leak Person A's synced records, domain, or drive names: {}",
        preview.table
    );
    assert!(
        preview.report.other_device_records_skipped.is_empty(),
        "disqualified preview must not leak other-device record counts"
    );
    assert_ne!(
        preview.report.device_id.as_deref(),
        Some("01JSTALEWINDOWID0000000000"),
        "disqualified preview must not echo a stale cached window device ID"
    );
    let _ = person_a_device_id;

    // Defense in depth: stale opt-in RPC carrying Person A's subject OR
    // omitting subject while an account is configured MUST be rejected.
    let err = crate::window::settings_preview::set_opt_in(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: Some("a".repeat(64)),
            subject: Some(subject_a),
        },
        104,
        Some(&reader),
    )
    .expect_err("stale opt-in RPC for Person A must be rejected under Person B");
    assert!(
        err.contains("signed-in account changed"),
        "expected account-changed rejection, got: {err}"
    );
    crate::window::settings_preview::set_opt_in(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: None,
            subject: None,
        },
        105,
        Some(&reader),
    )
    .expect_err("subject-less opt-in RPC must be rejected when an account is signed in");

    // Round 8 (P0 #1): Person B submitting fresh opt-in with Person B's own
    // valid subject while Person A's granted replica is still open MUST be
    // refused fail-closed, AND even if `wire/state.db` is forced to Person B's
    // subject, `preview_live` STILL returns a local-only report with ZERO rows
    // from Person A's replica (`"chat"` never leaks!).
    let mismatch_opt_err = crate::window::settings_preview::set_opt_in(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: Some("b".repeat(64)),
            subject: Some(subject_b.clone()),
        },
        106,
        Some(&reader),
    )
    .expect_err("Person B opt-in must be refused while Person A's replica is open");
    assert!(
        mismatch_opt_err.contains("not signed in as the current account"),
        "expected replica-owner mismatch refusal, got: {mismatch_opt_err}"
    );
    store
        .set_account_settings_preview_opt_in_for_subject(
            true,
            Some(&"b".repeat(64)),
            Some(&subject_b),
        )
        .expect("force Person B consent into wire/state.db");
    // Changing principal in wire/state.db MUST also wipe Person A's cached binding.
    assert_eq!(
        store
            .try_account_settings_bound_device_id()
            .expect("bound cleared on principal switch"),
        None
    );
    let preview_b_forced = crate::window::settings_preview::preview_live(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
        Some(&reader),
    )
    .expect("preview_live under Person B with forced consent on Person A's replica");
    assert!(
        !preview_b_forced.opted_in,
        "mismatched replica owner must keep preview disqualified even with matching stored subject"
    );
    assert!(matches!(
        preview_b_forced.report.account_state,
        keeper_settings::policy::AccountState::UnknownNotSynced(_)
    ));
    assert!(
        preview_b_forced
            .report
            .entries
            .iter()
            .all(|e| e.key != "ui.start_view" && e.value_on_account == "absent"),
        "Person A's 'chat' row must NEVER leak into Person B's preview: {:?}",
        preview_b_forced.report.entries
    );

    // Round 11 (Finding #1): even when a window passes an unverified legacy
    // `ask.local.device_id` (e.g. `account.<id>.device_id` left across
    // sign-out or crash) AND a new principal independently opts in before its
    // own replica binding arrives, `preview_live` MUST NEVER select that
    // legacy ID as `report.device_id`.
    let dir_fresh = private_dir();
    let lock_fresh = DataLock::acquire(dir_fresh.path(), "charlie fresh").expect("lock");
    let store_fresh = StateStore::open(&lock_fresh).expect("open fresh store");
    let subject_c = crate::state::preview_subject_hash("https://id.example", "charlie");
    let hub_c = Hub::new();
    let (opener_c, _opened_c) = FaithfulHubOpener::new(hub_c, "devc");
    let hq_fresh = crate::test_support::holding_opened_with_subject(
        (TEST_SERVER, "keeper-test"),
        dir_fresh.path(),
        DOMAIN,
        |_| (),
        Discovers::opening("charlie", "devc", DOMAIN),
        Arc::new(opener_c),
        Arc::new(keeper_hq_client::signin::NoAccount),
        Some(&subject_c),
    )
    .await;
    let reader_c: crate::daemon_hq::SubjectReader = {
        let s = subject_c.clone();
        Arc::new(move || Ok(AccountPrincipalState::SignedIn(s.clone())))
    };
    crate::window::settings_preview::set_opt_in(
        &hq_fresh,
        &store_fresh,
        dir_fresh.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: Some("c".repeat(64)),
            subject: Some(subject_c),
        },
        200,
        Some(&reader_c),
    )
    .expect("Charlie opts in independently before replica binding exists");
    let mut ask_c = crate::window::settings_preview::AccountSettingsPreviewAsk::default();
    ask_c.local.device_id = Some("01JLEGACYALICEDEV000000000".to_owned());
    let preview_c = crate::window::settings_preview::preview_live(
        &hq_fresh,
        &store_fresh,
        dir_fresh.path(),
        ask_c,
        Some(&reader_c),
    )
    .expect("preview_live for Charlie");
    assert!(preview_c.opted_in);
    assert_ne!(
        preview_c.report.device_id.as_deref(),
        Some("01JLEGACYALICEDEV000000000"),
        "preview_live must NEVER adopt an unverified legacy ask.local.device_id across accounts"
    );
    hq_fresh.shutdown().await;

    // Round 8 (P0 #2): submitting `enabled: false` under Person B after
    // Person A's binding MUST clear cached binding and return `bound_device_id: None`.
    store
        .set_account_settings_bound_device_id(&person_a_device_id)
        .expect("re-seed Person A cached binding");
    let opt_out_b = crate::window::settings_preview::set_opt_in(
        &hq,
        &store,
        dir.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: false,
            machine: None,
            subject: None,
        },
        107,
        Some(&reader),
    )
    .expect("opt-out under Person B");
    assert!(!opt_out_b.opted_in);
    assert_eq!(
        opt_out_b.bound_device_id, None,
        "opt-out must NEVER return a disqualified cached binding"
    );
    assert_eq!(
        store
            .try_account_settings_bound_device_id()
            .expect("bound cleared on opt-out"),
        None,
        "opt-out must delete ACCOUNT_SETTINGS_BOUND_DEVICE_ID from wire/state.db"
    );

    // Accountless opt-in on a standalone non-OIDC `Hq` MUST become ineligible
    // the moment an account is configured (SignedOut or SignedIn).
    let dir_standalone = private_dir();
    let (opener_s, _opened_s) = FaithfulHubOpener::new(Hub::new(), "dev1");
    let hq_standalone = holding_opened(
        (TEST_SERVER, "keeper-test"),
        dir_standalone.path(),
        DOMAIN,
        |_| (),
        Discovers::opening(ACTOR, "dev1", DOMAIN),
        Arc::new(opener_s),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    let lock_s = DataLock::acquire(dir_standalone.path(), "standalone test").expect("lock");
    let store_s = StateStore::open(&lock_s).expect("state store");
    *current.lock().unwrap_or_else(PoisonError::into_inner) =
        AccountPrincipalState::NoAccountConfigured;
    crate::window::settings_preview::set_opt_in(
        &hq_standalone,
        &store_s,
        dir_standalone.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: None,
            subject: None,
        },
        108,
        Some(&reader),
    )
    .expect("accountless opt-in allowed when no account configured");
    assert!(
        crate::window::settings_preview::preview_live(
            &hq_standalone,
            &store_s,
            dir_standalone.path(),
            crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
            Some(&reader),
        )
        .expect("preview while no account configured")
        .opted_in
    );
    for configured_state in [
        AccountPrincipalState::SignedOut,
        AccountPrincipalState::SignedIn(subject_b),
    ] {
        *current.lock().unwrap_or_else(PoisonError::into_inner) = configured_state;
        assert_eq!(
            crate::window::settings_preview::try_opt_in_bind(
                &hq_standalone,
                &store_s,
                dir_standalone.path(),
                109,
                true,
                Some(&reader),
            )
            .expect("accountless opt-in under configured account"),
            keeper_settings::live_preview::OptInBindStatus::NotOptedIn,
            "accountless opt-in must become ineligible once an account is configured"
        );
        assert!(
            !crate::window::settings_preview::preview_live(
                &hq_standalone,
                &store_s,
                dir_standalone.path(),
                crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
                Some(&reader),
            )
            .expect("preview under configured account")
            .opted_in
        );
    }

    // SignedOut must also reject opt-in RPCs.
    *current.lock().unwrap_or_else(PoisonError::into_inner) = AccountPrincipalState::SignedOut;
    crate::window::settings_preview::set_opt_in(
        &hq_standalone,
        &store_s,
        dir_standalone.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: None,
            subject: None,
        },
        110,
        Some(&reader),
    )
    .expect_err("signed-out account must reject opt-in");

    hq_standalone.shutdown().await;
    hq.shutdown().await;
}

/// Round 7 & Round 8 (P0 #3, P0 #4, P1 #6):
/// - Real `window.call("account_settings_preview_forget")` MUST keep
///   `opt_in_gate` held across BOTH epoch increments so a concurrent waiter
///   acquiring `opt_in_gate` immediately observes `epoch >= before + 2` (and
///   a queued `account_settings_preview_opt_in` is refused with zero restored
///   consent).
/// - Real `window.call("arrivals_read")` and `window.call("arrivals_say")`
///   MUST refuse requests whose device ID is not currently authorized under
///   principal-scoped effective consent.
#[tokio::test]
async fn s2_daemon_queued_opt_in_is_rejected_after_server_forget() {
    let hub = Hub::new();
    let dir = private_dir();
    let (headless, hq, _opened) = start_keeperd_for_alpha(dir.path(), hub, &[]).await;
    let channel = Arc::new(attach(&headless, report()).await);
    let host = Arc::clone(headless.window_host());

    // Part 1 (P0 #3): run the REAL `account_settings_preview_forget` RPC and
    // verify `opt_in_gate` is held until AFTER the second epoch bump.
    let epoch_before = host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst);
    let forget_call = call(&channel, "account_settings_preview_forget", json!({}));
    forget_call
        .await
        .expect("real account_settings_preview_forget succeeds");
    let epoch_after = host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        epoch_after,
        epoch_before + 2,
        "account_settings_preview_forget must bump opt_in_epoch twice"
    );

    // Concurrency proof over the real `account_settings_preview_forget` RPC:
    // hold `opt_in_gate` briefly so `forget` starts waiting, queue a second
    // `opt_in_gate` lock behind it, and verify the moment `forget` drops
    // `opt_in_gate` the epoch is ALREADY `epoch_after + 2` (never intermediate
    // `+ 1`!).
    let start_gate = Arc::clone(&host.opt_in_gate).lock_owned().await;
    let ch_forget = Arc::clone(&channel);
    let ch_opt_in = Arc::clone(&channel);
    let forget_task = tokio::spawn(async move {
        call(&ch_forget, "account_settings_preview_forget", json!({})).await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    let queued_opt_in = tokio::spawn(async move {
        call(
            &ch_opt_in,
            "account_settings_preview_opt_in",
            json!({ "enabled": true }),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !forget_task.is_finished() && !queued_opt_in.is_finished(),
        "both real forget and queued opt-in must wait behind opt_in_gate"
    );
    let host_check = Arc::clone(&host);
    let gate_observer = tokio::spawn(async move {
        let _g = host_check.opt_in_gate.lock().await;
        host_check
            .opt_in_epoch
            .load(std::sync::atomic::Ordering::SeqCst)
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(start_gate);

    forget_task
        .await
        .expect("join real forget")
        .expect("real forget succeeds");
    let observed_after_gate = gate_observer.await.expect("join observer");
    assert_eq!(
        observed_after_gate,
        epoch_after + 2,
        "opt_in_gate must NEVER drop before the final opt_in_epoch increment"
    );
    let err = queued_opt_in
        .await
        .expect("join queued opt-in")
        .expect_err("queued opt-in must be refused after real account_settings_preview_forget");
    let detail = err["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("server or account state changed"),
        "unexpected refusal detail: {err}"
    );
    assert!(
        !headless.store().account_settings_preview_opted_in(),
        "rejected queued opt-in must not restore consent"
    );
    assert_eq!(
        headless
            .store()
            .try_account_settings_preview_opt_in_raw()
            .expect("read opt_in")
            .as_deref(),
        Some("unset")
    );

    // Part 2 (P1 #6): daemon `arrivals_read` and `arrivals_say` MUST refuse
    // work when effective consent / bound device does not authorize `device`.
    let read_err = call(
        &channel,
        "arrivals_read",
        json!({"device": "01JSTALEDEV000000000000000", "recordings": false, "folders": []}),
    )
    .await
    .expect_err("arrivals_read must refuse unauthorized device");
    assert!(
        read_err["detail"]
            .as_str()
            .unwrap_or("")
            .contains("which of your devices transcribes"),
        "expected the refusal of a device without a record, got: {read_err}"
    );
    let say_err = call(
        &channel,
        "arrivals_say",
        json!({"device": "01JSTALEDEV000000000000000", "drive": "d1", "transcribes": true}),
    )
    .await
    .expect_err("arrivals_say must refuse unauthorized device");
    assert!(
        say_err["detail"]
            .as_str()
            .unwrap_or("")
            .contains("which of your devices transcribes"),
        "expected the refusal of a device without a record, got: {say_err}"
    );

    drop(headless.stop().await);
    hq.shutdown().await;
}

/// The window has `keeperd` drop somebody else's consent when a person signs in. Their own
/// stays, also when it cannot be read: a refusal says so, and nothing is dropped by it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signing_in_again_never_takes_the_persons_own_consent() {
    let dir = private_dir();
    let (headless, hq, _opened) =
        start_keeperd_for_alpha(dir.path(), Hub::checking_settings(), &[]).await;
    let channel = attach(&headless, report()).await;
    let ana = crate::state::preview_subject_hash("https://id.example", "ana");
    let bob = crate::state::preview_subject_hash("https://id.example", "bob");
    let consents = || {
        let store = headless.store();
        store
            .set_account_settings_preview_opt_in_for_subject(true, None, Some(&ana))
            .expect("consent");
    };
    let raw = || headless.store().account_settings_preview_opt_in_raw();
    let signs_in = |who: &str| {
        call(
            &channel,
            "account_settings_preview_forget",
            json!({ "unless": who }),
        )
    };

    consents();
    signs_in(&ana).await.expect("ana signs in again");
    assert_eq!(raw().as_deref(), Some("1"), "their own consent stays");

    // `wire/state.db` cannot be read just then.
    let shut = crate::state::test_shut::shut(dir.path());
    signs_in(&ana).await.expect_err("said, not guessed");
    drop(shut);
    assert_eq!(raw().as_deref(), Some("1"), "and it still stays");

    // Somebody else's sign-in drops the consent, and forgets nobody: the drives this device
    // transcribes for ana wait on that list.
    let place = Some(crate::arrivals_here::Place::On);
    let list = crate::arrivals_here::ArrivalsHere::default().after(
        &ana,
        ACTOR,
        "files:https://hq.example/alpha/notes",
        place,
    );
    let kept = Ok(crate::arrivals_here::Kept::List(list.clone()));
    let store = headless.store();
    store.set_arrivals_here(&list).expect("a list");
    signs_in(&bob).await.expect("bob signs in");
    assert_eq!(raw().as_deref(), Some("unset"));
    assert_eq!(store.arrivals_here(), kept);
    let nobody = json!({
        "command": "account_settings_preview_forget",
        "args": { "unless": "not a hash" },
    });
    let refused = channel.call("window.call", nobody).await;
    let refused = refused.expect_err("no such person").code;
    assert_eq!(refused, keeper_runtime_api::ErrorCode::InvalidArgument);
    drop(channel);
    drop(headless.stop().await);
    hq.shutdown().await;
}

/// Round 9 (P0 #1, P0 #2, P1 #5):
/// 1. Legacy OIDC pairing (`bound = Some(_)`, `subject_hash = None` ->
///    `PairingOwnership::UnverifiedOidc`) MUST be refused under
///    `NoAccountConfigured` (never accepted as accountless), AND manual QR
///    accountless consent binds strictly to `(server, actor_id)` so replacing
///    the actor invalidates old consent automatically.
/// 2. `preview_live` MUST discard a stale snapshot when principal/consent
///    changes mid-preview.
/// 3. Locked `account_settings_preview_opt_in` with a supplied `subject` on an
///    upgraded legacy OIDC pairing MUST fail closed BEFORE calling
///    `verify_pairing_subject()`, making 0 `attest` requests and 0 keychain
///    writes.
#[tokio::test]
async fn s2_round9_legacy_oidc_manual_binding_stale_preview_and_locked_attest_guard() {
    use crate::daemon_hq::AccountPrincipalState;

    let subject_a = crate::state::preview_subject_hash("https://id.example", "alice");
    let subject_b = crate::state::preview_subject_hash("https://id.example", "bob");

    // 1a. Legacy OIDC pairing (`bound = true, subject_hash = None`) is
    //     classified as `UnverifiedOidc` and NEVER accepted as accountless.
    let hub_legacy = Hub::new();
    let dir_legacy = private_dir();
    let (opener_l, opened_l) = FaithfulHubOpener::new(hub_legacy.clone(), "dev1");
    let routes_l = Discovers::opening(ACTOR, "dev1", DOMAIN);
    let (hq_legacy, writes_legacy) = crate::test_support::holding_opened_with_pairing_actor(
        (TEST_SERVER, "keeper-test"),
        dir_legacy.path(),
        DOMAIN,
        ACTOR,
        |_| (),
        Arc::clone(&routes_l) as Arc<dyn keeper_hq_client::routes::Routes>,
        Arc::new(opener_l),
        Arc::new(crate::test_support::SignedIn),
        true,
        None,
    )
    .await;
    assert_eq!(
        hq_legacy.pairing_ownership(),
        keeper_hq_client::PairingOwnership::UnverifiedOidc
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while hq_legacy.domain_link(DOMAIN).is_none() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let lock_l = DataLock::acquire(dir_legacy.path(), "legacy oidc test").expect("lock");
    let store_l = StateStore::open(&lock_l).expect("state store");
    let no_account: crate::daemon_hq::SubjectReader =
        Arc::new(|| Ok(AccountPrincipalState::NoAccountConfigured));

    // Seed a remote row into the legacy OIDC replica to prove it never leaks.
    {
        let link = hq_legacy.domain_link(DOMAIN).expect("link");
        link.source
            .replica
            .subscribe(keeper_ports::Unit::of("settings_owner", ACTOR))
            .expect("subscribe for test");
        let mut row = serde_json::Map::new();
        row.insert("id".into(), Value::String("*/ui.start_view".into()));
        row.insert("owner_actor".into(), Value::String(ACTOR.into()));
        row.insert("device".into(), Value::String("*".into()));
        row.insert("key".into(), Value::String("ui.start_view".into()));
        row.insert("value".into(), Value::String("chat".into()));
        row.insert("value_blob".into(), Value::Null);
        row.insert("revision".into(), json!(1));
        row.insert("updated_by_client".into(), Value::String("dev1".into()));
        row.insert("updated_at_ms".into(), json!(10));
        hub_legacy.put(VALUES, row);
        for rep in opened_l
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            rep.sync_now();
        }
    }

    let legacy_err = crate::window::settings_preview::set_opt_in(
        &hq_legacy,
        &store_l,
        dir_legacy.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: None,
            subject: None,
        },
        100,
        Some(&no_account),
    )
    .expect_err("legacy OIDC pairing must be refused under NoAccountConfigured");
    assert!(
        legacy_err.contains("paired to an account"),
        "unexpected refusal: {legacy_err}"
    );
    // Even if accountless opt-in was forced into wire/state.db, preview_live
    // MUST stay strictly local-only and expose ZERO rows from legacy OIDC replica.
    store_l
        .set_account_settings_preview_opt_in_for_subject(true, None, None)
        .expect("force accountless opt-in");
    let legacy_preview = crate::window::settings_preview::preview_live(
        &hq_legacy,
        &store_l,
        dir_legacy.path(),
        crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
        Some(&no_account),
    )
    .expect("preview on legacy OIDC");
    assert!(!legacy_preview.opted_in);
    assert!(legacy_preview
        .report
        .entries
        .iter()
        .all(|e| e.key != "ui.start_view"));
    assert_eq!(
        crate::window::settings_preview::bound_device_id(
            &hq_legacy,
            &store_l,
            dir_legacy.path(),
            Some(&no_account),
        )
        .expect("bound"),
        None
    );

    // 1b. Manual QR pairing binds accountless consent to `(server, actor_id)`;
    //     replacing the actor invalidates old accountless consent immediately.
    let dir_m = private_dir();
    let (opener_m1, _opened_m1) = FaithfulHubOpener::new(Hub::new(), "dev1");
    let (hq_m1, _) = crate::test_support::holding_opened_with_pairing_actor(
        (TEST_SERVER, "keeper-test"),
        dir_m.path(),
        DOMAIN,
        "ana",
        |_| (),
        Discovers::opening("ana", "dev1", DOMAIN),
        Arc::new(opener_m1),
        Arc::new(keeper_hq_client::signin::NoAccount),
        false,
        None,
    )
    .await;
    assert_eq!(
        hq_m1.pairing_ownership(),
        keeper_hq_client::PairingOwnership::Manual {
            server: TEST_SERVER.to_owned(),
            actor_id: "ana".to_owned(),
        }
    );
    let lock_m = DataLock::acquire(dir_m.path(), "manual actor binding test").expect("lock");
    let store_m = StateStore::open(&lock_m).expect("store");
    crate::window::settings_preview::set_opt_in(
        &hq_m1,
        &store_m,
        dir_m.path(),
        crate::window::settings_preview::OptInAsk {
            enabled: true,
            machine: None,
            subject: None,
        },
        110,
        Some(&no_account),
    )
    .expect("manual opt-in for ana");
    let expected_ana_hash =
        keeper_core::org_account::session::preview_manual_subject_hash(TEST_SERVER, "ana");
    assert_eq!(
        store_m
            .try_account_settings_preview_subject()
            .expect("read stored manual hash")
            .as_deref(),
        Some(expected_ana_hash.as_str()),
        "manual opt-in must bind consent to (server, actor_id)"
    );
    assert!(
        crate::window::settings_preview::preview_live(
            &hq_m1,
            &store_m,
            dir_m.path(),
            crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
            Some(&no_account),
        )
        .expect("preview for ana")
        .opted_in
    );

    // Replace manual pairing with actor `bob` on the same server -> old
    // accountless consent for `ana` is immediately disqualified!
    let dir_m2 = private_dir();
    let (opener_m2, _opened_m2) = FaithfulHubOpener::new(Hub::new(), "dev1");
    let (hq_m2, _) = crate::test_support::holding_opened_with_pairing_actor(
        (TEST_SERVER, "keeper-test"),
        dir_m2.path(),
        DOMAIN,
        "bob",
        |_| (),
        Discovers::opening("bob", "dev1", DOMAIN),
        Arc::new(opener_m2),
        Arc::new(keeper_hq_client::signin::NoAccount),
        false,
        None,
    )
    .await;
    assert!(
        !crate::window::settings_preview::preview_live(
            &hq_m2,
            &store_m,
            dir_m.path(),
            crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
            Some(&no_account),
        )
        .expect("preview after manual actor replacement")
        .opted_in,
        "manual consent bound to ana must be disqualified once paired as bob"
    );

    // 2. Stale mid-preview snapshot discard (P0 #2): a `subject_reader` that
    //    switches from Person A to Person B between initial admission and
    //    pre-return revalidation causes `preview_live` to discard the report.
    let dir_s = private_dir();
    let (opener_s, _opened_s) = FaithfulHubOpener::new(Hub::new(), "dev1");
    let hq_s = crate::test_support::holding_opened_with_subject(
        (TEST_SERVER, "keeper-test"),
        dir_s.path(),
        DOMAIN,
        |_| (),
        Discovers::opening(ACTOR, "dev1", DOMAIN),
        Arc::new(opener_s),
        Arc::new(keeper_hq_client::signin::NoAccount),
        Some(&subject_a),
    )
    .await;
    let lock_s = DataLock::acquire(dir_s.path(), "stale preview test").expect("lock");
    let store_s = StateStore::open(&lock_s).expect("store");
    store_s
        .set_account_settings_preview_opt_in_for_subject(true, None, Some(&subject_a))
        .expect("opt-in Alice");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let switching_reader: crate::daemon_hq::SubjectReader = {
        let calls = Arc::clone(&calls);
        let a = subject_a.clone();
        let b = subject_b.clone();
        Arc::new(move || {
            // First 2 reads (principal_before + effective_opt_in_for_hq before
            // replica inspection) see Alice; post-inspect validation sees Bob.
            let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n < 2 {
                Ok(AccountPrincipalState::SignedIn(a.clone()))
            } else {
                Ok(AccountPrincipalState::SignedIn(b.clone()))
            }
        })
    };
    let stale_err = crate::window::settings_preview::preview_live(
        &hq_s,
        &store_s,
        dir_s.path(),
        crate::window::settings_preview::AccountSettingsPreviewAsk::default(),
        Some(&switching_reader),
    )
    .expect_err("mid-preview principal transition must discard stale snapshot");
    assert!(
        stale_err.contains("changed while building settings preview"),
        "unexpected stale-preview error: {stale_err}"
    );

    // 3. Locked opt-in with supplied `subject` on upgraded legacy OIDC pairing
    //    MUST fail closed BEFORE silent `verify_pairing_subject()` (P1 #5):
    //    0 `attest` HTTP requests and 0 keychain writes!
    drop(store_l);
    drop(lock_l);
    let writes_before = writes_legacy.load(std::sync::atomic::Ordering::SeqCst);
    let attest_before = routes_l.attest_calls();
    let lock_headless =
        Arc::new(DataLock::acquire(dir_legacy.path(), "locked attest test").expect("lock"));
    let store_h = StateStore::open(&lock_headless).expect("store");
    store_h
        .set_many(&[
            ("daemon.mode", "daemon".to_owned()),
            ("wire.enabled", "1".to_owned()),
        ])
        .expect("seed daemon mode");
    drop(store_h);
    let headless_l = Headless::start_holding(
        lock_headless,
        keeper_wire::Limits::default(),
        DaemonHq::started(Arc::clone(&hq_legacy), dir_legacy.path()),
    )
    .expect("headless starts");
    let ch_l = attach(&headless_l, report()).await;
    {
        let _shut = crate::state::test_shut::shut(dir_legacy.path());
        let locked_err = call(
            &ch_l,
            "account_settings_preview_opt_in",
            json!({"enabled": true, "subject": subject_a}),
        )
        .await
        .expect_err("locked opt-in with subject must fail closed");
        assert_eq!(locked_err["reason"], "locked");
        assert_eq!(
            routes_l.attest_calls(),
            attest_before,
            "locked opt-in MUST NOT invoke silent attest HTTP call"
        );
        assert_eq!(
            writes_legacy.load(std::sync::atomic::Ordering::SeqCst),
            writes_before,
            "locked opt-in MUST NOT write to keychain"
        );
    }

    drop(ch_l);
    drop(headless_l.stop().await);
    hq_s.shutdown().await;
    hq_m2.shutdown().await;
    hq_m1.shutdown().await;
    hq_legacy.shutdown().await;
}

/// A command of the window that took long is named in the log with its time, and with nothing of
/// what it was given. A quick one is not.
#[tokio::test]
async fn a_slow_window_command_is_named_in_the_log() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let slow = || -> Vec<String> {
        let text = captured.0.lock().unwrap_or_else(PoisonError::into_inner);
        let text = String::from_utf8_lossy(&text).into_owned();
        let lines = text.lines().map(str::to_owned);
        lines
            .filter(|l| l.contains("slow window command"))
            .collect()
    };
    let dir = private_dir();
    let (headless, _hq, _opened) = start_keeperd_for_alpha(dir.path(), Hub::new(), &[]).await;
    let channel = attach(&headless, report()).await;
    let host = Arc::clone(headless.window_host());

    let begun = std::time::Instant::now();
    let quick = call(&channel, "agents_default_get", json!({})).await;
    // On a machine too busy even for this one, the line is right.
    if begun.elapsed() < Duration::from_millis(500) {
        assert_eq!(slow(), [""; 0], "{quick:?}");
    }
    captured
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();

    // It waits as long as somebody else holds what it needs.
    let held = Arc::clone(&host.opt_in_gate).lock_owned().await;
    let let_go = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        drop(held);
    });
    let args = json!({"device": "sentinel", "drive": "sentinel", "transcribes": true});
    let refused = call(&channel, "arrivals_say", args).await;
    let_go.await.expect("let go");
    let lines = slow();
    let [line] = &lines[..] else {
        panic!("one line: {lines:?}");
    };
    assert!(line.contains("command=arrivals_say"), "{line}");
    let (_, took) = line.split_once("took_ms=").expect("a time");
    let took: String = took.chars().take_while(char::is_ascii_digit).collect();
    assert!(took.parse::<u64>().expect("a number") >= 500, "{line}");
    let said = format!("refused={}", refused.is_err());
    assert!(line.contains(&said) && !line.contains("sentinel"), "{line}");
}
