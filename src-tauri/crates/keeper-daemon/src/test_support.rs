//! What keeperd's tests, and keeper's window's daemon-mode tests (feature
//! `test-support`), build a keeperd from: a device paired as `ana` on an
//! agents server, an `Hq` holding `tgdrive` (its replica seeded), a
//! discovery that links it, and keeperd started over it in daemon mode
//! with the wire on.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::missing_panics_doc)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use keeper_core::error::CoreError;
use keeper_core::platform::Platform;
use keeper_hq_client::Hq;
use keeper_ports::companion::CompanionServer;
use keeper_wire_api::DataLock;
use serde_json::json;

use crate::daemon_hq::DaemonHq;
use crate::headless::Headless;
use crate::state::StateStore;
use crate::{Core, HostState, Start, StateSlot};

/// A device paired as `ana` on `server`: its one keychain item, empty once it was deleted.
pub struct Paired {
    pub dir: PathBuf,
    pub key: String,
    pub item: std::sync::Mutex<String>,
}

impl Paired {
    fn item(&self) -> std::sync::MutexGuard<'_, String> {
        self.item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Platform for Paired {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.dir.clone())
    }
    fn keychain_set(&self, key: &str, item: &str) -> Result<(), CoreError> {
        if key == self.key {
            item.clone_into(&mut self.item());
        }
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        let item = self.item();
        Ok((key == self.key && !item.is_empty()).then(|| item.clone()))
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        if key == self.key {
            self.item().clear();
        }
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: &keeper_core::vm::NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("no sidecars".to_owned()))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

/// [`holding_tgdrive_seeded`] over `routes` (a discovery that links
/// `tgdrive`, so `keeper-files` opens it).
pub async fn holding_tgdrive_routed(
    data_dir: &Path,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
) -> Arc<Hq> {
    let opener = Arc::new(keeper_replica::SyncularOpener);
    holding_tgdrive_opened(data_dir, seed, routes, opener).await
}

/// [`holding_tgdrive_routed`], its replicas opened by `opener`.
pub async fn holding_tgdrive_opened(
    data_dir: &Path,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
) -> Arc<Hq> {
    let nobody = Arc::new(keeper_hq_client::signin::NoAccount);
    holding_tgdrive_signed_in(data_dir, seed, routes, opener, nobody).await
}

/// Somebody signed in to the organisation's account.
pub struct SignedIn;

impl keeper_hq_client::signin::SignIn for SignedIn {
    fn account(&self) -> keeper_hq_client::signin::AccountState {
        keeper_hq_client::signin::AccountState::SignedIn(keeper_hq_client::signin::AccountSignIn {
            account: "keeper".to_owned(),
            issuer: "https://id.example".to_owned(),
            client_id: "keeper".to_owned(),
            scopes: Vec::new(),
            sign_in: Some("1".to_owned()),
            subject_hash: None,
        })
    }
    fn fresh_token<'a>(
        &'a self,
        _: &'a keeper_hq_client::signin::AccountSignIn,
    ) -> keeper_hq_client::signin::TokenAnswer<'a> {
        Box::pin(async { Ok("signed in".to_owned()) })
    }
}

/// [`SignedIn`], and the account can say whose sign-in it is, by this subject hash.
pub struct SignedInAs(pub String);

impl keeper_hq_client::signin::SignIn for SignedInAs {
    fn account(&self) -> keeper_hq_client::signin::AccountState {
        match SignedIn.account() {
            keeper_hq_client::signin::AccountState::SignedIn(mut account) => {
                account.subject_hash = Some(self.0.clone());
                keeper_hq_client::signin::AccountState::SignedIn(account)
            }
            other => other,
        }
    }
    fn fresh_token<'a>(
        &'a self,
        _: &'a keeper_hq_client::signin::AccountSignIn,
    ) -> keeper_hq_client::signin::TokenAnswer<'a> {
        Box::pin(async { Ok("signed in".to_owned()) })
    }
}

