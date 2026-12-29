//! A real `Hq` built from outside keeper-core (story 123.8): paired with an
//! agents server nobody answers at, so every replica's link is down and any
//! commit written stays in its outbox; two databases held, each seeded
//! through its own replica once the service has opened it.
//!
//! Shared by the adapter's tests and keeper-cli's thin-client tests
//! (`#[path]`), so both read the same world.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_core::error::CoreError;
use keeper_core::platform::Platform;
use keeper_hq_client::routes::HttpRoutes;
use keeper_hq_client::sessions;
use keeper_hq_client::Hq;
use keeper_ports::server::ServerUrl;
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Opener, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaSpec, ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase,
    WindowState,
};
use keeper_replica::{SyncularOpener, SyncularReplica};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

/// The agents server's address: a port nothing listens on.
pub const SERVER: &str = "http://127.0.0.1:9";
pub const ANA: &str = "ana";
pub const NIXIE: &str = "nixie";
/// The checked domain and the other one.
pub const TGDRIVE: &str = "tgdrive";
pub const NEURADRIVE: &str = "neuradrive";

/// What runs once, inside the next read of a session's ticked drives: the
/// last query a read of a session makes, after its messages were read.
pub type Hook = Box<dyn FnOnce(&Hooked) + Send>;

/// A replica that runs an armed [`Hook`] once its `session_drives` query
/// has answered, and is the opened replica in everything else. In a quiet
/// world its watchers (the `Hq`'s among them) learn of a state only when
/// [`Hooked::publish`] sends it, so no change ticks the `Hq` on its own.
pub struct Hooked {
    inner: Arc<dyn Replica>,
    hook: Arc<Mutex<Option<Hook>>>,
    quiet: Option<watch::Sender<ReplicaState>>,
    refuse_superseding: Arc<AtomicBool>,
}

impl Hooked {
    /// Send the replica's state to its watchers now (a quiet world's only
    /// way); nothing in a world that is not quiet.
    pub fn publish(&self) {
        if let Some(states) = &self.quiet {
            states.send_replace(self.inner.state());
        }
    }
}

/// [`SyncularOpener`], each replica wrapped in [`Hooked`] on one shared slot,
/// quiet or not.
struct HookedOpener {
    hook: Arc<Mutex<Option<Hook>>>,
    quiet: bool,
    refuse_superseding: Arc<AtomicBool>,
}

impl Opener for HookedOpener {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        let inner = SyncularOpener.open(spec)?;
        let quiet = self.quiet.then(|| watch::channel(inner.state()).0);
        Ok(Arc::new(Hooked {
            inner,
            hook: Arc::clone(&self.hook),
            quiet,
            refuse_superseding: Arc::clone(&self.refuse_superseding),
        }))
    }
    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        SyncularOpener.remove(replica)
    }
}

impl Replica for Hooked {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let rows = self.inner.query(sql, params)?;
        if sql.contains("FROM session_drives") {
            let hook = self.hook.lock().unwrap().take();
            if let Some(hook) = hook {
                hook(self);
            }
        }
        Ok(rows)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }
    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }
    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner
            .commit_with_blobs_superseding(blobs, ops, earlier)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }
    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        if self.refuse_superseding.swap(false, Ordering::SeqCst) {
            return Err(ReplicaError::Client("refused by the test".to_owned()));
        }
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.inner.remote_query(operation_id, params)
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.inner.remote_command(operation_id, request_id, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
    }
    fn state(&self) -> ReplicaState {
        self.inner.state()
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        match &self.quiet {
            Some(states) => states.subscribe(),
            None => self.inner.watch(),
        }
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

struct Device {
    data_dir: PathBuf,
    keychain: Mutex<HashMap<String, String>>,
}

impl Platform for Device {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.data_dir.clone())
    }
    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.keychain
            .lock()
            .expect("keychain")
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self.keychain.lock().expect("keychain").get(key).cloned())
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.keychain.lock().expect("keychain").remove(key);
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

