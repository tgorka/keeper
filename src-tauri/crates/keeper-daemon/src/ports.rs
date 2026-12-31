//! The ports `keeperd` lends its inner core (story E05 S1): its own `Hq`
//! ([`crate::daemon_hq::DaemonHq`]), Files' opener with its transfer, and the
//! notes vaults keeper's window reports — `notes` stays the window's (vault
//! IO, AD-56), so keeperd only names the vaults it holds.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::Duration;

use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
use keeper_files::{Files, Layout};
use keeper_hq_client::{DomainLink, Hq};
use keeper_notes::index::IndexSnapshot;
use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_replica::transfer::{HttpGrants, StoreTransfer, TransferConfig};

use crate::daemon_hq::DaemonHq;
use crate::desktop::Shell;
use crate::shell::ShellLink;

/// How long one request of a domain's transfer waits (the window's).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CACHED_TRANSFERS: usize = 16;

#[derive(Clone, PartialEq, Eq, Hash)]
struct TransferKey {
    base_url: String,
    token: String,
    plan_dir: PathBuf,
    store_origin: Option<String>,
}

static TRANSFERS: LazyLock<Mutex<HashMap<TransferKey, Arc<StoreTransfer>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cached_transfer(link: &DomainLink) -> Result<Arc<StoreTransfer>, String> {
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let plan_dir = link.state_dir.join("plans");
    let key = TransferKey {
        base_url: link.base_url.clone(),
        token: link.token.clone(),
        plan_dir: plan_dir.clone(),
        store_origin: link.store.get().map(|origin| origin.as_str().to_owned()),
    };
    let mut cache = TRANSFERS.lock().unwrap_or_else(PoisonError::into_inner);
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    if let Some(existing) = cache.get(&key) {
        return Ok(Arc::clone(existing));
    }
    let grants = HttpGrants::new(&link.base_url, &link.token, REQUEST_TIMEOUT)
        .map_err(|error| error.to_string())?;
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let store = Arc::new(
        StoreTransfer::new(
            Arc::new(grants),
            &link.base_url,
            link.store.clone(),
            TransferConfig::contract(plan_dir),
        )
        .map_err(|error| error.to_string())?,
    );
    cache.retain(|k, _| k.base_url != key.base_url);
    if cache.len() >= MAX_CACHED_TRANSFERS {
        cache.clear();
    }
    cache.insert(key, Arc::clone(&store));
    Ok(store)
}

/// `keeperd`'s ports.
pub struct DaemonPorts {
    hq: Option<DaemonHq>,
    link: ShellLink,
}

impl DaemonPorts {
    #[must_use]
    pub fn new(hq: Option<DaemonHq>, link: ShellLink) -> Self {
        Self { hq, link }
    }
}

impl Shell for DaemonPorts {
    fn hq(&self) -> Option<Arc<Hq>> {
        self.hq.as_ref().map(DaemonHq::hq)
    }

    fn hq_ready(&self) -> bool {
        self.hq.as_ref().is_none_or(DaemonHq::is_ready)
    }

    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        open_files(hq, domain)
    }

    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        open_files_here(hq, domain)
    }

    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        open_files_with(hq, domain, true, false)
    }

    fn vaults(&self) -> Arc<dyn NotesVaults> {
        Arc::new(WindowVaults(self.link.clone()))
    }
}

/// `domain` opened as `keeper-files` reads it, with its transfer, its head
/// and drives subscribed: the window's `files_readonly_ipc::open`, repeated.
pub fn open_files(hq: &Hq, domain: &str) -> Result<Files, String> {
    open_files_with(hq, domain, true, true)
}

struct SubscribedReplica {
    replica: Weak<dyn keeper_ports::Replica>,
    database: String,
    actor: String,
    client: String,
    drive_keys: Vec<String>,
}

static SUBSCRIBED: LazyLock<Mutex<Vec<SubscribedReplica>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn sorted_drive_keys(database: &str, drives: &[keeper_files_api::view::DriveVm]) -> Vec<String> {
    let mut keys: Vec<String> = drives
        .iter()
        .map(|drive| keeper_files_api::ids::drive_key(database, &drive.name))
        .collect();
    keys.sort();
    keys
}

