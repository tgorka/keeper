//! What keeper's core lends the companion (CO/AD-3): the one state of the
//! module per [`crate::Core`], the person's own server through its provider,
//! and the ports both stand on — the switch and history's memory over
//! `wire/state.db`, keeper's redactor, its secret store, and the drives of the
//! `Hq` the core is bound to.
//!
//! [`CompanionHost`] is made once, when the core starts. Every composition of
//! the module — the start's, each binding's, Settings' transient one — is over
//! its one [`Companion`], so a binding never drops a connection or a list;
//! [`crate::Core::follow_companion`] starts and stops it with the switch.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use keeper_companion::module::CompanionModule;
use keeper_companion::{Companion, Lent, Notice};
use keeper_files::read_only::{
    verified_drives_cancellable, DomainBindings, ManifestView, ReadOnlyDrives,
};
use keeper_files::readers::HeldDriveRow;
use keeper_files::{FilesError, Layout};
use keeper_files_api::roles::{FilesRef, SESSIONS};
use keeper_files_api::rows::{Entry as FileEntry, Kind as EntryKind, Lifecycle as EntryLifecycle};
use keeper_graph::protocol::{file_ref, is_ulid, locator};
use keeper_hq_client::Hq;
use keeper_link_api::{Link, Resource};
use keeper_ports::companion::{
    is_forbidden_subject_escape, AboutDriveCandidate, AboutDriveError, AboutDriveRelation,
    AboutDriveReply, AboutDriveTarget, AboutSavedSelf, AboutSourceFreshness, AboutSubjectLink,
    BoxFuture, Clock, CompanionServer, Consent, ConsentScope, DriveError, DriveFacts, Drives,
    History, NeighbourDriveQuery, NeighbourDriveReply, NeighbourFileRequest, NeighbourNoteRequest,
    NeighbourNoteTarget, Redacted, Redactor, ResolvedNeighbourKind, ResolvedNeighbourNode,
    ResolvedNeighbourSubject, SecretError, Secrets, SessionFile, SourceLook, StoreError, Switch,
    Written, ABOUT_SUBJECT_MAX_BYTES,
};
use keeper_ports::{Replica, ReplicaError, Source};
use keeper_runtime_api::Module;
use rusqlite::{params, OptionalExtension as _, Row};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use crate::desktop::Shell;
use crate::desktop::StateHandle;
use crate::state::StateStore;

/// The person's companion server as this install finds it, or `None` where
/// keeper has no provider for it. Reads this process's environment and
/// nothing else; the secret store is asked only once the person connects.
#[must_use]
pub fn this_install() -> Option<Arc<dyn CompanionServer>> {
    keeper_t3::server(keeper_t3::Config {
        environment: keeper_t3::Environment::of_this_process(dirs::home_dir()),
        secrets: Arc::new(KeeperSecrets(crate::secrets::this_install())),
        clock: Arc::new(SystemClock),
    })
}

/// The companion module's one state, and the drives it is told of at each
/// binding.
pub(crate) struct CompanionHost {
    companion: Arc<Companion>,
    drives: Arc<HqDrives>,
    has_server: bool,
    bound_notify: tokio::sync::watch::Sender<u64>,
    watch_worker_permit: Arc<tokio::sync::Semaphore>,
    #[cfg(test)]
    watch_synced: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    watch_cancelled: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    watch_switch_resubscribed: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    watch_permit_waiting: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    watch_pass_gate: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl CompanionHost {
    /// The module over `server`, its switch and memory in `state`'s store. A
    /// process with no store of its own (keeper's window attached to
    /// `keeperd`) has the switch off for good.
    pub(crate) fn new(
        state: Option<StateHandle>,
        server: Option<Arc<dyn CompanionServer>>,
    ) -> Self {
        Self::at_clock(state, server, Arc::new(SystemClock))
    }

    fn at_clock(
        state: Option<StateHandle>,
        server: Option<Arc<dyn CompanionServer>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let has_server = server.is_some();
        let drives = Arc::new(HqDrives::default());
        let companion = Companion::new(Lent {
            server,
            switch: Arc::new(StateSwitch(state.clone())),
            redactor: Arc::new(KeeperRedactor),
            clock,
            history: Arc::new(StateHistory(state)),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });
        Self {
            companion,
            drives,
            has_server,
            bound_notify: tokio::sync::watch::Sender::new(0),
            watch_worker_permit: Arc::new(tokio::sync::Semaphore::new(1)),
            #[cfg(test)]
            watch_synced: tokio::sync::watch::Sender::new(0),
            #[cfg(test)]
            watch_cancelled: tokio::sync::watch::Sender::new(0),
            #[cfg(test)]
            watch_switch_resubscribed: tokio::sync::watch::Sender::new(0),
            #[cfg(test)]
            watch_permit_waiting: tokio::sync::watch::Sender::new(0),
            #[cfg(test)]
            watch_pass_gate: std::sync::Mutex::new(None),
        }
    }

    /// The module for one composition.
    pub(crate) fn module(&self) -> Arc<dyn Module> {
        Arc::new(CompanionModule::new(Arc::clone(&self.companion)))
    }

    /// The core is bound to what `shell` holds now: history looks at its
    /// drives again, and cached/in-flight neighbour work is invalidated.
    pub(crate) fn bound(&self, shell: &Arc<dyn Shell>) {
        self.drives.set_shell(Arc::clone(shell));
        let _ = self.drives.sync_keyed_generation();
        self.bound_notify.send_modify(|n| *n = n.wrapping_add(1));
        self.drives_changed();
    }

    /// Structural local drive bindings, held domains, or shell binding changed:
    /// invalidate companion neighbour work, tell history, and raise the
    /// companion drives revision.
    pub(crate) fn drives_changed(&self) {
        self.drives.discard_about_map_entry();
        self.companion.neighbours_rebound();
        self.companion.notices().say(Notice::DrivesChanged);
        let _ = self.companion.notices().drives_moved();
    }

    /// Pure replica file/graph visibility changed: invalidate companion
    /// neighbour work and raise the companion drives revision without waking
    /// the companion history sweep, and without forgetting which conversations
    /// were found: anybody's edit of any note comes here.
    pub(crate) fn visibility_changed(&self) {
        self.drives.discard_about_map_entry();
        self.companion.neighbours_rows_changed();
        let _ = self.companion.notices().drives_moved();
    }

    /// The T3 environment the companion is connected to, while it knows one:
    /// what goes with a conversation T3 named to who draws a panel (A2UI/AD-19).
    /// It holds nothing of the companion open.
    pub(crate) fn t3_environment(&self) -> keeper_a2ui::T3Environment {
        let companion = Arc::downgrade(&self.companion);
        Arc::new(move || companion.upgrade().and_then(|one| one.environment()))
    }

    pub(crate) fn companion(&self) -> &Arc<Companion> {
        &self.companion
    }

    pub(crate) fn has_server(&self) -> bool {
        self.has_server
    }

    #[cfg(test)]
    pub(crate) fn watch_synced(&self) -> tokio::sync::watch::Receiver<u64> {
        self.watch_synced.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn watch_cancelled(&self) -> tokio::sync::watch::Receiver<u64> {
        self.watch_cancelled.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn watch_switch_resubscribed(&self) -> tokio::sync::watch::Receiver<u64> {
        self.watch_switch_resubscribed.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn watch_permit_waiting(&self) -> tokio::sync::watch::Receiver<u64> {
        self.watch_permit_waiting.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn enable_watch_pass_gate(&self) -> Arc<tokio::sync::Notify> {
        let gate = Arc::new(tokio::sync::Notify::new());
        *self
            .watch_pass_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&gate));
        gate
    }

    #[cfg(test)]
    fn test_watch_pass_gate(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.watch_pass_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Watch the bound `Hq` for held-domain additions/removals, local binding
    /// changes, physical mount/marker/volume availability, external local-store
    /// metadata changes, and replica-only file/graph visibility changes
    /// (`files_head`, `files_entries`, `files_entry_sources`, `kg_file_refs`,
    /// `kg_nodes`) so viewing windows receive a distinct `drives_revision` bump
    /// even when `held_drives` and `kg_nodes` did not change. Suspends
    /// completely while Companion is off and cooperatively cancels any
    /// in-progress scan while preserving single-worker ownership.
    pub(crate) async fn watch_drives(&self, quit: tokio::sync::watch::Receiver<bool>) {
        self.watch_drives_with_poll(quit, EXTERNAL_BINDINGS_POLL)
            .await;
    }

    async fn watch_drives_with_poll(
        &self,
        mut quit: tokio::sync::watch::Receiver<bool>,
        external_poll: Duration,
    ) {
        let mut bound_rx = self.bound_notify.subscribe();
        let mut last_fp: Option<WatchedFingerprint> = None;

        loop {
            if *quit.borrow() {
                return;
            }
            // Subscribe before reading `switched_on()` so no toggle falls between.
            let switch_changed = self.companion.switch_changed();
            if !self.companion.switched_on() {
                self.drives.clear_about_map_all();
                last_fp = None;
                tokio::select! {
                    biased;
                    _ = quit.wait_for(|done| *done) => return,
                    () = switch_changed => continue,
                }
            }

            bound_rx.mark_unchanged();
            let (binding_gen, bound) = self.drives.shell_state();
            let Some((_, hq)) = bound else {
                if let Some(prev) = last_fp {
                    if prev.structural != UNBOUND_WATCHED_FP.structural {
                        self.drives_changed();
                    } else if prev.replica_visibility != UNBOUND_WATCHED_FP.replica_visibility {
                        self.visibility_changed();
                    }
                }
                last_fp = Some(UNBOUND_WATCHED_FP);
                #[cfg(test)]
                self.watch_synced.send_modify(|n| *n = n.wrapping_add(1));
                let has_shell = self.drives.has_shell();
                tokio::select! {
                    biased;
                    _ = quit.wait_for(|done| *done) => return,
                    () = switch_changed => {}
                    changed = bound_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    () = tokio::time::sleep(LOOK_AGAIN), if has_shell => {}
                }
                continue;
            };
            drop(switch_changed);

            let mut hq_domains = hq.domains();
            let mut hq_changes = hq.changes();
            let mut hq_status = hq.status();
            let mut bindings_rx = keeper_files::read_only::subscribe_bindings_revision();
            let source_cache: Arc<std::sync::Mutex<HashMap<SourceVisibilityKey, CachedSourceSig>>> =
                Arc::new(std::sync::Mutex::new(HashMap::new()));

            loop {
                if *quit.borrow() {
                    return;
                }
                let switch_changed = self.companion.switch_changed();
                if !self.companion.switched_on() {
                    last_fp = None;
                    break;
                }
                hq_domains.mark_unchanged();
                hq_changes.mark_unchanged();
                hq_status.mark_unchanged();
                bindings_rx.mark_unchanged();

                // Single-worker permit: never spawn an overlapping blocking pass
                // if a previously cancelled pass is still finishing on a slow
                // volume or SQLite read.
                #[cfg(test)]
                self.watch_permit_waiting
                    .send_modify(|n| *n = n.wrapping_add(1));
                let permit = tokio::select! {
                    biased;
                    _ = quit.wait_for(|done| *done) => return,
                    () = switch_changed => {
                        if !self.companion.switched_on() {
                            last_fp = None;
                            break;
                        }
                        continue;
                    }
                    changed = bound_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    acquired = Arc::clone(&self.watch_worker_permit).acquire_owned() => {
                        match acquired {
                            Ok(permit) => permit,
                            Err(_) => return,
                        }
                    }
                };

                if !self.companion.switched_on() {
                    drop(permit);
                    last_fp = None;
                    break;
                }

                let hq_for_fp = Arc::clone(&hq);
                let drives_for_fp = Arc::clone(&self.drives);
                let cache_for_fp = Arc::clone(&source_cache);
                let cancelled = Arc::new(AtomicBool::new(false));
                let cancel_flag = Arc::clone(&cancelled);
                let mut handle = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let mut cache = cache_for_fp.lock().unwrap_or_else(PoisonError::into_inner);
                    let fp = compute_visibility_fingerprint(
                        binding_gen,
                        &drives_for_fp,
                        &hq_for_fp,
                        &mut cache,
                        &cancel_flag,
                    );
                    drop(cache);
                    drop(_permit);
                    fp
                });

                enum ScanOutcome {
                    Done(Option<VisibilityFingerprint>),
                    CancelledOff,
                    Rebind(bool),
                    Quit,
                }
                let outcome = loop {
                    // Subscribe before reading `switched_on()` on every turn so
                    // an OFF transition during the blocking pass always wakes
                    // and cancels it.
                    let scan_switch_changed = self.companion.switch_changed();
                    if !self.companion.switched_on() {
                        break ScanOutcome::CancelledOff;
                    }
                    #[cfg(test)]
                    self.watch_switch_resubscribed
                        .send_modify(|n| *n = n.wrapping_add(1));
                    let step = tokio::select! {
                        biased;
                        _ = quit.wait_for(|done| *done) => Some(ScanOutcome::Quit),
                        () = scan_switch_changed => None,
                        changed = bound_rx.changed() => Some(ScanOutcome::Rebind(changed.is_err())),
                        joined = &mut handle => match joined {
                            Ok(fp) => Some(ScanOutcome::Done(fp)),
                            Err(_) => Some(ScanOutcome::Quit),
                        },
                    };
                    if let Some(outcome) = step {
                        break outcome;
                    }
                };
                let next_fp = match outcome {
                    ScanOutcome::Quit => {
                        cancelled.store(true, Ordering::Release);
                        return;
                    }
                    ScanOutcome::CancelledOff => {
                        cancelled.store(true, Ordering::Release);
                        #[cfg(test)]
                        self.watch_cancelled.send_modify(|n| *n = n.wrapping_add(1));
                        last_fp = None;
                        break;
                    }
                    ScanOutcome::Rebind(err) => {
                        cancelled.store(true, Ordering::Release);
                        if err {
                            return;
                        }
                        break;
                    }
                    ScanOutcome::Done(Some(fp)) => fp,
                    ScanOutcome::Done(None) => {
                        if self.drives.live.binding_gen.load(Ordering::SeqCst) != binding_gen {
                            break;
                        }
                        continue;
                    }
                };

                if *quit.borrow() {
                    return;
                }
                let idle_switch_changed = self.companion.switch_changed();
                if !self.companion.switched_on() {
                    last_fp = None;
                    break;
                }
                let Some((mount_change_seq, mount_changed_since_prior)) = self
                    .drives
                    .record_watcher_mount(binding_gen, &hq, next_fp.mount_digest)
                else {
                    break;
                };
                let next_watched = WatchedFingerprint {
                    structural: next_fp.structural,
                    mount_change_seq,
                    replica_visibility: next_fp.replica_visibility,
                };
                if let Some(prev) = last_fp {
                    if prev.structural != next_watched.structural
                        || prev.mount_change_seq != next_watched.mount_change_seq
                        || mount_changed_since_prior
                    {
                        self.drives_changed();
                    } else if prev.replica_visibility != next_watched.replica_visibility {
                        self.visibility_changed();
                    }
                } else if mount_changed_since_prior {
                    self.drives_changed();
                }
                last_fp = Some(next_watched);
                #[cfg(test)]
                self.watch_synced.send_modify(|n| *n = n.wrapping_add(1));

                #[cfg(test)]
                if let Some(gate) = self.test_watch_pass_gate() {
                    tokio::select! {
                        biased;
                        _ = quit.wait_for(|done| *done) => return,
                        () = idle_switch_changed => {
                            if !self.companion.switched_on() {
                                last_fp = None;
                                break;
                            }
                        }
                        () = gate.notified() => {}
                    }
                    continue;
                }

                tokio::select! {
                    biased;
                    _ = quit.wait_for(|done| *done) => return,
                    () = idle_switch_changed => {
                        if !self.companion.switched_on() {
                            last_fp = None;
                            break;
                        }
                    }
                    changed = bound_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    changed = hq_domains.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    changed = hq_changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    changed = hq_status.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    changed = bindings_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(external_poll) => {}
                }
            }
        }
    }
}

/// keeper's redactor: an implementation crate may not import keeper-core.
struct KeeperRedactor;

impl Redactor for KeeperRedactor {
    fn redact(&self, text: &str) -> Redacted {
        let redacted = keeper_agents::redact::redact_secrets(text);
        Redacted {
            count: u32::try_from(redacted.found.len()).unwrap_or(u32::MAX),
            text: redacted.text,
        }
    }
}

struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
}

/// keeper's secret store as the provider's port names it.
struct KeeperSecrets(Arc<dyn crate::secrets::Secrets>);

impl Secrets for KeeperSecrets {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        self.0.get(key).map_err(|error| SecretError(error.0))
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.0.set(key, value).map_err(|error| SecretError(error.0))
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.0.delete(key).map_err(|error| SecretError(error.0))
    }
}

/// How often an embedded app that does not hold the data directory yet looks
/// whether it does now.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// How often an active companion drive watcher looks for what no signal tells
/// of: a mount or its marker gone or back, a binding store that another program
/// changed, and the keyed lock.
const EXTERNAL_BINDINGS_POLL: Duration = Duration::from_secs(5);

/// `companion.enabled` in `wire/state.db`, read at every call: off while the
/// slot is empty (the lock is not held) or this process has none (CO/AD-2).
struct StateSwitch(Option<StateHandle>);

impl Switch for StateSwitch {
    fn on(&self) -> bool {
        companion_on(self.0.as_ref())
    }

    fn changed(&self) -> BoxFuture<'static, ()> {
        let Some(slot) = self.0.clone() else {
            return Box::pin(std::future::pending());
        };
        let Some(store) = slot.get() else {
            return Box::pin(async move {
                while slot.get().is_none() {
                    tokio::time::sleep(LOOK_AGAIN).await;
                }
            });
        };
        let mut writes = store.changes();
        Box::pin(async move {
            if writes.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }

    fn generation(&self) -> u64 {
        self.0
            .as_ref()
            .and_then(StateHandle::get)
            .map_or(0, |store| store.switch_generation())
    }
}

#[must_use]
pub(crate) fn companion_on(state: Option<&StateHandle>) -> bool {
    state
        .and_then(StateHandle::get)
        .is_some_and(|store| store.companion_on())
}

/// History's memory in `wire/state.db`, beside the switch: what is kept is
/// this device's, and no file or home document says it (CO/AD-13).
struct StateHistory(Option<StateHandle>);

/// The tables of [`StateHistory`].
const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS companion_consents(
        environment TEXT NOT NULL,
        -- the project's id, or '' for every project
        project TEXT NOT NULL,
        drive TEXT NOT NULL,
        readers TEXT NOT NULL,
        since_ms INTEGER NOT NULL,
        PRIMARY KEY (environment, project)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS companion_written(
        environment TEXT NOT NULL,
        thread TEXT NOT NULL,
        drive TEXT NOT NULL,
        session TEXT NOT NULL,
        file TEXT NOT NULL,
        part INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        through TEXT NOT NULL,
        yes_ms INTEGER NOT NULL,
        PRIMARY KEY (environment, thread)) WITHOUT ROWID;";

/// What a table made by an earlier keeper lacks: what a chosen project is
/// called, or nothing where nobody said it.
const PROJECT_TITLE: &str =
    "ALTER TABLE companion_consents ADD COLUMN title TEXT NOT NULL DEFAULT ''";

/// Bring [`StateHistory`]'s tables up, when the store opens.
pub(crate) fn tables(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)?;
    let titled = conn
        .prepare("SELECT 1 FROM pragma_table_info('companion_consents') WHERE name = 'title'")?
        .exists([])?;
    if titled {
        Ok(())
    } else {
        conn.execute_batch(PROJECT_TITLE)
    }
}

const WRITTEN: &str = "thread, drive, session, file, part, sha256, through, yes_ms";

fn written_row(row: &Row<'_>) -> rusqlite::Result<(String, Written)> {
    Ok((
        row.get(0)?,
        Written {
            drive: row.get(1)?,
            session: row.get(2)?,
            file: row.get(3)?,
            part: row.get(4)?,
            sha256: row.get(5)?,
            through: row.get(6)?,
            // No yes was given before all dates: such a row is under none.
            yes_ms: u64::try_from(row.get::<_, i64>(7)?).unwrap_or(u64::MAX),
        },
    ))
}

/// How a scope is stored: a project's id, or nothing for every project.
fn project_of(scope: &ConsentScope) -> Result<&str, StoreError> {
    match scope {
        ConsentScope::All => Ok(""),
        ConsentScope::Project(id) if id.is_empty() => {
            Err(StoreError("a project with no id".to_owned()))
        }
        ConsentScope::Project(id) => Ok(id),
    }
}

impl StateHistory {
    fn store(&self) -> Result<Arc<StateStore>, StoreError> {
        self.0
            .as_ref()
            .and_then(StateHandle::get)
            .ok_or_else(|| StoreError("keeper does not hold this data directory yet".to_owned()))
    }

    fn sql<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        self.store()?
            .sql(f)
            .map_err(|error| StoreError(error.to_string()))
    }
}

