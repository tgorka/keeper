//! A note's title, description, tags and dates on its node (graph-modules
//! E06 S3, D-75), for the notes of a drive: what this device knows of them, and
//! what it still has to say.
//!
//! The graph is reached as the person, through keeper's own operations
//! (`graph.notes`, `graph.edit`), wherever they run: in this process or in
//! `keeperd`. Where they do not run, on a phone or against an older service, no
//! note has a node, and every note is read and written as before.
//!
//! - [`ask`] reads what the map says of a vault's files. The reconciler lays it
//!   over what the files say (`IndexEntry::under`), and it is kept beside the
//!   index for the next start.
//! - [`set`] is the person's edit: one change of the graph, and no file.
//! - [`settle`] sends what follows from files, once it holds still: the node of a
//!   note made here, when the drive has its entry; a title that follows its
//!   heading; and a frontmatter block that was changed on this device, as the
//!   edit the map sends on a save (`sync_document`).
//!
//! No function here writes a note.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use keeper_notes::frontmatter::Frontmatter;
use keeper_notes::index::FIELD_LIST_SEPARATOR;
use keeper_notes::live_editor::split_note;
use keeper_notes::node_facts::{heading, title_after, FileFacts, Filed, MadeNote, NodeFacts};
use keeper_notes::tags::{is_private, normalise_all};
use keeper_notes::vm::NoteFieldsReq;
use keeper_paths::conflict::originals_of;
use keeper_runtime_api::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::core_ipc::CoreError;
use crate::notes_vault::{self, Vault};

/// How often a vault's map is asked whether it says something else while a
/// keeper window is focused or local edits await reconciliation.
const EVERY: Duration = Duration::from_secs(3);
/// How often an unfocused, idle vault asks the map (no pending local edits).
const IDLE_EVERY: Duration = Duration::from_secs(60);
/// How many fast confirmation rounds to keep after `settle()` succeeds if the
/// immediate confirming `ask()` fails transiently.
const CONFIRM_TRIES: u8 = 5;
/// The same where the operation is not there.
const SELDOM: Duration = Duration::from_secs(30);
/// How long a title or a block holds still before it is told: every edit of a
/// node is one of the changes its domain can have.
const QUIET: Duration = Duration::from_secs(3);
/// The blocks of one file its node may still say.
const MOST_TOLD: usize = 4;
/// The first wait after an edit was refused; it doubles up to [`LONGEST`].
const RETRY: Duration = Duration::from_secs(30);
const LONGEST: Duration = Duration::from_secs(600);
/// How often a block or a heading's title is offered before it is let go.
const TRIES: u32 = 6;
/// The former ids remembered.
const MOST_MADE: usize = 500;
/// The files asked for at once.
const PAGE: u32 = 1_000;
/// What the map said last, beside the index it is laid over.
const KEPT_FILE: &str = "nodes.json";
/// What the map is still to be told.
const DUE_FILE: &str = "nodes-due.json";
/// The notes made here, with what no other file says of them ([`MadeNote`]).
const MADE_FILE: &str = "nodes-made.json";

/// Keeper's operations, as the person.
pub(crate) trait Map: Send + Sync {
    fn call(
        &self,
        operation: &'static str,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, CoreError>>;
}

/// Those of keeper's own runtime, here or in `keeperd`.
pub(crate) struct Own;

impl Map for Own {
    fn call(
        &self,
        operation: &'static str,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, CoreError>> {
        Box::pin(crate::core_ipc::person_call(operation, input))
    }
}

/// A vault's folder, as the graph's operations name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub server: String,
    pub domain: String,
    pub drive: String,
}

/// Something still to be told, and since when it stands as it does.
#[derive(Debug, Clone)]
struct Since<T> {
    what: T,
    at: Instant,
}

/// A title that follows its heading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Following {
    title: String,
    /// The title it goes over: with another one on the node somebody named the
    /// note meanwhile, and that name stays.
    over: String,
}

/// A block that was changed here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Owed {
    /// The blocks the file had that its node may still say, oldest first.
    told: Vec<String>,
    /// The block of a version this device sent: another device may write more
    /// text below it before the node is told.
    ours: Option<String>,
}

/// When something refused is offered again.
#[derive(Debug, Clone, Copy)]
struct Again {
    tries: u32,
    deferred: u32,
    at: Instant,
}

/// What this device knows of one vault's notes on the map.
#[derive(Default)]
struct Known {
    place: Option<Place>,
    mark: Option<String>,
    /// The vault's folder is on the map: a note made in it can have a node.
    placed: bool,
    files: BTreeMap<String, FileFacts>,
    made: Vec<MadeNote>,
    /// When a made note's title last changed by its text.
    titled: HashMap<String, Instant>,
    /// A title that follows its heading and is not told yet, by path.
    following: BTreeMap<String, Since<Following>>,
    /// By path; only where the file has another block than its node was told of.
    owed: BTreeMap<String, Since<Owed>>,
    /// Departed paths reserved until the drive confirms their entry settled or deleted
    /// (path -> set of departed entry ids, so reusing a path cannot overwrite an older entry).
    left: BTreeMap<String, BTreeSet<String>>,
    /// Files moved here before the drive has them there: where to, from where.
    moved: HashMap<String, String>,
    /// Expected graph entry id for each pending move destination (`to -> entry_id`),
    /// kept independent of `left` path reservations so reusing a departed path cannot
    /// misassign another entry to `to`.
    moved_entries: HashMap<String, String>,
    again: HashMap<String, Again>,
    /// The made ids an editor held at the last look.
    open: HashSet<String>,
    /// Unplaced `made` ids observed untouched/blank on disk, so an idle capture
    /// draft does not pin an unfocused vault to the 3 s cadence until edited.
    untouched_made: HashSet<String>,
    /// Unplaced `made` ids whose file write in `write_bare()` is currently in flight
    /// (registered before the file hits disk), so concurrent cold-start scans or
    /// watcher `NotFound` events never erase an in-progress creation.
    creating: HashSet<String>,
    /// When each unplaced `made` id last changed locally (or was loaded at startup),
    /// so a readable non-blank draft whose drive upload stalls backs off after
    /// [`RETRY`] instead of pinning unfocused polling to 3 s forever.
    made_since: HashMap<String, Instant>,
    /// Remaining fast-cadence confirmation rounds after `settle()` wrote to the
    /// graph and the confirming `ask()` has not yet succeeded.
    confirm_pending: u8,
    /// Monotonic generation bumped whenever a new edit arms `confirm_pending`,
    /// so an older in-flight `ask()` cannot clear or consume a newer edit's retries.
    confirm_gen: u64,
    /// Monotonic generation bumped on every local rename or deletion, so an
    /// in-flight `graph.notes` snapshot (full or unchanged) started before the
    /// mutation cannot overwrite or prematurely settle post-mutation reservations.
    snap_gen: u64,
    /// Something here is not in the index yet.
    stirred: bool,
    /// A move is not in [`KEPT_FILE`] yet.
    unkept: bool,
    asked: Option<Instant>,
    /// How often in a row its drive was not found.
    nowhere: u8,
    /// How often in a row there was no map of it.
    unmapped: u8,
    rare: bool,
}

/// [`KEPT_FILE`].
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    placed: bool,
    files: BTreeMap<String, FileFacts>,
    #[serde(default)]
    moved: HashMap<String, String>,
    #[serde(default)]
    moved_entries: HashMap<String, String>,
    #[serde(default)]
    left: BTreeMap<String, BTreeSet<String>>,
}

/// [`DUE_FILE`]: titles that follow a heading, and the blocks told last.
#[derive(Default, Serialize, Deserialize)]
struct KeptDue {
    following: BTreeMap<String, Following>,
    owed: BTreeMap<String, Owed>,
}

static KNOWN: LazyLock<Mutex<HashMap<String, Known>>> = LazyLock::new(Mutex::default);
/// One question at a time, so an older answer never lands on a newer one.
static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Whether any native window focus event has been observed in this process.
/// Remains `false` during early startup and headless/unit tests so `due()`
/// keeps the foreground cadence until focus state is known.
static FOCUS_OBSERVED: AtomicBool = AtomicBool::new(false);
/// Labels of currently focused native keeper windows (main, journey, capture).
static FOCUSED_WINDOWS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
/// Timestamp of the latest unfocused -> focused transition so idle vaults
/// refresh on the very next cadence tick when the user returns to keeper.
static WOKE_AT: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(Mutex::default);

/// Record a native window focus or destroy transition so background `graph.notes`
/// polling slows down while no keeper window is focused and catches up
/// immediately on focus return.
#[cfg(desktop)]
pub(crate) fn note_window_focus(label: &str, focused: bool) {
    FOCUS_OBSERVED.store(true, Ordering::Release);
    let woke = {
        let mut set = FOCUSED_WINDOWS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let was_empty = set.is_empty();
        if focused {
            set.insert(label.to_owned());
        } else {
            set.remove(label);
        }
        was_empty && !set.is_empty()
    };
    if woke {
        *WOKE_AT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
    }
}

fn any_window_focused() -> bool {
    if !FOCUS_OBSERVED.load(Ordering::Acquire) {
        return true;
    }
    !FOCUSED_WINDOWS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty()
}