pub struct World {
    pub dir: tempfile::TempDir,
    pub hq: Arc<Hq>,
    hook: Arc<Mutex<Option<Hook>>>,
    refuse_superseding: Arc<AtomicBool>,
}

impl World {
    /// Run `hook` once, inside the next read of any session's ticked drives
    /// on any replica.
    pub fn arm(&self, hook: Hook) {
        *self.hook.lock().unwrap() = Some(hook);
    }

    /// Refuse the next superseding write (a rename's) on any replica, once.
    pub fn refuse_next_superseding(&self) {
        self.refuse_superseding.store(true, Ordering::SeqCst);
    }

    pub fn source(&self, database: &str) -> Source {
        self.hq
            .sources()
            .into_iter()
            .find(|s| s.database == database)
            .expect("held")
    }

    pub fn write(&self, database: &str, ops: Vec<RowOp>) {
        self.source(database).replica.mutate(ops).expect("written");
    }

    /// The person's read point in `session`, and the replica's outbox.
    pub fn marks(&self, database: &str, session: &str) -> (Value, usize) {
        let source = self.source(database);
        let rows = source
            .replica
            .query(
                "SELECT read_until FROM session_members WHERE session_id = ?1 AND actor_id = ?2",
                &[Value::from(session), Value::from(ANA)],
            )
            .expect("read");
        let read_until = rows
            .first()
            .and_then(|r| r.get("read_until").cloned())
            .unwrap_or(Value::Null);
        (read_until, source.replica.state().outbox)
    }