impl History for StateHistory {
    fn homes(&self) -> Result<Vec<String>, StoreError> {
        self.sql(|conn| {
            conn.prepare(
                "SELECT DISTINCT environment FROM companion_consents ORDER BY environment",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
        })
    }

    fn consents(&self, environment: &str) -> Result<Vec<Consent>, StoreError> {
        let rows = self.sql(|conn| {
            conn.prepare(
                "SELECT project, drive, readers, since_ms, title FROM companion_consents \
                 WHERE environment = ?1 ORDER BY project = '', project",
            )?
            .query_map([environment], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.into_iter()
            .map(|(project, drive, readers, since_ms, title)| {
                Ok(Consent {
                    project_title: Some(title).filter(|title| !title.is_empty()),
                    scope: if project.is_empty() {
                        ConsentScope::All
                    } else {
                        ConsentScope::Project(project)
                    },
                    drive,
                    // Readers that do not read are not "nobody": the choice
                    // is refused rather than matched against an empty list.
                    readers: serde_json::from_str(&readers)
                        .map_err(|error| StoreError(error.to_string()))?,
                    // Nor is a date before all dates "since ever": every
                    // conversation would be begun after it.
                    since_ms: u64::try_from(since_ms)
                        .map_err(|_| StoreError(format!("a choice made at {since_ms}")))?,
                })
            })
            .collect()
    }

    fn set_consent(&self, environment: &str, consent: &Consent) -> Result<(), StoreError> {
        let project = project_of(&consent.scope)?;
        let readers = serde_json::to_string(&consent.readers)
            .map_err(|error| StoreError(error.to_string()))?;
        let since_ms = i64::try_from(consent.since_ms)
            .map_err(|_| StoreError(format!("a choice made at {}", consent.since_ms)))?;
        let title = consent.project_title.as_deref().unwrap_or_default();
        self.sql(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO companion_consents \
                 (environment, project, drive, readers, since_ms, title) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    environment,
                    project,
                    consent.drive,
                    readers,
                    since_ms,
                    title
                ],
            )
        })
        .map(drop)
    }

    fn name_project(
        &self,
        environment: &str,
        project: &str,
        title: &str,
    ) -> Result<(), StoreError> {
        // Nothing is every project's own key, which is called nothing.
        let project = project_of(&ConsentScope::Project(project.to_owned()))?.to_owned();
        self.sql(|conn| {
            conn.execute(
                "UPDATE companion_consents SET title = ?3 WHERE environment = ?1 AND project = ?2",
                [environment, &project, title],
            )
        })
        .map(drop)
    }

    fn remove_consent(&self, environment: &str, scope: &ConsentScope) -> Result<bool, StoreError> {
        let project = project_of(scope)?;
        self.sql(|conn| {
            conn.execute(
                "DELETE FROM companion_consents WHERE environment = ?1 AND project = ?2",
                [environment, project],
            )
        })
        .map(|removed| removed > 0)
    }

    fn written(&self, environment: &str, thread_id: &str) -> Result<Option<Written>, StoreError> {
        self.sql(|conn| {
            conn.prepare_cached(&format!(
                "SELECT {WRITTEN} FROM companion_written WHERE environment = ?1 AND thread = ?2"
            ))?
            .query_row([environment, thread_id], written_row)
            .optional()
        })
        .map(|row| row.map(|(_, written)| written))
    }

    fn all_written(&self, environment: &str) -> Result<Vec<(String, Written)>, StoreError> {
        self.sql(|conn| {
            conn.prepare(&format!(
                "SELECT {WRITTEN} FROM companion_written WHERE environment = ?1 ORDER BY thread"
            ))?
            .query_map([environment], written_row)?
            .collect()
        })
    }

    fn put_written(
        &self,
        environment: &str,
        thread_id: &str,
        written: &Written,
    ) -> Result<(), StoreError> {
        let yes_ms = i64::try_from(written.yes_ms)
            .map_err(|_| StoreError(format!("a choice made at {}", written.yes_ms)))?;
        self.sql(|conn| {
            conn.execute(
                &format!(
                    "INSERT OR REPLACE INTO companion_written (environment, {WRITTEN}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
                ),
                params![
                    environment,
                    thread_id,
                    written.drive,
                    written.session,
                    written.file,
                    written.part,
                    written.sha256,
                    written.through,
                    yes_ms
                ],
            )
        })
        .map(drop)
    }

    fn forget_written(&self, environment: &str, thread_id: &str) -> Result<(), StoreError> {
        self.sql(|conn| {
            conn.execute(
                "DELETE FROM companion_written WHERE environment = ?1 AND thread = ?2",
                [environment, thread_id],
            )
        })
        .map(drop)
    }
}

type BoundHq = (Arc<dyn Shell>, Arc<Hq>);

#[cfg(test)]
type TestAboutMapResult = Result<(HashMap<String, Vec<String>>, bool, usize), AboutDriveError>;

#[cfg(test)]
type AfterMarkerHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
type AboutClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

#[cfg(test)]
type AboutBatchHook = Arc<dyn Fn(usize) + Send + Sync>;

/// Maximum saved candidates admitted per candidate source (`okf:links_to` and
/// `t3_about`), queried with `+ 1` sentinel so cuts set `partial = true`.
const ABOUT_CANDIDATE_CAP: usize = 64;
/// Keyset page size when lazily scanning `kg_nodes` for `t3_about` arrays.
const ABOUT_MAP_BATCH_SIZE: usize = 256;
/// Maximum `kg_nodes` rows visited in one lazy `t3_about` map build pass.
const ABOUT_MAP_MAX_ROWS: usize = 8_192;
/// Maximum canonical `(uri -> saved_node_id)` associations kept in RAM.
const ABOUT_MAP_MAX_ASSOCIATIONS: usize = 1_024;
/// Maximum in-RAM footprint of the lazy per-source `t3_about` map (256 KiB).
const ABOUT_MAP_MAX_RAM_BYTES: usize = 256 * 1024;
/// Maximum total projected bytes read across one cold `t3_about` map pass (4 MiB).
const ABOUT_MAP_MAX_PROJECTED_BYTES: usize = 4 * 1024 * 1024;
/// Maximum projected UTF-8 byte length of `id` crossing the replica port in a
/// `t3_about` scan batch (every valid ULID is 26 bytes).
const ABOUT_MAX_PROJECTED_ID_BYTES: usize = 128;
/// Maximum projected UTF-8 byte length of a `t3_about` JSON array crossing the
/// replica port (8 KiB).
const ABOUT_MAX_PROJECTED_ARRAY_BYTES: usize = 8_192;
/// Conservative per-row port framing overhead charged alongside JSON-encoded
/// `id_proj` and `t3_about` bytes so batch `LIMIT` never allows a page to
/// overshoot 4 MiB.
const ABOUT_ROW_OVERHEAD_BYTES: usize = 64;
/// Worst-case JSON-encoded port bytes of a single row in `build_about_metadata_map`:
/// `id_proj` (`<= 128` bytes, worst-case 6x control escaping = 768) + `t3_about`
/// (`<= 8,192` bytes of valid SQLite JSON text, worst-case 2x quote/backslash
/// escaping = 16,384) + framing overhead (`64`) = `17,216` bytes.
const ABOUT_MAX_PER_ROW_PROJECTED_BYTES: usize = ABOUT_MAX_PROJECTED_ID_BYTES * 6
    + ABOUT_MAX_PROJECTED_ARRAY_BYTES * 2
    + ABOUT_ROW_OVERHEAD_BYTES;
/// Conservative per-heap-allocation overhead charged for retained RAM accounting.
const ABOUT_ALLOC_OVERHEAD: usize = 16;
/// Initial keyset page SQL for the lazy `t3_about` metadata scan over `kg_nodes`.
/// Uses a distinct alias (`id_proj`) for the bounded projection and orders by
/// physical `n.id ASC` so SQLite traverses the primary-key index directly with
/// zero temporary B-tree sort.
pub(crate) const ABOUT_MAP_FIRST_SQL: &str = "SELECT \
     CASE WHEN length(CAST(n.id AS BLOB)) > 128 THEN '__cut__' ELSE n.id END AS id_proj, \
     CASE \
       WHEN n.kind != 'Resource' OR n.lifecycle != 'active' \
            OR (n.merged_into_id IS NOT NULL AND n.merged_into_id != '') THEN NULL \
       WHEN NOT json_valid(n.properties) THEN '__malformed__' \
       WHEN json_type(n.properties, '$.\"okf:extra\".\"t3_about\"') IS NULL THEN NULL \
       WHEN json_type(n.properties, '$.\"okf:extra\".\"t3_about\"') != 'array' THEN '__malformed__' \
       WHEN length(CAST(json_extract(n.properties, '$.\"okf:extra\".\"t3_about\"') AS BLOB)) > 8192 THEN '__cut__' \
       ELSE json_extract(n.properties, '$.\"okf:extra\".\"t3_about\"') \
     END AS t3_about \
     FROM kg_nodes AS n \
     WHERE n.graph = ?1 \
     ORDER BY n.id ASC \
     LIMIT ?2";
/// Cursor keyset page SQL for the lazy `t3_about` metadata scan over `kg_nodes`.
/// Filters and orders by physical `n.id` while projecting bounded `id_proj`.
pub(crate) const ABOUT_MAP_NEXT_SQL: &str = "SELECT \
     CASE WHEN length(CAST(n.id AS BLOB)) > 128 THEN '__cut__' ELSE n.id END AS id_proj, \
     CASE \
       WHEN n.kind != 'Resource' OR n.lifecycle != 'active' \
            OR (n.merged_into_id IS NOT NULL AND n.merged_into_id != '') THEN NULL \
       WHEN NOT json_valid(n.properties) THEN '__malformed__' \
       WHEN json_type(n.properties, '$.\"okf:extra\".\"t3_about\"') IS NULL THEN NULL \
       WHEN json_type(n.properties, '$.\"okf:extra\".\"t3_about\"') != 'array' THEN '__malformed__' \
       WHEN length(CAST(json_extract(n.properties, '$.\"okf:extra\".\"t3_about\"') AS BLOB)) > 8192 THEN '__cut__' \
       ELSE json_extract(n.properties, '$.\"okf:extra\".\"t3_about\"') \
     END AS t3_about \
     FROM kg_nodes AS n \
     WHERE n.graph = ?1 AND n.id > ?2 \
     ORDER BY n.id ASC \
     LIMIT ?3";
/// Minimum cooldown between `t3_about` map rebuilds for the same source during
/// churn (5 seconds): during cooldown return verified edges/live with `partial = true`,
/// never stale metadata.
const ABOUT_MAP_REBUILD_COOLDOWN_MS: u64 = 5_000;
/// Batch size for `json_each` bound-parameter re-verification queries.
const ABOUT_SQL_BATCH_SIZE: usize = 64;
/// SQL sentinel returned when a node's `t3_about` array exceeds 8 KiB before
/// crossing the replica port.
const ABOUT_SENTINEL_CUT: &str = "__cut__";
/// SQL sentinel returned when a node's `properties` or `t3_about` is malformed.
const ABOUT_SENTINEL_MALFORMED: &str = "__malformed__";

/// Identity of one bound domain source for per-source rebuild cooldown tracking.
#[derive(Clone, PartialEq, Eq, Hash)]
struct AboutSourceId {
    server: String,
    domain: String,
    actor: String,
    client: String,
}

/// Exact stamp keying the one lazy in-RAM `t3_about` map on [`HqDrives`].
struct AboutSourceStamp {
    binding_gen: u64,
    hq: Weak<Hq>,
    keyed_gen: u64,
    bindings_rev: u64,
    server: String,
    domain: String,
    actor: String,
    client: String,
    replica: Weak<dyn Replica>,
    source_write_gen: u64,
}

impl AboutSourceStamp {
    fn matches(
        &self,
        snap: &NeighbourStateSnapshot,
        source: &Source,
        source_write_gen: u64,
    ) -> bool {
        self.binding_gen == snap.binding_gen
            && self.keyed_gen == snap.keyed_gen
            && self.bindings_rev == snap.bindings_rev
            && self.server == snap.server
            && self.domain == source.database
            && self.actor == source.actor
            && self.client == source.client
            && self.source_write_gen == source_write_gen
            && self
                .hq
                .upgrade()
                .is_some_and(|prev| Arc::ptr_eq(&prev, &snap.hq))
            && self
                .replica
                .upgrade()
                .is_some_and(|prev| Arc::ptr_eq(&prev, &source.replica))
    }
}

/// One bounded, lazy in-RAM map from canonical `keeper://d/<domain>/node/<id>`
/// URIs to saved `node_id`s ONLY (zero titles, bodies, paths, or thread IDs).
struct AboutMapEntry {
    stamp: AboutSourceStamp,
    by_uri: HashMap<String, Vec<String>>,
    partial: bool,
}

#[derive(Default)]
struct AboutMapCache {
    entry: Option<AboutMapEntry>,
    last_rebuild_ms: HashMap<AboutSourceId, u64>,
}

fn monotonic_now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
    u64::try_from(elapsed).unwrap_or(u64::MAX)
}

/// Shared in-memory tracker of completed verified mount digests across the
/// foreground neighbour snapshot and the background drive watcher, scoped to
/// one `(binding_gen, Hq)` pair. Prevents ABA blind spots where a foreground
/// lookup observes a temporarily restored or missing mount between two watcher
/// polls (or before the watcher's first baseline) and the mount reverts before
/// the next poll.
#[derive(Default)]
struct MountObservationState {
    binding_gen: u64,
    hq: Weak<Hq>,
    last_digest: Option<[u8; 32]>,
    change_seq: u64,
    /// Monotonic counter advanced whenever the watcher commits a changed or
    /// newly scoped mount observation, so a foreground snapshot that began
    /// before that commit cannot overwrite it even before cancellation flags
    /// propagate.
    watcher_commit_seq: u64,
    pending_foreground_change: bool,
}

/// Shared in-memory live binding/mount state of [`HqDrives`], held behind an
/// `Arc` so [`HqAboutSourceFreshness`] can hold a non-owning `Weak` handle and
/// synchronously re-verify source identity and atomic replica write generation
/// with zero blocking waits, zero disk I/O, and zero SQLite I/O.
#[derive(Default)]
struct HqDrivesLive {
    shell: RwLock<Option<Arc<dyn Shell>>>,
    binding_gen: AtomicU64,
    mount_obs: std::sync::Mutex<MountObservationState>,
    /// Atomic mirror of `mount_obs.change_seq` updated under `mount_obs`.
    mount_change_seq: AtomicU64,
    #[cfg(test)]
    extra_hqs: RwLock<Vec<Arc<Hq>>>,
}

impl HqDrivesLive {
    fn shell_state(&self) -> (u64, Option<BoundHq>) {
        let guard = self.shell.read().unwrap_or_else(PoisonError::into_inner);
        let binding_gen = self.binding_gen.load(Ordering::SeqCst);
        let shell = guard.clone();
        drop(guard);
        let bound = shell.and_then(|shell| {
            let hq = shell.hq()?;
            Some((shell, hq))
        });
        (binding_gen, bound)
    }

    /// Strictly non-blocking read of `(binding_gen, bound_hq)`. Returns `None`
    /// immediately if `shell` is write-locked.
    fn try_shell_state(&self) -> Option<(u64, Option<BoundHq>)> {
        let guard = match self.shell.try_read() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let binding_gen = self.binding_gen.load(Ordering::SeqCst);
        let shell = guard.clone();
        drop(guard);
        let bound = shell.and_then(|shell| {
            let hq = shell.hq()?;
            Some((shell, hq))
        });
        Some((binding_gen, bound))
    }

    /// Strictly non-blocking read of `mount_obs.change_seq`. Returns `None`
    /// immediately if `mount_obs` is currently locked by a mount update.
    fn try_mount_change_seq(&self) -> Option<u64> {
        let guard = match self.mount_obs.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        Some(guard.change_seq)
    }
}

/// Strictly synchronous, non-blocking, in-memory source freshness token
/// attached to [`HqDrives::about_node`] replies (Story 3.4). Performs zero
/// disk I/O, zero SQLite queries, zero blocking locks, and zero watch borrows;
/// safe to evaluate outside listing and leaf locks after all `.await` points
/// complete.
struct HqAboutSourceFreshness {
    live: Weak<HqDrivesLive>,
    binding_gen: u64,
    hq: Weak<Hq>,
    keyed_gen: u64,
    bindings_rev: u64,
    mount_change_seq: u64,
    server: String,
    target_hq: Weak<Hq>,
    target_server: String,
    domain: String,
    actor: String,
    client: String,
    replica: Weak<dyn Replica>,
    source_write_gen: u64,
}

impl AboutSourceFreshness for HqAboutSourceFreshness {
    fn look(&self) -> SourceLook {
        let Some(live) = self.live.upgrade() else {
            return SourceLook::Changed;
        };
        if live.binding_gen.load(Ordering::SeqCst) != self.binding_gen
            || keeper_keyed::generation() != self.keyed_gen
            || keeper_files::read_only::bindings_revision() != self.bindings_rev
            || live.mount_change_seq.load(Ordering::SeqCst) != self.mount_change_seq
        {
            return SourceLook::Changed;
        }
        match live.try_mount_change_seq() {
            None => return SourceLook::Held,
            Some(seq) if seq != self.mount_change_seq => return SourceLook::Changed,
            Some(_) => {}
        }
        let (Some(orig_hq), Some(orig_target_hq), Some(orig_replica)) = (
            self.hq.upgrade(),
            self.target_hq.upgrade(),
            self.replica.upgrade(),
        ) else {
            return SourceLook::Changed;
        };
        let Some((cur_gen, bound)) = live.try_shell_state() else {
            return SourceLook::Held;
        };
        let Some((_shell, cur_hq)) = bound else {
            return SourceLook::Changed;
        };
        if cur_gen != self.binding_gen || !Arc::ptr_eq(&cur_hq, &orig_hq) {
            return SourceLook::Changed;
        }
        let Some((cur_server, cur_sources)) = cur_hq.try_server_and_sources() else {
            return SourceLook::Held;
        };
        if cur_server != self.server {
            return SourceLook::Changed;
        }

        #[cfg_attr(not(test), allow(unused_mut))]
        let mut hq_sources: Vec<(Arc<Hq>, String, Vec<Source>)> =
            vec![(cur_hq, cur_server, cur_sources)];
        #[cfg(test)]
        {
            let extras = match live.extra_hqs.try_read() {
                Ok(guard) => guard.clone(),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().clone(),
                Err(std::sync::TryLockError::WouldBlock) => return SourceLook::Held,
            };
            for extra in extras {
                let Some((extra_srv, extra_sources)) = extra.try_server_and_sources() else {
                    return SourceLook::Held;
                };
                hq_sources.push((extra, extra_srv, extra_sources));
            }
        }

        let mut matched: Option<(Arc<Hq>, String, Source)> = None;
        for (hq_ref, hq_srv, sources) in hq_sources {
            for source in sources {
                if source.database == self.domain {
                    if matched.is_some() {
                        return SourceLook::Changed;
                    }
                    matched = Some((Arc::clone(&hq_ref), hq_srv.clone(), source));
                }
            }
        }
        let Some((matched_hq, matched_srv, matched_source)) = matched else {
            return SourceLook::Changed;
        };
        if !Arc::ptr_eq(&matched_hq, &orig_target_hq)
            || matched_srv != self.target_server
            || matched_source.actor != self.actor
            || matched_source.client != self.client
            || !Arc::ptr_eq(&matched_source.replica, &orig_replica)
        {
            return SourceLook::Changed;
        }
        let current_write_gen = matched_source.replica.source_write_gen();
        if (current_write_gen & 1) != 0 || current_write_gen != self.source_write_gen {
            return SourceLook::Changed;
        }
        let same = live.binding_gen.load(Ordering::SeqCst) == self.binding_gen
            && keeper_keyed::generation() == self.keyed_gen
            && keeper_files::read_only::bindings_revision() == self.bindings_rev
            && live.mount_change_seq.load(Ordering::SeqCst) == self.mount_change_seq
            && matched_source.replica.source_write_gen() == self.source_write_gen;
        match live.try_mount_change_seq() {
            Some(seq) if same && seq == self.mount_change_seq => SourceLook::Fresh,
            None if same => SourceLook::Held,
            _ => SourceLook::Changed,
        }
    }
}

/// The drives of the `Hq` the core is bound to; none before the first
/// binding.
struct HqDrives {
    live: Arc<HqDrivesLive>,
    last_keyed_gen: AtomicU64,
    /// Strict leaf lock guarding the single bounded lazy `t3_about` map and
    /// per-source rebuild cooldown; never held across replica or disk I/O.
    about_map: std::sync::Mutex<AboutMapCache>,
    #[cfg(test)]
    after_marker_hook: std::sync::Mutex<Option<AfterMarkerHook>>,
    #[cfg(test)]
    before_record_mount_hook: std::sync::Mutex<Option<AfterMarkerHook>>,
    #[cfg(test)]
    mount_record_attempts: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    about_clock: std::sync::Mutex<Option<AboutClockFn>>,
    #[cfg(test)]
    about_map_builds: AtomicU64,
    #[cfg(test)]
    about_after_scan_hook: std::sync::Mutex<Option<AfterMarkerHook>>,
    #[cfg(test)]
    about_batch_hook: std::sync::Mutex<Option<AboutBatchHook>>,
}

impl Default for HqDrives {
    fn default() -> Self {
        Self {
            live: Arc::new(HqDrivesLive::default()),
            last_keyed_gen: AtomicU64::new(keeper_keyed::generation()),
            about_map: std::sync::Mutex::new(AboutMapCache::default()),
            #[cfg(test)]
            after_marker_hook: std::sync::Mutex::new(None),
            #[cfg(test)]
            before_record_mount_hook: std::sync::Mutex::new(None),
            #[cfg(test)]
            mount_record_attempts: tokio::sync::watch::Sender::new(0),
            #[cfg(test)]
            about_clock: std::sync::Mutex::new(None),
            #[cfg(test)]
            about_map_builds: AtomicU64::new(0),
            #[cfg(test)]
            about_after_scan_hook: std::sync::Mutex::new(None),
            #[cfg(test)]
            about_batch_hook: std::sync::Mutex::new(None),
        }
    }
}

impl HqDrives {
    fn set_shell(&self, shell: Arc<dyn Shell>) {
        let mut guard = self
            .live
            .shell
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = Some(shell);
        self.live.binding_gen.fetch_add(1, Ordering::SeqCst);
        drop(guard);
        self.clear_about_map_all();
    }

    #[cfg(test)]
    fn set_extra_hqs(&self, extra: Vec<Arc<Hq>>) {
        *self
            .live
            .extra_hqs
            .write()
            .unwrap_or_else(PoisonError::into_inner) = extra;
        self.live.binding_gen.fetch_add(1, Ordering::SeqCst);
        self.clear_about_map_all();
    }

