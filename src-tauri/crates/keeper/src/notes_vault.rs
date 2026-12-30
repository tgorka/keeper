//! The notes driven adapter (AD-56, AD-57, AD-62) — every effect the notes
//! domain refuses to own.
//!
//! `keeper_notes` is pure: it takes bytes and returns values (AD-55). This
//! module is where the platform lives, and it is to notes what `recorder.rs` is
//! to recording (AD-33). It owns:
//!
//! * the **vault registry** — profile id → canonical root + `NotesConfig`,
//!   rebuilt whenever the profile set changes, because a vault *is* a
//!   notes-flagged `SyncProfile` and there is no second store to keep in step
//!   (AD-54);
//! * the **cold scan**, walking the vault through `keeper-sync`'s own
//!   [`ExcludeSet`] so keeper's exclusion rules mean the same thing to notes as
//!   to sync, and skipping `.obsidian/` **by name before descent**;
//! * the advisory `<vault>/.keeper/index.json` cache, which is allowed to be
//!   wrong: a mismatched `(size, mtime_ns, ino)` re-parses one note and anything
//!   else wrong discards the whole file and rescans (AD-57);
//! * **one reconciler task per vault**, the single mutator of that vault's
//!   `IndexBuilder`, publishing `Arc<IndexSnapshot>` over a [`watch`] channel so
//!   readers are never blocked by a write and need no lock;
//! * the subscriber on the engine's watcher tap with its 150 ms coalescer —
//!   rendering a half-written file is a repaint, committing one is corruption,
//!   so notes may be optimistic here where the four-tier stability gate may not;
//! * the reader and the atomic writer (temp + rename, echo-suppressed), the
//!   trash (NFR-30 — a delete is never an `unlink`), conflict-copy recognition,
//!   attachment import, and the provenance projection that fills
//!   `NoteRevisionVm` from the commit trailers `keeper-sync` already writes
//!   (AD-63);
//! * the **cadence** (AD-62), evaluated on the ~1 Hz supervisor tick that
//!   already exists. There is no second clock, no notes scheduler, no notes
//!   timer — on the desktop. A phone runs no supervisor (Epic 66, NFR-57), so
//!   there a write arms exactly one delayed pass (`arm_phone_cadence`), the
//!   commit and the push are one engine call (`phone_commit_and_push`), and
//!   the history readers below walk the repository in-process
//!   (`keeper_sync::git::history`) instead of spawning `git`.
//!
//! One consequence of that last part is worth stating so nobody "fixes" it:
//! provenance is a git fact, so it arrives one publish *after* the index does.
//! For that window every note reads as `origin:local`, which is the documented
//! absent-value default rather than an accident — nothing is known yet, and a
//! space whose only term is `origin:agent` is honestly empty until the projection
//! lands.
//!
//! Nothing here decides anything the core can decide.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keeper_core::platform::Platform;
use keeper_folder::exclude::ExcludeSet;
use keeper_notes::frontmatter::{FieldValue, Frontmatter};
use keeper_notes::index::{
    link_key, IndexBuilder, IndexCache, IndexEntry, IndexSnapshot, NoteDelta, RecordingTagDelta,
    INDEX_SCHEMA,
};
use keeper_notes::node_facts::{FileFacts, Filed};
use keeper_notes::order;
use keeper_notes::search_index::{NoteDoc, SearchIndex, Unreadable, SEARCH_DB_FILE};
use keeper_notes::vm::NoteSearchStateVm;
use keeper_notes::vm::{
    NoteAttachmentVm, NoteDiffVm, NoteHunkVm, NoteIndexProgressVm, NoteRevisionVm, NoteVaultVm,
};
use keeper_notes::{links, naming, recording_note, tags, templates, NotesError};
use keeper_settings::left_out::{NoteRules, SearchLeaves};
use keeper_settings_api::search::{Reach, SearchDoc};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{mpsc, watch};

/// keeper's own per-vault cache directory. Tier-0 excluded by `keeper-sync`, so
/// nothing in it is ever staged, committed or listed as pending (FR-121).
pub const KEEPER_DIR: &str = ".keeper";

/// Obsidian's settings directory. Never read, never written, never walked
/// (FR-121). Named here exactly once, so the walk can refuse it by name.
pub const OBSIDIAN_DIR: &str = ".obsidian";

/// The vault-relative directory pasted and dropped assets land in (FR-110).
///
/// Crate-visible because a `![[data.csv]]` embed resolves against it too
/// (Story 44.16): a second string spelling `attachments` in `notes_ipc` is a
/// rename waiting to half-land, and the two halves would then disagree about
/// where the file the user just dropped went.
pub(crate) const ATTACHMENTS_DIR: &str = "attachments";

/// The coalescing window notes applies on top of the sync watcher's own 500 ms
/// debounce (AD-56). A sliding window, reset by each new path: a burst of writes
/// to one note costs one re-read, and the NFR-29 budget spends 150 of its 1000
/// ms here.
const COALESCE_WINDOW: Duration = Duration::from_millis(150);

/// Bodies larger than this are indexed head-only and flagged `oversize`. This
/// bounds the per-note cost of a pathological file rather than refusing to index
/// it — the note is the user's, the index is ours.
const MAX_INDEXED_BODY: usize = 1024 * 1024;

/// How many characters of body a row's snippet carries.
const SNIPPET_CHARS: usize = 240;

/// The scan phases a progress message reports.
const PHASE_PARSING: &str = "parsing";
const PHASE_READY: &str = "ready";
const PHASE_SCANNING: &str = "scanning";

// ---------------------------------------------------------------------------
// The registry
// ---------------------------------------------------------------------------

/// Where a vault lives inside a notes-flagged folder, by default (AD-54).
pub(crate) const DEFAULT_NOTES_SUBFOLDER: &str = "notes";
/// Where a journal entry for a given day is written, by default (FR-99).
pub(crate) const DEFAULT_JOURNAL_TEMPLATE: &str = "journal/{yyyy}/{yyyy}-{mm}-{dd}.md";
/// Vault-relative directory holding saved space notes, by default.
const DEFAULT_SPACES_SUBFOLDER: &str = "spaces";

/// Vault layout and template configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VaultConfig {
    /// The vault root, relative to `local_path`.
    pub subfolder: String,
    /// Vault-relative directory holding saved space notes.
    pub spaces_subfolder: String,
    /// Vault-relative path template for a day's journal entry.
    pub journal_template: String,
    /// Vault-relative path of the template a new note starts from, if any.
    pub default_template: Option<String>,
    /// Vault-relative path of the template a quick capture starts from, if any.
    pub capture_template: Option<String>,
    /// The tag every quick capture carries, in canonical form, if any.
    pub capture_tag: Option<String>,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            subfolder: DEFAULT_NOTES_SUBFOLDER.to_owned(),
            spaces_subfolder: DEFAULT_SPACES_SUBFOLDER.to_owned(),
            journal_template: DEFAULT_JOURNAL_TEMPLATE.to_owned(),
            default_template: None,
            capture_template: None,
            capture_tag: None,
        }
    }
}
/// One registered vault: the profile it rides on, resolved once.
///
/// `root` is **canonicalized at registration** and never re-derived from a
/// caller's argument, which is what makes the `keeper-note://` containment check
/// one `canonicalize` plus one `starts_with` on the hot path (AD-59).
#[derive(Debug, Clone)]
pub struct Vault {
    /// The profile id. A vault has no identity of its own (AD-54).
    pub id: String,
    /// The profile's human label, shown in the switcher and the tray.
    pub name: String,
    /// Canonical vault root — `local_path/subfolder`.
    pub root: PathBuf,
    /// Canonical profile root. A file link may point anywhere inside it
    /// (FR-109), and nowhere else.
    pub local_path: PathBuf,
    pub config: VaultConfig,
    /// keeper's exclusion rules, compiled once and shared by the scan and the
    /// watcher tap so both agree on what a vault contains.
    pub excludes: Arc<ExcludeSet>,
}

impl Vault {
    pub fn spaces_dir(&self) -> &str {
        self.config.spaces_subfolder.trim().trim_end_matches('/')
    }

    pub fn spaces_prefix(&self) -> String {
        format!("{}/", self.spaces_dir())
    }

    /// The absolute path of a vault-relative note path.
    fn join(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// `<vault>/.keeper` — created lazily, never at flag time, because an empty
    /// scaffold in someone's existing vault is the "keeper moved my stuff"
    /// failure FR-121 forbids.
    pub(crate) fn keeper_dir(&self) -> PathBuf {
        self.root.join(KEEPER_DIR)
    }
}

/// The live state of one vault. The reconciler task owns the `IndexBuilder`; the
/// slot holds only what readers need.
struct Slot {
    vault: Vault,
    /// The published index. Readers clone an `Arc` and are never blocked.
    index: watch::Receiver<Arc<IndexSnapshot>>,
    /// Cold-scan / rescan progress, for `notes_subscribe_index`.
    progress: watch::Receiver<NoteIndexProgressVm>,
    search: watch::Receiver<NoteSearchStateVm>,
    /// Head provenance per vault-relative path, refreshed on every publish.
    /// Beside the snapshot rather than inside the pure index, because it is read
    /// from git and the core may not know git exists (AD-40).
    heads: Arc<HashMap<String, HeadRevision>>,
    /// Work handed to the reconciler. Dropping the slot ends the task.
    work: mpsc::UnboundedSender<Work>,
}

/// What the reconciler is asked to do. Everything else it decides itself.
enum Work {
    /// These vault-relative paths may have changed on disk.
    Touched(Vec<String>),
    /// Publish a space mutation before its command promises the rail can reload.
    Publish(Vec<String>, tokio::sync::oneshot::Sender<()>),
    /// What the map says of the notes, or what was said here and is not there
    /// yet, may be another than what the index was laid out with
    /// (`crate::notes_nodes`).
    Nodes(Option<tokio::sync::oneshot::Sender<()>>),
    /// Discard everything and cold-scan — `notes_index_rebuild`.
    Rebuild,
    EmbeddingModelChanged,
    EmbeddingProviderChanged,
    EmbedTick,
    /// A recording session's canonical tags changed — the tag tree's second
    /// producer reporting in (Story 42.5, FR-143).
    ///
    /// Broadcast to every vault, not routed to one, because a recording belongs
    /// to the app rather than to a set of notes: there is one tag vocabulary and
    /// every vault's sidebar shows it. The tags arrive already canonical, from
    /// the archive row that normalised them at its own boundary.
    RecordingTags {
        /// The session's stable id (Story 40.3).
        session_id: String,
        /// Its canonical tags; empty means the session now carries none, which
        /// still has to be absorbed so its old tags are given back.
        tags: Vec<String>,
    },
}

/// The process-wide registry.
///
/// A `Mutex` rather than something lock-free because it is written only when the
/// profile set changes and read on every command; the index itself lives behind
/// a `watch` and takes no lock at all.
static REGISTRY: LazyLock<Mutex<HashMap<String, Slot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Cached application data directory, captured on [`refresh`] for helpers that
/// run without an `AppHandle` (such as [`write_conflict_copy`]).
static DATA_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

/// Whether the registry was built from all that this device holds
/// ([`crate::files_drives::HeldNow::whole`]): until then "no vault" is not known to be true.
static KNOWN: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(false).0);

/// How long a window that asks for the vaults waits for that: a phone's or a tablet's first page
/// is there before its drives are.
const KNOWN_WITHIN: Duration = Duration::from_secs(5);

/// The vaults, or whether there are any, changed. A window that asked before reads them again.
pub const NOTES_VAULTS_CHANGED_EVENT: &str = "keeper://notes-vaults-changed";

/// Whether an empty registry means that there is no vault, waiting a moment for the first answer.
pub async fn known() -> bool {
    if cfg!(desktop) {
        return true;
    }
    let mut known = KNOWN.subscribe();
    let answer = tokio::time::timeout(KNOWN_WITHIN, known.wait_for(|known| *known)).await;
    matches!(answer, Ok(Ok(_)))
}

/// Whose a registered vault is, and of which domain: with either gone it goes too.
#[derive(Clone, PartialEq, Eq)]
struct Of {
    who: Option<(String, String)>,
    domain: String,
}

/// [`Of`] each registered vault, by its id. Taken after [`registry`] alone.
static OF: LazyLock<Mutex<HashMap<String, Of>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Held from the read of what this device holds to the end of its writing in [`register`]: a round
/// that read before a sign-out would put the vault back after it.
static REGISTERING: Mutex<()> = Mutex::new(());

/// Take away what is not this device's any more: a vault that is not `wanted`, unless it may be there
/// all the same, for it could not be read `now` and is the same person's, in a domain that this
/// device still opens; and one of another person, which only has the same id. Whether any of these
/// last went.
fn retire<T>(
    slots: &mut HashMap<String, T>,
    owners: &mut HashMap<String, Of>,
    wanted: &HashMap<&str, &Of>,
    now: &crate::files_drives::HeldNow,
) -> bool {
    let unread = |of: &Of| !now.whole && of.who == now.who && now.domains.contains(&of.domain);
    slots.retain(|id, _| wanted.contains_key(id.as_str()) || owners.get(id).is_some_and(unread));
    let named = slots.len();
    slots.retain(|id, _| match (wanted.get(id.as_str()), owners.get(id)) {
        (Some(of), Some(was)) => *of == was,
        _ => true,
    });
    owners.retain(|id, _| slots.contains_key(id));
    slots.len() != named
}

/// What a window shows of the registered vaults.
fn shown(slots: &HashMap<String, Slot>) -> std::collections::BTreeMap<String, (String, PathBuf)> {
    slots
        .iter()
        .map(|(id, slot)| {
            (
                id.clone(),
                (slot.vault.name.clone(), slot.vault.root.clone()),
            )
        })
        .collect()
}

/// Lock the registry, recovering a poisoned lock — the map holds plain handles
/// with no invariant a mid-write panic could break, and notes must never be the
/// reason the app stops answering.
fn registry() -> MutexGuard<'static, HashMap<String, Slot>> {
    REGISTRY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn stored_data_dir() -> Option<PathBuf> {
    DATA_DIR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Start the notes subsystem: build the registry from the profile set, then
/// subscribe to the sync engine's watcher tap.
///
/// Called from `setup()` after the sync supervisor, because the tap is the
/// engine's and there is nothing to subscribe to before it exists. Idempotent
/// and best-effort: a machine with no usable `git` has no engine and therefore
/// no vaults, and this returns quietly — `CapabilitiesVm.notes` is already
/// `false` there.
pub fn start(app: &AppHandle) {
    tracing::info!("notes: starting the vault registry");
    refresh(app);
}

/// Rebuild the registry from the current profile set.
///
/// Called at startup and after any profile write, which is the whole of "the
/// vault list *is* a filter over the profile list" (AD-54): flagging a folder
/// adds a vault, unflagging removes one and deletes nothing.
pub fn refresh(app: &AppHandle) {
    let registered = register(app);
    let data_dir = stored_data_dir();
    for vault in registered {
        let data_dir = data_dir.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if crate::notes_files::seedable(&vault) {
                crate::notes_ipc::seed_default_spaces(&vault);
                crate::notes_ipc::seed_default_templates(&vault);
            } else {
                tracing::info!(
                    vault = %vault.id,
                    "notes: this drive has no history yet; the default spaces and templates \
                     wait for its first sync"
                );
            }
            if let Some(dir) = &data_dir {
                crate::notes_ipc::sweep_pristine(dir, &vault);
            }
        });
    }
}

/// The registry half of [`refresh`]: the vaults that are there, told to the windows, and no file
/// written. A phone's round calls it before it fetches: the default spaces and templates are weighed
/// against what is on the disk, and the vault's own may still be on their way.
pub(crate) fn register(app: &AppHandle) -> Vec<Vault> {
    let _one = REGISTERING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = crate::files_drives::held_now();
    let wanted: Vec<(Vault, Of)> = now
        .drives
        .iter()
        .filter_map(|held| {
            let of = Of {
                who: now.who.clone(),
                domain: held.domain.clone(),
            };
            Some((crate::notes_files::register_drive(held)?, of))
        })
        .collect();
    crate::notes_files::start_files_tap();
    tracing::info!(
        vaults = wanted.len(),
        "notes: refreshing the vault registry"
    );
    let named: HashMap<&str, &Of> = wanted
        .iter()
        .map(|(vault, of)| (vault.id.as_str(), of))
        .collect();

    let mut guard = registry();
    let before = shown(&guard);
    // Dropping a slot drops its work sender, which ends its reconciler task —
    // the whole of "unflagging a vault costs nothing and deletes nothing".
    let mut owners = OF.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let others = retire(&mut guard, &mut owners, &named, &now);
    for (vault, of) in wanted {
        owners.insert(vault.id.clone(), of);
        match guard.get_mut(&vault.id) {
            // Same root: adopt the new configuration in place, so a settings
            // save does not throw away a warm index.
            Some(slot)
                if slot.vault.root == vault.root
                    && slot.vault.spaces_dir() == vault.spaces_dir() =>
            {
                slot.vault.name = vault.name;
                slot.vault.config = vault.config;
                slot.vault.excludes = vault.excludes;
            }
            // A vault whose root moved is a different vault: end the old
            // reconciler rather than leave one task holding a stale root for the
            // process lifetime.
            _ => {
                let slot = spawn_reconciler(app, vault);
                guard.insert(slot.vault.id.clone(), slot);
            }
        }
    }
    let registered: Vec<Vault> = guard.values().map(|slot| slot.vault.clone()).collect();
    let changed = others || shown(&guard) != before;
    drop(owners);
    drop(guard);
    if KNOWN.send_replace(now.whole) != now.whole || changed {
        if let Err(error) = app.emit(NOTES_VAULTS_CHANGED_EVENT, ()) {
            tracing::warn!(%error, "notes: the windows were not told of the vaults");
        }
    }
    if let Ok(dir) = app.state::<crate::ipc::AppState>().platform.data_dir() {
        *DATA_DIR
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dir);
    }
    registered
}

/// Every registered vault, ordered by name so every surface lists them the same
/// way.
pub fn vaults() -> Vec<Vault> {
    let mut all: Vec<Vault> = registry().values().map(|slot| slot.vault.clone()).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// One vault by id, or `None` when the id names nothing.
///
/// Every command resolves its `vault_id` through here rather than trusting a
/// caller: the capture window's capability file is a floor, not a fence (AD-60),
/// so the registry is the real containment.
pub fn vault(id: &str) -> Option<Vault> {
    registry().get(id).map(|slot| slot.vault.clone())
}

/// The published index for a vault.
pub fn snapshot(id: &str) -> Option<Arc<IndexSnapshot>> {
    registry().get(id).map(|slot| slot.index.borrow().clone())
}

/// A receiver that wakes on every index publish, for the streaming surfaces.
pub fn subscribe_index(id: &str) -> Option<watch::Receiver<Arc<IndexSnapshot>>> {
    registry().get(id).map(|slot| slot.index.clone())
}

/// A receiver that wakes on every scan-progress change.
pub fn subscribe_progress(id: &str) -> Option<watch::Receiver<NoteIndexProgressVm>> {
    registry().get(id).map(|slot| slot.progress.clone())
}

/// The current scan progress for a vault.
pub fn progress(id: &str) -> Option<NoteIndexProgressVm> {
    registry()
        .get(id)
        .map(|slot| slot.progress.borrow().clone())
}

pub fn subscribe_search(id: &str) -> Option<watch::Receiver<NoteSearchStateVm>> {
    registry().get(id).map(|slot| slot.search.clone())
}

pub fn search_state(id: &str) -> Option<NoteSearchStateVm> {
    registry().get(id).map(|slot| slot.search.borrow().clone())
}

pub fn embedding_model_changed() {
    for slot in registry().values() {
        let _ = slot.work.send(Work::EmbeddingModelChanged);
    }
}

pub fn embedding_provider_changed() {
    // The service holds the vaults then; this window has none to tell.
    if crate::hq_ipc::in_daemon_mode() {
        return;
    }
    for slot in registry().values() {
        let _ = slot.work.send(Work::EmbeddingProviderChanged);
    }
}

/// Head provenance per vault-relative path, for the row projection.
pub fn heads(id: &str) -> Option<Arc<HashMap<String, HeadRevision>>> {
    registry().get(id).map(|slot| Arc::clone(&slot.heads))
}

/// Whether this vault has finished its first scan.
pub fn is_indexed(id: &str) -> bool {
    registry()
        .get(id)
        .is_some_and(|slot| slot.progress.borrow().phase == PHASE_READY)
}

/// Ask a vault's reconciler to re-read these vault-relative paths.
///
/// Used after keeper's own write: that write is echo-suppressed for the
/// *watcher*, so without this the reconciler would learn about it only on the
/// next unrelated event.
pub fn touch(id: &str, paths: Vec<String>) {
    if let Some(slot) = registry().get(id) {
        let _ = slot.work.send(Work::Touched(paths));
    }
}

/// Space saves alone wait for publication: their next action reloads the rail.
/// Ordinary note writes keep the existing coalescing path. A stopped or busy
/// reconciler must not turn a successful disk save into a permanently busy UI.
pub async fn publish_saved_space(id: &str, paths: Vec<String>) {
    let (done, received) = tokio::sync::oneshot::channel();
    let sent = registry()
        .get(id)
        .is_some_and(|slot| slot.work.send(Work::Publish(paths, done)).is_ok());
    if !sent
        || !matches!(
            tokio::time::timeout(Duration::from_secs(2), received).await,
            Ok(Ok(()))
        )
    {
        tracing::warn!(
            vault = id,
            "Space saved; the rail publication is still pending"
        );
    }
}

/// Lay the index of vault `id` out by what is known of its notes' nodes now, and
/// wait until that is published, as long as a person waits for their own edit.
pub(crate) async fn lay_out(id: &str) {
    let (done, received) = tokio::sync::oneshot::channel();
    let sent = registry()
        .get(id)
        .is_some_and(|slot| slot.work.send(Work::Nodes(Some(done))).is_ok());
    if sent {
        let _ = tokio::time::timeout(Duration::from_secs(2), received).await;
    }
}

/// Report one recording session's canonical tags to the tag tree (Story 42.5,
/// FR-143).
///
/// **This is the recording producer's entry point, and there is no other.** The
/// archive writes the session's row; this hands the same canonical tag list to
/// every vault's reconciler, which credits it into the very posting map note
/// upserts feed. Nothing keeps a second count, so nothing can drift out of step
/// with the first.
///
/// Broadcast rather than routed: a recording is not in a vault, and a person
/// with two vaults has one tag vocabulary, not two. Cheap by construction — a
/// send per vault of a handful of short strings, and the reconciler's own work
/// is O(this session's tags).
///
/// Best-effort like [`touch`]: a vault whose reconciler has gone is a dropped
/// send, and the next cold start seeds the whole recording posting set from
/// `archive.db` anyway.
pub fn set_recording_tags(session_id: &str, tags: &[String]) {
    for slot in registry().values() {
        let _ = slot.work.send(Work::RecordingTags {
            session_id: session_id.to_owned(),
            tags: tags.to_vec(),
        });
    }
}

/// Drop the cache and cold-scan (`notes_index_rebuild`).
///
/// **Selective, and it has to be.** Until Story 46.8 `.keeper/` held nothing but
/// a cache and a trash, so deleting the whole directory by hand was the same
/// repair and was documented as one. AD-100 put the folder's own configuration
/// in there — `keeper.toml` and `keeper.<host>.toml`, which sync — so the whole
/// directory is no longer safe to delete and this must never grow into a
/// `remove_dir_all`. It removes the model and search caches only: the trash is the
/// user's recoverable deletions (NFR-30) and the `*.toml` files are their
/// settings, and neither is a cache a rescan can regenerate.
pub fn rebuild(id: &str) -> Result<(), NotesError> {
    let guard = registry();
    let slot = guard
        .get(id)
        .ok_or_else(|| NotesError::VaultUnknown(id.to_owned()))?;
    let _ = slot.work.send(Work::Rebuild);
    Ok(())
}

/// Project a vault into its view model.
pub fn vault_vm(vault: &Vault, unread: u32) -> NoteVaultVm {
    let note_count = snapshot(&vault.id).map_or(0, |snapshot| {
        u32::try_from(snapshot.len()).unwrap_or(u32::MAX)
    });
    NoteVaultVm {
        id: vault.id.clone(),
        profile_id: vault.id.clone(),
        name: vault.name.clone(),
        subfolder: vault.config.subfolder.clone(),
        spaces_subfolder: vault.spaces_dir().to_owned(),
        root: vault.root.to_string_lossy().into_owned(),
        indexed: is_indexed(&vault.id),
        note_count,
        unread_count: unread,
        capture_template: vault.config.capture_template.clone(),
        capture_tag: vault.config.capture_tag.clone(),
        // Asked only of an empty keeper-files vault (119.4-AC6).
        empty_reason: (note_count == 0 && crate::notes_files::is_files_vault(vault))
            .then(|| crate::notes_files::empty_reason(vault))
            .flatten(),
    }
}

// ---------------------------------------------------------------------------
// The watcher tap and its coalescer
// ---------------------------------------------------------------------------

/// Route one tapped absolute path to the vault that contains it, if any.
///
/// A profile with no vault, and a change outside the vault subfolder, are
/// dropped here — the cheapest possible filter, before any `lstat`.
pub(crate) fn fan_out(profile_id: &str, path: &Path) {
    let guard = registry();
    let Some(slot) = guard.get(profile_id) else {
        return;
    };
    let Some(rel) = vault_relative(&slot.vault, path) else {
        return;
    };
    if is_internal(&rel) || slot.vault.excludes.is_excluded(Path::new(&rel)) {
        return;
    }
    let _ = slot.work.send(Work::Touched(vec![rel]));
}

/// A vault-relative, `/`-separated path for an absolute one inside the vault.
fn vault_relative(vault: &Vault, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(&vault.root).ok()?;
    let joined = rel
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    (!joined.is_empty()).then_some(joined)
}

/// Whether a vault-relative path is keeper's, git's or Obsidian's own business.
///
/// `.obsidian/` is refused here as well as skipped by the walk, because "we
/// never generate that path" is not the same as "that path cannot be requested".
pub(crate) fn is_internal(rel: &str) -> bool {
    rel.split('/')
        .any(|part| part == KEEPER_DIR || part == OBSIDIAN_DIR || part == ".git")
}

/// A sliding-window coalescer over changed vault-relative paths (AD-56, step 4).
///
/// Each new path pushes the deadline out, so a burst of writes to one note — an
/// editor saving three times in 400 ms, an agent appending line by line — costs
/// exactly one re-read. A `BTreeSet` because the set is small, dedup is the
/// whole point, and ordered output makes a batch deterministic.
#[derive(Debug, Default)]
struct Coalescer {
    pending: BTreeSet<String>,
    deadline: Option<Instant>,
}

impl Coalescer {
    /// Accept a path and (re)start the window.
    fn push(&mut self, rel: String, now: Instant) {
        self.pending.insert(rel);
        self.deadline = Some(now + COALESCE_WINDOW);
    }

    /// How long until the window closes, or `None` when nothing is pending.
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    /// Whether the window has closed on a non-empty batch.
    fn is_due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline) && !self.pending.is_empty()
    }

    /// Take the batch and close the window.
    fn take(&mut self) -> Vec<String> {
        self.deadline = None;
        std::mem::take(&mut self.pending).into_iter().collect()
    }
}

