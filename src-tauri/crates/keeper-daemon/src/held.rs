//! Binding the core to the domains this device holds, on every target (stories E02 S3 and
//! keeperbook 4.1): when to bind, what a binding is bound to, and what outlives one.
//!
//! Which modules a binding has is not said here: `desktop.rs` binds all of them, `phone.rs` the
//! files module and the graph's map. Both bind again whenever the paired server, the `Hq` or its domains
//! change ([`DomainsKey`]), so a pairing, a sign-out or a start before the replicas are open
//! needs no restart. The live files a page has open belong to the core and not to a binding:
//! each binding only tells them which replicas there are now ([`LiveRegistry::hold`]).

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::module::{FilesBinding, FilesModule, LiveRegistry, Opener};
use keeper_files::{Files, Layout};
use keeper_hq_client::Hq;
use keeper_ports::{LinkState, Source};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_private::Door;
use tokio::sync::watch;

use crate::Core;

/// What the process lends every binding.
pub(crate) trait Holder: Send + Sync + 'static {
    /// The agents server, once the process has started it.
    fn held_hq(&self) -> Option<Arc<Hq>>;
    /// Whether that start has finished, opened or not.
    fn held_ready(&self) -> bool;
    /// `domain` opened as `keeper-files` reads it.
    fn held_files(&self, hq: &Hq, domain: &str) -> Result<Files, String>;
}

/// The agents server this device is paired with, and where its graph state
/// lives.
#[must_use]
pub fn server_and_state(data_dir: &Path) -> (String, PathBuf) {
    let server = keeper_core::registry::get_agents_server_url(data_dir)
        .ok()
        .flatten()
        .unwrap_or_default();
    let state = keeper_ports::server::ServerUrl::parse(&server)
        .ok()
        .flatten()
        .map_or_else(
            || data_dir.join("hq"),
            |url| keeper_hq_client::databases::server_dir(data_dir, &url),
        );
    (server, state)
}

/// The domain and the drive whose folder the notes vault `vault` is, among the held
/// `sources` of `server`: a vault has the drive's own id.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn drive_of_vault<'a>(
    server: &str,
    sources: &'a [Source],
    vault: &str,
) -> Option<(&'a Source, String)> {
    let roots = "SELECT DISTINCT drive_key AS drive FROM files_entries WHERE id = parent_id";
    sources.iter().find_map(|source| {
        let rows = source.replica.query(roots, &[]).ok()?;
        let drives = rows.iter().filter_map(|row| {
            let (_, drive) = row.get("drive")?.as_str()?.split_once('/')?;
            Some(drive.to_owned())
        });
        let of = |drive: &String| {
            keeper_files_api::roles::FilesRef::new(server, &source.database, drive).drive_id()
                == vault
        };
        Some((source, drives.into_iter().find(of)?))
    })
}

/// Optional lookup for a drive's configured `notes` role subfolder.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) type RoleSubfolder = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;

/// Tells the notes module which notes are marked private: each text by itself, and
/// the rest by the rows of the drive whose folder the vault is.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) struct NotesDoor {
    pub(crate) door: Door,
    pub(crate) server: String,
    pub(crate) sources: Vec<Source>,
    /// Optional lookup for a drive's configured `notes` role subfolder when the
    /// vault port does not supply one.
    pub(crate) role_subfolder: Option<RoleSubfolder>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl keeper_core_adapter::notes::Shut for NotesDoor {
    fn open_text(&self, text: &str) -> bool {
        self.door.open_text(text)
    }

    fn left_out(
        &self,
        vault: &str,
        subfolder: Option<&str>,
        notes: &[&str],
    ) -> Result<HashSet<String>, keeper_core_adapter::notes::ShutError> {
        use keeper_core_adapter::notes::ShutError;
        // The window `keeperd` serves holds no domain. Every caller comes through
        // `keeperd` then, whose host looks the answer through by these rows.
        if self.sources.is_empty() || !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
            return Ok(HashSet::new());
        }
        let Some((source, drive)) = drive_of_vault(&self.server, &self.sources, vault) else {
            return Err(ShutError::StillFetching(
                keeper_private::BEHIND_SENTENCE.to_owned(),
            ));
        };
        let resolved = match subfolder.filter(|s| !s.is_empty()) {
            Some(sub) => sub.to_owned(),
            None => {
                self.door
                    .ensure_settled(&self.server, source)
                    .map_err(|error| match error {
                        keeper_ports::ReplicaError::Remote { code, message, .. }
                            if code == keeper_private::BEHIND =>
                        {
                            ShutError::StillFetching(message)
                        }
                        other => ShutError::Other(other.to_string()),
                    })?;
                match &self.role_subfolder {
                    Some(lookup) => lookup(&source.database, &drive).map_err(ShutError::Other)?,
                    None => String::new(),
                }
            }
        };
        self.door
            .notes_left_out(&self.server, source, &drive, &resolved, notes)
            .map_err(|error| match error {
                keeper_ports::ReplicaError::Remote { code, message, .. }
                    if code == keeper_private::BEHIND =>
                {
                    ShutError::StillFetching(message)
                }
                other => ShutError::Other(other.to_string()),
            })
    }

    fn is_behind(&self, vault: &str) -> bool {
        if self.sources.is_empty() || !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
            return false;
        }
        let Some((source, _)) = drive_of_vault(&self.server, &self.sources, vault) else {
            return true;
        };
        let arrears = source.replica.arrears();
        arrears.behind || arrears.asking
    }
}