    #[cfg(test)]
    fn test_build_about_metadata_map(
        &self,
        replica: Arc<dyn Replica>,
        domain: &str,
        cancelled: &AtomicBool,
    ) -> TestAboutMapResult {
        let source = Source {
            database: domain.to_owned(),
            actor: "test-actor".to_owned(),
            client: "test-client".to_owned(),
            replica,
        };
        let (by_uri, partial) = self.build_about_metadata_map(&source, cancelled)?;
        let retained = about_map_retained_bytes(&by_uri);
        Ok((by_uri, partial, retained))
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn test_verify_about_candidates(
        replica: Arc<dyn Replica>,
        server: &str,
        domain: &str,
        target_node_id: &str,
        target_uri: &str,
        target_drive_id: Option<&str>,
        about_ids: &[String],
        edge_ids: &[String],
        cancelled: &AtomicBool,
    ) -> Result<(Vec<AboutDriveCandidate>, bool), AboutDriveError> {
        let source = Source {
            database: domain.to_owned(),
            actor: "test-actor".to_owned(),
            client: "test-client".to_owned(),
            replica,
        };
        let manifest = ManifestView::new(source.clone()).without_logs();
        let labelled = manifest
            .labelled_entries()
            .map_err(|_| AboutDriveError::Unavailable)?;
        let drives: Vec<String> = manifest
            .person_drives()
            .map_err(|_| AboutDriveError::Unavailable)?
            .into_iter()
            .filter(|name| !is_reserved_drive(name))
            .collect();
        let open = OpenDomain {
            server: server.to_owned(),
            domain: domain.to_owned(),
            source,
            manifest,
            labelled,
            drives,
            held_mounts: Vec::new(),
        };
        let mut partial = false;
        let candidates = verify_about_candidates(
            &open,
            target_node_id,
            target_uri,
            target_drive_id,
            about_ids,
            edge_ids,
            cancelled,
            &mut partial,
        )?;
        Ok((candidates, partial))
    }

    fn about_now_ms(&self) -> u64 {
        #[cfg(test)]
        if let Some(clock) = self
            .about_clock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return clock();
        }
        monotonic_now_ms()
    }

    fn discard_about_map_entry(&self) {
        self.about_map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry = None;
    }

    fn clear_about_map_all(&self) {
        let mut cache = self
            .about_map
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        cache.entry = None;
        cache.last_rebuild_ms.clear();
    }

    #[cfg(test)]
    fn set_about_clock(&self, clock: Option<AboutClockFn>) {
        *self
            .about_clock
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = clock;
    }

    #[cfg(test)]
    fn about_map_build_count(&self) -> u64 {
        self.about_map_builds.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn has_cached_about_map(&self) -> bool {
        self.about_map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry
            .is_some()
    }

    #[cfg(test)]
    fn set_about_after_scan_hook(&self, hook: Option<AfterMarkerHook>) {
        *self
            .about_after_scan_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    #[cfg(test)]
    fn set_about_batch_hook(&self, hook: Option<AboutBatchHook>) {
        *self
            .about_batch_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    fn current_watcher_commit_seq(&self) -> u64 {
        self.live
            .mount_obs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .watcher_commit_seq
    }

    #[cfg(test)]
    fn hold_mount_obs_lock_for_test(&self) -> std::sync::MutexGuard<'_, MountObservationState> {
        self.live
            .mount_obs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    fn mount_observation_snapshot(&self) -> (Option<[u8; 32]>, u64, bool) {
        let state = self
            .live
            .mount_obs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (
            state.last_digest,
            state.change_seq,
            state.pending_foreground_change,
        )
    }

    #[cfg(test)]
    fn set_before_record_mount_hook(&self, hook: Option<AfterMarkerHook>) {
        *self
            .before_record_mount_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    #[cfg(test)]
    fn mount_record_attempts(&self) -> tokio::sync::watch::Receiver<u64> {
        self.mount_record_attempts.subscribe()
    }

    fn record_foreground_mount_seq(
        &self,
        expected_gen: u64,
        hq: &Arc<Hq>,
        digest: [u8; 32],
        watcher_seq_before: u64,
        cancelled: &AtomicBool,
    ) -> Option<u64> {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let (current_gen, current_bound) = self.shell_state();
        if current_gen != expected_gen
            || !current_bound
                .as_ref()
                .is_some_and(|(_, cur_hq)| Arc::ptr_eq(cur_hq, hq))
        {
            return None;
        }
        let mut state = self
            .live
            .mount_obs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cancelled.load(Ordering::Acquire)
            || self.live.binding_gen.load(Ordering::SeqCst) != expected_gen
            || state.watcher_commit_seq != watcher_seq_before
        {
            return None;
        }
        let same_scope = state.binding_gen == expected_gen
            && state
                .hq
                .upgrade()
                .is_some_and(|prev| Arc::ptr_eq(&prev, hq));
        if same_scope {
            match state.last_digest {
                None => {
                    state.last_digest = Some(digest);
                }
                Some(prev) if prev == digest => {}
                Some(_) => {
                    state.last_digest = Some(digest);
                    state.change_seq = state.change_seq.wrapping_add(1);
                    state.pending_foreground_change = true;
                }
            }
        } else {
            state.binding_gen = expected_gen;
            state.hq = Arc::downgrade(hq);
            state.last_digest = Some(digest);
            state.change_seq = state.change_seq.wrapping_add(1);
            state.pending_foreground_change = false;
        }
        self.live
            .mount_change_seq
            .store(state.change_seq, Ordering::SeqCst);
        Some(state.change_seq)
    }

    #[cfg(test)]
    fn record_foreground_mount(
        &self,
        expected_gen: u64,
        hq: &Arc<Hq>,
        digest: [u8; 32],
        watcher_seq_before: u64,
        cancelled: &AtomicBool,
    ) -> bool {
        self.record_foreground_mount_seq(expected_gen, hq, digest, watcher_seq_before, cancelled)
            .is_some()
    }

    fn record_watcher_mount(
        &self,
        expected_gen: u64,
        hq: &Arc<Hq>,
        digest: [u8; 32],
    ) -> Option<(u64, bool)> {
        let (current_gen, current_bound) = self.shell_state();
        if current_gen != expected_gen
            || !current_bound
                .as_ref()
                .is_some_and(|(_, cur_hq)| Arc::ptr_eq(cur_hq, hq))
        {
            return None;
        }
        let mut state = self
            .live
            .mount_obs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.live.binding_gen.load(Ordering::SeqCst) != expected_gen {
            return None;
        }
        let same_scope = state.binding_gen == expected_gen
            && state
                .hq
                .upgrade()
                .is_some_and(|prev| Arc::ptr_eq(&prev, hq));
        if same_scope {
            let diverged = state.last_digest.is_some_and(|prev| prev != digest);
            if diverged {
                state.last_digest = Some(digest);
                state.change_seq = state.change_seq.wrapping_add(1);
            } else if state.last_digest.is_none() {
                state.last_digest = Some(digest);
            }
            let pending = std::mem::take(&mut state.pending_foreground_change);
            let changed_since_prior = diverged || pending;
            if changed_since_prior {
                state.watcher_commit_seq = state.watcher_commit_seq.wrapping_add(1);
            }
            self.live
                .mount_change_seq
                .store(state.change_seq, Ordering::SeqCst);
            Some((state.change_seq, changed_since_prior))
        } else {
            state.binding_gen = expected_gen;
            state.hq = Arc::downgrade(hq);
            state.last_digest = Some(digest);
            state.change_seq = state.change_seq.wrapping_add(1);
            state.watcher_commit_seq = state.watcher_commit_seq.wrapping_add(1);
            state.pending_foreground_change = false;
            self.live
                .mount_change_seq
                .store(state.change_seq, Ordering::SeqCst);
            Some((state.change_seq, false))
        }
    }

    fn sync_keyed_generation(&self) -> u64 {
        let now = keeper_keyed::generation();
        if self.last_keyed_gen.swap(now, Ordering::SeqCst) != now {
            keeper_files::read_only::clear_bindings_cache();
            self.clear_about_map_all();
        }
        now
    }

    fn has_shell(&self) -> bool {
        self.live
            .shell
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    #[cfg(test)]
    fn set_after_marker_hook(&self, hook: Option<AfterMarkerHook>) {
        *self
            .after_marker_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    fn shell_state(&self) -> (u64, Option<BoundHq>) {
        self.live.shell_state()
    }

    fn bound(&self) -> Option<BoundHq> {
        self.shell_state().1
    }

    fn snapshot_state(&self, cancelled: &AtomicBool) -> Option<SnapshotOutcome> {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let (gen_before, bound) = self.shell_state();
        let Some((_shell_before, hq_before)) = bound else {
            if cancelled.load(Ordering::Acquire) {
                return None;
            }
            let (gen_after, bound_after) = self.shell_state();
            if gen_after != gen_before || bound_after.is_some() {
                return None;
            }
            return Some(SnapshotOutcome::Unbound);
        };

        let keyed_gen_before = self.sync_keyed_generation();
        let files_rev_before = keeper_files::read_only::bindings_revision();
        let watcher_seq_before = self.current_watcher_commit_seq();
        let mut hasher = Sha256::new();
        let feed = |hasher: &mut Sha256, tag: &[u8], bytes: &[u8]| {
            hasher.update(tag);
            hasher.update(u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_le_bytes());
            hasher.update(bytes);
        };
        hasher.update(b"G");
        hasher.update(gen_before.to_le_bytes());
        hasher.update(b"K");
        hasher.update(keyed_gen_before.to_le_bytes());
        hasher.update(b"P");
        hasher.update(
            u64::try_from(Arc::as_ptr(&hq_before) as usize)
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        let (server, mut primary_sources) = hq_before.server_and_sources();
        feed(&mut hasher, b"S", server.as_bytes());
        let mut mount_hasher = Sha256::new();
        mount_hasher.update(b"MOUNT");
        feed_bytes(&mut mount_hasher, b"S", server.as_bytes());

        primary_sources.sort_by(|a, b| {
            (&a.database, &a.actor, &a.client).cmp(&(&b.database, &b.actor, &b.client))
        });
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut all_sources: Vec<(Arc<Hq>, String, Source)> = primary_sources
            .into_iter()
            .map(|source| (Arc::clone(&hq_before), server.clone(), source))
            .collect();
        #[cfg(test)]
        {
            let extras = self
                .live
                .extra_hqs
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            for extra in extras {
                let (extra_srv, mut extra_sources) = extra.server_and_sources();
                feed(&mut hasher, b"X", extra_srv.as_bytes());
                extra_sources.sort_by(|a, b| {
                    (&a.database, &a.actor, &a.client).cmp(&(&b.database, &b.actor, &b.client))
                });
                for source in extra_sources {
                    all_sources.push((Arc::clone(&extra), extra_srv.clone(), source));
                }
            }
        }

        let mut domains = Vec::with_capacity(all_sources.len());
        let mut captured_sources = Vec::with_capacity(all_sources.len());
        for (hq_ref, hq_srv, source) in all_sources {
            if keeper_keyed::generation() != keyed_gen_before {
                let _ = self.sync_keyed_generation();
                return None;
            }
            if cancelled.load(Ordering::Acquire)
                || self.live.binding_gen.load(Ordering::SeqCst) != gen_before
                || keeper_files::read_only::bindings_revision() != files_rev_before
            {
                return None;
            }
            let write_gen = source.replica.source_write_gen();
            if (write_gen & 1) != 0 {
                return None;
            }
            captured_sources.push((
                Arc::clone(&hq_ref),
                hq_srv.clone(),
                source.clone(),
                write_gen,
            ));
            feed(&mut hasher, b"V", hq_srv.as_bytes());
            feed(&mut hasher, b"D", source.database.as_bytes());
            feed(&mut hasher, b"A", source.actor.as_bytes());
            feed(&mut hasher, b"C", source.client.as_bytes());
            // The write generation alone tells whether the replica was written:
            // it moves with every commit, before a write is answered. The
            // published `rows` and `outbox` follow it, a whole round later
            // while the replica syncs, so with them one write would refuse a
            // lookup twice. It counts from the replica's opening, hence which
            // replica it is.
            hasher.update(b"I");
            hasher.update(
                u64::try_from(Arc::as_ptr(&source.replica).cast::<()>() as usize)
                    .unwrap_or(u64::MAX)
                    .to_le_bytes(),
            );
            hasher.update(b"W");
            hasher.update(write_gen.to_le_bytes());
            let drives_state = match hq_ref.files_state(&source.database) {
                Some((files_server, state_dir)) => {
                    let layout = Layout::under(&state_dir);
                    if keeper_keyed::is_dir_shut(&state_dir) {
                        keeper_files::read_only::invalidate_bindings(&layout.local_db);
                        hasher.update(b"E");
                        feed_mount_domain_state(
                            &mut mount_hasher,
                            &source,
                            ObservedDomainMounts::Shut {
                                files_server: &files_server,
                            },
                        );
                        DomainDrivesState::ReadError
                    } else {
                        match verified_drives_cancellable(
                            &layout,
                            &files_server,
                            &source.database,
                            cancelled,
                        ) {
                            Ok(Some(DomainBindings::Left)) => {
                                hasher.update(b"L");
                                feed_mount_domain_state(
                                    &mut mount_hasher,
                                    &source,
                                    ObservedDomainMounts::Left {
                                        files_server: &files_server,
                                    },
                                );
                                DomainDrivesState::Left
                            }
                            Ok(Some(DomainBindings::Active(mut ro))) => {
                                ro.drives.sort_by(|a, b| {
                                    (&a.drive, &a.folder, &a.generation).cmp(&(
                                        &b.drive,
                                        &b.folder,
                                        &b.generation,
                                    ))
                                });
                                hasher.update(b"R");
                                hasher.update([u8::from(ro.incomplete)]);
                                for drive in &ro.drives {
                                    feed(&mut hasher, b"V", drive.drive.as_bytes());
                                    feed(
                                        &mut hasher,
                                        b"F",
                                        drive.folder.as_os_str().as_encoded_bytes(),
                                    );
                                    feed(&mut hasher, b"N", drive.generation.as_bytes());
                                }
                                feed_mount_domain_state(
                                    &mut mount_hasher,
                                    &source,
                                    ObservedDomainMounts::Active {
                                        files_server: &files_server,
                                        drives: &ro,
                                    },
                                );
                                DomainDrivesState::Ready(ro)
                            }
                            Ok(None) => return None,
                            Err(_) => {
                                hasher.update(b"E");
                                feed_mount_domain_state(
                                    &mut mount_hasher,
                                    &source,
                                    ObservedDomainMounts::ReadError {
                                        files_server: &files_server,
                                    },
                                );
                                DomainDrivesState::ReadError
                            }
                        }
                    }
                }
                None => {
                    hasher.update(b"M");
                    feed_mount_domain_state(
                        &mut mount_hasher,
                        &source,
                        ObservedDomainMounts::MissingState,
                    );
                    DomainDrivesState::MissingState
                }
            };
            domains.push(DomainSnapshot {
                hq: hq_ref,
                server: hq_srv,
                source,
                write_gen,
                drives_state,
            });
        }

        #[cfg(test)]
        {
            let hook = self
                .after_marker_hook
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }

        // Post-check after all slow marker/volume I/O: cancellation, keyed lock
        // generation, binding generation, Hq pointer identity, local bindings
        // revision, server, domain list, shut state, and every captured replica
        // revision must still match.
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        if keeper_keyed::generation() != keyed_gen_before {
            let _ = self.sync_keyed_generation();
            return None;
        }
        let (gen_after, Some((_shell_after, hq_after))) = self.shell_state() else {
            return None;
        };
        if gen_after != gen_before
            || !Arc::ptr_eq(&hq_after, &hq_before)
            || keeper_files::read_only::bindings_revision() != files_rev_before
        {
            return None;
        }
        let (server_after, mut primary_sources_after) = hq_after.server_and_sources();
        if server_after != server {
            return None;
        }
        primary_sources_after.sort_by(|a, b| {
            (&a.database, &a.actor, &a.client).cmp(&(&b.database, &b.actor, &b.client))
        });
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut sources_after: Vec<(Arc<Hq>, String, Source)> = primary_sources_after
            .into_iter()
            .map(|source| (Arc::clone(&hq_after), server_after.clone(), source))
            .collect();
        #[cfg(test)]
        {
            let extras = self
                .live
                .extra_hqs
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            for extra in extras {
                let (extra_srv, mut extra_sources) = extra.server_and_sources();
                extra_sources.sort_by(|a, b| {
                    (&a.database, &a.actor, &a.client).cmp(&(&b.database, &b.actor, &b.client))
                });
                for source in extra_sources {
                    sources_after.push((Arc::clone(&extra), extra_srv.clone(), source));
                }
            }
        }
        if sources_after.len() != captured_sources.len() {
            return None;
        }
        for (
            (hq_ref_after, srv_after, source_after),
            (hq_ref_before, srv_before, source_before, write_gen_before),
        ) in sources_after.iter().zip(&captured_sources)
        {
            if !Arc::ptr_eq(hq_ref_after, hq_ref_before)
                || srv_after != srv_before
                || source_after.database != source_before.database
                || source_after.actor != source_before.actor
                || source_after.client != source_before.client
                || !Arc::ptr_eq(&source_after.replica, &source_before.replica)
            {
                return None;
            }
            if let Some((_, state_dir)) = hq_ref_after
                .files_state(&source_after.database)
                .filter(|(_, state_dir)| keeper_keyed::is_dir_shut(state_dir))
            {
                keeper_files::read_only::invalidate_bindings(&Layout::under(&state_dir).local_db);
                return None;
            }
            let write_gen_after = source_after.replica.source_write_gen();
            if (write_gen_after & 1) != 0 || write_gen_after != *write_gen_before {
                return None;
            }
        }

        let mount_digest: [u8; 32] = mount_hasher.finalize().into();

        #[cfg(test)]
        {
            let hook = self
                .before_record_mount_hook
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }

        let mount_change_seq = self.record_foreground_mount_seq(
            gen_before,
            &hq_before,
            mount_digest,
            watcher_seq_before,
            cancelled,
        );
        #[cfg(test)]
        self.mount_record_attempts
            .send_modify(|n| *n = n.wrapping_add(1));
        let mount_change_seq = mount_change_seq?;

        let stamp = format!("bound:{:x}", hasher.finalize());
        Some(SnapshotOutcome::Bound(NeighbourStateSnapshot {
            binding_gen: gen_before,
            hq: hq_before,
            keyed_gen: keyed_gen_before,
            bindings_rev: files_rev_before,
            mount_change_seq,
            server,
            domains,
            stamp,
        }))
    }

    fn is_target_domain_shut(&self, domain: &str) -> bool {
        let Some((_, hq)) = self.bound() else {
            return false;
        };
        let Some((_, state_dir)) = hq.files_state(domain) else {
            return false;
        };
        if keeper_keyed::is_dir_shut(&state_dir) {
            keeper_files::read_only::invalidate_bindings(&Layout::under(&state_dir).local_db);
            self.clear_about_map_all();
            true
        } else {
            false
        }
    }

    fn lookup_about_metadata_candidates(
        &self,
        snap: &NeighbourStateSnapshot,
        source: &Source,
        target_node_id: &str,
        target_uri: &str,
        cancelled: &AtomicBool,
    ) -> Result<(Vec<String>, bool), AboutDriveError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let write_gen_before = source.replica.source_write_gen();
        if (write_gen_before & 1) != 0 {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }
        let source_id = AboutSourceId {
            server: snap.server.clone(),
            domain: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
        };

        {
            let mut cache = self
                .about_map
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = cache.entry.as_ref() {
                if entry.stamp.matches(snap, source, write_gen_before) {
                    let (ids, hit_cap) =
                        collect_uri_candidates(entry.by_uri.get(target_uri), target_node_id);
                    return Ok((ids, entry.partial || hit_cap));
                }
            }
            // Stamp missed or changed: immediately discard any stale map in RAM.
            cache.entry = None;
            let now_ms = self.about_now_ms();
            if cache.last_rebuild_ms.get(&source_id).is_some_and(|&prev| {
                prev <= now_ms && now_ms - prev < ABOUT_MAP_REBUILD_COOLDOWN_MS
            }) {
                return Ok((Vec::new(), true));
            }
            if cache.last_rebuild_ms.len() >= 64 {
                cache.last_rebuild_ms.clear();
            }
            cache.last_rebuild_ms.insert(source_id, now_ms);
        }

        // Build map strictly outside the leaf mutex.
        #[cfg(test)]
        self.about_map_builds.fetch_add(1, Ordering::SeqCst);

        let (by_uri, map_partial) = self.build_about_metadata_map(source, cancelled)?;

        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let write_gen_after = source.replica.source_write_gen();
        if (write_gen_after & 1) != 0
            || write_gen_after != write_gen_before
            || self.live.binding_gen.load(Ordering::SeqCst) != snap.binding_gen
            || keeper_keyed::generation() != snap.keyed_gen
            || keeper_files::read_only::bindings_revision() != snap.bindings_rev
        {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }

        let (ids, hit_cap) = collect_uri_candidates(by_uri.get(target_uri), target_node_id);
        let stamp = AboutSourceStamp {
            binding_gen: snap.binding_gen,
            hq: Arc::downgrade(&snap.hq),
            keyed_gen: snap.keyed_gen,
            bindings_rev: snap.bindings_rev,
            server: snap.server.clone(),
            domain: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
            replica: Arc::downgrade(&source.replica),
            source_write_gen: write_gen_before,
        };
        {
            let mut cache = self
                .about_map
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.entry = Some(AboutMapEntry {
                stamp,
                by_uri,
                partial: map_partial,
            });
        }
        Ok((ids, map_partial || hit_cap))
    }

    fn build_about_metadata_map(
        &self,
        source: &Source,
        cancelled: &AtomicBool,
    ) -> Result<(HashMap<String, Vec<String>>, bool), AboutDriveError> {
        let mut by_uri: HashMap<String, Vec<String>> = HashMap::new();
        let mut cursor: Option<String> = None;
        let mut visited_rows: usize = 0;
        let mut projected_bytes: usize = 0;
        let mut associations: usize = 0;
        let mut items_heap_bytes: usize = 0;
        let mut map_partial = false;
        let mut batch_index: usize = 0;

        'scan: loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(AboutDriveError::Cancelled);
            }
            // Dynamically cap each SQL batch LIMIT BEFORE crossing the replica
            // port so even a full worst-case page cannot push total projected
            // port bytes past `ABOUT_MAP_MAX_PROJECTED_BYTES` (4 MiB).
            let remaining_bytes = ABOUT_MAP_MAX_PROJECTED_BYTES
                .saturating_sub(projected_bytes)
                .saturating_sub(2);
            let max_rows_by_bytes = remaining_bytes / ABOUT_MAX_PER_ROW_PROJECTED_BYTES;
            if max_rows_by_bytes == 0 {
                map_partial = true;
                break 'scan;
            }
            let remaining_plus_one = ABOUT_MAP_MAX_ROWS
                .saturating_sub(visited_rows)
                .saturating_add(1);
            let limit = ABOUT_MAP_BATCH_SIZE
                .min(remaining_plus_one)
                .min(max_rows_by_bytes);
            projected_bytes = projected_bytes.saturating_add(2);
            let rows = match &cursor {
                None => source.replica.query(
                    ABOUT_MAP_FIRST_SQL,
                    &[json!(&source.database), json!(limit)],
                ),
                Some(last_id) => source.replica.query(
                    ABOUT_MAP_NEXT_SQL,
                    &[json!(&source.database), json!(last_id), json!(limit)],
                ),
            };
            #[cfg(test)]
            {
                let hook = self
                    .about_batch_hook
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if let Some(hook) = hook {
                    hook(batch_index);
                }
            }
            batch_index = batch_index.saturating_add(1);

            if cancelled.load(Ordering::Acquire) {
                return Err(AboutDriveError::Cancelled);
            }
            let rows = match rows {
                Ok(rows) => rows,
                Err(error) if absent_graph_table(&error) => return Ok((by_uri, false)),
                Err(_) => return Err(AboutDriveError::Stale),
            };
            if rows.is_empty() {
                break;
            }
            let row_count = rows.len();
            let mut next_cursor: Option<String> = None;

            for row in rows {
                if visited_rows >= ABOUT_MAP_MAX_ROWS {
                    map_partial = true;
                    break 'scan;
                }
                visited_rows += 1;

                let row_id = row_text(&row, "id_proj");
                if row_id.is_empty() || row_id == ABOUT_SENTINEL_CUT {
                    map_partial = true;
                    break 'scan;
                }
                let about_raw = match row.get("t3_about") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(text)) => Some(text.as_str()),
                    Some(_) => Some(ABOUT_SENTINEL_MALFORMED),
                };
                let row_encoded_bytes = json_str_encoded_len(&row_id)
                    .saturating_add(about_raw.map_or(4, json_str_encoded_len))
                    .saturating_add(ABOUT_ROW_OVERHEAD_BYTES);
                projected_bytes = projected_bytes.saturating_add(row_encoded_bytes);
                if projected_bytes > ABOUT_MAP_MAX_PROJECTED_BYTES {
                    map_partial = true;
                    break 'scan;
                }
                next_cursor = Some(row_id.clone());

                let Some(raw) = about_raw else {
                    continue;
                };
                if raw == ABOUT_SENTINEL_CUT || raw == ABOUT_SENTINEL_MALFORMED {
                    map_partial = true;
                    continue;
                }
                if !is_ulid(&row_id) {
                    map_partial = true;
                    continue;
                }
                let Ok(items) = serde_json::from_str::<Vec<Value>>(raw) else {
                    map_partial = true;
                    continue;
                };
                let mut seen_in_row: HashSet<String> = HashSet::with_capacity(items.len());
                for item in items {
                    let Some(uri) = item.as_str() else {
                        map_partial = true;
                        continue;
                    };
                    let Some(canonical_target_node) =
                        validate_about_uri_for_domain(uri, &source.database)
                    else {
                        map_partial = true;
                        continue;
                    };
                    if canonical_target_node == row_id || !seen_in_row.insert(uri.to_owned()) {
                        continue;
                    }
                    if associations >= ABOUT_MAP_MAX_ASSOCIATIONS {
                        map_partial = true;
                        break 'scan;
                    }
                    let mut id_owned = row_id.clone();
                    id_owned.shrink_to_fit();
                    let id_heap = about_string_heap_bytes(&id_owned);

                    let cur_table =
                        about_hashmap_table_bytes::<String, Vec<String>>(by_uri.capacity());
                    if let Some(existing_vec) = by_uri.get_mut(uri) {
                        let cur_vec_cap = existing_vec.capacity();
                        let next_vec_cap = if existing_vec.len() < cur_vec_cap {
                            cur_vec_cap
                        } else {
                            cur_vec_cap.saturating_mul(2).max(4)
                        };
                        let cur_vec_heap = about_vec_heap_bytes(cur_vec_cap);
                        let next_vec_heap = about_vec_heap_bytes(next_vec_cap);
                        let delta_heap = next_vec_heap
                            .saturating_sub(cur_vec_heap)
                            .saturating_add(id_heap);
                        let predicted_total = std::mem::size_of::<HashMap<String, Vec<String>>>()
                            .saturating_add(cur_table)
                            .saturating_add(items_heap_bytes)
                            .saturating_add(delta_heap);
                        if predicted_total > ABOUT_MAP_MAX_RAM_BYTES {
                            map_partial = true;
                            break 'scan;
                        }
                        existing_vec.push(id_owned);
                        let actual_vec_heap = about_vec_heap_bytes(existing_vec.capacity());
                        items_heap_bytes = items_heap_bytes
                            .saturating_sub(cur_vec_heap)
                            .saturating_add(actual_vec_heap)
                            .saturating_add(id_heap);
                        associations += 1;
                    } else {
                        let mut uri_owned = uri.to_owned();
                        uri_owned.shrink_to_fit();
                        let uri_heap = about_string_heap_bytes(&uri_owned);
                        // Exact capacity 1 avoids 4x Vec over-allocation on
                        // 1-element URI buckets.
                        let mut bucket = Vec::with_capacity(1);
                        let bucket_heap = about_vec_heap_bytes(bucket.capacity());
                        let next_table = about_predicted_hashmap_table_bytes::<String, Vec<String>>(
                            by_uri.len().saturating_add(1),
                            by_uri.capacity(),
                        );
                        let delta_heap =
                            uri_heap.saturating_add(bucket_heap).saturating_add(id_heap);
                        let predicted_total = std::mem::size_of::<HashMap<String, Vec<String>>>()
                            .saturating_add(next_table)
                            .saturating_add(items_heap_bytes)
                            .saturating_add(delta_heap);
                        if predicted_total > ABOUT_MAP_MAX_RAM_BYTES {
                            map_partial = true;
                            break 'scan;
                        }
                        bucket.push(id_owned);
                        let actual_bucket_heap = about_vec_heap_bytes(bucket.capacity());
                        by_uri.insert(uri_owned, bucket);
                        items_heap_bytes = items_heap_bytes
                            .saturating_add(uri_heap)
                            .saturating_add(actual_bucket_heap)
                            .saturating_add(id_heap);
                        associations += 1;
                    }
                }
            }

            if row_count < limit {
                break;
            }
            let Some(last_id) = next_cursor else {
                map_partial = true;
                break;
            };
            if cursor
                .as_deref()
                .is_some_and(|prev| last_id.as_str() <= prev)
            {
                map_partial = true;
                break;
            }
            cursor = Some(last_id);
        }

        Ok((by_uri, map_partial))
    }
}

impl Drives for HqDrives {
    fn drives(&self) -> Vec<DriveFacts> {
        let Some((shell, hq)) = self.bound() else {
            return Vec::new();
        };
        let mut drives = Vec::new();
        for source in hq.sources() {
            match of_domain(&shell, &hq, &source) {
                Ok(facts) => drives.extend(facts),
                Err(error) => {
                    tracing::debug!(domain = %source.database, %error, "companion: a domain's drives were not read");
                }
            }
        }
        drives.sort_by(|a, b| (&a.domain, &a.name).cmp(&(&b.domain, &b.name)));
        drives
    }

    /// Asked at every status, so it only looks at what is in memory: until the
    /// domains this device holds were read from its disk, and then until the
    /// server named the drive's own, no drive of it can be opened. One the server
    /// does not know now is asked about again, so its drives may open yet.
    fn opening(&self, id: &str) -> bool {
        let Some(drive) = FilesRef::parse(id) else {
            return false;
        };
        let bound = self
            .live
            .shell
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(shell) = bound.as_ref().filter(|shell| shell.hq_ready()) else {
            return true;
        };
        let Some(hq) = shell.hq() else {
            return false;
        };
        let server = hq.status().borrow().server.clone();
        let ours = server.is_some_and(|server| {
            FilesRef::new(&server, &drive.domain, &drive.drive).server == drive.server
        });
        let is_held = || {
            let sources = hq.sources();
            sources.iter().any(|one| one.database == drive.domain)
        };
        // A copy that does not open is tried again by itself.
        ours && (hq.unopened(&drive.domain).is_some()
            || is_held() && hq.domain_link(&drive.domain).is_none())
    }

    fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
        let drive =
            FilesRef::parse(id).ok_or_else(|| DriveError(format!("{id} does not name a drive")))?;
        let (shell, hq) = self
            .bound()
            .ok_or_else(|| DriveError("this device's domains are not open yet".to_owned()))?;
        let files = shell.open_files(&hq, &drive.domain).map_err(DriveError)?;
        let words = |error: keeper_files::FilesError| DriveError(error.to_string());
        // A drive of another server, or one with no folder here, keeps nothing;
        // nor does one whose folder is not the drive's now (a mount gone).
        let held = files
            .held_drives()
            .map_err(words)?
            .iter()
            .any(|held| held.reference == drive);
        let here = held && files.folder_is_here(&drive.drive).map_err(words)?;
        Ok(here && files.keeps_path(&drive.drive, path).map_err(words)?)
    }

    /// keeper's own flat template, with fresh ids, and the two directories
    /// every flat session has.
    fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
        let ids = [(); 3].map(|()| ulid::Ulid::new().to_string());
        let mut files: Vec<SessionFile> = keeper_sessions::template::default_template(
            title,
            date,
            stamp,
            [&ids[0], &ids[1], &ids[2]],
        )
        .into_iter()
        .map(|file| SessionFile {
            content: (!file.dir).then_some(file.content),
            name: file.name,
        })
        .collect();
        for directory in ["artifacts", "workspace"] {
            if !files.iter().any(|file| file.name == directory) {
                files.push(SessionFile {
                    name: directory.to_owned(),
                    content: None,
                });
            }
        }
        files
    }