/// [`holding_tgdrive_opened`] of the person `sign_in` tells.
pub async fn holding_tgdrive_signed_in(
    data_dir: &Path,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
    sign_in: Arc<dyn keeper_hq_client::signin::SignIn>,
) -> Arc<Hq> {
    let at = (TEST_SERVER, "keeper-test");
    holding_tgdrive_at(at, data_dir, seed, routes, opener, sign_in).await
}

/// [`holding_tgdrive_signed_in`], paired with the server and by the token `at`
/// names.
pub async fn holding_tgdrive_at(
    at: (&str, &str),
    data_dir: &Path,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
    sign_in: Arc<dyn keeper_hq_client::signin::SignIn>,
) -> Arc<Hq> {
    holding_opened(at, data_dir, "tgdrive", seed, routes, opener, sign_in).await
}

/// An `Hq` paired as `ana` holding `domain`, its replica seeded and linked
/// ([`Discovers::of`]).
pub async fn holding_linked(
    data_dir: &Path,
    domain: &'static str,
    seed: impl FnOnce(&Path),
) -> Arc<Hq> {
    let at = (TEST_SERVER, "keeper-test");
    let opener = Arc::new(keeper_replica::SyncularOpener);
    let nobody = Arc::new(keeper_hq_client::signin::NoAccount);
    let routes = Discovers::of(domain);
    let hq = holding_opened(at, data_dir, domain, seed, routes, opener, nobody).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link(domain).is_none() {
        assert!(Instant::now() < deadline, "{domain} was not linked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hq
}

pub(crate) async fn holding_opened(
    at: (&str, &str),
    data_dir: &Path,
    domain: &str,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
    sign_in: Arc<dyn keeper_hq_client::signin::SignIn>,
) -> Arc<Hq> {
    holding_opened_with_subject(at, data_dir, domain, seed, routes, opener, sign_in, None).await
}

/// Mark `kg_graph:<domain>` as already pulled in the offline test replica at
/// `replica`, using Syncular's real unit id so later subscriptions reuse the
/// settled unit instead of adding a pending duplicate.
#[cfg(test)]
pub(crate) fn graph_synced(replica: &Path, domain: &str) {
    use keeper_ports::Replica as _;
    let opened = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
        database: domain.to_owned(),
        path: replica.to_path_buf(),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens replica to register graph unit");
    opened
        .subscribe(keeper_ports::Unit::of(keeper_ports::MARKED_BY, domain))
        .expect("registers graph unit");
    opened.close();
    opened.join();
    let db = rusqlite::Connection::open(replica).expect("the replica");
    let updated = db
        .execute(
            "UPDATE _syncular_units SET status = 'active', cursor = NULL, bootstrap_state = NULL \
             WHERE json_extract(scopes, '$.kg_graph') = ?1",
            [domain],
        )
        .expect("the graph's unit");
    assert_eq!(updated, 1);
    db.execute("DELETE FROM _syncular_meta WHERE key = 'keeperArrears'", [])
        .expect("clears initial arrears");
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn holding_opened_with_subject(
    at: (&str, &str),
    data_dir: &Path,
    domain: &str,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
    sign_in: Arc<dyn keeper_hq_client::signin::SignIn>,
    subject_hash: Option<&str>,
) -> Arc<Hq> {
    holding_opened_with_pairing_actor(
        at,
        data_dir,
        domain,
        "ana",
        seed,
        routes,
        opener,
        sign_in,
        subject_hash.is_some(),
        subject_hash,
    )
    .await
    .0
}

struct CountingPaired {
    inner: Paired,
    writes: Arc<std::sync::atomic::AtomicUsize>,
}

impl Platform for CountingPaired {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        self.inner.data_dir()
    }
    fn keychain_set(&self, key: &str, item: &str) -> Result<(), CoreError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.keychain_set(key, item)
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        self.inner.keychain_get(key)
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.keychain_delete(key)
    }
    fn open_url(&self, url: &str) -> Result<(), CoreError> {
        self.inner.open_url(url)
    }
    fn notify(
        &self,
        title: &str,
        body: &str,
        target: &keeper_core::vm::NotifyTarget,
    ) -> Result<(), CoreError> {
        self.inner.notify(title, body, target)
    }
    fn sidecar_path(&self, name: &str) -> Result<PathBuf, CoreError> {
        self.inner.sidecar_path(name)
    }
    fn exclude_from_backup(&self, path: &Path) -> Result<(), CoreError> {
        self.inner.exclude_from_backup(path)
    }
    fn set_badge_count(&self, count: Option<u32>) -> Result<(), CoreError> {
        self.inner.set_badge_count(count)
    }
}

/// An `Hq` paired as `actor` holding `domain`, its replica opened by `opener`. `bound`: the
/// pairing came from the account's sign-in; `subject_hash`: of the person the server said
/// that was. And how many times it wrote the keychain.
#[allow(clippy::too_many_arguments)]
pub async fn holding_opened_with_pairing_actor(
    at: (&str, &str),
    data_dir: &Path,
    domain: &str,
    actor: &str,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
    sign_in: Arc<dyn keeper_hq_client::signin::SignIn>,
    bound: bool,
    subject_hash: Option<&str>,
) -> (Arc<Hq>, Arc<std::sync::atomic::AtomicUsize>) {
    use keeper_ports::Replica as _;
    let server = keeper_ports::server::ServerUrl::parse(at.0)
        .expect("url")
        .expect("an address");
    keeper_core::registry::set_agents_server_url(data_dir, Some(&server)).expect("server");
    let path = keeper_hq_client::databases::replica(data_dir, &server, domain, actor);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let replica = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
        database: domain.to_owned(),
        path,
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    replica.close();
    replica.join();
    let replica = keeper_hq_client::databases::replica(data_dir, &server, domain, actor);
    seed(&replica);
    let mut item = json!({"token": at.1, "actorId": actor, "clientId": "dev1", "name": "x"});
    if bound {
        item["bound"] = json!({"attestedAtMs": 1, "windowMs": 86_400_000});
    }
    if let Some(hash) = subject_hash {
        item["subjectHash"] = json!(hash);
    }
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let device = CountingPaired {
        inner: Paired {
            dir: data_dir.to_path_buf(),
            key: format!("agents-server/{}", server.as_str()),
            item: item.to_string().into(),
        },
        writes: Arc::clone(&writes),
    };
    let hq = Hq::new(
        Arc::new(device),
        opener,
        routes,
        sign_in,
        "keeper on test".to_owned(),
        || keeper_hq_client::DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.sources().is_empty() {
        assert!(Instant::now() < deadline, "{domain}'s replica did not open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (hq, writes)
}

/// The agents server the test `Hq` is paired with: nothing answers there.
pub const TEST_SERVER: &str = "http://127.0.0.1:9";

/// keeperd in daemon mode over `hq` in `dir`, the wire on and `tgdrive`
/// listed (and `extra` stored), once its inner core bound the `Hq`'s
/// domains.
pub async fn keeperd_over(dir: &Path, hq: Arc<Hq>, extra: &[(&str, &str)]) -> Headless {
    let server = keeper_core::registry::get_agents_server_url(dir)
        .expect("reads")
        .expect("a server");
    let lock = Arc::new(DataLock::acquire(dir, "keeperd test").expect("the lock"));
    let listed = json!([{"server": server, "domain": "tgdrive"}]).to_string();
    let store = StateStore::open(&lock).expect("the store");
    let mut values: Vec<(&str, String)> = vec![
        ("daemon.mode", "daemon".to_owned()),
        ("wire.enabled", "1".to_owned()),
        ("wire.domains", listed),
    ];
    values.extend(extra.iter().map(|(k, v)| (*k, (*v).to_owned())));
    store.set_many(&values).expect("seeded");
    drop(store);
    let headless = Headless::start_holding(
        lock,
        keeper_wire::Limits::default(),
        DaemonHq::started(hq, dir),
    )
    .expect("keeperd starts");
    assert!(
        headless.inner().bound(Duration::from_secs(10)).await,
        "the inner core bound the Hq's domains"
    );
    headless
}

/// keeperd in daemon mode in `dir` (owner-only), holding `tgdrive` linked
/// by [`Discovers`], its replica seeded by `seed`; answers once keeper-files
/// can open `tgdrive`.
pub async fn keeperd_holding_linked(
    dir: &Path,
    seed: impl FnOnce(&Path),
    discovers: Arc<Discovers>,
) -> Headless {
    let hq = holding_tgdrive_routed(dir, seed, discovers).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link("tgdrive").is_none() {
        assert!(Instant::now() < deadline, "keeperd did not link tgdrive");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    keeperd_over(dir, hq, &[]).await
}

/// `wire/state.db` in `dir` (owner-only), under its lock, holding `values` and
/// the companion switched on.
fn companion_on(dir: &Path, values: &[(&str, &str)]) -> (Arc<DataLock>, StateStore) {
    let lock = Arc::new(DataLock::acquire(dir, "companion test").expect("the lock"));
    let store = StateStore::open(&lock).expect("the store");
    let mut all = vec![(crate::state::COMPANION_ENABLED, "1".to_owned())];
    all.extend(values.iter().map(|(k, v)| (*k, (*v).to_owned())));
    store.set_many(&all).expect("seeded");
    (lock, store)
}

/// The embedded app's core over `dir`, beside the companion server a test
/// stands in for, the companion switched on; bound to no domain.
pub fn core_beside(dir: &Path, server: Arc<dyn CompanionServer>) -> Core {
    let (lock, store) = companion_on(dir, &[]);
    // Both live as long as the test's process, as the app's do.
    Box::leak(Box::new(lock));
    let slot: &'static OnceLock<Arc<StateStore>> = Box::leak(Box::default());
    let _ = slot.set(Arc::new(store));
    let core = Core::start(Start {
        build: "test-build".to_owned(),
        reserved_actions: Vec::new(),
        a2ui: None,
        state: Some(StateSlot {
            store: slot,
            host: HostState::Embedded,
        }),
        companion: Some(server),
    })
    .expect("the core starts");
    core.no_binding();
    core
}

/// keeperd in daemon mode over `dir`, beside the companion server a test
/// stands in for, the companion switched on, and `values` stored.
pub fn keeperd_beside(
    dir: &Path,
    server: Arc<dyn CompanionServer>,
    values: &[(&str, &str)],
) -> Headless {
    let mut all = vec![("daemon.mode", "daemon")];
    all.extend_from_slice(values);
    let (lock, store) = companion_on(dir, &all);
    drop(store);
    Headless::start_beside(lock, keeper_wire::Limits::default(), server).expect("keeperd starts")
}

/// Somebody of `domain`'s directory in its replica (at `path`): a `person` or an
/// `agent`, who reads its drives.
pub fn seed_an_actor(path: &Path, domain: &str, id: &str, kind: &str, name: &str) {
    let conn = rusqlite::Connection::open(path).expect("the replica");
    conn.execute(
        "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
         author_client, _syncular_version) VALUES (?1, ?2, ?3, ?4, 1, 'ana', 'dev1', 1)",
        [id, kind, name, domain],
    )
    .expect("an actor");
}

/// `tgdrive`'s replica (at `path`) as if its files had synced: one drive
/// `tg` whose root holds `notes/a.md` (in the manifest, not on this
/// device).
pub fn seed_a_drive(path: &Path) {
    let conn = rusqlite::Connection::open(path).expect("the replica");
    for scopes in [
        r#"{"files_domain":"tgdrive"}"#,
        r#"{"files_drive":"tgdrive/tg"}"#,
    ] {
        conn.execute(
            "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
             VALUES (?1, ?1, 'active', NULL)",
            [scopes],
        )
        .expect("a drive unit");
    }
    conn.execute(
        "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
         author_client, _syncular_version) VALUES ('tgdrive', 'tgdrive', '1', 'e1', 'd1', \
         '[{\"name\":\"tg\",\"root_id\":\"root1\"}]', 'ana', 'dev1', 1)",
        [],
    )
    .expect("the head");
    // (id, parent, name, kind, content id, size)
    let entries = [
        ("root1", "root1", "tg", "dir", None::<&str>, None::<i64>),
        ("dir1", "root1", "notes", "dir", None, None),
        ("file1", "dir1", "a.md", "file", Some("c1"), Some(3)),
    ];
    for (id, parent, name, kind, content, size) in entries {
        conn.execute(
            "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
             content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
             created_event_id, updated_event_id, updated_seq, author_actor, author_client, \
             _syncular_version) \
             VALUES (?1, 'tgdrive', 'tgdrive/tg', ?2, ?3, ?3, ?4, ?5, ?6, NULL, 1, 'normal', \
             'r1', 'live', 'e1', 'e1', '1', 'ana', 'dev1', 1)",
            rusqlite::params![id, parent, name, kind, content, size],
        )
        .expect("an entry");
    }
}

/// [`seed_a_drive`], `notes/a.md` (`file1`) of this content, and beside it `b.md`
/// (`file2`) of one that never came to this device.
pub fn seed_a_drive_holding(path: &Path, content_id: &str, size: usize) {
    seed_a_drive(path);
    let conn = rusqlite::Connection::open(path).expect("the replica");
    conn.execute(
        "UPDATE files_entries SET content_id = ?1, size = ?2 WHERE id = 'file1'",
        rusqlite::params![content_id, size],
    )
    .expect("its content");
    conn.execute(
        "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
         content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, \
         updated_event_id, updated_seq, author_actor, author_client, _syncular_version) \
         SELECT 'file2', domain, drive_key, parent_id, 'b.md', 'b.md', kind, ?1, size, \
         media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, \
         updated_seq, author_actor, author_client, _syncular_version \
         FROM files_entries WHERE id = 'file1'",
        rusqlite::params![format!("sha256:{}", "cd".repeat(32))],
    )
    .expect("the other file");
}

/// [`seed_a_drive`], its drive holding `settings/tgdrive-card.toml` too.
pub fn seed_a_settings_file(path: &Path) {
    seed_a_drive(path);
    let conn = rusqlite::Connection::open(path).expect("the replica");
    for (id, parent, name, kind) in [
        ("dir2", "root1", "settings", "dir"),
        ("card1", "dir2", "tgdrive-card.toml", "file"),
    ] {
        conn.execute(
            "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
             content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
             created_event_id, updated_event_id, updated_seq, author_actor, author_client, \
             _syncular_version) \
             VALUES (?1, 'tgdrive', 'tgdrive/tg', ?2, ?3, ?3, ?4, \
             CASE ?4 WHEN 'file' THEN 'c1' END, CASE ?4 WHEN 'file' THEN 3 END, NULL, 1, \
             'normal', 'r1', 'live', 'e1', 'e1', '1', 'ana', 'dev1', 1)",
            rusqlite::params![id, parent, name, kind],
        )
        .expect("an entry");
    }
}