fn last_woke_at() -> Option<Instant> {
    *WOKE_AT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn known() -> MutexGuard<'static, HashMap<String, Known>> {
    KNOWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run `on` over what is known of a vault. Nothing that takes another lock is
/// asked in there: what editors hold is read before.
fn with<T>(vault_id: &str, on: impl FnOnce(&mut Known) -> T) -> T {
    on(known().entry(vault_id.to_owned()).or_default())
}

/// The files a saved space is defined in stay their own editor's.
fn moves(vault: &Vault, rel: &str) -> bool {
    !rel.starts_with(&vault.spaces_prefix()) || keeper_notes::is_okf_reserved(rel)
}

/// `sha256:<hex>`, as a drive names a content.
pub(crate) fn content_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

impl Known {
    /// The note made at `rel` that has no node yet, the last one where two were
    /// made at once.
    fn unplaced(&self, rel: &str) -> Option<&MadeNote> {
        let mut made = self.made.iter().rev();
        made.find(|made| made.entry.is_none() && made.path == rel)
    }

    fn unplaced_mut(&mut self, rel: &str) -> Option<&mut MadeNote> {
        let mut made = self.made.iter_mut().rev();
        made.find(|made| made.entry.is_none() && made.path == rel)
    }

    fn node(&self, rel: &str) -> Option<&NodeFacts> {
        self.files.get(rel)?.node.as_ref()
    }

    /// What is laid over the file at `rel`: the map's words, then what was said
    /// here and is not on the map yet.
    fn shown(&self, rel: &str) -> Option<FileFacts> {
        let mut facts = self.files.get(rel).cloned();
        if let Some(made) = self.unplaced(rel) {
            // What the drive has there may be another device's file.
            facts = facts.filter(|facts| made.of.as_ref() == Some(&facts.entry));
            let facts = facts.get_or_insert_with(FileFacts::default);
            facts.called = Some(made.id.clone());
            // The import may have been first: what the person said stands.
            facts.node = Some(NodeFacts {
                id: facts.node.take().map(|node| node.id).unwrap_or_default(),
                ..made.facts()
            });
        }
        let facts = facts.as_mut()?;
        let former = self
            .made
            .iter()
            .filter(|made| made.entry.as_deref() == Some(facts.entry.as_str()));
        for made in former {
            match self.open.contains(&made.id) {
                true => facts.called = Some(made.id.clone()),
                false => facts.also.push(made.id.clone()),
            }
        }
        if let (Some(node), Some(since)) = (&mut facts.node, self.following.get(rel)) {
            if since.what.over == node.title {
                node.title.clone_from(&since.what.title);
                node.waiting = true;
            }
        }
        Some(facts.clone())
    }

    /// Whether `key` may be offered now.
    fn may(&self, key: &str) -> bool {
        self.again
            .get(key)
            .is_none_or(|again| Instant::now() >= again.at)
    }

    /// The graph could not be asked about `key`: offered again, and not counted.
    fn later(&mut self, key: &str) {
        let tries = self.again.get(key).map_or(0, |again| again.tries);
        let at = Instant::now() + RETRY;
        self.again.insert(
            key.to_owned(),
            Again {
                tries,
                deferred: 0,
                at,
            },
        );
    }

    /// An unresolved precondition (missing file, missing graph node, or stalled
    /// drive content) backs off exponentially up to [`LONGEST`] without counting
    /// against refusal [`TRIES`].
    fn defer(&mut self, key: &str) {
        let (tries, deferred) = self.again.get(key).map_or((0, 1), |again| {
            (again.tries, again.deferred.saturating_add(1))
        });
        let wait = RETRY.saturating_mul(1 << deferred.min(6).saturating_sub(1));
        let at = Instant::now() + wait.min(LONGEST);
        self.again.insert(
            key.to_owned(),
            Again {
                tries,
                deferred,
                at,
            },
        );
    }

    /// Clear a defer-only backoff (`tries == 0 && deferred > 0`) when fresh
    /// local edits or new graph facts make `key` immediately actionable again.
    fn clear_deferred(&mut self, key: &str) {
        if self
            .again
            .get(key)
            .is_some_and(|again| again.tries == 0 && again.deferred > 0)
        {
            self.again.remove(key);
        }
    }

    /// Wake defer-only backoffs for pending edits whose drive facts changed.
    fn wake_deferred_on_change(&mut self, prev_files: &BTreeMap<String, FileFacts>) {
        let mut keys: Vec<String> = Vec::new();
        for rel in self.following.keys() {
            if self.files.get(rel) != prev_files.get(rel) {
                keys.push(format!("title:{rel}"));
            }
        }
        for rel in self.owed.keys() {
            if self.files.get(rel) != prev_files.get(rel) {
                keys.push(format!("block:{rel}"));
            }
        }
        for made in self.made.iter().filter(|made| made.entry.is_none()) {
            if self.files.get(&made.path) != prev_files.get(&made.path) {
                keys.push(format!("make:{}", made.id));
            }
        }
        for key in keys {
            self.clear_deferred(&key);
        }
    }

    /// `key` was refused: offered again later. How often it was by now.
    fn refused(&mut self, key: &str) -> u32 {
        let tries = self.again.get(key).map_or(1, |again| again.tries + 1);
        let wait = RETRY.saturating_mul(1 << tries.min(6).saturating_sub(1));
        let at = Instant::now() + wait.min(LONGEST);
        self.again.insert(
            key.to_owned(),
            Again {
                tries,
                deferred: 0,
                at,
            },
        );
        tries
    }

    fn reserve_left(&mut self, path: &str, entry_id: String) {
        self.left
            .entry(path.to_owned())
            .or_default()
            .insert(entry_id);
    }

    fn release_left(&mut self, path: &str, entry_id: &str) {
        if let Some(entries) = self.left.get_mut(path) {
            entries.remove(entry_id);
            if entries.is_empty() {
                self.left.remove(path);
            }
        }
    }

    fn settled_entries(&self) -> HashSet<String> {
        self.files
            .iter()
            .filter(|(rel, facts)| {
                !self.moved.contains_key(rel.as_str())
                    && !self.moved_entries.contains_key(rel.as_str())
                    && !self
                        .left
                        .get(rel.as_str())
                        .is_some_and(|entries| entries.contains(&facts.entry))
            })
            .map(|(_, facts)| facts.entry.clone())
            .collect()
    }

    /// Release reservations for entries already settled in `self.files` (safe even on
    /// `told.unchanged` because unsettled deleted entries are never dropped without a
    /// full remote snapshot).
    fn release_settled_left(&mut self) {
        let settled = self.settled_entries();
        if settled.is_empty() {
            return;
        }
        self.left.retain(|_, entries| {
            entries.retain(|departed| !settled.contains(departed));
            !entries.is_empty()
        });
    }

    /// Reconcile `left` path reservations against a new drive snapshot.
    /// An entry is settled once it appears in `self.files` at a path that is neither
    /// still in `self.moved` nor reserved in `self.left` for that entry. Unsettled
    /// entries stay reserved until they disappear from `remote_live_entries` and
    /// `self.moved_entries`.
    fn reconcile_left(&mut self, remote_live_entries: &HashSet<String>) {
        let settled_entries = self.settled_entries();
        let unresolved_move_entries: HashSet<String> =
            self.moved_entries.values().cloned().collect();
        self.left.retain(|_, entries| {
            entries.retain(|departed| {
                !settled_entries.contains(departed)
                    && (remote_live_entries.contains(departed)
                        || unresolved_move_entries.contains(departed))
            });
            !entries.is_empty()
        });
    }

    /// The facts of a file moved here go with it until the drive has it there.
    /// Uses `moved_entries` (independent of `left` path reservations) to validate
    /// entry identity so reusing a departed path or seeing a replacement entry at
    /// `from` never misassigns the wrong entry to `to`, and follows intermediate
    /// paths in chained renames (`A -> B -> C`) by entry identity.
    fn follow_moves(&mut self) {
        let mut pending_entries = std::mem::take(&mut self.moved_entries);
        // Pass 1: extract all matched source facts before inserting destinations so
        // overlapping moves (e.g. `A -> B` and `C -> A`) are independent of HashMap order.
        let mut extracted: Vec<(String, String, String, FileFacts)> = Vec::new();
        for (to, from) in std::mem::take(&mut self.moved) {
            let Some(expected) = pending_entries.remove(&to) else {
                // Legacy move with no recorded entry identity (e.g. cached `files` was
                // cleared during a graph outage): reject unverified source matches rather
                // than misassigning an unrelated replacement entry at `from`.
                continue;
            };
            if self
                .files
                .get(&to)
                .is_some_and(|facts| facts.entry == expected)
            {
                // Drive confirmed `expected` at `to`: clear any stale reservation of
                // `expected` at `to` (e.g. after `A -> B -> C -> B`) so `reconcile_left`
                // can settle it and release departed names.
                self.release_left(&to, &expected);
                continue;
            }
            let from_matches = self
                .files
                .get(&from)
                .is_some_and(|facts| facts.entry == expected);
            if from_matches {
                if let Some(facts) = self.files.remove(&from) {
                    extracted.push((to, from, expected, facts));
                    continue;
                }
            }
            let mid = self.files.iter().find_map(|(rel, facts)| {
                (facts.entry == expected
                    && self
                        .left
                        .get(rel)
                        .is_some_and(|entries| entries.contains(&expected)))
                .then(|| rel.clone())
            });
            if let Some(mid) = mid {
                if let Some(facts) = self.files.remove(&mid) {
                    // The drive has already advanced past `from` to `mid`, so `from`
                    // is no longer a reachable departed path for `expected`.
                    self.release_left(&from, &expected);
                    extracted.push((to, mid, expected, facts));
                }
            }
        }
        // Reconcile retained round-trip identities (entries left in `moved_entries` without a
        // `moved` edge after returning to `to`, e.g. `C -> B` where the drive was at `{B: X}`
        // and may still advance through `{C: X}` before observing `C -> B`).
        for (to, expected) in pending_entries {
            if self
                .files
                .get(&to)
                .is_some_and(|facts| facts.entry == expected)
            {
                // Keep the round-trip mapping and departed reservations intact across
                // `{to: expected}` snapshots (without adding `to` to `moved`, so idle
                // cadence stays 60 s) until drive write-back either passes through a
                // departed path (promoting `moved`) and settles back at `to`, or moves/
                // deletes `expected`.
                self.release_left(&to, &expected);
                self.moved_entries.insert(to, expected);
                continue;
            }
            let mid = self.files.iter().find_map(|(rel, facts)| {
                (facts.entry == expected
                    && self
                        .left
                        .get(rel)
                        .is_some_and(|entries| entries.contains(&expected)))
                .then(|| rel.clone())
            });
            if let Some(mid) = mid {
                if let Some(facts) = self.files.remove(&mid) {
                    extracted.push((to, mid, expected, facts));
                }
            }
        }
        // Pass 2: place each extracted entry at its local destination.
        for (to, origin, entry, facts) in extracted {
            self.files.insert(to.clone(), facts);
            self.moved.insert(to.clone(), origin);
            self.moved_entries.insert(to, entry);
        }
    }

    fn due_words(&self) -> KeptDue {
        fn words<T: Clone>(held: &BTreeMap<String, Since<T>>) -> BTreeMap<String, T> {
            held.iter()
                .map(|(rel, since)| (rel.clone(), since.what.clone()))
                .collect()
        }
        KeptDue {
            following: words(&self.following),
            owed: words(&self.owed),
        }
    }

    /// A made note, whose file `holds` this now, against what the drive has at
    /// its path: which entry is its own, and whether its node says by now what it
    /// was told. Whether the record changed.
    fn weigh(&mut self, id: &str, holds: Option<String>) -> bool {
        let made = self.made.iter_mut().find(|made| made.id == id);
        let Some(made) = made.filter(|made| made.entry.is_none()) else {
            return false;
        };
        let before = made.clone();
        let facts = self.files.get(&made.path).cloned().unwrap_or_default();
        if made.of.is_none() {
            let same = holds.is_some() && holds == facts.content;
            let since = facts.here && younger(&facts.entry, &made.id);
            if !facts.entry.is_empty() && (same || since) {
                made.of = Some(facts.entry.clone());
                made.held = None;
            } else if holds.is_some() {
                made.held = holds;
            }
        }
        if made.of.as_ref() == Some(&facts.entry) && made.told.is_some() {
            match facts.node {
                // Said something more of meanwhile: that is told next.
                Some(_) if made.told == Some(made.facts()) => {
                    made.entry.clone_from(&made.of);
                    made.told = None;
                }
                Some(_) => {}
                // It did not hold: told anew.
                None => made.told = None,
            }
        }
        *made != before
    }
}

/// Write what `of` says of a vault beside its index, best effort. One at a time,
/// so what is newer is what stays.
fn write<T: Serialize>(vault: &Vault, name: &str, of: impl FnOnce(&Known) -> T) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let kept = with(&vault.id, |known| of(known));
    let dir = vault.keeper_dir();
    let kept = serde_json::to_vec(&kept);
    let written = kept.map_err(std::io::Error::from).and_then(|kept| {
        std::fs::create_dir_all(&dir)?;
        notes_vault::atomic_write(&dir.join(name), &kept)
    });
    if let Err(error) = written {
        tracing::warn!(vault = %vault.id, %name, %error, "notes: what the map says is not kept");
    }
}

fn keep(vault: &Vault) {
    write(vault, KEPT_FILE, |known| Kept {
        placed: known.placed,
        files: known.files.clone(),
        moved: known.moved.clone(),
        moved_entries: known.moved_entries.clone(),
        left: known.left.clone(),
    });
}

/// Keep what the map is still to be told, for a stop before it is, and what was
/// moved: the drive may take that only after the next start.
pub(crate) fn keep_due(vault: &Vault) {
    if with(&vault.id, |known| std::mem::take(&mut known.unkept)) {
        keep(vault);
    }
    let none = with(&vault.id, |known| {
        known.following.is_empty() && known.owed.is_empty()
    });
    if none && !vault.keeper_dir().join(DUE_FILE).exists() {
        return;
    }
    write(vault, DUE_FILE, Known::due_words);
}

/// Write the list of new notes, which no other file has.
fn keep_made(vault: &Vault) {
    write(vault, MADE_FILE, |known| known.made.clone());
}

/// What the last run knew of `vault`, before its index is laid out.
pub(crate) fn load(vault: &Vault) {
    if !crate::notes_files::is_files_vault(vault) {
        return;
    }
    fn read<T: Default + serde::de::DeserializeOwned>(vault: &Vault, name: &str) -> T {
        std::fs::read(vault.keeper_dir().join(name))
            .ok()
            .and_then(|kept| serde_json::from_slice(&kept).ok())
            .unwrap_or_default()
    }
    let kept: Kept = read(vault, KEPT_FILE);
    let due: KeptDue = read(vault, DUE_FILE);
    let made: Vec<MadeNote> = read(vault, MADE_FILE);
    fn since<T>(held: BTreeMap<String, T>) -> BTreeMap<String, Since<T>> {
        let at = Instant::now();
        held.into_iter()
            .map(|(rel, what)| (rel, Since { what, at }))
            .collect()
    }
    with(&vault.id, |known| {
        if known.mark.is_some() || !known.files.is_empty() || !known.made.is_empty() {
            return;
        }
        known.placed = kept.placed;
        known.files = kept.files;
        known.moved = kept.moved;
        known.moved_entries = kept.moved_entries;
        known.left = kept.left;
        // Recover pending move entry identities from cached destination facts when upgrading
        // an older KEPT_FILE written before `moved_entries` existed.
        for to in known.moved.keys() {
            if !known.moved_entries.contains_key(to) {
                if let Some(facts) = known.files.get(to) {
                    known.moved_entries.insert(to.clone(), facts.entry.clone());
                }
            }
        }
        known.following = since(due.following);
        known.owed = since(due.owed);
        let now = Instant::now();
        for item in made.iter().filter(|item| item.entry.is_none()) {
            known.made_since.insert(item.id.clone(), now);
        }
        known.made = made;
    });
}

/// Whether a note made in `vault` can have a node: only then is it written as
/// its text alone.
pub(crate) fn takes(vault: &Vault) -> bool {
    crate::notes_files::is_files_vault(vault) && with(&vault.id, |known| known.placed)
}

/// Whether the title, description, tags and dates of the note at `rel` live on
/// its node, or will once it is made.
pub(crate) fn on_node(vault: &Vault, rel: &str) -> bool {
    moves(vault, rel)
        && with(&vault.id, |known| {
            known.node(rel).is_some() || known.unplaced(rel).is_some()
        })
}

/// What is laid over the file at `rel`; `None` where nothing is known of it.
pub(crate) fn facts(vault: &Vault, rel: &str) -> Option<FileFacts> {
    with(&vault.id, |known| known.shown(rel))
}

/// The paths of `vault`'s files as the drive has them, with what each holds
/// there: the index looks at one that holds something else.
pub(crate) fn in_drive(vault: &Vault) -> Vec<(String, Option<String>)> {
    with(&vault.id, |known| {
        let files = known.files.iter();
        files
            .map(|(rel, facts)| (rel.clone(), facts.content.clone()))
            .collect()
    })
}

/// The names the drive has in the folder `dir` of `vault`, those gone here
/// included: a note made under one of them would be that file to the drive.
pub(crate) fn names_in(vault: &Vault, dir: &str) -> Vec<String> {
    with(&vault.id, |known| {
        // Of a file moved here, both: the drive has it where it was.
        let paths = known.files.keys().chain(known.left.keys());
        let paths = paths.chain(known.moved.values());
        paths
            .filter_map(|rel| {
                let (at, name) = rel.rsplit_once('/').unwrap_or(("", rel));
                (at == dir).then(|| name.to_owned())
            })
            .collect()
    })
}

/// A note is about to be written at `made.path` as its text alone.
pub(crate) fn made(vault: &Vault, made: MadeNote) {
    with(&vault.id, |known| {
        known.untouched_made.remove(&made.id);
        known.creating.insert(made.id.clone());
        known.made_since.insert(made.id.clone(), Instant::now());
        known.clear_deferred(&format!("make:{}", made.id));
        known.made.retain(|other| other.id != made.id);
        // Oldest first, and never one still to be placed.
        let mut over = known.made.len().saturating_sub(MOST_MADE);
        known.made.retain(|other| {
            let drop = over > 0 && other.entry.is_some();
            over -= usize::from(drop);
            !drop
        });
        known.made.push(made);
        known.stirred = true;
    });
    keep_made(vault);
}

/// The note made as `id` was `written`, or was not: another one lies there then,
/// and is as it was.
pub(crate) fn made_is(vault: &Vault, id: &str, written: bool) {
    let was = with(&vault.id, |known| {
        let before = known.made.len();
        known.creating.remove(id);
        known.untouched_made.remove(id);
        if written {
            known.made_since.insert(id.to_owned(), Instant::now());
            known.clear_deferred(&format!("make:{id}"));
        } else {
            known.made_since.remove(id);
            known.again.remove(&format!("make:{id}"));
        }
        let path = known.made.iter().find(|made| made.id == id);
        let path = path.map(|made| made.path.clone());
        known.made.retain(|made| match written {
            true => made.id == id || made.entry.is_some() || Some(&made.path) != path.as_ref(),
            false => made.id != id,
        });
        known.stirred = true;
        known.made.len() != before
    });
    if was {
        keep_made(vault);
    }
}