    /// Strictly read-only batch resolution of a conversation's changed files
    /// and named notes or people against currently held, verified drives
    /// (Story 3.3). Never opens read-write stores, adopts bindings, stats/reads
    /// supplied paths, creates graph nodes, or mutates any replica or drive.
    fn resolve_neighbours(
        &self,
        query: &NeighbourDriveQuery,
        expected_stamp: &str,
        cancelled: &AtomicBool,
    ) -> NeighbourDriveReply {
        if cancelled.load(Ordering::Acquire) {
            return stale_neighbour_reply(query, false, String::new());
        }
        let snap_start = match self.snapshot_state(cancelled) {
            Some(SnapshotOutcome::Bound(snap)) => snap,
            Some(SnapshotOutcome::Unbound) => {
                let stamp_after = "unbound".to_owned();
                let stale = !expected_stamp.is_empty() && expected_stamp != stamp_after;
                return NeighbourDriveReply {
                    files: vec![None; query.files.len()],
                    notes: vec![None; query.notes.len()],
                    subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                    partial: true,
                    stale,
                    stamp_after,
                };
            }
            None => return stale_neighbour_reply(query, false, String::new()),
        };
        if !expected_stamp.is_empty() && snap_start.stamp != expected_stamp {
            return stale_neighbour_reply(query, false, snap_start.stamp);
        }
        if snap_start.server.is_empty() {
            return NeighbourDriveReply {
                files: vec![None; query.files.len()],
                notes: vec![None; query.notes.len()],
                subjects: vec![ResolvedNeighbourSubject::Ambiguous; query.subjects.len()],
                partial: true,
                stale: false,
                stamp_after: snap_start.stamp,
            };
        }
        let mut partial = false;
        let Some((domains, held_domain_counts, subject_domain_states)) =
            open_domains_for_neighbours(snap_start.domains, cancelled, &mut partial)
        else {
            return stale_neighbour_reply(query, false, String::new());
        };
        let mut files = Vec::with_capacity(query.files.len());
        for req in &query.files {
            if cancelled.load(Ordering::Acquire) {
                return stale_neighbour_reply(query, false, String::new());
            }
            files.push(resolve_file_request(&domains, req, &mut partial));
        }
        let mut notes = Vec::with_capacity(query.notes.len());
        for req in &query.notes {
            if cancelled.load(Ordering::Acquire) {
                return stale_neighbour_reply(query, false, String::new());
            }
            notes.push(resolve_note_request(
                &domains,
                &held_domain_counts,
                req,
                &mut partial,
            ));
        }
        let mut subjects = Vec::with_capacity(query.subjects.len());
        for req in &query.subjects {
            if cancelled.load(Ordering::Acquire) {
                return stale_neighbour_reply(query, false, String::new());
            }
            subjects.push(resolve_subject_request(
                &domains,
                &subject_domain_states,
                req,
                &mut partial,
            ));
        }
        if cancelled.load(Ordering::Acquire) {
            return stale_neighbour_reply(query, false, String::new());
        }
        let snap_after = match self.snapshot_state(cancelled) {
            Some(SnapshotOutcome::Bound(snap)) => snap,
            Some(SnapshotOutcome::Unbound) => {
                return stale_neighbour_reply(query, true, "unbound".to_owned());
            }
            None => return stale_neighbour_reply(query, false, String::new()),
        };
        if snap_after.binding_gen != snap_start.binding_gen
            || !Arc::ptr_eq(&snap_after.hq, &snap_start.hq)
            || snap_after.stamp != snap_start.stamp
        {
            return stale_neighbour_reply(query, false, snap_after.stamp);
        }
        NeighbourDriveReply {
            files,
            notes,
            subjects,
            partial,
            stale: false,
            stamp_after: snap_after.stamp,
        }
    }

    /// Cheap, strictly read-only digest of the binding generation, `Hq`
    /// instance, server, held domains' replica revisions, and verified local
    /// drive bindings so any rebind, mount change, departure, or replica update
    /// invalidates cached neighbour lookups immediately without mutating state.
    /// Returns `None` when cancelled or when a concurrent rebind/mutation
    /// invalidates the snapshot mid-walk.
    fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
        match self.snapshot_state(cancelled)? {
            SnapshotOutcome::Unbound => Some("unbound".to_owned()),
            SnapshotOutcome::Bound(snap) => Some(snap.stamp),
        }
    }

    /// Cheap, non-blocking monotonic revision of this device's drive bindings
    /// and keyed lock generation.
    fn binding_revision(&self) -> u64 {
        self.live
            .binding_gen
            .load(Ordering::SeqCst)
            .wrapping_add(keeper_files::read_only::bindings_revision())
            .wrapping_add(keeper_keyed::generation())
    }

    /// [`HqDrives::look_up_about_node`]. A node is called missing only by what
    /// was read of a source that stood still: written meanwhile, what was read
    /// says nothing of it. A locked folder is a no of its own.
    fn about_node(
        &self,
        target: &AboutDriveTarget,
        cancelled: &AtomicBool,
    ) -> Result<AboutDriveReply, AboutDriveError> {
        let before = self.source_mark(&target.domain);
        match self.look_up_about_node(target, cancelled) {
            Err(AboutDriveError::Unavailable)
                if !self.is_shut(&target.domain)
                    && (before.is_none() || self.source_mark(&target.domain) != before) =>
            {
                self.discard_about_map_entry();
                Err(AboutDriveError::Stale)
            }
            answer => answer,
        }
    }
}

impl HqDrives {
    /// Whether what this device keeps of `domain` is locked now.
    fn is_shut(&self, domain: &str) -> bool {
        self.bound()
            .and_then(|(_, hq)| hq.files_state(domain))
            .is_some_and(|(_, state_dir)| keeper_keyed::is_dir_shut(&state_dir))
    }

    /// Where the sources of `domain` stand: which replicas they are and how
    /// often each was written, and the revision of this device's bindings;
    /// `None` while one is being written.
    fn source_mark(&self, domain: &str) -> Option<(u64, Vec<(usize, u64)>)> {
        let bindings = self.binding_revision();
        let sources = self.bound().map(|(_, hq)| hq.sources()).unwrap_or_default();
        let written = sources
            .iter()
            .filter(|source| source.database == domain)
            .map(|source| {
                let write_gen = source.replica.source_write_gen();
                let replica = Arc::as_ptr(&source.replica).cast::<()>() as usize;
                (write_gen & 1 == 0).then_some((replica, write_gen))
            })
            .collect::<Option<Vec<_>>>()?;
        Some((bindings, written))
    }

    /// Strictly read-only reverse lookup of saved Chat Log candidates about
    /// (`t3_about`) or linking to (`okf:links_to`) `target` on this device's
    /// uniquely bound `(server, domain)` source (Story 3.4).
    /// Never opens read-write stores, adopts bindings, creates directories or
    /// WAL/SHM sidecars, repairs markers, runs temp tables, probes supplied
    /// paths, or reads file bodies.
    fn look_up_about_node(
        &self,
        target: &AboutDriveTarget,
        cancelled: &AtomicBool,
    ) -> Result<AboutDriveReply, AboutDriveError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        if !is_valid_about_target_fields(target) {
            return Err(AboutDriveError::Unavailable);
        }
        if self.is_target_domain_shut(&target.domain) {
            return Err(AboutDriveError::Unavailable);
        }

        let snap_start = match self.snapshot_state(cancelled) {
            Some(SnapshotOutcome::Bound(snap)) => snap,
            Some(SnapshotOutcome::Unbound) => return Err(AboutDriveError::Unavailable),
            None => {
                if cancelled.load(Ordering::Acquire) {
                    return Err(AboutDriveError::Cancelled);
                }
                if self.is_target_domain_shut(&target.domain) {
                    return Err(AboutDriveError::Unavailable);
                }
                return Err(AboutDriveError::Stale);
            }
        };

        let matching: Vec<&DomainSnapshot> = snap_start
            .domains
            .iter()
            .filter(|d| d.source.database == target.domain)
            .collect();
        if matching.len() != 1 {
            return Err(AboutDriveError::Unavailable);
        }
        let domain_snap = matching[0];
        if domain_snap.server.is_empty() || domain_snap.server != target.server {
            return Err(AboutDriveError::Unavailable);
        }
        let verified_drives = match &domain_snap.drives_state {
            DomainDrivesState::Ready(ro) if !ro.incomplete => &ro.drives,
            DomainDrivesState::Ready(_)
            | DomainDrivesState::Left
            | DomainDrivesState::MissingState => return Err(AboutDriveError::Unavailable),
            // Which drives are here is not known, as after another program
            // wrote into their store, until keeper has read it again.
            DomainDrivesState::ReadError => return Err(AboutDriveError::Stale),
        };
        let Some((files_server, state_dir)) = domain_snap.hq.files_state(&target.domain) else {
            return Err(AboutDriveError::Unavailable);
        };
        if files_server != target.server || keeper_keyed::is_dir_shut(&state_dir) {
            if keeper_keyed::is_dir_shut(&state_dir) {
                keeper_files::read_only::invalidate_bindings(&Layout::under(&state_dir).local_db);
                self.clear_about_map_all();
            }
            return Err(AboutDriveError::Unavailable);
        }