/// An agents server whose discovery opens `tgdrive`, or another domain it is
/// told of (so keeperd links it and `keeper-files` opens it), with the `files_writes` it is set to
/// (`open` at first; keeper asks again every 30 s), its card delegated to the
/// person; every other route is unreachable.
pub struct Discovers {
    writes: std::sync::Mutex<&'static str>,
    /// The person's actor, this device's client and the domain it opens.
    opens: [String; 3],
    /// The kind of that domain, and the group's domains it opens beside it.
    kind: std::sync::Mutex<&'static str>,
    groups: Vec<String>,
    /// The organisation's domain, open to all of its people, that it opens beside it.
    general: Option<String>,
    removed: std::sync::atomic::AtomicBool,
    left: std::sync::atomic::AtomicBool,
    silent: std::sync::atomic::AtomicBool,
    /// The origin of the domain's object store, where it says one.
    store: std::sync::Mutex<Option<String>>,
    /// What more its entry of the domain has.
    more: std::sync::Mutex<serde_json::Map<String, serde_json::Value>>,
    /// What a sign-in of [`SignedIn`]'s is answered: whether it is taken.
    takes: tokio::sync::watch::Sender<Option<bool>>,
    attest_calls: std::sync::atomic::AtomicUsize,
    /// Whether an attestation is taken; unreachable for one otherwise.
    vouches: std::sync::atomic::AtomicBool,
}