fn ensure_subscribed(source: &keeper_ports::Source, files: &Files) -> Result<(), String> {
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let drives = files.drives().map_err(|error| error.to_string())?;
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let drive_keys = sorted_drive_keys(&source.database, &drives);
    let weak = Arc::downgrade(&source.replica);
    {
        let mut cache = SUBSCRIBED.lock().unwrap_or_else(PoisonError::into_inner);
        if keeper_private::deadline_over() {
            return Err("search_too_long".to_owned());
        }
        cache.retain(|entry| entry.replica.strong_count() > 0);
        if cache.iter().any(|entry| {
            std::ptr::addr_eq(entry.replica.as_ptr(), weak.as_ptr())
                && entry.database == source.database
                && entry.actor == source.actor
                && entry.client == source.client
                && entry.drive_keys == drive_keys
        }) {
            return Ok(());
        }
    }
    for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
        if keeper_private::deadline_over() {
            return Err("search_too_long".to_owned());
        }
        source
            .replica
            .subscribe(unit)
            .map_err(|error| error.to_string())?;
    }
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let subscribed = files
        .subscribe_drives()
        .map_err(|error| error.to_string())?;
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let subscribed_keys = sorted_drive_keys(&source.database, &subscribed);
    let mut cache = SUBSCRIBED.lock().unwrap_or_else(PoisonError::into_inner);
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    cache.retain(|entry| {
        entry.replica.strong_count() > 0
            && !(std::ptr::addr_eq(entry.replica.as_ptr(), weak.as_ptr())
                && entry.database == source.database
                && entry.actor == source.actor
                && entry.client == source.client)
    });
    cache.push(SubscribedReplica {
        replica: weak,
        database: source.database.clone(),
        actor: source.actor.clone(),
        client: source.client.clone(),
        drive_keys: subscribed_keys,
    });
    Ok(())
}

/// `domain` opened as `keeper-files` reads it: with its transfer when
/// `transfer` (else from the replica and the cache alone), its head and
/// drives subscribed when `subscribe` (the window's `files_readonly_ipc`'s
/// `open`, `open_cached`).
pub fn open_files_with(
    hq: &Hq,
    domain: &str,
    transfer: bool,
    subscribe: bool,
) -> Result<Files, String> {
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let (link, files) = build(hq, domain, transfer)?;
    if !subscribe {
        return Ok(files);
    }
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    ensure_subscribed(&link.source, &files)?;
    Ok(files)
}

/// `domain`'s files as this device holds them: no transfer, no subscription,
/// and a domain held but not linked (the server not reached yet) opens too.
pub fn open_files_here(hq: &Hq, domain: &str) -> Result<Files, String> {
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let held = hq.sources().into_iter().find(|s| s.database == domain);
    let (Some(source), Some((server, state_dir))) = (held, hq.files_state(domain)) else {
        return Err(hq.no_copy(domain));
    };
    Files::new(&server, source, None, &Layout::under(&state_dir)).map_err(|error| error.to_string())
}

/// What takes the mark of a person's own writing off a file of `link`'s
/// domain before other bytes go into it (D-59).
pub fn marks(link: &DomainLink) -> Arc<dyn keeper_ports::written::WrittenMarks> {
    Arc::new(keeper_graph::written::NodeMarks::new(
        link.graph_state.clone(),
        &link.server,
        link.source.clone(),
    ))
}

/// What a drive's files are asked of this computer, by keeper's window and by
/// `keeperd` alike: whether a program has a file open, without which no file
/// deleted elsewhere leaves the folder and none is released, and the local
/// time a scheduled release goes by (119.1).
#[must_use]
pub fn probes() -> keeper_files::local::Probes {
    keeper_files::local::Probes {
        #[cfg(target_os = "macos")]
        open: Arc::new(crate::macos_open_probe::probe_open_file_state),
        #[cfg(target_os = "macos")]
        open_pass: Some(Arc::new(crate::macos_open_probe::snapshot_open_probe)),
        #[cfg(target_os = "linux")]
        open: Arc::new(crate::linux_open_probe::probe_open_file_state),
        #[cfg(target_os = "linux")]
        open_pass: Some(Arc::new(crate::linux_open_probe::open_pass)),
        utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
        ..keeper_files::local::Probes::default()
    }
}