        let source = domain_snap.source.clone();
        let target_hq = Arc::clone(&domain_snap.hq);
        let target_server = domain_snap.server.clone();
        let start_write_gen = source.replica.source_write_gen();
        if (start_write_gen & 1) != 0 || start_write_gen != domain_snap.write_gen {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }
        let manifest = ManifestView::new(source.clone()).without_logs();
        let labelled = manifest
            .labelled_entries()
            .map_err(|_| AboutDriveError::Stale)?;
        let drives: Vec<String> = manifest
            .person_drives()
            .map_err(|_| AboutDriveError::Stale)?
            .into_iter()
            .filter(|name| !is_reserved_drive(name))
            .collect();
        let held_mounts = verified_drives
            .iter()
            .filter(|row| {
                !is_reserved_drive(&row.drive) && drives.iter().any(|drive| drive == &row.drive)
            })
            .map(|row| (row.drive.clone(), row.folder.clone()))
            .collect();
        let open_domain = OpenDomain {
            server: domain_snap.server.clone(),
            domain: target.domain.clone(),
            source: source.clone(),
            manifest,
            labelled,
            drives,
            held_mounts,
        };

        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }

        // 1. Strict target verification (even for live-only results).
        let verified_target = verify_about_target(&open_domain, &target.node_id)?;

        // 2. Candidate Source A: incoming active `okf:links_to` edges (64 + 1 sentinel).
        let (edge_ids, edges_partial) =
            query_about_edge_candidates(&source, &target.node_id, cancelled)?;

        // 3. Candidate Source B: lazy bounded per-source `t3_about` map (64 + 1 sentinel,
        //    5 s rebuild cooldown during churn).
        let target_uri = keeper_link_api::node_link(&target.domain, &target.node_id);
        let (about_ids, about_partial) = self.lookup_about_metadata_candidates(
            &snap_start,
            &source,
            &target.node_id,
            &target_uri,
            cancelled,
        )?;

        let mut partial = edges_partial || about_partial;

        // 4. Batched re-verification & merge: independently verifies current
        //    `t3_about` membership AND active incoming `okf:links_to` edge
        //    using strictly bounded SQL field projections.
        let candidates = verify_about_candidates(
            &open_domain,
            &target.node_id,
            &target_uri,
            verified_target.drive_id.as_deref(),
            &about_ids,
            &edge_ids,
            cancelled,
            &mut partial,
        )?;

        #[cfg(test)]
        {
            let hook = self
                .about_after_scan_hook
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }

        // 5. Post-check shut, cancellation, atomic write generation, and full
        //    snapshot stability before returning.
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let after_write_gen = source.replica.source_write_gen();
        if (after_write_gen & 1) != 0 || after_write_gen != start_write_gen {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }
        if keeper_keyed::is_dir_shut(&state_dir) {
            keeper_files::read_only::invalidate_bindings(&Layout::under(&state_dir).local_db);
            self.clear_about_map_all();
            return Err(AboutDriveError::Unavailable);
        }
        let snap_after = match self.snapshot_state(cancelled) {
            Some(SnapshotOutcome::Bound(snap)) => snap,
            Some(SnapshotOutcome::Unbound) => {
                self.discard_about_map_entry();
                return Err(AboutDriveError::Stale);
            }
            None => {
                if cancelled.load(Ordering::Acquire) {
                    return Err(AboutDriveError::Cancelled);
                }
                if self.is_target_domain_shut(&target.domain) {
                    return Err(AboutDriveError::Unavailable);
                }
                self.discard_about_map_entry();
                return Err(AboutDriveError::Stale);
            }
        };
        let state_still_open = target_hq.files_state(&target.domain).is_some_and(
            |(files_server_after, state_dir_after)| {
                files_server_after == target.server && !keeper_keyed::is_dir_shut(&state_dir_after)
            },
        );
        if !state_still_open {
            self.clear_about_map_all();
            return Err(AboutDriveError::Unavailable);
        }
        if snap_after.binding_gen != snap_start.binding_gen
            || !Arc::ptr_eq(&snap_after.hq, &snap_start.hq)
            || snap_after.keyed_gen != snap_start.keyed_gen
            || snap_after.bindings_rev != snap_start.bindings_rev
            || snap_after.mount_change_seq != snap_start.mount_change_seq
            || snap_after.server != snap_start.server
            || snap_after.stamp != snap_start.stamp
        {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }

        let after_matching: Vec<&DomainSnapshot> = snap_after
            .domains
            .iter()
            .filter(|d| d.source.database == target.domain)
            .collect();
        if after_matching.len() != 1 {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }
        let after_domain = after_matching[0];
        if !Arc::ptr_eq(&after_domain.hq, &target_hq)
            || after_domain.server != target_server
            || after_domain.source.actor != source.actor
            || after_domain.source.client != source.client
            || !Arc::ptr_eq(&after_domain.source.replica, &source.replica)
            || after_domain.write_gen != start_write_gen
        {
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }
        let freshness = Arc::new(HqAboutSourceFreshness {
            live: Arc::downgrade(&self.live),
            binding_gen: snap_after.binding_gen,
            hq: Arc::downgrade(&snap_after.hq),
            keyed_gen: snap_after.keyed_gen,
            bindings_rev: snap_after.bindings_rev,
            mount_change_seq: snap_after.mount_change_seq,
            server: snap_after.server.clone(),
            target_hq: Arc::downgrade(&target_hq),
            target_server,
            domain: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
            replica: Arc::downgrade(&source.replica),
            source_write_gen: start_write_gen,
        });
        let mut held_waits = SourceLook::HELD_WAITS.iter();
        loop {
            match freshness.look() {
                SourceLook::Fresh => break,
                SourceLook::Held => {
                    if let Some(wait) = held_waits.next() {
                        std::thread::sleep(*wait);
                        continue;
                    }
                }
                SourceLook::Changed => {}
            }
            self.discard_about_map_entry();
            return Err(AboutDriveError::Stale);
        }

        Ok(AboutDriveReply {
            candidates,
            target_saved: verified_target.target_saved,
            stamp: snap_after.stamp,
            partial,
            source_freshness: Some(freshness),
        })
    }
}

/// Three-part visibility fingerprint returned by one background scan pass:
/// `structural` covers bindings/domains/mounts/DB metadata (waking history),
/// `mount_digest` is the exact replica-independent verified mount digest shared
/// with foreground neighbour snapshots, and `replica_visibility` covers pure
/// replica file/graph rows (invalidating neighbours without waking history).
#[derive(Clone, Copy, PartialEq, Eq)]
struct VisibilityFingerprint {
    structural: [u8; 32],
    mount_digest: [u8; 32],
    replica_visibility: [u8; 32],
}

/// Last settled watcher baseline, combining the pass fingerprint with the
/// shared monotonic mount-change counter so ABA mount transitions observed by
/// a foreground lookup between polls still advance `drives_revision`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct WatchedFingerprint {
    structural: [u8; 32],
    mount_change_seq: u64,
    replica_visibility: [u8; 32],
}

/// Sentinel watcher fingerprint when no `Hq` is bound.
const UNBOUND_WATCHED_FP: WatchedFingerprint = WatchedFingerprint {
    structural: [0_u8; 32],
    mount_change_seq: 0,
    replica_visibility: [0_u8; 32],
};

enum ObservedDomainMounts<'a> {
    MissingState,
    Shut {
        files_server: &'a str,
    },
    Left {
        files_server: &'a str,
    },
    Active {
        files_server: &'a str,
        drives: &'a ReadOnlyDrives,
    },
    ReadError {
        files_server: &'a str,
    },
}

fn feed_mount_domain_state(hasher: &mut Sha256, source: &Source, mounts: ObservedDomainMounts<'_>) {
    feed_bytes(hasher, b"D", source.database.as_bytes());
    feed_bytes(hasher, b"A", source.actor.as_bytes());
    feed_bytes(hasher, b"C", source.client.as_bytes());
    match mounts {
        ObservedDomainMounts::MissingState => {
            hasher.update(b"M");
        }
        ObservedDomainMounts::Shut { files_server } => {
            hasher.update(b"S");
            feed_bytes(hasher, b"V", files_server.as_bytes());
            hasher.update(b"MS");
        }
        ObservedDomainMounts::Left { files_server } => {
            hasher.update(b"S");
            feed_bytes(hasher, b"V", files_server.as_bytes());
            hasher.update(b"ML");
        }
        ObservedDomainMounts::Active {
            files_server,
            drives,
        } => {
            hasher.update(b"S");
            feed_bytes(hasher, b"V", files_server.as_bytes());
            hasher.update(b"MA");
            hasher.update([u8::from(drives.incomplete)]);
            for drive in &drives.drives {
                feed_bytes(hasher, b"N", drive.drive.as_bytes());
                feed_bytes(hasher, b"P", drive.folder.as_os_str().as_encoded_bytes());
                feed_bytes(hasher, b"G", drive.generation.as_bytes());
            }
        }
        ObservedDomainMounts::ReadError { files_server } => {
            hasher.update(b"S");
            feed_bytes(hasher, b"V", files_server.as_bytes());
            hasher.update(b"ME");
        }
    }
}

const VIS_BATCH_LIMIT: usize = 1000;
const VIS_MAX_ROWS_PER_TABLE: usize = 100_000;

type SourceVisibilityKey = (String, String, String);

struct CachedSourceSig {
    replica: Weak<dyn Replica>,
    rows: u64,
    outbox: usize,
    conservative: bool,
    digest: [u8; 32],
}

enum TableHashOutcome {
    Hashed,
    MissingTable,
    Conservative,
    Cancelled,
}

enum SourceVisibilityDigest {
    Exact([u8; 32]),
    Conservative {
        digest: [u8; 32],
        state: keeper_ports::ReplicaState,
    },
    /// Rows came during the scan. What it read stands, and differs from the
    /// last one only where something visible does; the pass those rows ask for
    /// reads the rest, so nothing is kept of this one.
    Torn([u8; 32]),
    Cancelled,
}

#[cfg(test)]
type VisQueryHook = Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
fn vis_query_hook_slot() -> &'static std::sync::Mutex<Option<VisQueryHook>> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<Option<VisQueryHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn set_vis_query_hook(hook: Option<VisQueryHook>) {
    *vis_query_hook_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = hook;
}

#[cfg(test)]
fn invoke_vis_query_hook(table: &str) {
    let hook = vis_query_hook_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook(table);
    }
}

const VIS_SQL_FILES_HEAD_FIRST: &str =
    "SELECT id, domain, seq, drives FROM files_head WHERE domain = ?1 ORDER BY id LIMIT ?2";
const VIS_SQL_FILES_HEAD_NEXT: &str =
    "SELECT id, domain, seq, drives FROM files_head WHERE domain = ?1 AND id > ?2 ORDER BY id LIMIT ?3";

const VIS_SQL_FILES_ENTRIES_FIRST: &str =
    "SELECT id, parent_id, drive_key, name, name_fold, kind, lifecycle, revision, updated_seq \
     FROM files_entries WHERE domain = ?1 ORDER BY id LIMIT ?2";
const VIS_SQL_FILES_ENTRIES_NEXT: &str =
    "SELECT id, parent_id, drive_key, name, name_fold, kind, lifecycle, revision, updated_seq \
     FROM files_entries WHERE domain = ?1 AND id > ?2 ORDER BY id LIMIT ?3";

const VIS_SQL_FILES_SOURCES_FIRST: &str =
    "SELECT id, sources FROM files_entry_sources WHERE domain = ?1 ORDER BY id LIMIT ?2";
const VIS_SQL_FILES_SOURCES_NEXT: &str =
    "SELECT id, sources FROM files_entry_sources WHERE domain = ?1 AND id > ?2 ORDER BY id LIMIT ?3";

const VIS_SQL_KG_FILE_REFS_FIRST: &str = "SELECT entry_id, node_id, node_kind FROM kg_file_refs \
     WHERE graph = ?1 ORDER BY entry_id, node_id LIMIT ?2";
const VIS_SQL_KG_FILE_REFS_NEXT: &str = "SELECT entry_id, node_id, node_kind FROM kg_file_refs \
     WHERE graph = ?1 AND (entry_id > ?2 OR (entry_id = ?2 AND node_id > ?3)) \
     ORDER BY entry_id, node_id LIMIT ?4";

const VIS_SQL_KG_NODES_FIRST: &str =
    "SELECT id, lifecycle, merged_into_id, title, properties FROM kg_nodes \
     WHERE graph = ?1 AND kind = 'Resource' ORDER BY id LIMIT ?2";
const VIS_SQL_KG_NODES_NEXT: &str =
    "SELECT id, lifecycle, merged_into_id, title, properties FROM kg_nodes \
     WHERE graph = ?1 AND kind = 'Resource' AND id > ?2 ORDER BY id LIMIT ?3";

fn feed_bytes(hasher: &mut Sha256, tag: &[u8], bytes: &[u8]) {
    hasher.update(tag);
    hasher.update(u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_le_bytes());
    hasher.update(bytes);
}

fn feed_value(hasher: &mut Sha256, value: Option<&Value>) {
    match value {
        None | Some(Value::Null) => hasher.update(b"0"),
        Some(Value::String(text)) => feed_bytes(hasher, b"S", text.as_bytes()),
        Some(other) => {
            let encoded = other.to_string();
            feed_bytes(hasher, b"J", encoded.as_bytes());
        }
    }
}

#[cfg(test)]
fn sidecar_path(db: &Path, suffix: &str) -> PathBuf {
    let mut os = db.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn conservative_visibility_digest(state: keeper_ports::ReplicaState) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"CONSERVATIVE");
    hasher.update(state.rows.to_le_bytes());
    hasher.update(
        u64::try_from(state.outbox)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    hasher.finalize().into()
}

fn hash_keyset_by_id(
    source: &Source,
    hasher: &mut Sha256,
    table_name: &str,
    first_sql: &str,
    next_sql: &str,
    cols: &[&str],
    cancelled: &AtomicBool,
) -> TableHashOutcome {
    let mut cursor: Option<String> = None;
    let mut total_rows: usize = 0;

    loop {
        if cancelled.load(Ordering::Acquire) {
            return TableHashOutcome::Cancelled;
        }
        let remaining_plus_one = VIS_MAX_ROWS_PER_TABLE
            .saturating_sub(total_rows)
            .saturating_add(1);
        let limit = VIS_BATCH_LIMIT.min(remaining_plus_one);
        let rows = match &cursor {
            None => source
                .replica
                .query(first_sql, &[json!(&source.database), json!(limit)]),
            Some(last_id) => source.replica.query(
                next_sql,
                &[json!(&source.database), json!(last_id), json!(limit)],
            ),
        };
        #[cfg(test)]
        invoke_vis_query_hook(table_name);
        let _ = table_name;
        if cancelled.load(Ordering::Acquire) {
            return TableHashOutcome::Cancelled;
        }
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) if absent_graph_table(&error) => return TableHashOutcome::MissingTable,
            Err(_) => return TableHashOutcome::Conservative,
        };
        if rows.is_empty() {
            break;
        }
        if total_rows.saturating_add(rows.len()) > VIS_MAX_ROWS_PER_TABLE {
            return TableHashOutcome::Conservative;
        }
        for row in &rows {
            hasher.update(b"R");
            for col in cols {
                feed_value(hasher, row.get(*col));
            }
        }
        total_rows += rows.len();
        if rows.len() < limit {
            break;
        }
        let Some(last_id) = rows
            .last()
            .and_then(|row| row.get("id"))
            .and_then(Value::as_str)
        else {
            return TableHashOutcome::Conservative;
        };
        if cursor.as_deref().is_some_and(|prev| last_id <= prev) {
            return TableHashOutcome::Conservative;
        }
        cursor = Some(last_id.to_owned());
    }
    hasher.update(b"N");
    hasher.update(u64::try_from(total_rows).unwrap_or(u64::MAX).to_le_bytes());
    TableHashOutcome::Hashed
}

fn hash_keyset_kg_file_refs(
    source: &Source,
    hasher: &mut Sha256,
    cancelled: &AtomicBool,
) -> TableHashOutcome {
    let mut cursor: Option<(String, String)> = None;
    let mut total_rows: usize = 0;

    loop {
        if cancelled.load(Ordering::Acquire) {
            return TableHashOutcome::Cancelled;
        }
        let remaining_plus_one = VIS_MAX_ROWS_PER_TABLE
            .saturating_sub(total_rows)
            .saturating_add(1);
        let limit = VIS_BATCH_LIMIT.min(remaining_plus_one);
        let rows = match &cursor {
            None => source.replica.query(
                VIS_SQL_KG_FILE_REFS_FIRST,
                &[json!(&source.database), json!(limit)],
            ),
            Some((last_entry_id, last_node_id)) => source.replica.query(
                VIS_SQL_KG_FILE_REFS_NEXT,
                &[
                    json!(&source.database),
                    json!(last_entry_id),
                    json!(last_node_id),
                    json!(limit),
                ],
            ),
        };
        #[cfg(test)]
        invoke_vis_query_hook("kg_file_refs");
        if cancelled.load(Ordering::Acquire) {
            return TableHashOutcome::Cancelled;
        }
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) if absent_graph_table(&error) => return TableHashOutcome::MissingTable,
            Err(_) => return TableHashOutcome::Conservative,
        };
        if rows.is_empty() {
            break;
        }
        if total_rows.saturating_add(rows.len()) > VIS_MAX_ROWS_PER_TABLE {
            return TableHashOutcome::Conservative;
        }
        for row in &rows {
            hasher.update(b"R");
            feed_value(hasher, row.get("entry_id"));
            feed_value(hasher, row.get("node_id"));
            feed_value(hasher, row.get("node_kind"));
        }
        total_rows += rows.len();
        if rows.len() < limit {
            break;
        }
        let Some((last_entry_id, last_node_id)) = rows.last().and_then(|row| {
            Some((
                row.get("entry_id")?.as_str()?,
                row.get("node_id")?.as_str()?,
            ))
        }) else {
            return TableHashOutcome::Conservative;
        };
        if cursor.as_ref().is_some_and(|(prev_entry, prev_node)| {
            (last_entry_id, last_node_id) <= (prev_entry.as_str(), prev_node.as_str())
        }) {
            return TableHashOutcome::Conservative;
        }
        cursor = Some((last_entry_id.to_owned(), last_node_id.to_owned()));
    }
    hasher.update(b"N");
    hasher.update(u64::try_from(total_rows).unwrap_or(u64::MAX).to_le_bytes());
    TableHashOutcome::Hashed
}

struct VisTableSpec<'a> {
    tag: &'a [u8],
    table_name: &'a str,
    first_sql: &'a str,
    next_sql: &'a str,
    cols: &'a [&'a str],
}

fn compute_source_visibility_hash(
    source: &Source,
    state_before: keeper_ports::ReplicaState,
    cancelled: &AtomicBool,
) -> SourceVisibilityDigest {
    let mut hasher = Sha256::new();
    hasher.update(b"EXACT");

    let tables_by_id = [
        VisTableSpec {
            tag: b"H",
            table_name: "files_head",
            first_sql: VIS_SQL_FILES_HEAD_FIRST,
            next_sql: VIS_SQL_FILES_HEAD_NEXT,
            cols: &["id", "domain", "seq", "drives"],
        },
        VisTableSpec {
            tag: b"E",
            table_name: "files_entries",
            first_sql: VIS_SQL_FILES_ENTRIES_FIRST,
            next_sql: VIS_SQL_FILES_ENTRIES_NEXT,
            cols: &[
                "id",
                "parent_id",
                "drive_key",
                "name",
                "name_fold",
                "kind",
                "lifecycle",
                "revision",
                "updated_seq",
            ],
        },
        VisTableSpec {
            tag: b"S",
            table_name: "files_entry_sources",
            first_sql: VIS_SQL_FILES_SOURCES_FIRST,
            next_sql: VIS_SQL_FILES_SOURCES_NEXT,
            cols: &["id", "sources"],
        },
        VisTableSpec {
            tag: b"N",
            table_name: "kg_nodes",
            first_sql: VIS_SQL_KG_NODES_FIRST,
            next_sql: VIS_SQL_KG_NODES_NEXT,
            cols: &["id", "lifecycle", "merged_into_id", "title", "properties"],
        },
    ];

    for spec in tables_by_id {
        if cancelled.load(Ordering::Acquire) {
            return SourceVisibilityDigest::Cancelled;
        }
        hasher.update(spec.tag);
        match hash_keyset_by_id(
            source,
            &mut hasher,
            spec.table_name,
            spec.first_sql,
            spec.next_sql,
            spec.cols,
            cancelled,
        ) {
            TableHashOutcome::Hashed => hasher.update(b"H"),
            TableHashOutcome::MissingTable => hasher.update(b"A"),
            TableHashOutcome::Conservative => {
                let state = source.replica.state();
                return SourceVisibilityDigest::Conservative {
                    digest: conservative_visibility_digest(state),
                    state,
                };
            }
            TableHashOutcome::Cancelled => return SourceVisibilityDigest::Cancelled,
        }
    }

    if cancelled.load(Ordering::Acquire) {
        return SourceVisibilityDigest::Cancelled;
    }
    hasher.update(b"R");
    match hash_keyset_kg_file_refs(source, &mut hasher, cancelled) {
        TableHashOutcome::Hashed => hasher.update(b"H"),
        TableHashOutcome::MissingTable => hasher.update(b"A"),
        TableHashOutcome::Conservative => {
            let state = source.replica.state();
            return SourceVisibilityDigest::Conservative {
                digest: conservative_visibility_digest(state),
                state,
            };
        }
        TableHashOutcome::Cancelled => return SourceVisibilityDigest::Cancelled,
    }

    let digest = hasher.finalize().into();
    if source.replica.state().rows != state_before.rows {
        return SourceVisibilityDigest::Torn(digest);
    }

    SourceVisibilityDigest::Exact(digest)
}