// ---------------------------------------------------------------------------
// The reconciler
// ---------------------------------------------------------------------------

/// Spawn the one task that owns this vault's `IndexBuilder`.
///
/// Single mutator, so the index needs no lock: readers take an
/// `Arc<IndexSnapshot>` from the `watch` and are never blocked by a write
/// (AD-57).
fn spawn_reconciler(app: &AppHandle, vault: Vault) -> Slot {
    let (work_tx, work_rx) = mpsc::unbounded_channel();
    let (index_tx, index_rx) = watch::channel(Arc::new(IndexSnapshot::default()));
    let (progress_tx, progress_rx) = watch::channel(NoteIndexProgressVm {
        vault_id: vault.id.clone(),
        scanned: 0,
        total_estimate: 0,
        phase: PHASE_SCANNING.to_owned(),
    });
    let (search_tx, search_rx) = watch::channel(NoteSearchStateVm {
        vault_id: vault.id.clone(),
        phase: "indexing".to_owned(),
        indexed: 0,
        total: 0,
        embedded: 0,
        embeddable: 0,
        model: String::new(),
        sentence: String::new(),
    });
    let sender = work_tx.downgrade();
    let slot = Slot {
        vault: vault.clone(),
        index: index_rx,
        progress: progress_rx,
        search: search_rx,
        heads: Arc::new(HashMap::new()),
        work: work_tx,
    };
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        reconcile(
            handle,
            vault,
            work_rx,
            sender,
            index_tx,
            progress_tx,
            search_tx,
        )
        .await;
    });
    slot
}

/// The reconciler loop: cold start, then coalesced incremental applies.
async fn reconcile(
    app: AppHandle,
    vault: Vault,
    mut work: mpsc::UnboundedReceiver<Work>,
    sender: mpsc::WeakUnboundedSender<Work>,
    index: watch::Sender<Arc<IndexSnapshot>>,
    progress: watch::Sender<NoteIndexProgressVm>,
    search_progress: watch::Sender<NoteSearchStateVm>,
) {
    let mut state = ReconcilerState::default();
    let search = Arc::new(Mutex::new(None));
    let mut embedding = EmbeddingBackfill::default();
    crate::notes_nodes::load(&vault);
    let asking = Arc::new(std::sync::atomic::AtomicBool::new(false));
    cold_start(&app, &vault, &mut state, &index, &progress).await;
    let mut rules = Rules::of(&vault).await;
    embedding.lexical_refused = !sync_search(
        &vault,
        &rules.now,
        &state,
        &search,
        &search_progress,
        None,
        embedding.lexical_refused,
    )
    .await;

    let mut coalescer = Coalescer::default();
    let mut last_expiry_sweep = None;
    loop {
        // With a batch pending, wait only as long as its window has left; the
        // timeout expiring IS the flush.
        let received = match coalescer.wait(Instant::now()) {
            Some(remaining) => match tokio::time::timeout(remaining, work.recv()).await {
                Ok(received) => received,
                Err(_) => Some(Work::Touched(Vec::new())),
            },
            None => work.recv().await,
        };
        match received {
            Some(work @ (Work::Touched(_) | Work::Publish(_, _))) => {
                let (paths, acknowledgement) = match work {
                    Work::Touched(paths) => (paths, None),
                    Work::Publish(paths, done) => (paths, Some(done)),
                    _ => unreachable!(),
                };
                let now = Instant::now();
                for rel in paths {
                    coalescer.push(rel, now);
                }
                if acknowledgement.is_some() || coalescer.is_due(Instant::now()) {
                    let batch = coalescer.take();
                    let changes = apply_batch(&vault, &mut state, &batch, &index).await;
                    if !changes.is_empty() {
                        embedding.lexical_refused = !sync_search(
                            &vault,
                            &rules.now,
                            &state,
                            &search,
                            &search_progress,
                            Some(changes),
                            embedding.lexical_refused,
                        )
                        .await;
                    }
                }
                if let Some(done) = acknowledgement {
                    let _ = done.send(());
                }
            }
            Some(Work::Nodes(acknowledgement)) => {
                let changes = lay_again(&vault, &mut state, &index).await;
                if !changes.is_empty() {
                    embedding.lexical_refused = !sync_search(
                        &vault,
                        &rules.now,
                        &state,
                        &search,
                        &search_progress,
                        Some(changes),
                        embedding.lexical_refused,
                    )
                    .await;
                }
                if let Some(done) = acknowledgement {
                    let _ = done.send(());
                }
            }
            Some(Work::Rebuild) => {
                embedding.no_model_configured = false;
                let writer = Arc::clone(&search);
                let (dir, id) = (vault.keeper_dir(), vault.id.clone());
                let _ =
                    tokio::task::spawn_blocking(move || discard_indexes(&dir, &id, &writer)).await;
                search_progress.send_modify(|vm| {
                    vm.phase = "indexing".to_owned();
                    vm.indexed = 0;
                    vm.embedded = 0;
                    vm.embeddable = 0;
                });
                coalescer.take();
                state = ReconcilerState::default();
                cold_start(&app, &vault, &mut state, &index, &progress).await;
                embedding.lexical_refused = !sync_search(
                    &vault,
                    &rules.now,
                    &state,
                    &search,
                    &search_progress,
                    None,
                    embedding.lexical_refused,
                )
                .await;
            }
            Some(Work::EmbeddingModelChanged) => {
                embedding.no_model_configured = true;
                let writer = Arc::clone(&search);
                let cleared = tokio::task::spawn_blocking(move || {
                    writer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                        .is_none_or(|index| index.clear_vectors().is_ok())
                })
                .await
                .unwrap_or(false);
                if !cleared {
                    tracing::warn!(vault = %vault.id, "notes: vector reset failed");
                }
                search_progress.send_modify(|vm| {
                    if embedding.lexical_refused {
                        return;
                    }
                    vm.phase = "words".to_owned();
                    vm.embedded = 0;
                    vm.embeddable = 0;
                    vm.model.clear();
                    vm.sentence.clear();
                });
            }
            Some(Work::EmbeddingProviderChanged) => {
                // Notes meaning search is off; provider edits never trigger embedding.
                embedding.no_model_configured = true;
            }
            Some(Work::EmbedTick) => {
                let now = now_ms();
                if last_expiry_sweep.is_none_or(|last| now - last >= 60_000) {
                    last_expiry_sweep = Some(now);
                    for entry in state
                        .entries
                        .values()
                        .filter(|entry| entry.flags.iter().any(|f| f == "temporary"))
                    {
                        let expired = read_note(&vault, &entry.path).ok().is_some_and(|source| {
                            let (fm, _) = Frontmatter::parse(&source);
                            match fm.get("keeper") {
                                Some(FieldValue::Map(pairs)) => pairs.iter().any(|(key, value)| {
                                    key == "expires"
                                        && keeper_notes::lifetime::read_expires(
                                            &value.index_string(),
                                        )
                                        .ok()
                                        .is_some_and(|expires| expires <= now)
                                }),
                                _ => false,
                            }
                        });
                        if expired {
                            match trash_note(&vault, &entry.path) {
                                Ok(_) => mark_dirty(&vault.id),
                                Err(error) => {
                                    tracing::warn!(path = %entry.path, %error, "Could not trash expired space")
                                }
                            }
                        }
                    }
                }
                if rules.moved(&vault).await {
                    embedding.lexical_refused = !sync_search(
                        &vault,
                        &rules.now,
                        &state,
                        &search,
                        &search_progress,
                        None,
                        embedding.lexical_refused,
                    )
                    .await;
                }
                ask_nodes(&vault, &sender, &asking);
                if rules.known && coalescer.wait(Instant::now()).is_none() {
                    embed_tick(&search_progress, &mut embedding);
                }
            }
            Some(Work::RecordingTags { session_id, tags }) => {
                state
                    .recording_tags
                    .insert(session_id.clone(), tags.clone());
                state
                    .builder
                    .apply_recording_tags(RecordingTagDelta::Upsert { session_id, tags });
                // Sent, not `publish`ed: no note changed, so asking git for a
                // fresh head projection would spend a subprocess to learn that
                // every answer is the one already stamped on the entries.
                let _ = index.send(state.builder.snapshot());
            }
            // Every sender is gone: the vault was unflagged, or its root moved
            // and a fresh reconciler took over.
            None => return,
        }
    }
}

/// Ask the map of `vault` beside the reconciler, which goes on meanwhile: one
/// question at a time, and what it comes to is laid out as any other work.
fn ask_nodes(
    vault: &Vault,
    sender: &mpsc::WeakUnboundedSender<Work>,
    asking: &Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    if !crate::notes_nodes::due(vault) || asking.swap(true, Ordering::AcqRel) {
        return;
    }
    let (vault, sender, asking) = (vault.clone(), sender.clone(), Arc::clone(asking));
    tauri::async_runtime::spawn(async move {
        let moved = crate::notes_nodes::round(&crate::notes_nodes::Own, &vault).await;
        asking.store(false, Ordering::Release);
        if let Some(sender) = sender.upgrade().filter(|_| moved) {
            let _ = sender.send(Work::Nodes(None));
        }
    });
}

type SearchWriter = Arc<Mutex<Option<SearchIndex>>>;

/// How often it is asked whether the drive leaves out something else now (D-60).
const RULES: Duration = Duration::from_secs(15);

/// What was last gone by, beside the index it was gone by for: a drive opens some
/// time after its vault does.
const RULES_FILE: &str = "left-out.json";

/// What a drive leaves out of the search, as the index of its notes needs it.
#[derive(Clone, Default, PartialEq, Eq)]
struct LeftOut {
    doc: SearchDoc,
    /// By a tag of the map, which the note itself may not have: the files' paths
    /// in the drive.
    tagged: BTreeMap<String, SearchLeaves>,
}

impl LeftOut {
    /// `None` for a document nobody can follow.
    fn of(rules: NoteRules) -> Option<Self> {
        let doc = SearchDoc::parse(&rules.document).ok()?;
        let tagged = rules.tagged;
        Some(Self { doc, tagged })
    }

    /// What is left of a note, by its folder in the drive, its tags and its size.
    fn reach(&self, vault: &Vault, entry: &IndexEntry) -> Reach {
        let path = crate::notes_files::drive_rel(vault, &entry.path);
        let tags = entry.tags.iter().map(String::as_str);
        let tagged = self.tagged.get(&path).map(|leaves| leaves.reach());
        self.doc
            .file(&path, tags, entry.size)
            .min(tagged.unwrap_or(Reach::Meaning))
    }
}

/// What the vault's drive leaves out of the search, followed.
struct Rules {
    now: LeftOut,
    /// The drive said so, now or the last time. Until then no note is given to a
    /// model.
    known: bool,
    again: Instant,
}

impl Rules {
    async fn of(vault: &Vault) -> Self {
        let kept = std::fs::read(vault.keeper_dir().join(RULES_FILE))
            .ok()
            .and_then(|kept| serde_json::from_slice(&kept).ok())
            .and_then(LeftOut::of);
        let mut rules = Self {
            // A vault on no drive has none.
            known: kept.is_some() || !crate::notes_files::is_files_vault(vault),
            now: kept.unwrap_or_default(),
            again: Instant::now(),
        };
        rules.moved(vault).await;
        rules
    }

    /// Asks the drive, if it is time to. Whether it leaves out something else now.
    async fn moved(&mut self, vault: &Vault) -> bool {
        if Instant::now() < self.again || !crate::notes_files::is_files_vault(vault) {
            return false;
        }
        let Some(told) = Self::told(vault).await else {
            // Not open yet, or a document nobody can follow.
            if self.known {
                self.again = Instant::now() + RULES;
            }
            return false;
        };
        self.again = Instant::now() + RULES;
        let kept = serde_json::to_vec(&told);
        let Some(now) = LeftOut::of(told).filter(|now| !self.known || *now != self.now) else {
            return false;
        };
        let dir = vault.keeper_dir();
        let kept = kept.map_err(std::io::Error::from).and_then(|kept| {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(RULES_FILE), kept)
        });
        if let Err(error) = kept {
            tracing::warn!(vault = %vault.id, %error, "notes: what the drive leaves out is not kept");
        }
        self.known = true;
        std::mem::replace(&mut self.now, now) != self.now
    }

    async fn told(vault: &Vault) -> Option<NoteRules> {
        let held = crate::files_drives::by_id(&vault.id)?;
        crate::left_out_ipc::rules(held.domain).await
    }
}

/// What a note is known by to be as the index has it: a file's state, and
/// whether it is there by its name alone.
fn search_stat(entry: &IndexEntry, reach: Reach) -> String {
    let named = if reach < Reach::Words { ":name" } else { "" };
    let IndexEntry {
        size,
        mtime_ns,
        ino,
        path,
        ..
    } = entry;
    // What its node says may change while the file does not.
    let said = match entry.on_node() {
        true => {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (&entry.title, &entry.tags, entry.fields.get("description")).hash(&mut hasher);
            format!(":{:x}", hasher.finish())
        }
        false => String::new(),
    };
    format!("{size}:{mtime_ns}:{ino}:{path}{named}{said}")
}

enum SearchChange {
    Replace(Box<IndexEntry>, String),
    Remove(String),
}

#[derive(Default)]
struct EmbeddingBackfill {
    no_model_configured: bool,
    lexical_refused: bool,
}

/// Lets both caches of a vault go, and makes its search index anew at once: a
/// person said so.
fn discard_indexes(dir: &Path, id: &str, writer: &SearchWriter) {
    let mut writer = writer.lock().unwrap_or_else(|e| e.into_inner());
    // The old file is closed before it goes.
    *writer = None;
    let _ = std::fs::remove_file(dir.join("index.json"));
    match SearchIndex::make_anew(&dir.join(SEARCH_DB_FILE), id) {
        Ok(index) => *writer = Some(index),
        // It is tried again as the notes are read, and said if it fails then.
        Err(_) => tracing::warn!(vault = %id, "notes: search index could not be made anew"),
    }
}

fn publish_search_stats(index: &SearchIndex, progress: &watch::Sender<NoteSearchStateVm>) {
    if let Ok(stats) = index.stats() {
        progress.send_modify(|vm| {
            vm.indexed = stats.notes;
            vm.embedded = 0;
            vm.embeddable = 0;
            vm.model.clear();
            if vm.phase != "refused" {
                vm.phase = "words".to_owned();
            }
        });
    }
}

async fn sync_search(
    vault: &Vault,
    rules: &LeftOut,
    state: &ReconcilerState,
    writer: &SearchWriter,
    progress: &watch::Sender<NoteSearchStateVm>,
    mut changes: Option<Vec<SearchChange>>,
    lexical_refused: bool,
) -> bool {
    // What the last call could not take in is in none of these changes, and the
    // index opened now may be a new one: everything is compared again.
    let cold = changes.is_none() || lexical_refused;
    if let Some(changes) = changes.as_mut() {
        let live: HashSet<&str> = state
            .entries
            .values()
            .map(|entry| entry.id.as_str())
            .collect();
        changes.retain(|change| match change {
            SearchChange::Remove(id) => !live.contains(id.as_str()),
            SearchChange::Replace(_, _) => true,
        });
    }
    let entries = if cold {
        state.entries.values().cloned().collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let (mut nothing, mut silent) = (HashSet::new(), HashSet::new());
    for entry in state.entries.values() {
        match rules.reach(vault, entry) {
            Reach::Nothing => nothing.insert(entry.id.clone()),
            Reach::Name | Reach::Words => silent.insert(entry.id.clone()),
            Reach::Meaning => false,
        };
    }
    let rules = rules.clone();
    let vault = vault.clone();
    let writer = Arc::clone(writer);
    let progress = progress.clone();
    progress.send_modify(|vm| vm.total = u32::try_from(state.entries.len()).unwrap_or(u32::MAX));
    tokio::task::spawn_blocking(move || {
        let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            // Where the data is protected a refusal may mean another key.
            let unreadable = match keeper_keyed::is_protected() {
                true => Unreadable::Stays,
                false => Unreadable::default(),
            };
            match SearchIndex::open_as(
                &vault.keeper_dir().join(SEARCH_DB_FILE),
                &vault.id,
                unreadable,
            ) {
                Ok(index) => *guard = Some(index),
                Err(_) => {
                    tracing::warn!(vault = %vault.id, "notes: search index open failed");
                    progress.send_modify(|vm| {
                        vm.phase = "refused".to_owned();
                        vm.sentence = "Search index unavailable — rebuild the index.".to_owned();
                    });
                    return false;
                }
            }
        }
        let Some(index) = guard.as_mut() else { return false };
        let stats = if cold { index.note_stats().unwrap_or_default() } else { HashMap::new() };
        let mut failed = false;
        let mut apply = |change| {
            let result = match change {
                SearchChange::Replace(entry, _) if nothing.contains(&entry.id) => index.remove_note(&entry.id),
                SearchChange::Replace(entry, text) => {
                    let (_, offset) = Frontmatter::parse(&text);
                    let reach = rules.reach(&vault, &entry);
                    let stat = search_stat(&entry, reach);
                    let whole = NoteDoc {
                        id: &entry.id, path: &entry.path, title: &entry.title,
                        tags: &entry.tags, fields: &entry.fields, body: &text[offset..],
                        stat: Some(&stat),
                    };
                    let none = BTreeMap::new();
                    index.replace_note(&match reach < Reach::Words {
                        true => NoteDoc { tags: &[], fields: &none, body: "", ..whole },
                        false => whole,
                    }).map(|_| ())
                }
                SearchChange::Remove(id) => index.remove_note(&id),
            };
            if result.is_err() {
                tracing::warn!(vault = %vault.id, "notes: search index update failed");
            }
            result.is_ok()
        };
        if cold {
            for (ordinal, entry) in entries.iter().enumerate() {
                let stat = search_stat(entry, rules.reach(&vault, entry));
                if stats.get(&entry.id) != Some(&stat) && !nothing.contains(&entry.id) {
                    if let Some(text) = read_bounded(&vault.root, &entry.path) {
                        failed |= !apply(SearchChange::Replace(Box::new(entry.clone()), text));
                    } else {
                        failed = true;
                        tracing::warn!(vault = %vault.id, note = %entry.id, "notes: search source read failed");
                    }
                }
                if ordinal % 32 == 0 {
                    progress.send_modify(|vm| vm.indexed = u32::try_from(ordinal + 1).unwrap_or(u32::MAX));
                }
            }
        }
        for change in changes.unwrap_or_default() { failed |= !apply(change); }
        if cold {
            let ids = entries.into_iter().map(|entry| entry.id).filter(|id| !nothing.contains(id)).collect();
            if index.retain_notes(&ids).is_err() {
                failed = true;
                tracing::warn!(vault = %vault.id, "notes: search index pruning failed");
            }
        }
        // After the notes themselves: an edit brings its passages anew.
        if index.leave_meaning_out(&silent.iter().map(String::as_str).collect()).is_err() {
            failed = true;
            tracing::warn!(vault = %vault.id, "notes: what the drive leaves out could not be taken away");
        }
        progress.send_modify(|vm| {
            if !failed && !lexical_refused && vm.phase == "refused" { return; }
            vm.phase = if failed { "refused" } else { "words" }.to_owned();
            vm.sentence = if failed { "Search index update failed — rebuild the index.".to_owned() } else { String::new() };
        });
        publish_search_stats(index, &progress);
        !failed
    }).await.unwrap_or(false)
}

/// Notes meaning backfill is disabled: immediately settle into the clean
/// words-only posture without reading provider settings or credentials, calling
/// any embedding provider, or scheduling retry loops.
fn embed_tick(progress: &watch::Sender<NoteSearchStateVm>, backfill: &mut EmbeddingBackfill) {
    if backfill.no_model_configured || backfill.lexical_refused {
        return;
    }
    backfill.no_model_configured = true;
    progress.send_modify(|vm| {
        if vm.phase == "refused" {
            return;
        }
        vm.phase = "words".to_owned();
        vm.embedded = 0;
        vm.embeddable = 0;
        vm.model.clear();
        vm.sentence.clear();
    });
}

/// Everything the single mutator owns.
#[derive(Default)]
struct ReconcilerState {
    builder: IndexBuilder,
    /// What each file alone says, keyed by vault-relative path: what the cache
    /// keeps, and what the map's words are laid over.
    filed: HashMap<String, (IndexEntry, Filed)>,
    /// The entry set as this task last built it, keyed by vault-relative path.
    /// The task's own mirror, so an incremental apply can diff against the
    /// previous version of the one note that changed.
    entries: HashMap<String, IndexEntry>,
    /// Which notes emit each link token, so `is:orphan` is a fact rather than a
    /// guess. Maintained incrementally: only the tokens the changed note gained
    /// or lost are touched.
    inbound: HashMap<String, HashSet<String>>,
    /// Which recording session contributed which canonical tags, as this task
    /// last heard it (Story 42.5). The recording producer's mirror of `entries`,
    /// and kept for the same reason: a rescan rebuilds the builder from scratch,
    /// and the recording postings have to be put back — they are not a fact
    /// about this vault's files and a vault walk cannot rediscover them.
    ///
    /// Reseeded from `archive.db` by [`cold_start`], so this is a cache of a
    /// derivation and never a second truth.
    recording_tags: BTreeMap<String, Vec<String>>,
}

/// Load the cache, walk the vault, parse whatever the cache could not vouch for,
/// and lay it out. How many notes were seen.
async fn read_vault(
    vault: &Vault,
    state: &mut ReconcilerState,
    progress: &watch::Sender<NoteIndexProgressVm>,
) -> u32 {
    let (cached, mut kept) = load_cache(vault);
    let inodes: HashMap<u64, IndexEntry> = cached
        .iter()
        .filter(|entry| entry.ino != 0)
        .map(|entry| (entry.ino, entry.clone()))
        .collect();
    let seen = {
        let vault = vault.clone();
        // The walk is `read_dir` plus one `lstat` per entry — blocking IO, so it
        // belongs on the blocking pool and not on a runtime worker.
        match tokio::task::spawn_blocking(move || {
            let mut walker = DiskWalk {
                root: vault.root.clone(),
            };
            walk(&mut walker, vault.excludes.as_ref())
        })
        .await
        {
            Ok(seen) => seen,
            Err(error) => {
                tracing::warn!(%error, "notes: the vault walk failed; leaving the index empty");
                Vec::new()
            }
        }
    };

    let total = u32::try_from(seen.len()).unwrap_or(u32::MAX);
    let plan = plan_scan(cached, seen);
    let adopted = u32::try_from(plan.adopt.len()).unwrap_or(u32::MAX);
    let _ = progress.send(NoteIndexProgressVm {
        vault_id: vault.id.clone(),
        scanned: adopted,
        total_estimate: total,
        phase: PHASE_PARSING.to_owned(),
    });

    let parsed = read_and_parse(vault, plan.parse, progress, total, adopted).await;
    for (entry, filed) in &parsed {
        // Changed, or moved, while keeper was not looking.
        if let Some(before) = kept.get(&entry.path) {
            crate::notes_nodes::read_anew(vault, &entry.path, before, filed);
            continue;
        }
        let was = inodes.get(&entry.ino);
        let was = was.and_then(|was| Some((was, kept.get(&was.path)?)));
        let was = was.filter(|(was, _)| !vault.join(&was.path).exists());
        if let Some((from, _)) = was.filter(|was| same_file(*was, (entry, filed))) {
            crate::notes_nodes::renamed(vault, &from.path, &entry.path);
        }
    }
    crate::notes_nodes::keep_due(vault);
    let adopt = plan
        .adopt
        .into_iter()
        .map(|entry| (kept.remove(&entry.path).unwrap_or_default(), entry))
        .map(|(filed, entry)| (entry, filed));
    state.filed = adopt
        .chain(parsed)
        .map(|(entry, filed)| (entry.path.clone(), (entry, filed)))
        .collect();
    crate::notes_nodes::take_stirred(vault);
    state.entries = state
        .filed
        .iter()
        .map(|(rel, (entry, filed))| (rel.clone(), laid(vault, entry, filed)))
        .collect();
    state.inbound = build_inbound(&state.entries);
    apply_orphan_flags(state);
    // The cold build seeds the builder from the whole entry set once, after the
    // orphan pass, so nothing needs re-projecting individually here.
    state.builder = IndexBuilder::from_entries(state.entries.values().cloned().collect());
    total
}