/// Snapshot of persisted pending work captured at the start of a cold-start vault
/// scan, keyed by item identity so concurrent creations or edits during startup
/// are never erased by offline-deletion reconciliation.
#[derive(Default)]
pub(crate) struct ColdPending {
    following: Vec<(String, Instant)>,
    owed: Vec<(String, Instant)>,
    made: Vec<(String, String)>,
    entries: HashMap<String, String>,
    legacy_moved: Vec<(String, String)>,
    paths: Vec<String>,
}

impl ColdPending {
    pub(crate) fn paths(&self) -> &[String] {
        &self.paths
    }
}

/// Capture the pending work already loaded before a cold-start vault walk begins,
/// excluding in-progress `write_bare()` creations (`creating`).
pub(crate) fn cold_pending_snapshot(vault: &Vault) -> ColdPending {
    with(&vault.id, |known| {
        let following: Vec<(String, Instant)> = known
            .following
            .iter()
            .map(|(rel, since)| (rel.clone(), since.at))
            .collect();
        let owed: Vec<(String, Instant)> = known
            .owed
            .iter()
            .map(|(rel, since)| (rel.clone(), since.at))
            .collect();
        let made: Vec<(String, String)> = known
            .made
            .iter()
            .filter(|made| made.entry.is_none() && !known.creating.contains(&made.id))
            .map(|made| (made.path.clone(), made.id.clone()))
            .collect();
        let mut path_set = BTreeSet::new();
        path_set.extend(following.iter().map(|(rel, _)| rel.clone()));
        path_set.extend(owed.iter().map(|(rel, _)| rel.clone()));
        path_set.extend(made.iter().map(|(rel, _)| rel.clone()));
        path_set.extend(known.moved.keys().cloned());
        path_set.extend(known.moved_entries.keys().cloned());
        let mut entries = HashMap::new();
        for rel in &path_set {
            if let Some(entry) = known
                .moved_entries
                .get(rel)
                .or_else(|| known.files.get(rel).map(|facts| &facts.entry))
            {
                entries.insert(rel.clone(), entry.clone());
            }
        }
        let legacy_moved: Vec<(String, String)> = known
            .moved
            .iter()
            .filter(|(to, _)| !entries.contains_key(to.as_str()))
            .map(|(to, from)| (to.clone(), from.clone()))
            .collect();
        ColdPending {
            following,
            owed,
            made,
            entries,
            legacy_moved,
            paths: path_set.into_iter().collect(),
        }
    })
}

/// Reconcile confirmed offline deletions against a [`ColdPending`] snapshot,
/// removing only items whose identity still matches what was loaded before the
/// cold-start scan (leaving concurrent creations, edits, and renames intact).
pub(crate) fn reconcile_cold_missing(
    vault: &Vault,
    pending: &ColdPending,
    missing: &HashSet<String>,
) {
    if missing.is_empty() {
        return;
    }
    let (made_changed, kept_changed) = with(&vault.id, |known| {
        let mut made_changed = false;
        let mut kept_changed = false;
        let mut touched_any = false;

        for (rel, expected_at) in &pending.following {
            if missing.contains(rel)
                && known
                    .following
                    .get(rel)
                    .is_some_and(|since| since.at == *expected_at)
            {
                known.following.remove(rel);
                known.again.remove(&format!("title:{rel}"));
                touched_any = true;
            }
        }
        for (rel, expected_at) in &pending.owed {
            if missing.contains(rel)
                && known
                    .owed
                    .get(rel)
                    .is_some_and(|since| since.at == *expected_at)
            {
                known.owed.remove(rel);
                known.again.remove(&format!("block:{rel}"));
                touched_any = true;
            }
        }
        for (rel, expected_id) in &pending.made {
            if !missing.contains(rel) || known.creating.contains(expected_id) {
                continue;
            }
            let before = known.made.len();
            known.made.retain(|made| {
                !(made.id == *expected_id && made.entry.is_none() && made.path == *rel)
            });
            if known.made.len() != before {
                known.untouched_made.remove(expected_id);
                known.made_since.remove(expected_id);
                known.again.remove(&format!("make:{expected_id}"));
                made_changed = true;
                touched_any = true;
            }
        }
        for (rel, expected_entry) in &pending.entries {
            if !missing.contains(rel) {
                continue;
            }
            let matches_current = known
                .moved_entries
                .get(rel)
                .or_else(|| known.files.get(rel).map(|facts| &facts.entry))
                .is_some_and(|entry| entry == expected_entry);
            if !matches_current {
                continue;
            }
            let origin = known.moved.remove(rel);
            let moved_entry = known.moved_entries.remove(rel);
            let removed_facts = known.files.remove(rel);
            if let Some(entry) = moved_entry.or_else(|| removed_facts.map(|facts| facts.entry)) {
                known.reserve_left(rel, entry.clone());
                if let Some(origin) = origin {
                    known.reserve_left(&origin, entry);
                }
                known.confirm_gen = known.confirm_gen.wrapping_add(1);
                known.confirm_pending = CONFIRM_TRIES;
                kept_changed = true;
                touched_any = true;
            }
        }
        for (to, expected_from) in &pending.legacy_moved {
            if missing.contains(to)
                && !known.moved_entries.contains_key(to)
                && !known.files.contains_key(to)
                && known.moved.get(to) == Some(expected_from)
            {
                known.moved.remove(to);
                kept_changed = true;
                touched_any = true;
            }
        }
        if touched_any {
            known.snap_gen = known.snap_gen.wrapping_add(1);
            known.mark = None;
        }
        (made_changed, kept_changed)
    });
    if kept_changed {
        keep(vault);
    }
    if made_changed {
        keep_made(vault);
    }
}

/// Paths with pending local edits, unplaced new notes, or unresolved moves.
#[cfg(test)]
pub(crate) fn pending_paths(vault: &Vault) -> Vec<String> {
    cold_pending_snapshot(vault).paths
}

fn record_gone(vault_id: &str, rel: &str) -> (bool, bool) {
    with(vault_id, |known| {
        known.following.remove(rel);
        known.owed.remove(rel);
        known.again.remove(&format!("title:{rel}"));
        known.again.remove(&format!("block:{rel}"));
        known.clear_untouched_path(rel);
        let origin = known.moved.remove(rel);
        let moved_entry = known.moved_entries.remove(rel);
        let removed_facts = known.files.remove(rel);
        // A note made there next is another one, until the drive says otherwise.
        // When a renamed file (`A -> B`) is deleted before reconciliation (even if a
        // graph outage cleared `files`), reserve BOTH `B` and `A` under its saved
        // entry id without overwriting any other entry's reservation on those paths.
        let mut kept_changed = origin.is_some() || moved_entry.is_some() || removed_facts.is_some();
        if let Some(entry) = moved_entry.or_else(|| removed_facts.map(|facts| facts.entry)) {
            known.reserve_left(rel, entry.clone());
            if let Some(origin) = origin {
                known.reserve_left(&origin, entry);
            }
            known.confirm_gen = known.confirm_gen.wrapping_add(1);
            known.confirm_pending = CONFIRM_TRIES;
            kept_changed = true;
        }
        known.snap_gen = known.snap_gen.wrapping_add(1);
        known.mark = None;
        let removed_made_ids: Vec<String> = known
            .made
            .iter()
            .filter(|made| {
                made.entry.is_none() && made.path == rel && !known.creating.contains(&made.id)
            })
            .map(|made| made.id.clone())
            .collect();
        for id in &removed_made_ids {
            known.made_since.remove(id);
            known.again.remove(&format!("make:{id}"));
        }
        let before = known.made.len();
        known.made.retain(|made| {
            made.entry.is_some() || made.path != rel || known.creating.contains(&made.id)
        });
        (known.made.len() != before, kept_changed)
    })
}

/// The note at `rel` is gone.
pub(crate) fn gone(vault: &Vault, rel: &str) {
    let (was, kept_changed) = record_gone(&vault.id, rel);
    if kept_changed {
        keep(vault);
    }
    if was {
        keep_made(vault);
    }
}

/// Reconcile a batch of confirmed external deletions with at most one cache flush.
pub(crate) fn gone_many(vault: &Vault, rels: &[String]) {
    if rels.is_empty() {
        return;
    }
    let mut any_made = false;
    let mut any_kept = false;
    for rel in rels {
        let (made_changed, kept_changed) = record_gone(&vault.id, rel);
        any_made |= made_changed;
        any_kept |= kept_changed;
    }
    if any_kept {
        keep(vault);
    }
    if any_made {
        keep_made(vault);
    }
}

/// keeper, or somebody, moved the note at `from` to `to`; [`keep_due`] keeps it.
pub(crate) fn renamed(vault: &Vault, from: &str, to: &str) {
    let made = with(&vault.id, |known| {
        if from == to {
            return false;
        }
        known.snap_gen = known.snap_gen.wrapping_add(1);
        known.clear_untouched_path(from);
        known.clear_untouched_path(to);
        // Another device's file takes its place, and what the map says of that
        // place is said of the other: this one is a note of its own now.
        let copy = |rel| !originals_of(rel).is_empty();
        if copy(to) && !copy(from) {
            known.following.remove(from);
            known.owed.remove(from);
        } else {
            let facts = known.files.remove(from);
            let entry_id = known
                .moved_entries
                .remove(from)
                .or_else(|| facts.as_ref().map(|f| f.entry.clone()));
            if let Some(entry_id) = entry_id {
                let replaced_files = match facts {
                    Some(f) => known.files.insert(to.to_owned(), f),
                    None => known.files.remove(to),
                };
                let replaced_moved = known.moved_entries.remove(to);
                if replaced_files.is_some() || replaced_moved.is_some() {
                    if let Some(replaced_entry) =
                        replaced_moved.or_else(|| replaced_files.map(|r| r.entry))
                    {
                        known.reserve_left(to, replaced_entry);
                    }
                    known.moved.remove(to);
                }
                match known.moved.remove(from) {
                    Some(first) if first == to => {
                        // Round-trip back to the drive's last-known path for `entry_id`
                        // (e.g. `A -> B -> A`, or `A -> B -> C` after drive saw `B` then `C -> B`).
                        // Release `to`, reserve departed `from` (`C`) in case the drive briefly
                        // processed `from` before observing `from -> to`, and retain
                        // `moved_entries[to]` until a fresh snapshot confirms `to` (without
                        // adding `to` to `moved`, so idle cadence stays 60 s).
                        known.release_left(to, &entry_id);
                        known.reserve_left(from, entry_id.clone());
                        known.moved_entries.insert(to.to_owned(), entry_id);
                        known.mark = None;
                    }
                    Some(first) => {
                        // Chained move (A -> B -> C, or return to intermediate A -> B -> C -> B):
                        // release any stale reservation of `entry_id` at `to`, preserve `from` in
                        // `left`, and record `to -> entry_id` in `moved_entries`.
                        known.release_left(to, &entry_id);
                        known.moved.insert(to.to_owned(), first);
                        known.moved_entries.insert(to.to_owned(), entry_id.clone());
                        known.reserve_left(from, entry_id);
                    }
                    None => {
                        // First move (A -> B): record `from` as departed with its entry id.
                        known.release_left(to, &entry_id);
                        known.moved.insert(to.to_owned(), from.to_owned());
                        known.moved_entries.insert(to.to_owned(), entry_id.clone());
                        known.reserve_left(from, entry_id);
                    }
                }
                known.unkept = true;
            }
        }
        if let Some(since) = known.following.remove(from) {
            known.following.insert(to.to_owned(), since);
            known.again.remove(&format!("title:{from}"));
            known.again.remove(&format!("title:{to}"));
        }
        if let Some(since) = known.owed.remove(from) {
            known.owed.insert(to.to_owned(), since);
            known.again.remove(&format!("block:{from}"));
            known.again.remove(&format!("block:{to}"));
        }
        known.stirred = true;
        let moved_made_id = known.unplaced_mut(from).map(|made| {
            to.clone_into(&mut made.path);
            made.id.clone()
        });
        if let Some(id) = moved_made_id {
            known.made_since.insert(id.clone(), Instant::now());
            known.clear_deferred(&format!("make:{id}"));
            true
        } else {
            false
        }
    });
    if made {
        keep_made(vault);
    }
}

/// The file at `rel` was read anew: with `before`, it had another block when it
/// was read last. Its node is told once the drive has this version ([`settle`]).
pub(crate) fn read_anew(vault: &Vault, rel: &str, before: &Filed, now: &Filed) {
    if !crate::notes_files::is_files_vault(vault) {
        return;
    }
    // Even body-only edits (same frontmatter block) invalidate untouched-draft status
    // and wake any stalled-upload backoff for an unplaced draft at `rel`.
    if before.content != now.content {
        with(&vault.id, |known| {
            known.clear_untouched_path(rel);
            let ids: Vec<String> = known
                .made
                .iter()
                .filter(|made| made.entry.is_none() && made.path == rel)
                .map(|made| made.id.clone())
                .collect();
            for id in ids {
                known.made_since.insert(id.clone(), Instant::now());
                known.clear_deferred(&format!("make:{id}"));
            }
        });
    }
    if before.block == now.block {
        return;
    }
    with(&vault.id, |known| {
        let owed = known.owed.remove(rel).map(|owed| owed.what);
        let Owed { mut told, ours } = owed.unwrap_or_default();
        let ours = ours.filter(|ours| *ours == now.block);
        // A version the drive had may have been told by the device that wrote it;
        // one that never left this device was not.
        let had = known
            .files
            .get(rel)
            .and_then(|facts| facts.content.as_ref());
        let had = told.is_empty() || had == Some(&before.content);
        if had && told.last() != Some(&before.block) {
            told.push(before.block.clone());
        }
        if told.len() > MOST_TOLD {
            told.remove(1);
        }
        if told.iter().any(|told| *told != now.block) {
            let (what, at) = (Owed { told, ours }, Instant::now());
            known.owed.insert(rel.to_owned(), Since { what, at });
            known.clear_deferred(&format!("block:{rel}"));
        }
    });
}