fn compute_visibility_fingerprint(
    binding_gen: u64,
    drives: &HqDrives,
    hq: &Hq,
    source_cache: &mut HashMap<SourceVisibilityKey, CachedSourceSig>,
    cancelled: &AtomicBool,
) -> Option<VisibilityFingerprint> {
    if cancelled.load(Ordering::Acquire)
        || drives.live.binding_gen.load(Ordering::SeqCst) != binding_gen
    {
        return None;
    }
    let keyed_gen = drives.sync_keyed_generation();
    let bindings_rev = keeper_files::read_only::bindings_revision();
    let server = hq.status().borrow().server.clone().unwrap_or_default();

    let mut structural_hasher = Sha256::new();
    structural_hasher.update(b"BOUND");
    structural_hasher.update(b"K");
    structural_hasher.update(keyed_gen.to_le_bytes());
    structural_hasher.update(b"F");
    structural_hasher.update(bindings_rev.to_le_bytes());
    feed_bytes(&mut structural_hasher, b"S", server.as_bytes());

    let mut mount_hasher = Sha256::new();
    mount_hasher.update(b"MOUNT");
    feed_bytes(&mut mount_hasher, b"S", server.as_bytes());

    let mut replica_hasher = Sha256::new();
    replica_hasher.update(b"VIS");

    let mut sources = hq.sources();
    sources.sort_by(|a, b| {
        (&a.database, &a.actor, &a.client).cmp(&(&b.database, &b.actor, &b.client))
    });
    let mut seen_keys = HashSet::with_capacity(sources.len());
    for source in sources {
        if cancelled.load(Ordering::Acquire)
            || drives.live.binding_gen.load(Ordering::SeqCst) != binding_gen
        {
            return None;
        }
        let key = (
            source.database.clone(),
            source.actor.clone(),
            source.client.clone(),
        );
        seen_keys.insert(key.clone());

        feed_bytes(&mut structural_hasher, b"D", source.database.as_bytes());
        feed_bytes(&mut structural_hasher, b"A", source.actor.as_bytes());
        feed_bytes(&mut structural_hasher, b"C", source.client.as_bytes());
        match hq.files_state(&source.database) {
            Some((files_server, state_dir)) => {
                let layout = Layout::under(&state_dir);
                let shut = keeper_keyed::is_dir_shut(&state_dir);
                structural_hasher.update(b"S");
                feed_bytes(&mut structural_hasher, b"V", files_server.as_bytes());
                structural_hasher.update([u8::from(shut)]);
                // The store's files themselves are not looked at: keeper opens
                // and closes them again and again, after every round with the
                // server too, and that alone moves their time stamps. What it
                // changes of the bindings raises `bindings_revision`; a store
                // another program changed does not fit what is published of it
                // any more, and is unreadable below until it is read again.
                //
                // Strictly read-only, non-adopting mount/volume/marker check so
                // physical unmount, foreign/removed markers, or mount restoration
                // advance `drives_revision` even when `local_db` and the replica
                // stay untouched. Do not mutate `bindings_revision` here when
                // `shut` is true, or repeated polls while locked would busy-loop.
                if shut {
                    structural_hasher.update(b"MS");
                    feed_mount_domain_state(
                        &mut mount_hasher,
                        &source,
                        ObservedDomainMounts::Shut {
                            files_server: &files_server,
                        },
                    );
                } else {
                    match verified_drives_cancellable(
                        &layout,
                        &files_server,
                        &source.database,
                        cancelled,
                    ) {
                        Ok(None) => return None,
                        Ok(Some(DomainBindings::Left)) => {
                            structural_hasher.update(b"ML");
                            feed_mount_domain_state(
                                &mut mount_hasher,
                                &source,
                                ObservedDomainMounts::Left {
                                    files_server: &files_server,
                                },
                            );
                        }
                        Ok(Some(DomainBindings::Active(mut ro))) => {
                            ro.drives.sort_by(|a, b| {
                                (&a.drive, &a.folder, &a.generation).cmp(&(
                                    &b.drive,
                                    &b.folder,
                                    &b.generation,
                                ))
                            });
                            structural_hasher.update(b"MA");
                            structural_hasher.update([u8::from(ro.incomplete)]);
                            for drive in &ro.drives {
                                feed_bytes(&mut structural_hasher, b"N", drive.drive.as_bytes());
                                feed_bytes(
                                    &mut structural_hasher,
                                    b"P",
                                    drive.folder.as_os_str().as_encoded_bytes(),
                                );
                                feed_bytes(
                                    &mut structural_hasher,
                                    b"G",
                                    drive.generation.as_bytes(),
                                );
                            }
                            feed_mount_domain_state(
                                &mut mount_hasher,
                                &source,
                                ObservedDomainMounts::Active {
                                    files_server: &files_server,
                                    drives: &ro,
                                },
                            );
                        }
                        Err(_) => {
                            structural_hasher.update(b"ME");
                            feed_mount_domain_state(
                                &mut mount_hasher,
                                &source,
                                ObservedDomainMounts::ReadError {
                                    files_server: &files_server,
                                },
                            );
                        }
                    }
                }
            }
            None => {
                structural_hasher.update(b"M");
                feed_mount_domain_state(
                    &mut mount_hasher,
                    &source,
                    ObservedDomainMounts::MissingState,
                );
            }
        }

        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let state = source.replica.state();
        let cached = source_cache
            .get(&key)
            .filter(|entry| {
                entry.rows == state.rows
                    && (!entry.conservative || entry.outbox == state.outbox)
                    && entry
                        .replica
                        .upgrade()
                        .is_some_and(|prev| Arc::ptr_eq(&prev, &source.replica))
            })
            .map(|entry| entry.digest);
        let digest = match cached {
            Some(digest) => digest,
            None => match compute_source_visibility_hash(&source, state, cancelled) {
                SourceVisibilityDigest::Exact(digest) => {
                    source_cache.insert(
                        key,
                        CachedSourceSig {
                            replica: Arc::downgrade(&source.replica),
                            rows: state.rows,
                            outbox: state.outbox,
                            conservative: false,
                            digest,
                        },
                    );
                    digest
                }
                SourceVisibilityDigest::Conservative { digest, state } => {
                    source_cache.insert(
                        key,
                        CachedSourceSig {
                            replica: Arc::downgrade(&source.replica),
                            rows: state.rows,
                            outbox: state.outbox,
                            conservative: true,
                            digest,
                        },
                    );
                    digest
                }
                SourceVisibilityDigest::Torn(digest) => {
                    source_cache.remove(&key);
                    digest
                }
                SourceVisibilityDigest::Cancelled => return None,
            },
        };
        feed_bytes(&mut replica_hasher, b"D", source.database.as_bytes());
        feed_bytes(&mut replica_hasher, b"A", source.actor.as_bytes());
        feed_bytes(&mut replica_hasher, b"C", source.client.as_bytes());
        replica_hasher.update(b"H");
        replica_hasher.update(digest);
    }
    if cancelled.load(Ordering::Acquire)
        || drives.live.binding_gen.load(Ordering::SeqCst) != binding_gen
    {
        return None;
    }
    source_cache.retain(|k, _| seen_keys.contains(k));
    Some(VisibilityFingerprint {
        structural: structural_hasher.finalize().into(),
        mount_digest: mount_hasher.finalize().into(),
        replica_visibility: replica_hasher.finalize().into(),
    })
}

fn json_str_encoded_len(s: &str) -> usize {
    let mut len = 2_usize.saturating_add(s.len());
    for b in s.bytes() {
        match b {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => {
                len = len.saturating_add(1);
            }
            0x00..=0x1f => {
                len = len.saturating_add(5);
            }
            _ => {}
        }
    }
    len
}

fn about_string_heap_bytes(s: &String) -> usize {
    if s.capacity() == 0 {
        0
    } else {
        s.capacity().saturating_add(ABOUT_ALLOC_OVERHEAD)
    }
}

fn about_vec_heap_bytes(cap: usize) -> usize {
    if cap == 0 {
        0
    } else {
        cap.saturating_mul(std::mem::size_of::<String>())
            .saturating_add(ABOUT_ALLOC_OVERHEAD)
    }
}

/// Conservative retained byte cost of a `HashMap<K, V>` table for `cap` entries
/// (hashbrown SwissTable: power-of-two bucket count at 7/8 load factor, entry
/// slots, control bytes, alignment padding, and allocator header).
fn about_hashmap_table_bytes<K, V>(cap: usize) -> usize {
    if cap == 0 {
        return 0;
    }
    let min_buckets = cap.saturating_mul(8).div_ceil(7).max(4);
    let buckets = min_buckets
        .checked_next_power_of_two()
        .unwrap_or(usize::MAX);
    buckets
        .saturating_mul(std::mem::size_of::<(K, V)>().saturating_add(1))
        .saturating_add(16)
        .saturating_add(64)
}

fn about_predicted_hashmap_table_bytes<K, V>(next_len: usize, cur_cap: usize) -> usize {
    if next_len == 0 && cur_cap == 0 {
        return 0;
    }
    let cap = if next_len > cur_cap {
        if cur_cap == 0 {
            4
        } else {
            cur_cap.saturating_mul(2).max(next_len)
        }
    } else {
        cur_cap
    };
    about_hashmap_table_bytes::<K, V>(cap)
}

/// Conservative retained allocation footprint of the lazy `t3_about` map
/// (`HashMap<String, Vec<String>>`), accounting for table buckets, key/value
/// `String` capacities, `Vec` spare capacities, and per-allocation overhead.
#[cfg(test)]
fn about_map_retained_bytes(by_uri: &HashMap<String, Vec<String>>) -> usize {
    let mut total = std::mem::size_of::<HashMap<String, Vec<String>>>().saturating_add(
        about_hashmap_table_bytes::<String, Vec<String>>(by_uri.capacity()),
    );
    for (uri, ids) in by_uri {
        total = total
            .saturating_add(about_string_heap_bytes(uri))
            .saturating_add(about_vec_heap_bytes(ids.capacity()));
        for id in ids {
            total = total.saturating_add(about_string_heap_bytes(id));
        }
    }
    total
}

enum DomainDrivesState {
    Ready(ReadOnlyDrives),
    Left,
    MissingState,
    ReadError,
}

struct DomainSnapshot {
    hq: Arc<Hq>,
    server: String,
    source: Source,
    write_gen: u64,
    drives_state: DomainDrivesState,
}

struct NeighbourStateSnapshot {
    binding_gen: u64,
    hq: Arc<Hq>,
    keyed_gen: u64,
    bindings_rev: u64,
    mount_change_seq: u64,
    server: String,
    domains: Vec<DomainSnapshot>,
    stamp: String,
}

enum SnapshotOutcome {
    Unbound,
    Bound(NeighbourStateSnapshot),
}

fn stale_neighbour_reply(
    query: &NeighbourDriveQuery,
    partial: bool,
    stamp_after: String,
) -> NeighbourDriveReply {
    NeighbourDriveReply {
        files: vec![None; query.files.len()],
        notes: vec![None; query.notes.len()],
        subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
        partial,
        stale: true,
        stamp_after,
    }
}

/// One held domain opened read-only for a single [`HqDrives::resolve_neighbours`] pass.
struct OpenDomain {
    server: String,
    domain: String,
    source: Source,
    manifest: ManifestView,
    labelled: HashSet<String>,
    /// Live non-reserved drives listed in `files_head`.
    drives: Vec<String>,
    /// Currently mounted, verified local drive roots `(drive_name, root_path)`.
    held_mounts: Vec<(String, PathBuf)>,
}

/// Per-domain eligibility status for explicit subject resolution.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SubjectDomainStatus {
    /// Uniquely held, non-incomplete, manifest opened; index into `domains`.
    Ready(usize),
    /// Explicitly left on this device (subjects resolve to `Absent`).
    Left,
    /// Duplicate across servers/sources, incomplete binding, missing state,
    /// shut, or unreadable manifest (subjects resolve to `Ambiguous`).
    Ambiguous,
}

/// Active, unmerged `Resource` node read from `kg_nodes`.
struct ActiveResourceNode {
    id: String,
    title: String,
    properties: Option<Value>,
}

enum GraphLookup<T> {
    Found(T),
    Absent,
    Error,
}

fn is_reserved_drive(drive: &str) -> bool {
    keeper_files_api::names::fold(drive)
        == keeper_files_api::names::fold(keeper_files_api::RESERVED_DRIVE)
}

fn absent_graph_table(error: &ReplicaError) -> bool {
    error.to_string().contains("no such table")
}

fn row_text(row: &Map<String, Value>, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn node_title_or_name(node_title: &str, entry_name: &str) -> String {
    let trimmed = node_title.trim();
    if trimmed.is_empty() {
        entry_name.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn is_markdown_name(name: &str) -> bool {
    name.len() > 3 && name.to_lowercase().ends_with(".md")
}

fn is_person_properties(properties: Option<&Value>) -> bool {
    let map: Cow<'_, Map<String, Value>> = match properties {
        Some(Value::Object(map)) => Cow::Borrowed(map),
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => Cow::Owned(map),
            _ => return false,
        },
        _ => return false,
    };
    map.get("okf:type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("person"))
}

fn note_kind(properties: Option<&Value>) -> ResolvedNeighbourKind {
    if is_person_properties(properties) {
        ResolvedNeighbourKind::Person
    } else {
        ResolvedNeighbourKind::Note
    }
}

fn contains_encoded_traversal(path: &str) -> bool {
    path.as_bytes().windows(3).any(|window| {
        window[0] == b'%'
            && matches!(
                [
                    window[1].to_ascii_lowercase(),
                    window[2].to_ascii_lowercase(),
                ],
                [b'2', b'e'] | [b'2', b'f'] | [b'5', b'c'] | [b'0', b'0']
            )
    })
}

fn clean_relative_path(path: &str, allow_empty: bool) -> Option<String> {
    if path.is_empty() {
        return allow_empty.then(String::new);
    }
    if path.contains('\\') || path.chars().any(char::is_control) || contains_encoded_traversal(path)
    {
        return None;
    }
    let segments = keeper_paths::plain_segments(path).ok()?;
    if segments.is_empty() {
        return allow_empty.then(String::new);
    }
    let mut joined = String::with_capacity(path.len());
    for (idx, seg) in segments.iter().enumerate() {
        let piece = seg.to_str()?;
        if idx > 0 {
            joined.push('/');
        }
        joined.push_str(piece);
    }
    Some(joined)
}

fn clean_base_path(base: &str) -> Option<&Path> {
    if base.is_empty()
        || base.contains('\\')
        || base.contains("//")
        || base.chars().any(char::is_control)
        || base.contains('\u{FFFD}')
        || base.split('/').any(|seg| matches!(seg, "." | ".."))
    {
        return None;
    }
    let path = Path::new(base);
    if !path.is_absolute() {
        return None;
    }
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {}
            Component::CurDir | Component::ParentDir => return None,
        }
    }
    Some(path)
}

fn join_drive_relative(suffix: &Path, relative_path: &str) -> Option<String> {
    let mut suffix_parts = Vec::new();
    for component in suffix.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        suffix_parts.push(part.to_str()?);
    }
    let suffix_str = suffix_parts.join("/");
    let clean_suffix = clean_relative_path(&suffix_str, true)?;
    let clean_rel = clean_relative_path(relative_path, false)?;
    let base_rel = keeper_paths::lexical_join(Path::new(""), &clean_suffix).ok()?;
    let joined = keeper_paths::lexical_join(&base_rel, &clean_rel).ok()?;
    let mut joined_parts = Vec::new();
    for component in joined.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        joined_parts.push(part.to_str()?);
    }
    let rel = joined_parts.join("/");
    clean_relative_path(&rel, false)
}

type OpenedNeighbourDomains = (
    Vec<OpenDomain>,
    HashMap<String, usize>,
    HashMap<String, SubjectDomainStatus>,
);

fn open_domains_for_neighbours(
    snapshots: Vec<DomainSnapshot>,
    cancelled: &AtomicBool,
    partial: &mut bool,
) -> Option<OpenedNeighbourDomains> {
    let mut raw_domain_counts: HashMap<String, usize> = HashMap::with_capacity(snapshots.len());
    for snap in &snapshots {
        *raw_domain_counts
            .entry(snap.source.database.clone())
            .or_insert(0) += 1;
    }
    let mut held_domain_counts: HashMap<String, usize> = HashMap::with_capacity(snapshots.len());
    let mut subject_states: HashMap<String, SubjectDomainStatus> =
        HashMap::with_capacity(snapshots.len());
    let mut domains = Vec::with_capacity(snapshots.len());
    for snap in snapshots {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let domain = snap.source.database.clone();
        let is_duplicate = raw_domain_counts.get(&domain).copied().unwrap_or(0) > 1;
        if is_duplicate {
            subject_states.insert(domain.clone(), SubjectDomainStatus::Ambiguous);
        }
        let mut domain_incomplete = false;
        let verified = match snap.drives_state {
            DomainDrivesState::Left => {
                tracing::debug!(
                    code = "neighbours_domain_left",
                    "companion: neighbour read skipped"
                );
                if !is_duplicate {
                    subject_states.insert(domain, SubjectDomainStatus::Left);
                }
                continue;
            }
            DomainDrivesState::MissingState => {
                tracing::debug!(
                    code = "neighbours_state_missing",
                    "companion: neighbour read skipped"
                );
                *partial = true;
                subject_states.insert(domain, SubjectDomainStatus::Ambiguous);
                continue;
            }
            DomainDrivesState::ReadError => {
                tracing::debug!(
                    code = "neighbours_drive_unread",
                    "companion: neighbour read skipped"
                );
                *partial = true;
                subject_states.insert(domain, SubjectDomainStatus::Ambiguous);
                continue;
            }
            DomainDrivesState::Ready(ro) => {
                if ro.incomplete {
                    tracing::debug!(
                        code = "neighbours_drive_incomplete",
                        "companion: neighbour read skipped"
                    );
                    *partial = true;
                    domain_incomplete = true;
                }
                ro.drives
            }
        };
        *held_domain_counts.entry(domain.clone()).or_insert(0) += 1;
        let manifest = ManifestView::new(snap.source.clone()).without_logs();
        let labelled = match manifest.labelled_entries() {
            Ok(labelled) => labelled,
            Err(_) => {
                tracing::debug!(
                    code = "neighbours_labelled_unread",
                    "companion: neighbour read skipped"
                );
                *partial = true;
                subject_states.insert(domain, SubjectDomainStatus::Ambiguous);
                continue;
            }
        };
        let drives: Vec<String> = match manifest.person_drives() {
            Ok(drives) => drives
                .into_iter()
                .filter(|name| !is_reserved_drive(name))
                .collect(),
            Err(_) => {
                tracing::debug!(
                    code = "neighbours_drives_unread",
                    "companion: neighbour read skipped"
                );
                *partial = true;
                subject_states.insert(domain, SubjectDomainStatus::Ambiguous);
                continue;
            }
        };
        let held_mounts = verified
            .into_iter()
            .filter(|row| {
                !is_reserved_drive(&row.drive) && drives.iter().any(|drive| drive == &row.drive)
            })
            .map(|row| (row.drive, row.folder))
            .collect();
        let server_matches_state =
            snap.hq
                .files_state(&domain)
                .is_some_and(|(files_server, state_dir)| {
                    !snap.server.is_empty()
                        && files_server == snap.server
                        && !keeper_keyed::is_dir_shut(&state_dir)
                });
        let idx = domains.len();
        domains.push(OpenDomain {
            server: snap.server,
            domain: domain.clone(),
            source: snap.source,
            manifest,
            labelled,
            drives,
            held_mounts,
        });
        if !is_duplicate && !domain_incomplete && server_matches_state {
            subject_states.insert(domain, SubjectDomainStatus::Ready(idx));
        } else {
            subject_states.insert(domain, SubjectDomainStatus::Ambiguous);
        }
    }
    Some((domains, held_domain_counts, subject_states))
}

fn active_resource_node(source: &Source, node_id: &str) -> GraphLookup<ActiveResourceNode> {
    if node_id.is_empty() {
        return GraphLookup::Absent;
    }
    let rows = match source.replica.query(
        "SELECT id, kind, title, lifecycle, merged_into_id, properties \
         FROM kg_nodes WHERE graph = ?1 AND id = ?2",
        &[json!(&source.database), json!(node_id)],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return GraphLookup::Absent,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_kg_nodes_error",
                "companion: neighbour read skipped"
            );
            return GraphLookup::Error;
        }
    };
    if rows.len() != 1 {
        return GraphLookup::Absent;
    }
    let row = &rows[0];
    let id = row_text(row, "id");
    let kind = row_text(row, "kind");
    let lifecycle = row_text(row, "lifecycle");
    let merged_into = row_text(row, "merged_into_id");
    if id != node_id || kind != "Resource" || lifecycle != "active" || !merged_into.is_empty() {
        return GraphLookup::Absent;
    }
    GraphLookup::Found(ActiveResourceNode {
        id,
        title: row_text(row, "title"),
        properties: row.get("properties").cloned(),
    })
}

fn unique_resource_for_entry(source: &Source, entry_id: &str) -> GraphLookup<ActiveResourceNode> {
    if entry_id.is_empty() {
        return GraphLookup::Absent;
    }
    let forward = match source.replica.query(
        "SELECT node_id, node_kind FROM kg_file_refs WHERE graph = ?1 AND entry_id = ?2",
        &[json!(&source.database), json!(entry_id)],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return GraphLookup::Absent,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_kg_refs_forward_error",
                "companion: neighbour read skipped"
            );
            return GraphLookup::Error;
        }
    };
    if forward.len() != 1 {
        return GraphLookup::Absent;
    }
    let node_id = row_text(&forward[0], "node_id");
    let node_kind = row_text(&forward[0], "node_kind");
    if node_id.is_empty() || node_kind != "Resource" {
        return GraphLookup::Absent;
    }
    let reverse = match source.replica.query(
        "SELECT entry_id, node_kind FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2",
        &[json!(&source.database), json!(&node_id)],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return GraphLookup::Absent,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_kg_refs_reverse_error",
                "companion: neighbour read skipped"
            );
            return GraphLookup::Error;
        }
    };
    if reverse.len() != 1
        || row_text(&reverse[0], "entry_id") != entry_id
        || row_text(&reverse[0], "node_kind") != "Resource"
    {
        return GraphLookup::Absent;
    }
    active_resource_node(source, &node_id)
}

fn unique_entry_for_resource_node(
    source: &Source,
    node_id: &str,
) -> GraphLookup<(ActiveResourceNode, String)> {
    let node = match active_resource_node(source, node_id) {
        GraphLookup::Found(node) => node,
        GraphLookup::Absent => return GraphLookup::Absent,
        GraphLookup::Error => return GraphLookup::Error,
    };
    let by_node = match source.replica.query(
        "SELECT entry_id, node_kind FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2",
        &[json!(&source.database), json!(&node.id)],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return GraphLookup::Absent,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_kg_refs_node_error",
                "companion: neighbour read skipped"
            );
            return GraphLookup::Error;
        }
    };
    if by_node.len() != 1 || row_text(&by_node[0], "node_kind") != "Resource" {
        return GraphLookup::Absent;
    }
    let entry_id = row_text(&by_node[0], "entry_id");
    if entry_id.is_empty() {
        return GraphLookup::Absent;
    }
    let by_entry = match source.replica.query(
        "SELECT node_id, node_kind FROM kg_file_refs WHERE graph = ?1 AND entry_id = ?2",
        &[json!(&source.database), json!(&entry_id)],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return GraphLookup::Absent,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_kg_refs_entry_error",
                "companion: neighbour read skipped"
            );
            return GraphLookup::Error;
        }
    };
    if by_entry.len() != 1
        || row_text(&by_entry[0], "node_id") != node.id
        || row_text(&by_entry[0], "node_kind") != "Resource"
    {
        return GraphLookup::Absent;
    }
    GraphLookup::Found((node, entry_id))
}