/// [`read_vault`], with the recordings' tags beside the notes', and publish.
async fn cold_start(
    app: &AppHandle,
    vault: &Vault,
    state: &mut ReconcilerState,
    index: &watch::Sender<Arc<IndexSnapshot>>,
    progress: &watch::Sender<NoteIndexProgressVm>,
) {
    let total = read_vault(vault, state, progress).await;
    // Story 42.5: the fresh builder has no recording postings, and a vault walk
    // cannot find any — recordings are not files in this vault. Reseed them from
    // `archive.db`, which is itself derived from the manifests, so a cold start
    // and a live report produce the same tag counts.
    state.recording_tags = recording_tag_seed(app).await;
    for (session_id, tags) in &state.recording_tags {
        state
            .builder
            .apply_recording_tags(RecordingTagDelta::Upsert {
                session_id: session_id.clone(),
                tags: tags.clone(),
            });
    }

    let snapshot = state.builder.snapshot();
    let _ = progress.send(NoteIndexProgressVm {
        vault_id: vault.id.clone(),
        scanned: u32::try_from(snapshot.len()).unwrap_or(u32::MAX),
        total_estimate: total,
        phase: PHASE_READY.to_owned(),
    });
    let _ = index.send(snapshot);
    write_cache(vault, state);
}

/// Every indexed recording session's canonical tags, for [`cold_start`] (Story
/// 42.5, FR-143).
///
/// Read-only, off the runtime, and quiet about every way it can come back empty:
/// no data dir, a machine that has never recorded (no `archive.db` at all), a
/// database that will not open. None of those is a notes failure, and a tag tree
/// that shows only note tags is a smaller wrong answer than a vault that refuses
/// to index.
async fn recording_tag_seed(app: &AppHandle) -> BTreeMap<String, Vec<String>> {
    let Ok(data_dir) = app.state::<crate::ipc::AppState>().platform.data_dir() else {
        return BTreeMap::new();
    };
    let read = tokio::task::spawn_blocking(move || {
        if !keeper_core::archive::db::db_path(&data_dir).exists() {
            return BTreeMap::new();
        }
        let Ok(conn) = keeper_core::archive::db::open_readonly_archive_db(&data_dir) else {
            return BTreeMap::new();
        };
        match keeper_recordings::archive_recordings::recordings::indexed_tags(&conn) {
            Ok(rows) => rows.into_iter().collect(),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "notes: could not read the recording tags; the tag tree shows note tags only"
                );
                BTreeMap::new()
            }
        }
    })
    .await;
    read.unwrap_or_default()
}

/// Re-read a coalesced batch of paths and publish the result.
///
/// One `lstat` per path in the window — the whole of NFR-28's steady-state cost.
/// A path whose `(size, mtime_ns, ino)` still matches the index is dropped
/// before anything is read.
async fn apply_batch(
    vault: &Vault,
    state: &mut ReconcilerState,
    batch: &[String],
    index: &watch::Sender<Arc<IndexSnapshot>>,
) -> Vec<SearchChange> {
    if batch.is_empty() {
        return Vec::new();
    }
    let now = now_ms();
    let spaces_prefix = vault.spaces_prefix();
    let mut changed = false;
    let mut changes = Vec::new();
    // Files that left a place, which one new elsewhere may be.
    let left: Vec<(IndexEntry, Filed)> = batch
        .iter()
        .filter(|rel| !vault.join(rel).exists())
        .filter_map(|rel| state.filed.get(rel).cloned())
        .collect();
    for rel in batch {
        // Attachments and other vault files are not notes. They still sync; they
        // are simply not index entries.
        if !rel.ends_with(".md") {
            continue;
        }
        let absolute = vault.join(rel);
        // `symlink_metadata`: a symlink is followed by nothing here, so a link
        // pointing out of the vault is a link and never a door.
        match std::fs::symlink_metadata(&absolute) {
            Ok(meta) if meta.is_file() => {
                let stat = file_stat(&meta);
                if state
                    .entries
                    .get(rel)
                    .is_some_and(|entry| cache_hit(entry, &stat))
                {
                    continue;
                }
                let Some(text) = read_bounded(&vault.root, rel) else {
                    continue;
                };
                let (own, filed) = parse_filed(rel, &stat, &text, now, &spaces_prefix);
                match state.filed.get(rel) {
                    Some((_, before)) => {
                        crate::notes_nodes::read_anew(vault, rel, before, &filed);
                    }
                    None => followed(vault, state, &left, &own, &filed),
                }
                let entry = laid(vault, &own, &filed);
                state.filed.insert(rel.clone(), (own, filed));
                if let Some(old) = state.entries.get(rel).filter(|old| old.id != entry.id) {
                    changes.push(SearchChange::Remove(old.id.clone()));
                }
                changes.push(SearchChange::Replace(Box::new(entry.clone()), text));
                upsert(state, entry);
                changed = true;
            }
            // Gone, or replaced by something that is not a regular file.
            _ => {
                if let Some(entry) = state.entries.get(rel) {
                    changes.push(SearchChange::Remove(entry.id.clone()));
                }
                changed |= remove(state, rel);
            }
        }
    }
    if !changed {
        return changes;
    }
    crate::notes_nodes::keep_due(vault);
    let moved = apply_orphan_flags(state);
    reapply(state, &moved);
    let _ = index.send(state.builder.snapshot());
    write_cache(vault, state);
    changes
}

/// The entry of a file with what the map says of it laid over.
fn laid(vault: &Vault, entry: &IndexEntry, filed: &Filed) -> IndexEntry {
    match crate::notes_nodes::facts(vault, &entry.path) {
        Some(facts) => entry.under(filed, &facts),
        None => entry.under(filed, &FileFacts::default()),
    }
}

/// Whether the file `now` is the one `was` told of, moved: the same inode with
/// the same bytes in it. An inode alone is given to the next file made.
fn same_file(was: (&IndexEntry, &Filed), now: (&IndexEntry, &Filed)) -> bool {
    now.0.ino != 0 && was.0.ino == now.0.ino && now.0.size > 0 && was.1.content == now.1.content
}

/// A file new at its path may be one that lay elsewhere: what is known of it
/// goes with it, so the note stays the one it was.
fn followed(
    vault: &Vault,
    state: &ReconcilerState,
    left: &[(IndexEntry, Filed)],
    own: &IndexEntry,
    filed: &Filed,
) {
    let from = state.filed.values().chain(left).find(|(was, held)| {
        same_file((was, held), (own, filed)) && !vault.join(&was.path).exists()
    });
    if let Some((from, _)) = from {
        crate::notes_nodes::renamed(vault, &from.path, &own.path);
    }
}

/// Lay every entry out by what is known of the nodes now, and look again at each
/// file the drive has another version of than the one read here.
async fn lay_again(
    vault: &Vault,
    state: &mut ReconcilerState,
    index: &watch::Sender<Arc<IndexSnapshot>>,
) -> Vec<SearchChange> {
    let other: Vec<String> = crate::notes_nodes::in_drive(vault)
        .into_iter()
        .filter(|(rel, content)| match state.filed.get(rel) {
            Some((_, filed)) => Some(&filed.content) != content.as_ref(),
            None => {
                !is_internal(rel)
                    && !vault.excludes.is_excluded(Path::new(rel))
                    && vault.join(rel).exists()
            }
        })
        .map(|(rel, _)| rel)
        .collect();
    let mut changes = apply_batch(vault, state, &other, index).await;
    let mut moved = false;
    let rels: Vec<String> = state.filed.keys().cloned().collect();
    for rel in rels {
        let Some((own, filed)) = state.filed.get(&rel) else {
            continue;
        };
        let mut entry = laid(vault, own, filed);
        let Some(was) = state.entries.get(&rel) else {
            continue;
        };
        // The one flag that is the whole index's to say.
        if was.has_flag("orphan") {
            entry.flags.push("orphan".to_owned());
        }
        if *was == entry {
            continue;
        }
        let same = was.id == entry.id
            && search_stat(was, Reach::Words) == search_stat(&entry, Reach::Words);
        if was.id != entry.id {
            changes.push(SearchChange::Remove(was.id.clone()));
        }
        if !same {
            if let Some(text) = read_bounded(&vault.root, &rel) {
                changes.push(SearchChange::Replace(Box::new(entry.clone()), text));
            }
        }
        upsert(state, entry);
        moved = true;
    }
    if moved {
        let moved = apply_orphan_flags(state);
        reapply(state, &moved);
        let _ = index.send(state.builder.snapshot());
    }
    changes
}

/// Absorb one changed note, keeping the inbound-link map true.
fn upsert(state: &mut ReconcilerState, entry: IndexEntry) {
    if let Some(previous) = state.entries.get(&entry.path) {
        retract_links(&mut state.inbound, previous);
    }
    record_links(&mut state.inbound, &entry);
    state
        .builder
        .apply(NoteDelta::Upsert(Box::new(entry.clone())));
    state.entries.insert(entry.path.clone(), entry);
}

/// Absorb a removal, reporting whether anything was actually there.
fn remove(state: &mut ReconcilerState, rel: &str) -> bool {
    state.filed.remove(rel);
    let Some(previous) = state.entries.remove(rel) else {
        return false;
    };
    retract_links(&mut state.inbound, &previous);
    state.builder.apply(NoteDelta::Remove {
        path: rel.to_owned(),
    });
    true
}

// ---------------------------------------------------------------------------
// The walk
// ---------------------------------------------------------------------------

/// The three numbers that decide whether a cached parse is still true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub size: u64,
    pub mtime_ns: i128,
    pub ino: u64,
}

/// One entry the walk saw.
#[derive(Debug, Clone)]
struct WalkEntry {
    name: String,
    is_dir: bool,
    /// A regular file, by `lstat`: a link, a fifo or a device is not a note
    /// (C-M1), as [`apply_batch`] already decides for one path.
    is_file: bool,
    stat: FileStat,
}

/// A note the walk found, with the `lstat` it already paid for.
#[derive(Debug, Clone)]
struct Seen {
    rel: String,
    stat: FileStat,
}

/// The directory listing the walk needs, and nothing else.
///
/// A trait rather than a direct `read_dir` because the FR-121 promise about
/// `.obsidian/` is a **negative** — a syscall that never happened — and a
/// negative cannot be asserted against a real filesystem. The test implements
/// this with a map and records every directory the walk asked for.
trait VaultWalk {
    /// List `rel` (`""` is the vault root).
    fn list(&mut self, rel: &str) -> std::io::Result<Vec<WalkEntry>>;
}

/// The real filesystem.
struct DiskWalk {
    root: PathBuf,
}

impl VaultWalk for DiskWalk {
    fn list(&mut self, rel: &str) -> std::io::Result<Vec<WalkEntry>> {
        let dir = if rel.is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel)
        };
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            // `DirEntry::metadata` does not follow a symlink, which is what
            // keeps a link out of the vault from being walked as a directory.
            let meta = entry.metadata()?;
            out.push(WalkEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: meta.is_dir(),
                is_file: meta.is_file(),
                stat: file_stat(&meta),
            });
        }
        Ok(out)
    }
}

/// Walk the vault, returning every markdown note with its `lstat`.
///
/// `.obsidian/` is skipped **by name, before descent** — the directory is never
/// listed, so nothing inside it is opened or stat'd. So are `.keeper/` and
/// `.git/`. Everything else goes through keeper's own [`ExcludeSet`], so an
/// exclusion rule means the same thing to notes as it does to sync.
///
/// `.keeper/` stays skipped even though AD-100 made the `*.toml` in it sync:
/// the tier-0 carve-out is about what reaches a *commit*, and a folder's
/// configuration is no more a note than the index cache beside it is. The
/// refusal is by name rather than through the [`ExcludeSet`] precisely so this
/// walk does not have to care which of the two answers tier 0 gives.
fn walk(fs: &mut dyn VaultWalk, excludes: &ExcludeSet) -> Vec<Seen> {
    let mut out = Vec::new();
    let mut queue = vec![String::new()];
    while let Some(dir) = queue.pop() {
        let entries = match fs.list(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                // An unreadable directory is one the user cannot read either;
                // the rest of the vault still indexes.
                tracing::debug!(dir, %error, "notes: could not list a vault directory");
                continue;
            }
        };
        for entry in entries {
            // Refused on the NAME, before the path is even built.
            if entry.is_dir && is_refused_dir(&entry.name) {
                continue;
            }
            let rel = if dir.is_empty() {
                entry.name.clone()
            } else {
                format!("{dir}/{}", entry.name)
            };
            if excludes.is_excluded(Path::new(&rel)) {
                continue;
            }
            if entry.is_dir {
                queue.push(rel);
            } else if entry.is_file && rel.ends_with(".md") {
                out.push(Seen {
                    rel,
                    stat: entry.stat,
                });
            }
        }
    }
    out
}

/// Directory names the walk never descends into.
fn is_refused_dir(name: &str) -> bool {
    name == OBSIDIAN_DIR || name == KEEPER_DIR || name == ".git"
}

/// The stat fields, from a `Metadata` the caller already paid for.
#[cfg(unix)]
fn file_stat(meta: &std::fs::Metadata) -> FileStat {
    use std::os::unix::fs::MetadataExt as _;
    FileStat {
        size: meta.len(),
        // Nanosecond resolution matters: a one-second mtime cannot tell a note
        // edited twice in the same second from one edited once.
        mtime_ns: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
        ino: meta.ino(),
    }
}

/// No inode on this platform, so revalidation rests on size + mtime alone. That
/// is weaker, and the honest consequence is a slightly higher chance of adopting
/// a stale parse — never of losing a note, because the cache is advisory (AD-57).
#[cfg(not(unix))]
fn file_stat(meta: &std::fs::Metadata) -> FileStat {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|when| when.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| i128::from(since.as_nanos()));
    FileStat {
        size: meta.len(),
        mtime_ns,
        ino: 0,
    }
}

// ---------------------------------------------------------------------------
// The advisory cache
// ---------------------------------------------------------------------------

/// Read `<vault>/.keeper/index.json`, or an empty set to cold-scan: the entries,
/// and what is kept of each file beside its own.
fn load_cache(vault: &Vault) -> (Vec<IndexEntry>, BTreeMap<String, Filed>) {
    let path = vault.keeper_dir().join("index.json");
    let Ok(bytes) = std::fs::read(&path) else {
        // Absent or unreadable — the ordinary first-run case, and a read-only
        // mount. Not an error; just a slower start.
        return Default::default();
    };
    let cache = adopt_cache(&bytes, &vault.id, &vault.spaces_prefix());
    let cache = cache.map(|cache| (cache.entries, cache.files));
    cache.unwrap_or_else(|| {
        tracing::info!(
            vault = %vault.id,
            "notes: index cache discarded; rescanning (deleting .keeper/index.json is a \
             supported repair — never the directory, which now holds the folder's own \
             keeper.toml as well as the trash)"
        );
        Default::default()
    })
}

/// The pure half of the cache load: bytes in, entries or `None` out.
///
/// A bad schema, a mismatched `vault_id` (a cache copied to another machine), a
/// truncated file and a wrong-shaped document all take **exactly one branch** —
/// discard and rescan. Never an error, never a user-visible failure (AD-57).
fn adopt_cache(bytes: &[u8], vault_id: &str, spaces_prefix: &str) -> Option<IndexCache> {
    IndexCache::adopt(bytes, vault_id, spaces_prefix)
}

/// Whether a cached entry still describes the file the walk just stat'd.
fn cache_hit(entry: &IndexEntry, stat: &FileStat) -> bool {
    entry.size == stat.size && entry.mtime_ns == stat.mtime_ns && entry.ino == stat.ino
}

/// What a cache load owes the scan.
#[derive(Debug, Default)]
struct ScanPlan {
    /// Cached parses the `lstat` vouched for.
    adopt: Vec<IndexEntry>,
    /// Notes that must be read: new, or changed since the cache was written.
    parse: Vec<Seen>,
}

/// Split what the walk saw against what the cache claims. Pure, so the
/// adopt / re-parse / drop rule is asserted without a vault.
///
/// A file present on disk and absent from the cache is parsed; a cache entry
/// whose file is gone is dropped; a matching `(size, mtime_ns, ino)` adopts the
/// cached parse and a mismatch re-parses that one note.
fn plan_scan(cached: Vec<IndexEntry>, seen: Vec<Seen>) -> ScanPlan {
    let mut by_path: HashMap<String, IndexEntry> = cached
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    let mut plan = ScanPlan::default();
    for note in seen {
        match by_path.remove(&note.rel) {
            Some(entry) if cache_hit(&entry, &note.stat) => plan.adopt.push(entry),
            _ => plan.parse.push(note),
        }
    }
    // Whatever is left in `by_path` describes a file that is no longer there, so
    // it is simply not carried forward.
    plan
}

/// Write the cache, best-effort.
///
/// A failure is a `warn` and never a surfaced error: a vault on a read-only
/// mount must still work, just slower to start.
fn write_cache(vault: &Vault, state: &ReconcilerState) {
    let dir = vault.keeper_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        tracing::warn!(%error, "notes: could not create .keeper/; no warm start for this vault");
        return;
    }
    let cache = IndexCache {
        schema: INDEX_SCHEMA,
        vault_id: vault.id.clone(),
        spaces_prefix: vault.spaces_prefix(),
        built_ms: now_ms(),
        entries: state.filed.values().map(|(own, _)| own.clone()).collect(),
        files: state
            .filed
            .iter()
            .map(|(rel, (_, filed))| (rel.clone(), filed.clone()))
            .collect(),
    };
    let Ok(bytes) = serde_json::to_vec(&cache) else {
        tracing::warn!("notes: could not serialise the index cache");
        return;
    };
    if let Err(error) = atomic_write(&dir.join("index.json"), &bytes) {
        tracing::warn!(%error, "notes: could not write the index cache");
    }
}

// ---------------------------------------------------------------------------
// Reading and parsing
// ---------------------------------------------------------------------------

/// Read and parse `to_parse` on the blocking pool, bounded.
///
/// Bounded because an unbounded fan-out over 10 000 files exhausts file
/// descriptors and thrashes the page cache; the lane count is
/// `min(8, available_parallelism())`, so at most that many reads are ever in
/// flight (NFR-28).
async fn read_and_parse(
    vault: &Vault,
    to_parse: Vec<Seen>,
    progress: &watch::Sender<NoteIndexProgressVm>,
    total: u32,
    already: u32,
) -> Vec<(IndexEntry, Filed)> {
    if to_parse.is_empty() {
        return Vec::new();
    }
    let lanes = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8);
    let per_lane = to_parse.len().div_ceil(lanes);
    let now = now_ms();
    let mut set = tokio::task::JoinSet::new();
    for chunk in to_parse.chunks(per_lane) {
        let chunk: Vec<Seen> = chunk.to_vec();
        let root = vault.root.clone();
        let spaces_prefix = vault.spaces_prefix();
        set.spawn_blocking(move || {
            let mut out = Vec::with_capacity(chunk.len());
            for note in chunk {
                let Some(text) = read_bounded(&root, &note.rel) else {
                    continue;
                };
                out.push(parse_filed(
                    &note.rel,
                    &note.stat,
                    &text,
                    now,
                    &spaces_prefix,
                ));
            }
            out
        });
    }
    let mut entries = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(chunk) => entries.extend(chunk),
            Err(error) => {
                tracing::warn!(%error, "notes: a parse lane failed; its notes are absent");
            }
        }
        let _ = progress.send(NoteIndexProgressVm {
            vault_id: vault.id.clone(),
            scanned: already.saturating_add(u32::try_from(entries.len()).unwrap_or(u32::MAX)),
            total_estimate: total,
            phase: PHASE_PARSING.to_owned(),
        });
    }
    entries
}

/// Read a note, truncated at [`MAX_INDEXED_BODY`].
///
/// Lossy UTF-8 rather than a refusal: a note with one bad byte is still the
/// user's note, and refusing to index it would violate the spirit of NFR-30.
/// Read from its folder as opened from the vault's root, never through a link
/// at the note and never a fifo or device (C-M1): what the index and a
/// program's query see is what is in the vault.
fn read_bounded(root: &Path, rel: &str) -> Option<String> {
    let limit = u64::try_from(MAX_INDEXED_BODY).unwrap_or(u64::MAX);
    let bytes = keeper_core_adapter::vault_fs::read_up_to(root, rel, limit).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Index a note keeper has just written, without waiting for the reconciler
/// (Story 44.6).
///
/// The create path has to answer one question about the file it is writing —
/// will the space it was created in list it? — and the reconciler will not have
/// seen the file yet: it coalesces, so a write and the index knowing about it
/// are separated by up to one coalescing window.
///
/// It goes through [`parse_note`], the reconciler's own parser, rather than
/// through a second reading of the same bytes. That is the whole point: the
/// answer given at creation time is produced by the rule that will produce the
/// answer a second later, so "keeper said it would appear here and it did not"
/// is unrepresentable.
///
/// The revalidation triple is synthesised — the file is on disk but has not
/// been `lstat`ed, and this entry is never cached — so `size` is the text's own
/// length and `ino` is zero. Nothing downstream of this call reads either; the
/// timestamps a query compares against come from the frontmatter keeper just
/// wrote.
pub fn index_written(rel: &str, text: &str, spaces_prefix: &str) -> IndexEntry {
    let now = now_ms();
    let stat = FileStat {
        size: u64::try_from(text.len()).unwrap_or(u64::MAX),
        mtime_ns: i128::from(now) * 1_000_000,
        ino: 0,
    };
    parse_note(rel, &stat, text, now, spaces_prefix)
}

/// [`parse_note`], with what is kept of the file beside its entry.
fn parse_filed(
    rel: &str,
    stat: &FileStat,
    text: &str,
    now_ms: i64,
    spaces_prefix: &str,
) -> (IndexEntry, Filed) {
    let entry = parse_note(rel, stat, text, now_ms, spaces_prefix);
    (entry, filed(text))
}

/// What is kept of a file that holds `text`.
pub(crate) fn filed(text: &str) -> Filed {
    let (block, body) = keeper_notes::live_editor::split_note(text);
    Filed {
        content: crate::notes_nodes::content_of(text.as_bytes()),
        inline_tags: tags::inline_tags(body),
        block: block.to_owned(),
    }
}

/// Turn bytes into an [`IndexEntry`] through the pure core. No IO here.
fn parse_note(
    rel: &str,
    stat: &FileStat,
    text: &str,
    now_ms: i64,
    spaces_prefix: &str,
) -> IndexEntry {
    let (fm, body_offset) = Frontmatter::parse(text);
    let body = text.get(body_offset..).unwrap_or("");
    let mut flags: Vec<String> = Vec::new();

    // A note whose frontmatter keeper cannot parse is indexed, not skipped: the
    // note is the user's and the index is ours (AD-55). Its body stays
    // searchable and the properties panel shows the located complaint.
    if fm.unparsed().is_some() {
        flags.push("unparsed".to_owned());
    }
    if fm.as_bool("pinned").unwrap_or(false) {
        flags.push("pinned".to_owned());
    }
    if fm.as_bool("archived").unwrap_or(false) {
        flags.push("archived".to_owned());
    }
    if conflict_origin(rel).is_some() {
        flags.push("conflict".to_owned());
    }
    // **A template is a note tagged `template`** (AD-82, Story 44.7). This used
    // to be `rel.starts_with("templates/")` — a directory keeper owns, which is
    // the exact thing AD-82 rejects, and the reason the tag had never mattered
    // to anything. The predicate now lives in `keeper-core` beside the code that
    // strips the marker on copy, so "what is a template" has one answer.
    //
    // The folder still counts, and that is compatibility rather than a second
    // rule: a vault seeded by an earlier build has untagged notes under
    // `templates/` that the template list has always shown, and silently
    // un-templating them on upgrade would be keeper taking a feature away from
    // a file it did not change. A tagged template anywhere else now counts too,
    // which is the half AD-82 was actually asking for.
    if templates::is_template(&fm) || rel.starts_with(&format!("{}/", templates::TEMPLATES_DIR)) {
        flags.push("template".to_owned());
    }
    // The folder decides, EXCEPT for the two files OKF reserves. `index.md` is
    // generated from the documents around it and `log.md` is a hand-kept
    // ledger; neither carries frontmatter, so neither can carry a query. Left
    // in, a generated listing under `spaces/` becomes a space that selects
    // nothing and says its query cannot be read — which is what the vault that
    // prompted this was showing. That is not a broken space; it is not a space.
    if rel.starts_with(spaces_prefix) && !keeper_notes::is_okf_reserved(rel) {
        flags.push("space".to_owned());
        if let Some(FieldValue::Map(pairs)) = fm.get("keeper") {
            if pairs.iter().any(|(key, value)| {
                key == "ttl_hours" && keeper_notes::lifetime::read_ttl_hours(value).is_ok()
            }) {
                flags.push("temporary".to_owned());
            }
        }
    }
    if keeper_notes::is_okf_reserved(rel) {
        flags.push("generated".to_owned());
    }
    if rel.starts_with("journal/") {
        flags.push("journal".to_owned());
    }
    if is_capture(&fm) {
        flags.push("capture".to_owned());
    }
    // A note keeper wrote about a recording (Story 42.4). Read through the
    // composer's own predicate rather than the key, so the surface that lists
    // these notes and the code that writes them can never disagree about what
    // one is — and note that the test is frontmatter, never the folder a stub
    // happens to sit in: a stub can be filed anywhere and stays one.
    if recording_note::is_recording_note(&fm) {
        flags.push("recording".to_owned());
    }
    if usize::try_from(stat.size).unwrap_or(usize::MAX) > MAX_INDEXED_BODY {
        flags.push("oversize".to_owned());
    }

    // A note that already carries a non-ULID `id` keeps it — keeper does not
    // rewrite frontmatter it did not author (FR-121) — and is indexed under a
    // path-derived identity instead, flagged so the UI can say that its pins and
    // unread marks will not survive a rename.
    let id = match fm.as_string("id") {
        Some(id) if naming::is_ulid(id) => id.to_owned(),
        _ => {
            flags.push("unstable_identity".to_owned());
            format!("path:{rel}")
        }
    };

    let mut fields = BTreeMap::new();
    for key in fm.keys() {
        if let Some(value) = fm.get(key) {
            fields.insert(key.to_owned(), value.index_string());
        }
    }
    let created_ms = fields
        .get("created")
        .and_then(|raw| parse_timestamp_ms(raw))
        .unwrap_or_else(|| mtime_ms(stat, now_ms));
    let updated_ms = fields
        .get("updated")
        .and_then(|raw| parse_timestamp_ms(raw))
        .unwrap_or_else(|| mtime_ms(stat, now_ms));

    // One pass. This used to call `links::extract(body)` twice — once for the
    // targets and once for the attributes — which parses every link in every
    // note of the vault a second time for a projection of the same result.
    let parsed = links::extract(body);
    let tags = tags::note_tags(&fm, body);
    if tags.iter().any(|tag| tags::is_private(tag)) {
        flags.push("private".to_owned());
    }
    let title = note_title(&fm, body, rel);
    let preview = keeper_notes::snippet::prose_after_title(
        body,
        &title,
        SNIPPET_CHARS,
        keeper_notes::media_block::OwnRecording::of(&fm),
    );

    IndexEntry {
        id,
        path: rel.to_owned(),
        title,
        size: stat.size,
        mtime_ns: stat.mtime_ns,
        ino: stat.ino,
        created_ms,
        updated_ms,
        tags,
        fields,
        links: parsed.iter().map(|link| link.target.clone()).collect(),
        // Every predicate the author wrote on a link, per target, keyed the way
        // both link panels look it up — and computed in `keeper-core`, never
        // here.
        //
        // The shell deliberately holds no token rules at all. This map used to
        // be folded inline against the RAW target the author typed while the
        // readers looked it up through `link_key`, so an attribute written on
        // `[x](B.md)` — or on any title carrying a capital letter — matched
        // nothing in either direction and the whole feature rendered blank. One
        // half of it never met the other. With the producer and its two
        // consumers naming the key in one place, they cannot drift apart again,
        // and a new predicate spelling is understood everywhere the moment
        // `link_predicate_map` understands it.
        link_predicates: keeper_notes::index::link_predicate_map(&parsed),
        flags,
        snippet: preview,
        // Read once, here, so the list's comparator never re-parses a string
        // (Story 44.5). The raw text stays in `fields` so `field:order=…` — an
        // ordinary space predicate over the note's own frontmatter — keeps working.
        order: order::read_order(&fm),
    }
}

/// Whether a note was born in the capture panel — `keeper.capture: true`, the
/// reserved namespace's one-level nesting, so the inbox lens can find unfiled
/// thoughts.
fn is_capture(fm: &Frontmatter) -> bool {
    match fm.get("keeper") {
        Some(FieldValue::Map(pairs)) => pairs
            .iter()
            .any(|(key, value)| key == "capture" && matches!(value, FieldValue::Bool(true))),
        _ => false,
    }
}

/// A note's title, through the one rule in `keeper-core::notes::naming`.
///
/// The rule moved out of this file when the default-space seeder needed it on a
/// vault that has no index yet (Story 44.3). Two copies of a three-branch
/// fallback is the kind of drift nobody notices until a seeded space stands down
/// against a name only one of them can see.
fn note_title(fm: &Frontmatter, body: &str, rel: &str) -> String {
    naming::note_title(fm.as_string("title"), body, stem(rel))
}

/// The filename stem of a vault-relative path.
fn stem(rel: &str) -> &str {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.strip_suffix(".md").unwrap_or(name)
}

/// An RFC-3339 timestamp as epoch milliseconds, or a bare `YYYY-MM-DD` at local
/// midnight. `None` for anything else — a malformed date is not an error.
fn parse_timestamp_ms(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if let Ok(when) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(when.timestamp_millis());
    }
    let naive = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(0, 0, 0)?;
    Some(
        naive
            .and_local_timezone(chrono::Local)
            .earliest()
            .map_or_else(
                || naive.and_utc().timestamp_millis(),
                |local| local.timestamp_millis(),
            ),
    )
}