/// keeper's editor saved the note at `rel`, its text `was` before: a title that
/// said what the heading says goes on saying it.
pub(crate) fn saved(vault: &Vault, rel: &str, was: &str, now: &str) {
    if was == now {
        return;
    }
    let (made, follows) = with(&vault.id, |known| {
        let at = Instant::now();
        if let Some(made) = known.unplaced_mut(rel) {
            let id = made.id.clone();
            let title = title_after(&made.title, was, now);
            if let Some(title) = title {
                made.title = title;
                known.untouched_made.remove(&id);
                known.made_since.insert(id.clone(), at);
                known.clear_deferred(&format!("make:{id}"));
                known.titled.insert(id, at);
                known.stirred = true;
                return (true, false);
            }
            known.untouched_made.remove(&id);
            known.made_since.insert(id.clone(), at);
            known.clear_deferred(&format!("make:{id}"));
            return (false, false);
        }
        let Some(node) = known.node(rel) else {
            return (false, false);
        };
        let over = node.title.clone();
        let held = known.following.get(rel).map(|since| &since.what);
        let held = held.filter(|held| held.over == over);
        let shown = held.map_or(&over, |held| &held.title);
        let Some(title) = title_after(shown, was, now) else {
            return (false, false);
        };
        match title == over {
            true => drop(known.following.remove(rel)),
            false => {
                let what = Following { title, over };
                known.following.insert(rel.to_owned(), Since { what, at });
                known.clear_deferred(&format!("title:{rel}"));
            }
        }
        known.stirred = true;
        (false, true)
    });
    if made {
        keep_made(vault);
    }
    if follows {
        keep_due(vault);
    }
}

/// The ids of new notes an editor holds: such a note goes by the id it was
/// opened under. Whether that is another set than before.
fn look_who_is_open(vault: &Vault) -> bool {
    let open = crate::notes_ipc::open_ids(&vault.id);
    with(&vault.id, |known| {
        let made = known.made.iter().map(|made| &made.id);
        let open: HashSet<String> = made.filter(|id| open.contains(*id)).cloned().collect();
        let moved = open != known.open;
        if moved {
            for id in known.open.symmetric_difference(&open) {
                known.untouched_made.remove(id);
            }
        }
        known.open = open;
        moved
    })
}

impl Known {
    fn clear_untouched_path(&mut self, rel: &str) {
        let ids: Vec<String> = self
            .made
            .iter()
            .filter(|made| made.entry.is_none() && made.path == rel)
            .map(|made| made.id.clone())
            .collect();
        for id in ids {
            self.untouched_made.remove(&id);
        }
    }

    /// Whether local changes or open-editor state transitions await
    /// reconciliation with the map (kept on the fast [`EVERY`] cadence even
    /// while keeper is unfocused). Historical placed `made` entries
    /// (`entry.is_some()`), untouched blank drafts (`untouched_made`), name
    /// reservations (`left`), and backed-off retries (`!self.may(...)`) are not
    /// counted as pending.
    fn has_pending(&self, open: &HashSet<String>) -> bool {
        if self.stirred
            || self.confirm_pending > 0
            || !self.moved.is_empty()
            || self
                .following
                .keys()
                .any(|rel| self.may(&format!("title:{rel}")))
            || self
                .owed
                .keys()
                .any(|rel| self.may(&format!("block:{rel}")))
        {
            return true;
        }
        if self.made.iter().any(|made| {
            made.entry.is_none()
                && !self.untouched_made.contains(&made.id)
                && (made.of.is_none() || made.told != Some(made.facts()))
                && self.may(&format!("make:{}", made.id))
        }) {
            return true;
        }
        let open_made_count = self
            .made
            .iter()
            .filter(|made| open.contains(&made.id))
            .count();
        open_made_count != self.open.len() || self.open.iter().any(|id| !open.contains(id))
    }
}

/// Whether it is time to ask `vault`'s map again.
pub(crate) fn due(vault: &Vault) -> bool {
    if !crate::notes_files::is_files_vault(vault) {
        return false;
    }
    let focused = any_window_focused();
    let woke_at = focused.then(last_woke_at).flatten();
    let open = if focused {
        None
    } else {
        Some(crate::notes_ipc::open_ids(&vault.id))
    };
    with(&vault.id, |known| {
        let Some(asked) = known.asked else {
            return true;
        };
        let pending = !focused && open.as_ref().is_some_and(|ids| known.has_pending(ids));
        if known.rare {
            let every = if focused || pending {
                SELDOM
            } else {
                IDLE_EVERY
            };
            return asked.elapsed() >= every;
        }
        if woke_at.is_some_and(|woke| asked < woke) {
            return true;
        }
        let every = if focused || pending {
            EVERY
        } else {
            IDLE_EVERY
        };
        asked.elapsed() >= every
    })
}

/// Confirm a successful graph write with an immediate `ask()`, keeping bounded
/// fast-cadence confirmation retries if that immediate read fails transiently.
async fn confirm_after_edit(map: &dyn Map, vault: &Vault) {
    with(&vault.id, |known| {
        known.confirm_gen = known.confirm_gen.wrapping_add(1);
        known.confirm_pending = CONFIRM_TRIES;
    });
    ask(map, vault).await;
}

/// One round: what the map says, what is due to be told, and what it says then.
/// Whether the index has something to lay out anew.
pub(crate) async fn round(map: &dyn Map, vault: &Vault) -> bool {
    ask(map, vault).await;
    if settle(map, vault).await {
        confirm_after_edit(map, vault).await;
    }
    take_stirred(vault)
}

/// Whether anything here is not in the index yet; it is once this is asked.
pub(crate) fn take_stirred(vault: &Vault) -> bool {
    let open = look_who_is_open(vault);
    with(&vault.id, |known| std::mem::take(&mut known.stirred)) || open
}

#[derive(Deserialize)]
struct Told {
    mark: String,
    unchanged: bool,
    placed: bool,
    #[serde(default)]
    notes: Vec<ToldNote>,
    #[serde(default)]
    next: Option<String>,
}

#[derive(Deserialize)]
struct ToldNote {
    path: String,
    #[serde(flatten)]
    facts: FileFacts,
}

/// Where `vault`'s drive is, as the graph's operations name it.
async fn place(map: &dyn Map, vault: &Vault) -> Option<Place> {
    if let Some(place) = with(&vault.id, |known| known.place.clone()) {
        return Some(place);
    }
    let held = crate::files_drives::by_id(&vault.id)?;
    // The address as the runtime has it: a drive's reference spells it its own way.
    let domains = map.call("app.domains", json!({})).await.ok()?;
    let domain = domains["domains"]
        .as_array()?
        .iter()
        .find(|at| at["domain"] == held.domain.as_str())?;
    let place = Place {
        server: domain["server"].as_str()?.to_owned(),
        domain: held.domain,
        drive: held.drive,
    };
    with(&vault.id, |known| known.place = Some(place.clone()));
    Some(place)
}

/// Read what the map says of `vault`'s files, where it says something else than
/// before.
pub(crate) async fn ask(map: &dyn Map, vault: &Vault) {
    enum AskOutcome {
        Superseded,
        Applied(bool),
    }

    let _one = ASKING.lock().await;
    let (confirm_gen_at_start, snap_gen_at_start, sent_mark) = with(&vault.id, |known| {
        known.asked = Some(Instant::now());
        (known.confirm_gen, known.snap_gen, known.mark.clone())
    });
    let Some(place) = place(map, vault).await else {
        with(&vault.id, |known| {
            known.nowhere = known.nowhere.saturating_add(1);
            known.rare = known.nowhere > 10;
            if known.confirm_gen == confirm_gen_at_start {
                known.confirm_pending = known.confirm_pending.saturating_sub(1);
            }
        });
        return;
    };
    let mut mark = sent_mark.clone();
    let mut first: Option<String> = None;
    let mut after: Option<String> = None;
    let mut files = BTreeMap::new();
    let told = loop {
        let input = json!({
            "target": {"server": place.server, "domain": place.domain}, "drive": place.drive,
            "folder": vault.config.subfolder, "known": mark, "after": after, "limit": PAGE,
        });
        let answer = match map.call("graph.notes", input).await {
            Ok(answer) => answer,
            Err(error) => {
                not_told(vault, &error, confirm_gen_at_start);
                return;
            }
        };
        let mut told: Told = match serde_json::from_value::<Told>(answer) {
            // What moves while the pages are read is asked for again: the mark
            // is the first one's.
            Ok(told) => Told {
                mark: first.get_or_insert(told.mark).clone(),
                ..told
            },
            Err(error) => {
                with(&vault.id, |known| {
                    if known.confirm_gen == confirm_gen_at_start {
                        known.confirm_pending = known.confirm_pending.saturating_sub(1);
                    }
                });
                tracing::warn!(vault = %vault.id, %error, "notes: the map's answer did not read");
                return;
            }
        };
        let page = std::mem::take(&mut told.notes).into_iter();
        files.extend(page.map(|note| (note.path, note.facts)));
        after = told.next.clone();
        mark = None;
        if after.is_none() || told.unchanged {
            break told;
        }
    };
    let outcome = with(&vault.id, |known| {
        known.rare = false;
        (known.nowhere, known.unmapped) = (0, 0);
        // If a local rename or deletion happened while `graph.notes` was in flight,
        // reject the superseded snapshot (full or unchanged) so older remote state
        // cannot prematurely settle or release post-mutation reservations.
        if known.snap_gen != snap_gen_at_start || (told.unchanged && known.mark != sent_mark) {
            known.asked = None;
            return AskOutcome::Superseded;
        }
        if known.confirm_gen == confirm_gen_at_start {
            known.confirm_pending = 0;
        }
        if told.unchanged {
            known.mark = Some(told.mark);
            let moved = known.placed != told.placed;
            known.placed = told.placed;
            if !known.left.is_empty() {
                let left_was = known.left.clone();
                known.release_settled_left();
                return AskOutcome::Applied(moved || known.left != left_was);
            }
            return AskOutcome::Applied(moved);
        }
        let remote_live_entries: HashSet<String> =
            files.values().map(|facts| facts.entry.clone()).collect();
        let was = std::mem::replace(&mut known.files, files);
        let ways = known.moved.clone();
        let left_was = known.left.clone();
        let moved_entries_was = known.moved_entries.clone();
        known.mark = Some(told.mark);
        known.follow_moves();
        known.reconcile_left(&remote_live_entries);
        known.wake_deferred_on_change(&was);
        let moved = known.placed != told.placed || known.files != was || known.moved != ways;
        known.placed = told.placed;
        known.stirred |= moved;
        AskOutcome::Applied(
            moved || known.left != left_was || known.moved_entries != moved_entries_was,
        )
    });
    match outcome {
        AskOutcome::Superseded => {}
        AskOutcome::Applied(moved) => {
            if moved {
                keep(vault);
            }
            weigh(vault);
        }
    }
}

/// Look at the made notes against what the map says of their files.
fn weigh(vault: &Vault) {
    let mut changed = false;
    let waiting: Vec<MadeNote> = with(&vault.id, |known| {
        let made = known.made.iter().filter(|made| made.entry.is_none());
        made.cloned().collect()
    });
    for made in waiting {
        let holds = holds(vault, &made.path);
        let copy = own_copy(vault, &made, holds.as_ref());
        let missing = holds.is_none() && copy.is_none();
        changed |= with(&vault.id, |known| {
            let key = format!("make:{}", made.id);
            let is_copy = copy.is_some();
            if is_copy {
                known.untouched_made.remove(&made.id);
                known.made_since.insert(made.id.clone(), Instant::now());
                known.clear_deferred(&key);
            } else if missing {
                // Missing or transiently unreadable draft: apply bounded exponential backoff
                // instead of removing its untouched marker and pinning fast polling.
                if known.may(&key) {
                    known.defer(&key);
                }
            } else if made.blank.is_some() {
                if holds == made.blank {
                    known.untouched_made.insert(made.id.clone());
                } else {
                    known.untouched_made.remove(&made.id);
                }
            }
            let changed = match copy {
                Some(copy) => {
                    let held = known.made.iter_mut().find(|held| held.id == made.id);
                    held.map(|held| held.path = copy).is_some()
                }
                None => known.weigh(&made.id, holds),
            };
            if !missing && !is_copy {
                let state = known
                    .made
                    .iter()
                    .find(|held| held.id == made.id)
                    .map(|held| (held.entry.is_some(), held.of.is_some(), held.told.is_some()));
                match state {
                    Some((true, _, _)) => {
                        known.made_since.remove(&made.id);
                        known.again.remove(&key);
                    }
                    Some((false, true, told_some)) => {
                        known.made_since.remove(&made.id);
                        if !told_some {
                            known.clear_deferred(&key);
                        }
                    }
                    Some((false, false, _)) => {
                        if known.untouched_made.contains(&made.id) {
                            known.clear_deferred(&key);
                        } else if changed {
                            known.made_since.insert(made.id.clone(), Instant::now());
                            known.clear_deferred(&key);
                        } else {
                            let since = *known
                                .made_since
                                .entry(made.id.clone())
                                .or_insert_with(Instant::now);
                            if since.elapsed() >= RETRY {
                                if known.may(&key) {
                                    known.defer(&key);
                                }
                            } else {
                                known.clear_deferred(&key);
                            }
                        }
                    }
                    None => {}
                }
            }
            known.stirred |= changed;
            changed
        });
    }
    if changed {
        keep_made(vault);
    }
}

/// What the file at `rel` holds, as a drive names a content.
fn holds(vault: &Vault, rel: &str) -> Option<String> {
    let text = notes_vault::read_note(vault, rel).ok()?;
    Some(content_of(text.as_bytes()))
}

/// Whether the entry `entry` was made after the note `made`, by their ids.
fn younger(entry: &str, made: &str) -> bool {
    let time = |id: &str| ulid::Ulid::from_string(id).map(|id| id.timestamp_ms());
    matches!((time(entry), time(made)), (Ok(entry), Ok(made)) if entry >= made)
}