    /// Wait until `database`'s published replica state counts `commits` in
    /// its outbox: the count lags a write, so a baseline read at once can
    /// miss the write just made and blame a later read for it.
    pub async fn outbox_at(&self, database: &str, commits: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.source(database).replica.state().outbox != commits {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{database}: outbox {} != {commits}",
                self.source(database).replica.state().outbox
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The person's memberships in `database`, and every page of a
    /// conversation the `Hq` follows there, as a server round leaves them.
    pub async fn conversations_pulled(&self, database: &str, sessions: &[&str]) {
        let source = self.source(database);
        let member = Unit::of("member", ANA);
        source.replica.subscribe(member).expect("the memberships");
        let pages = keeper_ports::WindowBase::along("page");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let followed = |id: &&str| {
            let units = source.replica.window_state(&pages).expect("window").units;
            units.iter().any(|page| page.starts_with(&format!("{id}/")))
        };
        while !sessions.iter().all(followed) {
            assert!(tokio::time::Instant::now() < deadline, "not followed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let server = ServerUrl::parse(SERVER).expect("url").expect("some");
        let path = keeper_hq_client::databases::replica(self.dir.path(), &server, database, ANA);
        let set =
            "UPDATE _syncular_units SET status = 'active', cursor = 0, bootstrap_state = NULL";
        let file = rusqlite::Connection::open(path).expect("db");
        file.execute(set, []).expect("pulled");
    }

    pub fn replica_path(&self, database: &str) -> PathBuf {
        let server = ServerUrl::parse(SERVER).expect("url").expect("some");
        keeper_hq_client::databases::replica(self.dir.path(), &server, database, ANA)
    }

    /// Session `session`'s window in `database`, subscribed and complete,
    /// as a server round leaves it: its rows (`session_settings` among them)
    /// read as arrived. Offline fixture only, as keeper-core's settings tests
    /// do: the persisted completion, no fake query answers.
    pub fn complete_window(&self, database: &str, session: &str) {
        let source = self.source(database);
        let base = keeper_ports::WindowBase::along("session");
        let mut units = source.replica.window_state(&base).expect("window").units;
        if !units.iter().any(|u| u == session) {
            units.push(session.to_owned());
            source
                .replica
                .set_window(&base, &units)
                .expect("set window");
        }
        let server = ServerUrl::parse(SERVER).expect("url").expect("some");
        let path = keeper_hq_client::databases::replica(self.dir.path(), &server, database, ANA);
        rusqlite::Connection::open(path)
            .expect("db")
            .execute(
                "UPDATE _syncular_units SET status = 'active', cursor = 0, bootstrap_state = NULL \
                 WHERE json_extract(scopes, '$.session') = ?1",
                [session],
            )
            .expect("complete the session's window");
    }
}

/// The service, paired as ana on [`SERVER`], holding `tgdrive` and
/// `neuradrive`, each with its directory (ana, nixie) and nothing else.
pub async fn world() -> World {
    world_with(false).await
}

/// [`world`], quiet: no replica's change ticks the `Hq` until a hook
/// publishes it ([`Hooked::publish`]).
pub async fn quiet_world() -> World {
    world_with(true).await
}

async fn world_with(quiet: bool) -> World {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().to_owned();
    let server = ServerUrl::parse(SERVER).expect("url").expect("some");
    keeper_core::registry::set_agents_server_url(&data_dir, Some(&server)).expect("server");
    for database in [TGDRIVE, NEURADRIVE] {
        let path = keeper_hq_client::databases::replica(&data_dir, &server, database, ANA);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        let replica = SyncularReplica::open(ReplicaSpec {
            database: database.to_owned(),
            path,
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
        replica.close();
        replica.join();
    }
    let mut keychain = HashMap::new();
    keychain.insert(
        format!("agents-server/{}", server.as_str()),
        json!({"token": "keeper-test", "actorId": ANA, "clientId": "dev1", "name": "x"})
            .to_string(),
    );
    let device = Arc::new(Device {
        data_dir,
        keychain: Mutex::new(keychain),
    });
    let hook = Arc::new(Mutex::new(None));
    let refuse_superseding = Arc::new(AtomicBool::new(false));
    let hq = Hq::new(
        device as Arc<dyn Platform>,
        Arc::new(HookedOpener {
            hook: Arc::clone(&hook),
            quiet,
            refuse_superseding: Arc::clone(&refuse_superseding),
        }),
        Arc::new(HttpRoutes::new()),
        Arc::new(keeper_hq_client::signin::NoAccount),
        "keeper on test".to_owned(),
        || keeper_hq_client::DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while hq.sources().len() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the replicas did not open: sources {:?}, held {:?}, status {:?}",
            hq.sources()
                .iter()
                .map(|s| s.database.clone())
                .collect::<Vec<_>>(),
            keeper_hq_client::databases::held(dir.path(), &server, ANA),
            hq.status().borrow().clone()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let world = World {
        dir,
        hq,
        hook,
        refuse_superseding,
    };
    for database in [TGDRIVE, NEURADRIVE] {
        world.write(
            database,
            vec![
                actor(ANA, "person", "Ana", database),
                actor(NIXIE, "agent", "Nixie", database),
            ],
        );
    }
    world
}

pub fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("an object")
}

pub fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: object(values),
        base_version: None,
    }
}

pub fn actor(id: &str, kind: &str, name: &str, dir: &str) -> RowOp {
    upsert(
        "actors",
        json!({"id": id, "kind": kind, "display_name": name, "family": null, "dir": dir,
               "created_at_ms": 1, "author_actor": "server", "author_client": "server"}),
    )
}

/// A session of nixie with ana as its owner, active at `at`.
pub fn session(id: &str, at: i64, read_until: Option<i64>) -> Vec<RowOp> {
    session_since(id, at, at, read_until)
}

/// A session created at `created`, last active at `active`.
pub fn session_since(id: &str, created: i64, active: i64, read_until: Option<i64>) -> Vec<RowOp> {
    let at = created;
    vec![
        upsert(
            "sessions",
            json!({"id": id, "title": format!("about {id}"), "status": "open",
                   "agent_actor": NIXIE, "created_by_actor": ANA, "created_by_client": "dev1",
                   "preferred_client": null, "parent_session": null, "invite": "[]",
                   "archived": false, "heard_until": null, "created_at_ms": at,
                   "last_activity_ms": active, "author_actor": ANA, "author_client": "dev1"}),
        ),
        upsert(
            "session_members",
            json!({"id": format!("{id}/{ANA}"), "session_id": id, "actor_id": ANA,
                   "role": "owner", "reads_trace": true, "added_by_actor": ANA,
                   "added_at_ms": at, "read_until": read_until,
                   "author_actor": ANA, "author_client": "dev1"}),
        ),
    ]
}

/// Message `id` of `session`, by the agent (`agent`) or ana, at `at`.
pub fn message(id: &str, session: &str, agent: bool, at: i64) -> RowOp {
    let (role, author, client) = if agent {
        ("agent", NIXIE, "nixie.box")
    } else {
        ("person", ANA, "dev1")
    };
    upsert(
        "messages",
        json!({"id": id, "session_id": session,
               "page_key": sessions::page_key(session, &sessions::month(at)),
               "turn_id": null, "role": role, "body": format!("body of {id}"),
               "body_blob": null, "metadata": null,
               "created_at_ms": at, "author_actor": author, "author_client": client}),
    )
}

/// The drives ticked for `session`'s agent.
pub fn ticked(session: &str, drives: &[&str], at: i64) -> RowOp {
    upsert(
        "session_drives",
        json!({"session_id": session, "drives": serde_json::to_string(drives).expect("json"),
               "updated_at_ms": at, "author_actor": ANA, "author_client": "dev1"}),
    )
}

/// Now, in ms, minus `days`.
pub fn days_ago(days: i64) -> i64 {
    sessions::now_ms() - days * 86_400_000
}

// ------------------------------------------------------------ composition

use std::collections::BTreeMap;

use keeper_core_adapter::notes::{scan, NoteBody, NotesModule, NotesVaults, Reach, VaultError};
use keeper_core_adapter::sessions::SessionsModule;
use keeper_core_adapter::vault_fs;
use keeper_notes::index::{IndexBuilder, IndexEntry, IndexSnapshot};
use keeper_notes::naming::note_filename;
use keeper_notes::order::NoteOrder;
use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, NoteRef, Revision};
use keeper_runtime::{app_module, system_now_ms, AppInfo, Runtime, WireDispatcher};
use keeper_runtime_api::{
    DomainRef, EdgeFacts, Facts, Listener, Module, OpError, OpenProposals, ProposalMade, WireHost,
    WirePolicy, WriteMode,
};

struct NoFacts;

impl Facts for NoFacts {
    fn node_kind(&self, _: &str) -> Option<String> {
        None
    }
    fn edge(&self, _: &str) -> Option<EdgeFacts> {
        None
    }
}

/// The test composition's host: both databases held and eligible; what is
/// listed, the write mode and the ticked vaults are the test's to change.
pub struct TestHost {
    pub listed: Mutex<Vec<String>>,
    pub writes: Mutex<WriteMode>,
    pub vaults: Mutex<Vec<String>>,
}

impl TestHost {
    pub fn new(listed: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            listed: Mutex::new(listed.iter().map(|d| (*d).to_owned()).collect()),
            writes: Mutex::new(WriteMode::Refuse),
            vaults: Mutex::new(Vec::new()),
        })
    }
    pub fn list(&self, listed: &[&str]) {
        *self.listed.lock().expect("listed") = listed.iter().map(|d| (*d).to_owned()).collect();
    }
    pub fn set_writes(&self, mode: WriteMode) {
        *self.writes.lock().expect("writes") = mode;
    }
    pub fn tick(&self, vaults: &[&str]) {
        *self.vaults.lock().expect("vaults") = vaults.iter().map(|v| (*v).to_owned()).collect();
    }
}

impl WireHost for TestHost {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            listener: Listener::App,
            domains: self
                .listed
                .lock()
                .expect("listed")
                .iter()
                .map(|d| DomainRef::new(SERVER, d.clone()))
                .collect(),
            group_domains: Vec::new(),
            writes: *self.writes.lock().expect("writes"),
            surfaces: false,
            web: false,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        [TGDRIVE, NEURADRIVE]
            .into_iter()
            .map(|d| DomainRef::new(SERVER, d))
            .collect()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Ok(())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(NoFacts)
    }
    // Nothing here is marked private.
    fn names_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: &serde_json::Value,
        _: bool,
    ) -> Result<bool, keeper_runtime_api::Unsettled> {
        Ok(false)
    }
    fn settled(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: Option<&keeper_runtime_api::Settled>,
        _: std::time::Duration,
    ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
        Ok(keeper_runtime_api::Settled::nothing())
    }
    fn without_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, keeper_runtime_api::Unsettled> {
        Ok(Some(answer))
    }
    fn actor(&self, _: &DomainRef) -> Option<String> {
        Some(ANA.to_owned())
    }
    fn now_ms(&self) -> u64 {
        system_now_ms()
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        Ok(())
    }
    fn vaults(&self) -> Vec<String> {
        self.vaults.lock().expect("vaults").clone()
    }
}