/// The file's mtime in milliseconds, falling back to `now` for a clock that
/// predates the epoch.
fn mtime_ms(stat: &FileStat, now_ms: i64) -> i64 {
    i64::try_from(stat.mtime_ns / 1_000_000)
        .ok()
        .filter(|ms| *ms > 0)
        .unwrap_or(now_ms)
}

/// Wall-clock milliseconds since the epoch, clamped rather than panicking.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Local wall clock as epoch milliseconds — what the query DSL's `today` and
/// `-14d` specs resolve against.
///
/// `keeper-core` owns no timezone database and no clock, so the offset is applied
/// here: pass raw UTC and a user in UTC+13 gets a space whose meaning changes at
/// 11:00.
pub fn local_now_ms() -> i64 {
    let offset_ms = i64::from(chrono::Local::now().offset().local_minus_utc()) * 1_000;
    now_ms().saturating_add(offset_ms)
}

// ---------------------------------------------------------------------------
// Orphans and the inbound-link map
// ---------------------------------------------------------------------------

/// Which notes emit each link token.
///
/// Tokens are normalised by the core's own `link_key`, so this map and
/// `IndexSnapshot::resolve_link` cannot disagree about what names a note — a
/// second folding rule here would be exactly the drift that makes `is:orphan`
/// and `backlink:` answer differently about the same pair.
fn build_inbound(entries: &HashMap<String, IndexEntry>) -> HashMap<String, HashSet<String>> {
    let mut inbound: HashMap<String, HashSet<String>> = HashMap::new();
    for entry in entries.values() {
        record_links(&mut inbound, entry);
    }
    inbound
}

/// Record that `entry` emits each of its outbound link tokens.
fn record_links(inbound: &mut HashMap<String, HashSet<String>>, entry: &IndexEntry) {
    for link in &entry.links {
        inbound
            .entry(link_key(link))
            .or_default()
            .insert(entry.path.clone());
    }
}

fn retract_links(inbound: &mut HashMap<String, HashSet<String>>, entry: &IndexEntry) {
    for link in &entry.links {
        let token = link_key(link);
        if let Some(sources) = inbound.get_mut(&token) {
            sources.remove(&entry.path);
            if sources.is_empty() {
                inbound.remove(&token);
            }
        }
    }
}

/// Set or clear the `orphan` flag across the entry set, returning the paths whose
/// flag actually moved.
///
/// `is:orphan` is a whole-index fact and `query::eval` sees one entry at a time,
/// so the flag is where the answer has to live. A note that links to itself is
/// still an orphan — a self-reference is not an inbound link from anywhere.
///
/// The changed paths are returned rather than applied here because the
/// `IndexBuilder` owns the posting lists: every entry this touches has to go back
/// through an `Upsert`, and only the ones that moved should pay for it.
fn apply_orphan_flags(state: &mut ReconcilerState) -> Vec<String> {
    let inbound = &state.inbound;
    let mut moved = Vec::new();
    for entry in state.entries.values_mut() {
        let linked = entry.link_keys().into_iter().any(|key| {
            inbound
                .get(&key)
                .is_some_and(|sources| sources.iter().any(|source| source != &entry.path))
        });
        let flagged = entry.flags.iter().any(|flag| flag == "orphan");
        if linked && flagged {
            entry.flags.retain(|flag| flag != "orphan");
            moved.push(entry.path.clone());
        } else if !linked && !flagged {
            entry.flags.push("orphan".to_owned());
            moved.push(entry.path.clone());
        }
    }
    moved
}

/// Re-project the named entries through the builder.
///
/// The builder owns the tag posting lists and the backlink map, so an entry
/// mutated in the mirror has to be handed back as an `Upsert` — editing a
/// snapshot around the builder would leave those indexes describing a vault that
/// no longer exists.
fn reapply(state: &mut ReconcilerState, paths: &[String]) {
    for path in paths {
        if let Some(entry) = state.entries.get(path).cloned() {
            state.builder.apply(NoteDelta::Upsert(Box::new(entry)));
        }
    }
}

// ---------------------------------------------------------------------------
// Reading and writing notes
// ---------------------------------------------------------------------------

/// Read a note's full text — uncapped, because the editor gets what is on disk.
pub fn read_note(vault: &Vault, rel: &str) -> Result<String, NotesError> {
    let path = contained(vault, rel)?;
    std::fs::read_to_string(&path).map_err(|error| NotesError::NotFound(format!("{rel}: {error}")))
}

/// The most a note read for a program on the local socket, or for a content
/// scan, takes from the disk.
pub const CONTAINED_READ_BYTES: u64 = 16 * 1024 * 1024;

/// Read a note's text for a program on the local socket or a content scan
/// (C-M1): from its folder as opened from the vault's root (a folder link
/// followed only inside the vault), never through a link at the note itself
/// and never a fifo or device, and refused above [`CONTAINED_READ_BYTES`].
/// The editor's [`read_note`] is a person opening their own file; this is a
/// read nobody watches.
pub fn read_note_contained(vault: &Vault, rel: &str) -> Result<String, NotesError> {
    contained(vault, rel)?;
    let bytes =
        keeper_core_adapter::vault_fs::read_up_to(&vault.root, rel, CONTAINED_READ_BYTES + 1)
            .map_err(|error| vault_fs_error(rel, error))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > CONTAINED_READ_BYTES {
        return Err(NotesError::Name(format!(
            "{rel}: larger than {CONTAINED_READ_BYTES} bytes; not read"
        )));
    }
    String::from_utf8(bytes).map_err(|_| NotesError::Name(format!("{rel}: not UTF-8")))
}

/// Read current bytes for a space mutation before the advisory index catches up.
pub fn read_space_entry(vault: &Vault, rel: &str) -> Result<IndexEntry, NotesError> {
    let path = contained(vault, rel)?;
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|error| NotesError::NotFound(format!("{rel}: {error}")))?;
    let source = read_note(vault, rel)?;
    Ok(parse_note(
        rel,
        &file_stat(&meta),
        &source,
        now_ms(),
        &vault.spaces_prefix(),
    ))
}

/// Write a note atomically.
///
/// Temp + rename in the same directory, under the `.keeper.<ulid>.tmp` name that
/// is already a tier-0 exclusion — so a torn temp file can never be staged, and
/// a `kill -9` between write and rename leaves no partial note in the vault
/// (NFR-30).
///
/// **Where the echo is suppressed.** The write is deliberately NOT hidden from
/// the sync watcher: hiding it would also hide it from the thing that commits
/// it, and the engine's own `EchoSuppressor` is reachable only from inside the
/// engine. So keeper's write does come back as a watcher event, the reconciler
/// re-reads the file (correct — the index must reflect it), and the echo is
/// stopped one layer up, in `notes_ipc`: a body subscription compares the disk
/// revision against the revision it last delivered or wrote, so an echo reaches
/// no editor as an external change. That comparison is strictly safer than
/// muting a path, because a real external write that lands inside the muting
/// window is not swallowed by it.
pub fn write_note(vault: &Vault, rel: &str, text: &str) -> Result<(), NotesError> {
    write_vault_file(vault, rel, text)?;
    touch(&vault.id, vec![rel.to_owned()]);
    mark_dirty(&vault.id);
    Ok(())
}

/// [`write_note`] of what the person wrote in keeper's own editor over
/// `before`, the note as it was read for it. On a drive that is noted down
/// first, so the note keeps the mark that its text is theirs when the drive
/// takes it (D-59, `keeper_files::editor`); a text from anywhere else, another
/// version's or a conflict's, goes through [`write_note`] and is not.
pub fn write_edited(vault: &Vault, rel: &str, before: &str, text: &str) -> Result<(), NotesError> {
    keeper_files::editor::wrote(
        &vault.local_path,
        &crate::notes_files::drive_rel(vault, rel),
        before.as_bytes(),
        text.as_bytes(),
    );
    write_note(vault, rel, text)
}

/// [`write_note`] for a note that must be new: refused, nothing replaced,
/// when anything is at `rel` already, however close the race; and written
/// only where `rel` lands inside the vault once every link on the way is
/// followed (keeper-core-adapter's `vault_fs`, over keeper-paths' landing).
pub fn write_new_note(vault: &Vault, rel: &str, text: &str) -> Result<(), NotesError> {
    contained(vault, rel)?;
    {
        let _held = file_write(&vault.id, rel);
        keeper_core_adapter::vault_fs::create_new(&vault.root, rel, text.as_bytes())
            .map_err(|error| vault_fs_error(rel, error))?;
    }
    touch(&vault.id, vec![rel.to_owned()]);
    mark_dirty(&vault.id);
    Ok(())
}

/// A `vault_fs` refusal as the notes view's error.
pub(crate) fn vault_fs_error(
    rel: &str,
    error: keeper_core_adapter::notes::VaultError,
) -> NotesError {
    use keeper_core_adapter::notes::VaultError;
    match error {
        VaultError::NotFound => NotesError::NotFound(rel.to_owned()),
        VaultError::Unavailable(detail)
        | VaultError::StillFetching(detail)
        | VaultError::Refused(detail) => NotesError::Name(detail),
    }
}

/// [`write_note`], only over `expected`: `Ok(false)`, nothing written, when
/// the note on the disk is no longer exactly that text. The check and the
/// write are one step to every other write keeper makes through
/// [`write_vault_file`] or [`write_note`] ([`file_write`]), so a change
/// composed from `expected` never lands over another of those that came
/// after `expected` was read — whether an editor has the note open or not.
pub fn write_note_if(
    vault: &Vault,
    rel: &str,
    expected: &str,
    text: &str,
) -> Result<bool, NotesError> {
    {
        let _held = file_write(&vault.id, rel);
        if read_note(vault, rel)? != expected {
            return Ok(false);
        }
        #[cfg(test)]
        if let Some(meanwhile) = CHECKED.with(|hook| hook.borrow_mut().take()) {
            meanwhile();
        }
        write_held(vault, rel, text)?;
    }
    touch(&vault.id, vec![rel.to_owned()]);
    mark_dirty(&vault.id);
    Ok(true)
}

#[cfg(test)]
thread_local! {
    /// Run once, on this thread, between [`write_note_if`]'s check and its
    /// write: where a test puts a competing write, inside the window the
    /// note's write lock closes.
    pub(crate) static CHECKED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    /// Run once, on this thread, when [`file_write`] finds its lock held by
    /// another write and is about to wait for it: where a test sees that a
    /// competing write reached the lock and was stopped there.
    pub(crate) static WAITING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Write a vault file that is not a note, atomically.
///
/// [`write_note`] minus the two announcements, for keeper's own bookkeeping —
/// today the default-space ledger (Story 44.3). Telling the reconciler about a
/// `.json` would ask the index to re-read a path the walk never collects, and
/// marking the vault dirty for it would put a commit cadence behind a file the
/// user never touched.
pub fn write_vault_file(vault: &Vault, rel: &str, text: &str) -> Result<(), NotesError> {
    let _held = file_write(&vault.id, rel);
    write_held(vault, rel, text)
}

/// [`write_vault_file`], said done only once it is durable: every folder on
/// the way from the profile's root — the vault root and its configured
/// folders, made here or at registration, included — made and its entry
/// synced in its parent, one an earlier, failed write made included, the
/// bytes synced before the rename and the folder synced after it, so a
/// power cut after `Ok` never loses the write or the way to it. For a
/// caller that lets go of what it kept to finish the write once this
/// answers — the agents' promotion out.
pub fn write_vault_file_durable(vault: &Vault, rel: &str, text: &str) -> Result<(), NotesError> {
    let _held = file_write(&vault.id, rel);
    write_held_as(vault, rel, text, Durability::Durable)
}

/// [`write_vault_file`] for a caller holding [`file_write`].
fn write_held(vault: &Vault, rel: &str, text: &str) -> Result<(), NotesError> {
    write_held_as(vault, rel, text, Durability::Atomic)
}

fn write_held_as(
    vault: &Vault,
    rel: &str,
    text: &str,
    durability: Durability,
) -> Result<(), NotesError> {
    let path = contained(vault, rel)?;
    if let Some(parent) = path.parent() {
        let made = match durability {
            Durability::Atomic => std::fs::create_dir_all(parent),
            Durability::Durable => keeper_agent::sessions::exec::make_dirs_within(
                &vault.local_path,
                &vault.root,
                parent,
            ),
        };
        made.map_err(|error| NotesError::Name(format!("{rel}: {error}")))?;
    }
    write_atomic(&path, text.as_bytes(), durability)
        .map_err(|error| NotesError::Name(format!("{rel}: {error}")))?;
    Ok(())
}

/// How many locks keeper's own vault writes are spread over.
const FILE_WRITE_LOCKS: usize = 64;

/// One lock per stripe of (vault, path): every write of a vault file keeper
/// makes holds its path's, so [`write_note_if`]'s check and write are never
/// split by another of keeper's writes to that path. Striped rather than a
/// map, so nothing grows with the paths ever written; two paths sharing a
/// stripe only wait for each other.
static FILE_WRITES: [Mutex<()>; FILE_WRITE_LOCKS] = [const { Mutex::new(()) }; FILE_WRITE_LOCKS];

/// Hold the write lock of `rel` in the vault `vault_id`, recovering a
/// poisoned one: it guards no data, only the order of writes.
fn file_write(vault_id: &str, rel: &str) -> MutexGuard<'static, ()> {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (vault_id, rel).hash(&mut hasher);
    let stripe = usize::try_from(hasher.finish() % FILE_WRITE_LOCKS as u64).unwrap_or(0);
    let lock = &FILE_WRITES[stripe];
    #[cfg(test)]
    match lock.try_lock() {
        Ok(held) => return held,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => return poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            if let Some(waiting) = WAITING.with(|hook| hook.borrow_mut().take()) {
                waiting();
            }
        }
    }
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How far a write through a temp file goes before it is said done.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Durability {
    /// Whole or not at all to every reader.
    Atomic,
    /// And on the disk: the temp file's bytes and the folder's new entry
    /// synced.
    Durable,
}

/// Write `bytes` to `path` through a temp file in the same directory.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic(path, bytes, Durability::Atomic)
}

fn write_atomic(path: &Path, bytes: &[u8], durability: Durability) -> std::io::Result<()> {
    use std::io::Write as _;
    let dir = path.parent().unwrap_or(Path::new("."));
    let temp = dir.join(format!(".keeper.{}.tmp", crate::ids::new_ulid()));
    let written = std::fs::File::create(&temp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            if durability == Durability::Durable {
                file.sync_all()?;
            }
            Ok(())
        })
        .and_then(|()| std::fs::rename(&temp, path));
    if let Err(error) = written {
        // A failed write or rename must not leave the temp behind: it is
        // excluded from sync, but it is still litter in the user's vault.
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    // Windows commits a rename with the file; a folder cannot be opened to
    // sync there.
    if cfg!(unix) && durability == Durability::Durable {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Move a note into `<vault>/.keeper/trash/<ulid>/<original-path>` (NFR-30).
///
/// Never an `unlink`. The bytes stay recoverable locally *and* from history, and
/// the removal is what the next cadence tick stages — so the commit that deletes
/// the note is preceded by one that still holds it.
///
/// The note is moved as the entry it is, through its parent as it lands
/// inside the vault, into the vault's own `.keeper/trash` (no link on the
/// way), replacing nothing (keeper-core-adapter's `vault_fs`).
///
/// The grave is then rewritten onto a fresh inode so keeper-files write-back
/// does not treat a file moved into an excluded folder as still present (119.4).
pub fn trash_note(vault: &Vault, rel: &str) -> Result<PathBuf, NotesError> {
    contained(vault, rel)?;
    let grave = keeper_core_adapter::vault_fs::trash(&vault.root, rel, &crate::ids::new_ulid())
        .map_err(|error| {
            NotesError::Name(format!("trash {rel}: {}", vault_fs_error(rel, error)))
        })?;
    if let Err(error) = rekey_trashed_file(&grave) {
        tracing::warn!(
            path = %grave.display(),
            %error,
            "notes: could not give trashed note a fresh file identity; keeping moved grave"
        );
    }
    crate::notes_nodes::gone(vault, rel);
    touch(&vault.id, vec![rel.to_owned()]);
    mark_dirty(&vault.id);
    Ok(grave)
}

/// Give a trashed note's grave a fresh inode by copying it over itself. Only
/// a regular file is rewritten: a link is never followed.
fn rekey_trashed_file(grave: &Path) -> std::io::Result<()> {
    use std::io::Write as _;

    let meta = std::fs::symlink_metadata(grave)?;
    if !meta.file_type().is_file() {
        return Ok(());
    }
    let bytes = std::fs::read(grave)?;
    let meta = Some(meta);
    let mut temp_name = grave
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "grave path has no file name",
            )
        })?
        .to_os_string();
    temp_name.push(format!(".tmp-{}", crate::ids::new_ulid()));
    let temp = grave.with_file_name(temp_name);

    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let swapped = (|mut file: std::fs::File| -> std::io::Result<()> {
        file.write_all(&bytes)?;
        if let Some(meta) = meta {
            if let Ok(modified) = meta.modified() {
                let _ = file.set_modified(modified);
            }
            let _ = file.set_permissions(meta.permissions());
        }
        file.sync_all()
    })(file)
    .and_then(|()| std::fs::rename(&temp, grave));

    if let Err(error) = swapped {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

/// Rename a note inside the vault, keeping its bytes.
///
/// A rename is not a delete: nothing is lost, so this needs no trash copy — the
/// note's ULID `id` is what keeps its links, pins and unread marks intact across
/// the new filename (FR-97), and git follows the content.
///
/// Refuses to overwrite an existing note. The caller resolves a free name first
/// (`naming::note_filename` over the sibling set), so a collision here means two
/// renames raced, and silently clobbering the loser would lose a note: the move
/// is the kernel's no-replace rename, so the refusal is atomic. Both ends are
/// where they land inside the vault (keeper-core-adapter's `vault_fs`).
pub fn rename_note(vault: &Vault, from_rel: &str, to_rel: &str) -> Result<(), NotesError> {
    let from = contained(vault, from_rel)?;
    let to = contained(vault, to_rel)?;
    if from == to {
        return Ok(());
    }
    keeper_core_adapter::vault_fs::move_no_replace(&vault.root, from_rel, to_rel).map_err(
        |error| match error {
            error if keeper_core_adapter::vault_fs::is_already_there(&error) => {
                NotesError::Name(format!("{to_rel} already exists"))
            }
            other => NotesError::Name(format!(
                "{from_rel} -> {to_rel}: {}",
                vault_fs_error(from_rel, other)
            )),
        },
    )?;
    crate::notes_nodes::renamed(vault, from_rel, to_rel);
    crate::notes_nodes::keep_due(vault);
    touch(&vault.id, vec![from_rel.to_owned(), to_rel.to_owned()]);
    mark_dirty(&vault.id);
    Ok(())
}

/// Resolve a vault-relative path, refusing anything that leaves the vault.
///
/// The same containment rule the `keeper-note://` handler applies (AD-59), for
/// the same reason: a note is agent-authored text, and `../../../../etc/passwd`
/// is one line an autonomous writer can emit by accident. This is the LEXICAL
/// half — every component must be a plain name — because a create resolves a
/// path that does not exist yet and cannot be canonicalized. Reads that can be
/// canonicalized are contained again in `note_protocol`, which is where a
/// symlink out of the vault is caught.
pub fn contained(vault: &Vault, rel: &str) -> Result<PathBuf, NotesError> {
    let relative = Path::new(rel);
    if rel.is_empty() || rel.contains('\0') || relative.is_absolute() {
        return Err(NotesError::Name(format!("not a vault path: {rel}")));
    }
    // `Component::Normal` excludes `..`, `.`, a root and a Windows prefix in one
    // rule, so no separator or encoding trick reaches the join.
    if relative
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(NotesError::Name(format!("not a vault path: {rel}")));
    }
    if is_internal(rel) {
        return Err(NotesError::Name(format!("keeper does not touch {rel}")));
    }
    Ok(vault.root.join(relative))
}

/// Copy a file into `attachments/`, returning where it landed.
///
/// The bytes never cross IPC in either direction (AD-58): the webview hands
/// over a path Tauri's own drag-drop event or the file picker gave it, and Rust
/// does the reading.
///
/// **Returns a location, never markdown.** It used to compose the embed too,
/// in a spelling nothing in this app renders; Story 45.13 made
/// `src/lib/notes/attach.ts` the one place an attachment embed is spelled.
///
/// **Never replaces a file (C-H1).** The free name is picked against what
/// `attachments/` holds, read from the folder as it is opened from the
/// vault's root ([`taken_names`]): a folder keeper cannot list (behind a link
/// out of the vault, dangling, looping, unreadable) refuses the import
/// rather than reading as empty. The copy is then installed only where
/// nothing has its name (`vault_fs::create_new_from`); a name taken in the
/// meantime moves on to the next one.
pub fn import_attachment(vault: &Vault, source: &Path) -> Result<NoteAttachmentVm, NotesError> {
    use keeper_core_adapter::vault_fs;
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| NotesError::Name("attachment has no file name".to_owned()))?;
    let mut taken = taken_names(vault, ATTACHMENTS_DIR)?;
    for _ in 0..ATTACHMENT_NAME_TRIES {
        let chosen = unique_name(&name, &taken);
        let rel = format!("{ATTACHMENTS_DIR}/{chosen}");
        let mut bytes = std::fs::File::open(source)
            .map_err(|error| NotesError::Name(format!("{name}: {error}")))?;
        let created = {
            let _held = file_write(&vault.id, &rel);
            vault_fs::create_new_from(&vault.root, &rel, &mut bytes)
        };
        match created {
            Ok(_) => {
                mark_dirty(&vault.id);
                return Ok(NoteAttachmentVm {
                    url: asset_url(&vault.id, &rel),
                    rel_path: rel,
                });
            }
            Err(error) if vault_fs::is_already_there(&error) => taken.push(chosen),
            Err(error) => return Err(vault_fs_error(&rel, error)),
        }
    }
    Err(NotesError::Name(format!(
        "{ATTACHMENTS_DIR}/: no free name for {name}; nothing was replaced"
    )))
}

/// How many names an attachment tries while other writers keep taking them.
const ATTACHMENT_NAME_TRIES: usize = 16;