fn build(hq: &Hq, domain: &str, transfer: bool) -> Result<(DomainLink, Files), String> {
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let Some(link) = hq.domain_link(domain) else {
        // A domain the person left says so rather than "no copy" (119.1).
        let left = hq.files_state(domain).is_some_and(|(server, state_dir)| {
            keeper_files::local::has_left(&Layout::under(&state_dir), &server, domain)
        });
        return Err(if left {
            keeper_files_api::local::LEFT_SENTENCE.to_owned()
        } else if hq.removed() {
            keeper_files_api::local::UNKNOWN_DEVICE_SENTENCE.to_owned()
        } else {
            hq.no_copy(domain)
        });
    };
    let transfer: Option<Arc<dyn ScopedFileTransfer>> = if transfer {
        Some(cached_transfer(&link)?)
    } else {
        None
    };
    if keeper_private::deadline_over() {
        return Err("search_too_long".to_owned());
    }
    let files = Files::new(
        &link.server,
        link.source.clone(),
        transfer,
        &Layout::under(&link.state_dir),
    )
    .map_err(|error| error.to_string())?
    .with_probes(probes())
    .with_marks(marks(&link));
    Ok((link, files))
}

/// The vaults keeper's window reports holding: what reach names (the
/// window's report), read here and never opened — every vault read is the
/// window's, through the `notes` proxy.
pub(crate) struct WindowVaults(pub(crate) ShellLink);

fn windows() -> VaultError {
    VaultError::Unavailable("notes are read in keeper's window".to_owned())
}