/// A vault as the shell holds one, stood in by a directory of `.md` files:
/// its index is the files in name order (id = path without `.md`), each
/// note's revision the length and a hash of its bytes. Its writes go through
/// [`vault_fs`], as the shell's do.
pub struct DirVaults {
    pub vaults: Vec<(String, PathBuf)>,
}

/// What runs in a create or rename after the free name is chosen and before
/// it is installed (`root`, the chosen vault-relative path): a competing
/// writer, for the race tests.
pub type InstallHook = Arc<dyn Fn(&Path, &str) + Send + Sync>;

/// Hooks by the vault root they were installed for. `cargo test` runs a
/// binary's tests as threads of one process, so a hook must reach only the
/// fixture whose root it names, and leave with the test that set it.
static BEFORE_INSTALL: Mutex<Vec<(PathBuf, InstallHook)>> = Mutex::new(Vec::new());

/// Removes its hook when dropped, even when the test panics.
#[must_use = "the hook is removed when the guard drops"]
pub struct InstallHookGuard(PathBuf);

impl Drop for InstallHookGuard {
    fn drop(&mut self) {
        let mut hooks = BEFORE_INSTALL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        hooks.retain(|(root, _)| root != &self.0);
    }
}

/// Runs `hook` before every create or rename install under `root`, until the
/// returned guard drops.
pub fn before_install(
    root: &Path,
    hook: impl Fn(&Path, &str) + Send + Sync + 'static,
) -> InstallHookGuard {
    let mut hooks = BEFORE_INSTALL.lock().expect("hooks");
    assert!(
        hooks.iter().all(|(r, _)| r != root),
        "one install hook per root"
    );
    hooks.push((root.to_owned(), Arc::new(hook)));
    InstallHookGuard(root.to_owned())
}