/// A collision-free name inside a directory: `shot.png`, `shot-2.png`, …
///
/// Pure over the sibling set, exactly like `naming::note_filename` — an
/// attachment is not a note, so it gets the same rule and not the same function.
fn unique_name(name: &str, taken: &[String]) -> String {
    let is_taken = |candidate: &str| {
        taken
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(candidate))
    };
    if !is_taken(name) {
        return name.to_owned();
    }
    let (stem, extension) = keeper_files_api::names::split_ending(name);
    for counter in 2..10_000 {
        let candidate = format!("{stem}-{counter}{extension}");
        if !is_taken(&candidate) {
            return candidate;
        }
    }
    // Ten thousand files of one name is not a real vault, but a name is still
    // owed; a ULID cannot collide with the counters above.
    format!("{stem}-{}{extension}", crate::ids::new_ulid())
}

/// A path's lowercased extension.
pub fn extension(rel: &str) -> Option<String> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let index = name.rfind('.')?;
    (index > 0 && index + 1 < name.len()).then(|| name[index + 1..].to_lowercase())
}

/// The characters that survive a path segment unescaped: RFC 3986's unreserved
/// set. Keeping `.`, `-`, `_` and `~` legible is what stops every ordinary
/// filename turning into `a%2Db%2Epng` in the DOM and in a log line.
const ASSET_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// The `keeper-note://` URL for a vault-relative asset, in this build's spelling
/// (`keeper_core::asset_url::UrlForm::HOST`; story 98.3 #3).
///
/// Segment by segment, so a `/` in the path stays a separator and everything
/// else is escaped. The one exception is a dot segment: `.` and `..` are encoded
/// whole, because they are the only two names whose meaning a URL resolver would
/// change. The scheme handler refuses a traversal on resolution regardless — this
/// is the belt to that pair of braces, and it means a traversal attempt reaches
/// the log as visible text rather than as a path that already collapsed.
pub fn asset_url(vault_id: &str, rel: &str) -> String {
    let encoded: Vec<String> = rel
        .split('/')
        .map(|segment| {
            if segment == "." || segment == ".." {
                return segment.replace('.', "%2E");
            }
            percent_encoding::utf8_percent_encode(segment, ASSET_SEGMENT).to_string()
        })
        .collect();
    keeper_core::asset_url::compose(
        keeper_core::asset_url::UrlForm::HOST,
        crate::note_protocol::SCHEME,
        &format!("{vault_id}/{}", encoded.join("/")),
    )
}

/// The names in the vault-relative folder `rel_dir`, read from the folder as
/// it is opened from the vault's root descriptor, a link followed only inside
/// the vault (keeper-core-adapter's `vault_fs`): a folder that is not there
/// yet has none; one behind a link keeper does not follow, or one keeper
/// cannot read, is an error. Every name keeper picks against a folder's
/// contents comes from here and refuses on that error: a refused listing
/// read as "nothing taken" is how a write replaced a file it never saw
/// (C-H1).
pub fn taken_names(vault: &Vault, rel_dir: &str) -> Result<Vec<String>, NotesError> {
    keeper_core_adapter::vault_fs::siblings(&vault.root, rel_dir)
        .map_err(|error| vault_fs_error(rel_dir, error))
}

/// Today's journal path for a vault, from its configured template.
pub fn journal_rel(vault: &Vault) -> String {
    let today = chrono::Local::now().date_naive();
    let template = if vault.config.journal_template.trim().is_empty() {
        naming::DEFAULT_JOURNAL_TEMPLATE
    } else {
        vault.config.journal_template.as_str()
    };
    naming::journal_path(
        template,
        chrono::Datelike::year(&today),
        chrono::Datelike::month(&today),
        chrono::Datelike::day(&today),
    )
}

/// An opaque content fingerprint, used as a document revision.
///
/// It answers exactly one question — "is what is on disk still what we handed
/// out?" — and it is FNV-1a over the bytes with the length mixed in, not a
/// cryptographic digest. It is deliberately not a security boundary: an agent
/// that wants to lose your bytes already has write access to the file, and what
/// covers that is the conflict copy, not this.
pub fn content_rev(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:x}-{hash:016x}", text.len())
}

// ---------------------------------------------------------------------------
// Conflict copies
// ---------------------------------------------------------------------------

/// The canonical note a conflict copy belongs to, or `None` for an ordinary
/// note.
///
/// Recognised by **name shape** — `<stem>.sync-conflict-<timestamp>-<device>.md`
/// — because a conflict copy is an ordinary tracked file that arrives from the
/// sync engine (AD-43) or from another tool that spells conflicts the same way.
/// A hyphen in a note's own name is not a conflict: the marker is a
/// dot-delimited component beginning `sync-conflict-`.
pub fn conflict_origin(rel: &str) -> Option<String> {
    let (dir, name) = match rel.rfind('/') {
        Some(index) => (&rel[..=index], &rel[index + 1..]),
        None => ("", rel),
    };
    let mut parts = name.split('.');
    let stem = parts.next()?;
    if stem.is_empty() {
        // A dotfile: the leading dot is not a separator.
        return None;
    }
    if !parts.next()?.starts_with("sync-conflict-") {
        return None;
    }
    // `conflict_name` preserves the extension when there was one; a copy of a
    // file that had none is still a note as far as the vault is concerned.
    let extension = parts.next().unwrap_or("md");
    Some(format!("{dir}{stem}.{extension}"))
}

/// Every conflict copy currently in a vault, paired with its canonical note.
pub fn conflicts(vault: &Vault) -> Vec<(String, String)> {
    let Some(snapshot) = snapshot(&vault.id) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = snapshot
        .entries()
        .iter()
        .filter_map(|entry| {
            conflict_origin(&entry.path).map(|canonical| (canonical, entry.path.clone()))
        })
        .collect();
    out.sort();
    out
}

/// Write the current disk bytes aside as an AD-43-shaped conflict copy, before
/// an overwrite that would otherwise lose them.
///
/// The copy is an ordinary tracked file, so it becomes a conflict row (FR-116)
/// and a commit on the next cadence tick — which is the concrete answer to
/// "where does a diverged save put the other side": beside the note, and in
/// history, never nowhere.
pub fn write_conflict_copy(vault: &Vault, rel: &str, theirs: &str) -> Option<String> {
    let device = conflict_device_label();
    let stamp = keeper_paths::conflict_stamp(chrono::Utc::now().timestamp_millis());
    // `rel` is UTF-8, so the name built from its bytes is too; the lossy
    // rendering here is exact.
    let name = keeper_paths::conflict::conflict_name(Path::new(rel), &stamp, &device)
        .to_string_lossy()
        .into_owned();
    let copy_rel = match rel.rfind('/') {
        Some(index) => format!("{}{name}", &rel[..=index]),
        None => name,
    };
    match write_note(vault, &copy_rel, theirs) {
        Ok(()) => Some(copy_rel),
        Err(error) => {
            tracing::warn!(%error, "notes: could not write the conflict copy");
            None
        }
    }
}

/// Resolve this device's label for a conflict copy via `keeper_core::device_name::read`.
fn conflict_device_label() -> String {
    let host = keeper_core::config::read_host_label();
    let system = if host == "unknown-host" {
        ""
    } else {
        host.as_str()
    };
    stored_data_dir()
        .and_then(|dir| keeper_core::device_name::read(&dir, system).ok())
        .map(|vm| vm.name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            if system.is_empty() {
                "device".to_owned()
            } else {
                system.to_owned()
            }
        })
}

// ---------------------------------------------------------------------------
// Provenance (AD-63)
// ---------------------------------------------------------------------------

/// Head revision provenance for one note. Unpopulated since git folder sync was
/// removed; kept for the unread and `origin:` projections.
#[derive(Debug, Clone)]
pub struct HeadRevision {
    pub rev: String,
    /// `local` | `agent` | `remote` | `unknown` — the `origin:` predicate's
    /// vocabulary, resolved here because only the shell knows which device this
    /// machine is.
    pub origin: String,
}

impl HeadRevision {
    /// Whether this revision came from somewhere the user is not.
    ///
    /// An agent's commit, or any device that is not this one. A commit with no
    /// trailers is `unknown` and deliberately does **not** count as local: a
    /// hand-made `git commit` on another machine is exactly the case the unread
    /// mark exists for.
    pub fn is_foreign(&self) -> bool {
        self.origin != "local"
    }
}

/// Per-note history, newest first (FR-114).
pub fn revisions(_app: &AppHandle, vault: &Vault, rel: &str, limit: u32) -> Vec<NoteRevisionVm> {
    if crate::notes_files::is_files_vault(vault) {
        return crate::notes_files::revisions(vault, rel, limit);
    }
    Vec::new()
}

/// The diff of one note between two revisions, or between a revision and the
/// working tree (`to_rev: None`).
pub fn diff(
    _app: &AppHandle,
    vault: &Vault,
    rel: &str,
    from_rev: &str,
    to_rev: Option<&str>,
) -> NoteDiffVm {
    if crate::notes_files::is_files_vault(vault) {
        return crate::notes_files::diff(vault, rel, from_rev, to_rev);
    }
    NoteDiffVm {
        hunks: Vec::new(),
        from_rev: from_rev.to_owned(),
        to_rev: to_rev.map(str::to_owned),
    }
}

/// Parse the hunks of a unified diff. Pure over the text `git diff` printed.
pub(crate) fn parse_hunks(diff: &str) -> Vec<NoteHunkVm> {
    let mut hunks: Vec<NoteHunkVm> = Vec::new();
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("@@ ") {
            if let Some(hunk) = parse_hunk_header(header) {
                hunks.push(hunk);
            }
            continue;
        }
        // Everything between two headers is the hunk body; the file headers
        // (`diff --git`, `index`, `---`, `+++`) precede the first one and so
        // reach no hunk at all.
        if let Some(current) = hunks.last_mut() {
            current.text.push_str(line);
            current.text.push('\n');
        }
    }
    hunks
}

/// `-12,4 +12,6 @@ trailing context` → the four numbers.
fn parse_hunk_header(header: &str) -> Option<NoteHunkVm> {
    let mut parts = header.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let (old_start, old_lines) = split_span(old)?;
    let (new_start, new_lines) = split_span(new)?;
    Some(NoteHunkVm {
        old_start,
        old_lines,
        new_start,
        new_lines,
        text: String::new(),
    })
}

/// `12,4` → `(12, 4)`. A bare `12` means one line, which is how unified diff
/// spells a single-line span.
fn split_span(span: &str) -> Option<(u32, u32)> {
    match span.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((span.parse().ok()?, 1)),
    }
}

/// The newest revision touching one note, or `None` when none is known.
pub fn head_rev_of(_app: &AppHandle, vault: &Vault, rel: &str) -> Option<String> {
    crate::notes_files::is_files_vault(vault)
        .then(|| crate::notes_files::head_rev(vault, rel))
        .flatten()
}

/// One note's text as of `rev`, or `None` when that revision does not hold it.
pub fn revision_text(_app: &AppHandle, vault: &Vault, rel: &str, rev: &str) -> Option<String> {
    crate::notes_files::is_files_vault(vault)
        .then(|| crate::notes_files::revision_text(vault, rel, rev))
        .flatten()
}

/// Every vault-relative note path whose bytes on disk are not yet committed.
///
/// `None` means the question cannot be asked (a `keeper-files` vault has no
/// git working tree; write-back holds what is not delivered yet).
pub fn uncommitted_paths(_app: &AppHandle, _vault: &Vault) -> Option<HashSet<String>> {
    None
}

// ---------------------------------------------------------------------------
// Write notifications and background tick
// ---------------------------------------------------------------------------

/// Mark a vault dirty from outside the watcher tap — keeper's own writes.
pub fn mark_dirty(vault_id: &str) {
    // A keeper-files vault has no cadence: write-back's own settle window
    // uploads what notes wrote (119.4, docs/notes.md § Cadence).
    if crate::notes_files::is_files_id(vault_id) {
        #[cfg(not(desktop))]
        crate::files_phone::arm_after_save();
    }
}

/// Tick every vault's background embedding backfill.
pub fn cadence_tick() {
    for slot in registry().values() {
        let _ = slot.work.send(Work::EmbedTick);
    }
}

// ---------------------------------------------------------------------------
// Unread state (AD-63)
// ---------------------------------------------------------------------------

/// Whether `rev` of `note` appears in the batched `notes.read.*` map under any
/// id the note answers to (D-75).
pub(crate) fn is_acknowledged_in(
    marks: &std::collections::BTreeMap<String, String>,
    note: &IndexEntry,
    rev: &str,
) -> bool {
    let matches = |id: &str| marks.get(id).map(String::as_str) == Some(rev);
    matches(&note.id) || note.also().any(matches)
}

/// Whether `rev` of the note was acknowledged, under any id it answers to: one
/// just made is opened under its own, and has its entry's afterwards (D-75).
#[cfg(test)]
pub(crate) fn is_acknowledged(data_dir: &Path, note: &IndexEntry, rev: &str) -> bool {
    match keeper_core::registry::notes_read_marks_map(data_dir) {
        Ok(marks) => is_acknowledged_in(&marks, note, rev),
        Err(error) => {
            tracing::warn!(%error, "notes: could not read the acknowledged revision");
            false
        }
    }
}