/// Where the drive moved the file of `made`, at whose path another device's
/// version lies now, which `holds` this: the two were made apart, and this
/// device's is a conflict copy beside it. `None` where it is where it was: the
/// other device wrote on in it.
fn own_copy(vault: &Vault, made: &MadeNote, holds: Option<&String>) -> Option<String> {
    let theirs = with(&vault.id, |known| {
        let facts = known.files.get(&made.path);
        facts.is_some_and(|facts| !facts.here && facts.content.as_ref() == holds)
    });
    if !theirs || made.of.is_some() || made.held.as_ref() == holds {
        return None;
    }
    let (dir, _) = made.path.rsplit_once('/').unwrap_or(("", &made.path));
    let names = notes_vault::taken_names(vault, dir).ok()?;
    let mut copies: Vec<String> = names
        .into_iter()
        .map(|name| match dir {
            "" => name,
            dir => format!("{dir}/{name}"),
        })
        .filter(|rel| originals_of(rel).contains(&made.path))
        .collect();
    with(&vault.id, |known| {
        copies.retain(|rel| {
            let facts = known.files.get(rel);
            facts.is_none_or(|facts| facts.here && younger(&facts.entry, &made.id))
        });
    });
    copies.sort();
    let same = copies
        .iter()
        .find(|rel| made.held.is_some() && self::holds(vault, rel) == made.held);
    same.or(copies.last()).cloned()
}

/// The map did not say: where it is not on this device no note has a node.
fn not_told(vault: &Vault, error: &CoreError, confirm_gen_at_start: u64) {
    let none = matches!(
        error.reason.as_str(),
        "graph_unavailable" | "unknown_operation"
    );
    let had = with(&vault.id, |known| {
        if known.confirm_gen == confirm_gen_at_start {
            known.confirm_pending = known.confirm_pending.saturating_sub(1);
        }
        if !none {
            known.rare = !error.retryable;
            return false;
        }
        // A service that is only starting says so too.
        known.unmapped = known.unmapped.saturating_add(1);
        known.rare = known.unmapped > 10;
        if known.unmapped < 4 {
            return false;
        }
        known.mark = None;
        known.placed = false;
        let had = !known.files.is_empty();
        known.files.clear();
        known.stirred |= had;
        had
    });
    if had {
        keep(vault);
    }
    tracing::debug!(vault = %vault.id, reason = %error.reason, "notes: the map did not say");
}

/// Why an edit was not taken, in a sentence for the person.
enum Refusal {
    /// The graph could not be asked, or is busy with the change before.
    Later(String),
    No(String),
}

impl Refusal {
    fn sentence(self) -> String {
        match self {
            Self::Later(sentence) | Self::No(sentence) => sentence,
        }
    }
}