/// What each text of a drive says about being marked private, by its content id
/// (`keeper_private`): no text and no name, and made anew where it is gone.
pub(crate) const PRIVATE_DB: &str = "private.db";

/// The files module over the held `sources` of `server`, with keeper's own
/// window in front of it: each domain opened with its transfer at every call,
/// as the Files view opens it.
pub(crate) fn files_module<H: Holder + ?Sized>(
    data_dir: &Path,
    holder: &Arc<H>,
    hq: Option<&Arc<Hq>>,
    server: &str,
    sources: &[Source],
    live: &Arc<LiveRegistry>,
) -> FilesModule {
    let bindings = hq
        .iter()
        .flat_map(|hq| {
            sources.iter().map(move |source| {
                let (hq, holder) = (Arc::clone(hq), Arc::clone(holder));
                let domain = source.database.clone();
                let open: Opener = Arc::new(move || holder.held_files(&hq, &domain));
                FilesBinding {
                    server: server.to_owned(),
                    domain: source.database.clone(),
                    open,
                }
            })
        })
        .collect();
    let kept = data_dir.to_path_buf();
    let files = FilesModule::new(bindings);
    let door = files.door(Some(&data_dir.join(PRIVATE_DB)));
    files
        .behind(door)
        .over_live(Arc::clone(live))
        .owned_by(Arc::new(move |server, source| {
            keeper_accounts::own_now(&kept, server, source)
        }))
        .editing()
}

/// What a binding is bound to: the paired server (as the `Hq`'s status
/// names it), the `Hq` itself, and each domain this device holds — its
/// replica as an object, with who it is there. Identity, not names: on a
/// paired device's start the `Hq` opens local replicas, then retires them
/// and installs linked ones under the same names; a binding made between
/// the two would otherwise stay on the retired replicas. The key holds the
/// `Arc`s it compares, so a retired replica's address is never reused while
/// the key lives.
#[derive(Clone)]
pub(crate) struct DomainsKey {
    server: Option<String>,
    hq: Option<Arc<Hq>>,
    /// The server no longer knows this device: nothing of its files answers.
    removed: bool,
    /// The general domain is the person's and is not open here, so what the
    /// others leave out of the search may not be known.
    is_default_away: bool,
    domains: Vec<HeldKey>,
}

/// One held domain in a [`DomainsKey`].
#[derive(Clone)]
struct HeldKey {
    database: String,
    actor: String,
    client: String,
    replica: Arc<dyn keeper_ports::Replica>,
}

impl PartialEq for HeldKey {
    fn eq(&self, other: &Self) -> bool {
        self.database == other.database
            && self.actor == other.actor
            && self.client == other.client
            && Arc::ptr_eq(&self.replica, &other.replica)
    }
}

impl PartialEq for DomainsKey {
    fn eq(&self, other: &Self) -> bool {
        self.server == other.server
            && self.removed == other.removed
            && self.is_default_away == other.is_default_away
            && match (&self.hq, &other.hq) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.domains == other.domains
    }
}