/// Calls the hook installed for `root`, if any, outside the registry's lock.
fn run_install_hook(root: &Path, rel: &str) {
    let hook = BEFORE_INSTALL
        .lock()
        .expect("hooks")
        .iter()
        .find(|(r, _)| r == root)
        .map(|(_, hook)| Arc::clone(hook));
    if let Some(hook) = hook {
        hook(root, rel);
    }
}

impl DirVaults {
    fn root(&self, vault: &str) -> Result<&Path, VaultError> {
        self.vaults
            .iter()
            .find(|(id, _)| id == vault)
            .map(|(_, root)| root.as_path())
            .ok_or(VaultError::NotFound)
    }

    /// The vault's index: (id, path, title), sorted by vault-relative path,
    /// walking recursively and skipping `.keeper`, `.obsidian`, and `.git`.
    pub fn index(root: &Path) -> Vec<(String, String, String)> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(name) = entry.file_name().to_str() {
                        if matches!(name, ".keeper" | ".obsidian" | ".git") {
                            continue;
                        }
                    }
                    walk(base, &path, out);
                } else if path.is_file() {
                    if let Ok(rel) = path.strip_prefix(base) {
                        let rel_str = rel
                            .components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned())
                            .collect::<Vec<_>>()
                            .join("/");
                        if rel_str.ends_with(".md") {
                            out.push(rel_str);
                        }
                    }
                }
            }
        }
        let mut paths = Vec::new();
        walk(root, root, &mut paths);
        paths.sort();
        paths
            .into_iter()
            .map(|path| {
                let id = path.strip_suffix(".md").unwrap_or(&path).to_owned();
                let stem = Path::new(&path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&id)
                    .to_owned();
                let title = std::fs::read_to_string(root.join(&path))
                    .ok()
                    .and_then(|text| parse_title(&text))
                    .unwrap_or(stem);
                (id, path, title)
            })
            .collect()
    }
}