/// One edit of the graph as the person.
async fn edit(map: &dyn Map, vault: &Vault, edit: &Value) -> Result<(), Refusal> {
    let Some(place) = place(map, vault).await else {
        let sentence = "keeper cannot reach this note's drive now. Try again.";
        return Err(Refusal::Later(sentence.to_owned()));
    };
    let target = json!({"server": place.server, "domain": place.domain});
    let input = json!({"target": target, "edit": edit});
    // The change before it is on its way to the server: that takes a moment.
    for _ in 0..20 {
        let answer = match map.call("graph.edit", input.clone()).await {
            Ok(answer) => answer,
            // What the operation itself says no to, it says in its answer.
            Err(error) => return Err(Refusal::Later(error.message)),
        };
        let sentence = answer["sentence"].as_str().unwrap_or_default();
        if answer["ok"] == true {
            return Ok(());
        }
        if !being_sent(sentence) {
            return Err(Refusal::No(sentence.to_owned()));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let sentence = "The change before this one is still being saved. Make it again in a moment.";
    Err(Refusal::Later(sentence.to_owned()))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn being_sent(sentence: &str) -> bool {
    sentence == keeper_graph::ui::SENDING
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn being_sent(_: &str) -> bool {
    false
}

/// The person sets `fields` of the note at `rel`: on its node, in one change,
/// and in no file.
pub(crate) async fn set(
    map: &dyn Map,
    vault: &Vault,
    rel: &str,
    fields: &NoteFieldsReq,
) -> Result<(), String> {
    if fields.title.as_ref().is_some_and(|t| t.trim().is_empty()) {
        return Err("A note needs a title.".to_owned());
    }
    let tag = |tag: &String| {
        let canonical = normalise_all([tag.as_str()]).pop();
        canonical.ok_or_else(|| format!("“{tag}” is not a tag: it needs a letter or a digit."))
    };
    let add: Vec<String> = fields.add_tags.iter().map(tag).collect::<Result<_, _>>()?;
    let remove: Vec<String> = fields
        .remove_tags
        .iter()
        .map(tag)
        .collect::<Result<_, _>>()?;
    if remove.iter().any(|tag| is_private(tag)) && private_by_file(vault, rel) {
        return Err(
            "The note's file says itself that it is private, and keeper changes no file \
             for a tag. Take the tag out of the file in another program."
                .to_owned(),
        );
    }
    let node = with(&vault.id, |known| {
        let Some(made) = known.unplaced_mut(rel) else {
            return known.node(rel).map(|node| node.id.clone());
        };
        let id = made.id.clone();
        if let Some(title) = &fields.title {
            title.trim().clone_into(&mut made.title);
        }
        if let Some(description) = &fields.description {
            let said = description.trim();
            made.description = (!said.is_empty()).then(|| said.to_owned());
        }
        made.tags.retain(|tag| !remove.contains(tag));
        made.tags.extend(add.iter().cloned());
        made.tags.sort();
        made.tags.dedup();
        known.untouched_made.remove(&id);
        known.stirred = true;
        Some(String::new())
    });
    match node.as_deref() {
        None => return Err("This note's properties are in its file.".to_owned()),
        // Its node is made with them.
        Some("") => {
            keep_made(vault);
            return Ok(());
        }
        Some(node) => {
            // What a person says goes before what a heading would.
            let followed = fields.title.as_ref().and_then(|_| {
                let followed = with(&vault.id, |known| known.following.remove(rel));
                keep_due(vault);
                followed
            });
            let asked = json!({"kind": "set_fields", "node_id": node, "title": fields.title,
                "description": fields.description, "add_tags": add, "remove_tags": remove});
            if let Err(refusal) = edit(map, vault, &asked).await {
                if let Some(followed) = followed {
                    with(&vault.id, |known| {
                        known.following.entry(rel.to_owned()).or_insert(followed);
                    });
                    keep_due(vault);
                }
                return Err(refusal.sentence());
            }
        }
    }
    confirm_after_edit(map, vault).await;
    Ok(())
}

/// Whether the block of the file at `rel` has a tag that makes a note private.
fn private_by_file(vault: &Vault, rel: &str) -> bool {
    let Ok(text) = notes_vault::read_note(vault, rel) else {
        return false;
    };
    let block = Frontmatter::parse(&text).0;
    ["tags", "tag"].iter().any(|key| {
        let said = block.get(key).map(|value| value.index_string());
        let said = said.unwrap_or_default();
        let said: Vec<&str> = said.split([FIELD_LIST_SEPARATOR, ',', ' ']).collect();
        normalise_all(said).iter().any(|tag| is_private(tag))
    })
}

/// Tell the map what follows from files and holds still. Whether anything was.
pub(crate) async fn settle(map: &dyn Map, vault: &Vault) -> bool {
    let open = crate::notes_ipc::open_ids(&vault.id);
    let mut any = false;
    for made in with(&vault.id, |known| known.to_make(&open)) {
        any |= make(map, vault, &made).await;
    }
    for rel in with(&vault.id, |known| known.to_name()) {
        any |= title(map, vault, &rel).await;
    }
    for rel in with(&vault.id, |known| known.to_tell()) {
        any |= block(map, vault, &rel).await;
    }
    if any {
        keep_due(vault);
    }
    any
}

/// `key` was offered, and refused or not: taken with `take` when it was not, and
/// when it was refused often enough.
fn offered(
    vault: &Vault,
    key: &str,
    done: Result<(), Refusal>,
    take: impl FnOnce(&mut Known),
) -> bool {
    with(&vault.id, |known| {
        let refusal = match done {
            Ok(()) => {
                known.again.remove(key);
                take(known);
                return true;
            }
            Err(Refusal::Later(_)) => {
                known.later(key);
                return false;
            }
            Err(Refusal::No(refusal)) => refusal,
        };
        let tries = known.refused(key);
        tracing::info!(vault = %vault.id, %key, %refusal, tries, "notes: the map did not take it");
        if tries >= TRIES {
            known.again.remove(key);
            take(known);
        }
        false
    })
}

fn still(at: Instant) -> bool {
    at.elapsed() >= QUIET
}

impl Known {
    /// The new notes whose files the drive has, with something their nodes do
    /// not say yet, that nobody is just naming.
    fn to_make(&self, open: &HashSet<String>) -> Vec<MadeNote> {
        let made = self.made.iter().filter(|made| {
            let titled = self.titled.get(&made.id).is_none_or(|at| still(*at));
            made.entry.is_none()
                && made.of.is_some()
                && made.told != Some(made.facts())
                && (titled || !open.contains(&made.id))
                && self.may(&format!("make:{}", made.id))
        });
        made.cloned().collect()
    }

    /// The files whose titles follow their headings.
    fn to_name(&self) -> Vec<String> {
        let held = self.following.iter().filter(|(_, since)| still(since.at));
        held.map(|(rel, _)| rel.clone())
            .filter(|rel| self.may(&format!("title:{rel}")))
            .collect()
    }

    /// The files whose nodes may say an older block.
    fn to_tell(&self) -> Vec<String> {
        let held = self.owed.keys().cloned();
        held.filter(|rel| self.may(&format!("block:{rel}")))
            .collect()
    }
}

/// Make the node of a new note with what was said of it, or tell it what was
/// said since.
async fn make(map: &dyn Map, vault: &Vault, made: &MadeNote) -> bool {
    let now = made.facts();
    let key = format!("make:{}", made.id);
    let said = match &made.told {
        Some(told) => {
            let node = with(&vault.id, |known| {
                let node = known.node(&made.path).map(|node| node.id.clone());
                let matched = node.filter(|_| {
                    known.files[&made.path].entry == made.of.clone().unwrap_or_default()
                });
                if matched.is_none() {
                    known.defer(&key);
                }
                matched
            });
            let Some(node) = node else {
                return false;
            };
            let gone = told.tags.iter().filter(|tag| !now.tags.contains(tag));
            let description = now.description.clone().unwrap_or_default();
            json!({"kind": "set_fields", "node_id": node,
                "title": (now.title != told.title).then_some(&now.title),
                "description": (now.description != told.description).then_some(description),
                "add_tags": now.tags, "remove_tags": gone.collect::<Vec<_>>()})
        }
        None => {
            let Ok(text) = notes_vault::read_note(vault, &made.path) else {
                with(&vault.id, |known| {
                    known.defer(&key);
                });
                return false;
            };
            // Nobody wrote in it: it may be gone with its editor.
            if made.blank.as_deref() == Some(content_of(text.as_bytes()).as_str())
                || crate::notes_ipc::is_untouched(&made.id, &text)
            {
                with(&vault.id, |known| {
                    known.untouched_made.insert(made.id.clone());
                });
                return false;
            }
            with(&vault.id, |known| {
                known.untouched_made.remove(&made.id);
            });
            json!({"kind": "add_entry", "entry_id": made.of, "text": text, "said": {
                "title": made.title, "description": made.description, "tags": made.tags,
                "captured": made.captured, "from_template": made.from_template,
                "from_template_id": made.from_template_id}})
        }
    };
    let done = edit(map, vault, &said).await;
    let told = with(&vault.id, |known| {
        match done {
            Ok(()) => drop(known.again.remove(&key)),
            Err(Refusal::Later(_)) => {
                known.later(&key);
                return false;
            }
            // Never let go of: its title is nowhere else.
            Err(Refusal::No(refusal)) => {
                let tries = known.refused(&key);
                tracing::info!(vault = %vault.id, %refusal, tries, "notes: a new note has no node yet");
                return false;
            }
        }
        if let Some(held) = known.made.iter_mut().find(|held| held.id == made.id) {
            held.told = Some(now);
        }
        true
    });
    if told {
        keep_made(vault);
    }
    told
}

/// Tell the node of the file at `rel` the title its heading gives it, where the
/// node still has the one it goes over.
async fn title(map: &dyn Map, vault: &Vault, rel: &str) -> bool {
    let key = format!("title:{rel}");
    let text = notes_vault::read_note(vault, rel).ok();
    let heads = text.map(|text| heading(split_note(&text).1));
    let due = with(&vault.id, |known| {
        let Some(node) = known.node(rel) else {
            known.defer(&key);
            return None;
        };
        let (id, title) = (node.id.clone(), node.title.clone());
        let what = known.following.get(rel)?.what.clone();
        if what.over != title || heads.as_ref() != Some(&what.title) {
            // Somebody named the note meanwhile, or the file has another text.
            known.following.remove(rel);
            known.again.remove(&key);
            known.stirred = true;
            return None;
        }
        Some((id, what.title))
    });
    let Some((node, title)) = due else {
        return false;
    };
    let said = json!({"kind": "set_fields", "node_id": node, "title": title});
    let done = edit(map, vault, &said).await;
    let taken = done.is_ok();
    offered(vault, &key, done, |known| {
        if known
            .following
            .get(rel)
            .is_some_and(|since| since.what.title == title)
        {
            known.following.remove(rel);
        }
        if !taken {
            return;
        }
        // Until the map is asked again, and for what was typed meanwhile.
        if let Some(since) = known.following.get_mut(rel) {
            since.what.over.clone_from(&title);
        }
        let node = known
            .files
            .get_mut(rel)
            .and_then(|facts| facts.node.as_mut());
        if let Some(node) = node {
            node.title = title;
            node.waiting = true;
        }
    })
}

/// Tell the node of the file at `rel` what its block says now, where this device
/// changed it and the drive has that version: each value only where the node
/// still says what one of the blocks before it said.
async fn block(map: &dyn Map, vault: &Vault, rel: &str) -> bool {
    let key = format!("block:{rel}");
    let let_go = |known: &mut Known| {
        known.owed.remove(rel);
        known.again.remove(&key);
    };
    let Ok(text) = notes_vault::read_note(vault, rel) else {
        with(&vault.id, |known| {
            known.defer(&key);
        });
        return false;
    };
    let content = content_of(text.as_bytes());
    let (now, body) = split_note(&text);
    let due = with(&vault.id, |known| {
        let Some(facts) = known.files.get(rel).cloned() else {
            known.defer(&key);
            return None;
        };
        let since = known.owed.get_mut(rel)?;
        if facts.content.as_ref() != Some(&content) {
            // Keep fast polling while the drive uploads a fresh edit; once RETRY
            // elapses without matching content, back off exponentially (waking as
            // soon as `ask()` observes `files[rel]` change).
            if since.at.elapsed() >= RETRY {
                known.defer(&key);
            }
            return None;
        }
        if facts.here {
            since.what.ours = Some(now.to_owned());
        }
        let (owed, at) = (since.what.clone(), since.at);
        // As it was; or another device's change, which that device tells. A file
        // without a node is read as it is by the import that makes one.
        let mine = owed.ours.as_deref() == Some(now) && owed.told.iter().any(|told| told != now);
        let Some(node) = facts.node.filter(|_| mine) else {
            let_go(known);
            return None;
        };
        still(at).then_some((node.id, owed.told, at))
    });
    let Some((node, before, at)) = due else {
        return false;
    };
    let mut done = Ok(());
    for told in before.iter().filter(|told| *told != now) {
        // Not the very bytes that were there, by the last line end: to the mark
        // `keeper:written` those would say that keeper's editor wrote these over
        // them (D-64), and any program may have.
        let said = json!({"kind": "sync_document", "node_id": node,
            "before": format!("{told}{body}\n"), "text": text});
        done = edit(map, vault, &said).await;
        if done.is_err() {
            break;
        }
    }
    offered(vault, &key, done, |known| {
        // Changed again meanwhile: that is told next, over this one.
        match known.owed.get_mut(rel) {
            Some(since) if since.at != at => since.what.told = vec![now.to_owned()],
            _ => let_go(known),
        }
    })
}

/// As if keeper had just started, for a test.
#[cfg(test)]
pub(crate) fn forget(vault: &Vault) {
    known().remove(&vault.id);
}

/// As a test knows where the drive is.
#[cfg(test)]
pub(crate) fn placed_at(vault: &Vault, place: Place) {
    with(&vault.id, |known| known.place = Some(place));
}

/// As if every wait were over, for a test.
#[cfg(test)]
pub(crate) fn hold_still(vault: &Vault) {
    let past = Instant::now().checked_sub(QUIET).expect("a clock");
    with(&vault.id, |known| {
        for since in known.following.values_mut() {
            since.at = past;
        }
        for since in known.owed.values_mut() {
            since.at = past;
        }
        known.titled.clear();
        for again in known.again.values_mut() {
            again.at = past;
        }
    });
}

#[cfg(all(test, desktop))]
mod focus_due_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn reset_focus() {
        FOCUS_OBSERVED.store(false, Ordering::Release);
        FOCUSED_WINDOWS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        *WOKE_AT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn test_vault(id: &str) -> Vault {
        Vault {
            id: id.to_owned(),
            name: "Notes".to_owned(),
            root: PathBuf::from("/tmp/keeper-notes-due-test"),
            local_path: PathBuf::from("/tmp/keeper-notes-due-test"),
            config: notes_vault::VaultConfig::default(),
            excludes: Arc::new(
                keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
            ),
        }
    }

    /// Unfocused idle vaults slow `graph.notes` polling from 3 s (`EVERY`) to 60 s
    /// (`IDLE_EVERY`), keep 3 s while local edits or another focused window remain,
    /// ignore historical placed `made` entries and backed-off retries, preserve
    /// `rare` backoff, and become due immediately when focus returns.
    #[test]
    fn due_slows_unfocused_idle_vaults_and_wakes_immediately_on_focus() {
        reset_focus();
        let vault = test_vault("files-focus-due-test");
        assert!(crate::notes_files::is_files_vault(&vault));
        forget(&vault);

        with(&vault.id, |known| {
            known.asked = Some(Instant::now() - Duration::from_secs(10));
            known.stirred = false;
            // Historical placed `made` entry (`entry: Some(...)`) must NOT count as pending.
            known.made.push(MadeNote {
                id: "01JF0000000000000000000099".to_owned(),
                path: "a.md".to_owned(),
                title: "Alpha".to_owned(),
                description: None,
                tags: Vec::new(),
                captured: false,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: None,
                of: Some("01JF0000000000000000000001".to_owned()),
                entry: Some("01JF0000000000000000000001".to_owned()),
                told: None,
            });
        });

        // Before any focus event is observed, keep foreground cadence.
        assert!(due(&vault), "initial unobserved focus keeps 3 s cadence");

        // Focused main window -> due at 10 s (>= 3 s).
        note_window_focus("main", true);
        assert!(due(&vault), "focused vault due after 10 s");

        // Multi-window: focusing capture then blurring main stays foregrounded.
        note_window_focus("capture", true);
        note_window_focus("main", false);
        assert!(
            due(&vault),
            "remaining focused capture window keeps 3 s cadence"
        );

        // Blurring the last focused window -> idle vault slows to 60 s.
        note_window_focus("capture", false);
        assert!(
            !due(&vault),
            "unfocused idle vault must wait until IDLE_EVERY (60 s)"
        );

        // Past 60 s -> due even unfocused.
        with(&vault.id, |known| {
            known.asked = Some(Instant::now() - Duration::from_secs(65));
        });
        assert!(
            due(&vault),
            "unfocused idle vault becomes due after IDLE_EVERY (60 s)"
        );

        // Unfocused with pending local heading change -> stays on 3 s cadence.
        with(&vault.id, |known| {
            known.asked = Some(Instant::now() - Duration::from_secs(10));
            known.following.insert(
                "a.md".to_owned(),
                Since {
                    what: Following {
                        title: "Beta".to_owned(),
                        over: "Alpha".to_owned(),
                    },
                    at: Instant::now() - Duration::from_secs(5),
                },
            );
        });
        assert!(
            due(&vault),
            "unfocused vault with pending local edit must stay on 3 s cadence"
        );

        // Backed-off retry on that heading must NOT keep the 3 s cadence active.
        with(&vault.id, |known| {
            known.again.insert(
                "title:a.md".to_owned(),
                Again {
                    tries: 1,
                    deferred: 0,
                    at: Instant::now() + Duration::from_secs(30),
                },
            );
        });
        assert!(
            !due(&vault),
            "backed-off retry must not pin unfocused vault to 3 s cadence"
        );

        // Unplaced new note (`entry: None`) counts as pending -> stays on 3 s cadence.
        with(&vault.id, |known| {
            known.following.clear();
            known.again.clear();
            known.made.push(MadeNote {
                id: "01JF0000000000000000000098".to_owned(),
                path: "new.md".to_owned(),
                title: "New".to_owned(),
                description: None,
                tags: Vec::new(),
                captured: false,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: None,
                of: None,
                entry: None,
                told: None,
            });
        });
        assert!(
            due(&vault),
            "unplaced new note keeps 3 s cadence while unfocused"
        );

        // Clear pending work, ask 1 s ago, then regain focus -> due immediately via WOKE_AT.
        with(&vault.id, |known| {
            known.made.retain(|m| m.entry.is_some());
            known.asked = Some(Instant::now() - Duration::from_secs(1));
        });
        assert!(!due(&vault));
        note_window_focus("main", true);
        assert!(
            due(&vault),
            "returning focus must make idle vault due immediately"
        );

        // Rare (unavailable) vault keeps SELDOM (30 s) when focused or when pending
        // local work exists, and slows to IDLE_EVERY (60 s) when unfocused and idle.
        with(&vault.id, |known| {
            known.rare = true;
            known.asked = Some(Instant::now() - Duration::from_secs(35));
        });
        assert!(due(&vault), "focused rare vault due after SELDOM (30 s)");
        note_window_focus("main", false);
        assert!(
            !due(&vault),
            "unfocused idle rare vault slows to IDLE_EVERY (60 s)"
        );
        with(&vault.id, |known| {
            known.confirm_pending = CONFIRM_TRIES;
        });
        assert!(
            due(&vault),
            "unfocused rare vault with pending confirmation keeps SELDOM (30 s)"
        );

        // Unconfirmed graph edit (`confirm_pending > 0`) keeps healthy unfocused vault at 3 s
        // until cleared.
        with(&vault.id, |known| {
            known.rare = false;
            known.asked = Some(Instant::now() - Duration::from_secs(10));
        });
        assert!(
            due(&vault),
            "unconfirmed edit keeps unfocused vault on 3 s cadence"
        );
        with(&vault.id, |known| {
            known.confirm_pending = 0;
        });
        assert!(!due(&vault), "cleared confirmation returns to 60 s cadence");

        // Untouched capture draft does not pin unfocused vault to 3 s, and body-only edits
        // (via `saved()` or `read_anew()` with identical frontmatter block) wake it immediately.
        let draft_id = "01JF0000000000000000000097".to_owned();
        with(&vault.id, |known| {
            known.made.push(MadeNote {
                id: draft_id.clone(),
                path: "capture.md".to_owned(),
                title: "Capture".to_owned(),
                description: None,
                tags: Vec::new(),
                captured: true,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: Some("sha256:blank".to_owned()),
                of: Some("01JF0000000000000000000002".to_owned()),
                entry: None,
                told: None,
            });
            known.untouched_made.insert(draft_id.clone());
        });
        assert!(
            !due(&vault),
            "untouched capture draft must not keep unfocused vault on 3 s cadence"
        );
        saved(&vault, "capture.md", "", "Typed body without heading\n");
        assert!(
            due(&vault),
            "body-only save on untouched draft must restore 3 s cadence"
        );

        with(&vault.id, |known| {
            known.untouched_made.insert(draft_id.clone());
        });
        assert!(!due(&vault));
        let before = Filed {
            block: String::new(),
            content: "sha256:blank".to_owned(),
            ..Filed::default()
        };
        let after = Filed {
            block: String::new(),
            content: "sha256:edited".to_owned(),
            ..Filed::default()
        };
        read_anew(&vault, "capture.md", &before, &after);
        assert!(
            due(&vault),
            "external body-only content edit must clear untouched status and restore 3 s cadence"
        );

        // Chained rename (A -> B -> C) survives an intervening snapshot still reporting A,
        // refuses to misassign a replacement entry Y at A to C, tracks original entry X
        // from intermediate B to C, and clears all reservations once C arrives.
        with(&vault.id, |known| {
            known.made.retain(|m| m.entry.is_some());
            known.untouched_made.clear();
            known.stirred = false;
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&vault, "a.md", "b.md");
        renamed(&vault, "b.md", "c.md");
        with(&vault.id, |known| {
            // Intervening snapshot #1: drive still reports A = X (not B yet).
            let remote_live_1 = HashSet::from(["01JF0000000000000000000010".to_owned()]);
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live_1);
            assert!(
                known
                    .left
                    .get("b.md")
                    .is_some_and(|s| s.contains("01JF0000000000000000000010")),
                "intermediate reservation B must survive intervening snapshot still reporting A"
            );

            // Snapshot #2: replacement entry Y now occupies A while original X is at intermediate B.
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000099".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            assert_eq!(
                known.files.get("a.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000099"),
                "replacement entry Y at A must not be misassigned to C"
            );
            assert_eq!(
                known.files.get("c.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000010"),
                "follow_moves must track original entry X from intermediate B to C"
            );
            assert_eq!(known.moved.get("c.md").map(String::as_str), Some("b.md"));

            // Final snapshot #3: C = X arrives -> move resolves and all reservations for X clear.
            let remote_live_3 = HashSet::from([
                "01JF0000000000000000000099".to_owned(),
                "01JF0000000000000000000010".to_owned(),
            ]);
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000099".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.files.insert(
                "c.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live_3);
            assert!(known.moved.is_empty());
            assert!(known.moved_entries.is_empty());
            assert!(known.left.is_empty());
        });

        // Reusing a departed path (`A:X, C:Y` -> `A->B`, `C->A`, `gone(A)`):
        // snapshot `{A:X, C:Y}` must assign X (not Y!) to B.
        let restart_dir =
            std::env::temp_dir().join(format!("keeper-notes-restart-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&restart_dir);
        let _ = std::fs::create_dir_all(&restart_dir);
        let restart_vault = Vault {
            id: "files-focus-restart-test".to_owned(),
            name: "Restart".to_owned(),
            root: restart_dir.clone(),
            local_path: restart_dir.clone(),
            config: notes_vault::VaultConfig::default(),
            excludes: Arc::new(
                keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
            ),
        };
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.files.insert(
                "c.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000020".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "c.md", "a.md");
        gone(&restart_vault, "a.md");
        with(&restart_vault.id, |known| {
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.files.insert(
                "c.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000020".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            assert_eq!(
                known.files.get("b.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000010"),
                "reusing departed path A for C and deleting A must still map X (not Y) to B"
            );
        });

        // Chained rename persists entry identities and intermediate reservations across restart:
        // after `A -> B -> C`, persist (`keep_due`), `forget`, `load`, then snapshot `{A: Y, B: X}`.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "b.md", "c.md");
        keep_due(&restart_vault);
        forget(&restart_vault);
        load(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000099".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            assert_eq!(
                known.files.get("a.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000099"),
                "after restart, replacement entry Y at A must stay at A"
            );
            assert_eq!(
                known.files.get("c.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000010"),
                "after restart, original entry X at B must move to C"
            );
        });

        // Upgrade from older KEPT_FILE without `moved_entries` or `left`: recovers move entry
        // identity from cached destination facts on `load()`.
        let legacy = json!({
            "placed": true,
            "files": {
                "b.md": {
                    "entry": "01JF0000000000000000000010",
                    "here": true
                }
            },
            "moved": { "b.md": "a.md" }
        });
        let _ = std::fs::create_dir_all(restart_vault.keeper_dir());
        std::fs::write(
            restart_vault.keeper_dir().join(KEPT_FILE),
            serde_json::to_vec(&legacy).expect("json"),
        )
        .expect("write legacy kept");
        forget(&restart_vault);
        load(&restart_vault);
        with(&restart_vault.id, |known| {
            assert_eq!(
                known.moved_entries.get("b.md").map(String::as_str),
                Some("01JF0000000000000000000010"),
                "legacy cache upgrade must recover pending move entry identity from cached destination"
            );
        });

        // Legacy cache whose `files` was cleared during an outage (so no move entry identity can
        // be verified): must reject unverified `{A: Y}` rather than misassigning Y to B.
        let legacy_empty = json!({
            "placed": false,
            "files": {},
            "moved": { "b.md": "a.md" }
        });
        std::fs::write(
            restart_vault.keeper_dir().join(KEPT_FILE),
            serde_json::to_vec(&legacy_empty).expect("json"),
        )
        .expect("write legacy empty kept");
        forget(&restart_vault);
        load(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000099".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            assert_eq!(
                known.files.get("a.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000099"),
                "unverified legacy move must not steal replacement entry Y from A"
            );
            assert!(
                !known.files.contains_key("b.md"),
                "unverified legacy move must not misassign Y to B"
            );
        });

        // Returning to an intermediate path (`A -> B -> C -> B`) followed by drive confirming
        // `{B: X}` must settle X and release both A and C reservations.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000030".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "b.md", "c.md");
        renamed(&restart_vault, "c.md", "b.md");
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000030".to_owned()]);
            known.files.clear();
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000030".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert!(known.moved.is_empty());
            assert!(known.moved_entries.is_empty());
            assert!(
                known.left.is_empty(),
                "returning to intermediate path B and confirming B = X must release A and C"
            );
        });

        // Rename followed by graph outage (clearing `files`) then `gone(B)` must still reserve
        // BOTH A and B using the saved move identity in `moved_entries`.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000040".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        with(&restart_vault.id, |known| {
            // Simulate repeated `not_told` outage clearing `files` while `moved`/`moved_entries` remain.
            known.files.clear();
        });
        gone(&restart_vault, "b.md");
        let outage_reserved = names_in(&restart_vault, "");
        assert!(
            outage_reserved.contains(&"a.md".to_owned())
                && outage_reserved.contains(&"b.md".to_owned()),
            "gone(B) during graph outage must still reserve both A and B from moved_entries"
        );

        // Chained rename during graph outage (`A -> B -> C`, outage clears `files`, then `C -> B`):
        // must update pending destination from C to B via `moved_entries` so recovering with `{B: X}`
        // settles at B instead of moving X back to C.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000050".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "b.md", "c.md");
        with(&restart_vault.id, |known| {
            known.files.clear();
        });
        renamed(&restart_vault, "c.md", "b.md");
        with(&restart_vault.id, |known| {
            assert_eq!(
                known.moved.get("b.md").map(String::as_str),
                Some("a.md"),
                "chained rename during outage must retarget pending move to B"
            );
            assert!(
                !known.moved.contains_key("c.md"),
                "old destination C must be removed during outage retarget"
            );
            let remote_live = HashSet::from(["01JF0000000000000000000050".to_owned()]);
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000050".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert_eq!(
                known.files.get("b.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000050"),
                "recovering with B = X must keep X at B (not move back to C)"
            );
            assert!(!known.files.contains_key("c.md"));
            assert!(known.moved.is_empty());
            assert!(known.moved_entries.is_empty());
            assert!(known.left.is_empty());
        });

        // Returning to an already-observed intermediate path (`A -> B -> C`, drive reports `{B: X}`
        // so `moved = {C: B}`, then `C -> B` takes round-trip branch): must invalidate `mark` so
        // next snapshot reconciles and clears `A` instead of leaving `A` reserved indefinitely.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.mark = Some("m1".to_owned());
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000060".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "b.md", "c.md");
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000060".to_owned()]);
            known.files.clear();
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000060".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert_eq!(known.moved.get("c.md").map(String::as_str), Some("b.md"));
        });
        renamed(&restart_vault, "c.md", "b.md");
        with(&restart_vault.id, |known| {
            assert!(
                known.mark.is_none(),
                "round-trip rename must invalidate mark to force reconciliation"
            );
            assert!(
                !known.left.contains_key("a.md"),
                "advancing drive to B = X must have already released obsolete reservation A"
            );
            assert!(
                !known.left.contains_key("b.md"),
                "round-trip C -> B must release current path B"
            );
            assert!(
                known
                    .left
                    .get("c.md")
                    .is_some_and(|entries| entries.contains("01JF0000000000000000000060")),
                "round-trip C -> B must preserve departed path C until drive settles"
            );
            let live = HashSet::from(["01JF0000000000000000000060".to_owned()]);
            known.follow_moves();
            known.reconcile_left(&live);
            assert!(
                !known.left.contains_key("a.md") && !known.left.contains_key("b.md"),
                "reconciling B = X must keep A and B released while retaining C for async write-back"
            );
            assert!(
                known
                    .left
                    .get("c.md")
                    .is_some_and(|entries| entries.contains("01JF0000000000000000000060")),
                "reconciling B = X must retain C reservation until drive confirms settlement"
            );
        });

        // Combined outage round-trip recovery when the drive advanced to `{C: X}`:
        // (a) with subsequent rename `C -> B -> D`: `{C: X}` must move X to D.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000070".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "b.md", "c.md");
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000070".to_owned()]);
            known.files.clear();
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000070".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            // Outage clears `files` while `moved = {C: B}` and `moved_entries = {C: X}`.
            known.files.clear();
        });
        renamed(&restart_vault, "c.md", "b.md");
        renamed(&restart_vault, "b.md", "d.md");
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000070".to_owned()]);
            known.files.insert(
                "c.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000070".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert_eq!(
                known.files.get("d.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000070"),
                "round-trip C -> B -> D during outage with drive advancing to C = X must map X to D"
            );
            assert!(!known.files.contains_key("c.md"));
            assert_eq!(known.moved.get("d.md").map(String::as_str), Some("c.md"));
        });

        // (b) without subsequent rename (`C -> B` only during outage, drive advances to `{C: X}`,
        // then settles at `{B: X}`): `{C: X}` must map X back to B, then `{B: X}` clears all.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000071".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        renamed(&restart_vault, "b.md", "c.md");
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000071".to_owned()]);
            known.files.clear();
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000071".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            known.files.clear();
        });
        renamed(&restart_vault, "c.md", "b.md");
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000071".to_owned()]);
            known.files.insert(
                "c.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000071".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert_eq!(
                known.files.get("b.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000071"),
                "round-trip C -> B during outage with drive at C = X must map X back to B"
            );
            assert_eq!(known.moved.get("b.md").map(String::as_str), Some("c.md"));

            // Drive catches up to `{B: X}`: clears move and all reservations.
            known.files.clear();
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000071".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert!(known.moved.is_empty());
            assert!(known.moved_entries.is_empty());
            assert!(known.left.is_empty());
        });

        // Rename followed by deletion (`A -> B`, then `gone_many(B)`) preserves BOTH `A` and `B`
        // across an intervening snapshot `{A: X}`, and clears both once `X` disappears from drive.
        forget(&restart_vault);
        with(&restart_vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000020".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&restart_vault, "a.md", "b.md");
        gone_many(&restart_vault, &["b.md".to_owned()]);
        // Intervening snapshot still reporting A = X: both A and B must remain reserved.
        with(&restart_vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000020".to_owned()]);
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000020".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
        });
        let reserved = names_in(&restart_vault, "");
        assert!(
            reserved.contains(&"a.md".to_owned()) && reserved.contains(&"b.md".to_owned()),
            "rename-then-delete must keep both A and B reserved while X still exists on drive"
        );
        // Confirmed deletion snapshot `{}`: X is gone from drive, so both reservations clear.
        with(&restart_vault.id, |known| {
            known.files.clear();
            known.follow_moves();
            known.reconcile_left(&HashSet::new());
            assert!(
                known.left.is_empty(),
                "both A and B reservations must clear once X disappears from drive"
            );
        });
        forget(&restart_vault);
        let _ = std::fs::remove_dir_all(&restart_dir);

        // Round-trip rename (C -> A after A -> B -> C) clears `moved` and releases `a.md`
        // so the settled vault returns to 60 s cadence even if an intermediate reservation remains.
        with(&vault.id, |known| {
            known.moved.clear();
            known.moved_entries.clear();
            known.left.clear();
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&vault, "a.md", "b.md");
        renamed(&vault, "b.md", "c.md");
        renamed(&vault, "c.md", "a.md");
        with(&vault.id, |known| {
            known.stirred = false;
            assert!(known.moved.is_empty(), "round-trip rename must clear moved");
            assert!(
                !known.left.contains_key("a.md"),
                "round-trip rename must release original path from left"
            );
        });
        assert!(
            !due(&vault),
            "settled vault after round-trip rename must return to 60 s cadence"
        );
        // Snapshot `{A: X}` preserves retained round-trip identity and departed
        // reservations (while keeping `moved` empty so idle cadence stays 60 s) so
        // asynchronous drive write-back through `{C: X}` still recovers `A: X`;
        // subsequent `{A: X}` after `{C: X}` settles and clears everything.
        with(&vault.id, |known| {
            let remote_live = HashSet::from(["01JF0000000000000000000010".to_owned()]);
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert!(known.moved.is_empty());
            assert_eq!(
                known.moved_entries.get("a.md").map(String::as_str),
                Some("01JF0000000000000000000010")
            );
            assert!(known
                .left
                .get("c.md")
                .is_some_and(|entries| entries.contains("01JF0000000000000000000010")));

            // Async drive write-back visits `{C: X}` -> maps back to `a.md` with `moved[a.md] = c.md`.
            known.files.clear();
            known.files.insert(
                "c.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert_eq!(
                known.files.get("a.md").map(|f| f.entry.as_str()),
                Some("01JF0000000000000000000010")
            );
            assert_eq!(known.moved.get("a.md").map(String::as_str), Some("c.md"));

            // Final `{A: X}` settles the active `moved` edge and clears all reservations.
            known.files.clear();
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: "01JF0000000000000000000010".to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            assert!(known.moved.is_empty());
            assert!(known.moved_entries.is_empty());
            assert!(known.left.is_empty());
        });

        // Missing draft file on disk gets bounded backoff in `weigh()` instead of clearing
        // untouched status and pinning 3 s polling forever.
        with(&vault.id, |known| {
            known.made.push(MadeNote {
                id: "01JF0000000000000000000096".to_owned(),
                path: "missing-externally-deleted.md".to_owned(),
                title: "Gone".to_owned(),
                description: None,
                tags: Vec::new(),
                captured: true,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: Some("sha256:blank".to_owned()),
                of: None,
                entry: None,
                told: None,
            });
            known.stirred = false;
        });
        weigh(&vault);
        assert!(
            !due(&vault),
            "missing unplaced draft must back off rather than pin 3 s cadence"
        );

        forget(&vault);
        reset_focus();
    }

    /// A delayed in-flight full `graph.notes` snapshot started during outage recovery
    /// before a round-trip rename (`C -> B`) must be rejected via `snap_gen` so it
    /// cannot prematurely settle `{B: X}` and release `left[C]` before the drive
    /// advances to `{C: X}`.
    #[tokio::test]
    async fn inflight_full_snapshot_rejected_after_round_trip_rename() {
        struct DelayedMap {
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            replies: Arc<Mutex<std::collections::VecDeque<Value>>>,
            delay_first: Arc<AtomicBool>,
        }

        impl Map for DelayedMap {
            fn call(
                &self,
                operation: &'static str,
                _input: Value,
            ) -> BoxFuture<'_, Result<Value, CoreError>> {
                assert_eq!(operation, "graph.notes");
                let started = Arc::clone(&self.started);
                let release = Arc::clone(&self.release);
                let replies = Arc::clone(&self.replies);
                let delay = self.delay_first.swap(false, Ordering::AcqRel);
                Box::pin(async move {
                    if delay {
                        started.notify_one();
                        release.notified().await;
                    }
                    let reply = replies
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pop_front()
                        .expect("queued reply");
                    Ok(reply)
                })
            }
        }

        let vault_dir = std::env::temp_dir().join(format!(
            "keeper-notes-inflight-roundtrip-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");
        let vault = Vault {
            id: "files-inflight-roundtrip-test".to_owned(),
            name: "Notes".to_owned(),
            root: vault_dir.clone(),
            local_path: vault_dir.clone(),
            config: notes_vault::VaultConfig::default(),
            excludes: Arc::new(
                keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
            ),
        };
        forget(&vault);
        placed_at(
            &vault,
            Place {
                server: "s".to_owned(),
                domain: "d".to_owned(),
                drive: "main".to_owned(),
            },
        );

        let entry_id = "01JF0000000000000000000081";
        with(&vault.id, |known| {
            known.files.insert(
                "a.md".to_owned(),
                FileFacts {
                    entry: entry_id.to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
        });
        renamed(&vault, "a.md", "b.md");
        renamed(&vault, "b.md", "c.md");
        // Drive reports `{B: X}`, then an outage clears `files` and `mark`.
        with(&vault.id, |known| {
            let remote_live = HashSet::from([entry_id.to_owned()]);
            known.files.clear();
            known.files.insert(
                "b.md".to_owned(),
                FileFacts {
                    entry: entry_id.to_owned(),
                    here: true,
                    ..FileFacts::default()
                },
            );
            known.follow_moves();
            known.reconcile_left(&remote_live);
            known.files.clear();
            known.mark = None;
        });

        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let replies = Arc::new(Mutex::new(std::collections::VecDeque::from([
            // 1. Stale in-flight full snapshot `{B: X}` read before `C -> B`.
            json!({
                "mark": "m1",
                "unchanged": false,
                "placed": true,
                "notes": [{"path": "b.md", "entry": entry_id, "here": true}]
            }),
            // 2. Immediate fresh retry still returning `{B: X}` before async drive
            // write-back advances to `{C: X}`.
            json!({
                "mark": "m2",
                "unchanged": false,
                "placed": true,
                "notes": [{"path": "b.md", "entry": entry_id, "here": true}]
            }),
            // 3. Next snapshot `{C: X}` after drive processed earlier `B -> C`.
            json!({
                "mark": "m3",
                "unchanged": false,
                "placed": true,
                "notes": [{"path": "c.md", "entry": entry_id, "here": true}]
            }),
            // 4. Final snapshot `{B: X}` after drive catches up to `C -> B`.
            json!({
                "mark": "m4",
                "unchanged": false,
                "placed": true,
                "notes": [{"path": "b.md", "entry": entry_id, "here": true}]
            }),
        ])));
        let map = Arc::new(DelayedMap {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            replies,
            delay_first: Arc::new(AtomicBool::new(true)),
        });

        let ask_vault = vault.clone();
        let ask_map = Arc::clone(&map);
        let first_ask = tokio::spawn(async move {
            ask(ask_map.as_ref(), &ask_vault).await;
        });
        started.notified().await;

        // While the stale full `{B: X}` read is in flight, user renames `C -> B`.
        renamed(&vault, "c.md", "b.md");
        release.notify_one();
        first_ask.await.expect("first ask finished");

        // Stale `{B: X}` reply must have been rejected: `left[C]` and `moved_entries[B]`
        // remain intact, and `asked` is cleared so the next tick immediately re-asks.
        with(&vault.id, |known| {
            assert!(
                known
                    .left
                    .get("c.md")
                    .is_some_and(|entries| entries.contains(entry_id)),
                "stale full reply must not release c.md reservation"
            );
            assert_eq!(
                known.moved_entries.get("b.md").map(String::as_str),
                Some(entry_id),
                "stale full reply must not drop retained round-trip identity"
            );
            assert!(
                known.asked.is_none(),
                "rejected superseded ask must clear asked for immediate refresh"
            );
        });

        // Immediate fresh retry returning `{B: X}` before async drive write-back
        // advances to `{C: X}` must preserve `moved_entries[B]` and `left[C]`
        // (without activating `moved` / 3 s polling).
        ask(map.as_ref(), &vault).await;
        with(&vault.id, |known| {
            assert!(
                known.moved.is_empty(),
                "fresh {{B: X}} retry after round-trip must not reactivate moved"
            );
            assert_eq!(
                known.moved_entries.get("b.md").map(String::as_str),
                Some(entry_id),
                "fresh {{B: X}} retry must preserve round-trip identity until drive advances"
            );
            assert!(
                known
                    .left
                    .get("c.md")
                    .is_some_and(|entries| entries.contains(entry_id)),
                "fresh {{B: X}} retry must preserve c.md reservation for subsequent {{C: X}}"
            );
        });

        // Fresh snapshot `{C: X}` recovers X at B with pending move `B <- C`.
        ask(map.as_ref(), &vault).await;
        with(&vault.id, |known| {
            assert_eq!(
                known.files.get("b.md").map(|f| f.entry.as_str()),
                Some(entry_id),
                "post-rejection snapshot {{C: X}} must map X back to b.md"
            );
            assert_eq!(known.moved.get("b.md").map(String::as_str), Some("c.md"));
        });

        // Final snapshot `{B: X}` settles cleanly and drops all reservations.
        ask(map.as_ref(), &vault).await;
        with(&vault.id, |known| {
            assert!(known.moved.is_empty());
            assert!(known.moved_entries.is_empty());
            assert!(known.left.is_empty());
        });

        forget(&vault);
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    /// Persisted `following` and `owed` edits whose files and graph entries vanished
    /// offline must back off exponentially in `settle()` rather than pinning an
    /// unfocused vault to 3 s polling forever.
    #[tokio::test]
    async fn unresolved_following_and_owed_back_off_instead_of_pinning_idle_cadence() {
        struct UnusedMap;
        impl Map for UnusedMap {
            fn call(
                &self,
                operation: &'static str,
                _input: Value,
            ) -> BoxFuture<'_, Result<Value, CoreError>> {
                panic!("unexpected graph call {operation} for missing file/entry");
            }
        }

        reset_focus();
        let vault_dir = std::env::temp_dir().join(format!(
            "keeper-notes-offline-delete-backoff-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");
        let vault = Vault {
            id: "files-offline-delete-backoff-test".to_owned(),
            name: "Notes".to_owned(),
            root: vault_dir.clone(),
            local_path: vault_dir.clone(),
            config: notes_vault::VaultConfig::default(),
            excludes: Arc::new(
                keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
            ),
        };
        forget(&vault);
        note_window_focus("main", true);
        note_window_focus("main", false);

        let past = Instant::now() - Duration::from_secs(10);
        with(&vault.id, |known| {
            known.asked = Some(past);
            known.stirred = false;
            known.following.insert(
                "gone-title.md".to_owned(),
                Since {
                    what: Following {
                        title: "Renamed".to_owned(),
                        over: "Old".to_owned(),
                    },
                    at: past,
                },
            );
            known.owed.insert(
                "gone-block.md".to_owned(),
                Since {
                    what: Owed {
                        told: vec!["---\ntitle: Old\n---\n".to_owned()],
                        ours: Some("---\ntitle: New\n---\n".to_owned()),
                    },
                    at: past,
                },
            );
        });

        let paths = pending_paths(&vault);
        assert!(paths.contains(&"gone-title.md".to_owned()));
        assert!(paths.contains(&"gone-block.md".to_owned()));
        assert!(
            due(&vault),
            "before settle runs, unresolved edits are initially due"
        );

        assert!(!settle(&UnusedMap, &vault).await);
        assert!(
            !due(&vault),
            "after settle defers missing title/block work, unfocused vault must return to 60 s cadence"
        );
        with(&vault.id, |known| {
            let title_again = known
                .again
                .get("title:gone-title.md")
                .expect("title backoff");
            let block_again = known
                .again
                .get("block:gone-block.md")
                .expect("block backoff");
            assert_eq!((title_again.tries, title_again.deferred), (0, 1));
            assert_eq!((block_again.tries, block_again.deferred), (0, 1));
        });

        forget(&vault);
        reset_focus();
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    /// A readable, non-blank draft waiting for its drive upload (`made.of == None`)
    /// stays on 3 s polling during the initial [`RETRY`] grace period, backs off
    /// exponentially when the upload stalls, and wakes immediately on a local edit
    /// or when the drive entry arrives in `ask()`.
    #[tokio::test]
    async fn stalled_upload_draft_backs_off_after_grace_and_wakes_on_edit_or_drive() {
        struct DriveArrivesMap {
            entry_id: String,
            content: String,
        }

        impl Map for DriveArrivesMap {
            fn call(
                &self,
                operation: &'static str,
                _input: Value,
            ) -> BoxFuture<'_, Result<Value, CoreError>> {
                assert_eq!(operation, "graph.notes");
                let entry = self.entry_id.clone();
                let content = self.content.clone();
                Box::pin(async move {
                    Ok(json!({
                        "mark": "m-arrived",
                        "unchanged": false,
                        "placed": true,
                        "notes": [{
                            "path": "draft.md",
                            "entry": entry,
                            "content": content,
                            "here": true
                        }]
                    }))
                })
            }
        }

        reset_focus();
        let vault_dir = std::env::temp_dir().join(format!(
            "keeper-notes-stalled-upload-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");
        let vault = Vault {
            id: "files-stalled-upload-test".to_owned(),
            name: "Notes".to_owned(),
            root: vault_dir.clone(),
            local_path: vault_dir.clone(),
            config: notes_vault::VaultConfig::default(),
            excludes: Arc::new(
                keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
            ),
        };
        forget(&vault);
        placed_at(
            &vault,
            Place {
                server: "s".to_owned(),
                domain: "d".to_owned(),
                drive: "main".to_owned(),
            },
        );
        note_window_focus("main", true);
        note_window_focus("main", false);

        let draft_text = "# Real draft content\n";
        std::fs::write(vault_dir.join("draft.md"), draft_text).expect("write draft");
        let made_id = "01JF0000000000000000000090";
        made(
            &vault,
            MadeNote {
                id: made_id.to_owned(),
                path: "draft.md".to_owned(),
                title: "Real draft content".to_owned(),
                description: None,
                tags: Vec::new(),
                captured: true,
                from_template: None,
                from_template_id: None,
                held: Some(content_of(draft_text.as_bytes())),
                blank: Some("sha256:blank".to_owned()),
                of: None,
                entry: None,
                told: None,
            },
        );
        made_is(&vault, made_id, true);

        // Within the RETRY grace period, unfocused polling stays fast (3 s).
        with(&vault.id, |known| {
            known.asked = Some(Instant::now() - Duration::from_secs(10));
            known.stirred = false;
        });
        weigh(&vault);
        assert!(
            due(&vault),
            "fresh non-blank draft within grace period must stay on 3 s cadence"
        );

        // Once RETRY elapses without the drive uploading the file, `weigh()` backs off.
        with(&vault.id, |known| {
            known.made_since.insert(
                made_id.to_owned(),
                Instant::now() - RETRY - Duration::from_secs(5),
            );
            known.stirred = false;
        });
        weigh(&vault);
        assert!(
            !due(&vault),
            "stalled draft upload past grace period must back off to 60 s idle cadence"
        );
        with(&vault.id, |known| {
            let again = known
                .again
                .get(&format!("make:{made_id}"))
                .expect("stalled upload backoff");
            assert_eq!((again.tries, again.deferred), (0, 1));
        });

        // A local edit immediately wakes the draft back to 3 s cadence.
        let edited_text = "# Updated draft content\n";
        std::fs::write(vault_dir.join("draft.md"), edited_text).expect("update draft");
        saved(&vault, "draft.md", draft_text, edited_text);
        with(&vault.id, |known| {
            known.stirred = false;
        });
        assert!(
            due(&vault),
            "local edit must immediately wake a backed-off draft"
        );

        // Stall again, then have the drive upload arrive in `ask()`: must wake and bind `of`.
        with(&vault.id, |known| {
            known.made[0].held = Some(content_of(edited_text.as_bytes()));
            known.made_since.insert(
                made_id.to_owned(),
                Instant::now() - RETRY - Duration::from_secs(5),
            );
            known.stirred = false;
        });
        weigh(&vault);
        assert!(!due(&vault));

        let entry_id = "01JF0000000000000000000091";
        let map = DriveArrivesMap {
            entry_id: entry_id.to_owned(),
            content: content_of(edited_text.as_bytes()),
        };
        ask(&map, &vault).await;
        with(&vault.id, |known| {
            assert_eq!(known.made[0].of.as_deref(), Some(entry_id));
            assert!(
                !known.again.contains_key(&format!("make:{made_id}")),
                "drive entry arrival must clear stalled-upload backoff"
            );
            known.asked = Some(Instant::now() - Duration::from_secs(10));
            known.stirred = false;
        });
        assert!(
            due(&vault),
            "bound draft ready for add_entry must immediately resume 3 s cadence"
        );

        forget(&vault);
        reset_focus();
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    /// In-progress `write_bare()` creations (`creating`) and concurrent notes created
    /// after `cold_pending_snapshot()` must never be erased by cold-start deletion
    /// reconciliation or `gone_many()`.
    #[test]
    fn in_progress_creation_and_concurrent_writes_survive_cold_reconcile() {
        let vault_dir = std::env::temp_dir().join(format!(
            "keeper-notes-cold-create-race-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");
        let vault = Vault {
            id: "files-cold-create-race-test".to_owned(),
            name: "Notes".to_owned(),
            root: vault_dir.clone(),
            local_path: vault_dir.clone(),
            config: notes_vault::VaultConfig::default(),
            excludes: Arc::new(
                keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
            ),
        };
        forget(&vault);

        // 1. Seed a persisted offline-deleted draft `old_id` at `reused.md`, plus an
        // in-progress creation `inflight_id` at `creating.md` (before its file hits disk).
        let old_id = "01JF0000000000000000000092";
        let inflight_id = "01JF0000000000000000000093";
        let concurrent_id = "01JF0000000000000000000094";
        with(&vault.id, |known| {
            known.made.push(MadeNote {
                id: old_id.to_owned(),
                path: "reused.md".to_owned(),
                title: "Deleted Offline".to_owned(),
                description: None,
                tags: Vec::new(),
                captured: false,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: None,
                of: None,
                entry: None,
                told: None,
            });
        });
        made(
            &vault,
            MadeNote {
                id: inflight_id.to_owned(),
                path: "creating.md".to_owned(),
                title: "In-flight Create".to_owned(),
                description: Some("Must survive".to_owned()),
                tags: vec!["important".to_owned()],
                captured: false,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: None,
                of: None,
                entry: None,
                told: None,
            },
        );

        let snapshot = cold_pending_snapshot(&vault);
        assert!(
            !snapshot.paths().contains(&"creating.md".to_owned()),
            "in-progress creation must be excluded from cold_pending_snapshot"
        );
        assert!(snapshot.paths().contains(&"reused.md".to_owned()));

        // 2. Before `reconcile_cold_missing` lands, a concurrent creation registers a
        // brand-new note `concurrent_id` at `reused.md`.
        made(
            &vault,
            MadeNote {
                id: concurrent_id.to_owned(),
                path: "reused.md".to_owned(),
                title: "Brand New".to_owned(),
                description: None,
                tags: vec!["fresh".to_owned()],
                captured: false,
                from_template: None,
                from_template_id: None,
                held: None,
                blank: None,
                of: None,
                entry: None,
                told: None,
            },
        );
        made_is(&vault, concurrent_id, true);

        // Even if `reused.md` and `creating.md` were observed missing, reconcile only
        // removes `old_id` and preserves both `inflight_id` and `concurrent_id`.
        let missing = HashSet::from(["reused.md".to_owned(), "creating.md".to_owned()]);
        reconcile_cold_missing(&vault, &snapshot, &missing);
        gone_many(&vault, &["creating.md".to_owned()]);

        with(&vault.id, |known| {
            assert!(
                !known.made.iter().any(|m| m.id == old_id),
                "stale offline-deleted draft must be removed"
            );
            assert!(
                known.made.iter().any(|m| m.id == inflight_id),
                "in-progress write_bare creation must survive cold reconcile and gone_many"
            );
            assert!(
                known.made.iter().any(|m| m.id == concurrent_id),
                "concurrent post-snapshot creation at same path must survive cold reconcile"
            );
        });

        made_is(&vault, inflight_id, true);
        forget(&vault);
        let _ = std::fs::remove_dir_all(&vault_dir);
    }
}