/// Verify that `entry` is a live, unlabelled, non-reserved entry of
/// `expected_kind` in `domain` with valid, live, unlabelled, non-cyclic
/// directory ancestry up to a live non-reserved drive root listed in
/// `domain.drives`. Returns the verified physical manifest drive key
/// (`<domain>/<drive>`).
fn live_visible_entry_drive(
    domain: &OpenDomain,
    entry: &FileEntry,
    expected_kind: EntryKind,
) -> Result<Option<String>, FilesError> {
    if entry.domain != domain.domain
        || entry.kind != expected_kind
        || entry.lifecycle != EntryLifecycle::Live
        || keeper_files_api::rules::is_reserved_drive_key(&entry.drive_key)
        || domain.labelled.contains(&entry.id)
    {
        return Ok(None);
    }
    if entry.is_root() {
        let expected_key = keeper_files_api::ids::drive_key(&domain.domain, &entry.name);
        let ok = expected_kind == EntryKind::Dir
            && !is_reserved_drive(&entry.name)
            && entry.drive_key == expected_key
            && domain.drives.iter().any(|drive| drive == &entry.name);
        return Ok(ok.then(|| entry.drive_key.clone()));
    }
    let mut visited = HashSet::new();
    visited.insert(entry.id.clone());
    let mut parent_id = entry.parent_id.clone();
    for _ in 0..=keeper_files_api::MAX_DEPTH {
        if !visited.insert(parent_id.clone()) {
            return Ok(None);
        }
        let Some(parent) = domain.manifest.entry(&parent_id)? else {
            return Ok(None);
        };
        if parent.domain != domain.domain
            || parent.kind != EntryKind::Dir
            || parent.lifecycle != EntryLifecycle::Live
            || keeper_files_api::rules::is_reserved_drive_key(&parent.drive_key)
            || parent.drive_key != entry.drive_key
            || domain.labelled.contains(&parent.id)
        {
            return Ok(None);
        }
        if parent.is_root() {
            let expected_key = keeper_files_api::ids::drive_key(&domain.domain, &parent.name);
            let ok = !is_reserved_drive(&parent.name)
                && parent.drive_key == expected_key
                && domain.drives.iter().any(|drive| drive == &parent.name);
            return Ok(ok.then(|| entry.drive_key.clone()));
        }
        parent_id = parent.parent_id;
    }
    Ok(None)
}

fn is_live_visible_file(domain: &OpenDomain, entry: &FileEntry) -> Result<bool, FilesError> {
    live_visible_entry_drive(domain, entry, EntryKind::File).map(|drive| drive.is_some())
}

fn is_valid_about_target_fields(target: &AboutDriveTarget) -> bool {
    if target.server.is_empty()
        || target.server.len() > ABOUT_SUBJECT_MAX_BYTES
        || target
            .server
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    if !keeper_files_api::agent_write::is_domain_name(&target.domain) || !is_ulid(&target.node_id) {
        return false;
    }
    let link = keeper_link_api::node_link(&target.domain, &target.node_id);
    link.len() <= ABOUT_SUBJECT_MAX_BYTES
        && !is_forbidden_subject_escape(&link)
        && matches!(
            keeper_link_api::parse(&link),
            Ok(Link::Resource(Resource::Node { domain, node }))
                if domain == target.domain && node == target.node_id
        )
}

fn validate_about_uri_for_domain(raw_uri: &str, expected_domain: &str) -> Option<String> {
    if raw_uri.is_empty()
        || raw_uri.len() > ABOUT_SUBJECT_MAX_BYTES
        || is_forbidden_subject_escape(raw_uri)
    {
        return None;
    }
    let Ok(Link::Resource(Resource::Node { domain, node })) = keeper_link_api::parse(raw_uri)
    else {
        return None;
    };
    if domain != expected_domain
        || !is_ulid(&node)
        || keeper_link_api::node_link(&domain, &node) != raw_uri
    {
        return None;
    }
    Some(node)
}

fn collect_uri_candidates(
    entries: Option<&Vec<String>>,
    target_node_id: &str,
) -> (Vec<String>, bool) {
    let Some(entries) = entries else {
        return (Vec::new(), false);
    };
    let mut out = Vec::with_capacity(entries.len().min(ABOUT_CANDIDATE_CAP));
    let mut hit_cap = false;
    for id in entries {
        if id == target_node_id {
            continue;
        }
        if out.len() >= ABOUT_CANDIDATE_CAP {
            hit_cap = true;
            break;
        }
        out.push(id.clone());
    }
    (out, hit_cap)
}

/// Whether `s` begins with `files:` (trimmed, ASCII case-insensitive),
/// detecting evidence of a file locator independently of `$locator.kind`.
fn starts_with_file_prefix(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() >= file_ref::PREFIX.len()
        && trimmed.as_bytes()[..file_ref::PREFIX.len()]
            .eq_ignore_ascii_case(file_ref::PREFIX.as_bytes())
}

/// Detect ANY evidence of a `files:` locator anywhere inside `$locator`
/// (whether in `locator`, `value`, `uri`, nested arrays/objects, or a bare
/// string), independently of `"kind"` (Story 3.4).
fn value_has_file_locator_evidence(v: &Value) -> bool {
    match v {
        Value::String(s) => starts_with_file_prefix(s),
        Value::Array(items) => items.iter().any(value_has_file_locator_evidence),
        Value::Object(map) => map.values().any(value_has_file_locator_evidence),
        _ => false,
    }
}

enum EntryLocatorBinding {
    None,
    Valid {
        entry_id: String,
        entry_kind: EntryKind,
    },
    Broken,
}

fn classify_entry_locator(
    domain: &str,
    kind: &str,
    props: &Map<String, Value>,
) -> EntryLocatorBinding {
    let mut dir_entry: Option<String> = None;
    if let Some(dir_val) = props.get(file_ref::DIRECTORY) {
        if kind != "Collection" || props.contains_key(file_ref::PROFILE_VERSION) {
            return EntryLocatorBinding::Broken;
        }
        let Some(target) = dir_val.as_str().and_then(file_ref::parse) else {
            return EntryLocatorBinding::Broken;
        };
        if target.domain != domain {
            return EntryLocatorBinding::Broken;
        }
        dir_entry = Some(target.entry_id);
    }

    let mut file_entry: Option<String> = None;
    if let Some(loc_val) = props.get(locator::MEMBER) {
        if kind != "Resource" {
            return EntryLocatorBinding::Broken;
        }
        let Some(loc_obj) = loc_val.as_object() else {
            return EntryLocatorBinding::Broken;
        };
        let has_file_evidence = value_has_file_locator_evidence(loc_val);
        // Require non-empty string `kind` and non-empty string `locator` on
        // EVERY `$locator` envelope so missing, null, or malformed metadata
        // can NEVER widen scope to graph-only.
        let Some(loc_kind) = loc_obj
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return EntryLocatorBinding::Broken;
        };
        let Some(loc_text) = loc_obj
            .get("locator")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return EntryLocatorBinding::Broken;
        };
        if has_file_evidence || loc_kind == "internal" {
            if loc_kind != "internal" {
                return EntryLocatorBinding::Broken;
            }
            if let Some(mgmt) = loc_obj.get("management") {
                if mgmt.as_str() != Some("managed") {
                    return EntryLocatorBinding::Broken;
                }
            }
            if !loc_text.starts_with(file_ref::PREFIX) {
                return EntryLocatorBinding::Broken;
            }
            let Some(target) = file_ref::parse(loc_text) else {
                return EntryLocatorBinding::Broken;
            };
            if target.domain != domain {
                return EntryLocatorBinding::Broken;
            }
            file_entry = Some(target.entry_id);
        }
    }

    match (file_entry, dir_entry) {
        (Some(_), Some(_)) => EntryLocatorBinding::Broken,
        (Some(entry_id), None) => EntryLocatorBinding::Valid {
            entry_id,
            entry_kind: EntryKind::File,
        },
        (None, Some(entry_id)) => EntryLocatorBinding::Valid {
            entry_id,
            entry_kind: EntryKind::Dir,
        },
        (None, None) => EntryLocatorBinding::None,
    }
}

/// Strictly bounded SQL projection of `kg_nodes` verification fields (NEVER
/// selects raw `properties` across the replica port; Story 3.4).
const BOUNDED_NODE_VERIFY_COLS: &str = "\
    id, \
    CASE WHEN length(CAST(kind AS BLOB)) > 64 THEN '__cut__' ELSE kind END AS kind, \
    CASE WHEN title IS NULL THEN '' WHEN length(CAST(title AS BLOB)) > 4096 THEN substr(title, 1, 512) ELSE title END AS title, \
    CASE WHEN length(CAST(lifecycle AS BLOB)) > 32 THEN '__cut__' ELSE lifecycle END AS lifecycle, \
    CASE WHEN merged_into_id IS NULL OR merged_into_id = '' THEN '' ELSE '__merged__' END AS merged_into_id, \
    CASE WHEN json_valid(properties) AND json_type(properties) = 'object' THEN 1 ELSE 0 END AS props_valid, \
    CASE WHEN json_valid(properties) AND json_type(properties, '$.\"okf:directory\"') IS NOT NULL THEN 1 ELSE 0 END AS has_dir, \
    CASE \
      WHEN NOT json_valid(properties) OR json_type(properties, '$.\"okf:directory\"') IS NULL THEN NULL \
      WHEN json_type(properties, '$.\"okf:directory\"') != 'text' THEN '__malformed__' \
      WHEN length(CAST(json_extract(properties, '$.\"okf:directory\"') AS BLOB)) > 256 THEN '__cut__' \
      ELSE json_extract(properties, '$.\"okf:directory\"') \
    END AS dir_prop, \
    CASE WHEN json_valid(properties) AND json_type(properties, '$.\"okf:profile_version\"') IS NOT NULL THEN 1 ELSE 0 END AS has_profile_version, \
    CASE WHEN json_valid(properties) AND json_type(properties, '$.\"$locator\"') IS NOT NULL THEN 1 ELSE 0 END AS has_locator, \
    CASE WHEN json_valid(properties) THEN json_type(properties, '$.\"$locator\"') ELSE NULL END AS locator_type, \
    CASE \
      WHEN NOT json_valid(properties) OR json_type(properties, '$.\"$locator\"') IS NULL THEN NULL \
      WHEN length(CAST(json_extract(properties, '$.\"$locator\"') AS BLOB)) > 16384 THEN '__cut__' \
      ELSE json_extract(properties, '$.\"$locator\"') \
    END AS locator_json, \
    CASE \
      WHEN json_valid(properties) \
           AND json_type(properties, '$.\"okf:extra\".\"t3_environment\"') = 'text' \
           AND length(CAST(json_extract(properties, '$.\"okf:extra\".\"t3_environment\"') AS BLOB)) <= 256 \
        THEN json_extract(properties, '$.\"okf:extra\".\"t3_environment\"') \
      ELSE NULL \
    END AS t3_environment, \
    CASE \
      WHEN json_valid(properties) \
           AND json_type(properties, '$.\"okf:extra\".\"t3_project\"') = 'text' \
           AND length(CAST(json_extract(properties, '$.\"okf:extra\".\"t3_project\"') AS BLOB)) <= 2048 \
        THEN json_extract(properties, '$.\"okf:extra\".\"t3_project\"') \
      ELSE NULL \
    END AS t3_project, \
    CASE \
      WHEN json_valid(properties) \
           AND json_type(properties, '$.\"okf:extra\".\"t3_thread\"') = 'text' \
           AND length(CAST(json_extract(properties, '$.\"okf:extra\".\"t3_thread\"') AS BLOB)) <= 2048 \
        THEN json_extract(properties, '$.\"okf:extra\".\"t3_thread\"') \
      ELSE NULL \
    END AS t3_thread, \
    CASE WHEN json_valid(properties) THEN json_type(properties, '$.\"okf:extra\".\"part\"') ELSE NULL END AS part_type, \
    CASE \
      WHEN NOT json_valid(properties) OR json_type(properties, '$.\"okf:extra\".\"part\"') IS NULL THEN NULL \
      WHEN length(CAST(json_extract(properties, '$.\"okf:extra\".\"part\"') AS BLOB)) > 32 THEN '__malformed__' \
      ELSE CAST(json_extract(properties, '$.\"okf:extra\".\"part\"') AS TEXT) \
    END AS part_text";

fn row_flag(row: &Map<String, Value>, key: &str) -> bool {
    row.get(key).and_then(Value::as_i64) == Some(1)
}

/// Reconstruct the minimal bounded properties map (`okf:directory`,
/// `okf:profile_version`, `$locator`) from a bounded SQL projection row so
/// [`classify_entry_locator`] runs identically without pulling unbounded
/// `properties` blobs across the replica port.
fn reconstruct_bounded_locator_props(row: &Map<String, Value>) -> Option<Map<String, Value>> {
    if !row_flag(row, "props_valid") {
        return None;
    }
    let mut props = Map::new();
    if row_flag(row, "has_profile_version") {
        props.insert(file_ref::PROFILE_VERSION.to_owned(), Value::Bool(true));
    }
    if row_flag(row, "has_dir") {
        let val = match row.get("dir_prop").and_then(Value::as_str) {
            Some(s) if s != ABOUT_SENTINEL_CUT && s != ABOUT_SENTINEL_MALFORMED => {
                Value::String(s.to_owned())
            }
            _ => Value::Null,
        };
        props.insert(file_ref::DIRECTORY.to_owned(), val);
    }
    if row_flag(row, "has_locator") {
        let loc_type = row.get("locator_type").and_then(Value::as_str);
        let loc_raw = row.get("locator_json");
        let val = match (loc_type, loc_raw) {
            (Some("object"), Some(Value::String(text))) if text != ABOUT_SENTINEL_CUT => {
                serde_json::from_str::<Value>(text).unwrap_or(Value::Null)
            }
            (Some("object"), Some(Value::Object(map))) => Value::Object(map.clone()),
            (Some("text"), Some(Value::String(text))) if text != ABOUT_SENTINEL_CUT => {
                Value::String(text.clone())
            }
            _ => Value::Null,
        };
        props.insert(locator::MEMBER.to_owned(), val);
    }
    Some(props)
}

struct SavedExtraMeta {
    environment_id: String,
    project_id: String,
    thread_id: String,
    part: Option<u32>,
    malformed_part: bool,
}

fn extract_bounded_saved_meta(row: &Map<String, Value>) -> Option<SavedExtraMeta> {
    let str_field = |key: &str| -> Option<String> {
        let raw = row.get(key)?.as_str()?;
        (!raw.trim().is_empty()).then(|| raw.to_owned())
    };
    let environment_id = str_field("t3_environment")?;
    let project_id = str_field("t3_project")?;
    let thread_id = str_field("t3_thread")?;
    let part_type = row.get("part_type").and_then(Value::as_str);
    let part_text = row.get("part_text").and_then(Value::as_str);
    let (part, malformed_part) = match part_type {
        None | Some("null") => (None, false),
        Some("integer") => match part_text
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|v| *v >= 1)
        {
            Some(p) => (Some(p), false),
            None => (None, true),
        },
        Some("text") => match part_text {
            Some(raw) if raw != ABOUT_SENTINEL_MALFORMED => {
                let trimmed = raw.trim();
                if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    match trimmed.parse::<u32>().ok().filter(|v| *v >= 1) {
                        Some(p) => (Some(p), false),
                        None => (None, true),
                    }
                } else {
                    (None, true)
                }
            }
            _ => (None, true),
        },
        Some(_) => (None, true),
    };
    Some(SavedExtraMeta {
        environment_id,
        project_id,
        thread_id,
        part,
        malformed_part,
    })
}

struct VerifiedAboutTarget {
    drive_id: Option<String>,
    target_saved: Option<AboutSavedSelf>,
}

enum TargetVerifyError {
    AbsentOrInvalid,
    ReadError,
}

fn verify_about_target(
    domain: &OpenDomain,
    target_node_id: &str,
) -> Result<VerifiedAboutTarget, AboutDriveError> {
    verify_about_target_inner(domain, target_node_id).map_err(|error| match error {
        TargetVerifyError::AbsentOrInvalid => AboutDriveError::Unavailable,
        TargetVerifyError::ReadError => AboutDriveError::Stale,
    })
}

fn verify_about_target_inner(
    domain: &OpenDomain,
    target_node_id: &str,
) -> Result<VerifiedAboutTarget, TargetVerifyError> {
    let sql =
        format!("SELECT {BOUNDED_NODE_VERIFY_COLS} FROM kg_nodes WHERE graph = ?1 AND id = ?2");
    let rows = match domain
        .source
        .replica
        .query(&sql, &[json!(&domain.domain), json!(target_node_id)])
    {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return Err(TargetVerifyError::AbsentOrInvalid),
        Err(_) => return Err(TargetVerifyError::ReadError),
    };
    if rows.len() != 1 {
        return Err(TargetVerifyError::AbsentOrInvalid);
    }
    let row = &rows[0];
    let id = row_text(row, "id");
    let kind = row_text(row, "kind");
    let lifecycle = row_text(row, "lifecycle");
    let merged_into = row_text(row, "merged_into_id");
    if id != target_node_id || lifecycle != "active" || !merged_into.is_empty() {
        return Err(TargetVerifyError::AbsentOrInvalid);
    }
    let Some(props) = reconstruct_bounded_locator_props(row) else {
        return Err(TargetVerifyError::AbsentOrInvalid);
    };

    let locator_binding = classify_entry_locator(&domain.domain, &kind, &props);
    if matches!(locator_binding, EntryLocatorBinding::Broken) {
        return Err(TargetVerifyError::AbsentOrInvalid);
    }

    let by_node = match domain.source.replica.query(
        "SELECT entry_id, node_kind FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2",
        &[json!(&domain.domain), json!(target_node_id)],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => Vec::new(),
        Err(_) => return Err(TargetVerifyError::ReadError),
    };
    if by_node.len() > 1 {
        return Err(TargetVerifyError::AbsentOrInvalid);
    }

    match (locator_binding, by_node.first()) {
        (EntryLocatorBinding::None, None) => Ok(VerifiedAboutTarget {
            drive_id: None,
            target_saved: None,
        }),
        (
            EntryLocatorBinding::Valid {
                entry_id,
                entry_kind,
            },
            Some(ref_row),
        ) => {
            if row_text(ref_row, "entry_id") != entry_id || row_text(ref_row, "node_kind") != kind {
                return Err(TargetVerifyError::AbsentOrInvalid);
            }
            let by_entry = domain
                .source
                .replica
                .query(
                    "SELECT node_id, node_kind FROM kg_file_refs \
                     WHERE graph = ?1 AND entry_id = ?2",
                    &[json!(&domain.domain), json!(&entry_id)],
                )
                .map_err(|_| TargetVerifyError::ReadError)?;
            if by_entry.len() != 1
                || row_text(&by_entry[0], "node_id") != target_node_id
                || row_text(&by_entry[0], "node_kind") != kind
            {
                return Err(TargetVerifyError::AbsentOrInvalid);
            }
            let entry = domain
                .manifest
                .entry(&entry_id)
                .map_err(|_| TargetVerifyError::ReadError)?
                .ok_or(TargetVerifyError::AbsentOrInvalid)?;
            let drive_id = live_visible_entry_drive(domain, &entry, entry_kind)
                .map_err(|_| TargetVerifyError::ReadError)?
                .ok_or(TargetVerifyError::AbsentOrInvalid)?;
            let target_saved = (entry_kind == EntryKind::File && is_markdown_name(&entry.name))
                .then(|| extract_bounded_saved_meta(row))
                .flatten()
                .map(|saved| AboutSavedSelf {
                    environment_id: saved.environment_id,
                    project_id: saved.project_id,
                    thread_id: saved.thread_id,
                });
            Ok(VerifiedAboutTarget {
                drive_id: Some(drive_id),
                target_saved,
            })
        }
        // Broken file/folder binding: NEVER downgrade to graph-only.
        (EntryLocatorBinding::Valid { .. }, None)
        | (EntryLocatorBinding::None, Some(_))
        | (EntryLocatorBinding::Broken, _) => Err(TargetVerifyError::AbsentOrInvalid),
    }
}

fn query_about_edge_candidates(
    source: &Source,
    target_node_id: &str,
    cancelled: &AtomicBool,
) -> Result<(Vec<String>, bool), AboutDriveError> {
    const EDGE_SQL: &str = "SELECT DISTINCT n.id \
         FROM kg_edges e \
         JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.from_id \
         WHERE e.to_id = ?1 \
           AND e.type = 'okf:links_to' \
           AND e.graph = ?2 \
           AND e.lifecycle = 'active' \
           AND n.kind = 'Resource' \
           AND n.lifecycle = 'active' \
           AND (n.merged_into_id IS NULL OR n.merged_into_id = '') \
           AND n.id != ?1 \
           AND json_valid(n.properties) \
           AND json_type(n.properties, '$.\"okf:extra\".\"t3_environment\"') = 'text' \
           AND length(trim(json_extract(n.properties, '$.\"okf:extra\".\"t3_environment\"'))) > 0 \
           AND json_type(n.properties, '$.\"okf:extra\".\"t3_project\"') = 'text' \
           AND length(trim(json_extract(n.properties, '$.\"okf:extra\".\"t3_project\"'))) > 0 \
           AND json_type(n.properties, '$.\"okf:extra\".\"t3_thread\"') = 'text' \
           AND length(trim(json_extract(n.properties, '$.\"okf:extra\".\"t3_thread\"'))) > 0 \
         ORDER BY n.id ASC \
         LIMIT ?3";

    if cancelled.load(Ordering::Acquire) {
        return Err(AboutDriveError::Cancelled);
    }
    let sentinel_limit = ABOUT_CANDIDATE_CAP + 1;
    let rows = match source.replica.query(
        EDGE_SQL,
        &[
            json!(target_node_id),
            json!(&source.database),
            json!(sentinel_limit),
        ],
    ) {
        Ok(rows) => rows,
        Err(error) if absent_graph_table(&error) => return Ok((Vec::new(), false)),
        Err(_) => return Err(AboutDriveError::Stale),
    };
    if cancelled.load(Ordering::Acquire) {
        return Err(AboutDriveError::Cancelled);
    }
    let partial = rows.len() > ABOUT_CANDIDATE_CAP;
    let mut ids = Vec::with_capacity(rows.len().min(ABOUT_CANDIDATE_CAP));
    for row in rows.into_iter().take(ABOUT_CANDIDATE_CAP) {
        let id = row_text(&row, "id");
        if !id.is_empty() && id != target_node_id {
            ids.push(id);
        }
    }
    Ok((ids, partial))
}