impl NotesVaults for WindowVaults {
    fn vaults(&self) -> Vec<String> {
        self.0
            .report()
            .map(|report| report.vaults)
            .unwrap_or_default()
    }
    fn default_template(&self, vault: &str) -> Option<String> {
        self.0
            .report()
            .and_then(|report| report.vault_default_templates.get(vault).cloned())
    }
    fn search(&self, _: &str, _: &str, _: usize) -> Result<Vec<NoteHit>, VaultError> {
        Err(windows())
    }
    fn read(&self, _: &str, _: &str) -> Result<NoteBody, VaultError> {
        Err(windows())
    }
    fn name(&self, _: &str) -> Option<String> {
        None
    }
    fn index(&self, _: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
        Err(windows())
    }
    fn source(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn history(&self, _: &str, _: &str, _: u32) -> Result<Vec<Revision>, VaultError> {
        Err(windows())
    }
    fn siblings(&self, _: &str, _: &str) -> Result<Vec<String>, VaultError> {
        Err(windows())
    }
    fn today(&self) -> String {
        chrono::Local::now().format("%Y-%m-%d").to_string()
    }
    fn now_ms(&self) -> i64 {
        i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX)
    }
    fn create(&self, _: &str, _: &CreateInput) -> Result<CreateAnswer, VaultError> {
        Err(windows())
    }
    fn trash(&self, _: &str, _: &str) -> Result<(), VaultError> {
        Err(windows())
    }
    fn rename(&self, _: &str, _: &str, _: &str) -> Result<(), VaultError> {
        Err(windows())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use keeper_files::{Files, Layout};
    use keeper_hq_client::DomainLink;
    use keeper_ports::{
        BlobBody, CommandResult, Covered, Delivery, Opener as _, Peer, RefusedCommit, Replica,
        ReplicaError, ReplicaSpec, ReplicaState, RowOp, RowWrites, Source, StoreOrigin, StoreSlot,
        Unit, UploadRefusal, WindowBase, WindowState,
    };
    use keeper_testkit::{FakeOpener, FakeReplica};
    use serde_json::{json, Map, Value};
    use tokio::sync::watch;

    use super::{cached_transfer, ensure_subscribed};

    struct CountingReplica {
        inner: Arc<FakeReplica>,
        subscribes: AtomicUsize,
        set_windows: AtomicUsize,
    }

    impl CountingReplica {
        fn new(dir: &Path, domain: &str) -> (Arc<Self>, Arc<FakeReplica>) {
            let opener = FakeOpener::default();
            let _ = opener
                .open(ReplicaSpec {
                    database: domain.to_owned(),
                    path: dir.join(format!("{domain}.sqlite")),
                    client_id: Some("c1".to_owned()),
                    link: None,
                    units: Vec::new(),
                    watch_presence: None,
                })
                .expect("fake replica");
            let inner = opener.all().pop().expect("opened fake replica");
            let counting = Arc::new(Self {
                inner: Arc::clone(&inner),
                subscribes: AtomicUsize::new(0),
                set_windows: AtomicUsize::new(0),
            });
            (counting, inner)
        }
    }

    impl Replica for CountingReplica {
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.query(sql, params)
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
            self.subscribes.fetch_add(1, Ordering::SeqCst);
            self.inner.subscribe(unit)
        }
        fn unsubscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
            self.inner.unsubscribe(unit)
        }
        fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
            self.set_windows.fetch_add(1, Ordering::SeqCst);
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
        fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.row_unheard(table, row_id)
        }
        fn served_row(
            &self,
            table: &str,
            row_id: &str,
        ) -> Result<Option<keeper_ports::ServedRow>, ReplicaError> {
            self.inner.served_row(table, row_id)
        }
        fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
            self.inner.awaited(unit)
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
        fn source_write_gen(&self) -> u64 {
            self.inner.source_write_gen()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close();
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    fn sample_link(dir: &Path, domain: &str, token: &str, store: StoreSlot) -> DomainLink {
        let replica = FakeOpener::default()
            .open(ReplicaSpec {
                database: domain.to_owned(),
                path: dir.join(format!("{domain}.sqlite")),
                client_id: Some("c1".to_owned()),
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("fake replica");
        DomainLink {
            source: Source {
                database: domain.to_owned(),
                replica,
                actor: "ana".to_owned(),
                client: "c1".to_owned(),
            },
            server: "https://hq.example.org".to_owned(),
            base_url: format!("https://hq.example.org/{domain}"),
            token: token.to_owned(),
            store,
            state_dir: dir.join(format!("{domain}.files")),
            graph_state: dir.to_path_buf(),
        }
    }

    #[test]
    fn cached_transfer_reuses_per_domain_and_invalidates_on_token_or_store_change() {
        let dir = tempfile::tempdir().expect("dir");
        let slot = StoreSlot::default();
        let alpha = sample_link(dir.path(), "alpha", "tok-1", slot.clone());
        let first = cached_transfer(&alpha).expect("first");
        let second = cached_transfer(&alpha).expect("second");
        assert!(Arc::ptr_eq(&first, &second));

        let beta = sample_link(dir.path(), "beta", "tok-1", StoreSlot::default());
        let beta_t = cached_transfer(&beta).expect("beta");
        assert!(!Arc::ptr_eq(&first, &beta_t));

        slot.set(StoreOrigin::parse("https://s3.example.org"));
        let with_store = cached_transfer(&alpha).expect("with store");
        assert!(!Arc::ptr_eq(&first, &with_store));

        let rotated = sample_link(dir.path(), "alpha", "tok-2", slot);
        let after_rotate = cached_transfer(&rotated).expect("rotated");
        assert!(!Arc::ptr_eq(&with_store, &after_rotate));
    }

    #[test]
    fn ensure_subscribed_skips_repeat_rpcs_and_resubscribes_on_drive_or_replica_change() {
        let dir = tempfile::tempdir().expect("dir");
        let base_units = keeper_files::units("alpha", "ana", "c1").len();
        let head_row = |drives: Value| -> Map<String, Value> {
            let mut row = Map::new();
            row.insert("drives".to_owned(), drives);
            row
        };

        let (counting, fake) = CountingReplica::new(dir.path(), "alpha");
        fake.replicate(vec![head_row(json!([{"name": "docs", "root_id": "r1"}]))]);
        let source = Source {
            database: "alpha".to_owned(),
            replica: Arc::clone(&counting) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "c1".to_owned(),
        };
        let files = Files::new(
            "https://hq.example.org",
            source.clone(),
            None,
            &Layout::under(&dir.path().join("alpha-1.files")),
        )
        .expect("files");

        ensure_subscribed(&source, &files).expect("first subscribe");
        assert_eq!(counting.subscribes.load(Ordering::SeqCst), base_units + 1);
        assert_eq!(counting.set_windows.load(Ordering::SeqCst), 1);

        // Second call on the same replica and drives sends zero owner RPCs.
        ensure_subscribed(&source, &files).expect("cached subscribe");
        assert_eq!(counting.subscribes.load(Ordering::SeqCst), base_units + 1);
        assert_eq!(counting.set_windows.load(Ordering::SeqCst), 1);

        // Adding a drive invalidates the cached entry and re-subscribes.
        fake.replicate(vec![head_row(json!([
            {"name": "docs", "root_id": "r1"},
            {"name": "media", "root_id": "r2"}
        ]))]);
        ensure_subscribed(&source, &files).expect("resubscribe after drive added");
        assert_eq!(
            counting.subscribes.load(Ordering::SeqCst),
            (base_units + 1) + (base_units + 2)
        );
        assert_eq!(counting.set_windows.load(Ordering::SeqCst), 2);

        // Steady state after the drive change is cached again.
        ensure_subscribed(&source, &files).expect("cached after drive added");
        assert_eq!(
            counting.subscribes.load(Ordering::SeqCst),
            (base_units + 1) + (base_units + 2)
        );
        assert_eq!(counting.set_windows.load(Ordering::SeqCst), 2);

        // Dropping the old replica and opening a new Arc re-subscribes cleanly.
        drop(files);
        drop(source);
        drop(counting);
        let (reopened, reopened_fake) = CountingReplica::new(dir.path(), "alpha");
        reopened_fake.replicate(vec![head_row(json!([
            {"name": "docs", "root_id": "r1"},
            {"name": "media", "root_id": "r2"}
        ]))]);
        let reopened_source = Source {
            database: "alpha".to_owned(),
            replica: Arc::clone(&reopened) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "c1".to_owned(),
        };
        let reopened_files = Files::new(
            "https://hq.example.org",
            reopened_source.clone(),
            None,
            &Layout::under(&dir.path().join("alpha-2.files")),
        )
        .expect("reopened files");
        ensure_subscribed(&reopened_source, &reopened_files).expect("reopened subscribe");
        assert_eq!(reopened.subscribes.load(Ordering::SeqCst), base_units + 2);
        assert_eq!(reopened.set_windows.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cached_transfer_and_ensure_subscribed_abort_after_mutex_wait_on_deadline() {
        use super::{SUBSCRIBED, TRANSFERS};
        use std::sync::atomic::AtomicBool;
        use std::sync::PoisonError;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("dir");

        // 1. Cancellation while waiting on `TRANSFERS` mutex aborts before
        // constructing or caching a `StoreTransfer`.
        {
            let link = sample_link(
                dir.path(),
                "cancel-transfer",
                "tok-cancel-transfer",
                StoreSlot::default(),
            );
            let off = Arc::new(AtomicBool::new(false));
            let entering = Arc::new(AtomicBool::new(false));

            let guard = TRANSFERS.lock().unwrap_or_else(PoisonError::into_inner);
            let worker_off = Arc::clone(&off);
            let worker_entering = Arc::clone(&entering);
            let handle = std::thread::spawn(move || {
                keeper_private::with_deadline(
                    Instant::now() + Duration::from_secs(60),
                    worker_off,
                    move || {
                        worker_entering.store(true, Ordering::Release);
                        cached_transfer(&link)
                    },
                )
            });
            while !entering.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(20));
            off.store(true, Ordering::SeqCst);
            drop(guard);

            let err = handle
                .join()
                .expect("joined")
                .map(|_| ())
                .expect_err("cancelled cached_transfer must fail");
            assert_eq!(err, "search_too_long");
        }

        // 2. Cancellation while waiting on `SUBSCRIBED` mutex aborts before any
        // `subscribe` or `set_window` RPC.
        {
            let head_row = |drives: Value| -> Map<String, Value> {
                let mut row = Map::new();
                row.insert("drives".to_owned(), drives);
                row
            };
            let (counting, fake) = CountingReplica::new(dir.path(), "cancel-sub");
            fake.replicate(vec![head_row(json!([{"name": "docs", "root_id": "r1"}]))]);
            let source = Source {
                database: "cancel-sub".to_owned(),
                replica: Arc::clone(&counting) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "c1".to_owned(),
            };
            let files = Files::new(
                "https://hq.example.org",
                source.clone(),
                None,
                &Layout::under(&dir.path().join("cancel-sub.files")),
            )
            .expect("files");

            let off = Arc::new(AtomicBool::new(false));
            let entering = Arc::new(AtomicBool::new(false));
            let guard = SUBSCRIBED.lock().unwrap_or_else(PoisonError::into_inner);
            let worker_off = Arc::clone(&off);
            let worker_entering = Arc::clone(&entering);
            let worker_source = source.clone();
            let handle = std::thread::spawn(move || {
                keeper_private::with_deadline(
                    Instant::now() + Duration::from_secs(60),
                    worker_off,
                    move || {
                        worker_entering.store(true, Ordering::Release);
                        ensure_subscribed(&worker_source, &files)
                    },
                )
            });
            while !entering.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(20));
            off.store(true, Ordering::SeqCst);
            drop(guard);

            let err = handle
                .join()
                .expect("joined")
                .expect_err("cancelled ensure_subscribed must fail");
            assert_eq!(err, "search_too_long");
            assert_eq!(counting.subscribes.load(Ordering::SeqCst), 0);
            assert_eq!(counting.set_windows.load(Ordering::SeqCst), 0);
        }
    }
}