fn parse_title(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("title:")?.trim();
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// Fixed local date returned by [`DirVaults::today`].
pub const TODAY: &str = "2026-12-06";

impl NotesVaults for DirVaults {
    fn vaults(&self) -> Vec<String> {
        self.vaults.iter().map(|(id, _)| id.clone()).collect()
    }

    fn search(&self, vault: &str, text: &str, limit: usize) -> Result<Vec<NoteHit>, VaultError> {
        let root = self.root(vault)?;
        let index = Self::index(root);
        let mut hits = Vec::new();
        scan(
            index
                .iter()
                .map(|(id, path, title)| (id.as_str(), path.as_str(), title.as_str())),
            |path| std::fs::read_to_string(root.join(path)).ok(),
            text,
            limit,
            |hit| {
                hits.push(NoteHit {
                    vault: vault.to_owned(),
                    note: hit.id,
                    path: hit.path,
                    title: hit.title,
                    line: hit.line,
                    snippet: hit.snippet,
                });
                true
            },
        );
        Ok(hits)
    }

    fn read(&self, vault: &str, note: &str) -> Result<NoteBody, VaultError> {
        let root = self.root(vault)?;
        let text = std::fs::read_to_string(root.join(format!("{note}.md")))
            .map_err(|_| VaultError::NotFound)?;
        Ok(NoteBody {
            rev: format!(
                "{}-{}",
                text.len(),
                text.bytes().map(u64::from).sum::<u64>()
            ),
            text,
        })
    }

    fn name(&self, vault: &str) -> Option<String> {
        self.root(vault).ok().map(|_| format!("Vault {vault}"))
    }

    fn index(&self, vault: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
        let root = self.root(vault)?;
        let entries = Self::index(root)
            .into_iter()
            .map(|(id, path, title)| {
                let text = std::fs::read_to_string(root.join(&path)).unwrap_or_default();
                let mut updated_ms = 0i64;
                let mut tags = Vec::new();
                let mut flags = Vec::new();
                let mut snippet = String::new();
                for line in text.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("updated:") {
                        if let Ok(ms) = rest.trim().parse::<i64>() {
                            updated_ms = ms;
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("tags:") {
                        tags.extend(
                            rest.split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                        );
                    } else if let Some(rest) = trimmed.strip_prefix("flags:") {
                        flags.extend(
                            rest.split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                        );
                    } else if trimmed.starts_with("title:") {
                        // Stand-in metadata line; omitted from snippet.
                    } else if snippet.is_empty() && !trimmed.is_empty() {
                        snippet = trimmed.to_owned();
                    }
                }
                IndexEntry {
                    id,
                    path,
                    title,
                    size: u64::try_from(text.len()).unwrap_or(0),
                    mtime_ns: 0,
                    ino: 0,
                    created_ms: 0,
                    updated_ms,
                    tags,
                    fields: BTreeMap::new(),
                    links: Vec::new(),
                    link_predicates: BTreeMap::new(),
                    flags,
                    snippet,
                    order: NoteOrder::default(),
                }
            })
            .collect();
        Ok(IndexBuilder::from_entries(entries).snapshot())
    }

    fn source(&self, vault: &str, path: &str) -> Option<String> {
        let root = self.root(vault).ok()?;
        // As the shell's port reads (C-M1): never through a link at the note.
        keeper_core_adapter::vault_fs::read_inside(root, path).ok()
    }

    fn history(&self, vault: &str, path: &str, limit: u32) -> Result<Vec<Revision>, VaultError> {
        let root = self.root(vault)?;
        let file = root.join(".keeper").join("history.json");
        let raw = match std::fs::read_to_string(&file) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(VaultError::Unavailable(err.to_string())),
        };
        let mut map: HashMap<String, Vec<Revision>> =
            serde_json::from_str(&raw).map_err(|e| VaultError::Unavailable(e.to_string()))?;
        let mut revisions = map.remove(path).unwrap_or_default();
        revisions.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(revisions)
    }

    fn revision_text(&self, vault: &str, path: &str, rev: &str) -> Option<String> {
        let root = self.root(vault).ok()?;
        let file = root.join(".keeper").join("history_texts.json");
        match std::fs::read_to_string(&file) {
            Ok(raw) => {
                let map: HashMap<String, HashMap<String, String>> =
                    serde_json::from_str(&raw).ok()?;
                map.get(path)?.get(rev).cloned()
            }
            // Existing tests without per-revision bodies use the note's own open source.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => self.source(vault, path),
            Err(_) => None,
        }
    }

    fn revision_bytes(&self, vault: &str, path: &str, rev: &str) -> Option<Vec<u8>> {
        let root = self.root(vault).ok()?;
        let raw_file = root.join(".keeper").join("history_bytes").join(rev);
        if raw_file.is_file() {
            return std::fs::read(&raw_file).ok();
        }
        self.revision_text(vault, path, rev).map(String::into_bytes)
    }

    fn subfolder(&self, vault: &str) -> Option<String> {
        let root = self.root(vault).ok()?;
        std::fs::read_to_string(root.join(".keeper").join("subfolder"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    fn default_template(&self, vault: &str) -> Option<String> {
        let root = self.root(vault).ok()?;
        std::fs::read_to_string(root.join(".keeper").join("default_template"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// As the shell's port: read from the folder opened without following a
    /// link (`vault_fs`), refused when one is on the way.
    fn siblings(&self, vault: &str, dir: &str) -> Result<Vec<String>, VaultError> {
        let mut names = vault_fs::siblings(self.root(vault)?, dir)?;
        names.sort();
        Ok(names)
    }

    fn today(&self) -> String {
        TODAY.to_owned()
    }

    fn now_ms(&self) -> i64 {
        sessions::now_ms()
    }

    fn create(&self, vault: &str, input: &CreateInput) -> Result<CreateAnswer, VaultError> {
        let root = self.root(vault)?;
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                input
                    .body
                    .as_deref()
                    .and_then(|b| b.lines().map(str::trim).find(|l| !l.is_empty()))
            })
            .unwrap_or("Untitled")
            .to_owned();
        let dir = input.dest.as_deref().unwrap_or("").trim_matches('/');
        // As the shell's create: the folder is contained before it is listed.
        vault_fs::landed(root, dir)?;
        let siblings = self.siblings(vault, dir)?;
        let filename = note_filename(&title, TODAY, &siblings);
        let path = if dir.is_empty() {
            filename
        } else {
            format!("{dir}/{filename}")
        };
        let mut content = format!("title: {title}\ntags: {}\n\n", input.tags.join(", "));
        if let Some(tpl) = input.template.as_deref() {
            // As the shell's template read: only where it lands inside.
            if let Ok(tpl_text) = vault_fs::read_inside(root, tpl) {
                content.push_str(&tpl_text);
                if !tpl_text.is_empty()
                    && !tpl_text.ends_with('\n')
                    && input.body.as_deref().is_some_and(|b| !b.is_empty())
                {
                    content.push('\n');
                }
            }
        }
        if let Some(body) = input.body.as_deref() {
            content.push_str(body);
        }
        run_install_hook(root, &path);
        vault_fs::create_new(root, &path, content.as_bytes())?;
        let note = path.strip_suffix(".md").unwrap_or(&path).to_owned();
        Ok(CreateAnswer {
            note: NoteRef {
                vault: vault.to_owned(),
                note,
                path,
                title,
            },
            notices: Vec::new(),
        })
    }

    fn trash(&self, vault: &str, path: &str) -> Result<(), VaultError> {
        static GRAVE: AtomicU64 = AtomicU64::new(0);
        let root = self.root(vault)?;
        let grave = GRAVE.fetch_add(1, Ordering::Relaxed).to_string();
        vault_fs::trash(root, path, &grave).map(|_| ())
    }

    fn rename(&self, vault: &str, from: &str, to: &str) -> Result<(), VaultError> {
        let root = self.root(vault)?;
        if from == to {
            return Ok(());
        }
        run_install_hook(root, to);
        vault_fs::move_no_replace(root, from, to).map(|_| ())
    }
}

/// Snapshot every file under `root` recursively (relative path with `/` to
/// bytes), for checking that a call wrote nothing.
pub fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                if let Ok(rel) = path.strip_prefix(base) {
                    let key = rel
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    if let Ok(bytes) = std::fs::read(&path) {
                        out.insert(key, bytes);
                    }
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

struct TestShut;

impl keeper_core_adapter::notes::Shut for TestShut {
    fn open_text(&self, text: &str) -> bool {
        keeper_core_adapter::notes::open_text(text)
    }

    fn left_out(
        &self,
        _: &str,
        _: Option<&str>,
        _: &[&str],
    ) -> Result<std::collections::HashSet<String>, keeper_core_adapter::notes::ShutError> {
        Ok(std::collections::HashSet::new())
    }
}

/// keeper's runtime with the adapter's modules over `world`'s `Hq` and
/// `vaults`, behind the wire dispatcher on `host`.
pub fn compose(
    world: &World,
    vaults: Arc<dyn NotesVaults>,
    host: Arc<TestHost>,
) -> (Runtime, WireDispatcher) {
    compose_with_shut(world, vaults, host, Arc::new(TestShut))
}

/// Like [`compose`], with a caller-provided [`keeper_core_adapter::notes::Shut`]
/// for testing drive/graph-backed vault folder checks in embedded mode.
pub fn compose_with_shut(
    world: &World,
    vaults: Arc<dyn NotesVaults>,
    host: Arc<TestHost>,
    shut: Arc<dyn keeper_core_adapter::notes::Shut>,
) -> (Runtime, WireDispatcher) {
    let info = AppInfo {
        version: "0.0.0-test".into(),
        build: "test".into(),
        snapshot_digest: "test".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    // The vaults `notes.vaults` answers: the ones the dispatcher reaches.
    let reacher = Arc::clone(&host);
    let reach: Reach = Arc::new(move || reacher.vaults());
    let modules: Vec<Arc<dyn Module>> = vec![
        app_module(),
        Arc::new(SessionsModule::new(
            Arc::clone(&world.hq),
            SERVER.to_owned(),
        )),
        Arc::new(keeper_core_adapter::agents::AgentsModule::new(
            Arc::clone(&world.hq),
            SERVER.to_owned(),
        )),
        Arc::new(keeper_core_adapter::agents::HqModule::new(
            Arc::clone(&world.hq),
            SERVER.to_owned(),
        )),
        Arc::new(NotesModule::new(vaults, reach).behind(shut)),
    ];
    let (runtime, _) = Runtime::build(info, modules).expect("the composition starts");
    let dispatcher = runtime.wire_dispatcher(host);
    (runtime, dispatcher)
}

pub fn target(domain: &str) -> Value {
    json!({"server": SERVER, "domain": domain})
}