#[allow(clippy::too_many_arguments)]
fn verify_about_candidates(
    domain: &OpenDomain,
    target_node_id: &str,
    target_uri: &str,
    target_drive_id: Option<&str>,
    about_ids: &[String],
    edge_ids: &[String],
    cancelled: &AtomicBool,
    partial: &mut bool,
) -> Result<Vec<AboutDriveCandidate>, AboutDriveError> {
    // Collect unique candidate IDs from both sources without trusting the
    // earlier relation enum; each candidate's current `t3_about` membership and
    // active incoming `okf:links_to` edge are verified independently below.
    let mut candidate_set: BTreeMap<&str, bool> = BTreeMap::new();
    for id in edge_ids {
        if id != target_node_id {
            candidate_set.entry(id.as_str()).or_insert(false);
        }
    }
    for id in about_ids {
        if id != target_node_id {
            candidate_set.insert(id.as_str(), true);
        }
    }
    if candidate_set.is_empty() {
        return Ok(Vec::new());
    }

    let ordered_ids: Vec<&str> = candidate_set.keys().copied().collect();

    // Batch-fetch ONLY strictly bounded verification fields + exact `t3_about`
    // membership status (NEVER `SELECT ... properties`).
    let candidate_sql = format!(
        "SELECT {BOUNDED_NODE_VERIFY_COLS}, \
         CASE \
           WHEN NOT json_valid(properties) OR json_type(properties) != 'object' THEN 'malformed' \
           WHEN json_type(properties, '$.\"okf:extra\".\"t3_about\"') IS NULL THEN 'absent' \
           WHEN json_type(properties, '$.\"okf:extra\".\"t3_about\"') != 'array' THEN 'malformed' \
           WHEN length(CAST(json_extract(properties, '$.\"okf:extra\".\"t3_about\"') AS BLOB)) > 8192 THEN 'cut' \
           WHEN EXISTS ( \
             SELECT 1 FROM json_each(properties, '$.\"okf:extra\".\"t3_about\"') \
             WHERE type = 'text' AND value = ?3 \
           ) THEN 'match' \
           ELSE 'no_match' \
         END AS about_match, \
         CASE \
           WHEN json_valid(properties) \
                AND json_type(properties, '$.\"okf:extra\".\"t3_about\"') = 'array' \
                AND length(CAST(json_extract(properties, '$.\"okf:extra\".\"t3_about\"') AS BLOB)) <= 8192 \
                AND EXISTS ( \
                  SELECT 1 FROM json_each(properties, '$.\"okf:extra\".\"t3_about\"') \
                  WHERE type != 'text' \
                ) \
             THEN 1 \
           ELSE 0 \
         END AS about_has_non_text \
         FROM kg_nodes \
         WHERE graph = ?1 AND id IN (SELECT value FROM json_each(?2))"
    );
    let mut node_rows: HashMap<String, Map<String, Value>> =
        HashMap::with_capacity(ordered_ids.len());
    for chunk in ordered_ids.chunks(ABOUT_SQL_BATCH_SIZE) {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let encoded = json!(chunk).to_string();
        let rows = domain
            .source
            .replica
            .query(
                &candidate_sql,
                &[json!(&domain.domain), json!(encoded), json!(target_uri)],
            )
            .map_err(|_| AboutDriveError::Stale)?;
        for row in rows {
            let id = row_text(&row, "id");
            if !id.is_empty() {
                node_rows.insert(id, row);
            }
        }
    }

    // Batch-verify active same-graph directed incoming `okf:links_to` edges
    // (`e.from_id = candidate.id AND e.to_id = target_node_id`).
    let mut verified_edge_from_ids: HashSet<String> = HashSet::with_capacity(ordered_ids.len());
    for chunk in ordered_ids.chunks(ABOUT_SQL_BATCH_SIZE) {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let encoded = json!(chunk).to_string();
        let rows = match domain.source.replica.query(
            "SELECT DISTINCT from_id \
             FROM kg_edges \
             WHERE to_id = ?1 \
               AND type = 'okf:links_to' \
               AND graph = ?2 \
               AND lifecycle = 'active' \
               AND from_id IN (SELECT value FROM json_each(?3))",
            &[json!(target_node_id), json!(&domain.domain), json!(encoded)],
        ) {
            Ok(rows) => rows,
            Err(error) if absent_graph_table(&error) => Vec::new(),
            Err(_) => return Err(AboutDriveError::Stale),
        };
        for row in rows {
            let from_id = row_text(&row, "from_id");
            if !from_id.is_empty() && from_id != target_node_id {
                verified_edge_from_ids.insert(from_id);
            }
        }
    }

    // Batch-fetch forward `kg_file_refs` (`node_id -> entry_id`).
    let mut refs_by_node: HashMap<String, Vec<(String, String)>> =
        HashMap::with_capacity(ordered_ids.len());
    for chunk in ordered_ids.chunks(ABOUT_SQL_BATCH_SIZE) {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let encoded = json!(chunk).to_string();
        let rows = match domain.source.replica.query(
            "SELECT entry_id, node_id, node_kind \
             FROM kg_file_refs \
             WHERE graph = ?1 AND node_id IN (SELECT value FROM json_each(?2))",
            &[json!(&domain.domain), json!(encoded)],
        ) {
            Ok(rows) => rows,
            Err(error) if absent_graph_table(&error) => return Ok(Vec::new()),
            Err(_) => return Err(AboutDriveError::Stale),
        };
        for row in rows {
            let node_id = row_text(&row, "node_id");
            let entry_id = row_text(&row, "entry_id");
            let node_kind = row_text(&row, "node_kind");
            if !node_id.is_empty() {
                refs_by_node
                    .entry(node_id)
                    .or_default()
                    .push((entry_id, node_kind));
            }
        }
    }

    struct PreliminaryCandidate {
        node_id: String,
        entry_id: String,
        title: String,
        saved: SavedExtraMeta,
        relation: AboutDriveRelation,
    }

    let mut prelim: Vec<PreliminaryCandidate> = Vec::with_capacity(ordered_ids.len());
    let mut unique_entries: Vec<String> = Vec::new();
    let mut seen_entries: HashSet<String> = HashSet::new();

    for id in &ordered_ids {
        let from_about_source = candidate_set.get(id).copied().unwrap_or(false);
        if !is_ulid(id) {
            *partial = true;
            continue;
        }
        let Some(row) = node_rows.get(*id) else {
            continue;
        };
        let kind = row_text(row, "kind");
        let lifecycle = row_text(row, "lifecycle");
        let merged_into = row_text(row, "merged_into_id");
        if kind != "Resource" || lifecycle != "active" || !merged_into.is_empty() {
            continue;
        }
        let about_status = row_text(row, "about_match");
        let has_about = match about_status.as_str() {
            "match" => true,
            "cut" | "malformed" => {
                *partial = true;
                false
            }
            "absent" | "no_match" => false,
            _ => {
                *partial = true;
                false
            }
        };
        if row_flag(row, "about_has_non_text") {
            *partial = true;
        }
        let has_edge = verified_edge_from_ids.contains(*id);
        // Derive relation STRICTLY from currently verified facts; discard
        // unproven/stale candidates.
        let relation = match (has_about, has_edge) {
            (true, _) => AboutDriveRelation::About,
            (false, true) => AboutDriveRelation::LinksHere,
            (false, false) => continue,
        };

        let Some(props) = reconstruct_bounded_locator_props(row) else {
            if from_about_source || relation == AboutDriveRelation::About {
                *partial = true;
            }
            continue;
        };
        let EntryLocatorBinding::Valid {
            entry_id,
            entry_kind: EntryKind::File,
        } = classify_entry_locator(&domain.domain, &kind, &props)
        else {
            continue;
        };
        let Some(fwd) = refs_by_node.get(*id) else {
            continue;
        };
        if fwd.len() != 1 || fwd[0].0 != entry_id || fwd[0].1 != "Resource" {
            continue;
        }
        let Some(saved) = extract_bounded_saved_meta(row) else {
            if from_about_source || relation == AboutDriveRelation::About {
                *partial = true;
            }
            continue;
        };
        if seen_entries.insert(entry_id.clone()) {
            unique_entries.push(entry_id.clone());
        }
        prelim.push(PreliminaryCandidate {
            node_id: (*id).to_owned(),
            entry_id,
            title: row_text(row, "title"),
            saved,
            relation,
        });
    }

    if prelim.is_empty() {
        return Ok(Vec::new());
    }

    // Batch-fetch reverse `kg_file_refs` (`entry_id -> node_id`).
    let mut refs_by_entry: HashMap<String, Vec<(String, String)>> =
        HashMap::with_capacity(unique_entries.len());
    for chunk in unique_entries.chunks(ABOUT_SQL_BATCH_SIZE) {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let encoded = json!(chunk).to_string();
        let rows = domain
            .source
            .replica
            .query(
                "SELECT entry_id, node_id, node_kind \
                 FROM kg_file_refs \
                 WHERE graph = ?1 AND entry_id IN (SELECT value FROM json_each(?2))",
                &[json!(&domain.domain), json!(encoded)],
            )
            .map_err(|_| AboutDriveError::Stale)?;
        for row in rows {
            let entry_id = row_text(&row, "entry_id");
            let node_id = row_text(&row, "node_id");
            let node_kind = row_text(&row, "node_kind");
            if !entry_id.is_empty() {
                refs_by_entry
                    .entry(entry_id)
                    .or_default()
                    .push((node_id, node_kind));
            }
        }
    }

    let mut out = Vec::with_capacity(prelim.len());
    for cand in prelim {
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let Some(rev) = refs_by_entry.get(&cand.entry_id) else {
            continue;
        };
        if rev.len() != 1 || rev[0].0 != cand.node_id || rev[0].1 != "Resource" {
            continue;
        }
        let Some(entry) = domain
            .manifest
            .entry(&cand.entry_id)
            .map_err(|_| AboutDriveError::Stale)?
        else {
            continue;
        };
        if !is_markdown_name(&entry.name) {
            continue;
        }
        let Some(cand_drive_id) = live_visible_entry_drive(domain, &entry, EntryKind::File)
            .map_err(|_| AboutDriveError::Stale)?
        else {
            continue;
        };
        if let Some(expected_drive) = target_drive_id {
            if cand_drive_id != expected_drive {
                continue;
            }
        }
        if cand.saved.malformed_part {
            *partial = true;
        }
        out.push(AboutDriveCandidate {
            saved_node_id: cand.node_id,
            drive_id: cand_drive_id,
            environment_id: cand.saved.environment_id,
            project_id: cand.saved.project_id,
            thread_id: cand.saved.thread_id,
            title: node_title_or_name(&cand.title, &entry.name),
            part: cand.saved.part,
            relation: cand.relation,
        });
    }

    Ok(out)
}

fn resolve_file_request(
    domains: &[OpenDomain],
    req: &NeighbourFileRequest,
    partial: &mut bool,
) -> Option<ResolvedNeighbourNode> {
    let base_path = clean_base_path(&req.base)?;
    let mut matched: Option<(&OpenDomain, &str, PathBuf)> = None;
    for domain in domains {
        for (drive_name, root_path) in &domain.held_mounts {
            if let Ok(suffix) = base_path.strip_prefix(root_path) {
                if matched.is_some() {
                    return None;
                }
                matched = Some((domain, drive_name.as_str(), suffix.to_path_buf()));
            }
        }
    }
    let (domain, drive_name, suffix) = matched?;
    let drive_rel_path = join_drive_relative(&suffix, &req.relative_path)?;
    let entry = match domain.manifest.resolve_path(drive_name, &drive_rel_path) {
        Ok(entry) => entry,
        Err(FilesError::NotFound(_) | FilesError::NotAFolder(_) | FilesError::PathRefused(_)) => {
            return None;
        }
        Err(_) => {
            tracing::debug!(
                code = "neighbours_file_resolve_error",
                "companion: neighbour read skipped"
            );
            *partial = true;
            return None;
        }
    };
    match is_live_visible_file(domain, &entry) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_file_visibility_error",
                "companion: neighbour read skipped"
            );
            *partial = true;
            return None;
        }
    }
    let (exact_drive, exact_path) = match domain.manifest.path_of(&entry) {
        Ok(exact) => exact,
        Err(FilesError::Row(_)) => return None,
        Err(_) => {
            tracing::debug!(
                code = "neighbours_file_path_error",
                "companion: neighbour read skipped"
            );
            *partial = true;
            return None;
        }
    };
    if exact_drive != drive_name || exact_path != drive_rel_path {
        return None;
    }
    let node = match unique_resource_for_entry(&domain.source, &entry.id) {
        GraphLookup::Found(node) => node,
        GraphLookup::Absent => return None,
        GraphLookup::Error => {
            *partial = true;
            return None;
        }
    };
    Some(ResolvedNeighbourNode {
        server: domain.server.clone(),
        domain: domain.domain.clone(),
        node_id: node.id,
        title: node_title_or_name(&node.title, &entry.name),
        kind: ResolvedNeighbourKind::Changed,
    })
}

fn resolve_note_request(
    domains: &[OpenDomain],
    held_domain_counts: &HashMap<String, usize>,
    req: &NeighbourNoteRequest,
    partial: &mut bool,
) -> Option<ResolvedNeighbourNode> {
    if held_domain_counts.get(&req.domain).copied() != Some(1) {
        return None;
    }
    let mut matching_domains = domains.iter().filter(|d| d.domain == req.domain);
    let domain = matching_domains.next()?;
    if matching_domains.next().is_some() {
        return None;
    }
    match &req.target {
        NeighbourNoteTarget::Node { node_id } => {
            let (node, entry_id) = match unique_entry_for_resource_node(&domain.source, node_id) {
                GraphLookup::Found(found) => found,
                GraphLookup::Absent => return None,
                GraphLookup::Error => {
                    *partial = true;
                    return None;
                }
            };
            let entry = match domain.manifest.entry(&entry_id) {
                Ok(Some(entry)) => entry,
                Ok(None) => return None,
                Err(_) => {
                    tracing::debug!(
                        code = "neighbours_note_entry_error",
                        "companion: neighbour read skipped"
                    );
                    *partial = true;
                    return None;
                }
            };
            if !is_markdown_name(&entry.name) {
                return None;
            }
            match is_live_visible_file(domain, &entry) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(_) => {
                    tracing::debug!(
                        code = "neighbours_note_visibility_error",
                        "companion: neighbour read skipped"
                    );
                    *partial = true;
                    return None;
                }
            }
            Some(ResolvedNeighbourNode {
                server: domain.server.clone(),
                domain: domain.domain.clone(),
                node_id: node.id,
                title: node_title_or_name(&node.title, &entry.name),
                kind: note_kind(node.properties.as_ref()),
            })
        }
        NeighbourNoteTarget::Path { path } => {
            let clean_path = clean_relative_path(path, false)?;
            let mut matched_entry: Option<FileEntry> = None;
            for drive_name in &domain.drives {
                if is_reserved_drive(drive_name) {
                    continue;
                }
                let entry = match domain.manifest.resolve_path(drive_name, &clean_path) {
                    Ok(entry) => entry,
                    Err(
                        FilesError::NotFound(_)
                        | FilesError::NotAFolder(_)
                        | FilesError::PathRefused(_),
                    ) => continue,
                    Err(_) => {
                        tracing::debug!(
                            code = "neighbours_note_resolve_error",
                            "companion: neighbour read skipped"
                        );
                        *partial = true;
                        return None;
                    }
                };
                if entry.lifecycle != EntryLifecycle::Live {
                    continue;
                }
                let (exact_drive, exact_path) = match domain.manifest.path_of(&entry) {
                    Ok(exact) => exact,
                    Err(FilesError::Row(_)) => continue,
                    Err(_) => {
                        tracing::debug!(
                            code = "neighbours_note_path_error",
                            "companion: neighbour read skipped"
                        );
                        *partial = true;
                        return None;
                    }
                };
                if exact_drive != *drive_name || exact_path != clean_path {
                    continue;
                }
                if matched_entry.is_some() {
                    return None;
                }
                matched_entry = Some(entry);
            }
            let entry = matched_entry?;
            if !is_markdown_name(&entry.name) {
                return None;
            }
            match is_live_visible_file(domain, &entry) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(_) => {
                    tracing::debug!(
                        code = "neighbours_note_visibility_error",
                        "companion: neighbour read skipped"
                    );
                    *partial = true;
                    return None;
                }
            }
            let node = match unique_resource_for_entry(&domain.source, &entry.id) {
                GraphLookup::Found(node) => node,
                GraphLookup::Absent => return None,
                GraphLookup::Error => {
                    *partial = true;
                    return None;
                }
            };
            Some(ResolvedNeighbourNode {
                server: domain.server.clone(),
                domain: domain.domain.clone(),
                node_id: node.id,
                title: node_title_or_name(&node.title, &entry.name),
                kind: note_kind(node.properties.as_ref()),
            })
        }
    }
}

/// Resolve one bounded explicit subject operand against EXACTLY ONE held
/// server/domain using the SAME active-target verifier as `Drives::about_node`
/// (supporting files, notes, directories/collections, and genuine graph-only
/// nodes; Story 3.4).
fn resolve_subject_request(
    domains: &[OpenDomain],
    subject_states: &HashMap<String, SubjectDomainStatus>,
    subject: &AboutSubjectLink,
    partial: &mut bool,
) -> ResolvedNeighbourSubject {
    if !keeper_files_api::agent_write::is_domain_name(&subject.domain) || !is_ulid(&subject.node_id)
    {
        return ResolvedNeighbourSubject::Absent;
    }
    let canonical = keeper_link_api::node_link(&subject.domain, &subject.node_id);
    if canonical != subject.uri {
        return ResolvedNeighbourSubject::Absent;
    }
    match subject_states.get(&subject.domain).copied() {
        None | Some(SubjectDomainStatus::Left) => ResolvedNeighbourSubject::Absent,
        Some(SubjectDomainStatus::Ambiguous) => {
            *partial = true;
            ResolvedNeighbourSubject::Ambiguous
        }
        Some(SubjectDomainStatus::Ready(idx)) => {
            let Some(domain) = domains.get(idx) else {
                *partial = true;
                return ResolvedNeighbourSubject::Ambiguous;
            };
            if domain.server.is_empty() {
                *partial = true;
                return ResolvedNeighbourSubject::Ambiguous;
            }
            match verify_about_target_inner(domain, &subject.node_id) {
                Ok(_) => ResolvedNeighbourSubject::Verified(AboutDriveTarget {
                    server: domain.server.clone(),
                    domain: domain.domain.clone(),
                    node_id: subject.node_id.clone(),
                }),
                Err(TargetVerifyError::AbsentOrInvalid) => ResolvedNeighbourSubject::Absent,
                Err(TargetVerifyError::ReadError) => {
                    *partial = true;
                    ResolvedNeighbourSubject::Ambiguous
                }
            }
        }
    }
}

fn of_domain(
    shell: &Arc<dyn Shell>,
    hq: &Hq,
    source: &keeper_ports::Source,
) -> Result<Vec<DriveFacts>, String> {
    let domain = &source.database;
    let files = shell.open_files(hq, domain)?;
    let words = |error: keeper_files::FilesError| error.to_string();
    let mut held: HashMap<String, HeldDriveRow> = files
        .held_drives()
        .map_err(words)?
        .into_iter()
        .map(|row| (row.drive.clone(), row))
        .collect();
    let readers = crate::drive_readers::readers(source);
    files
        .drives()
        .map_err(words)?
        .into_iter()
        // The reserved drive holds the devices' logs and is never kept.
        .filter(|drive| drive.name != keeper_files_api::RESERVED_DRIVE)
        .map(|drive| {
            let roles = files.roles(&drive.name).map_err(words)?;
            Ok(DriveFacts {
                id: FilesRef::new(&files.at().server, domain, &drive.name).to_string(),
                domain: domain.clone(),
                root: held.remove(&drive.name).map(|row| row.folder),
                readers: readers.clone(),
                sessions: roles.get(SESSIONS).map(str::to_owned),
                name: drive.name,
            })
        })
        .collect()
}

impl crate::Core {
    /// Follow the companion's switch until `quit` turns `true`: the holder of
    /// the data directory runs it once, beside [`crate::Core::follow_domains`].
    /// Starts immediately without waiting for the first domain binding
    /// (E02-REQ-03): history treats drives that are still opening as starting
    /// (`HqDrives::opening`) and re-sweeps once `CompanionHost::bound` signals
    /// `Notice::DrivesChanged`.
    pub async fn follow_companion(self: Arc<Self>, quit: tokio::sync::watch::Receiver<bool>) {
        if *quit.borrow() || !self.companion.has_server() {
            return;
        }
        let companion = Arc::clone(self.companion.companion());
        let mut follow_quit = quit.clone();
        let follow = companion.follow(async move {
            let _ = follow_quit.wait_for(|done| *done).await;
        });
        let watch = self.companion.watch_drives(quit);
        tokio::join!(follow, watch);
    }
}

#[cfg(test)]
#[path = "tests_companion.rs"]
mod tests;