impl DomainsKey {
    /// The key of what `holder` holds now. Reads memory only (the `Hq`'s
    /// status and sources), never `keeper.db`, so it is cheap at every tick.
    fn now<H: Holder + ?Sized>(holder: &H) -> Self {
        let hq = holder.held_hq();
        let server = hq
            .as_ref()
            .and_then(|hq| hq.status().borrow().server.clone());
        let sources = hq.as_ref().map(|hq| hq.sources()).unwrap_or_default();
        Self::of(server, hq, sources)
    }

    pub(crate) fn of(server: Option<String>, hq: Option<Arc<Hq>>, sources: Vec<Source>) -> Self {
        let mut domains: Vec<HeldKey> = sources
            .into_iter()
            .map(|source| HeldKey {
                database: source.database,
                actor: source.actor,
                client: source.client,
                replica: source.replica,
            })
            .collect();
        domains.sort_by(|a, b| {
            (&a.database, &a.actor, &a.client).cmp(&(&b.database, &b.actor, &b.client))
        });
        let is_away = |hq: &Arc<Hq>| {
            let mut domains = domains.iter();
            domains.any(|held| hq.organisation_beside(&held.database).is_err())
        };
        Self {
            server,
            removed: hq.as_ref().is_some_and(|hq| hq.removed()),
            is_default_away: hq.as_ref().is_some_and(is_away),
            hq,
            domains,
        }
    }
}

/// How long the follower sleeps when nothing wakes it: a fallback, since the
/// `Hq`'s changes, its status and the shell's nudge wake it at once.
const DOMAINS_FALLBACK: Duration = Duration::from_secs(30);

/// The least time between two looks for unsent work of live pages.
const DRAFTS_EVERY: Duration = Duration::from_secs(2);

/// Bring home what an earlier process still owed the live files of the held
/// domains ([`Files::settle_live_drafts`]). Blocking.
fn settle_drafts<H: Holder + ?Sized>(holder: &H) {
    let Some(hq) = holder.held_hq() else {
        return;
    };
    for source in hq.sources() {
        let kept = hq
            .files_state(&source.database)
            .is_some_and(|(_, state)| keeper_files::live_draft::any_kept(&Layout::under(&state)));
        if !kept || source.replica.state().link != LinkState::Connected {
            continue;
        }
        let settled = holder.held_files(&hq, &source.database).and_then(|files| {
            files
                .settle_live_drafts()
                .map_err(|error| error.to_string())
        });
        match settled {
            Ok(0) => {}
            Ok(waiting) => {
                tracing::info!(domain = %source.database, waiting, "live pages still owe their server");
            }
            Err(error) => {
                tracing::warn!(domain = %source.database, %error, "unsent work of live pages was not sent");
            }
        }
    }
}

impl Core {
    /// Bind with `make`, which composes over what `holder` holds and makes it
    /// live, unless the live runtime is bound to that already: answers whether
    /// it bound. Bindings are serialised by their own lock; the key's is never
    /// held while composing.
    pub(crate) fn bind_once<H: Holder + ?Sized>(
        &self,
        data_dir: &Path,
        holder: &H,
        make: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        if self.is_bound_to(&DomainsKey::now(holder)) {
            self.settle_if_ready(holder);
            return Ok(false);
        }
        let _binding = self.binding.lock().unwrap_or_else(PoisonError::into_inner);
        // What `holder` holds as this binding starts: a change while it
        // composes is the next binding's.
        let key = DomainsKey::now(holder);
        if self.is_bound_to(&key) {
            self.settle_if_ready(holder);
            return Ok(false);
        }
        if let Err(error) = make() {
            // A waiting call answers from the live runtime rather than
            // waiting out its bound.
            self.settle_if_ready(holder);
            return Err(error);
        }
        let held: Vec<Source> = key
            .domains
            .iter()
            .map(|held| Source {
                database: held.database.clone(),
                replica: Arc::clone(&held.replica),
                actor: held.actor.clone(),
                client: held.client.clone(),
            })
            .collect();
        self.live_files.hold(&server_and_state(data_dir).0, &held);
        *self.bound_to.lock().unwrap_or_else(PoisonError::into_inner) = Some(key);
        self.settle_if_ready(holder);
        Ok(true)
    }

    fn is_bound_to(&self, key: &DomainsKey) -> bool {
        self.bound_to
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            == Some(key)
    }

    fn settle_if_ready<H: Holder + ?Sized>(&self, holder: &H) {
        if holder.held_ready() {
            self.settle();
        }
    }