impl Discovers {
    /// Discovery saying `files_writes: open`.
    #[must_use]
    pub fn open() -> Arc<Self> {
        Self::of("tgdrive")
    }

    /// [`Discovers::open`], naming `domain`.
    #[must_use]
    pub fn of(domain: &str) -> Arc<Self> {
        Self::opening("ana", "dev1", domain)
    }

    /// [`Self::open`] for `actor`'s device `client`, opening `domain`.
    #[must_use]
    pub fn opening(actor: &str, client: &str, domain: &str) -> Arc<Self> {
        Arc::new(Self {
            writes: std::sync::Mutex::new("open"),
            opens: [actor, client, domain].map(str::to_owned),
            kind: std::sync::Mutex::new("personal"),
            groups: Vec::new(),
            general: None,
            removed: std::sync::atomic::AtomicBool::new(false),
            left: std::sync::atomic::AtomicBool::new(false),
            silent: std::sync::atomic::AtomicBool::new(false),
            store: std::sync::Mutex::default(),
            more: std::sync::Mutex::default(),
            takes: tokio::sync::watch::Sender::new(None),
            attest_calls: std::sync::atomic::AtomicUsize::new(0),
            vouches: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// From now on it takes attestations: this device's pairing came from the sign-in.
    pub fn vouch(&self) {
        self.vouches
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Number of `POST /clients/self/attest` requests received by this mock.
    #[must_use]
    pub fn attest_calls(&self) -> usize {
        self.attest_calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// [`Self::of`], and the domain of a group beside it.
    #[must_use]
    pub fn of_beside(domain: &str, group: &str) -> Arc<Self> {
        let mut all = Self::of(domain);
        if let Some(discovers) = Arc::get_mut(&mut all) {
            discovers.groups.push(group.to_owned());
        }
        all
    }

    /// [`Self::of`], and the organisation's domain beside it.
    #[must_use]
    pub fn of_an_organisation(domain: &str, general: &str) -> Arc<Self> {
        let mut all = Self::of(domain);
        if let Some(discovers) = Arc::get_mut(&mut all) {
            discovers.general = Some(general.to_owned());
        }
        all
    }

    /// From the next discovery on, the domain is of this kind.
    pub fn set_kind(&self, kind: &'static str) {
        *self
            .kind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kind;
    }

    /// Answers the sign-in that waits, and every later one: taken, the server
    /// knows this device again; else it never will.
    pub fn answer_sign_in(&self, taken: bool) {
        self.takes.send_replace(Some(taken));
    }

    /// From the next discovery on, the server no longer knows this device.
    pub fn remove(&self) {
        self.removed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// From the next discovery on, the server knows this device again.
    pub fn know_again(&self) {
        self.removed
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// From the next discovery on, the person is in the domain no more.
    pub fn leave(&self) {
        self.left.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// From the next discovery on, nobody answers: a laptop opened on a train.
    pub fn fall_silent(&self) {
        self.silent.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// It answers again.
    pub fn speak_again(&self) {
        self.silent
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// From the next discovery on, the domain's files are kept at `origin`.
    pub fn keep_files_at(&self, origin: String) {
        *self
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(origin);
    }

    /// From the next discovery on, the domain's entry has `value` as its `key`.
    pub fn say(&self, key: &str, value: serde_json::Value) {
        self.more
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_owned(), value);
    }

    /// From the next discovery on, `files_writes` is `writes`.
    pub fn set_writes(&self, writes: &'static str) {
        *self
            .writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = writes;
    }
}

mod discovers {
    use keeper_hq_client::pairing::PairingCode;
    use keeper_hq_client::push::{PushTarget, PushedItem};
    use keeper_hq_client::routes::{
        Answer, Attested, AuthConfig, Discovery, Enrolled, Enrolment, Issued, Redeemed, RouteError,
        Routes,
    };
    use keeper_ports::server::ServerUrl;

    fn unreachable<'a, T: Send + 'a>() -> Answer<'a, T> {
        Box::pin(async { Err(RouteError::Unreachable("a test".to_owned())) })
    }

    impl Routes for super::Discovers {
        fn discover<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Discovery> {
            let writes = *self
                .writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let store = self
                .store
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let left = self.left.load(std::sync::atomic::Ordering::SeqCst);
            let [actor_id, client_id, domain] = self.opens.clone();
            let more = self
                .more
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let kind = *self
                .kind
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = |domain: &String, kind: &str| {
                serde_json::json!({
                    "store": store,
                    "name": domain, "mount": format!("/{domain}"), "kind": kind,
                    "display_name": domain, "files_writes": writes,
                    "delegated_keys": ["drive/card.toml"]
                })
            };
            let mut own = entry(&domain, kind);
            own.as_object_mut().expect("an entry").extend(more);
            let mut entries = vec![own];
            entries.extend(self.groups.iter().map(|group| entry(group, "group")));
            entries.extend(self.general.iter().map(|of_all| entry(of_all, "general")));
            let entries: Vec<_> = entries
                .into_iter()
                .map(|entry| serde_json::from_value(entry).expect("an entry"))
                .collect();
            let mut databases = vec![domain];
            databases.extend(self.groups.iter().cloned());
            databases.extend(self.general.iter().cloned());
            let removed = self.removed.load(std::sync::atomic::Ordering::SeqCst);
            if self.silent.load(std::sync::atomic::Ordering::SeqCst) {
                return unreachable();
            }
            Box::pin(async move {
                if removed {
                    return Err(RouteError::Unauthorized);
                }
                Ok(Discovery {
                    actor_id,
                    client_id,
                    databases: if left { Vec::new() } else { databases },
                    entries: if left { Vec::new() } else { entries },
                })
            })
        }
        fn redeem<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a PairingCode,
            _: &'a str,
            _: &'a str,
        ) -> Answer<'a, Redeemed> {
            unreachable()
        }
        fn start<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Issued> {
            unreachable()
        }
        fn revoke<'a>(&'a self, _: &'a ServerUrl, _: &'a str, _: &'a str) -> Answer<'a, ()> {
            unreachable()
        }
        fn set_push_target<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: Option<&'a PushTarget>,
        ) -> Answer<'a, ()> {
            unreachable()
        }
        fn push_item<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: &'a PushedItem,
        ) -> Answer<'a, Vec<u8>> {
            unreachable()
        }
        fn auth_config<'a>(&'a self, _: &'a ServerUrl) -> Answer<'a, AuthConfig> {
            Box::pin(async {
                Ok(AuthConfig {
                    issuer: "https://id.example".to_owned(),
                    client_id: "keeper".to_owned(),
                    scopes: Vec::new(),
                })
            })
        }
        fn enroll<'a>(
            &'a self,
            server: &'a ServerUrl,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Option<&'a str>,
        ) -> Answer<'a, Enrolled> {
            let mut takes = self.takes.subscribe();
            Box::pin(async move {
                let taken = takes.wait_for(Option::is_some).await.map(|taken| *taken);
                if taken.ok().flatten() != Some(true) {
                    return Err(RouteError::Refused {
                        status: 403,
                        code: "hq.device_unknown".to_owned(),
                    });
                }
                self.removed
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                Ok(Enrolled {
                    token: "keeper-test".to_owned(),
                    discovery: self.discover(server, "keeper-test").await?,
                    adopted: true,
                })
            })
        }
        fn attest<'a>(&'a self, _: &'a ServerUrl, _: &'a str, _: &'a str) -> Answer<'a, Attested> {
            self.attest_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !self.vouches.load(std::sync::atomic::Ordering::SeqCst) {
                return unreachable();
            }
            Box::pin(async {
                Ok(Attested {
                    attested_at_ms: 1,
                    lapses_at_ms: 604_800_001,
                })
            })
        }
        fn enrolments<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Vec<Enrolment>> {
            unreachable()
        }
    }
}