/// How many notes in a vault are unread.
pub fn unread_count(platform: &dyn Platform, vault_id: &str) -> u32 {
    let Some(snapshot) = snapshot(vault_id) else {
        return 0;
    };
    let heads = heads(vault_id).unwrap_or_default();
    let foreign: Vec<(&IndexEntry, &str)> = snapshot
        .entries()
        .iter()
        .filter_map(|entry| {
            let head = heads.get(&entry.path)?;
            head.is_foreign().then_some((entry, head.rev.as_str()))
        })
        .collect();
    if foreign.is_empty() {
        return 0;
    }
    let Ok(data_dir) = platform.data_dir() else {
        return 0;
    };
    let marks = match keeper_core::registry::notes_read_marks_map(&data_dir) {
        Ok(marks) => marks,
        Err(error) => {
            tracing::warn!(%error, "notes: could not read the acknowledged revisions");
            std::collections::BTreeMap::new()
        }
    };
    let count = foreign
        .into_iter()
        .filter(|(entry, rev)| !is_acknowledged_in(&marks, entry, rev))
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Acknowledge a revision, clearing the note's unread mark (FR-113).
pub fn mark_read(platform: &dyn Platform, note_id: &str, rev: &str) -> Result<(), NotesError> {
    let data_dir = platform
        .data_dir()
        .map_err(|error| NotesError::Name(error.to_string()))?;
    keeper_core::registry::notes_read_mark_set(&data_dir, note_id, rev)
        .map_err(|error| NotesError::Name(error.to_string()))
}

// ---------------------------------------------------------------------------
// The active vault
// ---------------------------------------------------------------------------

/// The active vault id, or `None` when there is nothing to be active.
///
/// A stored id that is no longer a flagged profile answers `None`: a vault that
/// lost its flag must not stay "active", or the tray would write into a folder
/// the user unflagged. With exactly one vault and no selection, that vault is
/// the answer — so the tray works before anyone visits the switcher.
pub fn active_vault(platform: &dyn Platform) -> Option<String> {
    if let Ok(data_dir) = platform.data_dir() {
        if let Ok(Some(stored)) = keeper_core::registry::get_active_vault(&data_dir) {
            if vault(&stored).is_some() {
                return Some(stored);
            }
        }
    }
    let mut all = vaults();
    (all.len() == 1).then(|| all.remove(0).id)
}

/// Select the active vault.
pub fn set_active_vault(platform: &dyn Platform, vault_id: &str) -> Result<(), NotesError> {
    if vault(vault_id).is_none() {
        return Err(NotesError::VaultUnknown(vault_id.to_owned()));
    }
    let data_dir = platform
        .data_dir()
        .map_err(|error| NotesError::Name(error.to_string()))?;
    keeper_core::registry::set_active_vault(&data_dir, vault_id)
        .map_err(|error| NotesError::Name(error.to_string()))
}

/// A vault's index without its task: a test looks at files and lays them out
/// when it says so.
#[cfg(test)]
pub(crate) mod bench {
    use super::*;

    pub(crate) struct Bench {
        pub(crate) vault: Vault,
        state: ReconcilerState,
        index: watch::Sender<Arc<IndexSnapshot>>,
        progress: watch::Sender<NoteIndexProgressVm>,
    }

    impl Bench {
        /// `vault`, registered and read as at a start of keeper.
        pub(crate) async fn open(vault: Vault) -> Self {
            let (index, indexed) = watch::channel(Arc::new(IndexSnapshot::default()));
            let (progress, moved) = watch::channel(NoteIndexProgressVm {
                vault_id: vault.id.clone(),
                scanned: 0,
                total_estimate: 0,
                phase: PHASE_READY.to_owned(),
            });
            let (_, search) = watch::channel(NoteSearchStateVm {
                vault_id: vault.id.clone(),
                phase: "words".into(),
                indexed: 0,
                total: 0,
                embedded: 0,
                embeddable: 0,
                model: String::new(),
                sentence: String::new(),
            });
            // Nobody takes work: whoever sends some is not kept waiting.
            let (work, _) = mpsc::unbounded_channel();
            let slot = Slot {
                vault: vault.clone(),
                index: indexed,
                progress: moved,
                search,
                heads: Arc::new(HashMap::new()),
                work,
            };
            registry().insert(vault.id.clone(), slot);
            let mut bench = Self {
                vault,
                state: ReconcilerState::default(),
                index,
                progress,
            };
            bench.start().await;
            bench
        }

        /// keeper started over this vault.
        pub(crate) async fn start(&mut self) {
            crate::notes_nodes::load(&self.vault);
            self.state = ReconcilerState::default();
            read_vault(&self.vault, &mut self.state, &self.progress).await;
            let _ = self.index.send(self.state.builder.snapshot());
            write_cache(&self.vault, &self.state);
        }

        /// The files at `rels` may have changed.
        pub(crate) async fn look(&mut self, rels: &[&str]) {
            let rels: Vec<String> = rels.iter().map(|rel| (*rel).to_owned()).collect();
            apply_batch(&self.vault, &mut self.state, &rels, &self.index).await;
        }

        /// The map says something else.
        pub(crate) async fn lay(&mut self) {
            lay_again(&self.vault, &mut self.state, &self.index).await;
        }

        pub(crate) fn note(&self, rel: &str) -> IndexEntry {
            let snapshot = self.index.borrow().clone();
            snapshot.by_path(rel).cloned().expect("an indexed note")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_core::error::CoreError;

    /// A vault rooted at a real, canonical scratch directory. `tempfile` is not
    /// a dependency of this crate; `std::env::temp_dir()` plus the pid is the
    /// convention here (see `sync.rs`).
    fn test_vault(tag: &str) -> Vault {
        let root = std::env::temp_dir().join(format!(
            "keeper-notes-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        let root = root.canonicalize().expect("canonical vault root");
        Vault {
            id: "01VAULT".to_owned(),
            name: "mind".to_owned(),
            root: root.clone(),
            local_path: root,
            config: VaultConfig::default(),
            excludes: Arc::new(ExcludeSet::new(&[]).expect("built-in excludes")),
        }
    }

    #[tokio::test]
    async fn cross_drive_creation_names_the_source_space_without_inheriting_it() {
        use keeper_notes::vm::NoteCreateReq;
        let mut source = test_vault("outside-space-source");
        source.id = crate::ids::new_ulid();
        source.name = "Work".into();
        let mut target = test_vault("outside-space-target");
        target.id = crate::ids::new_ulid();
        target.name = "Personal".into();
        write_note(
            &source,
            "spaces/bali.md",
            "---\nid: bali\nkeeper:\n  space: tag:travel\n  folder: trips\n---\n# Bali\n",
        )
        .expect("space");
        let space = read_space_entry(&source, "spaces/bali.md").expect("space entry");
        let mut receivers = Vec::new();
        for vault in [&source, &target] {
            let entries = if vault.id == source.id {
                vec![space.clone()]
            } else {
                Vec::new()
            };
            let (_, index) = watch::channel(IndexBuilder::from_entries(entries).snapshot());
            let (_, progress) = watch::channel(NoteIndexProgressVm {
                vault_id: vault.id.clone(),
                scanned: 0,
                total_estimate: 0,
                phase: "ready".into(),
            });
            let (_, search) = watch::channel(NoteSearchStateVm {
                vault_id: vault.id.clone(),
                phase: "words".into(),
                indexed: 0,
                total: 0,
                embedded: 0,
                embeddable: 0,
                model: String::new(),
                sentence: String::new(),
            });
            let (work, receiver) = mpsc::unbounded_channel();
            receivers.push(receiver);
            registry().insert(
                vault.id.clone(),
                Slot {
                    vault: vault.clone(),
                    index,
                    progress,
                    search,
                    heads: Arc::new(HashMap::new()),
                    work,
                },
            );
        }
        let created = crate::notes_ipc::create_for_space(
            &target,
            &NoteCreateReq {
                title: Some("Trip".into()),
                body: None,
                template: None,
                dest: None,
                tags: Vec::new(),
                space: Some(space.id),
                space_vault_id: Some(source.id.clone()),
            },
        )
        .expect("create outside source drive");
        assert_eq!(
            created.notices,
            ["«Bali» lives on Work; this note was created on Personal and is not in that space."]
        );
        assert!(!created.note.path.starts_with("trips/"));
        let text = read_note(&target, &created.note.path).expect("written target note");
        let entry = index_written(&created.note.path, &text, &target.spaces_prefix());
        assert!(!entry.tags.iter().any(|tag| tag == "travel"));
        assert!(source.root.join("spaces/bali.md").exists());
        registry().remove(&source.id);
        registry().remove(&target.id);
        drop(receivers);
        std::fs::remove_dir_all(source.root).expect("source cleanup");
        std::fs::remove_dir_all(target.root).expect("target cleanup");
    }

    #[tokio::test]
    async fn saving_and_parking_publish_their_spaces_before_the_rail_reload() {
        // Isolate TZ in a child process: changing the parent environment would
        // race every date test running beside this one.
        const CHILD: &str = "KEEPER_SPACE_CLOCK_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args(["--exact", "notes_vault::tests::saving_and_parking_publish_their_spaces_before_the_rail_reload"])
                .env(CHILD, "1")
                .env("TZ", "Etc/GMT+8")
                .status()
                .expect("negative-offset test child");
            assert!(status.success());
            return;
        }
        assert_eq!(chrono::Local::now().offset().local_minus_utc(), -8 * 3600);
        use keeper_notes::index::NoteTagTerm;
        use keeper_notes::vm::{NoteSpaceParkReq, NoteSpaceReq};
        let mut vault = test_vault("space-publication");
        vault.id = crate::ids::new_ulid();
        let (work, mut requests) = mpsc::unbounded_channel();
        let (index, index_rx) = watch::channel(Arc::new(IndexSnapshot::default()));
        let (_, progress) = watch::channel(NoteIndexProgressVm {
            vault_id: vault.id.clone(),
            scanned: 0,
            total_estimate: 0,
            phase: "ready".into(),
        });
        let (_, search) = watch::channel(NoteSearchStateVm {
            vault_id: vault.id.clone(),
            phase: "words".into(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: String::new(),
        });
        registry().insert(
            vault.id.clone(),
            Slot {
                vault: vault.clone(),
                index: index_rx,
                progress,
                search,
                heads: Arc::new(HashMap::new()),
                work,
            },
        );
        // Replace only the AppHandle-dependent worker at this seam. Publication
        // consumes real files and the real index builder; ordinary Touched work
        // is deliberately left queued so a save without the barrier fails.
        let root = vault.clone();
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_writes = Arc::clone(&writes);
        let worker = tokio::spawn(async move {
            while let Some(request) = requests.recv().await {
                if matches!(&request, Work::Touched(_)) {
                    worker_writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                if let Work::Publish(_, done) = request {
                    let entries = taken_names(&root, "spaces")
                        .expect("spaces listed")
                        .into_iter()
                        .map(|name| {
                            read_space_entry(&root, &format!("spaces/{name}")).expect("saved file")
                        })
                        .collect();
                    let builder = IndexBuilder::from_entries(entries);
                    index.send(builder.snapshot()).expect("published");
                    let _ = done.send(());
                }
            }
        });
        let request = |name: &str, query: &str, base_space_id| NoteSpaceReq {
            id: None,
            base_space_id,
            name: name.into(),
            query: query.into(),
            sort: String::new(),
            limit: 0,
            icon: None,
            order: 0.0,
            template: None,
            folder: None,
            pinned: false,
            ttl_hours: None,
            text: None,
        };
        let base = crate::notes_ipc::notes_space_save(
            vault.id.clone(),
            request("Journal/Base", "tag:one | tag:two", None),
        )
        .await
        .expect("save base");
        let rows = crate::notes_ipc::notes_spaces(vault.id.clone(), Vec::new())
            .await
            .expect("rail")
            .rows;
        assert!(rows.iter().any(|row| row.id == base.id));
        assert!(rows.iter().any(|row| row.id == "keeper:group:Journal"));
        let saved = crate::notes_ipc::notes_space_save(
            vault.id.clone(),
            request("Combined", "tag:three", Some(base.id.clone())),
        )
        .await
        .expect("save combined");
        let parked = crate::notes_ipc::notes_space_park(
            vault.id.clone(),
            "All notes".into(),
            NoteSpaceParkReq {
                base_space_id: Some(base.id),
                tag_terms: BTreeMap::from([("three".into(), NoteTagTerm::Include)]),
                origin: None,
                flags: Vec::new(),
                text: None,
                sort: None,
            },
        )
        .await
        .expect("park combined");
        let rows = crate::notes_ipc::notes_spaces(vault.id.clone(), Vec::new())
            .await
            .expect("reload")
            .rows;
        for id in [&saved.id, &parked.id] {
            let row = rows
                .iter()
                .find(|row| &row.id == id)
                .expect("visible saved row");
            let query = keeper_notes::query::parse(&row.query).expect("stored query");
            let mut note = parse_note(
                "note.md",
                &stat(0, 0, 0),
                "---\ntags: [three]\n---\n",
                0,
                "spaces/",
            );
            assert!(!keeper_notes::query::eval(
                &query,
                &note,
                &mut String::new,
                0
            ));
            note.tags.push("two".into());
            assert!(keeper_notes::query::eval(
                &query,
                &note,
                &mut String::new,
                0
            ));
        }
        assert_eq!(parked.ttl_hours, Some(2));
        assert!(
            parked.expires_ms.expect("expiry") > now_ms() + 7_100_000,
            "a parked search west of UTC must retain its two-hour lifetime"
        );
        let parked_entry = snapshot(&vault.id)
            .expect("snapshot")
            .by_id(&parked.id)
            .expect("parked entry")
            .clone();
        let source = read_note(&vault, &parked_entry.path).expect("parked file");
        let old_expiry = parked.expires_ms.expect("expiry") - 60_000;
        let source = source.replace(
            &keeper_notes::lifetime::expiry_stamp(parked.expires_ms.expect("expiry")),
            &keeper_notes::lifetime::expiry_stamp(old_expiry),
        );
        std::fs::write(vault.root.join(&parked_entry.path), source).expect("age parked clock");
        let before = writes.load(std::sync::atomic::Ordering::SeqCst);
        let refreshed = crate::notes_ipc::notes_space_park(
            vault.id.clone(),
            "All notes".into(),
            NoteSpaceParkReq {
                base_space_id: None,
                tag_terms: BTreeMap::from([("budget".into(), NoteTagTerm::Include)]),
                origin: None,
                flags: Vec::new(),
                text: None,
                sort: None,
            },
        )
        .await
        .expect("refresh parked search");
        publish_saved_space(&vault.id, vec![parked_entry.path.clone()]).await;
        assert_eq!(
            writes.load(std::sync::atomic::Ordering::SeqCst) - before,
            1,
            "refreshing a parked search must write only once"
        );
        assert_eq!(refreshed.id, parked.id);
        assert!(refreshed.expires_ms.expect("fresh expiry") > old_expiry);
        let reloaded = crate::notes_ipc::notes_spaces(vault.id.clone(), Vec::new())
            .await
            .expect("rail")
            .rows;
        assert_eq!(
            reloaded
                .iter()
                .find(|row| row.id == parked.id)
                .expect("parked")
                .expires_ms,
            refreshed.expires_ms
        );
        let source = read_note(&vault, &parked_entry.path).expect("refreshed file");
        let source = source.replace(
            &keeper_notes::lifetime::expiry_stamp(refreshed.expires_ms.expect("expiry")),
            &keeper_notes::lifetime::expiry_stamp(now_ms() - 10_000),
        );
        std::fs::write(vault.root.join(&parked_entry.path), source).expect("expire for touch");
        let touched = crate::notes_ipc::notes_space_touch(vault.id.clone(), parked.id.clone())
            .await
            .expect("touch expired search");
        assert!(
            touched.expires_ms.expect("touched expiry") > now_ms() + 7_100_000,
            "touch must reset the same UTC horizon the sweep compares"
        );
        let source = read_note(&vault, &parked_entry.path).expect("touched file");
        let source = source.replace(
            &keeper_notes::lifetime::expiry_stamp(touched.expires_ms.expect("expiry")),
            &keeper_notes::lifetime::expiry_stamp(now_ms() + 20 * 3_600_000),
        );
        std::fs::write(vault.root.join(&parked_entry.path), source).expect("caption boundary");
        let rows = crate::notes_ipc::notes_spaces(vault.id.clone(), Vec::new())
            .await
            .expect("caption")
            .rows;
        assert_eq!(
            rows.iter()
                .find(|row| row.id == parked.id)
                .expect("parked")
                .expiry_phrase,
            "expires today",
            "captions must use UTC, not the date-DSL clock"
        );
        #[cfg(desktop)]
        {
            write_note(&vault, "spaces/pinned.md",
                "---\npinned: true\nupdated: 2000-01-01T00:00:00Z\nkeeper:\n  space: tag:any\n---\n# Z pinned\n")
                .expect("pinned note");
            publish_saved_space(&vault.id, vec!["spaces/pinned.md".into()]).await;
            let pinned = read_space_entry(&vault, "spaces/pinned.md").expect("pinned entry");
            let mut req = keeper_notes::vm::NoteQueryReq {
                vault_ids: vec![vault.id.clone(), "missing-vault".into()],
                hide_service_files: false,
                space_terms: true,
                include_private: false,
                sort: None,
                text: None,
                tags: BTreeMap::new(),
                spaces: Vec::new(),
                origin: None,
                flags: Vec::new(),
                offset: 0,
                limit: 100,
            };
            let answer =
                crate::notes_ipc::project_vaults(&crate::ipc::DesktopPlatform, &vault, &req)
                    .await
                    .expect("partial readable list");
            assert_eq!(answer.rows.first().expect("rows").id, pinned.id);
            assert!(answer
                .notice
                .expect("missing drive notice")
                .contains("missing-vault"));
            let mut space = request("Z sorting", "tag:any", None);
            space.sort = "name asc".into();
            let space = crate::notes_ipc::notes_space_save(vault.id.clone(), space)
                .await
                .expect("sort space");
            req.spaces = vec![keeper_notes::vm::NoteSpaceRefReq {
                vault_id: vault.id.clone(),
                space_id: space.id,
            }];
            req.space_terms = false;
            req.vault_ids = vec![vault.id.clone()];
            let answer =
                crate::notes_ipc::project_vaults(&crate::ipc::DesktopPlatform, &vault, &req)
                    .await
                    .expect("space ordering");
            let titles: Vec<_> = answer.rows.iter().map(|row| row.title.as_str()).collect();
            assert_eq!(
                titles,
                [
                    "actual-All notes",
                    "Combined",
                    "Journal/Base",
                    "Z pinned",
                    "Z sorting"
                ]
            );
        }
        registry().remove(&vault.id);
        worker.abort();
        std::fs::remove_dir_all(vault.local_path).ok();
    }

    /// AD-306: a scope holding a space on each drive searches each drive
    /// through its own space, and a drive holding none of them through all.
    #[cfg(desktop)]
    #[tokio::test]
    async fn a_scope_of_two_spaces_searches_each_drive_through_its_own() {
        use keeper_notes::vm::{NoteQueryReq, NoteSpaceRefReq};
        let mut a = test_vault("two-spaces-a");
        a.id = crate::ids::new_ulid();
        let mut b = test_vault("two-spaces-b");
        b.id = crate::ids::new_ulid();
        b.name = "Archive".into();
        let space = |id: &str, query: &str, extra: &str| {
            format!("---\nid: {id}\nkeeper:\n  space: {query}\n{extra}---\n# {id}\n")
        };
        // Titles name the drive; a1 is the newer of A's two `a` notes, so it
        // is the one a cap of one keeps under any ordering.
        let note = |title: &str, tag: &str, updated: &str| {
            let id = title.replace(' ', "-");
            format!("---\nid: {id}\nupdated: {updated}\ntags: [{tag}]\n---\n# {title}\n")
        };
        let (newer, older) = ("2026-01-02T00:00:00Z", "2026-01-01T00:00:00Z");
        let files: [(&Vault, &str, String); 11] = [
            (&a, "spaces/x.md", space("x", "tag:a", "")),
            (&a, "spaces/z.md", space("z", "tag:c", "")),
            (&a, "spaces/cap.md", space("cap", "tag:a", "  limit: 1\n")),
            (&b, "spaces/y.md", space("y", "tag:b", "")),
            (&a, "a1.md", note("A a1", "a", newer)),
            (&a, "a2.md", note("A a2", "a", older)),
            (&a, "b.md", note("A b", "b", older)),
            (&a, "c.md", note("A c", "c", older)),
            (&b, "a.md", note("B a", "a", older)),
            (&b, "b.md", note("B b", "b", older)),
            (&b, "c.md", note("B c", "c", older)),
        ];
        let mut entries: HashMap<String, Vec<IndexEntry>> = HashMap::new();
        // Each space's id as the index assigns it, by its path.
        let mut ids: HashMap<&str, String> = HashMap::new();
        for (vault, rel, text) in &files {
            write_note(vault, rel, text).expect("fixture note");
            let entry = index_written(rel, text, &vault.spaces_prefix());
            ids.insert(*rel, entry.id.clone());
            entries.entry(vault.id.clone()).or_default().push(entry);
        }
        let mut receivers = Vec::new();
        for vault in [&a, &b] {
            let (_, index) = watch::channel(
                IndexBuilder::from_entries(entries.remove(&vault.id).unwrap_or_default())
                    .snapshot(),
            );
            let (_, progress) = watch::channel(NoteIndexProgressVm {
                vault_id: vault.id.clone(),
                scanned: 0,
                total_estimate: 0,
                phase: "ready".into(),
            });
            let (_, search) = watch::channel(NoteSearchStateVm {
                vault_id: vault.id.clone(),
                phase: "words".into(),
                indexed: 0,
                total: 0,
                embedded: 0,
                embeddable: 0,
                model: String::new(),
                sentence: String::new(),
            });
            let (work, receiver) = mpsc::unbounded_channel();
            receivers.push(receiver);
            registry().insert(
                vault.id.clone(),
                Slot {
                    vault: vault.clone(),
                    index,
                    progress,
                    search,
                    heads: Arc::new(HashMap::new()),
                    work,
                },
            );
        }
        let on = |vault: &Vault, name: &str| NoteSpaceRefReq {
            vault_id: vault.id.clone(),
            space_id: ids[format!("spaces/{name}.md").as_str()].clone(),
        };
        let listed = |vault_ids: Vec<String>, spaces: Vec<NoteSpaceRefReq>| {
            let a = a.clone();
            async move {
                let req = NoteQueryReq {
                    space_terms: true,
                    sort: None,
                    vault_ids,
                    include_private: false,
                    text: None,
                    hide_service_files: false,
                    tags: BTreeMap::new(),
                    spaces,
                    origin: None,
                    flags: Vec::new(),
                    offset: 0,
                    limit: 100,
                };
                let answer =
                    crate::notes_ipc::project_vaults(&crate::ipc::DesktopPlatform, &a, &req)
                        .await
                        .expect("list");
                let mut titles: Vec<_> = answer.rows.into_iter().map(|row| row.title).collect();
                titles.sort();
                (titles, answer.notice)
            }
        };
        let list = |vault_ids: Vec<String>, spaces: Vec<NoteSpaceRefReq>| {
            let listed = &listed;
            async move {
                let (titles, notice) = listed(vault_ids, spaces).await;
                assert_eq!(notice, None);
                titles
            }
        };
        let both = vec![a.id.clone(), b.id.clone()];

        // Each drive through its own space.
        assert_eq!(
            list(both.clone(), vec![on(&a, "x"), on(&b, "y")]).await,
            ["A a1", "A a2", "B b"]
        );
        // One space still narrows every selected drive (FR-629).
        assert_eq!(
            list(both.clone(), vec![on(&a, "x")]).await,
            ["A a1", "A a2", "B a"]
        );
        // Two spaces on one drive: that drive, and the drive with none, through
        // both.
        assert_eq!(
            list(both.clone(), vec![on(&a, "x"), on(&a, "z")]).await,
            ["A a1", "A a2", "A c", "B a", "B c"]
        );
        // A capped space keeps its cap beside another drive's space…
        assert_eq!(
            list(both.clone(), vec![on(&a, "cap"), on(&b, "y")]).await,
            ["A a1", "B b"]
        );
        // …and beside another space on its own drive, where the union caps
        // each space on its own rather than the whole.
        assert_eq!(
            list(vec![a.id.clone()], vec![on(&a, "cap"), on(&a, "z")]).await,
            ["A a1", "A c"]
        );
        // Nothing selected: a scope on B searches B alone, not the active A.
        assert_eq!(list(Vec::new(), vec![on(&b, "y")]).await, ["B b"]);

        // A space that cannot be read keeps only the drive it narrows out of
        // the list, and says so by name; the other drive lists as usual.
        let gone = NoteSpaceRefReq {
            vault_id: b.id.clone(),
            space_id: "gone".to_owned(),
        };
        let (titles, notice) = listed(both.clone(), vec![on(&a, "x"), gone.clone()]).await;
        assert_eq!(titles, ["A a1", "A a2"]);
        let notice = notice.expect("B's absence is said");
        assert!(
            notice.contains("Archive") && notice.contains("gone"),
            "names the drive and the space: {notice}"
        );
        // A space on a drive nobody searches narrows nothing, so it cannot
        // fail the list either.
        assert_eq!(
            list(vec![a.id.clone()], vec![on(&a, "x"), gone]).await,
            ["A a1", "A a2"]
        );

        registry().remove(&a.id);
        registry().remove(&b.id);
        drop(receivers);
        std::fs::remove_dir_all(a.root).expect("a cleanup");
        std::fs::remove_dir_all(b.root).expect("b cleanup");
    }

    /// A list whose words the index could not look up says so: for what is asked,
    /// for what two spaces ask between them, and beside another drive's. Once
    /// the index is made anew it says nothing.
    #[cfg(desktop)]
    #[tokio::test]
    async fn a_list_says_that_its_index_could_not_be_read() {
        use keeper_notes::vm::{NoteQueryReq, NoteSpaceRefReq};
        let vaults = ["unread-a", "unread-b"].map(|tag| {
            let mut vault = test_vault(tag);
            vault.id = crate::ids::new_ulid();
            vault
        });
        let [a, b] = &vaults;
        let mut receivers = Vec::new();
        for vault in &vaults {
            let space = |id: &str| {
                format!("---\nid: {id}\nkeeper:\n  space: tag:sea\n  text: tide\n---\n# {id}\n")
            };
            let files = [
                ("spaces/one.md", space("one")),
                ("spaces/two.md", space("two")),
                (
                    "a.md",
                    "---\nid: a\ntags: [sea]\n---\n# Harbour\n\nThe tide is low.\n".to_owned(),
                ),
            ];
            let entries = files.map(|(rel, text)| {
                write_note(vault, rel, &text).expect("fixture note");
                index_written(rel, &text, &vault.spaces_prefix())
            });
            let index = IndexBuilder::from_entries(entries.into()).snapshot();
            let (work, receiver) = mpsc::unbounded_channel();
            receivers.push(receiver);
            let slot = Slot {
                vault: vault.clone(),
                index: watch::channel(index).1,
                progress: watch::channel(NoteIndexProgressVm {
                    vault_id: vault.id.clone(),
                    scanned: 0,
                    total_estimate: 0,
                    phase: "ready".into(),
                })
                .1,
                search: watch::channel(NoteSearchStateVm {
                    vault_id: vault.id.clone(),
                    phase: "words".into(),
                    indexed: 0,
                    total: 0,
                    embedded: 0,
                    embeddable: 0,
                    model: String::new(),
                    sentence: String::new(),
                })
                .1,
                heads: Arc::new(HashMap::new()),
                work,
            };
            registry().insert(vault.id.clone(), slot);
        }
        let file = |vault: &Vault| vault.keeper_dir().join(SEARCH_DB_FILE);
        for vault in &vaults {
            std::fs::create_dir_all(vault.keeper_dir()).expect("directory");
            std::fs::write(file(vault), [7; 9_000]).expect("no index");
        }
        // Each space's id as the index assigns it.
        let id_of = |space: &str| {
            let (at, held) = (format!("spaces/{space}.md"), snapshot(&a.id));
            let held = held.expect("a snapshot");
            let entry = held.entries().iter().find(|entry| entry.path == at);
            entry.expect("a space").id.clone()
        };
        let notice = |drives: &[&Vault], text: Option<&str>, spaces: &[&str]| {
            let req = NoteQueryReq {
                space_terms: true,
                sort: None,
                vault_ids: drives.iter().map(|vault| vault.id.clone()).collect(),
                include_private: false,
                text: text.map(str::to_owned),
                hide_service_files: false,
                tags: BTreeMap::new(),
                spaces: spaces
                    .iter()
                    .map(|space| NoteSpaceRefReq {
                        vault_id: a.id.clone(),
                        space_id: id_of(space),
                    })
                    .collect(),
                origin: None,
                flags: Vec::new(),
                offset: 0,
                limit: 100,
            };
            async move {
                crate::notes_ipc::project_vaults(&crate::ipc::DesktopPlatform, a, &req)
                    .await
                    .expect("list")
                    .notice
                    .unwrap_or_default()
            }
        };
        let said = "The search index could not be read, so what the notes say was not searched \
                    — rebuild the index.";
        assert_eq!(notice(&[a], Some("tide"), &[]).await, said);
        assert_eq!(notice(&[a], None, &["one", "two"]).await, said);
        assert_eq!(notice(&[a, b], Some("tide"), &[]).await, said, "once");
        assert_eq!(notice(&[a], None, &[]).await, "", "nothing was asked of it");

        let anew = || {
            for vault in &vaults {
                let writer: SearchWriter = Arc::new(Mutex::new(None));
                discard_indexes(&vault.keeper_dir(), &vault.id, &writer);
            }
        };
        anew();
        // Damaged further in: it opens, and does not answer.
        let whole = std::fs::read(file(a)).expect("the index");
        let answers = |pages: usize| {
            let mut bytes = whole.clone();
            let from = bytes.len() - pages * 4096;
            bytes[from..].fill(0xA5);
            std::fs::write(file(a), bytes).expect("the damage");
            let reader = SearchIndex::open_read_only(&file(a)).ok()?;
            Some(reader.query("tide", 10).is_ok())
        };
        let damaged = (1..whole.len() / 4096).find(|pages| answers(*pages) == Some(false));
        assert!(damaged.is_some(), "one that opens and does not answer");
        assert_eq!(notice(&[a], Some("tide"), &[]).await, said);
        assert_eq!(notice(&[a], None, &["one", "two"]).await, said);

        anew();
        for spaces in [&[][..], &["one", "two"]] {
            assert!(!notice(&[a, b], Some("tide"), spaces).await.contains(said));
        }
        for vault in vaults {
            registry().remove(&vault.id);
            std::fs::remove_dir_all(vault.root).expect("cleanup");
        }
        drop(receivers);
    }

    /// An index that could not be opened or made is filled with every note once
    /// it can be, though only one of them is told to have changed.
    #[tokio::test]
    async fn an_index_that_opens_later_holds_every_note() {
        let vault = test_vault("opens-later");
        let mut state = ReconcilerState::default();
        for (at, name) in ["a.md", "b.md"].into_iter().enumerate() {
            let text = "The tide is low.";
            std::fs::write(vault.join(name), text).expect("a note");
            let entry = entry(name, stat(text.len() as u64, 1, at as u64));
            state.entries.insert(name.to_owned(), entry);
        }
        let all = LeftOut::default();
        let writer: SearchWriter = Arc::new(Mutex::new(None));
        let (progress, shown) = watch::channel(NoteSearchStateVm {
            vault_id: vault.id.clone(),
            phase: "indexing".to_owned(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: String::new(),
        });
        // A folder stands where the file is to be.
        let file = vault.keeper_dir().join(SEARCH_DB_FILE);
        std::fs::create_dir_all(&file).expect("in the way");
        assert!(!sync_search(&vault, &all, &state, &writer, &progress, None, false).await);
        assert_eq!(shown.borrow().phase, "refused");
        std::fs::remove_dir(&file).expect("out of the way");
        let changed = SearchChange::Replace(
            Box::new(state.entries["a.md"].clone()),
            "The tide is low.".to_owned(),
        );
        let changes = Some(vec![changed]);
        assert!(sync_search(&vault, &all, &state, &writer, &progress, changes, true).await);
        assert_eq!(shown.borrow().phase, "words");
        let reader = SearchIndex::open_read_only(&file).expect("the index");
        assert_eq!(reader.query("tide", 10).expect("words").len(), 2);
        drop(reader);
        *writer.lock().expect("lock") = None;
        std::fs::remove_dir_all(vault.root).expect("cleanup");
    }

    /// A rebuild by hand closes the index, lets both caches go and leaves an
    /// empty index held, whatever was there.
    #[test]
    fn a_rebuild_makes_the_search_index_anew() {
        let vault = test_vault("rebuild");
        let (dir, id) = (vault.keeper_dir(), vault.id.clone());
        std::fs::create_dir_all(&dir).expect("directory");
        let file = dir.join(SEARCH_DB_FILE);
        let mut index = SearchIndex::open(&file, &id).expect("index");
        index
            .replace_note(&NoteDoc {
                id: "a",
                path: "a.md",
                title: "a",
                tags: &[],
                fields: &BTreeMap::new(),
                body: "tide",
                stat: None,
            })
            .expect("a note");
        let writer: SearchWriter = Arc::new(Mutex::new(Some(index)));
        for left in [None, Some([7_u8; 9_000])] {
            std::fs::write(dir.join("index.json"), "{}").expect("the other cache");
            if let Some(bytes) = left {
                *writer.lock().expect("lock") = None;
                std::fs::write(&file, bytes).expect("no index");
            }
            discard_indexes(&dir, &id, &writer);
            assert!(!dir.join("index.json").exists());
            let held = writer.lock().expect("lock");
            let stats = held.as_ref().expect("held").stats().expect("stats");
            assert_eq!(stats.notes, 0);
            let mut names: Vec<_> = std::fs::read_dir(&dir)
                .expect("directory")
                .map(|file| file.expect("file").file_name())
                .collect();
            names.sort();
            let sides = ["", "-shm", "-wal"]
                .map(|side| std::ffi::OsString::from(format!("{SEARCH_DB_FILE}{side}")));
            assert_eq!(names, sides, "and no other file");
        }
        *writer.lock().expect("lock") = None;
        std::fs::remove_dir_all(vault.root).expect("cleanup");
    }

    fn stat(size: u64, mtime_ns: i128, ino: u64) -> FileStat {
        FileStat {
            size,
            mtime_ns,
            ino,
        }
    }

    fn entry(path: &str, stat: FileStat) -> IndexEntry {
        IndexEntry {
            id: format!("path:{path}"),
            path: path.to_owned(),
            title: path.to_owned(),
            size: stat.size,
            mtime_ns: stat.mtime_ns,
            ino: stat.ino,
            created_ms: 0,
            updated_ms: 0,
            tags: Vec::new(),
            fields: BTreeMap::new(),
            links: Vec::new(),
            link_predicates: Default::default(),
            flags: Vec::new(),
            snippet: String::new(),
            order: keeper_notes::order::NoteOrder::default(),
        }
    }

    #[tokio::test]
    async fn search_keeps_a_renamed_id_when_the_old_path_removal_arrives_last() {
        let vault = test_vault("search-rename");
        let all = LeftOut::default();
        let text = "Taxes belong in the body, far from the note title.";
        let mut original = entry("z.md", stat(text.len() as u64, 1, 1));
        original.id = "stable-note".to_owned();
        std::fs::write(vault.join("z.md"), text).expect("write source");
        let mut state = ReconcilerState::default();
        state
            .entries
            .insert(original.path.clone(), original.clone());
        let writer = Arc::new(Mutex::new(None));
        let (progress, _receiver) = watch::channel(NoteSearchStateVm {
            vault_id: vault.id.clone(),
            phase: "indexing".to_owned(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: String::new(),
        });
        sync_search(&vault, &all, &state, &writer, &progress, None, false).await;
        let query = || {
            SearchIndex::open_read_only(&vault.keeper_dir().join(SEARCH_DB_FILE))
                .expect("read search")
                .query("taxes", 10)
                .expect("query")
        };
        assert_eq!(query()[0].note_id, "stable-note");

        let mut renamed = original.clone();
        renamed.path = "a.md".to_owned();
        state.entries.clear();
        state.entries.insert(renamed.path.clone(), renamed.clone());
        sync_search(
            &vault,
            &all,
            &state,
            &writer,
            &progress,
            Some(vec![
                SearchChange::Replace(Box::new(renamed), text.to_owned()),
                SearchChange::Remove(original.id.clone()),
            ]),
            false,
        )
        .await;
        assert_eq!(query()[0].note_id, "stable-note");

        state.entries.clear();
        sync_search(
            &vault,
            &all,
            &state,
            &writer,
            &progress,
            Some(vec![SearchChange::Remove(original.id)]),
            false,
        )
        .await;
        assert!(query().is_empty());
        drop(writer);
        std::fs::remove_dir_all(&vault.root).expect("remove vault");
    }

    /// E02-REQ-23, E02-REQ-24: the index of a drive's notes goes by the drive's
    /// list too. A folder left out keeps its notes' names, one left out of the
    /// meaning its words, and neither a vector; let in again both are as before.
    #[tokio::test]
    async fn a_drive_s_notes_are_left_out_of_their_own_index_too() {
        let mut vault = test_vault("search-left-out");
        vault.config.subfolder = "wiki".to_owned();
        let mut state = ReconcilerState::default();
        for (n, path, title) in [
            (1, "private/a.md", "Alder"),
            (2, "drafts/b.md", "Birch"),
            (3, "c.md", "Cedar"),
        ] {
            let text = "Taxes belong in the body, far from the title.";
            let mut note = entry(path, stat(text.len() as u64, n, n as u64));
            note.id = path.to_owned();
            note.title = title.to_owned();
            if n == 3 {
                note.tags = vec!["life/health".to_owned()];
            }
            let file = vault.join(path);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
            std::fs::write(file, text).expect("write source");
            state.entries.insert(note.path.clone(), note);
        }
        let writer: SearchWriter = Arc::new(Mutex::new(None));
        let (progress, _receiver) = watch::channel(NoteSearchStateVm {
            vault_id: vault.id.clone(),
            phase: "indexing".to_owned(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: String::new(),
        });
        let found = |text: &str| {
            let guard = writer.lock().expect("lock");
            let hits = guard.as_ref().expect("an index").query(text, 10);
            let mut ids: Vec<_> = hits
                .expect("query")
                .into_iter()
                .map(|h| h.note_id)
                .collect();
            ids.sort();
            ids.dedup();
            ids
        };
        let embed = || {
            let mut guard = writer.lock().expect("lock");
            let index = guard.as_mut().expect("an index");
            let pending = index.chunks_without_vectors("m", 50).expect("pending");
            let rows: Vec<_> = pending
                .into_iter()
                .map(|chunk| (chunk.rowid, chunk.text_hash, vec![1.0, 0.0]))
                .collect();
            index.put_vectors("m", &rows).expect("stored");
            let near = index.cosine_top_k("m", &[1.0, 0.0], 50).expect("nearest");
            let mut ids: Vec<_> = near.into_iter().map(|hit| hit.note_id).collect();
            ids.sort();
            ids.dedup();
            ids
        };
        let all = ["c.md", "drafts/b.md", "private/a.md"];
        let none = LeftOut::default();
        let by = |document: &str, tagged: &[&str]| {
            let tagged = tagged
                .iter()
                .map(|path| ((*path).to_owned(), SearchLeaves::Name));
            LeftOut::of(NoteRules {
                document: document.to_owned(),
                tagged: tagged.collect(),
            })
            .expect("rules")
        };
        assert!(sync_search(&vault, &none, &state, &writer, &progress, None, false).await);
        assert_eq!(
            (found("taxes"), embed()),
            (
                all.map(str::to_owned).to_vec(),
                all.map(str::to_owned).to_vec()
            )
        );

        let rules = "version = 1\n[words]\nexclude = [\"wiki/private\"]\n\
             [meaning]\nexclude = [\"wiki/drafts\"]\n";
        let rules = by(rules, &[]);
        assert!(sync_search(&vault, &rules, &state, &writer, &progress, None, false).await);
        assert_eq!(found("taxes"), ["c.md", "drafts/b.md"]);
        assert_eq!(found("alder"), ["private/a.md"], "its name still is found");
        assert_eq!(embed(), ["c.md"]);
        // An edit changes nothing of that.
        let edited = state.entries["private/a.md"].clone();
        let edit = SearchChange::Replace(Box::new(edited), "Taxes again, and more.".to_owned());
        let edit = Some(vec![edit]);
        assert!(sync_search(&vault, &rules, &state, &writer, &progress, edit, false).await);
        assert_eq!((found("taxes").len(), embed().len()), (2, 1));

        let tagged = "version = 1\n[words]\nexclude = [\"tag:life\"]\n";
        // One by its own tag, one by the map's alone.
        let tagged = by(tagged, &["wiki/drafts/b.md"]);
        assert!(sync_search(&vault, &tagged, &state, &writer, &progress, None, false).await);
        assert_eq!(found("taxes"), ["private/a.md"]);
        assert_eq!(embed(), ["private/a.md"]);
        assert!(vault.join("private/a.md").exists(), "no file goes");

        vault.config.subfolder = "temp/wiki".to_owned();
        assert!(sync_search(&vault, &none, &state, &writer, &progress, None, false).await);
        assert!(found("taxes").is_empty() && found("alder").is_empty());
        std::fs::remove_dir_all(&vault.root).expect("remove vault");
    }

    /// Every predicate spelling reaches the panel, and each reaches it under
    /// the key the reader looks it up with.
    ///
    /// This is the whole of the reported defect, in one test. keeper carried one
    /// attribute, `reference="x"`, keyed by the RAW target the author typed,
    /// and read it back with `link_key`-folded keys — so nothing ever matched
    /// unless the target was already lowercase and extensionless. And the word
    /// it looked for is not the word the owner's drives write: their registry
    /// declares `rel=`, and there are 45 of those against zero `reference=`.
    /// Either bug alone renders nothing.
    ///
    /// The spellings the owner's notes actually carry — kramdown's `:local`, a
    /// bare property name, a colon-keyed pair holding a literal, and any of
    /// them behind the emphasis markers that close the link — are asserted
    /// through that same folded key here. A parser that learns a new token and
    /// an index that keys it differently is the identical bug a second time.
    #[test]
    fn every_predicate_spelling_lands_under_the_folded_key() {
        let entry = index_written(
            "10-notes/a.md",
            "---\ntype: Note\n---\n\
             The drive's own spelling: [B](B.md){rel=\"cites\"}\n\
             keeper's older one: [C](C.md){reference=\"supports\"}\n\
             A CURIE beside a legacy word: [D](D.md){rel=\"index\", schema:about}\n\
             Nothing at all: [E](E.md)\n\
             The default vocabulary: [F](F.md){ :cites }\n\
             A bare property name: [G](G.md){ cites }\n\
             A pair holding a literal: [H](H.md){ :type=\"Metric\" }\n\
             Behind the emphasis: **[I](I.md)**{ :depends_on }\n",
            "spaces/",
        );

        let at = |target: &str| {
            entry
                .link_predicates
                .get(&keeper_notes::index::link_key(target))
                .cloned()
                .unwrap_or_default()
        };

        // `B.md` is exactly the target that never matched before: the raw
        // spelling has an extension and a capital.
        assert_eq!(at("B.md"), ["cites"], "the drive's own rel= must land");
        assert_eq!(at("C.md"), ["supports"], "and keeper's older reference=");
        // Modern tokens keep the order the author wrote; a legacy `rel=` name
        // is appended after them, even when the author wrote it first. It is a
        // stated limitation of the compatibility shim rather than a precedence
        // keeper invented: `RawLink` keeps pairs and tokens in two vectors, so
        // the interleaving of `{rel="index", schema:about}` is not recoverable,
        // and inverting that shape to serve a rare mixed block would cost every
        // ordinary link. Pinned here so a reordering shows up as this test
        // failing rather than as chips silently swapping in the panel.
        assert_eq!(
            at("D.md"),
            ["schema:about", "index"],
            "tokens in written order, the legacy value appended"
        );
        assert!(
            !entry
                .link_predicates
                .contains_key(&keeper_notes::index::link_key("E.md")),
            "a link with nothing on it must not appear in the map at all"
        );
        // The colon is stripped rather than carried, so the empty prefix, the
        // bare property and `rel="cites"` arrive as ONE spelling. Keeping it
        // would let the panel show `cites` and `:cites` as two relationships
        // and a graph query match only one of them.
        assert_eq!(
            at("F.md"),
            ["cites"],
            "kramdown's `:local` names a predicate"
        );
        assert_eq!(at("G.md"), ["cites"], "and so does a bare property name");
        // What annotates the edge is the KEY; `Metric` is the object and stays
        // in `attrs`. Projecting the value here would put a datum where a
        // relationship goes — `Metric` is not something one note does to another.
        assert_eq!(
            at("H.md"),
            ["type"],
            "a colon-keyed pair predicates by its key"
        );
        // The owner's own line is `**[x](y)**{ :depends_on }`. Demanding that
        // the block touch the closing `)` is what made their common case — the
        // bolded link — read as unsupported.
        assert_eq!(
            at("I.md"),
            ["depends_on"],
            "an attribute block after the emphasis that closes the link"
        );
    }

    /// A directory tree in memory that records every directory the walk listed.
    ///
    /// The record is the point: `.obsidian/` being skipped *before descent* is a
    /// syscall that never happens, and a real filesystem cannot be asked about a
    /// call nobody made.
    struct FakeWalk {
        tree: HashMap<String, Vec<WalkEntry>>,
        listed: Vec<String>,
    }

    impl FakeWalk {
        fn new(dirs: &[(&str, &[(&str, bool)])]) -> Self {
            let tree = dirs
                .iter()
                .map(|(dir, entries)| {
                    let entries = entries
                        .iter()
                        .map(|(name, is_dir)| WalkEntry {
                            name: (*name).to_owned(),
                            is_dir: *is_dir,
                            is_file: !*is_dir,
                            stat: stat(1, 1, 1),
                        })
                        .collect();
                    ((*dir).to_owned(), entries)
                })
                .collect();
            Self {
                tree,
                listed: Vec::new(),
            }
        }
    }

    impl VaultWalk for FakeWalk {
        fn list(&mut self, rel: &str) -> std::io::Result<Vec<WalkEntry>> {
            self.listed.push(rel.to_owned());
            Ok(self.tree.get(rel).cloned().unwrap_or_default())
        }
    }

    #[test]
    fn obsidian_is_never_listed_and_its_notes_never_reach_the_index() {
        let mut fs = FakeWalk::new(&[
            (
                "",
                &[
                    ("note.md", false),
                    (OBSIDIAN_DIR, true),
                    (KEEPER_DIR, true),
                    ("journal", true),
                ],
            ),
            ("journal", &[("2026-08-02.md", false)]),
            // Populated precisely so a walk that descended would find these and
            // the assertions below would fail loudly.
            (
                OBSIDIAN_DIR,
                &[("workspace.json", false), ("plugins.md", false)],
            ),
            (KEEPER_DIR, &[("index.json", false)]),
        ]);
        let excludes = ExcludeSet::new(&[]).expect("built-in excludes");
        let found = walk(&mut fs, &excludes);

        assert!(
            !fs.listed.iter().any(|dir| dir == OBSIDIAN_DIR),
            "the walk listed .obsidian/, so it was opened before it was refused: {:?}",
            fs.listed
        );
        assert!(
            !fs.listed.iter().any(|dir| dir == KEEPER_DIR),
            "the walk listed .keeper/, which is keeper's cache and not vault content"
        );
        let paths: Vec<&str> = found.iter().map(|seen| seen.rel.as_str()).collect();
        assert!(paths.contains(&"note.md"), "a root note is indexed");
        assert!(
            paths.contains(&"journal/2026-08-02.md"),
            "an ordinary subdirectory is still descended into"
        );
        assert!(
            !paths.iter().any(|path| path.contains(OBSIDIAN_DIR)),
            "a note inside .obsidian/ reached the index: {paths:?}"
        );
    }

    #[test]
    fn a_matching_stat_adopts_the_cached_parse_and_a_mismatch_re_parses() {
        let cached = vec![
            entry("kept.md", stat(10, 100, 7)),
            entry("changed.md", stat(10, 100, 7)),
            entry("gone.md", stat(10, 100, 7)),
        ];
        let seen = vec![
            Seen {
                rel: "kept.md".to_owned(),
                stat: stat(10, 100, 7),
            },
            // One byte longer: the same note, re-parsed.
            Seen {
                rel: "changed.md".to_owned(),
                stat: stat(11, 100, 7),
            },
            Seen {
                rel: "new.md".to_owned(),
                stat: stat(4, 200, 9),
            },
        ];
        let plan = plan_scan(cached, seen);

        let adopted: Vec<&str> = plan.adopt.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            adopted,
            ["kept.md"],
            "only the vouched-for entry is adopted"
        );
        let mut parsed: Vec<&str> = plan.parse.iter().map(|s| s.rel.as_str()).collect();
        parsed.sort_unstable();
        assert_eq!(
            parsed,
            ["changed.md", "new.md"],
            "a changed note and an unknown one are both read"
        );
        assert!(
            !plan.adopt.iter().any(|e| e.path == "gone.md"),
            "an entry whose file is gone is dropped, not carried forward"
        );
    }

    #[test]
    fn a_mismatched_inode_re_parses_even_when_size_and_mtime_agree() {
        // A rename-into-place from another editor can keep size and mtime and
        // change the inode. Without the inode the cache would adopt a parse of
        // bytes that are no longer there.
        let plan = plan_scan(
            vec![entry("note.md", stat(10, 100, 7))],
            vec![Seen {
                rel: "note.md".to_owned(),
                stat: stat(10, 100, 8),
            }],
        );
        assert!(plan.adopt.is_empty());
        assert_eq!(plan.parse.len(), 1);
    }

    #[test]
    fn a_corrupt_or_foreign_cache_takes_the_discard_and_rescan_branch() {
        let good = serde_json::to_vec(&IndexCache {
            schema: INDEX_SCHEMA,
            vault_id: "01VAULT".to_owned(),
            spaces_prefix: "spaces/".into(),
            built_ms: 1,
            entries: vec![entry("note.md", stat(1, 1, 1))],
            files: BTreeMap::new(),
        })
        .expect("a cache serializes");
        assert!(
            adopt_cache(&good, "01VAULT", "spaces/").is_some(),
            "a well-formed cache for this vault is adopted"
        );

        // Truncated to half its bytes: rebuilt silently.
        assert!(adopt_cache(&good[..good.len() / 2], "01VAULT", "spaces/").is_none());
        // Not JSON at all.
        assert!(adopt_cache(b"", "01VAULT", "spaces/").is_none());
        assert!(adopt_cache(b"not json", "01VAULT", "spaces/").is_none());
        // The right shape, a schema this build does not know.
        let stale = serde_json::to_vec(&IndexCache {
            schema: INDEX_SCHEMA + 1,
            vault_id: "01VAULT".to_owned(),
            spaces_prefix: "spaces/".into(),
            built_ms: 1,
            entries: Vec::new(),
            files: BTreeMap::new(),
        })
        .expect("a cache serializes");
        assert!(adopt_cache(&stale, "01VAULT", "spaces/").is_none());
        // A cache copied from another machine names another vault.
        assert!(
            adopt_cache(&good, "01OTHERVAULT", "spaces/").is_none(),
            "a cache for a different vault is rejected rather than trusted"
        );
        // The right type with a missing field.
        assert!(adopt_cache(br#"{"schema":1}"#, "01VAULT", "spaces/").is_none());
    }

    #[test]
    fn raw_markdown_snippet_caches_are_rebuilt_on_upgrade() {
        let mut old_entry = entry("note.md", stat(1, 1, 1));
        old_entry.snippet = "**raw markdown**".to_owned();
        let old_cache = serde_json::to_vec(&IndexCache {
            schema: 4,
            vault_id: "01VAULT".to_owned(),
            spaces_prefix: "spaces/".into(),
            built_ms: 1,
            entries: vec![old_entry],
            files: BTreeMap::new(),
        })
        .expect("old cache serializes");
        assert!(
            adopt_cache(&old_cache, "01VAULT", "spaces/").is_none(),
            "unchanged notes must not retain raw markdown previews after upgrade"
        );
    }

    #[test]
    fn a_conflict_copy_is_recognised_and_an_ordinary_hyphenated_note_is_not() {
        assert_eq!(
            conflict_origin("Vault as a lens.sync-conflict-20260802-120000-laptop.md").as_deref(),
            Some("Vault as a lens.md")
        );
        assert_eq!(
            conflict_origin("journal/2026-08-02.sync-conflict-20260802-120000-mini.md").as_deref(),
            Some("journal/2026-08-02.md"),
            "the canonical note keeps its directory"
        );
        // The shape the engine actually writes, built by the engine's own
        // function so this cannot drift from AD-43.
        let name = keeper_paths::conflict::conflict_name(
            Path::new("note.md"),
            "20260802-120000",
            "laptop",
        );
        let name = name.to_str().expect("a UTF-8 input yields a UTF-8 name");
        assert_eq!(conflict_origin(name).as_deref(), Some("note.md"));

        // Ordinary notes, including ones with hyphens, dates and the words
        // themselves in the name.
        assert!(conflict_origin("2026-08-02-sync-conflict-notes.md").is_none());
        assert!(conflict_origin("journal/2026-08-02.md").is_none());
        assert!(conflict_origin("my-sync-conflict-policy.md").is_none());
        assert!(conflict_origin("note.md").is_none());
        assert!(conflict_origin(".hidden.md").is_none());
    }

    #[test]
    fn the_coalescer_emits_once_for_a_burst_on_one_path() {
        let mut coalescer = Coalescer::default();
        let start = Instant::now();
        for step in 0..5 {
            coalescer.push(
                "note.md".to_owned(),
                start + Duration::from_millis(step * 20),
            );
        }
        let last_push = start + Duration::from_millis(80);
        assert!(
            !coalescer.is_due(last_push),
            "every push slid the window, so it is not due at the last push"
        );
        assert!(coalescer.is_due(last_push + COALESCE_WINDOW));
        assert_eq!(
            coalescer.take(),
            vec!["note.md".to_owned()],
            "five writes to one note cost exactly one re-read"
        );
        assert!(
            !coalescer.is_due(start + Duration::from_secs(10)),
            "a taken batch closes the window"
        );
    }

    #[test]
    fn the_coalescer_keeps_every_distinct_path_in_one_batch() {
        let mut coalescer = Coalescer::default();
        let start = Instant::now();
        coalescer.push("a.md".to_owned(), start);
        coalescer.push("b.md".to_owned(), start);
        coalescer.push("a.md".to_owned(), start);
        assert_eq!(coalescer.take(), vec!["a.md".to_owned(), "b.md".to_owned()]);
    }

    #[test]
    fn containment_refuses_traversal_an_absolute_path_and_an_escaping_symlink() {
        let vault = test_vault("contain");

        // `..` in any position.
        assert!(contained(&vault, "../outside.md").is_err());
        assert!(contained(&vault, "notes/../../outside.md").is_err());
        // An absolute path.
        assert!(contained(&vault, "/etc/passwd").is_err());
        // keeper's and Obsidian's own directories.
        assert!(contained(&vault, ".obsidian/workspace.json").is_err());
        assert!(contained(&vault, ".keeper/index.json").is_err());
        // A NUL, which some filesystems truncate at.
        assert!(contained(&vault, "note\0.md").is_err());
        assert!(contained(&vault, "").is_err());
        // An ordinary note resolves.
        assert_eq!(
            contained(&vault, "journal/2026-08-02.md").expect("a vault path resolves"),
            vault.root.join("journal/2026-08-02.md")
        );

        // A symlink inside the vault pointing out of it passes the lexical check
        // — every component is a plain name — and is refused by the
        // canonicalizing check the protocol handler applies.
        #[cfg(unix)]
        if let Some(parent) = vault.root.parent() {
            let outside = parent.join(format!("outside-{}.md", std::process::id()));
            std::fs::write(&outside, b"not yours").expect("write the file outside");
            let link = vault.root.join("escape.md");
            std::os::unix::fs::symlink(&outside, &link).expect("symlink");
            let lexical = contained(&vault, "escape.md").expect("lexically fine");
            let canonical = lexical.canonicalize().expect("the link resolves");
            assert!(
                !canonical.starts_with(&vault.root),
                "a symlink out of the vault must not canonicalize inside it"
            );
            assert!(
                crate::note_protocol::contained_read(&vault, "escape.md").is_none(),
                "the protocol handler's containment check must refuse an escaping symlink"
            );
            let _ = std::fs::remove_file(&outside);
        }
        let _ = std::fs::remove_dir_all(&vault.root);
    }

    #[test]
    fn an_attachment_name_collides_into_a_counter() {
        assert_eq!(unique_name("shot.png", &[]), "shot.png");
        assert_eq!(
            unique_name("shot.png", &["shot.png".to_owned()]),
            "shot-2.png"
        );
        assert_eq!(
            unique_name(
                "shot.png",
                &["shot.png".to_owned(), "shot-2.png".to_owned()]
            ),
            "shot-3.png"
        );
        // The vault syncs to case-insensitive filesystems, so a differently
        // cased sibling is still a collision.
        assert_eq!(
            unique_name("Shot.png", &["shot.png".to_owned()]),
            "Shot-2.png"
        );
        // A page of Keeperbook stays one.
        assert_eq!(
            unique_name("Ridge.page.html", &["Ridge.page.html".to_owned()]),
            "Ridge-2.page.html"
        );
        // A dotfile has no extension to preserve.
        assert_eq!(
            unique_name(".gitkeep", &[".gitkeep".to_owned()]),
            ".gitkeep-2"
        );
    }

    #[test]
    fn a_unified_diff_parses_into_hunks() {
        let diff = concat!(
            "diff --git a/notes/a.md b/notes/a.md\n",
            "index 1111111..2222222 100644\n",
            "--- a/notes/a.md\n",
            "+++ b/notes/a.md\n",
            "@@ -1,3 +1,4 @@\n",
            " first\n",
            "-second\n",
            "+second edited\n",
            "+third\n",
            "@@ -10 +11,2 @@ context\n",
            "+appended\n",
        );
        let hunks = parse_hunks(diff);
        assert_eq!(hunks.len(), 2);
        assert_eq!(
            (
                hunks[0].old_start,
                hunks[0].old_lines,
                hunks[0].new_start,
                hunks[0].new_lines
            ),
            (1, 3, 1, 4)
        );
        assert!(hunks[0].text.contains("+second edited"));
        assert!(
            !hunks[0].text.contains("diff --git"),
            "the file header belongs to no hunk"
        );
        // A bare `-10` is a one-line span.
        assert_eq!((hunks[1].old_start, hunks[1].old_lines), (10, 1));
        assert_eq!((hunks[1].new_start, hunks[1].new_lines), (11, 2));
    }

    #[test]
    fn a_head_revision_from_another_device_or_an_agent_is_foreign() {
        let mut head = HeadRevision {
            rev: "abc".to_owned(),
            origin: "local".to_owned(),
        };
        assert!(!head.is_foreign());
        for origin in ["agent", "remote", "unknown"] {
            head.origin = origin.to_owned();
            assert!(head.is_foreign(), "{origin} must count as foreign");
        }
    }

    #[test]
    fn a_content_rev_tracks_the_bytes_and_nothing_else() {
        assert_eq!(content_rev("hello"), content_rev("hello"));
        assert_ne!(content_rev("hello"), content_rev("hello "));
        assert_ne!(content_rev(""), content_rev("a"));
    }

    #[test]
    fn an_asset_url_percent_encodes_every_segment_and_keeps_the_separators() {
        assert_eq!(
            asset_url("01VAULT", "attachments/a b.png"),
            "keeper-note://01VAULT/attachments/a%20b.png"
        );
        assert_eq!(
            asset_url("01VAULT", "attachments/../etc/passwd"),
            "keeper-note://01VAULT/attachments/%2E%2E/etc/passwd",
            "a traversal attempt survives as text and is refused on resolution"
        );
    }

    /// A `Platform` whose data dir is a scratch tree of the test's own, so a
    /// list that reads settings reads the defaults, never the user's registry.
    struct ScratchPlatform {
        data_dir: PathBuf,
    }

    impl keeper_core::platform::Platform for ScratchPlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(self.data_dir.clone())
        }
        fn keychain_set(&self, _key: &str, _value: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn keychain_get(&self, _key: &str) -> Result<Option<String>, CoreError> {
            Ok(None)
        }
        fn keychain_delete(&self, _key: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn open_url(&self, _url: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn notify(
            &self,
            _title: &str,
            _body: &str,
            _target: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
            Err(CoreError::Unsupported("unused".to_owned()))
        }
        fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    /// AD-303: with service files hidden, the plain list withholds a space
    /// definition and counts it; turning the toggle off shows it; inside a space
    /// whose query admits it, nothing is withheld.
    #[tokio::test]
    async fn a_space_definition_is_a_service_file_of_the_plain_list_only() {
        use keeper_notes::vm::{NoteQueryReq, NoteSpaceRefReq};
        let mut vault = test_vault("space-service-file");
        vault.id = crate::ids::new_ulid();
        let platform = ScratchPlatform {
            data_dir: vault.root.join(".test-data"),
        };
        // The space's query admits the space note itself, so the scoped list
        // can show whether AD-303 still withholds it there.
        let files = [
            (
                "spaces/defs.md",
                "---\nid: defs\ntags: [def]\nkeeper:\n  space: tag:def\n---\n# Defs\n",
            ),
            ("plain.md", "---\nid: plain\ntags: [def]\n---\n# Plain\n"),
        ];
        let mut entries = Vec::new();
        for (rel, text) in files {
            write_note(&vault, rel, text).expect("fixture note");
            entries.push(index_written(rel, text, &vault.spaces_prefix()));
        }
        let space_id = entries
            .iter()
            .find(|entry| entry.path == "spaces/defs.md")
            .expect("space entry")
            .id
            .clone();
        let (_, index) = watch::channel(IndexBuilder::from_entries(entries).snapshot());
        let (_, progress) = watch::channel(NoteIndexProgressVm {
            vault_id: vault.id.clone(),
            scanned: 0,
            total_estimate: 0,
            phase: "ready".into(),
        });
        let (_, search) = watch::channel(NoteSearchStateVm {
            vault_id: vault.id.clone(),
            phase: "words".into(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: String::new(),
        });
        let (work, receiver) = mpsc::unbounded_channel();
        registry().insert(
            vault.id.clone(),
            Slot {
                vault: vault.clone(),
                index,
                progress,
                search,
                heads: Arc::new(HashMap::new()),
                work,
            },
        );
        let list = |hide_service_files: bool, spaces: Vec<NoteSpaceRefReq>| {
            let vault = vault.clone();
            let platform = &platform;
            async move {
                let req = NoteQueryReq {
                    space_terms: true,
                    sort: None,
                    vault_ids: vec![vault.id.clone()],
                    include_private: false,
                    text: None,
                    hide_service_files,
                    tags: BTreeMap::new(),
                    spaces,
                    origin: None,
                    flags: Vec::new(),
                    offset: 0,
                    limit: 100,
                };
                let answer = crate::notes_ipc::project_vaults(platform, &vault, &req)
                    .await
                    .expect("list");
                let mut titles: Vec<_> = answer.rows.into_iter().map(|row| row.title).collect();
                titles.sort();
                (titles, answer.hidden)
            }
        };
        let scope = || {
            vec![NoteSpaceRefReq {
                vault_id: vault.id.clone(),
                space_id: space_id.clone(),
            }]
        };

        assert_eq!(list(true, Vec::new()).await, (vec!["Plain".to_owned()], 1));
        assert_eq!(
            list(false, Vec::new()).await,
            (vec!["Defs".to_owned(), "Plain".to_owned()], 0)
        );
        assert_eq!(
            list(true, scope()).await,
            (vec!["Defs".to_owned(), "Plain".to_owned()], 0)
        );

        registry().remove(&vault.id);
        drop(receiver);
        std::fs::remove_dir_all(vault.root).expect("cleanup");
    }

    /// A scratch folder beside the vault's root, outside the vault.
    fn beside(vault: &Vault) -> PathBuf {
        let dir = vault.root.with_extension("outside");
        std::fs::create_dir_all(&dir).expect("outside the vault");
        dir
    }

    /// C-H1: `attachments/` is a link out of the vault that already holds
    /// `image.png`. The import refuses; it never picks `image.png` from an
    /// empty listing and copies over the file it could not see.
    #[cfg(unix)]
    #[test]
    fn an_attachment_never_replaces_a_file_behind_a_link_keeper_does_not_follow() {
        let vault = test_vault("attach-link-out");
        let outside = beside(&vault);
        std::fs::write(outside.join("image.png"), b"THEIRS").expect("their file");
        std::os::unix::fs::symlink(&outside, vault.root.join(ATTACHMENTS_DIR)).expect("link");
        let picked = vault.root.with_extension("picked");
        std::fs::create_dir_all(&picked).expect("picked folder");
        std::fs::write(picked.join("image.png"), b"OURS").expect("the picked file");

        let imported = import_attachment(&vault, &picked.join("image.png"));

        assert!(
            imported.is_err(),
            "an import through a link out of the vault went through"
        );
        assert_eq!(
            std::fs::read(outside.join("image.png")).expect("still there"),
            b"THEIRS"
        );
        assert_eq!(std::fs::read_dir(&outside).expect("listed").count(), 1);
        for dir in [&vault.root, &outside, &picked] {
            std::fs::remove_dir_all(dir).ok();
        }
    }

    /// C-H1's other half: through a folder link that stays in the vault the
    /// import goes on (owner's ruling (b)), under a name nothing has.
    #[cfg(unix)]
    #[test]
    fn an_attachment_through_an_in_vault_link_takes_a_free_name() {
        let vault = test_vault("attach-link-in");
        std::fs::create_dir_all(vault.root.join("files")).expect("real folder");
        std::fs::write(vault.root.join("files/image.png"), b"THEIRS").expect("their file");
        std::os::unix::fs::symlink("files", vault.root.join(ATTACHMENTS_DIR)).expect("link");
        let picked = vault.root.with_extension("picked");
        std::fs::create_dir_all(&picked).expect("picked folder");
        std::fs::write(picked.join("image.png"), b"OURS").expect("the picked file");

        let imported = import_attachment(&vault, &picked.join("image.png")).expect("imported");

        assert_eq!(imported.rel_path, "attachments/image-2.png");
        assert_eq!(
            std::fs::read(vault.root.join("files/image.png")).expect("theirs"),
            b"THEIRS"
        );
        assert_eq!(
            std::fs::read(vault.root.join("files/image-2.png")).expect("ours"),
            b"OURS"
        );
        for dir in [&vault.root, &picked] {
            std::fs::remove_dir_all(dir).ok();
        }
    }

    /// C-M1: `x.md` is a link to a file outside the vault. The cold walk
    /// does not index it, and neither the index's read nor a program's read
    /// goes through it.
    #[cfg(unix)]
    #[test]
    fn a_file_link_is_neither_indexed_nor_read() {
        let vault = test_vault("file-link");
        let outside = beside(&vault);
        std::fs::write(outside.join("credentials"), "# Secret\nkey = 1\n").expect("secret");
        std::fs::write(vault.root.join("real.md"), "# Real\n").expect("a note");
        std::os::unix::fs::symlink(outside.join("credentials"), vault.root.join("x.md"))
            .expect("link");

        let seen = walk(
            &mut DiskWalk {
                root: vault.root.clone(),
            },
            &vault.excludes,
        );

        let rels: Vec<&str> = seen.iter().map(|seen| seen.rel.as_str()).collect();
        assert_eq!(rels, ["real.md"]);
        assert!(read_bounded(&vault.root, "x.md").is_none());
        assert!(read_note_contained(&vault, "x.md").is_err());
        assert_eq!(
            read_note_contained(&vault, "real.md").expect("a note"),
            "# Real\n"
        );
        for dir in [&vault.root, &outside] {
            std::fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn embed_tick_stops_immediately_in_clean_words_only_state() {
        let (tx, rx) = watch::channel(NoteSearchStateVm {
            vault_id: "v".into(),
            phase: "meaning".into(),
            indexed: 4,
            total: 4,
            embedded: 12,
            embeddable: 12,
            model: "nomic-embed-text".into(),
            sentence: "stale".into(),
        });
        let mut backfill = EmbeddingBackfill::default();
        embed_tick(&tx, &mut backfill);
        assert!(backfill.no_model_configured);
        let vm = rx.borrow().clone();
        assert_eq!(vm.phase, "words");
        assert_eq!(vm.indexed, 4);
        assert_eq!(vm.embedded, 0);
        assert_eq!(vm.embeddable, 0);
        assert!(vm.model.is_empty());
        assert!(vm.sentence.is_empty());

        // Subsequent ticks are immediate no-ops and never mutate state.
        tx.send_modify(|vm| vm.indexed = 5);
        embed_tick(&tx, &mut backfill);
        assert_eq!(rx.borrow().indexed, 5);

        // A lexical index refusal is preserved, never overwritten by embed_tick.
        let (tx_refused, rx_refused) = watch::channel(NoteSearchStateVm {
            vault_id: "v".into(),
            phase: "refused".into(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: "Search index unavailable — rebuild the index.".into(),
        });
        let mut refused_backfill = EmbeddingBackfill {
            no_model_configured: false,
            lexical_refused: true,
        };
        embed_tick(&tx_refused, &mut refused_backfill);
        assert_eq!(rx_refused.borrow().phase, "refused");
        assert_eq!(
            rx_refused.borrow().sentence,
            "Search index unavailable — rebuild the index."
        );
    }

    #[tokio::test]
    async fn notes_search_stays_lexical_only_with_zero_provider_or_credential_lookups() {
        use keeper_notes::vm::NoteQueryReq;

        struct NoCredentialPlatform(PathBuf);
        impl keeper_core::platform::Platform for NoCredentialPlatform {
            fn data_dir(&self) -> Result<PathBuf, CoreError> {
                Ok(self.0.clone())
            }
            fn keychain_set(&self, _key: &str, _value: &str) -> Result<(), CoreError> {
                panic!("notes search must never touch the keychain");
            }
            fn keychain_get(&self, _key: &str) -> Result<Option<String>, CoreError> {
                panic!("notes search must never read provider credentials");
            }
            fn keychain_delete(&self, _key: &str) -> Result<(), CoreError> {
                panic!("notes search must never touch the keychain");
            }
            fn open_url(&self, _url: &str) -> Result<(), CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _title: &str,
                _body: &str,
                _target: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), CoreError> {
                Ok(())
            }
            fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
                Err(CoreError::Unsupported("unused".to_owned()))
            }
            fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
                Ok(())
            }
        }

        let mut vault = test_vault("lexical-only-no-embed");
        vault.id = crate::ids::new_ulid();
        let data_dir = vault.root.join(".test-data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        keeper_core::registry::set_embedding_model(
            &data_dir,
            Some(keeper_core::registry::EmbeddingModel {
                provider: "unreachable-provider".to_owned(),
                model: "nomic-embed-text".to_owned(),
            }),
        )
        .expect("saved model setting");
        let text = "---\nid: note-a\n---\n# Harbour\nBoats anchored in Gdansk.\n";
        write_note(&vault, "harbour.md", text).expect("fixture note");
        let note = index_written("harbour.md", text, &vault.spaces_prefix());
        let mut state = ReconcilerState::default();
        state.entries.insert(note.path.clone(), note.clone());
        let writer: SearchWriter = Arc::new(Mutex::new(None));
        let (search_tx, search_rx) = watch::channel(NoteSearchStateVm {
            vault_id: vault.id.clone(),
            phase: "indexing".into(),
            indexed: 0,
            total: 0,
            embedded: 0,
            embeddable: 0,
            model: String::new(),
            sentence: String::new(),
        });
        assert!(
            sync_search(
                &vault,
                &LeftOut::default(),
                &state,
                &writer,
                &search_tx,
                None,
                false
            )
            .await
        );
        // Even if vectors existed and phase claimed "meaning", query path stays lexical-only.
        {
            let mut guard = writer.lock().expect("lock");
            let index = guard.as_mut().expect("index");
            let pending = index
                .chunks_without_vectors("nomic-embed-text", 10)
                .expect("pending");
            let rows: Vec<_> = pending
                .into_iter()
                .map(|c| (c.rowid, c.text_hash, vec![1.0, 0.0]))
                .collect();
            index
                .put_vectors("nomic-embed-text", &rows)
                .expect("vectors");
        }
        search_tx.send_modify(|vm| {
            vm.phase = "meaning".into();
            vm.model = "nomic-embed-text".into();
        });
        let (_, index_rx) = watch::channel(IndexBuilder::from_entries(vec![note]).snapshot());
        let (_, progress_rx) = watch::channel(NoteIndexProgressVm {
            vault_id: vault.id.clone(),
            scanned: 1,
            total_estimate: 1,
            phase: "ready".into(),
        });
        let (work, _receiver) = mpsc::unbounded_channel();
        registry().insert(
            vault.id.clone(),
            Slot {
                vault: vault.clone(),
                index: index_rx,
                progress: progress_rx,
                search: search_rx,
                heads: Arc::new(HashMap::new()),
                work,
            },
        );

        let platform = NoCredentialPlatform(data_dir);
        let req = NoteQueryReq {
            space_terms: true,
            sort: None,
            vault_ids: vec![vault.id.clone()],
            include_private: false,
            text: Some("Gdansk".into()),
            hide_service_files: false,
            tags: BTreeMap::new(),
            spaces: Vec::new(),
            origin: None,
            flags: Vec::new(),
            offset: 0,
            limit: 20,
        };
        let answer = crate::notes_ipc::project_vaults(&platform, &vault, &req)
            .await
            .expect("lexical list");
        assert_eq!(answer.notice, None);
        assert_eq!(answer.rows.len(), 1);
        assert_eq!(
            answer.rows[0].hit.as_ref().map(|hit| hit.why.as_str()),
            Some("words")
        );

        registry().remove(&vault.id);
        drop(writer);
        std::fs::remove_dir_all(&vault.root).ok();
    }

    /// Strip comments and `#[cfg(test)]` items from Rust source while respecting
    /// string, raw-string, and character literals so braces inside literals
    /// never confuse test-module skipping.
    fn strip_comments_and_cfg_test(source: &str) -> String {
        fn skip_literal_or_comment(bytes: &[u8], i: usize) -> Option<(usize, bool)> {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                let mut j = i + 2;
                while j < bytes.len() && bytes[j] != b'\n' {
                    j += 1;
                }
                return Some((j, true));
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                let mut j = i + 2;
                let mut depth = 1usize;
                while j + 1 < bytes.len() && depth > 0 {
                    if bytes[j] == b'/' && bytes[j + 1] == b'*' {
                        depth += 1;
                        j += 2;
                    } else if bytes[j] == b'*' && bytes[j + 1] == b'/' {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                return Some((j, true));
            }
            // Raw strings: r"...", r#"..."#, br"...", br#"..."#
            let raw_start = if bytes[i] == b'r' {
                Some(i + 1)
            } else if i + 1 < bytes.len() && bytes[i] == b'b' && bytes[i + 1] == b'r' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(mut j) = raw_start {
                let prev_ident =
                    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if !prev_ident {
                    let mut hashes = 0usize;
                    while j < bytes.len() && bytes[j] == b'#' {
                        hashes += 1;
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'"' {
                        j += 1;
                        while j < bytes.len() {
                            if bytes[j] == b'"' {
                                let mut k = j + 1;
                                let mut matched = 0usize;
                                while matched < hashes && k < bytes.len() && bytes[k] == b'#' {
                                    matched += 1;
                                    k += 1;
                                }
                                if matched == hashes {
                                    return Some((k, false));
                                }
                            }
                            j += 1;
                        }
                        return Some((bytes.len(), false));
                    }
                }
            }
            // Regular or byte string literal.
            let str_start = if bytes[i] == b'"' {
                Some(i + 1)
            } else if i + 1 < bytes.len() && bytes[i] == b'b' && bytes[i + 1] == b'"' {
                let prev_ident =
                    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                (!prev_ident).then_some(i + 2)
            } else {
                None
            };
            if let Some(mut j) = str_start {
                while j < bytes.len() {
                    if bytes[j] == b'\\' {
                        j = (j + 2).min(bytes.len());
                    } else if bytes[j] == b'"' {
                        return Some((j + 1, false));
                    } else {
                        j += 1;
                    }
                }
                return Some((bytes.len(), false));
            }
            // Character / byte literal (distinguished from lifetimes like `'a`).
            let char_start = if bytes[i] == b'\'' {
                Some(i + 1)
            } else if i + 1 < bytes.len() && bytes[i] == b'b' && bytes[i + 1] == b'\'' {
                let prev_ident =
                    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                (!prev_ident).then_some(i + 2)
            } else {
                None
            };
            if let Some(j) = char_start {
                if j < bytes.len() && bytes[j] == b'\\' {
                    let mut k = j + 2;
                    while k < bytes.len() && bytes[k] != b'\'' && bytes[k] != b'\n' {
                        k += 1;
                    }
                    if k < bytes.len() && bytes[k] == b'\'' {
                        return Some((k + 1, false));
                    }
                } else if j + 1 < bytes.len() && bytes[j + 1] == b'\'' {
                    return Some((j + 2, false));
                }
            }
            None
        }

        fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
            while i < bytes.len() {
                if bytes[i].is_ascii_whitespace() {
                    i += 1;
                } else if let Some((next, true)) = skip_literal_or_comment(bytes, i) {
                    i = next;
                } else {
                    break;
                }
            }
            i
        }

        fn skip_balanced(bytes: &[u8], i: usize, open: u8, close: u8) -> usize {
            let mut j = i + 1;
            let mut depth = 1usize;
            while j < bytes.len() && depth > 0 {
                if let Some((next, _)) = skip_literal_or_comment(bytes, j) {
                    j = next;
                } else if bytes[j] == open {
                    depth += 1;
                    j += 1;
                } else if bytes[j] == close {
                    depth -= 1;
                    j += 1;
                } else {
                    j += 1;
                }
            }
            j
        }

        fn is_cfg_test_attr(attr_body: &str) -> bool {
            // Strip ONLY pure `#[cfg(test)]`: predicates like
            // `#[cfg(any(test, feature = "foo"))]` or `#[cfg(any(desktop, test))]`
            // compile in production builds and must remain scanned.
            let compact: String = attr_body.chars().filter(|c| !c.is_whitespace()).collect();
            compact == "cfg(test)"
        }

        fn skip_item(bytes: &[u8], mut i: usize) -> usize {
            loop {
                i = skip_ws_and_comments(bytes, i);
                if i + 1 < bytes.len() && bytes[i] == b'#' && bytes[i + 1] == b'[' {
                    i = skip_balanced(bytes, i + 1, b'[', b']');
                } else {
                    break;
                }
            }
            while i < bytes.len() {
                if let Some((next, _)) = skip_literal_or_comment(bytes, i) {
                    i = next;
                } else if bytes[i] == b'{' {
                    return skip_balanced(bytes, i, b'{', b'}');
                } else if bytes[i] == b';' {
                    return i + 1;
                } else {
                    i += 1;
                }
            }
            bytes.len()
        }

        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        while i < bytes.len() {
            if let Some((next, is_comment)) = skip_literal_or_comment(bytes, i) {
                if is_comment {
                    out.push(' ');
                } else {
                    out.push_str(&source[i..next]);
                }
                i = next;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'#' && bytes[i + 1] == b'[' {
                let end = skip_balanced(bytes, i + 1, b'[', b']');
                let attr_body = &source[i + 2..end.saturating_sub(1)];
                if is_cfg_test_attr(attr_body) {
                    i = skip_item(bytes, end);
                    out.push(' ');
                    continue;
                }
            }
            let ch = source[i..].chars().next().expect("valid utf-8");
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn notes_embed_violations(source: &str, check_vector_query: bool) -> Vec<&'static str> {
        let code = strip_comments_and_cfg_test(source);
        // Compact out whitespace so multiline or spaced paths like
        // `providers :: embed` or `embed :: embed (` cannot slip past.
        let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let embed_call = concat!("embed", "::embed(");
        let discover_call = concat!("discover", "::models(");
        let providers_embed = concat!("providers", "::embed");
        let providers_discover = concat!("providers", "::discover");
        let providers_glob = concat!("providers", "::*");
        let providers_group = concat!("providers", "::{");
        let embeddings_route = concat!("v1/", "embeddings");
        let cosine_top = concat!("cosine_top_", "k(");
        let cosine_notes = concat!("cosine_", "notes(");

        let mut found = Vec::new();
        if compact.contains(embed_call) {
            found.push("embed::embed(");
        }
        if compact.contains(discover_call) {
            found.push("discover::models(");
        }
        if compact.contains(providers_embed) {
            found.push("providers::embed");
        }
        if compact.contains(providers_discover) {
            found.push("providers::discover");
        }
        if compact.contains(providers_glob) {
            found.push("providers::*");
        }
        // Catch grouped and nested grouped imports such as
        // `use keeper_core::providers::{embed, store};`,
        // `use keeper_core::{providers::{embed, store}};`, and
        // `use keeper_core::providers::{http::{client}, embed as e};`.
        let mut rest = compact.as_str();
        while let Some(at) = rest.find(providers_group) {
            let after = &rest[at + providers_group.len()..];
            let mut depth = 1usize;
            let mut end = None;
            let mut top_level_entries = Vec::new();
            let mut entry_start = 0usize;
            for (idx, ch) in after.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            top_level_entries.push(&after[entry_start..idx]);
                            end = Some(idx);
                            break;
                        }
                    }
                    ',' if depth == 1 => {
                        top_level_entries.push(&after[entry_start..idx]);
                        entry_start = idx + 1;
                    }
                    _ => {}
                }
            }
            let mentions_blocked = top_level_entries.into_iter().any(|entry| {
                let head = entry
                    .split('{')
                    .next()
                    .unwrap_or(entry)
                    .split("as")
                    .next()
                    .unwrap_or(entry);
                head == "embed"
                    || head.starts_with("embed::")
                    || head == "discover"
                    || head.starts_with("discover::")
                    || head == "*"
            });
            if mentions_blocked {
                found.push("providers::{..., embed|discover}");
                break;
            }
            let Some(close) = end else {
                break;
            };
            rest = &after[close + 1..];
        }
        if compact.contains(embeddings_route) {
            found.push("v1/embeddings");
        }
        if check_vector_query && (compact.contains(cosine_top) || compact.contains(cosine_notes)) {
            found.push("vector semantic query");
        }
        found
    }

    /// Source guard: Notes production code in `keeper/src/notes_*.rs` and
    /// `keeper-notes/src/**/*.rs` must never call or import the embedding
    /// provider (including via aliases or grouped imports) and Notes shell code
    /// must never run semantic vector queries.
    #[test]
    fn no_notes_embed_calls_in_production() {
        // Prove the guard itself catches real calls, aliases, grouped imports,
        // and whitespace-split paths while ignoring `#[cfg(test)]` and comments.
        let direct = format!("fn f() {{ {}::embed(c, e, r); }}", "embed");
        assert!(!notes_embed_violations(&direct, false).is_empty());
        let qualified = format!(
            "fn f() {{ keeper_core::{}::embed::embed(c, e, r); }}",
            "providers"
        );
        assert!(!notes_embed_violations(&qualified, false).is_empty());
        let aliased = format!(
            "use keeper_core::{}::embed as em; fn f() {{ em::embed(); }}",
            "providers"
        );
        assert!(!notes_embed_violations(&aliased, false).is_empty());
        let grouped = format!("use keeper_core::{}::{{store, embed as em}};", "providers");
        assert!(!notes_embed_violations(&grouped, false).is_empty());
        let nested_grouped = format!(
            "use keeper_core::{{{}::{{http::{{client}}, embed}}}};",
            "providers"
        );
        assert!(!notes_embed_violations(&nested_grouped, false).is_empty());
        let nested_outer = format!("use keeper_core::{{{}::{{embed, store}}}};", "providers");
        assert!(!notes_embed_violations(&nested_outer, false).is_empty());
        let cfg_any_test = format!(
            "#[cfg(any(test, feature = \"foo\"))]\nfn sneaky() {{ {}::embed(c, e, r); }}\n",
            "embed"
        );
        assert!(!notes_embed_violations(&cfg_any_test, false).is_empty());
        let benign_providers = format!(
            "use keeper_core::{}::{{store::{{get_provider}}, http::client}};",
            "providers"
        );
        assert!(notes_embed_violations(&benign_providers, false).is_empty());
        let spaced = format!("fn f() {{ {} :: embed (c, e, r); }}", "embed");
        assert!(!notes_embed_violations(&spaced, false).is_empty());
        let discover_direct = format!("fn f() {{ {}::models(c, e); }}", "discover");
        assert!(!notes_embed_violations(&discover_direct, false).is_empty());
        let discover_grouped = format!("use keeper_core::{}::{{store, discover}};", "providers");
        assert!(!notes_embed_violations(&discover_grouped, false).is_empty());
        let in_test_only = format!(
            "// {}::embed(comment)\nfn prod() {{}}\n#[cfg(test)]\nmod tests {{\n    fn t() {{ let _ = \"}}\"; {}::embed(c, e, r); }}\n}}\n",
            "providers", "embed"
        );
        assert!(notes_embed_violations(&in_test_only, true).is_empty());

        fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir)
                .unwrap_or_else(|e| panic!("notes embed guard: cannot read {}: {e}", dir.display()))
            {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    collect_rs(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default();
                    if name != "tests.rs" && !name.ends_with("_tests.rs") {
                        out.push(path);
                    }
                }
            }
        }

        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let shell_src = manifest.join("src");
        let notes_crate_src = manifest.join("../keeper-notes/src");
        assert!(shell_src.is_dir(), "missing {}", shell_src.display());
        assert!(
            notes_crate_src.is_dir(),
            "missing {}",
            notes_crate_src.display()
        );

        let mut shell_files = Vec::new();
        for entry in std::fs::read_dir(&shell_src).expect("read shell src") {
            let path = entry.expect("dir entry").path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if path.is_file()
                && name.starts_with("notes_")
                && name.ends_with(".rs")
                && !name.ends_with("_tests.rs")
            {
                shell_files.push(path);
            }
        }
        assert!(
            shell_files.contains(&shell_src.join("notes_ipc.rs"))
                && shell_files.contains(&shell_src.join("notes_vault.rs")),
            "notes embed guard must scan notes_ipc.rs and notes_vault.rs: {shell_files:?}"
        );

        let mut crate_files = Vec::new();
        collect_rs(&notes_crate_src, &mut crate_files);
        assert!(
            crate_files.contains(&notes_crate_src.join("search_index.rs")),
            "notes embed guard must scan keeper-notes/src/search_index.rs"
        );

        for file in &shell_files {
            let source = std::fs::read_to_string(file)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", file.display()));
            let violations = notes_embed_violations(&source, true);
            assert!(
                violations.is_empty(),
                "Notes embedding kill-switch violated in {}: {violations:?}",
                file.display()
            );
        }
        for file in &crate_files {
            let source = std::fs::read_to_string(file)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", file.display()));
            let violations = notes_embed_violations(&source, false);
            assert!(
                violations.is_empty(),
                "Notes embedding kill-switch violated in {}: {violations:?}",
                file.display()
            );
        }
    }
}

#[cfg(test)]
mod owner_tests {
    use std::collections::HashMap;

    use super::{retire, Of};
    use crate::files_drives::HeldNow;

    fn person(who: &str) -> Option<(String, String)> {
        Some(("https://hq.example".to_owned(), who.to_owned()))
    }

    fn of(who: &str, domain: &str) -> Of {
        Of {
            who: person(who),
            domain: domain.to_owned(),
        }
    }

    fn now(whole: bool, who: Option<(String, String)>, domains: &[&str]) -> HeldNow {
        HeldNow {
            drives: Vec::new(),
            whole,
            who,
            domains: domains.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    /// Ana's two vaults, after `wanted` was found `now`: which are left, and whether another
    /// person's took the place of one.
    fn left(wanted: &[(&str, Of)], now: &HeldNow) -> (Vec<String>, bool) {
        let mut owners = HashMap::from([
            ("notes".to_owned(), of("ana", "tgdrive")),
            ("crew".to_owned(), of("ana", "crew")),
        ]);
        let mut slots: HashMap<String, ()> = owners.keys().map(|id| (id.clone(), ())).collect();
        let wanted = wanted.iter().map(|(id, of)| (*id, of)).collect();
        let others = retire(&mut slots, &mut owners, &wanted, now);
        let mut ids: Vec<String> = slots.into_keys().collect();
        ids.sort();
        assert_eq!(owners.len(), ids.len());
        (ids, others)
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// After a sign-out there is nothing left to find, and the vaults go all the same.
    #[test]
    fn no_vault_outlives_a_sign_out() {
        assert_eq!(left(&[], &now(true, None, &[])).0, ids(&[]));
    }

    /// Somebody else signs in: nothing of the one before them stays, not while their own drives are
    /// still unread, and not under the same id.
    #[test]
    fn somebody_else_never_sees_the_vaults_of_the_one_before() {
        let both = &["crew", "tgdrive"];
        assert_eq!(left(&[], &now(false, person("ben"), &[])).0, ids(&[]));
        assert_eq!(left(&[], &now(false, person("ben"), both)).0, ids(&[]));
        let theirs = [("notes", of("ben", "tgdrive"))];
        assert_eq!(
            left(&theirs, &now(true, person("ben"), both)),
            (ids(&[]), true),
            "the slot of the same id is made anew"
        );
    }

    #[test]
    fn a_domain_that_was_left_takes_its_vault_with_it() {
        let notes = [("notes", of("ana", "tgdrive"))];
        let found = left(&notes, &now(false, person("ana"), &["tgdrive"]));
        assert_eq!(found, (ids(&["notes"]), false));
    }

    /// What could not be read this time stays, and what was read and is no vault any more does not.
    #[test]
    fn only_what_could_not_be_read_stays_unnamed() {
        let both = &["crew", "tgdrive"];
        let unread = left(&[], &now(false, person("ana"), both));
        assert_eq!(unread, (ids(&["crew", "notes"]), false));
        assert_eq!(left(&[], &now(true, person("ana"), both)).0, ids(&[]));
    }
}