    /// Bind with `bind` now, and again whenever what `holder` holds changes,
    /// until `quit` turns `true`. Woken by the `Hq`'s changes and status, by
    /// [`Core::nudge`], and at worst every [`DOMAINS_FALLBACK`]; a binding
    /// composes on a blocking thread. Must run inside a tokio runtime.
    pub(crate) async fn follow_held<H: Holder + ?Sized>(
        self: Arc<Self>,
        holder: Arc<H>,
        bind: Arc<dyn Fn() -> Result<bool, String> + Send + Sync>,
        mut quit: watch::Receiver<bool>,
    ) {
        let mut warned = false;
        let mut settling: Option<(tokio::task::JoinHandle<()>, Instant)> = None;
        loop {
            if *quit.borrow() {
                return;
            }
            // Subscribed before the key is read: a change after it wakes the
            // wait below.
            let hq = holder.held_hq();
            let mut changes = hq.as_ref().map(|hq| hq.changes());
            let mut status = hq.as_ref().map(|hq| hq.status());
            if self.is_bound_to(&DomainsKey::now(&*holder)) {
                self.settle_if_ready(&*holder);
            } else {
                let bind = Arc::clone(&bind);
                match tokio::task::spawn_blocking(move || bind()).await {
                    Ok(Ok(_)) => warned = false,
                    Ok(Err(error)) if !warned => {
                        warned = true;
                        tracing::warn!(%error, "keeper's modules were not bound to this device's domains");
                    }
                    Ok(Err(_)) => {}
                    Err(error) => {
                        tracing::error!(%error, "binding keeper's modules did not finish");
                    }
                }
            }
            // On a thread of its own, so that no binding waits for a server.
            let free = settling
                .as_ref()
                .is_none_or(|(task, at)| task.is_finished() && at.elapsed() >= DRAFTS_EVERY);
            if free && hq.is_some() {
                let holder = Arc::clone(&holder);
                settling = Some((
                    tokio::task::spawn_blocking(move || settle_drafts(&*holder)),
                    Instant::now(),
                ));
            }
            tokio::select! {
                () = tokio::time::sleep(DOMAINS_FALLBACK) => {}
                () = self.nudged.notified() => {}
                () = changed(&mut changes) => {}
                () = changed(&mut status) => {}
                ended = quit.changed() => {
                    if ended.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// Wake the follower now: the shell's agents server finished its start, or
    /// something it holds changed outside the `Hq`'s ticks.
    pub fn nudge(&self) {
        self.nudged.notify_one();
    }

    /// No binding will be made in this process (it does not hold the data
    /// directory, or has none): [`Core::bound`] stops waiting.
    pub fn no_binding(&self) {
        self.settle();
    }

    fn settle(&self) {
        if !self.settled.send_replace(true) {
            // The first settle: the registry a page read before it may lack
            // what the binding added.
            self.registry.send_modify(|generation| *generation += 1);
        }
    }

    /// The live registry's generation, from now on: it moves each time a
    /// binding makes a runtime live (the first, and every rebind when the
    /// device's domains change) and when the first binding settles, so a
    /// page that read `shell_registry` or `app.domains` before can read it
    /// again. A burst of moves is seen as its last value.
    #[must_use]
    pub fn registry_changes(&self) -> watch::Receiver<u64> {
        self.registry.subscribe()
    }

    /// Wait, up to `wait`, for the first binding (or for [`Core::no_binding`]);
    /// answers whether it came. A call for an operation that reads a binding
    /// waits here, so the person's first call does not race `setup`.
    pub async fn bound(&self, wait: Duration) -> bool {
        let mut settled = self.settled.subscribe();
        tokio::time::timeout(wait, settled.wait_for(|done| *done))
            .await
            .is_ok_and(|done| done.is_ok())
    }

    /// The app goes behind others and may be killed there: what the open live
    /// pages have not delivered is on the disk when this returns. Blocking.
    pub fn suspend_live_files(&self) {
        self.live_files.suspend();
    }

    /// The app is in front again: the open live pages look for their files,
    /// which the server may have closed meanwhile. Blocking.
    pub fn resume_live_files(&self) {
        self.live_files.came_back();
        self.nudge();
    }
}

/// The next change a watch receiver sees; never, when there is none to
/// watch or its sender is gone.
async fn changed<T>(receiver: &mut Option<watch::Receiver<T>>) {
    match receiver {
        Some(receiver) => {
            if receiver.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}
