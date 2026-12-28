//! `companion.neighbours` (`secret`, Story 3.3): files, pull requests, notes
//! and people linked to one local conversation, resolved in memory for
//! keeper's main window alone.
//!
//! All policy lives here; the provider (`CompanionServer::neighbour_facts`)
//! extracts typed evidence from one opening snapshot and closes its socket.
//! Unknown, foreign, removed, subagent, stale-archive, switched-off and
//! disconnected requests fail before any server call. At most one read runs
//! per companion at a time, identical calls coalesce, misses obey a 5 s global
//! and 30 s per-identity cooldown, and only the current in-memory view model
//! (never raw `NeighbourFacts`) is cached.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use keeper_companion_api::{
    CompanionNeighboursVm, CompanionReason, NeighbourNodeKind, NeighbourNodeVm, NeighbourPullVm,
    NeighboursInput,
};
use keeper_link_api::{Link, LinkError, Resource};
use keeper_ports::companion::{
    about_subject_is_unredacted, is_forbidden_subject_escape, is_valid_subject_node_id,
    AboutDriveTarget, AboutSubjectLink, NeighbourDriveQuery, NeighbourDriveReply, NeighbourFacts,
    NeighbourFileRequest, NeighbourNoteRequest, NeighbourNoteTarget, ProjectRecord,
    ResolvedNeighbourKind, ResolvedNeighbourSubject, ThreadRecord, WorktreeBase,
    ABOUT_SUBJECTS_KEPT, ABOUT_SUBJECTS_READ, ABOUT_SUBJECT_MAX_BYTES, THREAD_ID_MAX,
};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::history::render;
use crate::{lock, Companion, Connection, Fault};

/// Maximum shared wall-clock deadline for one `companion.neighbours` invocation
/// (admission stamp, coalesced wait, server snapshot, and drive resolution).
pub const DEADLINE: Duration = Duration::from_secs(10);

/// Global cooldown between cache-miss starts across the companion (5 s).
pub const GLOBAL_COOLDOWN_MS: u64 = 5_000;

/// Per-identity cooldown between cache-miss starts and cache freshness window (30 s).
pub const IDENTITY_COOLDOWN_MS: u64 = 30_000;

/// Retention window for recent start timestamps (30 s).
const TIMESTAMP_WINDOW_MS: u64 = 30_000;

/// Maximum resolved `Changed` file nodes returned.
pub const MAX_CHANGED_NODES: usize = 24;

/// Maximum resolved `Note` + `Person` nodes combined returned.
pub const MAX_NOTE_PERSON_NODES: usize = 12;

/// Maximum validated GitHub pull requests returned.
pub const MAX_PULLS: usize = 8;

/// Maximum characters of a cleaned node title.
pub const MAX_TITLE_CHARS: usize = 120;

/// Maximum JSON-encoded byte size of `CompanionNeighboursVm` (64 KiB).
pub const MAX_ENCODED_BYTES: usize = 65_536;

/// Maximum UTF-8 byte length of a single file path, link token or PR URL.
const MAX_OPERAND_BYTES: usize = 1_024;

/// Maximum path segments of a relative path.
const MAX_PATH_SEGMENTS: usize = 64;

/// Maximum unique validated file candidates forwarded to drive resolution.
const MAX_FILE_CANDIDATES: usize = 128;

/// Maximum unique validated note candidates forwarded to drive resolution.
const MAX_NOTE_CANDIDATES: usize = 32;

/// Maximum positive JavaScript safe integer (`2^53 - 1`).
const MAX_JS_SAFE_INT: u64 = 9_007_199_254_740_991;

/// Maximum local thread entries held in the in-memory subject evidence index
/// (Story 3.4).
pub const MAX_SUBJECT_THREADS: usize = 64;

/// Maximum distinct subjects stored per local thread entry (Story 3.4): keeper
/// puts the present one before each message, so a conversation the person keeps
/// may name many. Few do; how many of those fit is for
/// [`MAX_SUBJECT_INDEX_BYTES`] to say.
pub const MAX_SUBJECTS_PER_THREAD: usize = ABOUT_SUBJECTS_KEPT;

/// Maximum estimated byte footprint of the in-memory subject evidence index
/// (256 KiB; Story 3.4).
pub const MAX_SUBJECT_INDEX_BYTES: usize = 256 * 1024;

type Outcome = Result<CompanionNeighboursVm, Fault>;

/// Canonical validated subject node identity retained in memory for reverse
/// lookup (`companion.about_node`, Story 3.4). Redacted in [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct SubjectNodeKey {
    /// Mandatory bound server origin confirmed by `Drives::resolve_neighbours`
    /// using the same active-target verifier as `Drives::about_node`.
    pub(crate) server: String,
    pub(crate) domain: String,
    pub(crate) node_id: String,
}

impl std::fmt::Debug for SubjectNodeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubjectNodeKey").finish_non_exhaustive()
    }
}

/// Row freshness fields stored for one local thread in the subject evidence
/// index (Story 3.4): never stores titles, messages, paths, PRs, or URLs.
/// Redacted in [`std::fmt::Debug`] so `project_id` and `finished_run_id` never
/// enter debug logs.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SubjectThreadFreshness {
    pub(crate) project_id: String,
    pub(crate) updated_at_ms: u64,
    pub(crate) active: bool,
    pub(crate) finished_run_id: Option<String>,
    pub(crate) archived: bool,
}

impl std::fmt::Debug for SubjectThreadFreshness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubjectThreadFreshness")
            .field("updated_at_ms", &self.updated_at_ms)
            .field("active", &self.active)
            .field("has_finished_run", &self.finished_run_id.is_some())
            .field("archived", &self.archived)
            .finish_non_exhaustive()
    }
}

impl SubjectThreadFreshness {
    #[must_use]
    pub(crate) fn from_record(row: &ThreadRecord, from_archive: bool) -> Self {
        Self {
            project_id: row.project_id.clone(),
            updated_at_ms: row.updated_at_ms,
            active: row.active,
            finished_run_id: row.finished.as_ref().map(|run| run.id.clone()),
            archived: from_archive || row.archived_at_ms.is_some(),
        }
    }

    /// Whether `now` is the row of the same conversation after it went on: its
    /// agent runs, waits for the person, finishes or runs again. What the
    /// person's message named stands in it as before.
    ///
    /// A turn the person took back may have held that message, and no row tells:
    /// the conversation is then still said to be about the node until it is
    /// opened again, when what is read anew replaces what was known.
    #[must_use]
    pub(crate) fn went_on(&self, now: &Self) -> bool {
        self.same_conversation(now) && self.updated_at_ms <= now.updated_at_ms
    }

    /// [`Self::went_on`], whichever of the two is the later row. An archived
    /// conversation does not go on: its row is the same one or another thing.
    fn same_conversation(&self, other: &Self) -> bool {
        self == other || (!self.archived && !other.archived && self.project_id == other.project_id)
    }

    fn shrink_to_fit(&mut self) {
        self.project_id.shrink_to_fit();
        if let Some(run_id) = &mut self.finished_run_id {
            run_id.shrink_to_fit();
        }
    }
}

/// One candidate local thread entry copied out under the neighbours leaf lock
/// for revalidation by `companion.about_node`.
#[derive(Clone)]
pub(crate) struct LocalSubjectMatch {
    pub(crate) environment_id: String,
    pub(crate) thread_id: String,
    pub(crate) freshness: SubjectThreadFreshness,
    pub(crate) from_archive: bool,
}

/// Snapshot of matching local subject evidence copied under the leaf lock,
/// paired with the index's monotonic mutation generation (Story 3.4).
#[derive(Clone, Default)]
pub(crate) struct SubjectSnapshot {
    pub(crate) matches: Vec<LocalSubjectMatch>,
    pub(crate) partial: bool,
    pub(crate) mutation_gen: u64,
}

/// Connected-mode leaf-lock checks performed by [`Slot::verify_about_leaf`]
/// without ever acquiring `listing` or `index` locks (Story 3.4).
pub(crate) struct AboutLeafConnectedCheck<'a> {
    pub(crate) target: &'a AboutDriveTarget,
    pub(crate) env: &'a str,
    pub(crate) refusal_seq: u64,
    pub(crate) subject_mutation_gen: u64,
    pub(crate) live_subject_checks: &'a [(String, SubjectThreadFreshness, bool)],
}

/// Conservative per-heap-allocation allocator metadata/alignment overhead.
const ALLOC_OVERHEAD: usize = 16;

fn string_heap_bytes(s: &String) -> usize {
    if s.capacity() == 0 {
        0
    } else {
        s.capacity().saturating_add(ALLOC_OVERHEAD)
    }
}

/// Conservative retained byte cost of a `HashMap<K, V>` table for `cap` entries
/// (hashbrown SwissTable: power-of-two bucket count at 7/8 load factor, entry
/// slots, control bytes, alignment padding, and allocator header).
fn hashmap_table_bytes<K, V>(cap: usize) -> usize {
    if cap == 0 {
        return 0;
    }
    let min_buckets = cap.saturating_mul(8).div_ceil(7).max(4);
    let buckets = min_buckets
        .checked_next_power_of_two()
        .unwrap_or(usize::MAX);
    buckets
        .saturating_mul(size_of::<(K, V)>().saturating_add(1))
        .saturating_add(16)
        .saturating_add(64)
}

fn predicted_hashmap_table_bytes<K, V>(next_len: usize, cur_cap: usize) -> usize {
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
    hashmap_table_bytes::<K, V>(cap)
}

/// What one conversation says of nodes: the person's own message names them, so
/// neither a change of the drives' rows nor the conversation going on makes it
/// untrue ([`SubjectThreadFreshness::went_on`]), and `about_node` verifies the
/// node it is asked of anew each time.
///
/// It was checked against the drives as they were bound, though:
/// [`Slot::rebound`] clears every entry. `binding_rev` is ahead of that only
/// where this device itself did something: bound or let go of a folder, locked,
/// changed its shell. A disk taken out and a domain that came or went are known
/// once the watcher, or a lookup, has looked.
#[derive(Clone)]
struct SubjectThreadEntry {
    observed_seq: u64,
    connection_gen: u64,
    binding_rev: u64,
    freshness: SubjectThreadFreshness,
    from_archive: bool,
    subjects: Vec<SubjectNodeKey>,
    /// Whether it may name more than `subjects`: a message of the person's was
    /// not read, a node could not be verified, or there was no room for all. Kept
    /// without any subject too, until it is read whole or gone.
    ///
    /// Of what was read, that is: what the person writes afterwards is no more
    /// known than a conversation nobody opened yet, and marks nothing.
    incomplete: bool,
    heap_bytes: usize,
}

impl SubjectThreadEntry {
    fn retained_heap_bytes(
        key: &(String, String),
        freshness: &SubjectThreadFreshness,
        subjects: &[SubjectNodeKey],
        subjects_cap: usize,
    ) -> usize {
        let mut total = string_heap_bytes(&key.0)
            .saturating_add(string_heap_bytes(&key.1))
            .saturating_add(string_heap_bytes(&freshness.project_id))
            .saturating_add(
                freshness
                    .finished_run_id
                    .as_ref()
                    .map_or(0, string_heap_bytes),
            );
        if subjects_cap > 0 {
            total = total
                .saturating_add(subjects_cap.saturating_mul(size_of::<SubjectNodeKey>()))
                .saturating_add(ALLOC_OVERHEAD);
        }
        for subject in subjects {
            total = total
                .saturating_add(string_heap_bytes(&subject.server))
                .saturating_add(string_heap_bytes(&subject.domain))
                .saturating_add(string_heap_bytes(&subject.node_id));
        }
        total
    }
}

/// Bounded in-memory index of explicit node subjects from checked local
/// conversations, lasting at most the connected session (Story 3.4).
#[derive(Default)]
struct SubjectIndex {
    entries: HashMap<(String, String), SubjectThreadEntry>,
    entries_heap_bytes: usize,
    total_bytes: usize,
    next_seq: u64,
    /// Monotonic counter incremented on EVERY mutation, clear, replacement, or
    /// eviction of `entries` so in-flight `about_node` reads reject evicted
    /// evidence. A conversation that only went on is as much evidence as before
    /// ([`SubjectIndex::follow`]) and does not count.
    mutation_gen: u64,
    /// Whether a conversation was forgotten for want of room: which one, and so
    /// whether it was about a node, is not known any more.
    evicted: bool,
}

impl SubjectIndex {
    fn bump_mutation(&mut self) {
        self.mutation_gen = self.mutation_gen.wrapping_add(1);
    }

    fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            .saturating_add(hashmap_table_bytes::<(String, String), SubjectThreadEntry>(
                self.entries.capacity(),
            ))
            .saturating_add(self.entries_heap_bytes)
    }

    fn refresh_total_bytes(&mut self) {
        self.total_bytes = self.retained_bytes();
    }

    fn clear_all(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.entries_heap_bytes = 0;
        self.evicted = false;
        self.bump_mutation();
        self.refresh_total_bytes();
    }

    fn remove_key(&mut self, key: &(String, String)) -> bool {
        if let Some(old) = self.entries.remove(key) {
            self.entries_heap_bytes = self.entries_heap_bytes.saturating_sub(old.heap_bytes);
            if self.entries.is_empty() {
                self.entries.shrink_to_fit();
            }
            self.bump_mutation();
            self.refresh_total_bytes();
            true
        } else {
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_thread(
        &mut self,
        connection_gen: u64,
        binding_rev: u64,
        mut environment_id: String,
        mut thread_id: String,
        mut freshness: SubjectThreadFreshness,
        from_archive: bool,
        mut subjects: Vec<SubjectNodeKey>,
        mut incomplete: bool,
    ) {
        environment_id.shrink_to_fit();
        thread_id.shrink_to_fit();
        freshness.shrink_to_fit();
        let map_key = (environment_id, thread_id);
        let _ = self.remove_key(&map_key);
        // Always advance mutation_gen on a replacement (including replacing with
        // empty) so any concurrent `about_node` read re-verifies.
        self.bump_mutation();
        if subjects.is_empty() && !incomplete {
            self.refresh_total_bytes();
            return;
        }
        if subjects.len() > MAX_SUBJECTS_PER_THREAD {
            subjects.truncate(MAX_SUBJECTS_PER_THREAD);
            incomplete = true;
        }
        for subj in &mut subjects {
            subj.server.shrink_to_fit();
            subj.domain.shrink_to_fit();
            subj.node_id.shrink_to_fit();
        }
        subjects.shrink_to_fit();

        let min_single_table =
            predicted_hashmap_table_bytes::<(String, String), SubjectThreadEntry>(1, 0);
        let mut entry_heap_bytes = SubjectThreadEntry::retained_heap_bytes(
            &map_key,
            &freshness,
            &subjects,
            subjects.capacity(),
        );
        while size_of::<Self>()
            .saturating_add(min_single_table)
            .saturating_add(entry_heap_bytes)
            > MAX_SUBJECT_INDEX_BYTES
            && !subjects.is_empty()
        {
            subjects.pop();
            subjects.shrink_to_fit();
            incomplete = true;
            entry_heap_bytes = SubjectThreadEntry::retained_heap_bytes(
                &map_key,
                &freshness,
                &subjects,
                subjects.capacity(),
            );
        }
        if size_of::<Self>()
            .saturating_add(min_single_table)
            .saturating_add(entry_heap_bytes)
            > MAX_SUBJECT_INDEX_BYTES
        {
            self.evicted = true;
            self.refresh_total_bytes();
            return;
        }

        loop {
            let next_table = predicted_hashmap_table_bytes::<(String, String), SubjectThreadEntry>(
                self.entries.len().saturating_add(1),
                self.entries.capacity(),
            );
            let predicted_total = size_of::<Self>()
                .saturating_add(next_table)
                .saturating_add(self.entries_heap_bytes)
                .saturating_add(entry_heap_bytes);
            if self.entries.len() < MAX_SUBJECT_THREADS
                && predicted_total <= MAX_SUBJECT_INDEX_BYTES
            {
                break;
            }
            if !self.evict_one() {
                break;
            }
            // Reclaim excess HashMap table storage after evictions so table
            // capacity cannot strand the index above the 256 KiB budget.
            if self.entries.capacity() > self.entries.len().saturating_mul(2).max(4) {
                self.entries.shrink_to_fit();
                self.refresh_total_bytes();
            }
        }

        // Final check after evictions (if HashMap capacity was still oversized).
        let final_next_table = predicted_hashmap_table_bytes::<(String, String), SubjectThreadEntry>(
            self.entries.len().saturating_add(1),
            self.entries.capacity(),
        );
        if size_of::<Self>()
            .saturating_add(final_next_table)
            .saturating_add(self.entries_heap_bytes)
            .saturating_add(entry_heap_bytes)
            > MAX_SUBJECT_INDEX_BYTES
        {
            self.entries.shrink_to_fit();
            self.refresh_total_bytes();
            let shrunk_table = predicted_hashmap_table_bytes::<(String, String), SubjectThreadEntry>(
                self.entries.len().saturating_add(1),
                self.entries.capacity(),
            );
            if size_of::<Self>()
                .saturating_add(shrunk_table)
                .saturating_add(self.entries_heap_bytes)
                .saturating_add(entry_heap_bytes)
                > MAX_SUBJECT_INDEX_BYTES
            {
                self.evicted = true;
                return;
            }
        }

        self.next_seq = self.next_seq.saturating_add(1);
        let observed_seq = self.next_seq;
        self.entries_heap_bytes = self.entries_heap_bytes.saturating_add(entry_heap_bytes);
        self.entries.insert(
            map_key,
            SubjectThreadEntry {
                observed_seq,
                connection_gen,
                binding_rev,
                freshness,
                from_archive,
                subjects,
                incomplete,
                heap_bytes: entry_heap_bytes,
            },
        );
        self.refresh_total_bytes();
    }

    /// Make room: forget the conversation observed longest ago, one that names
    /// no node before any that does. `false` when there is none left.
    fn evict_one(&mut self) -> bool {
        let oldest = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| (!entry.subjects.is_empty(), entry.observed_seq))
            .map(|(key, _)| key.clone());
        let Some(oldest) = oldest else {
            return false;
        };
        self.evicted = true;
        self.remove_key(&oldest)
    }

    fn touch(&mut self, environment_id: &str, thread_id: &str) {
        if let Some(entry) = self
            .entries
            .get_mut(&(environment_id.to_owned(), thread_id.to_owned()))
        {
            self.next_seq = self.next_seq.saturating_add(1);
            entry.observed_seq = self.next_seq;
        }
    }

    fn remove_thread(&mut self, thread_id: &str) -> bool {
        let keys: Vec<(String, String)> = self
            .entries
            .keys()
            .filter(|(_, tid)| tid == thread_id)
            .cloned()
            .collect();
        let mut removed = false;
        for key in keys {
            removed |= self.remove_key(&key);
        }
        removed
    }

    /// Keep what was found of the conversation `key` while it only went on, its
    /// freshness brought up to `now`, and forget it otherwise. Whether anything
    /// was forgotten.
    fn follow(&mut self, key: &(String, String), now: &SubjectThreadFreshness) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        if entry.from_archive || !entry.freshness.went_on(now) {
            return self.remove_key(key);
        }
        if entry.freshness == *now {
            return false;
        }
        entry.freshness = now.clone();
        entry.freshness.shrink_to_fit();
        let heap_bytes = SubjectThreadEntry::retained_heap_bytes(
            key,
            &entry.freshness,
            &entry.subjects,
            entry.subjects.capacity(),
        );
        let before = std::mem::replace(&mut entry.heap_bytes, heap_bytes);
        self.entries_heap_bytes = self
            .entries_heap_bytes
            .saturating_sub(before)
            .saturating_add(heap_bytes);
        self.refresh_total_bytes();
        // The id of its latest run may be longer than the one before it.
        let mut removed = false;
        while self.total_bytes > MAX_SUBJECT_INDEX_BYTES && self.evict_one() {
            removed = true;
        }
        removed
    }

    fn follow_thread(&mut self, row: &ThreadRecord) -> bool {
        let now = SubjectThreadFreshness::from_record(row, false);
        let keys: Vec<(String, String)> = self
            .entries
            .keys()
            .filter(|(_, tid)| tid == &row.id)
            .cloned()
            .collect();
        let mut removed = false;
        for key in keys {
            removed |= self.follow(&key, &now);
        }
        removed
    }

    fn remove_archived(&mut self) -> bool {
        let keys: Vec<(String, String)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.from_archive)
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = false;
        for key in keys {
            removed |= self.remove_key(&key);
        }
        removed
    }

    fn reconcile_archive(&mut self, rows: &HashMap<String, SubjectThreadFreshness>) -> bool {
        let keys: Vec<(String, String)> = self
            .entries
            .iter()
            .filter(|((_, tid), entry)| {
                entry.from_archive && rows.get(tid) != Some(&entry.freshness)
            })
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = false;
        for key in keys {
            removed |= self.remove_key(&key);
        }
        removed
    }

    fn reconcile_listing(
        &mut self,
        env: &str,
        live_rows: &HashMap<String, SubjectThreadFreshness>,
    ) -> bool {
        let keys: Vec<(String, String)> = self.entries.keys().cloned().collect();
        let mut removed = false;
        for key in keys {
            removed |= match live_rows.get(&key.1).filter(|_| key.0 == env) {
                Some(now) => self.follow(&key, now),
                None => self.remove_key(&key),
            };
        }
        removed
    }

    fn remove_stale_for_env(&mut self, env: &str, stale_threads: &[String]) -> bool {
        let mut removed = false;
        for tid in stale_threads {
            removed |= self.remove_key(&(env.to_owned(), tid.clone()));
        }
        removed
    }

    fn snapshot_for_target(
        &mut self,
        target: &AboutDriveTarget,
        env: &str,
        conn_gen: u64,
        binding_rev: u64,
    ) -> SubjectSnapshot {
        let stale_keys: Vec<(String, String)> = self
            .entries
            .iter()
            .filter(|((entry_env, _), entry)| {
                entry.connection_gen != conn_gen
                    || entry.binding_rev != binding_rev
                    || entry_env != env
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale_keys {
            let _ = self.remove_key(&key);
        }
        let partial = self.evicted || self.entries.values().any(|entry| entry.incomplete);
        let matches = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.subjects.iter().any(|subject| {
                    subject.server == target.server
                        && subject.domain == target.domain
                        && subject.node_id == target.node_id
                })
            })
            .map(|((entry_env, entry_tid), entry)| LocalSubjectMatch {
                environment_id: entry_env.clone(),
                thread_id: entry_tid.clone(),
                freshness: entry.freshness.clone(),
                from_archive: entry.from_archive,
            })
            .collect();
        SubjectSnapshot {
            matches,
            partial,
            mutation_gen: self.mutation_gen,
        }
    }

    fn verify_live_subjects_unchanged(
        &self,
        target: &AboutDriveTarget,
        env: &str,
        conn_gen: u64,
        binding_rev: u64,
        expected_mutation_gen: u64,
        live_subject_checks: &[(String, SubjectThreadFreshness, bool)],
    ) -> bool {
        if self.mutation_gen != expected_mutation_gen {
            return false;
        }
        for (thread_id, expected_freshness, expected_from_archive) in live_subject_checks {
            let Some(entry) = self.entries.get(&(env.to_owned(), thread_id.clone())) else {
                return false;
            };
            if entry.connection_gen != conn_gen
                || entry.binding_rev != binding_rev
                || entry.from_archive != *expected_from_archive
                // Which of the two rows is the later one is not decided here:
                // the row shown was compared with the listing just now.
                || !entry.freshness.same_conversation(expected_freshness)
            {
                return false;
            }
            let has_target = entry.subjects.iter().any(|subject| {
                subject.server == target.server
                    && subject.domain == target.domain
                    && subject.node_id == target.node_id
            });
            if !has_target {
                return false;
            }
        }
        true
    }
}

struct ResolvedNeighbours {
    vm: CompanionNeighboursVm,
    subjects: Vec<SubjectNodeKey>,
    /// Whether the conversation may name nodes that are not among `subjects`.
    subjects_partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RowSnapshot {
    project_id: String,
    updated_at_ms: u64,
    active: bool,
    finished_run_id: Option<String>,
    workspace_root: Option<String>,
    archived: bool,
    from_archive: bool,
}

impl RowSnapshot {
    fn from_local(row: &ThreadRecord, project: Option<&ProjectRecord>, from_archive: bool) -> Self {
        Self {
            project_id: row.project_id.clone(),
            updated_at_ms: row.updated_at_ms,
            active: row.active,
            finished_run_id: row.finished.as_ref().map(|run| run.id.clone()),
            workspace_root: project.and_then(|p| p.workspace_root.clone()),
            archived: from_archive || row.archived_at_ms.is_some(),
            from_archive,
        }
    }

    fn freshness(&self) -> SubjectThreadFreshness {
        SubjectThreadFreshness {
            project_id: self.project_id.clone(),
            updated_at_ms: self.updated_at_ms,
            active: self.active,
            finished_run_id: self.finished_run_id.clone(),
            archived: self.archived,
        }
    }

    /// [`SubjectThreadFreshness::went_on`], of a row as a reading saw it.
    fn went_on(&self, now: &Self) -> bool {
        self.from_archive == now.from_archive
            && self.workspace_root == now.workspace_root
            && self.freshness().went_on(&now.freshness())
    }
}

/// Whether the conversation `row` is of only went on since a reading of it
/// began with these fields.
fn reading_went_on(
    row: &ThreadRecord,
    project_id: &str,
    updated_at_ms: u64,
    archived: bool,
) -> bool {
    !archived
        && row.archived_at_ms.is_none()
        && row.project_id == project_id
        && row.updated_at_ms >= updated_at_ms
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    connection_gen: u64,
    drives_gen: u64,
    binding_rev: u64,
    drives_revision: u64,
    environment_id: String,
    project_id: String,
    thread_id: String,
    updated_at_ms: u64,
    active: bool,
    finished_run_id: Option<String>,
    workspace_root: Option<String>,
    archived: bool,
    from_archive: bool,
    drives_stamp: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StampKey {
    connection_gen: u64,
    drives_gen: u64,
    binding_rev: u64,
    drives_revision: u64,
    environment_id: String,
    project_id: String,
    thread_id: String,
    updated_at_ms: u64,
    active: bool,
    finished_run_id: Option<String>,
    workspace_root: Option<String>,
    archived: bool,
    from_archive: bool,
}

impl StampKey {
    fn from_ctx(ctx: &CallContext<'_>) -> Self {
        Self {
            connection_gen: ctx.gen_before,
            drives_gen: ctx.drives_gen_before,
            binding_rev: ctx.binding_rev_before,
            drives_revision: ctx.drives_revision_before,
            environment_id: ctx.env.to_owned(),
            project_id: ctx.expected_row.project_id.clone(),
            thread_id: ctx.thread_id.to_owned(),
            updated_at_ms: ctx.expected_row.updated_at_ms,
            active: ctx.expected_row.active,
            finished_run_id: ctx.expected_row.finished_run_id.clone(),
            workspace_root: ctx.expected_row.workspace_root.clone(),
            archived: ctx.expected_row.archived,
            from_archive: ctx.expected_row.from_archive,
        }
    }
}

struct StampFlight {
    key: StampKey,
    done: watch::Sender<Option<Result<String, Fault>>>,
    cancelled: Arc<AtomicBool>,
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

struct CachedEntry {
    key: CacheKey,
    value: CompanionNeighboursVm,
    cached_at_ms: u64,
}

struct InFlight {
    key: CacheKey,
    done: watch::Sender<Option<Outcome>>,
    cancelled: Arc<AtomicBool>,
    /// Whether the conversation went on since this reading of it began: its
    /// links are then of the row before and nobody is given them, while what
    /// its messages name is as true ([`InFlightGuard::finish`]).
    went_on: AtomicBool,
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

struct StartRecord {
    at_ms: u64,
    environment_id: String,
    thread_id: String,
}

#[derive(Default)]
struct State {
    /// Explicit admission fence set synchronously on disconnect, stop,
    /// terminal stream loss, or authoritative grant refusal.
    fenced: Option<CompanionReason>,
    /// Active disconnect / stop teardown guards: while non-zero, `unfence()`
    /// never reopens admission.
    hold_fence: usize,
    /// At most one cached result: the current in-memory view model only.
    cached: Option<CachedEntry>,
    /// At most one in-flight read per companion.
    in_flight: Option<Arc<InFlight>>,
    /// At most one in-flight `neighbours_stamp` blocking walk per companion (S2).
    stamp_in_flight: Option<Arc<StampFlight>>,
    /// Recent cache-miss start timestamps within the last 30 s.
    starts: Vec<StartRecord>,
    /// Coalescing flag ensuring at most one idle expiry timer task runs at a time (S2).
    prune_scheduled: bool,
    /// Bounded in-memory local subject evidence index for `companion.about_node`
    /// (Story 3.4); lasts at most the connected session.
    subjects: SubjectIndex,
}

#[cfg(test)]
type FinishSwitchHook = Arc<dyn Fn() + Send + Sync>;

/// Cached neighbour state, coalescing slot and cooldown timestamps owned by [`Companion`].
pub struct Slot {
    state: Mutex<State>,
    /// Monotonic generation incremented on every drive/shell rebind.
    drives_gen: AtomicU64,
    /// Monotonic counter advanced on every fence/refusal so an earlier
    /// in-flight positive grant check cannot clear a later refusal.
    refusal_seq: AtomicU64,
    /// Single blocking permit held inside the `spawn_blocking` closure running
    /// `neighbours_stamp` until that closure actually exits.
    blocking_stamp_permit: Arc<Semaphore>,
    /// Bumped on stop, connect, disconnect, stream loss, row/project change,
    /// drive rebind, or server environment switch to wake and cancel in-flight work.
    invalidated: watch::Sender<u64>,
    #[cfg(test)]
    before_finish_switch_hook: Mutex<Option<FinishSwitchHook>>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            state: Mutex::new(State::default()),
            drives_gen: AtomicU64::new(0),
            refusal_seq: AtomicU64::new(0),
            blocking_stamp_permit: Arc::new(Semaphore::new(1)),
            invalidated: watch::Sender::new(0),
            #[cfg(test)]
            before_finish_switch_hook: Mutex::new(None),
        }
    }
}

/// RAII guard preventing `Slot::unfence` from reopening admission while a
/// disconnect or stop teardown awaits.
pub(crate) struct FenceHold<'a> {
    slot: &'a Slot,
}

impl Drop for FenceHold<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.slot.state);
        state.hold_fence = state.hold_fence.saturating_sub(1);
    }
}

enum Plan {
    Hit(CompanionNeighboursVm),
    Wait(watch::Receiver<Option<Outcome>>),
    Lead(Arc<InFlight>),
}

enum StampPlan {
    Lead(Arc<StampFlight>, OwnedSemaphorePermit),
    Wait(watch::Receiver<Option<Result<String, Fault>>>),
}

fn waiter_stamp_fault(fault: &Fault) -> Fault {
    match fault {
        Fault::Unavailable(reason) => Fault::Unavailable(*reason),
        _ => Fault::Busy,
    }
}

fn prune_starts(starts: &mut Vec<StartRecord>, now_ms: u64) {
    starts.retain(|rec| rec.at_ms <= now_ms && now_ms - rec.at_ms < TIMESTAMP_WINDOW_MS);
}

fn is_authoritative_authority_refusal(reason: CompanionReason) -> bool {
    matches!(
        reason,
        CompanionReason::Revoked
            | CompanionReason::NotConnected
            | CompanionReason::Off
            | CompanionReason::WrongVersion
            | CompanionReason::NotYours
    )
}

fn authoritative_refusal(fault: &Fault) -> Option<CompanionReason> {
    match *fault {
        Fault::Unavailable(reason) if is_authoritative_authority_refusal(reason) => Some(reason),
        _ => None,
    }
}

fn key_matches_without_stamp(key: &CacheKey, ctx: &CallContext<'_>) -> bool {
    key.connection_gen == ctx.gen_before
        && key.drives_gen == ctx.drives_gen_before
        && key.binding_rev == ctx.binding_rev_before
        && key.drives_revision == ctx.drives_revision_before
        && key.environment_id == ctx.env
        && key.project_id == ctx.expected_row.project_id
        && key.thread_id == ctx.thread_id
        && key.updated_at_ms == ctx.expected_row.updated_at_ms
        && key.active == ctx.expected_row.active
        && key.finished_run_id == ctx.expected_row.finished_run_id
        && key.workspace_root == ctx.expected_row.workspace_root
        && key.archived == ctx.expected_row.archived
        && key.from_archive == ctx.expected_row.from_archive
}

/// Schedule at most one lightweight weak-ref timer task to prune expired
/// [`StartRecord`] entries even while the companion is idle (S2).
fn schedule_idle_prune(companion: &Companion) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        lock(&companion.neighbours.state).prune_scheduled = false;
        return;
    };
    let weak: Weak<Slot> = Arc::downgrade(&companion.neighbours);
    let clock = Arc::clone(&companion.lent.clock);
    handle.spawn(async move {
        loop {
            let delay_ms = {
                let Some(slot) = weak.upgrade() else {
                    return;
                };
                let now_ms = clock.now_ms();
                let mut state = lock(&slot.state);
                prune_starts(&mut state.starts, now_ms);
                let earliest_remaining = state
                    .starts
                    .iter()
                    .map(|rec| {
                        let age = now_ms.saturating_sub(rec.at_ms);
                        IDENTITY_COOLDOWN_MS.saturating_sub(age).max(1)
                    })
                    .min();
                match earliest_remaining {
                    Some(ms) => ms.min(IDENTITY_COOLDOWN_MS),
                    None => {
                        state.prune_scheduled = false;
                        return;
                    }
                }
            };
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
    });
}

impl Slot {
    pub(crate) fn drives_gen(&self) -> u64 {
        self.drives_gen.load(Ordering::SeqCst)
    }

    /// Record a drive binding change: advance `drives_gen`, clear cached
    /// results and local subject evidence, cancel any in-flight lookup, and
    /// wake waiters (Story 3.4).
    pub(crate) fn rebound(&self) {
        self.drives_moved(|subjects| subjects.clear_all());
    }

    /// Record a change of the drives' rows under bindings that stay: as
    /// [`Self::rebound`], but local subject evidence is kept
    /// ([`SubjectThreadEntry`]), and what it is known to lack with it.
    pub(crate) fn rows_changed(&self) {
        self.drives_moved(|_| ());
    }

    fn drives_moved(&self, evidence: impl FnOnce(&mut SubjectIndex)) {
        self.drives_gen.fetch_add(1, Ordering::SeqCst);
        let (active, stamp) = {
            let mut state = lock(&self.state);
            state.cached = None;
            evidence(&mut state.subjects);
            (state.in_flight.take(), state.stamp_in_flight.take())
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::Busy)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp.done.send_replace(Some(Err(Fault::Busy)));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
    }

    pub(crate) fn fenced_reason(&self) -> Option<CompanionReason> {
        lock(&self.state).fenced
    }

    pub(crate) fn is_fenced(&self) -> bool {
        lock(&self.state).fenced.is_some()
    }

    /// Close admission synchronously, keep it closed against concurrent
    /// `unfence()` calls until the returned guard drops, clear cached state,
    /// subject evidence and timestamps, and cancel any in-flight work immediately.
    pub(crate) fn hold_fence_and_clear(&self, reason: CompanionReason) -> FenceHold<'_> {
        let (active, stamp) = {
            let mut state = lock(&self.state);
            state.hold_fence = state.hold_fence.saturating_add(1);
            state.fenced = Some(reason);
            self.refusal_seq.fetch_add(1, Ordering::SeqCst);
            state.cached = None;
            state.starts.clear();
            state.subjects.clear_all();
            (state.in_flight.take(), state.stamp_in_flight.take())
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
        FenceHold { slot: self }
    }

    /// Close admission synchronously with `reason`, clear cached state,
    /// subject evidence and timestamps, and cancel any in-flight work immediately.
    pub(crate) fn fence_and_clear(&self, reason: CompanionReason) {
        let (active, stamp) = {
            let mut state = lock(&self.state);
            state.fenced = Some(reason);
            self.refusal_seq.fetch_add(1, Ordering::SeqCst);
            state.cached = None;
            state.starts.clear();
            state.subjects.clear_all();
            (state.in_flight.take(), state.stamp_in_flight.take())
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
    }

    /// Close admission and clear cached/in-flight state only if `companion` is
    /// still on `expected_gen` (B3). A stale refusal from an earlier connection
    /// generation never fences a newer reconnection.
    /// Clear any cached neighbours entry and local subject evidence for
    /// `expected_gen` without altering `fenced` or in-flight waiter outcomes
    /// (used when local switch-off aborts `until_off` while `stopped()` owns
    /// the full lifecycle fence).
    fn clear_cached_for_generation(&self, companion: &Companion, expected_gen: u64) {
        let mut state = lock(&self.state);
        if companion.connection_generation() == expected_gen {
            state.cached = None;
            state.subjects.clear_all();
        }
    }

    #[cfg(test)]
    pub(crate) fn fence_and_clear_for_generation(
        &self,
        companion: &Companion,
        expected_gen: u64,
        reason: CompanionReason,
    ) -> bool {
        self.fence_and_clear_for_generation_with_outcome(companion, expected_gen, reason, None)
    }

    fn fence_and_clear_for_generation_with_outcome(
        &self,
        companion: &Companion,
        expected_gen: u64,
        reason: CompanionReason,
        waiter_outcome: Option<(&Arc<AtomicBool>, Fault)>,
    ) -> bool {
        let (active, stamp) = {
            let mut state = lock(&self.state);
            if companion.connection_generation() != expected_gen {
                return false;
            }
            state.fenced = Some(reason);
            self.refusal_seq.fetch_add(1, Ordering::SeqCst);
            state.cached = None;
            state.starts.clear();
            state.subjects.clear_all();
            (state.in_flight.take(), state.stamp_in_flight.take())
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let fault = match waiter_outcome {
                Some((owner, fault)) if Arc::ptr_eq(&active.cancelled, owner) => fault,
                _ => Fault::Unavailable(reason),
            };
            let _ = active.done.send_replace(Some(Err(fault)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
        true
    }

    /// Monotonic counter advanced on every fence/refusal so an earlier in-flight
    /// positive grant check cannot clear a later refusal.
    #[must_use]
    pub(crate) fn refusal_seq(&self) -> u64 {
        self.refusal_seq.load(Ordering::SeqCst)
    }

    /// Reopen admission only when no teardown hold is active AND no refusal
    /// intervened since `seq_at_start`. Returns `true` when admission is open
    /// (cleared or already unfenced) and `false` if a later refusal or hold won.
    pub(crate) fn unfence_if_unchanged(&self, seq_at_start: u64) -> bool {
        let mut state = lock(&self.state);
        if state.hold_fence > 0 || self.refusal_seq.load(Ordering::SeqCst) != seq_at_start {
            return false;
        }
        state.fenced = None;
        true
    }

    /// Reopen admission when fresh authority has been confirmed, unless a
    /// disconnect or stop teardown is actively in progress.
    pub(crate) fn unfence(&self) {
        let mut state = lock(&self.state);
        if state.hold_fence == 0 {
            state.fenced = None;
        }
    }

    /// Reopen only non-authoritative fences: an authoritative credential or
    /// protocol refusal requires fresh grant evidence to reopen (B3).
    pub(crate) fn unfence_transient(&self) {
        let mut state = lock(&self.state);
        if state.hold_fence == 0
            && state
                .fenced
                .is_some_and(|reason| !is_authoritative_authority_refusal(reason))
        {
            state.fenced = None;
        }
    }

    /// Clear cached VM, subject evidence, timestamps, and any in-flight read
    /// without altering the current fence (called on generation bumps).
    pub(crate) fn clear(&self) {
        let (active, stamp, reason) = {
            let mut state = lock(&self.state);
            state.cached = None;
            state.starts.clear();
            state.subjects.clear_all();
            let reason = state.fenced.unwrap_or(CompanionReason::NotConnected);
            (state.in_flight.take(), state.stamp_in_flight.take(), reason)
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp
                .done
                .send_replace(Some(Err(Fault::Unavailable(reason))));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
    }

    /// Clear cached VM and subject evidence and cancel any in-flight work
    /// without fencing permanently (e.g. on transient stream loss, resync, or
    /// project change).
    pub(crate) fn invalidate_and_clear(&self) {
        let (active, stamp) = {
            let mut state = lock(&self.state);
            state.cached = None;
            state.subjects.clear_all();
            (state.in_flight.take(), state.stamp_in_flight.take())
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::Busy)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp.done.send_replace(Some(Err(Fault::Busy)));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
    }

    /// Clear cached VM, evict local subject evidence independently of forward
    /// cache keys, and cancel any in-flight read for a removed conversation.
    pub(crate) fn invalidate_thread(&self, thread_id: &str, now_ms: u64) {
        let (active, stamp) = {
            let mut state = lock(&self.state);
            prune_starts(&mut state.starts, now_ms);
            let _ = state.subjects.remove_thread(thread_id);
            if state
                .cached
                .as_ref()
                .is_some_and(|entry| entry.key.thread_id == thread_id)
            {
                state.cached = None;
            }
            let active = if state
                .in_flight
                .as_ref()
                .is_some_and(|active| active.key.thread_id == thread_id)
            {
                state.in_flight.take()
            } else {
                None
            };
            let stamp = if state
                .stamp_in_flight
                .as_ref()
                .is_some_and(|stamp| stamp.key.thread_id == thread_id)
            {
                state.stamp_in_flight.take()
            } else {
                None
            };
            (active, stamp)
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::UnknownThread)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp.done.send_replace(Some(Err(Fault::Busy)));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
    }

    /// Clear cached VM and cancel any in-flight read for a conversation whose
    /// freshness snapshot changed while live, without cancelling a newer lookup
    /// that already read `row`'s updated freshness fields. Independently of
    /// forward cache keys, local subject evidence follows a conversation that
    /// only went on ([`SubjectThreadFreshness::went_on`]) and is evicted
    /// otherwise; a reading of such a conversation goes on too, for what its
    /// messages name, and is told that nobody is to be given its links.
    pub(crate) fn invalidate_thread_changed(
        &self,
        row: &keeper_ports::companion::ThreadRecord,
        now_ms: u64,
    ) {
        let finished_run_id = row.finished.as_ref().map(|run| run.id.as_str());
        let stale_cache_key = |key: &CacheKey| {
            key.thread_id == row.id
                && (key.project_id != row.project_id
                    || key.updated_at_ms != row.updated_at_ms
                    || key.active != row.active
                    || key.finished_run_id.as_deref() != finished_run_id
                    || key.from_archive)
        };
        let stale_stamp_key = |key: &StampKey| {
            key.thread_id == row.id
                && (key.project_id != row.project_id
                    || key.updated_at_ms != row.updated_at_ms
                    || key.active != row.active
                    || key.finished_run_id.as_deref() != finished_run_id
                    || key.from_archive)
        };
        let (touched, active, stamp) = {
            let mut state = lock(&self.state);
            prune_starts(&mut state.starts, now_ms);
            let mut touched = state.subjects.follow_thread(row);
            if state
                .cached
                .as_ref()
                .is_some_and(|entry| stale_cache_key(&entry.key))
            {
                state.cached = None;
                touched = true;
            }
            let active = if state
                .in_flight
                .as_ref()
                .is_some_and(|active| stale_cache_key(&active.key))
            {
                touched = true;
                state.in_flight.take_if(|active| {
                    let key = &active.key;
                    let went_on =
                        reading_went_on(row, &key.project_id, key.updated_at_ms, key.archived);
                    active.went_on.store(went_on, Ordering::Release);
                    !went_on
                })
            } else {
                None
            };
            let stamp = if state
                .stamp_in_flight
                .as_ref()
                .is_some_and(|stamp| stale_stamp_key(&stamp.key))
            {
                touched = true;
                state.stamp_in_flight.take_if(|stamp| {
                    let key = &stamp.key;
                    !reading_went_on(row, &key.project_id, key.updated_at_ms, key.archived)
                })
            } else {
                None
            };
            (touched, active, stamp)
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::Busy)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp.done.send_replace(Some(Err(Fault::Busy)));
        }
        if touched {
            self.invalidated.send_modify(|n| *n = n.saturating_add(1));
        }
    }

    /// Evict local subject evidence and forward cache/in-flight reads backed
    /// by the archive when the archive becomes stale/behind (Story 3.4).
    pub(crate) fn invalidate_archived(&self) {
        let (touched, active, stamp) = {
            let mut state = lock(&self.state);
            let mut touched = state.subjects.remove_archived();
            if state
                .cached
                .as_ref()
                .is_some_and(|entry| entry.key.from_archive)
            {
                state.cached = None;
                touched = true;
            }
            let active = if state
                .in_flight
                .as_ref()
                .is_some_and(|active| active.key.from_archive)
            {
                touched = true;
                state.in_flight.take()
            } else {
                None
            };
            let stamp = if state
                .stamp_in_flight
                .as_ref()
                .is_some_and(|stamp| stamp.key.from_archive)
            {
                touched = true;
                state.stamp_in_flight.take()
            } else {
                None
            };
            (touched, active, stamp)
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::UnknownThread)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp.done.send_replace(Some(Err(Fault::Busy)));
        }
        if touched {
            self.invalidated.send_modify(|n| *n = n.saturating_add(1));
        }
    }

    /// Reconcile archived local subject evidence against a freshly fetched
    /// archive snapshot, evicting deleted or changed archived rows (Story 3.4).
    pub(crate) fn reconcile_archive(&self, rows: &HashMap<String, SubjectThreadFreshness>) {
        let touched = {
            let mut state = lock(&self.state);
            state.subjects.reconcile_archive(rows)
        };
        if touched {
            self.invalidated.send_modify(|n| *n = n.saturating_add(1));
        }
    }

    /// Reconcile local subject evidence and forward cache against a
    /// replacement snapshot listing, synchronously evicting lost, archived,
    /// or changed entries (Story 3.4); evidence of a conversation that only
    /// went on is kept.
    pub(crate) fn reconcile_listing(
        &self,
        env: &str,
        live_rows: &HashMap<String, SubjectThreadFreshness>,
    ) {
        let stale_cache = |key: &CacheKey| {
            key.environment_id != env
                || key.from_archive
                || live_rows.get(&key.thread_id).is_none_or(|f| {
                    f.project_id != key.project_id
                        || f.updated_at_ms != key.updated_at_ms
                        || f.active != key.active
                        || f.finished_run_id != key.finished_run_id
                        || f.archived != key.archived
                })
        };
        let stale_stamp = |key: &StampKey| {
            key.environment_id != env
                || key.from_archive
                || live_rows.get(&key.thread_id).is_none_or(|f| {
                    f.project_id != key.project_id
                        || f.updated_at_ms != key.updated_at_ms
                        || f.active != key.active
                        || f.finished_run_id != key.finished_run_id
                        || f.archived != key.archived
                })
        };
        let (touched, active, stamp) = {
            let mut state = lock(&self.state);
            let mut touched = state.subjects.reconcile_listing(env, live_rows);
            if state
                .cached
                .as_ref()
                .is_some_and(|entry| stale_cache(&entry.key))
            {
                state.cached = None;
                touched = true;
            }
            let active = if state
                .in_flight
                .as_ref()
                .is_some_and(|active| stale_cache(&active.key))
            {
                touched = true;
                state.in_flight.take()
            } else {
                None
            };
            let stamp = if state
                .stamp_in_flight
                .as_ref()
                .is_some_and(|stamp| stale_stamp(&stamp.key))
            {
                touched = true;
                state.stamp_in_flight.take()
            } else {
                None
            };
            (touched, active, stamp)
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::Busy)));
        }
        if let Some(stamp) = stamp {
            stamp.cancelled.store(true, Ordering::Release);
            let _ = stamp.done.send_replace(Some(Err(Fault::Busy)));
        }
        if touched {
            self.invalidated.send_modify(|n| *n = n.saturating_add(1));
        }
    }

    /// Copy matching local subject evidence for `target` under the leaf lock
    /// and release immediately (Story 3.4). Also evicts any entry of another
    /// connection, environment or binding revision.
    pub(crate) fn snapshot_subjects_for_target(
        &self,
        target: &AboutDriveTarget,
        env: &str,
        conn_gen: u64,
        binding_rev: u64,
    ) -> SubjectSnapshot {
        let mut state = lock(&self.state);
        state
            .subjects
            .snapshot_for_target(target, env, conn_gen, binding_rev)
    }

    /// Evict subject entries discovered to be stale/missing during listing
    /// revalidation (called strictly AFTER releasing `listing`), confirming
    /// that `SubjectIndex::mutation_gen` has not advanced concurrently and
    /// returning the updated `mutation_gen` (Story 3.4).
    pub(crate) fn evict_stale_subjects_checked(
        &self,
        env: &str,
        stale_threads: &[String],
        expected_mutation_gen: u64,
    ) -> Result<u64, Fault> {
        let mut state = lock(&self.state);
        if state.subjects.mutation_gen != expected_mutation_gen {
            if !stale_threads.is_empty() {
                let _ = state.subjects.remove_stale_for_env(env, stale_threads);
            }
            return Err(Fault::Busy);
        }
        if !stale_threads.is_empty() {
            let _ = state.subjects.remove_stale_for_env(env, stale_threads);
        }
        Ok(state.subjects.mutation_gen)
    }

    /// Evict subject entries discovered to be stale/missing during pre-scan
    /// revalidation (called strictly AFTER releasing `listing`).
    pub(crate) fn evict_stale_subjects(&self, env: &str, stale_threads: &[String]) {
        if stale_threads.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        let _ = state.subjects.remove_stale_for_env(env, stale_threads);
    }

    /// Leaf-lock final verification before `companion.about_node` publishes a
    /// result (Story 3.4). NEVER acquires `listing` or `index` locks and NEVER
    /// calls `companion.switched_on()` (SQLite) while holding `self.state`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn verify_about_leaf(
        &self,
        companion: &Companion,
        expected_switch_gen: (u64, u64),
        expected_conn_gen: u64,
        expected_drives_gen: u64,
        expected_binding_rev: u64,
        expected_drives_revision: u64,
        connected_check: Option<AboutLeafConnectedCheck<'_>>,
    ) -> Result<(), Fault> {
        let state = lock(&self.state);
        if state.fenced == Some(CompanionReason::Off) {
            return Err(Fault::Unavailable(CompanionReason::Off));
        }
        if companion.switch_generation() != expected_switch_gen {
            return Err(Fault::Busy);
        }
        if let Some(check) = connected_check {
            if let Some(reason) = state.fenced {
                return Err(Fault::Unavailable(reason));
            }
            if companion.connection_generation() != expected_conn_gen
                || self.refusal_seq.load(Ordering::SeqCst) != check.refusal_seq
            {
                return Err(Fault::Unavailable(CompanionReason::NotConnected));
            }
            if self.drives_gen() != expected_drives_gen
                || companion.drives().binding_revision() != expected_binding_rev
                || companion.notices().drives_revision() != expected_drives_revision
            {
                return Err(Fault::Busy);
            }
            if !state.subjects.verify_live_subjects_unchanged(
                check.target,
                check.env,
                expected_conn_gen,
                expected_binding_rev,
                check.subject_mutation_gen,
                check.live_subject_checks,
            ) {
                return Err(Fault::Busy);
            }
        } else {
            if companion.connection_generation() != expected_conn_gen {
                return Err(Fault::Busy);
            }
            if self.drives_gen() != expected_drives_gen
                || companion.drives().binding_revision() != expected_binding_rev
                || companion.notices().drives_revision() != expected_drives_revision
            {
                return Err(Fault::Busy);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn subject_index_stats(&self) -> (usize, usize, bool) {
        let state = lock(&self.state);
        (
            state.subjects.entries.len(),
            state.subjects.total_bytes,
            state.subjects.evicted,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn replace_thread_subjects_for_test(
        &self,
        connection_gen: u64,
        binding_rev: u64,
        environment_id: &str,
        thread_id: &str,
        freshness: SubjectThreadFreshness,
        from_archive: bool,
        subjects: Vec<SubjectNodeKey>,
    ) {
        let mut state = lock(&self.state);
        state.subjects.replace_thread(
            connection_gen,
            binding_rev,
            environment_id.to_owned(),
            thread_id.to_owned(),
            freshness,
            from_archive,
            subjects,
            false,
        );
    }

    #[cfg(test)]
    pub(crate) fn set_before_finish_switch_hook(&self, hook: Option<FinishSwitchHook>) {
        *lock(&self.before_finish_switch_hook) = hook;
    }

    #[cfg(test)]
    fn invoke_before_finish_switch_hook(&self) {
        let hook = lock(&self.before_finish_switch_hook).clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn in_flight_waiters_count(&self) -> Option<usize> {
        lock(&self.state)
            .in_flight
            .as_ref()
            .map(|f| f.waiters.load(Ordering::SeqCst))
    }

    #[cfg(test)]
    pub(crate) fn has_in_flight(&self) -> bool {
        lock(&self.state).in_flight.is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_cached(&self) -> bool {
        lock(&self.state).cached.is_some()
    }

    /// Drop recent-start records older than the 30 s cooldown window.
    pub(crate) fn prune_starts(&self, now_ms: u64) {
        let mut state = lock(&self.state);
        prune_starts(&mut state.starts, now_ms);
    }

    pub(crate) fn subscribe_invalidated(&self) -> watch::Receiver<u64> {
        self.invalidated.subscribe()
    }

    /// Single-flight stamp admission: reserve the one blocking
    /// `neighbours_stamp` slot before spawning, coalesce identical callers and
    /// same-generation verifiers onto it, and refuse conflicting cold callers
    /// with `Fault::Busy` before any blocking walk starts.
    fn acquire_stamp(
        &self,
        companion: &Companion,
        ctx: &CallContext<'_>,
        now_ms: u64,
        verification_only: bool,
    ) -> Result<StampPlan, Fault> {
        let mut state = lock(&self.state);
        prune_starts(&mut state.starts, now_ms);
        if state.fenced == Some(CompanionReason::Off) {
            return Err(Fault::Unavailable(CompanionReason::Off));
        }
        if companion.switch_generation() != ctx.switch_gen {
            return Err(Fault::Busy);
        }
        if let Some(reason) = state.fenced {
            return Err(Fault::Unavailable(reason));
        }
        if companion.connection_generation() != ctx.gen_before {
            return Err(Fault::Unavailable(CompanionReason::NotConnected));
        }
        if self.drives_gen() != ctx.drives_gen_before
            || companion.drives().binding_revision() != ctx.binding_rev_before
            || companion.notices().drives_revision() != ctx.drives_revision_before
        {
            return Err(Fault::Busy);
        }

        let caller_key = StampKey::from_ctx(ctx);
        let is_cache_hit_candidate = state.cached.as_ref().is_some_and(|entry| {
            let fresh =
                entry.cached_at_ms <= now_ms && now_ms - entry.cached_at_ms < IDENTITY_COOLDOWN_MS;
            fresh && key_matches_without_stamp(&entry.key, ctx)
        });
        let is_in_flight_waiter = state
            .in_flight
            .as_ref()
            .is_some_and(|active| key_matches_without_stamp(&active.key, ctx));

        if !verification_only && !is_cache_hit_candidate && !is_in_flight_waiter {
            if state.in_flight.is_some() {
                return Err(Fault::Busy);
            }
            if let Some(sf) = &state.stamp_in_flight {
                if sf.key == caller_key {
                    #[cfg(test)]
                    sf.waiters.fetch_add(1, Ordering::SeqCst);
                    return Ok(StampPlan::Wait(sf.done.subscribe()));
                }
                return Err(Fault::Busy);
            }
            if state
                .starts
                .iter()
                .any(|rec| now_ms - rec.at_ms < GLOBAL_COOLDOWN_MS)
            {
                return Err(Fault::Busy);
            }
            if state.starts.iter().any(|rec| {
                rec.environment_id == ctx.env
                    && rec.thread_id == ctx.thread_id
                    && now_ms - rec.at_ms < IDENTITY_COOLDOWN_MS
            }) {
                return Err(Fault::Busy);
            }
        }

        if let Some(sf) = &state.stamp_in_flight {
            if sf.key.connection_gen == ctx.gen_before
                && sf.key.drives_gen == ctx.drives_gen_before
                && sf.key.binding_rev == ctx.binding_rev_before
                && sf.key.drives_revision == ctx.drives_revision_before
            {
                #[cfg(test)]
                sf.waiters.fetch_add(1, Ordering::SeqCst);
                return Ok(StampPlan::Wait(sf.done.subscribe()));
            }
            return Err(Fault::Busy);
        }

        let Ok(permit) = Arc::clone(&self.blocking_stamp_permit).try_acquire_owned() else {
            return Err(Fault::Busy);
        };
        let flight = Arc::new(StampFlight {
            key: caller_key,
            done: watch::Sender::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            waiters: std::sync::atomic::AtomicUsize::new(0),
        });
        state.stamp_in_flight = Some(Arc::clone(&flight));
        Ok(StampPlan::Lead(flight, permit))
    }

    fn acquire(
        &self,
        companion: &Companion,
        key: &CacheKey,
        expected_switch_gen: (u64, u64),
        now_ms: u64,
        stamp_guard: Option<StampFlightGuard<'_>>,
    ) -> Result<Plan, Fault> {
        let result = {
            let mut state = lock(&self.state);
            if let Some(guard) = stamp_guard.as_ref() {
                guard.clear_under_lock(&mut state);
            }
            prune_starts(&mut state.starts, now_ms);
            if state.fenced == Some(CompanionReason::Off) {
                Err(Fault::Unavailable(CompanionReason::Off))
            } else if companion.switch_generation() != expected_switch_gen {
                Err(Fault::Busy)
            } else if let Some(reason) = state.fenced {
                Err(Fault::Unavailable(reason))
            } else if companion.connection_generation() != key.connection_gen {
                Err(Fault::Unavailable(CompanionReason::NotConnected))
            } else if self.drives_gen() != key.drives_gen
                || companion.drives().binding_revision() != key.binding_rev
                || companion.notices().drives_revision() != key.drives_revision
            {
                Err(Fault::Busy)
            } else if let Some(vm) = state.cached.as_ref().and_then(|entry| {
                let fresh = entry.cached_at_ms <= now_ms
                    && now_ms - entry.cached_at_ms < IDENTITY_COOLDOWN_MS;
                (entry.key == *key && fresh).then(|| entry.value.clone())
            }) {
                state.subjects.touch(&key.environment_id, &key.thread_id);
                Ok((Plan::Hit(vm), false))
            } else {
                acquire_miss_under_lock(&mut state, key, now_ms)
            }
        };
        match result {
            Ok((plan, should_schedule_prune)) => {
                if let Some(mut guard) = stamp_guard {
                    guard.publish_result(Ok(key.drives_stamp.clone()));
                }
                if should_schedule_prune {
                    schedule_idle_prune(companion);
                }
                Ok(plan)
            }
            Err(fault) => {
                if let Some(mut guard) = stamp_guard {
                    guard.publish_result(Err(waiter_stamp_fault(&fault)));
                }
                Err(fault)
            }
        }
    }
}

fn acquire_miss_under_lock(
    state: &mut State,
    key: &CacheKey,
    now_ms: u64,
) -> Result<(Plan, bool), Fault> {
    if let Some(active) = &state.in_flight {
        if active.key == *key {
            #[cfg(test)]
            active.waiters.fetch_add(1, Ordering::SeqCst);
            return Ok((Plan::Wait(active.done.subscribe()), false));
        }
        return Err(Fault::Busy);
    }
    if state
        .starts
        .iter()
        .any(|rec| now_ms - rec.at_ms < GLOBAL_COOLDOWN_MS)
    {
        return Err(Fault::Busy);
    }
    if state.starts.iter().any(|rec| {
        rec.environment_id == key.environment_id
            && rec.thread_id == key.thread_id
            && now_ms - rec.at_ms < IDENTITY_COOLDOWN_MS
    }) {
        return Err(Fault::Busy);
    }
    state.starts.push(StartRecord {
        at_ms: now_ms,
        environment_id: key.environment_id.clone(),
        thread_id: key.thread_id.clone(),
    });
    let should_schedule = !state.prune_scheduled;
    if should_schedule {
        state.prune_scheduled = true;
    }
    let in_flight = Arc::new(InFlight {
        key: key.clone(),
        done: watch::Sender::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
        went_on: AtomicBool::new(false),
        #[cfg(test)]
        waiters: std::sync::atomic::AtomicUsize::new(0),
    });
    state.in_flight = Some(Arc::clone(&in_flight));
    Ok((Plan::Lead(in_flight), should_schedule))
}

struct StampFlightGuard<'a> {
    slot: &'a Slot,
    flight: Arc<StampFlight>,
    finished: bool,
}

impl StampFlightGuard<'_> {
    fn clear_under_lock(&self, state: &mut State) {
        if state
            .stamp_in_flight
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.flight))
        {
            state.stamp_in_flight = None;
        }
    }

    fn publish_result(&mut self, result: Result<String, Fault>) {
        self.finished = true;
        let _ = self.flight.done.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(result);
                true
            } else {
                false
            }
        });
    }

    fn finish_ok(mut self, stamp: String) {
        {
            let mut state = lock(&self.slot.state);
            self.clear_under_lock(&mut state);
        }
        self.publish_result(Ok(stamp));
    }

    fn finish_err(mut self, fault: Fault) {
        self.flight.cancelled.store(true, Ordering::Release);
        {
            let mut state = lock(&self.slot.state);
            self.clear_under_lock(&mut state);
        }
        self.publish_result(Err(fault));
    }
}

impl Drop for StampFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.flight.cancelled.store(true, Ordering::Release);
            let fault = {
                let mut state = lock(&self.slot.state);
                self.clear_under_lock(&mut state);
                state.fenced.map_or(Fault::Busy, Fault::Unavailable)
            };
            let _ = self.flight.done.send_if_modified(|slot| {
                if slot.is_none() {
                    *slot = Some(Err(fault));
                    true
                } else {
                    false
                }
            });
        }
    }
}

struct InFlightGuard<'a> {
    slot: &'a Slot,
    in_flight: Arc<InFlight>,
    finished: bool,
}

impl InFlightGuard<'_> {
    #[allow(clippy::too_many_arguments)]
    async fn finish(
        mut self,
        companion: &Companion,
        key: &CacheKey,
        expected_switch_gen: (u64, u64),
        deadline: tokio::time::Instant,
        expected_row: &RowSnapshot,
        started_at_ms: u64,
        outcome: Result<ResolvedNeighbours, Fault>,
    ) -> Outcome {
        // Keep `self.finished = false` (guard armed) across EVERY `.await` so
        // cancellation/drop during any awaited switch check always runs `Drop`
        // to clear `state.in_flight` and wake joined waiters.
        #[cfg(test)]
        if outcome.is_ok() {
            self.slot.invoke_before_finish_switch_hook();
        }
        // Read authoritative switch OUTSIDE all locks via bounded coalesced
        // `spawn_blocking` (Story 3.4).
        let switch_check = if outcome.is_ok() {
            match companion
                .check_switched_on_before_deadline(
                    deadline,
                    Fault::Unavailable(CompanionReason::NotRunning),
                )
                .await
            {
                Ok(gen_now) if gen_now == expected_switch_gen => Ok(()),
                Ok(_) => Err(Fault::Busy),
                Err(fault) => Err(fault),
            }
        } else {
            Ok(())
        };
        // Revalidate listing/row/binding state BEFORE locking `self.slot.state`
        // so `neighbours.state` always remains a leaf lock.
        let post_check = switch_check
            .and_then(|()| {
                recheck_still_valid(
                    companion,
                    expected_switch_gen,
                    key.connection_gen,
                    &key.environment_id,
                )
            })
            .and_then(|()| local_row_since(companion, &key.thread_id, expected_row))
            .and_then(|row| {
                recheck_drives_binding(
                    companion,
                    key.drives_gen,
                    key.binding_rev,
                    key.drives_revision,
                )
                .map(|()| row)
            });
        let (final_outcome, need_off_check) = {
            let mut state = lock(&self.slot.state);
            let still_ours = state
                .in_flight
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.in_flight));
            if still_ours {
                state.in_flight = None;
            }
            let cancelled = self.in_flight.cancelled.load(Ordering::Acquire);
            let binding_unchanged = self.slot.drives_gen() == key.drives_gen
                && companion.drives().binding_revision() == key.binding_rev
                && companion.notices().drives_revision() == key.drives_revision;
            let switch_unchanged = companion.switch_generation() == expected_switch_gen;
            let valid = still_ours
                && !cancelled
                && state.fenced.is_none()
                && switch_unchanged
                && companion.connection_generation() == key.connection_gen
                && binding_unchanged
                && post_check.is_ok();
            let mut need_off_check = false;
            let final_outcome = match outcome {
                Ok(resolved) if valid => {
                    let row = post_check.as_ref().unwrap_or(expected_row);
                    let went_on =
                        row != expected_row || self.in_flight.went_on.load(Ordering::Acquire);
                    if !went_on {
                        state.cached = Some(CachedEntry {
                            key: key.clone(),
                            value: resolved.vm.clone(),
                            cached_at_ms: started_at_ms,
                        });
                    }
                    state.subjects.replace_thread(
                        key.connection_gen,
                        key.binding_rev,
                        key.environment_id.clone(),
                        key.thread_id.clone(),
                        row.freshness(),
                        row.from_archive,
                        resolved.subjects,
                        resolved.subjects_partial,
                    );
                    if went_on {
                        Err(Fault::Busy)
                    } else {
                        Ok(resolved.vm)
                    }
                }
                Ok(_) => {
                    if let Err(fault) = post_check {
                        Err(fault)
                    } else if let Some(reason) = state.fenced {
                        Err(Fault::Unavailable(reason))
                    } else if !switch_unchanged {
                        need_off_check = true;
                        Err(Fault::Busy)
                    } else if companion.connection_generation() != key.connection_gen {
                        Err(Fault::Unavailable(CompanionReason::NotConnected))
                    } else {
                        Err(Fault::Busy)
                    }
                }
                Err(fault) => Err(fault),
            };
            (final_outcome, need_off_check)
        };
        let final_outcome = if need_off_check {
            match companion
                .check_switched_on_before_deadline(
                    deadline,
                    Fault::Unavailable(CompanionReason::NotRunning),
                )
                .await
            {
                Err(fault) => Err(fault),
                Ok(_) => final_outcome,
            }
        } else {
            final_outcome
        };
        let _ = self.in_flight.done.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(final_outcome.clone());
                true
            } else {
                false
            }
        });
        // Disarm ONLY synchronously after slot cleanup and terminal notification.
        self.finished = true;
        final_outcome
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.in_flight.cancelled.store(true, Ordering::Release);
            let mut state = lock(&self.slot.state);
            if state
                .in_flight
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.in_flight))
            {
                state.in_flight = None;
            }
            let reason = state.fenced.unwrap_or(CompanionReason::NotConnected);
            drop(state);
            let _ = self.in_flight.done.send_if_modified(|slot| {
                if slot.is_none() {
                    *slot = Some(Err(Fault::Unavailable(reason)));
                    true
                } else {
                    false
                }
            });
        }
    }
}

/// Fence admission, clear cached neighbours and cancel in-flight work when
/// the companion run stops.
pub fn stopped(companion: &Companion) {
    companion.bump_switch_generation();
    companion.neighbours().fence_and_clear(CompanionReason::Off);
    companion.bump_connection_generation();
}

/// `companion.neighbours` (`secret`, main window only): files, pull requests,
/// notes and people linked to one local conversation, resolved in memory.
pub async fn neighbours(
    companion: &Companion,
    input: NeighboursInput,
) -> Result<CompanionNeighboursVm, Fault> {
    let result = neighbours_inner(companion, input).await;
    if let Err(fault) = &result {
        tracing::debug!(fault = fault.word(), "companion: neighbours refused");
    }
    result
}

struct CallContext<'a> {
    switch_gen: (u64, u64),
    gen_before: u64,
    drives_gen_before: u64,
    binding_rev_before: u64,
    drives_revision_before: u64,
    env: &'a str,
    thread_id: &'a str,
    expected_row: &'a RowSnapshot,
    deadline: tokio::time::Instant,
}

async fn neighbours_inner(
    companion: &Companion,
    input: NeighboursInput,
) -> Result<CompanionNeighboursVm, Fault> {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    companion.neighbours().prune_starts(companion.now_ms());
    let switch_gen = companion
        .check_switched_on_before_deadline(
            deadline,
            Fault::Unavailable(CompanionReason::NotRunning),
        )
        .await?;
    let env = check_id("environmentId", &input.environment_id)?;
    let thread_id = check_id("threadId", &input.thread_id)?;

    if let Some(reason) = companion.neighbours().fenced_reason() {
        return Err(Fault::Unavailable(reason));
    }
    if *companion.notices().connection().borrow() == Connection::Disconnected {
        return Err(Fault::Unavailable(CompanionReason::NotConnected));
    }
    if let Some(reason) = companion.index().reason() {
        return Err(Fault::Unavailable(reason));
    }

    let mut invalidated = companion.neighbours().subscribe_invalidated();
    let gen_before = companion.connection_generation();
    let drives_gen_before = companion.neighbours().drives_gen();
    let binding_rev_before = companion.drives().binding_revision();
    let drives_revision_before = companion.notices().drives_revision();

    let (is_live, listed_env, local) = companion.listing(|listing| {
        let is_live = listing.live();
        let listed_env = listing.environment().to_owned();
        let local = if is_live {
            companion.index().lookup_local_state(listing, thread_id)
        } else {
            None
        };
        (is_live, listed_env, local)
    });
    if !is_live {
        let reason = companion
            .neighbours()
            .fenced_reason()
            .or_else(|| companion.index().reason())
            .unwrap_or(CompanionReason::NotConnected);
        return Err(Fault::Unavailable(reason));
    }

    companion.only_here(Some(env))?;
    if listed_env.is_empty() || listed_env != env {
        return Err(Fault::OtherMachine);
    }
    if companion.environment().as_deref() != Some(env) {
        return Err(Fault::OtherMachine);
    }

    let Some((row, project, from_archive)) = local else {
        return Err(Fault::UnknownThread);
    };
    let expected_row = RowSnapshot::from_local(&row, project.as_ref(), from_archive);
    let ctx = CallContext {
        switch_gen,
        gen_before,
        drives_gen_before,
        binding_rev_before,
        drives_revision_before,
        env,
        thread_id,
        expected_row: &expected_row,
        deadline,
    };

    recheck_all_valid(companion, &ctx)?;

    let (drives_stamp, stamp_guard) =
        acquire_and_read_drives_stamp(companion, &ctx, &mut invalidated, false).await?;
    // Nothing of the conversation was read yet: it is read as it stands now.
    let expected_row = local_row_since(companion, thread_id, &expected_row)?;
    let ctx = CallContext {
        expected_row: &expected_row,
        ..ctx
    };

    let key = CacheKey {
        connection_gen: gen_before,
        drives_gen: drives_gen_before,
        binding_rev: binding_rev_before,
        drives_revision: drives_revision_before,
        environment_id: env.to_owned(),
        project_id: expected_row.project_id.clone(),
        thread_id: thread_id.to_owned(),
        updated_at_ms: expected_row.updated_at_ms,
        active: expected_row.active,
        finished_run_id: expected_row.finished_run_id.clone(),
        workspace_root: expected_row.workspace_root.clone(),
        archived: expected_row.archived,
        from_archive: expected_row.from_archive,
        drives_stamp,
    };
    let now_ms = companion.now_ms();

    let plan =
        match companion
            .neighbours()
            .acquire(companion, &key, ctx.switch_gen, now_ms, stamp_guard)
        {
            Ok(plan) => plan,
            Err(Fault::Busy) if companion.switch_generation() != ctx.switch_gen => {
                let _ = companion
                    .check_switched_on_before_deadline(
                        deadline,
                        Fault::Unavailable(CompanionReason::NotRunning),
                    )
                    .await?;
                return Err(Fault::Busy);
            }
            Err(fault) => return Err(fault),
        };

    match plan {
        Plan::Hit(vm) => {
            let gen_now = companion
                .check_switched_on_before_deadline(
                    deadline,
                    Fault::Unavailable(CompanionReason::NotRunning),
                )
                .await?;
            if gen_now != ctx.switch_gen {
                return Err(Fault::Busy);
            }
            recheck_all_valid(companion, &ctx)?;
            Ok(vm)
        }
        Plan::Wait(mut rx) => {
            let waited: Outcome = {
                let rx_peek = rx.clone();
                let sleep_deadline = tokio::time::sleep_until(deadline);
                tokio::pin!(sleep_deadline);
                loop {
                    let switch_changed = companion.switch_changed();
                    if companion.neighbours().fenced_reason() == Some(CompanionReason::Off) {
                        break Err(Fault::Unavailable(CompanionReason::Off));
                    }
                    if companion.switch_generation() != ctx.switch_gen {
                        let _ = companion
                            .check_switched_on_before_deadline(
                                deadline,
                                Fault::Unavailable(CompanionReason::NotRunning),
                            )
                            .await?;
                        break Err(Fault::Busy);
                    }
                    tokio::select! {
                        biased;
                        changed = invalidated.changed() => {
                            let done = rx_peek.borrow().clone();
                            if let Some(Err(fault)) = done {
                                break Err(fault);
                            }
                            if changed.is_err() {
                                break Err(invalidated_fault(companion, ctx.switch_gen, gen_before, env));
                            }
                            if let Err(fault) = recheck_all_valid(companion, &ctx) {
                                break Err(fault);
                            }
                        }
                        () = switch_changed => {
                            match companion
                                .check_switched_on_before_deadline(
                                    deadline,
                                    Fault::Unavailable(CompanionReason::NotRunning),
                                )
                                .await
                            {
                                Ok(gen_now) if gen_now == ctx.switch_gen => {}
                                Ok(_) => break Err(Fault::Busy),
                                Err(fault) => break Err(fault),
                            }
                        }
                        () = &mut sleep_deadline => {
                            break Err(Fault::Unavailable(CompanionReason::NotRunning));
                        }
                        res = async {
                            rx.wait_for(Option::is_some)
                                .await
                                .map(|guard| guard.as_ref().cloned())
                        } => {
                            break match res {
                                Ok(value) => value
                                    .unwrap_or(Err(Fault::Unavailable(CompanionReason::NotConnected))),
                                Err(_) => Err(invalidated_fault(companion, ctx.switch_gen, gen_before, env)),
                            };
                        }
                    }
                }
            };
            let vm = waited?;
            let gen_now = companion
                .check_switched_on_before_deadline(
                    deadline,
                    Fault::Unavailable(CompanionReason::NotRunning),
                )
                .await?;
            if gen_now != ctx.switch_gen {
                return Err(Fault::Busy);
            }
            recheck_all_valid(companion, &ctx)?;
            let (fresh_stamp, _) =
                acquire_and_read_drives_stamp(companion, &ctx, &mut invalidated, true).await?;
            if fresh_stamp != key.drives_stamp {
                return Err(Fault::Busy);
            }
            let gen_final = companion
                .check_switched_on_before_deadline(
                    deadline,
                    Fault::Unavailable(CompanionReason::NotRunning),
                )
                .await?;
            if gen_final != ctx.switch_gen {
                return Err(Fault::Busy);
            }
            recheck_all_valid(companion, &ctx)?;
            Ok(vm)
        }
        Plan::Lead(in_flight) => {
            let cancelled = Arc::clone(&in_flight.cancelled);
            let guard = InFlightGuard {
                slot: companion.neighbours(),
                in_flight,
                finished: false,
            };
            let outcome = fetch_and_resolve(
                companion,
                &ctx,
                &key.drives_stamp,
                &cancelled,
                &mut invalidated,
            )
            .await;
            guard
                .finish(
                    companion,
                    &key,
                    ctx.switch_gen,
                    deadline,
                    &expected_row,
                    now_ms,
                    outcome,
                )
                .await
        }
    }
}

async fn acquire_and_read_drives_stamp<'a>(
    companion: &'a Companion,
    ctx: &CallContext<'_>,
    invalidated: &mut watch::Receiver<u64>,
    verification_only: bool,
) -> Result<(String, Option<StampFlightGuard<'a>>), Fault> {
    let plan = match companion.neighbours().acquire_stamp(
        companion,
        ctx,
        companion.now_ms(),
        verification_only,
    ) {
        Ok(plan) => plan,
        Err(Fault::Busy) if companion.switch_generation() != ctx.switch_gen => {
            let _ = companion
                .check_switched_on_before_deadline(
                    ctx.deadline,
                    Fault::Unavailable(CompanionReason::NotRunning),
                )
                .await?;
            return Err(Fault::Busy);
        }
        Err(fault) => return Err(fault),
    };
    match plan {
        StampPlan::Wait(rx) => {
            let stamp = wait_for_stamp(companion, ctx, rx, invalidated).await?;
            Ok((stamp, None))
        }
        StampPlan::Lead(flight, permit) => {
            let guard = StampFlightGuard {
                slot: companion.neighbours(),
                flight: Arc::clone(&flight),
                finished: false,
            };
            match run_stamp_lead(companion, ctx, &flight, permit, invalidated).await {
                Ok(stamp) => {
                    if verification_only {
                        guard.finish_ok(stamp.clone());
                        recheck_all_valid(companion, ctx)?;
                        Ok((stamp, None))
                    } else if let Err(fault) = recheck_reading(companion, ctx) {
                        guard.finish_ok(stamp);
                        Err(fault)
                    } else {
                        Ok((stamp, Some(guard)))
                    }
                }
                Err(fault) => {
                    guard.finish_err(waiter_stamp_fault(&fault));
                    Err(fault)
                }
            }
        }
    }
}

async fn run_stamp_lead(
    companion: &Companion,
    ctx: &CallContext<'_>,
    flight: &Arc<StampFlight>,
    permit: OwnedSemaphorePermit,
    invalidated: &mut watch::Receiver<u64>,
) -> Result<String, Fault> {
    let drives = companion.drives();
    let flag = Arc::clone(&flight.cancelled);
    let handle = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let result = drives.neighbours_stamp(&flag);
        drop(_permit);
        result
    });
    let work = tokio::time::timeout_at(ctx.deadline, companion.until_off(handle));
    tokio::pin!(work);
    let res = loop {
        tokio::select! {
            biased;
            changed = invalidated.changed() => {
                if changed.is_err() {
                    flight.cancelled.store(true, Ordering::Release);
                    return Err(invalidated_fault(companion, ctx.switch_gen, ctx.gen_before, ctx.env));
                }
                if let Err(fault) = recheck_reading(companion, ctx) {
                    flight.cancelled.store(true, Ordering::Release);
                    return Err(fault);
                }
            }
            res = &mut work => break res,
        }
    };
    match res {
        Err(_) => {
            flight.cancelled.store(true, Ordering::Release);
            Err(Fault::Unavailable(CompanionReason::Disk))
        }
        Ok(Err(reason)) => {
            flight.cancelled.store(true, Ordering::Release);
            Err(Fault::Unavailable(reason))
        }
        Ok(Ok(Ok(Some(stamp)))) => Ok(stamp),
        Ok(Ok(Ok(None))) => {
            if flight.cancelled.load(Ordering::Acquire) {
                return Err(cancelled_fault(companion, ctx));
            }
            recheck_reading(companion, ctx)?;
            Err(Fault::Busy)
        }
        Ok(Ok(Err(_))) => {
            flight.cancelled.store(true, Ordering::Release);
            Err(Fault::Unavailable(CompanionReason::Disk))
        }
    }
}

async fn wait_for_stamp(
    companion: &Companion,
    ctx: &CallContext<'_>,
    mut rx: watch::Receiver<Option<Result<String, Fault>>>,
    invalidated: &mut watch::Receiver<u64>,
) -> Result<String, Fault> {
    let waited = {
        let rx_peek = rx.clone();
        let wait_fut = tokio::time::timeout_at(
            ctx.deadline,
            companion.until_off(async {
                rx.wait_for(Option::is_some)
                    .await
                    .map(|guard| guard.as_ref().cloned())
            }),
        );
        tokio::pin!(wait_fut);
        loop {
            tokio::select! {
                biased;
                changed = invalidated.changed() => {
                    let done = rx_peek.borrow().clone();
                    if let Some(Err(fault)) = done {
                        return match fault {
                            Fault::Busy => {
                                recheck_reading(companion, ctx)?;
                                Err(Fault::Busy)
                            }
                            other => Err(other),
                        };
                    }
                    if changed.is_err() {
                        return Err(invalidated_fault(companion, ctx.switch_gen, ctx.gen_before, ctx.env));
                    }
                    recheck_reading(companion, ctx)?;
                }
                res = &mut wait_fut => {
                    break match res {
                        Err(_) => Err(Fault::Unavailable(CompanionReason::Disk)),
                        Ok(Err(reason)) => Err(Fault::Unavailable(reason)),
                        Ok(Ok(Ok(value))) => value
                            .unwrap_or(Err(Fault::Unavailable(CompanionReason::NotConnected))),
                        Ok(Ok(Err(_))) => {
                            Err(invalidated_fault(companion, ctx.switch_gen, ctx.gen_before, ctx.env))
                        }
                    };
                }
            }
        }
    };
    match waited {
        Ok(stamp) => {
            recheck_reading(companion, ctx)?;
            Ok(stamp)
        }
        Err(Fault::Busy) => {
            recheck_reading(companion, ctx)?;
            Err(Fault::Busy)
        }
        Err(other) => Err(other),
    }
}

fn build_still_eligible(
    companion: &Companion,
    ctx: &CallContext<'_>,
    cancelled: Arc<AtomicBool>,
) -> Arc<dyn Fn() -> bool + Send + Sync> {
    let switch = Arc::clone(&companion.lent.switch);
    let local_switch_gen = Arc::clone(&companion.switch_gen);
    let drives = companion.drives();
    let neighbours_slot = Arc::clone(&companion.neighbours);
    let connection_gen = Arc::clone(&companion.connection_gen);
    let connection_rx = companion.notices.connection();
    let drives_rev_rx = companion.notices.subscribe_drives_revision();
    let index_slot = Arc::clone(&companion.index);
    let facts_slot = Arc::clone(&companion.facts);
    let listing_slot = Arc::clone(&companion.listing);
    let expected_switch_gen = ctx.switch_gen;
    let expected_gen = ctx.gen_before;
    let expected_drives_gen = ctx.drives_gen_before;
    let expected_binding_rev = ctx.binding_rev_before;
    let expected_drives_rev = ctx.drives_revision_before;
    let expected_env = ctx.env.to_owned();
    let expected_thread_id = ctx.thread_id.to_owned();
    let expected_row = ctx.expected_row.clone();

    Arc::new(move || {
        if cancelled.load(Ordering::Acquire) {
            return false;
        }
        if (local_switch_gen.load(Ordering::SeqCst), switch.generation()) != expected_switch_gen {
            return false;
        }
        if neighbours_slot.is_fenced() {
            return false;
        }
        if *connection_rx.borrow() == Connection::Disconnected {
            return false;
        }
        if index_slot.reason().is_some() {
            return false;
        }
        if connection_gen.load(Ordering::SeqCst) != expected_gen {
            return false;
        }
        if neighbours_slot.drives_gen() != expected_drives_gen {
            return false;
        }
        if drives.binding_revision() != expected_binding_rev {
            return false;
        }
        if *drives_rev_rx.borrow() != expected_drives_rev {
            return false;
        }
        let env_ok = lock(facts_slot.as_ref())
            .as_ref()
            .is_some_and(|facts| facts.environment_id == expected_env);
        if !env_ok {
            return false;
        }
        let listing = lock(listing_slot.as_ref());
        if !listing.live() || listing.environment() != expected_env {
            return false;
        }
        index_slot
            .lookup_local_state(&listing, &expected_thread_id)
            .is_some_and(|(row, project, from_archive)| {
                let now = RowSnapshot::from_local(&row, project.as_ref(), from_archive);
                now == expected_row || expected_row.went_on(&now)
            })
    })
}

async fn fetch_and_resolve(
    companion: &Companion,
    ctx: &CallContext<'_>,
    drives_stamp: &str,
    cancelled: &Arc<AtomicBool>,
    invalidated: &mut watch::Receiver<u64>,
) -> Result<ResolvedNeighbours, Fault> {
    if cancelled.load(Ordering::Acquire) {
        return Err(cancelled_fault(companion, ctx));
    }
    let remaining = ctx
        .deadline
        .saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        cancelled.store(true, Ordering::Release);
        return Err(Fault::Unavailable(CompanionReason::NotRunning));
    }
    let still_eligible = build_still_eligible(companion, ctx, Arc::clone(cancelled));

    let facts = {
        let Some(server) = companion.lent.server.as_ref() else {
            return Err(Fault::Unavailable(CompanionReason::Unavailable));
        };
        let rpc = server.neighbour_facts(
            ctx.env,
            ctx.thread_id,
            &ctx.expected_row.project_id,
            remaining,
            still_eligible,
        );
        let fetch = tokio::time::timeout_at(ctx.deadline, companion.until_off(rpc));
        tokio::pin!(fetch);
        loop {
            tokio::select! {
                biased;
                changed = invalidated.changed() => {
                    if changed.is_err() || cancelled.load(Ordering::Acquire) {
                        cancelled.store(true, Ordering::Release);
                        return Err(cancelled_fault(companion, ctx));
                    }
                    if let Err(fault) = recheck_reading(companion, ctx) {
                        cancelled.store(true, Ordering::Release);
                        return Err(fault);
                    }
                }
                outcome = &mut fetch => {
                    break match outcome {
                        Ok(Ok(Ok(facts))) => facts,
                        Ok(Ok(Err(err))) => {
                            let fault = companion.fault(err);
                            let precedence = if cancelled.load(Ordering::Acquire) {
                                Err(cancelled_fault(companion, ctx))
                            } else {
                                recheck_reading(companion, ctx)
                            };
                            let refusal = authoritative_refusal(&fault);
                            let final_fault = match precedence {
                                Err(prec) => prec,
                                Ok(()) => fault,
                            };
                            if let Some(reason) = refusal {
                                companion
                                    .neighbours()
                                    .fence_and_clear_for_generation_with_outcome(
                                        companion,
                                        ctx.gen_before,
                                        reason,
                                        Some((cancelled, final_fault.clone())),
                                    );
                            }
                            return Err(final_fault);
                        }
                        Ok(Err(reason)) => {
                            let fault = Fault::Unavailable(reason);
                            let precedence = if cancelled.load(Ordering::Acquire) {
                                Err(cancelled_fault(companion, ctx))
                            } else {
                                recheck_reading(companion, ctx)
                            };
                            let final_fault = match precedence {
                                Err(prec) => prec,
                                Ok(()) => fault,
                            };
                            if reason == CompanionReason::Off {
                                companion
                                    .neighbours()
                                    .clear_cached_for_generation(companion, ctx.gen_before);
                            }
                            return Err(final_fault);
                        }
                        Err(_) => {
                            cancelled.store(true, Ordering::Release);
                            return Err(Fault::Unavailable(CompanionReason::NotRunning));
                        }
                    };
                }
            }
        }
    };

    if cancelled.load(Ordering::Acquire) {
        return Err(cancelled_fault(companion, ctx));
    }
    recheck_reading(companion, ctx)?;

    let (mut query, pulls, mut partial) = evaluate_facts(
        companion,
        &facts,
        ctx.expected_row.workspace_root.as_deref(),
    );
    let (validated_subjects, candidates_truncated) =
        validate_explicit_subjects(companion, &facts.explicit_subjects);
    query.subjects = validated_subjects.clone();

    let reply = {
        let drives = companion.drives();
        let expected_stamp = drives_stamp.to_owned();
        let cancel_flag = Arc::clone(cancelled);
        let handle = tokio::task::spawn_blocking(move || {
            drives.resolve_neighbours(&query, &expected_stamp, &cancel_flag)
        });
        let work = tokio::time::timeout_at(ctx.deadline, companion.until_off(handle));
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                changed = invalidated.changed() => {
                    if changed.is_err() || cancelled.load(Ordering::Acquire) {
                        cancelled.store(true, Ordering::Release);
                        return Err(cancelled_fault(companion, ctx));
                    }
                    if let Err(fault) = recheck_reading(companion, ctx) {
                        cancelled.store(true, Ordering::Release);
                        return Err(fault);
                    }
                }
                res = &mut work => {
                    break match res {
                        Err(_) => {
                            cancelled.store(true, Ordering::Release);
                            return Err(Fault::Unavailable(CompanionReason::Disk));
                        }
                        Ok(Err(reason)) => {
                            cancelled.store(true, Ordering::Release);
                            return Err(Fault::Unavailable(reason));
                        }
                        Ok(Ok(Ok(reply))) => reply,
                        Ok(Ok(Err(_))) => {
                            cancelled.store(true, Ordering::Release);
                            return Err(Fault::Unavailable(CompanionReason::Disk));
                        }
                    };
                }
            }
        }
    };

    if cancelled.load(Ordering::Acquire) {
        return Err(cancelled_fault(companion, ctx));
    }
    recheck_reading(companion, ctx)?;
    if reply.stale || reply.stamp_after != drives_stamp {
        return Err(Fault::Busy);
    }

    let (bound_subjects, bound_partial) =
        bind_explicit_subjects(companion, &validated_subjects, &reply, drives_stamp);
    let subjects_partial = facts.subjects_partial || candidates_truncated || bound_partial;

    partial = partial || reply.partial;
    let mut vm = assemble_vm(companion, reply, pulls, partial);
    enforce_encoded_ceiling(&mut vm);
    Ok(ResolvedNeighbours {
        vm,
        subjects: bound_subjects,
        subjects_partial,
    })
}

fn check_id<'a>(field: &'static str, value: &'a str) -> Result<&'a str, Fault> {
    if value.trim().is_empty() || value.len() > THREAD_ID_MAX || value.chars().any(char::is_control)
    {
        return Err(Fault::Invalid {
            field,
            detail: "must be a non-empty identifier".to_owned(),
        });
    }
    Ok(value)
}

fn recheck_still_valid(
    companion: &Companion,
    expected_switch_gen: (u64, u64),
    gen_before: u64,
    env: &str,
) -> Result<(), Fault> {
    if !companion.has_server() {
        return Err(Fault::Unavailable(CompanionReason::Unavailable));
    }
    if let Some(reason) = companion.neighbours().fenced_reason() {
        return Err(Fault::Unavailable(reason));
    }
    if companion.switch_generation() != expected_switch_gen {
        return Err(Fault::Unavailable(CompanionReason::Off));
    }
    if *companion.notices().connection().borrow() == Connection::Disconnected {
        return Err(Fault::Unavailable(CompanionReason::NotConnected));
    }
    if let Some(reason) = companion.index().reason() {
        return Err(Fault::Unavailable(reason));
    }
    if companion.connection_generation() != gen_before {
        return Err(Fault::Unavailable(CompanionReason::NotConnected));
    }
    let listed =
        companion.listing(|listing| listing.live().then(|| listing.environment().to_owned()));
    match listed {
        None => {
            let reason = companion
                .neighbours()
                .fenced_reason()
                .or_else(|| companion.index().reason())
                .unwrap_or(CompanionReason::NotConnected);
            return Err(Fault::Unavailable(reason));
        }
        Some(listed_env) if listed_env.is_empty() || listed_env != env => {
            return Err(Fault::OtherMachine);
        }
        Some(_) => {}
    }
    if companion.environment().as_deref() != Some(env) {
        return Err(Fault::OtherMachine);
    }
    Ok(())
}

fn recheck_drives_binding(
    companion: &Companion,
    drives_gen_before: u64,
    binding_rev_before: u64,
    drives_revision_before: u64,
) -> Result<(), Fault> {
    if companion.neighbours().drives_gen() != drives_gen_before
        || companion.drives().binding_revision() != binding_rev_before
        || companion.notices().drives_revision() != drives_revision_before
    {
        return Err(Fault::Busy);
    }
    Ok(())
}

fn recheck_all_valid(companion: &Companion, ctx: &CallContext<'_>) -> Result<(), Fault> {
    recheck_still_valid(companion, ctx.switch_gen, ctx.gen_before, ctx.env)?;
    ensure_local_row_unchanged(companion, ctx.thread_id, ctx.expected_row)?;
    recheck_drives_binding(
        companion,
        ctx.drives_gen_before,
        ctx.binding_rev_before,
        ctx.drives_revision_before,
    )?;
    Ok(())
}

fn invalidated_fault(
    companion: &Companion,
    expected_switch_gen: (u64, u64),
    gen_before: u64,
    env: &str,
) -> Fault {
    recheck_still_valid(companion, expected_switch_gen, gen_before, env)
        .err()
        .unwrap_or(Fault::Unavailable(CompanionReason::NotConnected))
}

fn cancelled_fault(companion: &Companion, ctx: &CallContext<'_>) -> Fault {
    if let Err(fault) = recheck_still_valid(companion, ctx.switch_gen, ctx.gen_before, ctx.env) {
        return fault;
    }
    if let Err(fault) = ensure_local_row_unchanged(companion, ctx.thread_id, ctx.expected_row) {
        return fault;
    }
    Fault::Busy
}

/// [`recheck_all_valid`] for a reading under way: its conversation may have gone
/// on, which [`InFlightGuard::finish`] sees to.
fn recheck_reading(companion: &Companion, ctx: &CallContext<'_>) -> Result<(), Fault> {
    recheck_still_valid(companion, ctx.switch_gen, ctx.gen_before, ctx.env)?;
    let _ = local_row_since(companion, ctx.thread_id, ctx.expected_row)?;
    recheck_drives_binding(
        companion,
        ctx.drives_gen_before,
        ctx.binding_rev_before,
        ctx.drives_revision_before,
    )
}

fn ensure_local_row_unchanged(
    companion: &Companion,
    thread_id: &str,
    expected: &RowSnapshot,
) -> Result<(), Fault> {
    match local_row_since(companion, thread_id, expected)? {
        now if now == *expected => Ok(()),
        _ => Err(Fault::Busy),
    }
}

/// The conversation's row now, where it is as `expected` or only went on since.
fn local_row_since(
    companion: &Companion,
    thread_id: &str,
    expected: &RowSnapshot,
) -> Result<RowSnapshot, Fault> {
    let current = companion.listing(|listing| {
        if !listing.live() {
            return Err(());
        }
        Ok(companion
            .index()
            .lookup_local_state(listing, thread_id)
            .map(|(row, project, from_archive)| {
                RowSnapshot::from_local(&row, project.as_ref(), from_archive)
            }))
    });
    match current {
        Err(()) => {
            let reason = companion
                .neighbours()
                .fenced_reason()
                .or_else(|| companion.index().reason())
                .unwrap_or(CompanionReason::NotConnected);
            Err(Fault::Unavailable(reason))
        }
        Ok(None) => Err(Fault::UnknownThread),
        Ok(Some(actual)) if actual != *expected && !expected.went_on(&actual) => Err(Fault::Busy),
        Ok(Some(actual)) => Ok(actual),
    }
}

/// Validate bounded canonical explicit node subjects from
/// `facts.explicit_subjects` BEFORE drive verification and BEFORE applying the
/// cap on valid subjects (Story 3.4): deduplicates newest-first up to
/// [`ABOUT_SUBJECTS_READ`] so nonexistent references never displace valid
/// older matches from the [`MAX_SUBJECTS_PER_THREAD`] stored slots.
fn validate_explicit_subjects(
    companion: &Companion,
    explicit_subjects: &[AboutSubjectLink],
) -> (Vec<AboutSubjectLink>, bool) {
    let mut out = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut truncated = false;
    for subject in explicit_subjects {
        if subject.uri.len() > ABOUT_SUBJECT_MAX_BYTES
            || is_forbidden_subject_escape(&subject.uri)
            || !is_valid_subject_node_id(&subject.node_id)
        {
            continue;
        }
        let Ok(Link::Resource(Resource::Node { domain, node })) =
            keeper_link_api::parse(&subject.uri)
        else {
            continue;
        };
        if domain != subject.domain
            || node != subject.node_id
            || keeper_link_api::node_link(&domain, &node) != subject.uri
        {
            continue;
        }
        if !about_subject_is_unredacted(subject, companion.lent.redactor.as_ref()) {
            continue;
        }
        let key = (domain.clone(), node.clone());
        if !seen.insert(key) {
            continue;
        }
        if out.len() >= ABOUT_SUBJECTS_READ {
            truncated = true;
            continue;
        }
        out.push(AboutSubjectLink {
            domain,
            node_id: node,
            uri: subject.uri.clone(),
        });
    }
    (out, truncated)
}

/// Bind each verified explicit subject from `reply.subjects` to its EXACT
/// uniquely held server (never borrowing another domain's server, never storing
/// a wildcard, and never retaining absent/unverified targets), applying the
/// [`MAX_SUBJECTS_PER_THREAD`] cap ONLY after verification (Story 3.4): the
/// newest stay, and the last of a list that long, which is what the first message
/// names. Also whether one of them could not be decided, or was cut: a
/// conversation that names none is known whole, whatever of the drives could not
/// be read.
fn bind_explicit_subjects(
    companion: &Companion,
    validated: &[AboutSubjectLink],
    reply: &NeighbourDriveReply,
    drives_stamp: &str,
) -> (Vec<SubjectNodeKey>, bool) {
    if drives_stamp == "unbound" || validated.is_empty() {
        return (Vec::new(), !validated.is_empty());
    }

    let mut bound = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut partial = reply.subjects.len() != validated.len();

    for (at, (subject, outcome)) in validated.iter().zip(reply.subjects.iter()).enumerate() {
        match outcome {
            ResolvedNeighbourSubject::Verified(target) => {
                if target.domain != subject.domain
                    || target.node_id != subject.node_id
                    || !valid_resolved_identity(
                        companion,
                        &target.server,
                        &target.domain,
                        &target.node_id,
                    )
                {
                    partial = true;
                    continue;
                }
                let dedup = (
                    target.server.clone(),
                    target.domain.clone(),
                    target.node_id.clone(),
                );
                if !seen.insert(dedup) {
                    continue;
                }
                if bound.len() >= MAX_SUBJECTS_PER_THREAD {
                    partial = true;
                    if at + 1 < validated.len() {
                        continue;
                    }
                    bound.pop();
                }
                bound.push(SubjectNodeKey {
                    server: target.server.clone(),
                    domain: target.domain.clone(),
                    node_id: target.node_id.clone(),
                });
            }
            ResolvedNeighbourSubject::Absent => {}
            ResolvedNeighbourSubject::Ambiguous => {
                partial = true;
            }
        }
    }
    (bound, partial)
}

/// Apply all companion-side security and redaction policies to raw provider
/// evidence, returning the validated drive query, validated PRs and `partial`.
fn evaluate_facts(
    companion: &Companion,
    facts: &NeighbourFacts,
    workspace_root: Option<&str>,
) -> (NeighbourDriveQuery, Vec<NeighbourPullVm>, bool) {
    let mut partial = facts.partial;

    // 1. Files: match the single allowed base root (explicit worktree if used,
    //    otherwise project workspace root). Invalid explicit worktrees suppress
    //    file matching with `partial = true` and NEVER fall back to workspace.
    let expected_base = match &facts.worktree {
        WorktreeBase::Invalid => {
            partial = true;
            None
        }
        WorktreeBase::Explicit(root) => {
            if !valid_base(root) {
                partial = true;
                None
            } else if is_redacted(companion, root) {
                None
            } else {
                Some(root.as_str())
            }
        }
        WorktreeBase::Absent => workspace_root
            .filter(|base| !base.is_empty() && valid_base(base) && !is_redacted(companion, base)),
    };

    let mut files = Vec::new();
    let mut seen_files: HashSet<NeighbourFileRequest> = HashSet::new();
    if let Some(base) = expected_base {
        let base_path = Path::new(base);
        for file in &facts.checkpoint_files {
            if is_redacted(companion, &file.scope_cwd) {
                continue;
            }
            if file.scope_cwd != base {
                continue;
            }
            if file.path.len() > MAX_OPERAND_BYTES {
                partial = true;
                continue;
            }
            if !valid_rel_path(&file.path, &mut partial) {
                continue;
            }
            if keeper_paths::lexical_join(base_path, &file.path).is_err() {
                continue;
            }
            if is_redacted(companion, &file.path) {
                continue;
            }
            let req = NeighbourFileRequest {
                base: base.to_owned(),
                relative_path: file.path.clone(),
            };
            if seen_files.insert(req.clone()) {
                if files.len() >= MAX_FILE_CANDIDATES {
                    partial = true;
                } else {
                    files.push(req);
                }
            }
        }
    }

    // 2. Notes and people: parse once with `keeper_link_api::parse`, accepting
    //    only `Link::Resource(Node | Path)`, rejecting encoded separators,
    //    double escapes, controls and any redacted raw or decoded identifier.
    //    Unsupported/malformed encodings on candidate `keeper://d/…` tokens
    //    mark `partial = true`.
    let mut notes = Vec::new();
    let mut seen_notes: HashSet<NeighbourNoteRequest> = HashSet::new();
    for token in &facts.note_tokens {
        let raw = token.token.as_str();
        if raw.is_empty() {
            continue;
        }
        if raw.len() > MAX_OPERAND_BYTES {
            partial = true;
            continue;
        }
        if is_redacted(companion, raw) {
            continue;
        }
        if raw.chars().any(char::is_control) || raw.contains('\\') {
            continue;
        }
        let candidate_resource = is_keeper_d_candidate(raw);
        if has_forbidden_link_escape(raw) {
            if candidate_resource {
                partial = true;
            }
            continue;
        }
        let resource = match keeper_link_api::parse(raw) {
            Ok(Link::Resource(resource)) => resource,
            Err(LinkError::Escape | LinkError::Utf8 | LinkError::Byte) if candidate_resource => {
                partial = true;
                continue;
            }
            _ => continue,
        };
        let req = match resource {
            Resource::Node { domain, node } => {
                if node.is_empty()
                    || node.chars().any(char::is_control)
                    || node.contains('\\')
                    || is_redacted(companion, &domain)
                    || is_redacted(companion, &node)
                {
                    continue;
                }
                NeighbourNoteRequest {
                    domain,
                    target: NeighbourNoteTarget::Node { node_id: node },
                }
            }
            Resource::Path { domain, path } => {
                if path.len() > MAX_OPERAND_BYTES {
                    partial = true;
                    continue;
                }
                if !valid_rel_path(&path, &mut partial) {
                    continue;
                }
                if is_redacted(companion, &domain) || is_redacted(companion, &path) {
                    continue;
                }
                NeighbourNoteRequest {
                    domain,
                    target: NeighbourNoteTarget::Path { path },
                }
            }
        };
        if seen_notes.insert(req.clone()) {
            if notes.len() >= MAX_NOTE_CANDIDATES {
                partial = true;
            } else {
                notes.push(req);
            }
        }
    }

    // 3. Pull requests: strict GitHub.com allowlist with canonical URL byte equality.
    let mut pulls = Vec::new();
    let mut seen_pulls: HashSet<(String, u64)> = HashSet::new();
    for pull in &facts.pulls {
        if pull
            .host
            .as_deref()
            .is_some_and(|host| !host.eq_ignore_ascii_case("github.com"))
        {
            continue;
        }
        if pull.number == 0 || pull.number > MAX_JS_SAFE_INT {
            continue;
        }
        if !valid_github_repository(&pull.repository) {
            continue;
        }
        if pull.url.len() > MAX_OPERAND_BYTES {
            partial = true;
            continue;
        }
        let canonical = format!(
            "https://github.com/{}/pull/{}",
            pull.repository, pull.number
        );
        if pull.url != canonical {
            continue;
        }
        if is_redacted(companion, &pull.repository) || is_redacted(companion, &pull.url) {
            continue;
        }
        if !seen_pulls.insert((pull.repository.to_ascii_lowercase(), pull.number)) {
            continue;
        }
        if pulls.len() >= MAX_PULLS {
            partial = true;
            continue;
        }
        pulls.push(NeighbourPullVm {
            repository: pull.repository.clone(),
            number: pull.number,
        });
    }

    (
        NeighbourDriveQuery {
            files,
            notes,
            subjects: Vec::new(),
        },
        pulls,
        partial,
    )
}

fn assemble_vm(
    companion: &Companion,
    reply: NeighbourDriveReply,
    pulls: Vec<NeighbourPullVm>,
    mut partial: bool,
) -> CompanionNeighboursVm {
    let mut nodes = Vec::new();
    let mut seen_changed: HashSet<(String, String, String)> = HashSet::new();

    let mut changed_count = 0usize;
    for resolved in reply.files.into_iter().flatten() {
        if !valid_resolved_identity(
            companion,
            &resolved.server,
            &resolved.domain,
            &resolved.node_id,
        ) {
            continue;
        }
        let dedup = (
            resolved.server.clone(),
            resolved.domain.clone(),
            resolved.node_id.clone(),
        );
        if seen_changed.contains(&dedup) {
            continue;
        }
        if changed_count >= MAX_CHANGED_NODES {
            partial = true;
            continue;
        }
        seen_changed.insert(dedup);
        changed_count += 1;
        let title = clean_title(companion, &resolved.title, &mut partial);
        nodes.push(NeighbourNodeVm {
            server: resolved.server,
            domain: resolved.domain,
            node_id: resolved.node_id,
            title,
            kind: NeighbourNodeKind::Changed,
        });
    }

    let mut seen_named: HashSet<(String, String, String)> = HashSet::new();
    let mut note_person_count = 0usize;
    for resolved in reply.notes.into_iter().flatten() {
        if !valid_resolved_identity(
            companion,
            &resolved.server,
            &resolved.domain,
            &resolved.node_id,
        ) {
            continue;
        }
        let kind = match resolved.kind {
            ResolvedNeighbourKind::Person => NeighbourNodeKind::Person,
            ResolvedNeighbourKind::Note | ResolvedNeighbourKind::Changed => NeighbourNodeKind::Note,
        };
        let dedup = (
            resolved.server.clone(),
            resolved.domain.clone(),
            resolved.node_id.clone(),
        );
        if seen_named.contains(&dedup) {
            continue;
        }
        if note_person_count >= MAX_NOTE_PERSON_NODES {
            partial = true;
            continue;
        }
        seen_named.insert(dedup);
        note_person_count += 1;
        let title = clean_title(companion, &resolved.title, &mut partial);
        nodes.push(NeighbourNodeVm {
            server: resolved.server,
            domain: resolved.domain,
            node_id: resolved.node_id,
            title,
            kind,
        });
    }

    CompanionNeighboursVm {
        nodes,
        pulls,
        partial,
    }
}

fn valid_resolved_identity(
    companion: &Companion,
    server: &str,
    domain: &str,
    node_id: &str,
) -> bool {
    !server.is_empty()
        && !domain.is_empty()
        && !node_id.is_empty()
        && !server.chars().any(char::is_control)
        && !domain.chars().any(char::is_control)
        && !node_id.chars().any(char::is_control)
        && !is_redacted(companion, server)
        && !is_redacted(companion, domain)
        && !is_redacted(companion, node_id)
}

fn valid_base(base: &str) -> bool {
    if base.is_empty()
        || base.len() > MAX_OPERAND_BYTES
        || base.chars().any(char::is_control)
        || base.contains('\\')
        || base.contains("//")
        || has_encoded_traversal(base)
    {
        return false;
    }
    let rest = if let Some(rest) = base.strip_prefix('/') {
        rest
    } else if has_windows_drive_prefix(base) && base.as_bytes().get(2) == Some(&b'/') {
        &base[3..]
    } else {
        return false;
    };
    if !rest.is_empty()
        && (rest.ends_with('/')
            || rest
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == ".."))
    {
        return false;
    }
    let path = Path::new(base);
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
}

fn valid_rel_path(path: &str, partial: &mut bool) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || has_windows_drive_prefix(path)
        || path.chars().any(char::is_control)
        || has_encoded_traversal(path)
    {
        return false;
    }
    let Ok(segments) = keeper_paths::plain_segments(path) else {
        return false;
    };
    if segments.is_empty() {
        return false;
    }
    if segments.len() > MAX_PATH_SEGMENTS {
        *partial = true;
        return false;
    }
    true
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_keeper_d_candidate(raw: &str) -> bool {
    const PREFIX: &[u8] = b"keeper://d/";
    raw.len() > PREFIX.len()
        && raw
            .as_bytes()
            .get(..PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
}

fn has_encoded_traversal(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'%' {
            let hi = bytes[i + 1].to_ascii_lowercase();
            let lo = bytes[i + 2].to_ascii_lowercase();
            if matches!(
                (hi, lo),
                (b'2', b'e') | (b'2', b'f') | (b'5', b'c') | (b'0', b'0')
            ) {
                return true;
            }
        }
    }
    false
}

fn has_forbidden_link_escape(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'%' {
            let hi = bytes[i + 1].to_ascii_lowercase();
            let lo = bytes[i + 2].to_ascii_lowercase();
            if matches!(
                (hi, lo),
                (b'2', b'f') | (b'5', b'c') | (b'2', b'e') | (b'2', b'5') | (b'0', b'0')
            ) {
                return true;
            }
        }
    }
    false
}

fn valid_github_repository(repository: &str) -> bool {
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    if name.contains('/') {
        return false;
    }
    valid_github_owner(owner) && valid_github_repo_name(name)
}

fn valid_github_owner(owner: &str) -> bool {
    if owner.is_empty() || owner.len() > 39 {
        return false;
    }
    let bytes = owner.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn valid_github_repo_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 || name.bytes().all(|b| b == b'.') {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_redacted(companion: &Companion, value: &str) -> bool {
    let redacted = companion.redact(value);
    redacted.count > 0 || redacted.text != value
}

fn clean_title(companion: &Companion, raw: &str, partial: &mut bool) -> String {
    let normalized = render::normal(raw);
    let cleaned = companion.clean(&normalized);
    let plain = render::plain(&cleaned);
    if plain.chars().count() <= MAX_TITLE_CHARS {
        return plain;
    }
    *partial = true;
    let cut: String = plain.chars().take(MAX_TITLE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

fn enforce_encoded_ceiling(vm: &mut CompanionNeighboursVm) {
    let fits = |vm: &CompanionNeighboursVm| matches!(serde_json::to_vec(vm), Ok(bytes) if bytes.len() <= MAX_ENCODED_BYTES);
    if fits(vm) {
        return;
    }
    vm.partial = true;
    while !fits(vm) {
        if !vm.nodes.is_empty() {
            vm.nodes.pop();
        } else if !vm.pulls.is_empty() {
            vm.pulls.pop();
        } else {
            break;
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use keeper_companion_api::{
        CompanionReason, NeighbourNodeKind, NeighbourPullVm, NeighboursInput, Shelf, ThreadsInput,
    };
    use keeper_ports::companion::{
        Change, CompanionError, DriveError, DriveFacts, Drives, FinishedRun, GrantState,
        NeighbourCheckpointFile, NeighbourDriveQuery, NeighbourDriveReply, NeighbourFacts,
        NeighbourFileRequest, NeighbourNoteRequest, NeighbourNoteTarget, NeighbourNoteToken,
        NeighbourPull, ProjectRecord, ResolvedNeighbourKind, ResolvedNeighbourNode, SessionFile,
        Snapshot, ThreadRecord, WatchEvent, WorktreeBase,
    };
    use keeper_testkit::companion::{
        FakeClock, FakeCompanionServer, FakeSwitch, MemoryHistory, Script, ENVIRONMENT,
        HOLDS_UNTIL_MS,
    };

    use super::*;
    use crate::bench::{settle, soon, Bench, Planted};
    use crate::{connect, index, status, Lent};

    fn project(id: &str, workspace_root: Option<&str>) -> ProjectRecord {
        ProjectRecord {
            id: id.to_owned(),
            title: format!("Project {id}"),
            workspace_root: workspace_root.map(str::to_owned),
            pinned_at_ms: None,
            archived: false,
        }
    }

    fn thread(id: &str, project_id: &str, updated_at_ms: u64) -> ThreadRecord {
        ThreadRecord {
            id: id.to_owned(),
            project_id: project_id.to_owned(),
            title: format!("Thread {id}"),
            updated_at_ms,
            ..ThreadRecord::default()
        }
    }

    fn resolved(node_id: &str, title: &str, kind: ResolvedNeighbourKind) -> ResolvedNeighbourNode {
        ResolvedNeighbourNode {
            server: "https://hq.example".to_owned(),
            domain: "work".to_owned(),
            node_id: node_id.to_owned(),
            title: title.to_owned(),
            kind,
        }
    }

    fn input(env: &str, tid: &str) -> NeighboursInput {
        NeighboursInput {
            environment_id: env.to_owned(),
            thread_id: tid.to_owned(),
        }
    }

    async fn ready_bench(script: Script, secrets: Vec<&str>) -> Bench {
        let planted: Vec<String> = secrets.into_iter().map(str::to_owned).collect();
        let bench = Bench::redacting(script, Arc::new(Planted(planted)));
        bench.clock.set(100_000);
        bench.companion.probe().await.expect("probe");
        let snapshot = {
            let mut snap = Snapshot {
                environment_id: ENVIRONMENT.to_owned(),
                sequence: 1,
                ..Snapshot::default()
            };
            bench.fake.script(|s| {
                snap.projects = s.projects.clone();
                snap.threads = s.threads.clone();
                snap.older_settled = u32::try_from(s.older_settled.len()).unwrap_or(0);
            });
            snap
        };
        bench.companion.listing(|listing| {
            listing.replace(snapshot, 100_000);
            listing.set_live(true, 100_000);
        });
        bench
    }

    /// Pre-transport gates: foreign env, unknown thread, subagent, removed row,
    /// stale archive, switched-off, disconnected and invalid inputs cause ZERO
    /// calls to `server.neighbour_facts`.
    #[tokio::test]
    async fn pre_transport_gates_make_zero_server_calls() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t1", "p1", 10),
            ThreadRecord {
                subagent_of: Some("t1".to_owned()),
                ..thread("sub1", "p1", 11)
            },
        ];
        script.older_settled = vec![ThreadRecord {
            settled: true,
            settled_at_ms: Some(5),
            ..thread("old1", "p1", 5)
        }];
        script.archived = vec![ThreadRecord {
            archived_at_ms: Some(4),
            ..thread("arch1", "p1", 4)
        }];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("sub1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("old1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("arch1".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;

        // Invalid inputs
        for bad in [
            input("", "t1"),
            input("   ", "t1"),
            input("env\n1", "t1"),
            input(&"e".repeat(THREAD_ID_MAX + 1), "t1"),
            input(ENVIRONMENT, ""),
            input(ENVIRONMENT, "t\x001"),
            input(ENVIRONMENT, &"t".repeat(THREAD_ID_MAX + 1)),
        ] {
            assert!(
                matches!(
                    neighbours(&bench.companion, bad).await,
                    Err(Fault::Invalid { .. })
                ),
                "invalid input must be refused"
            );
        }

        // Foreign environment (even with matching local thread id!)
        assert_eq!(
            neighbours(&bench.companion, input("env-foreign", "t1")).await,
            Err(Fault::OtherMachine)
        );

        // Unknown thread
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "no-such")).await,
            Err(Fault::UnknownThread)
        );

        // Subagent row
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "sub1")).await,
            Err(Fault::UnknownThread)
        );

        // Dual environment check: listing matches, but `companion.environment()` is
        // None (unprobed) or points to another environment -> refused before transport.
        let unprobed = Bench::redacting(Script::connected(), Arc::new(Planted(Vec::new())));
        unprobed.companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 10)],
                    ..Snapshot::default()
                },
                100_000,
            );
            l.set_live(true, 100_000);
        });
        assert_eq!(
            neighbours(&unprobed.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::OtherMachine),
            "unprobed environment must be refused before transport"
        );
        assert!(unprobed.fake.neighbour_calls().is_empty());

        // Start follower to verify live removal (`RowGone` on older settled row)
        // and stale archive (`archive.behind == true`).
        let running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        // Read older settled page, then mark `old1` gone via Change::RowGone.
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Settled,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("settled page");
        bench.fake.script(|s| {
            s.older_settled.clear();
            s.archived.clear();
        });
        let rev = bench.companion.notices().revision();
        bench.fake.send(Change::RowGone("old1".to_owned()));
        soon(bench.companion.notices().passes(rev)).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "old1")).await,
            Err(Fault::UnknownThread),
            "removed older row must be rejected"
        );

        // Load archive, then force an archive read failure so archive becomes behind.
        bench.fake.script(|s| {
            s.archived = vec![ThreadRecord {
                archived_at_ms: Some(4),
                ..thread("arch1", "p1", 4)
            }];
        });
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Archived,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("archive loaded");
        bench
            .fake
            .fail_next("archived", CompanionError::Unreachable);
        let rev = bench.companion.notices().revision();
        bench.fake.send(Change::RowGone("t1".to_owned()));
        soon(bench.companion.notices().passes(rev)).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "arch1")).await,
            Err(Fault::UnknownThread),
            "stale archive must be rejected"
        );

        // Switched off
        bench.switch.turn(false);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        bench.switch.turn(true);
        bench.companion.stop(running).await;

        // Stopped (fenced with Off until next start)
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::Off))
        );

        assert!(
            bench.fake.neighbour_calls().is_empty(),
            "zero neighbour_facts calls allowed across all pre-transport rejections"
        );
    }

    /// Older settled rows (not in `gone`) and current archived rows (even when
    /// in `gone` after `Change::RowGone` -> archive refresh!) resolve cleanly
    /// without mutating or removing rows from `index::Slot`.
    #[tokio::test]
    async fn older_settled_and_current_archived_rows_resolve_read_only() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("active1", "p1", 20)];
        script.older_settled = vec![ThreadRecord {
            settled: true,
            settled_at_ms: Some(10),
            ..thread("old1", "p1", 10)
        }];
        script.archived_projects = vec![project("p-arch", Some("/drives/work/arch-repo"))];
        script.archived = vec![ThreadRecord {
            archived_at_ms: Some(5),
            ..thread("arch1", "p-arch", 5)
        }];
        script.neighbour_facts.insert(
            "old1".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/repo".to_owned(),
                    path: "src/old.rs".to_owned(),
                    at_ms: 10,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "arch1".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/arch-repo".to_owned(),
                    path: "src/arch.rs".to_owned(),
                    at_ms: 5,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = Bench::redacting(script, Arc::new(Planted(Vec::new())));
        bench.clock.set(100_000);
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/repo".to_owned(),
                relative_path: "src/old.rs".to_owned(),
            },
            resolved("n-old", "old.rs", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/arch-repo".to_owned(),
                relative_path: "src/arch.rs".to_owned(),
            },
            resolved("n-arch", "arch.rs", ResolvedNeighbourKind::Changed),
        );

        let running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        bench.companion.probe().await.expect("probe");

        // Load older settled page into cache.
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Settled,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("settled");

        let vm_old = neighbours(&bench.companion, input(ENVIRONMENT, "old1"))
            .await
            .expect("older settled resolves");
        assert_eq!(vm_old.nodes.len(), 1);
        assert_eq!(vm_old.nodes[0].node_id, "n-old");

        // Verify lookup was read-only: old1 is still present in lookup_local.
        assert!(bench
            .companion
            .listing(|l| bench.companion.index().lookup_local(l, "old1"))
            .is_some());

        // Archive `active1` via RowGone so `active1` lands in BOTH `cached.gone`
        // AND `cached.archive` (behind = false)!
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        bench.fake.script(|s| {
            s.threads.clear();
            s.archived.push(ThreadRecord {
                archived_at_ms: Some(25),
                ..thread("active1", "p1", 25)
            });
            s.neighbour_facts.insert(
                "active1".to_owned(),
                NeighbourFacts {
                    checkpoint_files: vec![NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/repo".to_owned(),
                        path: "src/old.rs".to_owned(),
                        at_ms: 25,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        });
        bench.fake.send(Change::RowGone("active1".to_owned()));
        soon(async {
            while bench.companion.index().archived("active1").is_none() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        let vm_archived = neighbours(&bench.companion, input(ENVIRONMENT, "active1"))
            .await
            .expect("newly archived row in cached.gone must still resolve");
        assert_eq!(vm_archived.nodes.len(), 1);
        assert_eq!(vm_archived.nodes[0].node_id, "n-old");

        // Also check pre-existing archived row whose project came from archive.
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm_arch1 = neighbours(&bench.companion, input(ENVIRONMENT, "arch1"))
            .await
            .expect("archived row with archive-only project resolves");
        assert_eq!(vm_arch1.nodes.len(), 1);
        assert_eq!(vm_arch1.nodes[0].node_id, "n-arch");

        bench.companion.stop(running).await;
    }

    /// Cache hit bypasses cooldown, global 5 s and per-identity 30 s cooldowns
    /// return `Fault::Busy`, revisit after 30 s refreshes, and `updated_at_ms`
    /// or `drives_stamp` changes invalidate the cache.
    #[tokio::test]
    async fn cache_cooldown_and_invalidation_with_fake_clock() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 1,
                    url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t2".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 2,
                    url: "https://github.com/tgorka/keeper/pull/2".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.set_neighbours_stamp("stamp-1");

        // 1. Cold start for t1 -> 1 server call.
        let first = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("first");
        assert_eq!(first.pulls.len(), 1);
        assert_eq!(first.pulls[0].number, 1);
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        // 2. Immediate repeat for t1 -> cache hit, bypasses cooldown, 0 extra calls.
        bench.clock.advance(1_000);
        let hit = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("cache hit");
        assert_eq!(hit, first);
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        // 3. Different thread t2 within 5 s global cooldown -> Fault::Busy, 0 extra calls.
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t2")).await,
            Err(Fault::Busy)
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        // 4. Advance to 5 s after t1 start -> t2 allowed, replaces single cache entry.
        bench.clock.advance(4_000);
        let t2 = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2 after global cooldown");
        assert_eq!(t2.pulls[0].number, 2);
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        // 5. Advance 6 s (past global 5 s cooldown, still within t1's 30 s per-identity
        //    cooldown) and revisit t1 -> cache miss + per-identity cooldown -> Fault::Busy.
        bench.clock.advance(6_000);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy)
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        // 6. Advance to 30 s after t1's start -> revisit refreshes t1.
        bench.clock.advance(19_000);
        bench.fake.script(|s| {
            s.neighbour_facts.insert(
                "t1".to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 11,
                        url: "https://github.com/tgorka/keeper/pull/11".to_owned(),
                        at_ms: 200,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        });
        let refreshed = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("revisit after 30 s refreshes");
        assert_eq!(refreshed.pulls[0].number, 11);
        assert_eq!(bench.fake.neighbour_calls().len(), 3);

        // 7. Revisit same t1 after another 30 s (even with nothing else visited in
        //    between and unchanged updated_at_ms/stamp) -> refreshes!
        bench.clock.advance(30_000);
        let refreshed_again = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("30 s TTL revisit refreshes");
        assert_eq!(refreshed_again.pulls[0].number, 11);
        assert_eq!(bench.fake.neighbour_calls().len(), 4);

        // 8. `updated_at_ms` change invalidates cache immediately (misses into Busy
        //    during cooldown, then fetches once cooldown elapses).
        bench.companion.listing(|l| {
            let _ = l.apply(
                2,
                Change::Row(Box::new(thread("t1", "p1", 999))),
                bench.companion.now_ms(),
            );
        });
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "changed updated_at_ms must invalidate cache"
        );
        bench.clock.advance(30_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fetches after updated_at_ms change");
        assert_eq!(bench.fake.neighbour_calls().len(), 5);

        // 9. `drives.set_neighbours_stamp(...)` invalidates cache immediately.
        bench.drives.set_neighbours_stamp("stamp-2");
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "changed drives stamp must invalidate cache"
        );
        bench.clock.advance(30_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fetches after drives stamp change");
        assert_eq!(bench.fake.neighbour_calls().len(), 6);
    }

    /// In-flight coalescing shares one server call for identical keys and
    /// immediately refuses different concurrent keys with `Fault::Busy`.
    #[tokio::test]
    async fn in_flight_coalesces_identical_and_refuses_different_key() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 7,
                    url: "https://github.com/tgorka/keeper/pull/7".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("t2".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        let hold = bench.fake.hold("neighbour_facts");

        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let t1_a = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 1)).await;

        let t1_b = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        // Concurrent different key fails immediately with Fault::Busy without waiting.
        assert_eq!(
            soon(neighbours(&bench.companion, input(ENVIRONMENT, "t2"))).await,
            Err(Fault::Busy)
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        hold.release();
        let (a, b) = (
            soon(t1_a).await.expect("join a").expect("a"),
            soon(t1_b).await.expect("join b").expect("b"),
        );
        assert_eq!(a, b);
        assert_eq!(a.pulls[0].number, 7);
        assert_eq!(
            bench.fake.neighbour_calls().len(),
            1,
            "coalesced calls must share one server request"
        );
    }

    /// Switch-off cancels a held `neighbour_facts` immediately and discards late
    /// replies; disconnect bumps generation, cancels in-flight work, and clears cache.
    #[tokio::test]
    async fn switch_off_and_disconnect_cancel_and_clear_cache() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 9,
                    url: "https://github.com/tgorka/keeper/pull/9".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;

        // 1. Switch off cancels held call immediately and does not cache late reply.
        let hold = bench.fake.hold("neighbour_facts");
        let c = Arc::clone(&bench.companion);
        let req = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 1)).await;
        bench.switch.turn(false);
        assert_eq!(
            soon(req).await.expect("join"),
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        hold.release();
        settle().await;
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // Turn switch back on, populate cache, then verify disconnect bumps
        // generation and clears cache.
        bench.switch.turn(true);
        bench.clock.advance(30_000);
        let gen_before = bench.companion.connection_generation();
        let vm = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("populated");
        assert_eq!(vm.pulls[0].number, 9);
        assert!(lock(&bench.companion.neighbours().state).cached.is_some());

        connect::disconnect(&bench.companion)
            .await
            .expect("disconnected");
        assert!(bench.companion.connection_generation() > gen_before);
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());
        let calls_before_disc = bench.fake.neighbour_calls().len();
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(
            bench.fake.neighbour_calls().len(),
            calls_before_disc,
            "disconnected request must make zero server calls"
        );

        // Reconnect bumps generation again and allows a fresh fetch without
        // stale cooldowns blocking it.
        let gen_after_disc = bench.companion.connection_generation();
        connect::connect(&bench.companion).await.expect("connected");
        assert!(bench.companion.connection_generation() > gen_after_disc);
        let fresh = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fresh after reconnect");
        assert_eq!(fresh.pulls[0].number, 9);
    }

    /// Policy enforcement for files (worktree vs workspace root, mismatched
    /// scope_cwd, traversal, backslashes, encoded escapes, absolute paths,
    /// redaction), notes/people (keeper:// links, view/app rejection, encoded
    /// escapes, raw & decoded redaction), and PRs (GitHub.com canonical equality).
    #[tokio::test]
    async fn policy_enforces_files_notes_and_github_prs() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/main-repo"))];
        script.threads = vec![thread("t-wt", "p1", 100), thread("t-ws", "p1", 100)];
        script.neighbour_facts.insert(
            "t-wt".to_owned(),
            NeighbourFacts {
                subjects_partial: false,
                worktree: WorktreeBase::Explicit("/drives/work/wt-1".to_owned()),
                checkpoint_files: vec![
                    // Valid under worktree
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/lib.rs".to_owned(),
                        at_ms: 100,
                    },
                    // Duplicate (newest-first preserved)
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/lib.rs".to_owned(),
                        at_ms: 90,
                    },
                    // Mismatched scope_cwd (main workspace instead of worktree!)
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/main-repo".to_owned(),
                        path: "src/other.rs".to_owned(),
                        at_ms: 99,
                    },
                    // Hostile paths: traversal, dot, absolute, backslash, Windows drive,
                    // encoded traversal, control char, secret canary
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "../escape.rs".to_owned(),
                        at_ms: 98,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "./dot.rs".to_owned(),
                        at_ms: 97,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "/etc/passwd".to_owned(),
                        at_ms: 96,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "C:windows.rs".to_owned(),
                        at_ms: 95,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src\\win.rs".to_owned(),
                        at_ms: 94,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/%2e%2e/enc.rs".to_owned(),
                        at_ms: 93,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/a%2Fb.rs".to_owned(),
                        at_ms: 92,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/a%5Cb.rs".to_owned(),
                        at_ms: 91,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/bad\nname.rs".to_owned(),
                        at_ms: 90,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/SECRET-CANARY.rs".to_owned(),
                        at_ms: 89,
                    },
                ],
                note_tokens: vec![
                    // Valid node link -> Note
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n1".to_owned(),
                        at_ms: 100,
                    },
                    // Valid path link with %20 space -> Person
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/people/Ada%20Lovelace.md".to_owned(),
                        at_ms: 99,
                    },
                    // Rejected: view link, app link, encoded separator, double escape,
                    // control, backslash, raw secret, percent-encoded secret
                    NeighbourNoteToken {
                        token: "keeper://view/river?focus=keeper%3A%2F%2Fd%2Fwork%2Fnode%2Fn2"
                            .to_owned(),
                        at_ms: 98,
                    },
                    NeighbourNoteToken {
                        token: "keeper://notes/abc".to_owned(),
                        at_ms: 97,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a%2Fb.md".to_owned(),
                        at_ms: 96,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a%2520b.md".to_owned(),
                        at_ms: 95,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a%2e%2e/b.md".to_owned(),
                        at_ms: 94,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a\\b.md".to_owned(),
                        at_ms: 93,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n\x07bad".to_owned(),
                        at_ms: 92,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/SECRET-CANARY".to_owned(),
                        at_ms: 91,
                    },
                    // Percent-encoded 'S' (%53) so raw doesn't match, decoded DOES match redactor!
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/%53ECRET-CANARY.md".to_owned(),
                        at_ms: 90,
                    },
                ],
                pulls: vec![
                    // Valid canonical PR
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 42,
                        url: "https://github.com/tgorka/keeper/pull/42".to_owned(),
                        at_ms: 100,
                    },
                    // Duplicate case-insensitively -> deduped
                    NeighbourPull {
                        host: Some("GITHUB.COM".to_owned()),
                        repository: "TGORKA/KEEPER".to_owned(),
                        number: 42,
                        url: "https://github.com/TGORKA/KEEPER/pull/42".to_owned(),
                        at_ms: 99,
                    },
                    // Valid legacy PR without host
                    NeighbourPull {
                        host: None,
                        repository: "my-org/my.repo-1".to_owned(),
                        number: 7,
                        url: "https://github.com/my-org/my.repo-1/pull/7".to_owned(),
                        at_ms: 98,
                    },
                    // Rejected PRs: query, fragment, port, credentials, non-github,
                    // number=0, >MAX_SAFE_INTEGER, wrong host, extra segment, http, redacted
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 43,
                        url: "https://github.com/tgorka/keeper/pull/43?w=1".to_owned(),
                        at_ms: 97,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 44,
                        url: "https://github.com/tgorka/keeper/pull/44#issue".to_owned(),
                        at_ms: 96,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 45,
                        url: "https://github.com:443/tgorka/keeper/pull/45".to_owned(),
                        at_ms: 95,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 46,
                        url: "https://user:pass@github.com/tgorka/keeper/pull/46".to_owned(),
                        at_ms: 94,
                    },
                    NeighbourPull {
                        host: Some("gitlab.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 47,
                        url: "https://github.com/tgorka/keeper/pull/47".to_owned(),
                        at_ms: 93,
                    },
                    NeighbourPull {
                        host: None,
                        repository: "tgorka/keeper".to_owned(),
                        number: 48,
                        url: "https://gitlab.com/tgorka/keeper/pull/48".to_owned(),
                        at_ms: 92,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 0,
                        url: "https://github.com/tgorka/keeper/pull/0".to_owned(),
                        at_ms: 91,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: MAX_JS_SAFE_INT + 1,
                        url: format!(
                            "https://github.com/tgorka/keeper/pull/{}",
                            MAX_JS_SAFE_INT + 1
                        ),
                        at_ms: 90,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 49,
                        url: "https://github.com/tgorka/keeper/pull/49/files".to_owned(),
                        at_ms: 89,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 50,
                        url: "http://github.com/tgorka/keeper/pull/50".to_owned(),
                        at_ms: 88,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/SECRET-CANARY".to_owned(),
                        number: 51,
                        url: "https://github.com/tgorka/SECRET-CANARY/pull/51".to_owned(),
                        at_ms: 87,
                    },
                ],
                explicit_subjects: Vec::new(),
                partial: false,
            },
        );
        // Thread without worktree uses project.workspace_root
        script.neighbour_facts.insert(
            "t-ws".to_owned(),
            NeighbourFacts {
                worktree: WorktreeBase::Absent,
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/main-repo".to_owned(),
                    path: "README.md".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, vec!["SECRET-CANARY"]).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/wt-1".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved(
                "f1",
                "lib.rs\r\n\u{202e}with SECRET-CANARY",
                ResolvedNeighbourKind::Changed,
            ),
        );
        // Even if drives would match main-repo/src/other.rs, policy must NOT ask for it!
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/main-repo".to_owned(),
                relative_path: "src/other.rs".to_owned(),
            },
            resolved("f-wrong", "other.rs", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/main-repo".to_owned(),
                relative_path: "README.md".to_owned(),
            },
            resolved("f-ws", "README.md", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n1".to_owned(),
                },
            },
            resolved("n1", "  Architecture\tNote  ", ResolvedNeighbourKind::Note),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "people/Ada Lovelace.md".to_owned(),
                },
            },
            resolved("p1", "Ada\u{200b} Lovelace", ResolvedNeighbourKind::Person),
        );
        // Poison entries that must NEVER be queried/returned
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "SECRET-CANARY".to_owned(),
                },
            },
            resolved("bad-secret", "Should Drop", ResolvedNeighbourKind::Note),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "SECRET-CANARY.md".to_owned(),
                },
            },
            resolved("bad-decoded", "Should Drop", ResolvedNeighbourKind::Note),
        );

        let vm = neighbours(&bench.companion, input(ENVIRONMENT, "t-wt"))
            .await
            .expect("t-wt");
        assert!(
            vm.partial,
            "forbidden percent escapes on keeper://d/ links must mark partial"
        );
        assert_eq!(vm.nodes.len(), 3);
        assert_eq!(vm.nodes[0].node_id, "f1");
        assert_eq!(vm.nodes[0].kind, NeighbourNodeKind::Changed);
        assert_eq!(vm.nodes[0].title, "lib.rs with [REDACTED secret-like]");
        assert!(!vm.nodes[0].title.contains("SECRET-CANARY"));
        assert!(!vm.nodes[0].title.contains('\u{202e}'));

        assert_eq!(vm.nodes[1].node_id, "n1");
        assert_eq!(vm.nodes[1].kind, NeighbourNodeKind::Note);
        assert_eq!(vm.nodes[1].title, "Architecture Note");

        assert_eq!(vm.nodes[2].node_id, "p1");
        assert_eq!(vm.nodes[2].kind, NeighbourNodeKind::Person);
        assert_eq!(vm.nodes[2].title, "Ada Lovelace");

        assert_eq!(
            vm.pulls,
            vec![
                NeighbourPullVm {
                    repository: "tgorka/keeper".to_owned(),
                    number: 42,
                },
                NeighbourPullVm {
                    repository: "my-org/my.repo-1".to_owned(),
                    number: 7,
                },
            ]
        );

        // Thread without explicit worktree resolves against project.workspace_root
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let ws_vm = neighbours(&bench.companion, input(ENVIRONMENT, "t-ws"))
            .await
            .expect("t-ws");
        assert!(!ws_vm.partial);
        assert_eq!(ws_vm.nodes.len(), 1);
        assert_eq!(ws_vm.nodes[0].node_id, "f-ws");
    }

    /// Output caps (24 changed, 12 note/person, 8 PRs, 120-char title, 64 KiB
    /// JSON ceiling) and `drives.partial` all set `partial = true` as specified.
    #[tokio::test]
    async fn caps_and_encoded_ceiling_trim_and_mark_partial() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t-caps", "p1", 100),
            thread("t-size", "p1", 100),
            thread("t-unread", "p1", 100),
        ];

        let mut checkpoint_files = Vec::new();
        for i in 0..30u64 {
            checkpoint_files.push(NeighbourCheckpointFile {
                scope_cwd: "/drives/work/repo".to_owned(),
                path: format!("f{i}.rs"),
                at_ms: 1000 - i,
            });
        }
        let mut note_tokens = Vec::new();
        for i in 0..16u64 {
            note_tokens.push(NeighbourNoteToken {
                token: format!("keeper://d/work/node/note-{i}"),
                at_ms: 1000 - i,
            });
        }
        let mut pulls = Vec::new();
        for i in 1..=10u64 {
            pulls.push(NeighbourPull {
                host: Some("github.com".to_owned()),
                repository: "tgorka/keeper".to_owned(),
                number: i,
                url: format!("https://github.com/tgorka/keeper/pull/{i}"),
                at_ms: 1000 - i,
            });
        }
        script.neighbour_facts.insert(
            "t-caps".to_owned(),
            NeighbourFacts {
                checkpoint_files,
                note_tokens,
                pulls,
                ..NeighbourFacts::default()
            },
        );

        let mut big_files = Vec::new();
        for i in 0..24u64 {
            big_files.push(NeighbourCheckpointFile {
                scope_cwd: "/drives/work/repo".to_owned(),
                path: format!("big{i}.rs"),
                at_ms: 500 - i,
            });
        }
        script.neighbour_facts.insert(
            "t-size".to_owned(),
            NeighbourFacts {
                checkpoint_files: big_files,
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 1,
                    url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                    at_ms: 500,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("t-unread".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        for i in 0..30u64 {
            let title = if i == 0 {
                "ż".repeat(150)
            } else {
                format!("file-{i}")
            };
            bench.drives.resolve_file(
                NeighbourFileRequest {
                    base: "/drives/work/repo".to_owned(),
                    relative_path: format!("f{i}.rs"),
                },
                resolved(&format!("cf-{i}"), &title, ResolvedNeighbourKind::Changed),
            );
        }
        for i in 0..16u64 {
            let kind = if i % 2 == 0 {
                ResolvedNeighbourKind::Note
            } else {
                ResolvedNeighbourKind::Person
            };
            bench.drives.resolve_note(
                NeighbourNoteRequest {
                    domain: "work".to_owned(),
                    target: NeighbourNoteTarget::Node {
                        node_id: format!("note-{i}"),
                    },
                },
                resolved(&format!("np-{i}"), &format!("N{i}"), kind),
            );
        }
        // Oversized node ids (4 KiB each * 24 > 96 KiB > 64 KiB ceiling)
        for i in 0..24u64 {
            bench.drives.resolve_file(
                NeighbourFileRequest {
                    base: "/drives/work/repo".to_owned(),
                    relative_path: format!("big{i}.rs"),
                },
                resolved(
                    &format!("big-{i}-{}", "x".repeat(4_000)),
                    "Big",
                    ResolvedNeighbourKind::Changed,
                ),
            );
        }

        // 1. Cap enforcement: 24 changed, 12 note/person, 8 PRs, 120-char title
        let caps = neighbours(&bench.companion, input(ENVIRONMENT, "t-caps"))
            .await
            .expect("caps");
        assert!(caps.partial);
        let changed: Vec<_> = caps
            .nodes
            .iter()
            .filter(|n| n.kind == NeighbourNodeKind::Changed)
            .collect();
        let note_person: Vec<_> = caps
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NeighbourNodeKind::Note | NeighbourNodeKind::Person))
            .collect();
        assert_eq!(changed.len(), MAX_CHANGED_NODES);
        assert_eq!(note_person.len(), MAX_NOTE_PERSON_NODES);
        assert_eq!(caps.pulls.len(), MAX_PULLS);
        assert_eq!(changed[0].title.chars().count(), MAX_TITLE_CHARS);
        assert!(changed[0].title.ends_with('…'));

        // 2. 64 KiB total encoded ceiling trims tail and sets partial = true
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let sized = neighbours(&bench.companion, input(ENVIRONMENT, "t-size"))
            .await
            .expect("sized");
        assert!(sized.partial);
        assert!(sized.nodes.len() < 24);
        assert!(!sized.nodes.is_empty());
        assert_eq!(sized.pulls.len(), 1);
        let encoded = serde_json::to_vec(&sized).expect("encode");
        assert!(
            encoded.len() <= MAX_ENCODED_BYTES,
            "encoded {} bytes > {MAX_ENCODED_BYTES}",
            encoded.len()
        );

        // 3. Unread drives report `partial: true` even when query is empty
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        bench.drives.set_neighbours_partial(true);
        let unread = neighbours(&bench.companion, input(ENVIRONMENT, "t-unread"))
            .await
            .expect("unread");
        assert!(unread.partial);
    }

    #[cfg(feature = "module")]
    #[test]
    fn busy_fault_maps_to_refused_neighbours_busy_and_operation_is_bound() {
        use keeper_companion_api::{
            ABOUT_NODE, ABOUT_NODE_UNAVAILABLE, ABOUT_TIMEOUT, NEIGHBOURS, NEIGHBOURS_BUSY,
            OPERATIONS,
        };
        use keeper_runtime_api::{Bindings, Effect, ErrorCode, Module as _};

        assert_eq!(Fault::Busy.word(), NEIGHBOURS_BUSY);
        let err = crate::module::op_error(Fault::Busy);
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, NEIGHBOURS_BUSY);
        assert_eq!(
            err.detail,
            "The companion is busy checking links; try again in a moment."
        );

        assert_eq!(Fault::AboutNodeUnavailable.word(), ABOUT_NODE_UNAVAILABLE);
        let unavail = crate::module::op_error(Fault::AboutNodeUnavailable);
        assert_eq!(unavail.code, ErrorCode::NotFound);
        assert_eq!(unavail.reason, ABOUT_NODE_UNAVAILABLE);

        assert_eq!(Fault::AboutTimeout.word(), ABOUT_TIMEOUT);
        let timeout = crate::module::op_error(Fault::AboutTimeout);
        assert_eq!(timeout.code, ErrorCode::Unavailable);
        assert_eq!(timeout.reason, ABOUT_TIMEOUT);

        let bench = Bench::new(Script::connected());
        let module = crate::module::CompanionModule::new(Arc::clone(&bench.companion));
        assert_eq!(module.manifest().operations.len(), 24);
        let mut bindings = Bindings::new();
        module.bind(&mut bindings);
        let entries: std::collections::HashMap<_, _> =
            bindings.into_entries().into_iter().collect();
        assert_eq!(entries.len(), OPERATIONS.len());
        let handler = entries.get(NEIGHBOURS).expect("companion.neighbours bound");
        assert_eq!(handler.effect(), Effect::Secret);
        let about_handler = entries.get(ABOUT_NODE).expect("companion.about_node bound");
        assert_eq!(about_handler.effect(), Effect::Secret);
    }

    /// Logs emit only fixed failure codes (`fault.word()`), never raw paths,
    /// titles, URLs, thread IDs, or candidate tokens.
    #[tokio::test]
    async fn logs_emit_only_fixed_codes_and_never_leak_sensitive_values() {
        #[derive(Clone, Default)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("lock").extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/SENTINEL-BASE"))];
        script.threads = vec![thread("SENTINEL-THREAD", "p1", 100)];
        script.neighbour_facts.insert(
            "SENTINEL-THREAD".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/SENTINEL-BASE".to_owned(),
                    path: "SENTINEL-FILE.rs".to_owned(),
                    at_ms: 100,
                }],
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/SENTINEL-NODE".to_owned(),
                    at_ms: 100,
                }],
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/SENTINEL-REPO".to_owned(),
                    number: 12,
                    url: "https://github.com/tgorka/SENTINEL-REPO/pull/12".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/SENTINEL-BASE".to_owned(),
                relative_path: "SENTINEL-FILE.rs".to_owned(),
            },
            resolved("f1", "SENTINEL-TITLE", ResolvedNeighbourKind::Changed),
        );

        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "SENTINEL-THREAD"))
            .await
            .expect("ok");
        // Trigger refusals too (foreign env, unknown thread, busy).
        let _ = neighbours(
            &bench.companion,
            input("SENTINEL-FOREIGN", "SENTINEL-THREAD"),
        )
        .await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "SENTINEL-UNKNOWN")).await;

        let logs = String::from_utf8_lossy(&capture.0.lock().expect("lock")).into_owned();
        for needle in [
            "SENTINEL-BASE",
            "SENTINEL-THREAD",
            "SENTINEL-FILE",
            "SENTINEL-NODE",
            "SENTINEL-REPO",
            "SENTINEL-TITLE",
            "SENTINEL-FOREIGN",
            "SENTINEL-UNKNOWN",
        ] {
            assert!(!logs.contains(needle), "log leaked {needle}: {logs}");
        }
    }

    /// B2: changing `project.workspace_root` or `drives.neighbours_stamp` while
    /// `neighbour_facts` is stalled, or changing the drive stamp mid-resolution
    /// inside `resolve_neighbours`, rejects stale results for BOTH leader and
    /// coalesced waiter and caches nothing stale.
    #[tokio::test]
    async fn b2_rejects_stale_result_on_workspace_and_drive_stamp_change_for_leader_and_waiter() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/root-a"))];
        script.threads = vec![thread("t1", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/root-a".to_owned(),
                    path: "src/lib.rs".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.set_neighbours_stamp("stamp-a");
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/root-a".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("n-a", "lib-a", ResolvedNeighbourKind::Changed),
        );

        // 1. Stall `neighbour_facts` and change `project.workspace_root`.
        let hold = bench.fake.hold("neighbour_facts");
        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 1)).await;
        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        bench.companion.listing(|l| {
            let _ = l.apply(
                2,
                Change::Project(project("p1", Some("/drives/work/root-b"))),
                bench.companion.now_ms(),
            );
        });
        hold.release();
        assert_eq!(soon(leader).await.expect("leader"), Err(Fault::Busy));
        assert_eq!(soon(waiter).await.expect("waiter"), Err(Fault::Busy));
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // Restore root-a for next subcase.
        bench.companion.listing(|l| {
            let _ = l.apply(
                3,
                Change::Project(project("p1", Some("/drives/work/root-a"))),
                bench.companion.now_ms(),
            );
        });
        bench.clock.advance(IDENTITY_COOLDOWN_MS);

        // 2. Stall `neighbour_facts` and change `drives.neighbours_stamp`.
        let hold = bench.fake.hold("neighbour_facts");
        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 2)).await;
        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        bench.drives.set_neighbours_stamp("stamp-b");
        hold.release();
        assert_eq!(soon(leader).await.expect("leader"), Err(Fault::Busy));
        assert_eq!(soon(waiter).await.expect("waiter"), Err(Fault::Busy));
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // 3. Stall `FixedDrives::hold_resolve_neighbours` and change stamp mid-resolution.
        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let (entered, release) = bench.drives.hold_resolve_neighbours();
        let entered_task = tokio::spawn(async move {
            entered.notified().await;
        });
        settle().await;

        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(entered_task).await.expect("entered resolve");
        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        bench.drives.set_neighbours_stamp("stamp-c");
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/root-a".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("n-c", "lib-c", ResolvedNeighbourKind::Changed),
        );
        release();

        assert_eq!(soon(leader).await.expect("leader"), Err(Fault::Busy));
        assert_eq!(soon(waiter).await.expect("waiter"), Err(Fault::Busy));
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // After cooldown elapses, a fresh fetch under stamp-c succeeds with n-c.
        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let fresh = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fresh under stamp-c");
        assert_eq!(fresh.nodes.len(), 1);
        assert_eq!(fresh.nodes[0].node_id, "n-c");
    }

    /// B3: admission closes synchronously (including for warm cache hits) on
    /// disconnect (while first revoke is paused), stop (while a slow follower
    /// is shutting down), resync/stream-end, temporary `NotRunning` stream loss,
    /// and `status::seen` observing `Revoked`, `Expired`, or `WrongVersion`.
    #[tokio::test]
    async fn b3_closes_admission_synchronously_on_disconnect_stop_resync_and_status_revoked() {
        let make_script = || {
            let mut script = Script::connected();
            script.projects = vec![project("p1", Some("/drives/work/repo"))];
            script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
            script.neighbour_facts.insert(
                "t1".to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 1,
                        url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
            script
                .neighbour_facts
                .insert("t2".to_owned(), NeighbourFacts::default());
            script
        };

        // 1. Pause first `window_revoke` in `disconnect`: warm cache and misses
        //    are refused immediately with 0 calls, and concurrent `status` does
        //    not reopen admission while disconnecting.
        let bench = ready_bench(make_script(), Vec::new()).await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("warm t1");
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        let hold_revoke = bench.fake.hold("window_revoke");
        let c = Arc::clone(&bench.companion);
        let disc = tokio::spawn(async move { connect::disconnect(&c).await });
        soon(bench.fake.called("window_revoke", 1)).await;

        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t2")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        // Even though `revoke` has not run yet (grant is still Valid), status
        // must not reopen the fence while disconnect is in flight.
        let _ = status::status(&bench.companion).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);
        hold_revoke.release();
        soon(disc).await.expect("join disc").expect("disconnected");

        // 2. Stop with a slow follower: admission closes synchronously BEFORE
        //    tasks finish stopping (0 calls, warm hit refused), and `start()`
        //    resets the fence.
        let bench = Bench::redacting(make_script(), Arc::new(Planted(Vec::new())));
        bench.clock.set(100_000);
        let mut running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        bench.companion.probe().await.expect("probe");
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("warm before stop");
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        running.push(tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }));
        let c = Arc::clone(&bench.companion);
        let stopping = tokio::spawn(async move { c.stop(running).await });
        settle().await;
        assert!(!stopping.is_finished(), "slow follower keeps stop awaiting");
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t2")).await,
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);
        soon(stopping).await.expect("stop finished");

        let running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        bench.companion.probe().await.expect("probe after restart");
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("works after restart");
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        // 3. `Resync` + stream end -> `not_live` invalidates warm cache & refuses;
        //    temporary `NotRunning` loss followed by `Live` rejects an in-flight
        //    pre-loss read.
        let hold_snap = bench.fake.hold("snapshot");
        bench.fake.end_watches(WatchEvent::Resync);
        soon(async {
            while bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());
        assert!(matches!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(_))
        ));
        assert_eq!(bench.fake.neighbour_calls().len(), 2);
        hold_snap.release();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let hold_nf = bench.fake.hold("neighbour_facts");
        let c = Arc::clone(&bench.companion);
        let in_flight = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 3)).await;
        bench
            .fake
            .event(WatchEvent::Lost(CompanionError::NotRunning));
        soon(async {
            while bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        bench.fake.event(WatchEvent::Live { sequence: 1 });
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        hold_nf.release();
        assert!(
            matches!(
                soon(in_flight).await.expect("join"),
                Err(Fault::Unavailable(_))
            ),
            "pre-loss fetch must not outlive NotRunning -> Live"
        );
        bench.companion.stop(running).await;

        // 4. `status::seen` observing Revoked / Expired / WrongVersion fences
        //    warm hits; observing Valid unfences.
        let bench = ready_bench(make_script(), Vec::new()).await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("warm t1");
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        bench.fake.script(|s| s.grant = GrantState::Revoked);
        let _ = status::status(&bench.companion).await;
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::Revoked))
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        bench.fake.script(|s| {
            s.grant = GrantState::Valid {
                expires_at_ms: HOLDS_UNTIL_MS,
            };
        });
        let _ = status::status(&bench.companion).await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("unfenced on valid grant");
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        bench.fake.script(|s| s.grant = GrantState::Expired);
        let _ = status::status(&bench.companion).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        bench.fake.script(|s| {
            if let Ok(facts) = s.facts.as_mut() {
                facts.protocol = 99;
            }
        });
        let _ = status::status(&bench.companion).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::WrongVersion))
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 2);
    }

    /// B4: a cached archived row receiving `RowGone` is evicted synchronously
    /// while the archive RPC is paused (0 calls), an overlapping older archive
    /// response cannot resurrect it, a newly confirmed archived row at
    /// `seq >= gone_seq` stays eligible even while in `gone`, and a row
    /// disappearing while `neighbour_facts` is held fails `still_eligible()`.
    #[tokio::test]
    async fn b4_fences_archived_deletion_and_revalidates_before_subscribe() {
        let arch1_row = ThreadRecord {
            archived_at_ms: Some(10),
            ..thread("arch1", "p1", 10)
        };
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("active1", "p1", 90)];
        script.archived = vec![arch1_row.clone()];
        for id in ["t1", "active1", "arch1"] {
            script.neighbour_facts.insert(
                id.to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 1,
                        url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        }

        let bench = Bench::redacting(script, Arc::new(Planted(Vec::new())));
        bench.clock.set(100_000);
        let running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        bench.companion.probe().await.expect("probe");

        // Cache archived shelf so `arch1` is present in `index::Slot`.
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Archived,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("archive loaded");
        assert!(bench.companion.index().archived("arch1").is_some());

        // 1. Hold archive refresh, delete `arch1` via RowGone -> immediate refusal.
        let hold_arch = bench.fake.hold("archived");
        bench.fake.script(|s| s.archived.clear());
        let seq = bench.fake.send(Change::RowGone("arch1".to_owned()));
        assert!(seq >= 2);
        soon(bench.fake.called("archived", 2)).await;

        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "arch1")).await,
            Err(Fault::UnknownThread)
        );
        assert!(bench.fake.neighbour_calls().is_empty());

        // 2. Overlapping older archive response (seq < gone_seq) cannot resurrect `arch1`.
        let epoch = bench.companion.index().epoch();
        assert_eq!(
            bench
                .companion
                .index()
                .set_archive_checked(epoch, seq - 1, vec![arch1_row]),
            index::ArchiveSet::Stale
        );
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "arch1")).await,
            Err(Fault::UnknownThread)
        );
        assert!(bench.fake.neighbour_calls().is_empty());

        let rev = bench.companion.notices().revision();
        hold_arch.release();
        soon(bench.companion.notices().passes(rev)).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "arch1")).await,
            Err(Fault::UnknownThread)
        );

        // 3. Newly archived row confirmed at `seq >= gone_seq` stays eligible
        //    even though its ID remains in `cached.gone`.
        bench.fake.script(|s| {
            s.threads.retain(|row| row.id != "active1");
            s.archived.push(ThreadRecord {
                archived_at_ms: Some(200),
                ..thread("active1", "p1", 200)
            });
        });
        bench.fake.send(Change::RowGone("active1".to_owned()));
        soon(async {
            while bench.companion.index().archived("active1").is_none() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        let archived_vm = neighbours(&bench.companion, input(ENVIRONMENT, "active1"))
            .await
            .expect("confirmed archived row resolves");
        assert_eq!(archived_vm.pulls.len(), 1);

        // 4. Row disappearing while `neighbour_facts` is held makes
        //    `still_eligible()` return `false` before subscribing.
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let hold_nf = bench.fake.hold("neighbour_facts");
        let c = Arc::clone(&bench.companion);
        let req = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 2)).await;
        bench.companion.listing(|l| {
            let next_seq = l.sequence() + 1;
            let _ = l.apply(
                next_seq,
                Change::RowGone("t1".to_owned()),
                bench.companion.now_ms(),
            );
        });
        hold_nf.release();
        assert_eq!(soon(req).await.expect("join"), Err(Fault::UnknownThread));

        bench.companion.stop(running).await;
    }

    /// B5: `WorktreeBase::Invalid` (and invalid explicit worktree paths) emit
    /// zero file requests, set `partial = true`, never fall back to the
    /// project's `workspace_root`, and preserve independent PRs and notes.
    #[tokio::test]
    async fn b5_invalid_explicit_worktree_suppresses_files_and_keeps_prs_and_notes() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/main-repo"))];
        script.threads = vec![
            thread("t-invalid", "p1", 100),
            thread("t-bad-exp", "p1", 100),
        ];
        let make_facts = |worktree: WorktreeBase| NeighbourFacts {
            worktree,
            checkpoint_files: vec![NeighbourCheckpointFile {
                scope_cwd: "/drives/work/main-repo".to_owned(),
                path: "src/lib.rs".to_owned(),
                at_ms: 100,
            }],
            pulls: vec![NeighbourPull {
                host: Some("github.com".to_owned()),
                repository: "tgorka/keeper".to_owned(),
                number: 42,
                url: "https://github.com/tgorka/keeper/pull/42".to_owned(),
                at_ms: 100,
            }],
            note_tokens: vec![NeighbourNoteToken {
                token: "keeper://d/work/node/n1".to_owned(),
                at_ms: 100,
            }],
            explicit_subjects: Vec::new(),
            subjects_partial: false,
            partial: false,
        };
        let invalid_facts = make_facts(WorktreeBase::Invalid);
        let bad_explicit_facts = make_facts(WorktreeBase::Explicit("../escape".to_owned()));
        script
            .neighbour_facts
            .insert("t-invalid".to_owned(), invalid_facts.clone());
        script
            .neighbour_facts
            .insert("t-bad-exp".to_owned(), bad_explicit_facts.clone());

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/main-repo".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("f-main", "lib.rs", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n1".to_owned(),
                },
            },
            resolved("n1", "Design Note", ResolvedNeighbourKind::Note),
        );

        let (query, _, eval_partial) = evaluate_facts(
            &bench.companion,
            &invalid_facts,
            Some("/drives/work/main-repo"),
        );
        assert!(query.files.is_empty(), "must emit 0 file requests");
        assert!(eval_partial);

        let vm = neighbours(&bench.companion, input(ENVIRONMENT, "t-invalid"))
            .await
            .expect("invalid worktree");
        assert!(vm.partial);
        assert_eq!(vm.nodes.len(), 1);
        assert_eq!(vm.nodes[0].node_id, "n1");
        assert_eq!(vm.nodes[0].kind, NeighbourNodeKind::Note);
        assert_eq!(
            vm.pulls,
            vec![NeighbourPullVm {
                repository: "tgorka/keeper".to_owned(),
                number: 42,
            }]
        );

        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm2 = neighbours(&bench.companion, input(ENVIRONMENT, "t-bad-exp"))
            .await
            .expect("bad explicit worktree");
        assert!(vm2.partial);
        assert_eq!(vm2.nodes.len(), 1);
        assert_eq!(vm2.nodes[0].node_id, "n1");
        assert_eq!(vm2.pulls.len(), 1);
    }

    /// S1: run completion (`active: true -> false` and/or a new `finished` run
    /// id) with unchanged `updated_at_ms` misses the stale pre-completion cache.
    #[tokio::test]
    async fn s1_run_completion_with_unchanged_updated_at_ms_misses_cache() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![ThreadRecord {
            active: true,
            finished: None,
            ..thread("t1", "p1", 100)
        }];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 1,
                    url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;
        let first = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("during run");
        assert_eq!(first.pulls[0].number, 1);

        // Run completes 1 s later with UNCHANGED `updated_at_ms = 100`.
        bench.clock.advance(1_000);
        bench.companion.listing(|l| {
            let _ = l.apply(
                2,
                Change::Row(Box::new(ThreadRecord {
                    active: false,
                    finished: Some(FinishedRun {
                        id: "run-1".to_owned(),
                        ended_at_ms: 101,
                    }),
                    ..thread("t1", "p1", 100)
                })),
                bench.companion.now_ms(),
            );
        });
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "run completion with unchanged updated_at_ms must miss stale cache"
        );

        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        bench.fake.script(|s| {
            s.neighbour_facts.insert(
                "t1".to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 2,
                        url: "https://github.com/tgorka/keeper/pull/2".to_owned(),
                        at_ms: 101,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        });
        let after_run = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("refreshed after run completion");
        assert_eq!(after_run.pulls[0].number, 2);

        // A second finished run id with unchanged active=false and updated_at_ms=100
        // also invalidates the cache.
        bench.clock.advance(1_000);
        bench.companion.listing(|l| {
            let _ = l.apply(
                3,
                Change::Row(Box::new(ThreadRecord {
                    active: false,
                    finished: Some(FinishedRun {
                        id: "run-2".to_owned(),
                        ended_at_ms: 102,
                    }),
                    ..thread("t1", "p1", 100)
                })),
                bench.companion.now_ms(),
            );
        });
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "new finished run id with unchanged updated_at_ms must miss stale cache"
        );
    }

    /// S2 (part 1): the shared 10 s deadline cancels a slow blocking drive
    /// worker cooperatively via its `cancelled` `AtomicBool`.
    #[tokio::test]
    async fn s2_shared_deadline_cancels_slow_drive_worker() {
        struct SlowCancelDrives {
            entered: watch::Sender<bool>,
            exited: watch::Sender<bool>,
            saw_cancelled: Arc<AtomicBool>,
        }

        impl Drives for SlowCancelDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                Vec::new()
            }
            fn keeps_path(&self, _id: &str, _path: &str) -> Result<bool, DriveError> {
                Ok(false)
            }
            fn session_template(
                &self,
                _title: &str,
                _date: &str,
                _stamp: &str,
            ) -> Vec<SessionFile> {
                Vec::new()
            }
            fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
                (!cancelled.load(Ordering::Acquire)).then(|| "stamp-slow".to_owned())
            }
            fn resolve_neighbours(
                &self,
                query: &NeighbourDriveQuery,
                _expected_stamp: &str,
                cancelled: &AtomicBool,
            ) -> NeighbourDriveReply {
                self.entered.send_replace(true);
                let started = std::time::Instant::now();
                while !cancelled.load(Ordering::Acquire)
                    && started.elapsed() < Duration::from_secs(5)
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if cancelled.load(Ordering::Acquire) {
                    self.saw_cancelled.store(true, Ordering::SeqCst);
                }
                self.exited.send_replace(true);
                NeighbourDriveReply {
                    files: vec![None; query.files.len()],
                    notes: vec![None; query.notes.len()],
                    subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                    partial: false,
                    stale: true,
                    stamp_after: "stamp-slow".to_owned(),
                }
            }
        }

        let (entered_tx, mut entered_rx) = watch::channel(false);
        let (exited_tx, mut exited_rx) = watch::channel(false);
        let saw_cancelled = Arc::new(AtomicBool::new(false));
        let drives = Arc::new(SlowCancelDrives {
            entered: entered_tx,
            exited: exited_tx,
            saw_cancelled: Arc::clone(&saw_cancelled),
        });

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/repo".to_owned(),
                    path: "src/lib.rs".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        let fake = FakeCompanionServer::new(script);
        let switch = FakeSwitch::new(true);
        let clock = FakeClock::at(100_000);
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake)),
            switch: Arc::new(switch),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(clock),
            history: Arc::new(MemoryHistory::default()),
            drives: drives as Arc<dyn Drives>,
        });
        companion.probe().await.expect("probe");
        companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 100)],
                    ..Snapshot::default()
                },
                100_000,
            );
            l.set_live(true, 100_000);
        });

        let c = Arc::clone(&companion);
        let task = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(entered_rx.wait_for(|&v| v))
            .await
            .expect("entered resolve");

        tokio::time::pause();
        tokio::time::advance(DEADLINE + Duration::from_millis(50)).await;
        assert_eq!(
            task.await.expect("join"),
            Err(Fault::Unavailable(CompanionReason::Disk))
        );
        tokio::time::resume();
        soon(exited_rx.wait_for(|&v| v))
            .await
            .expect("worker exited");
        assert!(
            saw_cancelled.load(Ordering::SeqCst),
            "blocking drive worker must observe cooperative cancellation"
        );
        assert!(lock(&companion.neighbours().state).cached.is_none());
        assert!(lock(&companion.neighbours().state).in_flight.is_none());
    }

    /// S2 (part 2): idle start timestamps older than 30 s are eagerly pruned
    /// even on a cache hit.
    #[tokio::test]
    async fn s2_cache_hit_prunes_expired_start_timestamps() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("t2".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("t1");
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2");
        assert_eq!(lock(&bench.companion.neighbours().state).starts.len(), 2);

        // Advance 26 s so t1's timestamp is 31 s old (> 30 s) while t2's cache
        // entry is 26 s old (< 30 s, still a cache hit).
        bench.clock.advance(26_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2 cache hit");
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        let state = lock(&bench.companion.neighbours().state);
        assert_eq!(
            state.starts.len(),
            1,
            "expired t1 timestamp must be pruned on hit"
        );
        assert_eq!(state.starts[0].thread_id, "t2");
    }

    /// S3: a 121-char title truncation alone marks `partial = true` (120 chars
    /// does not), and unsupported/malformed percent-encodings on `keeper://d/…`
    /// tokens alone mark `partial = true` while deliberate non-resource links
    /// do not.
    #[tokio::test]
    async fn s3_title_truncation_and_unsupported_link_encodings_mark_partial() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t-120", "p1", 100),
            thread("t-121", "p1", 100),
            thread("t-ctrl", "p1", 100),
        ];
        script.neighbour_facts.insert(
            "t-120".to_owned(),
            NeighbourFacts {
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/n120".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t-121".to_owned(),
            NeighbourFacts {
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/n121".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t-ctrl".to_owned(),
            NeighbourFacts {
                note_tokens: vec![
                    NeighbourNoteToken {
                        token: "keeper://view/river?focus=keeper%3A%2F%2Fd%2Fwork%2Fnode%2Fn120"
                            .to_owned(),
                        at_ms: 100,
                    },
                    NeighbourNoteToken {
                        token: "keeper://notes/abc".to_owned(),
                        at_ms: 99,
                    },
                ],
                ..NeighbourFacts::default()
            },
        );

        let bad_tokens = [
            ("enc-double", "keeper://d/work/path/a%2520b.md"),
            ("enc-utf8", "keeper://d/work/path/a%FFb.md"),
            ("enc-sep", "keeper://d/work/path/a%2Fb.md"),
            ("enc-bs", "keeper://d/work/path/a%5Cb.md"),
            ("enc-dot", "keeper://d/work/path/a%2e%2e/b.md"),
            ("enc-malformed", "keeper://d/work/path/a%2"),
        ];
        for (tid, tok) in bad_tokens {
            script.threads.push(thread(tid, "p1", 100));
            script.neighbour_facts.insert(
                tid.to_owned(),
                NeighbourFacts {
                    note_tokens: vec![NeighbourNoteToken {
                        token: tok.to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        }

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n120".to_owned(),
                },
            },
            resolved("n120", &"a".repeat(120), ResolvedNeighbourKind::Note),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n121".to_owned(),
                },
            },
            resolved("n121", &"b".repeat(121), ResolvedNeighbourKind::Note),
        );

        let vm_120 = neighbours(&bench.companion, input(ENVIRONMENT, "t-120"))
            .await
            .expect("120");
        assert!(!vm_120.partial);
        assert_eq!(vm_120.nodes[0].title.chars().count(), 120);

        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm_121 = neighbours(&bench.companion, input(ENVIRONMENT, "t-121"))
            .await
            .expect("121");
        assert!(
            vm_121.partial,
            "121-char title truncation must mark partial"
        );
        assert_eq!(vm_121.nodes[0].title.chars().count(), MAX_TITLE_CHARS);
        assert!(vm_121.nodes[0].title.ends_with('…'));

        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm_ctrl = neighbours(&bench.companion, input(ENVIRONMENT, "t-ctrl"))
            .await
            .expect("ctrl");
        assert!(
            !vm_ctrl.partial,
            "deliberate view/app link exclusions must not mark partial"
        );

        for (tid, tok) in bad_tokens {
            bench.clock.advance(GLOBAL_COOLDOWN_MS);
            let vm = neighbours(&bench.companion, input(ENVIRONMENT, tid))
                .await
                .expect(tid);
            assert!(
                vm.partial,
                "unsupported link encoding {tok} must mark partial"
            );
            assert!(vm.nodes.is_empty());
        }
    }

    /// S4: changed + named person note emits BOTH `Changed` and `Person`
    /// entries, and a 25th changed node cut by the cap does NOT occupy
    /// `seen_named` or suppress an eligible named note.
    #[tokio::test]
    async fn s4_per_kind_dedup_emits_both_changed_and_person_and_cap_never_blocks_named() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t-overlap", "p1", 100), thread("t-cap25", "p1", 100)];
        script.neighbour_facts.insert(
            "t-overlap".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/repo".to_owned(),
                    path: "people/ada.md".to_owned(),
                    at_ms: 100,
                }],
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/n-ada".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        let mut files_25 = Vec::new();
        for i in 0..25u64 {
            files_25.push(NeighbourCheckpointFile {
                scope_cwd: "/drives/work/repo".to_owned(),
                path: format!("f{i}.rs"),
                at_ms: 1000 - i,
            });
        }
        script.neighbour_facts.insert(
            "t-cap25".to_owned(),
            NeighbourFacts {
                checkpoint_files: files_25,
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/n-25th".to_owned(),
                    at_ms: 1000,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/repo".to_owned(),
                relative_path: "people/ada.md".to_owned(),
            },
            resolved("n-ada", "Ada Lovelace", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n-ada".to_owned(),
                },
            },
            resolved("n-ada", "Ada Lovelace", ResolvedNeighbourKind::Person),
        );
        for i in 0..25u64 {
            let id = if i == 24 {
                "n-25th".to_owned()
            } else {
                format!("cf-{i}")
            };
            bench.drives.resolve_file(
                NeighbourFileRequest {
                    base: "/drives/work/repo".to_owned(),
                    relative_path: format!("f{i}.rs"),
                },
                resolved(&id, &id, ResolvedNeighbourKind::Changed),
            );
        }
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n-25th".to_owned(),
                },
            },
            resolved("n-25th", "Important Note", ResolvedNeighbourKind::Note),
        );

        let overlap = neighbours(&bench.companion, input(ENVIRONMENT, "t-overlap"))
            .await
            .expect("overlap");
        assert!(!overlap.partial);
        assert_eq!(overlap.nodes.len(), 2);
        assert!(overlap
            .nodes
            .iter()
            .any(|n| n.node_id == "n-ada" && n.kind == NeighbourNodeKind::Changed));
        assert!(overlap
            .nodes
            .iter()
            .any(|n| n.node_id == "n-ada" && n.kind == NeighbourNodeKind::Person));

        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let cap25 = neighbours(&bench.companion, input(ENVIRONMENT, "t-cap25"))
            .await
            .expect("cap25");
        assert!(cap25.partial);
        let changed: Vec<_> = cap25
            .nodes
            .iter()
            .filter(|n| n.kind == NeighbourNodeKind::Changed)
            .collect();
        assert_eq!(changed.len(), MAX_CHANGED_NODES);
        assert!(!changed.iter().any(|n| n.node_id == "n-25th"));
        assert!(
            cap25
                .nodes
                .iter()
                .any(|n| n.node_id == "n-25th" && n.kind == NeighbourNodeKind::Note),
            "25th changed node cut by cap must not suppress eligible named note"
        );
    }

    /// S7: shared GitHub slug boundary corpus (owner length/chars, all-dot
    /// repositories, explicit empty host, and JS safe integer boundaries).
    #[tokio::test]
    async fn s7_github_slug_boundary_corpus() {
        let bench = ready_bench(Script::connected(), Vec::new()).await;
        let owner_39 = format!("a{}z", "-".repeat(37));
        let owner_40 = "a".repeat(40);
        let repo_100 = "r".repeat(100);
        let repo_101 = "r".repeat(101);
        let pull_case =
            |host: Option<&str>, repository: String, number: u64, url: Option<String>| {
                let url =
                    url.unwrap_or_else(|| format!("https://github.com/{repository}/pull/{number}"));
                NeighbourPull {
                    host: host.map(str::to_owned),
                    repository,
                    number,
                    url,
                    at_ms: 100,
                }
            };

        let accepted = vec![
            pull_case(Some("github.com"), "a/r".to_owned(), 1, None),
            pull_case(
                Some("GITHUB.COM"),
                "a-b/my.repo_1-x".to_owned(),
                MAX_JS_SAFE_INT,
                None,
            ),
            pull_case(None, format!("{owner_39}/{repo_100}"), 42, None),
            pull_case(None, "owner/.github".to_owned(), 2, None),
            pull_case(None, "owner/a..b".to_owned(), 3, None),
            pull_case(None, "owner/repo.".to_owned(), 4, None),
        ];
        let rejected = vec![
            pull_case(Some("github.com"), "a.b/r".to_owned(), 1, None),
            pull_case(Some("github.com"), "a_b/r".to_owned(), 1, None),
            pull_case(Some("github.com"), "a-/r".to_owned(), 1, None),
            pull_case(Some("github.com"), "-a/r".to_owned(), 1, None),
            pull_case(Some("github.com"), format!("{owner_40}/r"), 1, None),
            pull_case(Some("github.com"), "a/.".to_owned(), 1, None),
            pull_case(Some("github.com"), "a/..".to_owned(), 1, None),
            pull_case(Some("github.com"), "a/...".to_owned(), 1, None),
            pull_case(Some("github.com"), "a/....".to_owned(), 1, None),
            pull_case(Some("github.com"), format!("a/{repo_101}"), 1, None),
            pull_case(Some(""), "a/r".to_owned(), 1, None),
            pull_case(Some("github.com "), "a/r".to_owned(), 1, None),
            pull_case(Some("github.com"), "a/r".to_owned(), 0, None),
            pull_case(
                Some("github.com"),
                "a/r".to_owned(),
                MAX_JS_SAFE_INT + 1,
                None,
            ),
            pull_case(
                Some("github.com"),
                "a/r".to_owned(),
                1,
                Some("https://github.com/a/r/pull/1?x=1".to_owned()),
            ),
        ];

        for p in accepted {
            let facts = NeighbourFacts {
                pulls: vec![p.clone()],
                ..NeighbourFacts::default()
            };
            let (_, out, _) = evaluate_facts(&bench.companion, &facts, None);
            assert_eq!(
                out.len(),
                1,
                "expected accepted PR {}/#{}",
                p.repository,
                p.number
            );
        }
        for p in rejected {
            let facts = NeighbourFacts {
                pulls: vec![p.clone()],
                ..NeighbourFacts::default()
            };
            let (_, out, _) = evaluate_facts(&bench.companion, &facts, None);
            assert!(
                out.is_empty(),
                "expected rejected PR host={:?} repo={} num={}",
                p.host,
                p.repository,
                p.number
            );
        }
    }

    /// S8: redaction canaries in workspace root, explicit worktree base,
    /// `scope_cwd`, or resolved `server`/`domain`/`node_id` are dropped before
    /// matching or serialization.
    #[tokio::test]
    async fn s8_redaction_drops_sensitive_bases_scopes_and_resolved_identifiers() {
        let mut script = Script::connected();
        script.projects = vec![
            project("p-secret-ws", Some("/drives/work/SECRET-CANARY/repo")),
            project("p-clean", Some("/drives/work/clean-repo")),
        ];
        script.threads = vec![
            thread("t-ws-canary", "p-secret-ws", 100),
            thread("t-wt-canary", "p-clean", 100),
            thread("t-scope-and-id", "p-clean", 100),
        ];
        script.neighbour_facts.insert(
            "t-ws-canary".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/SECRET-CANARY/repo".to_owned(),
                    path: "src/lib.rs".to_owned(),
                    at_ms: 100,
                }],
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 1,
                    url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t-wt-canary".to_owned(),
            NeighbourFacts {
                worktree: WorktreeBase::Explicit("/drives/work/SECRET-CANARY/wt".to_owned()),
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/SECRET-CANARY/wt".to_owned(),
                    path: "src/lib.rs".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t-scope-and-id".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/SECRET-CANARY/other".to_owned(),
                        path: "src/scoped.rs".to_owned(),
                        at_ms: 100,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/clean-repo".to_owned(),
                        path: "src/clean.rs".to_owned(),
                        at_ms: 99,
                    },
                ],
                note_tokens: vec![
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n-bad-server".to_owned(),
                        at_ms: 100,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n-bad-domain".to_owned(),
                        at_ms: 99,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n-clean".to_owned(),
                        at_ms: 98,
                    },
                ],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, vec!["SECRET-CANARY"]).await;
        // Poison drive entries that must never be queried or returned.
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/SECRET-CANARY/repo".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("f-ws-bad", "Leak", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/SECRET-CANARY/wt".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("f-wt-bad", "Leak", ResolvedNeighbourKind::Changed),
        );
        // Clean path resolving to a redactor-sensitive `node_id` -> dropped.
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/clean-repo".to_owned(),
                relative_path: "src/clean.rs".to_owned(),
            },
            resolved(
                "node-SECRET-CANARY",
                "Clean Title",
                ResolvedNeighbourKind::Changed,
            ),
        );
        // Clean note resolving to redactor-sensitive `server` or `domain` -> dropped.
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n-bad-server".to_owned(),
                },
            },
            ResolvedNeighbourNode {
                server: "https://SECRET-CANARY.example".to_owned(),
                domain: "work".to_owned(),
                node_id: "ok-1".to_owned(),
                title: "Clean".to_owned(),
                kind: ResolvedNeighbourKind::Note,
            },
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n-bad-domain".to_owned(),
                },
            },
            ResolvedNeighbourNode {
                server: "https://hq.example".to_owned(),
                domain: "SECRET-CANARY".to_owned(),
                node_id: "ok-2".to_owned(),
                title: "Clean".to_owned(),
                kind: ResolvedNeighbourKind::Note,
            },
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n-clean".to_owned(),
                },
            },
            resolved("n-clean", "Safe Note", ResolvedNeighbourKind::Note),
        );

        let vm_ws = neighbours(&bench.companion, input(ENVIRONMENT, "t-ws-canary"))
            .await
            .expect("ws canary");
        assert!(vm_ws.nodes.is_empty());
        assert_eq!(vm_ws.pulls.len(), 1);

        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm_wt = neighbours(&bench.companion, input(ENVIRONMENT, "t-wt-canary"))
            .await
            .expect("wt canary");
        assert!(vm_wt.nodes.is_empty());

        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm_id = neighbours(&bench.companion, input(ENVIRONMENT, "t-scope-and-id"))
            .await
            .expect("scope and id");
        assert_eq!(vm_id.nodes.len(), 1);
        assert_eq!(vm_id.nodes[0].node_id, "n-clean");

        for vm in [&vm_ws, &vm_wt, &vm_id] {
            let encoded = serde_json::to_string(vm).expect("serialize");
            assert!(
                !encoded.contains("SECRET-CANARY"),
                "serialized VM leaked canary: {encoded}"
            );
        }
    }

    /// B2: `neighbours_rebound()` and `Drives::binding_revision()` invalidate
    /// warm hits (even when `neighbours_stamp` is paused and returns the old
    /// stamp), cancel in-flight leaders, and reject coalesced waiters during
    /// their final stamp read.
    #[tokio::test]
    async fn b2_rebind_and_binding_revision_invalidate_hit_leader_and_waiter() {
        use std::sync::{Condvar, PoisonError};

        use keeper_testkit::companion::FixedDrives;
        use tokio::sync::Notify;

        struct WaiterStampDrives {
            inner: Arc<FixedDrives>,
            resolved: AtomicBool,
            hold_after_resolve: AtomicBool,
            waiter_entered: Arc<Notify>,
            waiter_gate: Arc<(Mutex<bool>, Condvar)>,
        }

        impl Drives for WaiterStampDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                self.inner.drives()
            }
            fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
                self.inner.keeps_path(id, path)
            }
            fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
                self.inner.session_template(title, date, stamp)
            }
            fn resolve_neighbours(
                &self,
                query: &NeighbourDriveQuery,
                expected_stamp: &str,
                cancelled: &AtomicBool,
            ) -> NeighbourDriveReply {
                let reply = self
                    .inner
                    .resolve_neighbours(query, expected_stamp, cancelled);
                self.resolved.store(true, Ordering::Release);
                reply
            }
            fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
                if self.hold_after_resolve.load(Ordering::Acquire)
                    && self.resolved.load(Ordering::Acquire)
                {
                    self.hold_after_resolve.store(false, Ordering::Release);
                    self.waiter_entered.notify_waiters();
                    let (m, cv) = &*self.waiter_gate;
                    let mut released = lock(m);
                    while !*released && !cancelled.load(Ordering::Acquire) {
                        let (next, _) = cv
                            .wait_timeout(released, Duration::from_millis(10))
                            .unwrap_or_else(PoisonError::into_inner);
                        released = next;
                    }
                    if cancelled.load(Ordering::Acquire) {
                        return None;
                    }
                }
                self.inner.neighbours_stamp(cancelled)
            }
            fn binding_revision(&self) -> u64 {
                self.inner.binding_revision()
            }
        }

        let make_script = || {
            let mut script = Script::connected();
            script.projects = vec![project("p1", Some("/drives/work/repo"))];
            script.threads = vec![thread("t1", "p1", 100)];
            script.neighbour_facts.insert(
                "t1".to_owned(),
                NeighbourFacts {
                    checkpoint_files: vec![NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/repo".to_owned(),
                        path: "src/lib.rs".to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
            script
        };

        let bench = ready_bench(make_script(), Vec::new()).await;
        bench.drives.set_neighbours_stamp("stamp-same");
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/repo".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("n-1", "lib.rs", ResolvedNeighbourKind::Changed),
        );

        // 1. Warm hit paused in `hold_neighbours_stamp`, cancelled by `neighbours_rebound()`.
        let first = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("warm t1");
        assert_eq!(first.nodes.len(), 1);
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        let (entered, release) = bench.drives.hold_neighbours_stamp();
        let entered_task = tokio::spawn(async move {
            entered.notified().await;
        });
        settle().await;

        let c = Arc::clone(&bench.companion);
        let hit_req = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(entered_task).await.expect("entered stamp");

        bench.companion.neighbours_rebound();
        assert_eq!(
            soon(hit_req).await.expect("hit join"),
            Err(Fault::Busy),
            "rebound during warm-hit stamp must fail Busy immediately"
        );
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());
        assert_eq!(bench.fake.neighbour_calls().len(), 1);
        release();
        soon(async {
            while bench
                .companion
                .neighbours()
                .blocking_stamp_permit
                .available_permits()
                == 0
            {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        // 2. Warm hit paused in `hold_neighbours_stamp`, invalidated by
        //    `bump_binding_revision()` even when the stamp string is unchanged.
        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("rewarm t1");
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        let (entered, release) = bench.drives.hold_neighbours_stamp();
        let entered_task = tokio::spawn(async move {
            entered.notified().await;
        });
        settle().await;

        let c = Arc::clone(&bench.companion);
        let hit_req = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(entered_task).await.expect("entered stamp 2");

        bench.drives.bump_binding_revision();
        release();
        assert_eq!(
            soon(hit_req).await.expect("hit join 2"),
            Err(Fault::Busy),
            "binding_revision bump during warm-hit stamp must fail Busy"
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        // 3. `binding_revision` in `CacheKey` misses a warm cache entry even
        //    when bumped before the call with an unchanged stamp string.
        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("rewarm t1 again");
        assert_eq!(bench.fake.neighbour_calls().len(), 3);
        bench.drives.bump_binding_revision();
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "same-stamp binding_revision bump must miss warm cache"
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 3);

        // 4. Leader + coalesced waiter cancelled by `neighbours_rebound()`
        //    while blocked in `resolve_neighbours`.
        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let (entered, release) = bench.drives.hold_resolve_neighbours();
        let entered_task = tokio::spawn(async move {
            entered.notified().await;
        });
        settle().await;

        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(entered_task).await.expect("entered resolve");
        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        bench.companion.neighbours_rebound();
        assert_eq!(soon(leader).await.expect("leader"), Err(Fault::Busy));
        assert_eq!(soon(waiter).await.expect("waiter"), Err(Fault::Busy));
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());
        release();

        // 5. Leader + coalesced waiter invalidated by `bump_binding_revision()`
        //    while blocked in `resolve_neighbours` (same stamp string).
        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let (entered, release) = bench.drives.hold_resolve_neighbours();
        let entered_task = tokio::spawn(async move {
            entered.notified().await;
        });
        settle().await;

        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(entered_task).await.expect("entered resolve 2");
        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        bench.drives.bump_binding_revision();
        release();
        assert_eq!(soon(leader).await.expect("leader 2"), Err(Fault::Busy));
        assert_eq!(soon(waiter).await.expect("waiter 2"), Err(Fault::Busy));
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // 6. Coalesced waiter paused in its final `neighbours_stamp` after
        //    leader succeeded is rejected when `bump_binding_revision()` fires.
        let inner_drives = Arc::new(FixedDrives::default());
        inner_drives.set_neighbours_stamp("stamp-waiter");
        inner_drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/repo".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("n-w", "lib.rs", ResolvedNeighbourKind::Changed),
        );
        let waiter_entered = Arc::new(Notify::new());
        let waiter_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let wrapped_drives = Arc::new(WaiterStampDrives {
            inner: Arc::clone(&inner_drives),
            resolved: AtomicBool::new(false),
            hold_after_resolve: AtomicBool::new(false),
            waiter_entered: Arc::clone(&waiter_entered),
            waiter_gate: Arc::clone(&waiter_gate),
        });
        let fake = FakeCompanionServer::new(make_script());
        let switch = FakeSwitch::new(true);
        let clock = FakeClock::at(100_000);
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake.clone())),
            switch: Arc::new(switch),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(clock),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&wrapped_drives) as Arc<dyn Drives>,
        });
        companion.probe().await.expect("probe");
        companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 100)],
                    ..Snapshot::default()
                },
                100_000,
            );
            l.set_live(true, 100_000);
        });

        let hold_nf = fake.hold("neighbour_facts");
        let c1 = Arc::clone(&companion);
        let c2 = Arc::clone(&companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(fake.called("neighbour_facts", 1)).await;
        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        let waiter_entered_task = tokio::spawn(async move {
            waiter_entered.notified().await;
        });
        settle().await;
        wrapped_drives
            .hold_after_resolve
            .store(true, Ordering::Release);
        hold_nf.release();

        let leader_vm = soon(leader).await.expect("leader join").expect("leader ok");
        assert_eq!(leader_vm.nodes.len(), 1);
        soon(waiter_entered_task)
            .await
            .expect("waiter entered final stamp");

        inner_drives.bump_binding_revision();
        {
            let (m, cv) = &*waiter_gate;
            *lock(m) = true;
            cv.notify_all();
        }
        assert_eq!(
            soon(waiter).await.expect("waiter join"),
            Err(Fault::Busy),
            "binding_revision bump during waiter's final stamp must reject stale VM"
        );
    }

    /// S2: busy callers for a different thread (or within cooldown) return
    /// `Fault::Busy` without spawning blocking `neighbours_stamp` work, and
    /// deadline timeout cooperatively cancels a slow `neighbours_stamp` worker.
    #[tokio::test]
    async fn s2_busy_different_thread_skips_stamp_and_timeout_cancels_stamp_worker() {
        use std::sync::atomic::AtomicUsize;

        use keeper_testkit::companion::FixedDrives;

        struct CountingStampDrives {
            inner: Arc<FixedDrives>,
            stamp_calls: Arc<AtomicUsize>,
            slow_stamp: AtomicBool,
            slow_entered: watch::Sender<bool>,
            slow_exited: watch::Sender<bool>,
            slow_saw_cancelled: Arc<AtomicBool>,
        }

        impl Drives for CountingStampDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                self.inner.drives()
            }
            fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
                self.inner.keeps_path(id, path)
            }
            fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
                self.inner.session_template(title, date, stamp)
            }
            fn resolve_neighbours(
                &self,
                query: &NeighbourDriveQuery,
                expected_stamp: &str,
                cancelled: &AtomicBool,
            ) -> NeighbourDriveReply {
                self.inner
                    .resolve_neighbours(query, expected_stamp, cancelled)
            }
            fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
                self.stamp_calls.fetch_add(1, Ordering::SeqCst);
                if self.slow_stamp.load(Ordering::Acquire) {
                    self.slow_entered.send_replace(true);
                    let started = std::time::Instant::now();
                    while !cancelled.load(Ordering::Acquire)
                        && started.elapsed() < Duration::from_secs(5)
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    if cancelled.load(Ordering::Acquire) {
                        self.slow_saw_cancelled.store(true, Ordering::SeqCst);
                    }
                    self.slow_exited.send_replace(true);
                    return None;
                }
                self.inner.neighbours_stamp(cancelled)
            }
            fn binding_revision(&self) -> u64 {
                self.inner.binding_revision()
            }
        }

        let (entered_tx, mut entered_rx) = watch::channel(false);
        let (exited_tx, mut exited_rx) = watch::channel(false);
        let stamp_calls = Arc::new(AtomicUsize::new(0));
        let slow_saw_cancelled = Arc::new(AtomicBool::new(false));
        let drives = Arc::new(CountingStampDrives {
            inner: Arc::new(FixedDrives::default()),
            stamp_calls: Arc::clone(&stamp_calls),
            slow_stamp: AtomicBool::new(false),
            slow_entered: entered_tx,
            slow_exited: exited_tx,
            slow_saw_cancelled: Arc::clone(&slow_saw_cancelled),
        });

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("t2".to_owned(), NeighbourFacts::default());

        let fake = FakeCompanionServer::new(script);
        let switch = FakeSwitch::new(true);
        let clock = FakeClock::at(100_000);
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake.clone())),
            switch: Arc::new(switch),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(clock.clone()),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });
        companion.probe().await.expect("probe");
        companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 100), thread("t2", "p1", 100)],
                    ..Snapshot::default()
                },
                100_000,
            );
            l.set_live(true, 100_000);
        });

        // 1. Different thread while `t1` is in flight returns Busy without
        //    spawning `neighbours_stamp`.
        let hold_nf = fake.hold("neighbour_facts");
        let c1 = Arc::clone(&companion);
        let req1 = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(fake.called("neighbour_facts", 1)).await;
        assert_eq!(stamp_calls.load(Ordering::SeqCst), 1);

        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "t2")).await,
            Err(Fault::Busy)
        );
        assert_eq!(
            stamp_calls.load(Ordering::SeqCst),
            1,
            "busy caller for different in-flight thread must skip neighbours_stamp"
        );
        hold_nf.release();
        soon(req1).await.expect("req1 join").expect("req1 ok");

        // 2. Cold thread within global cooldown returns Busy without spawning stamp.
        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "t2")).await,
            Err(Fault::Busy)
        );
        assert_eq!(
            stamp_calls.load(Ordering::SeqCst),
            1,
            "cooldown-blocked cold thread must skip neighbours_stamp"
        );

        // 3. Slow `neighbours_stamp` worker observes cancellation on deadline timeout.
        clock.advance(GLOBAL_COOLDOWN_MS);
        drives.slow_stamp.store(true, Ordering::Release);
        let c2 = Arc::clone(&companion);
        let slow_req = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t2")).await });
        soon(entered_rx.wait_for(|&v| v))
            .await
            .expect("entered slow stamp");

        tokio::time::pause();
        tokio::time::advance(DEADLINE + Duration::from_millis(50)).await;
        assert_eq!(
            slow_req.await.expect("slow join"),
            Err(Fault::Unavailable(CompanionReason::Disk))
        );
        tokio::time::resume();
        soon(exited_rx.wait_for(|&v| v))
            .await
            .expect("slow stamp exited");
        assert!(
            slow_saw_cancelled.load(Ordering::SeqCst),
            "blocking neighbours_stamp worker must observe cancellation"
        );
    }

    /// S2: recent start records expire after 30 s even when completely idle
    /// (with no subsequent `neighbours()` calls), coalesced under one timer.
    #[tokio::test]
    async fn s2_idle_start_records_expire_without_activity() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("t2".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("t1");
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(state.starts.len(), 1);
            assert!(state.prune_scheduled);
        }

        // Record a second start 10 s later while the first timer is active.
        bench.clock.advance(10_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2");
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(state.starts.len(), 2);
            assert!(state.prune_scheduled);
        }

        // Pause Tokio time after blocking stamp/resolve work finishes, then
        // advance past t1's 30 s window with NO further calls: t1 expires, t2 stays.
        tokio::time::pause();
        bench.clock.advance(20_100);
        tokio::time::advance(Duration::from_millis(IDENTITY_COOLDOWN_MS + 200)).await;
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(state.starts.len(), 1);
            assert_eq!(state.starts[0].thread_id, "t2");
            assert!(state.prune_scheduled);
        }

        // Advance past t2's 30 s window with NO further calls: all starts expire.
        bench.clock.advance(10_100);
        tokio::time::advance(Duration::from_millis(10_200)).await;
        settle().await;
        tokio::time::resume();
        {
            let state = lock(&bench.companion.neighbours().state);
            assert!(
                state.starts.is_empty(),
                "start records must expire while idle"
            );
            assert!(!state.prune_scheduled);
        }
    }

    /// B3: an authoritative provider credential refusal (`Revoked` or
    /// `NotConnected`) on thread B immediately invalidates and fences warm
    /// cached thread A while the follower stays live and no status check runs;
    /// stray `WatchEvent::Live` does not reopen the fence, fresh grant checks
    /// do, and an old error for `gen_before` never fences a newer connection.
    #[tokio::test]
    async fn b3_provider_credential_refusal_fences_warm_cache_and_spares_newer_generation() {
        let make_script = || {
            let mut script = Script::connected();
            script.projects = vec![project("p1", Some("/drives/work/repo"))];
            script.threads = vec![thread("thread-a", "p1", 100), thread("thread-b", "p1", 100)];
            script.neighbour_facts.insert(
                "thread-a".to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 101,
                        url: "https://github.com/tgorka/keeper/pull/101".to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
            script
                .neighbour_facts
                .insert("thread-b".to_owned(), NeighbourFacts::default());
            script
        };

        for (error, expected_reason) in [
            (CompanionError::Revoked, CompanionReason::Revoked),
            (CompanionError::NotConnected, CompanionReason::NotConnected),
        ] {
            let bench = Bench::redacting(make_script(), Arc::new(Planted(Vec::new())));
            bench.clock.set(100_000);
            let running = bench.companion.start();
            soon(async {
                while !bench.companion.listing(|l| l.live()) {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await;
            bench.companion.probe().await.expect("probe");

            // Cache thread A at t = 0.
            let vm_a = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
                .await
                .expect("warm thread A");
            assert_eq!(vm_a.pulls.len(), 1);
            assert_eq!(bench.fake.neighbour_calls().len(), 1);

            // Advance past global cooldown (t = 6 s) while follower stays live
            // and NO status check runs; thread B fails with credential refusal.
            bench.clock.advance(6_000);
            bench.fake.fail_next("neighbour_facts", error);
            assert_eq!(
                neighbours(&bench.companion, input(ENVIRONMENT, "thread-b")).await,
                Err(Fault::Unavailable(expected_reason))
            );
            assert_eq!(bench.fake.neighbour_calls().len(), 2);
            assert!(
                bench.companion.listing(|l| l.live()),
                "follower remained live with no intervening status check"
            );

            // Immediately request thread A: must fail with the refusal and NOT
            // serve cached thread A.
            assert_eq!(
                neighbours(&bench.companion, input(ENVIRONMENT, "thread-a")).await,
                Err(Fault::Unavailable(expected_reason))
            );
            assert_eq!(
                bench.fake.neighbour_calls().len(),
                2,
                "fenced thread A must make zero server calls"
            );
            assert!(lock(&bench.companion.neighbours().state).cached.is_none());

            // A stray WatchEvent::Live must NOT reopen an authoritative credential fence.
            bench.fake.event(WatchEvent::Live { sequence: 1 });
            settle().await;
            assert_eq!(
                neighbours(&bench.companion, input(ENVIRONMENT, "thread-a")).await,
                Err(Fault::Unavailable(expected_reason))
            );

            // Fresh grant evidence via status (`GrantState::Valid`) reopens admission.
            let _ = status::status(&bench.companion).await;
            let reopened = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
                .await
                .expect("reopened after fresh grant verification");
            assert_eq!(reopened.pulls.len(), 1);

            bench.companion.stop(running).await;
        }

        // An old error from `gen_before` must NOT fence a newer connection generation.
        let bench = ready_bench(make_script(), Vec::new()).await;
        let gen_0 = bench.companion.connection_generation();
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
            .await
            .expect("warm A on gen 0");
        bench.clock.advance(6_000);

        let hold_nf = bench.fake.hold("neighbour_facts");
        let c = Arc::clone(&bench.companion);
        let old_b =
            tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "thread-b")).await });
        soon(bench.fake.called("neighbour_facts", 2)).await;

        // Reconnect bumps to `gen_1` before old B finishes.
        connect::connect(&bench.companion).await.expect("reconnect");
        let gen_1 = bench.companion.connection_generation();
        assert!(gen_1 > gen_0);
        hold_nf.release();

        assert_eq!(
            soon(old_b).await.expect("old b join"),
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(bench.companion.neighbours().fenced_reason(), None);

        // Warm A under `gen_1`, then verify a late fence for `gen_0` is ignored.
        let vm_gen1 = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
            .await
            .expect("warm A on gen 1");
        assert_eq!(vm_gen1.pulls.len(), 1);
        let calls_after_gen1 = bench.fake.neighbour_calls().len();
        assert!(
            !bench.companion.neighbours().fence_and_clear_for_generation(
                &bench.companion,
                gen_0,
                CompanionReason::Revoked
            )
        );
        assert_eq!(bench.companion.neighbours().fenced_reason(), None);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
                .await
                .expect("gen 1 cache hit preserved"),
            vm_gen1
        );
        assert_eq!(bench.fake.neighbour_calls().len(), calls_after_gen1);
    }

    /// B4: three-response sequence proving monotonic `archive_floor` per
    /// listing epoch independent of `behind`:
    /// held seq 10 archive (with X + unique project P10) -> `RowGone(X, 11)`
    /// -> seq 11 refresh omitting X (retiring X's fence) -> `RowGone(Y, 12)`
    /// failing refresh (`behind = true`) -> delayed seq 10 arrives in same
    /// epoch -> discarded (`ArchiveSet::Stale`), `behind` stays `true`, X is
    /// not resurrected, P10 is not added, `neighbours(X)` is refused -> fresh
    /// seq 12 omitting X and Y -> `ArchiveSet::Kept`, `behind` clears, X stays
    /// absent.
    #[tokio::test]
    async fn b4_archive_floor_blocks_delayed_older_archive_after_failed_refresh() {
        use std::collections::VecDeque;

        use keeper_ports::companion::{
            Archived, BoxFuture, BoxStream, CompanionServer, Cursor, Grant, Organize, Page,
            ServerFacts, ThreadWatchEvent, Transcript, WindowCode, WindowPlace, WindowSession,
            WindowTarget, WorkflowsWatchEvent,
        };
        use keeper_testkit::companion::FixedDrives;
        use tokio::sync::{mpsc, oneshot};

        struct ScriptedArchiveServer {
            inner: FakeCompanionServer,
            call_tx: mpsc::UnboundedSender<usize>,
            call_count: AtomicU64,
            replies: Mutex<VecDeque<oneshot::Receiver<Result<Archived, CompanionError>>>>,
        }

        impl CompanionServer for ScriptedArchiveServer {
            fn probe(&self) -> BoxFuture<'_, Result<ServerFacts, CompanionError>> {
                self.inner.probe()
            }
            fn snapshot(&self) -> BoxFuture<'_, Result<Snapshot, CompanionError>> {
                self.inner.snapshot()
            }
            fn watch(&self, sequence: u64) -> BoxStream<'static, WatchEvent> {
                self.inner.watch(sequence)
            }
            fn archived(&self) -> BoxFuture<'_, Result<Archived, CompanionError>> {
                let n = usize::try_from(self.call_count.fetch_add(1, Ordering::SeqCst) + 1)
                    .unwrap_or(usize::MAX);
                let _ = self.call_tx.send(n);
                let rx = lock(&self.replies).pop_front();
                match rx {
                    Some(rx) => {
                        Box::pin(
                            async move { rx.await.unwrap_or(Err(CompanionError::Unreachable)) },
                        )
                    }
                    None => self.inner.archived(),
                }
            }
            fn older_settled(
                &self,
                cursor: Option<Cursor>,
                limit: u32,
            ) -> BoxFuture<'_, Result<Page, CompanionError>> {
                self.inner.older_settled(cursor, limit)
            }
            fn transcript(
                &self,
                thread_id: &str,
                cursor: Option<Cursor>,
            ) -> BoxFuture<'_, Result<Transcript, CompanionError>> {
                self.inner.transcript(thread_id, cursor)
            }
            fn organize(
                &self,
                thread_id: &str,
                change: Organize,
            ) -> BoxFuture<'_, Result<(), CompanionError>> {
                self.inner.organize(thread_id, change)
            }
            fn watch_thread(&self, thread_id: &str) -> BoxStream<'static, ThreadWatchEvent> {
                self.inner.watch_thread(thread_id)
            }
            fn send_message(
                &self,
                thread_id: &str,
                command_id: &str,
                message_id: &str,
                text: &str,
            ) -> BoxFuture<'_, Result<u64, CompanionError>> {
                self.inner
                    .send_message(thread_id, command_id, message_id, text)
            }
            fn stop_thread(
                &self,
                thread_id: &str,
                command_id: &str,
            ) -> BoxFuture<'_, Result<u64, CompanionError>> {
                self.inner.stop_thread(thread_id, command_id)
            }
            fn watch_workflows(&self) -> BoxStream<'static, WorkflowsWatchEvent> {
                self.inner.watch_workflows()
            }
            fn answer_workflow_question(
                &self,
                run_id: &str,
                name: &str,
                choice: &str,
                reason: Option<&str>,
            ) -> BoxFuture<'_, Result<(), CompanionError>> {
                self.inner
                    .answer_workflow_question(run_id, name, choice, reason)
            }
            fn cancel_workflow_run(
                &self,
                run_id: &str,
                reason: Option<&str>,
            ) -> BoxFuture<'_, Result<(), CompanionError>> {
                self.inner.cancel_workflow_run(run_id, reason)
            }
            fn start_workflow(
                &self,
                workflow: &str,
                idempotency_key: &str,
                input_json: &str,
            ) -> BoxFuture<'_, Result<String, CompanionError>> {
                self.inner
                    .start_workflow(workflow, idempotency_key, input_json)
            }
            fn issue(&self) -> BoxFuture<'_, Result<Grant, CompanionError>> {
                self.inner.issue()
            }
            fn check(&self) -> BoxFuture<'_, Result<GrantState, CompanionError>> {
                self.inner.check()
            }
            fn revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
                self.inner.revoke()
            }
            fn window_place(
                &self,
                target: WindowTarget,
            ) -> BoxFuture<'_, Result<WindowPlace, CompanionError>> {
                self.inner.window_place(target)
            }
            fn window_session(&self) -> BoxFuture<'_, Result<WindowSession, CompanionError>> {
                self.inner.window_session()
            }
            fn window_code(&self) -> BoxFuture<'_, Result<WindowCode, CompanionError>> {
                self.inner.window_code()
            }
            fn window_revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
                self.inner.window_revoke()
            }
            fn neighbour_facts(
                &self,
                expected_environment_id: &str,
                thread_id: &str,
                expected_project_id: &str,
                deadline: Duration,
                still_eligible: Arc<dyn Fn() -> bool + Send + Sync>,
            ) -> BoxFuture<'_, Result<NeighbourFacts, CompanionError>> {
                self.inner.neighbour_facts(
                    expected_environment_id,
                    thread_id,
                    expected_project_id,
                    deadline,
                    still_eligible,
                )
            }
        }

        let row_x = ThreadRecord {
            archived_at_ms: Some(10),
            ..thread("x", "p10", 10)
        };
        let p10 = project("p10", Some("/drives/work/p10"));
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("y", "p1", 100)];
        script.neighbour_facts.insert(
            "x".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 10,
                    url: "https://github.com/tgorka/keeper/pull/10".to_owned(),
                    at_ms: 10,
                }],
                ..NeighbourFacts::default()
            },
        );

        let fake = FakeCompanionServer::new(script);
        let (call_tx, mut call_rx) = mpsc::unbounded_channel();
        let (tx1, rx1) = oneshot::channel();
        let (tx2, rx2) = oneshot::channel();
        let (tx3, rx3) = oneshot::channel();
        let (tx4, rx4) = oneshot::channel();
        let server = Arc::new(ScriptedArchiveServer {
            inner: fake.clone(),
            call_tx,
            call_count: AtomicU64::new(0),
            replies: Mutex::new(VecDeque::from([rx1, rx2, rx3, rx4])),
        });
        let companion = Companion::new(Lent {
            server: Some(server as Arc<dyn CompanionServer>),
            switch: Arc::new(FakeSwitch::new(true)),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(FakeClock::at(100_000)),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::new(FixedDrives::default()),
        });

        let running = companion.start();
        soon(async {
            while !companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        companion.probe().await.expect("probe");
        let epoch = companion.index().epoch();
        assert!(companion.listing(|l| l.project("p10").is_none()));

        // 1. Hold first-page archive RPC #1 (will reply at seq 10 with X + P10).
        let c = Arc::clone(&companion);
        let delayed_page = tokio::spawn(async move {
            index::threads(
                &c,
                ThreadsInput {
                    shelf: Shelf::Archived,
                    cursor: None,
                    limit: Some(50),
                    machines: None,
                },
            )
            .await
        });
        assert_eq!(soon(call_rx.recv()).await, Some(1));

        // 2. Apply RowGone(X, 11) and deliver refresh #2 at seq 11 omitting X
        //    (retiring X's fence while advancing archive_floor to 11).
        fake.event(WatchEvent::Changed {
            sequence: 11,
            change: Change::RowGone("x".to_owned()),
        });
        assert_eq!(soon(call_rx.recv()).await, Some(2));
        tx2.send(Ok(Archived {
            sequence: 11,
            projects: Vec::new(),
            threads: Vec::new(),
        }))
        .expect("send seq 11");
        soon(async {
            while companion.index().archive_read() != (true, false) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        assert!(companion.index().archived("x").is_none());

        // 3. Apply RowGone(Y, 12) whose refresh #3 fails -> marks archive behind
        //    and advances archive_floor to 12.
        fake.event(WatchEvent::Changed {
            sequence: 12,
            change: Change::RowGone("y".to_owned()),
        });
        assert_eq!(soon(call_rx.recv()).await, Some(3));
        tx3.send(Err(CompanionError::Unreachable))
            .expect("send failed refresh");
        soon(async {
            while companion.index().archive_read() != (true, true) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        // 4. Now deliver delayed seq 10 response (containing X + unique project P10)
        //    in the SAME epoch -> must be discarded as Stale!
        assert_eq!(companion.index().epoch(), epoch);
        tx1.send(Ok(Archived {
            sequence: 10,
            projects: vec![p10],
            threads: vec![row_x.clone()],
        }))
        .expect("send delayed seq 10");
        assert_eq!(
            soon(delayed_page).await.expect("delayed page join"),
            Err(Fault::Unavailable(CompanionReason::NotRunning))
        );
        assert_eq!(
            companion.index().archive_read(),
            (true, true),
            "behind must stay true after discarding stale seq 10 archive"
        );
        assert!(
            companion.index().archived("x").is_none(),
            "X must not be resurrected by delayed seq 10 archive"
        );
        assert!(
            companion.listing(|l| l.project("p10").is_none()),
            "unique project P10 from discarded archive must not enter listing"
        );
        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "x")).await,
            Err(Fault::UnknownThread)
        );
        assert!(fake.neighbour_calls().is_empty());
        assert_eq!(
            companion
                .index()
                .set_archive_checked(epoch, 10, vec![row_x]),
            index::ArchiveSet::Stale
        );

        // 5. Deliver fresh seq 12 omitting X and Y -> ArchiveSet::Kept, behind
        //    clears, and X stays absent.
        let c = Arc::clone(&companion);
        let fresh_page = tokio::spawn(async move {
            index::threads(
                &c,
                ThreadsInput {
                    shelf: Shelf::Archived,
                    cursor: None,
                    limit: Some(50),
                    machines: None,
                },
            )
            .await
        });
        assert_eq!(soon(call_rx.recv()).await, Some(4));
        tx4.send(Ok(Archived {
            sequence: 12,
            projects: Vec::new(),
            threads: Vec::new(),
        }))
        .expect("send fresh seq 12");
        let page = soon(fresh_page)
            .await
            .expect("fresh page join")
            .expect("fresh archive page");
        assert!(page.rows.is_empty());
        assert_eq!(companion.index().archive_read(), (true, false));
        assert!(companion.index().archived("x").is_none());
        assert!(companion.index().archived("y").is_none());
        assert!(companion.listing(|l| l.project("p10").is_none()));
        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "x")).await,
            Err(Fault::UnknownThread)
        );
        assert_eq!(
            companion.index().set_archive_checked(epoch, 12, Vec::new()),
            index::ArchiveSet::Kept
        );

        companion.stop(running).await;
    }

    /// B5: `valid_base` rejects non-canonical dot, empty, and trailing-slash
    /// segments (`/drives/work/./repo`, `/drives/work//repo`, `/drives/work/repo/`)
    /// for both explicit worktrees (`partial = true` + 0 files, keeping PRs
    /// and notes) and project `workspace_root` (0 files).
    #[tokio::test]
    async fn b5_rejects_non_canonical_dot_empty_and_trailing_slash_bases() {
        assert!(valid_base("/drives/work/repo"));
        assert!(valid_base("/drives/work/.worktrees/wt-1"));
        assert!(valid_base("/"));
        for bad in [
            "/drives/work/./repo",
            "/drives/work//repo",
            "/drives/work/repo/",
            "/drives/work/../repo",
            "/drives/work/repo/.",
            "//drives/work/repo",
            "/.",
            "/..",
        ] {
            assert!(!valid_base(bad), "expected valid_base({bad:?}) == false");
        }

        let cases = [
            ("dot", "/drives/work/./repo"),
            ("empty", "/drives/work//repo"),
            ("trail", "/drives/work/repo/"),
        ];
        let mut script = Script::connected();
        script.projects = vec![project("p-clean", Some("/drives/work/main-repo"))];
        for (tag, bad) in cases {
            let pid = format!("p-ws-{tag}");
            script.projects.push(project(&pid, Some(bad)));
            let tid_wt = format!("t-wt-{tag}");
            let tid_ws = format!("t-ws-{tag}");
            script.threads.push(thread(&tid_wt, "p-clean", 100));
            script.threads.push(thread(&tid_ws, &pid, 100));
            script.neighbour_facts.insert(
                tid_wt,
                NeighbourFacts {
                    worktree: WorktreeBase::Explicit(bad.to_owned()),
                    checkpoint_files: vec![
                        NeighbourCheckpointFile {
                            scope_cwd: bad.to_owned(),
                            path: "src/lib.rs".to_owned(),
                            at_ms: 100,
                        },
                        NeighbourCheckpointFile {
                            scope_cwd: "/drives/work/main-repo".to_owned(),
                            path: "src/lib.rs".to_owned(),
                            at_ms: 99,
                        },
                    ],
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 77,
                        url: "https://github.com/tgorka/keeper/pull/77".to_owned(),
                        at_ms: 100,
                    }],
                    note_tokens: vec![NeighbourNoteToken {
                        token: "keeper://d/work/node/n1".to_owned(),
                        at_ms: 100,
                    }],
                    explicit_subjects: Vec::new(),
                    subjects_partial: false,
                    partial: false,
                },
            );
            script.neighbour_facts.insert(
                tid_ws,
                NeighbourFacts {
                    worktree: WorktreeBase::Absent,
                    checkpoint_files: vec![NeighbourCheckpointFile {
                        scope_cwd: bad.to_owned(),
                        path: "src/lib.rs".to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        }

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/main-repo".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved("f-main", "lib.rs", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n1".to_owned(),
                },
            },
            resolved("n1", "Design Note", ResolvedNeighbourKind::Note),
        );
        for (_, bad) in cases {
            bench.drives.resolve_file(
                NeighbourFileRequest {
                    base: bad.to_owned(),
                    relative_path: "src/lib.rs".to_owned(),
                },
                resolved("f-bad", "lib.rs", ResolvedNeighbourKind::Changed),
            );
        }

        for (tag, bad) in cases {
            let wt_facts = NeighbourFacts {
                worktree: WorktreeBase::Explicit(bad.to_owned()),
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: bad.to_owned(),
                    path: "src/lib.rs".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            };
            let (q_wt, _, partial_wt) =
                evaluate_facts(&bench.companion, &wt_facts, Some("/drives/work/main-repo"));
            assert!(q_wt.files.is_empty(), "explicit {bad}: must emit 0 files");
            assert!(partial_wt, "explicit {bad}: must set partial = true");

            let ws_facts = NeighbourFacts {
                worktree: WorktreeBase::Absent,
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: bad.to_owned(),
                    path: "src/lib.rs".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            };
            let (q_ws, _, _) = evaluate_facts(&bench.companion, &ws_facts, Some(bad));
            assert!(
                q_ws.files.is_empty(),
                "workspace_root {bad}: must emit 0 files"
            );

            bench.clock.advance(GLOBAL_COOLDOWN_MS);
            let vm_wt = neighbours(&bench.companion, input(ENVIRONMENT, &format!("t-wt-{tag}")))
                .await
                .expect("explicit bad base");
            assert!(vm_wt.partial, "explicit {bad}: vm.partial must be true");
            assert!(
                !vm_wt
                    .nodes
                    .iter()
                    .any(|n| n.kind == NeighbourNodeKind::Changed),
                "explicit {bad}: must suppress all files"
            );
            assert_eq!(vm_wt.nodes.len(), 1);
            assert_eq!(vm_wt.nodes[0].node_id, "n1");
            assert_eq!(vm_wt.pulls.len(), 1);

            bench.clock.advance(GLOBAL_COOLDOWN_MS);
            let vm_ws = neighbours(&bench.companion, input(ENVIRONMENT, &format!("t-ws-{tag}")))
                .await
                .expect("workspace_root bad base");
            assert!(
                vm_ws.nodes.is_empty(),
                "workspace_root {bad}: must suppress all files"
            );
        }
    }

    /// B3: when archived thread B is held in `neighbour_facts` and a same-epoch
    /// first-page archive refresh either omits B or replaces B's freshness
    /// fields before `Revoked` arrives, both B's leader and coalesced waiter
    /// preserve `UnknownThread` / `Busy` while warm cached thread A is still
    /// evicted and fenced (zero transport calls, stays fenced across
    /// `unfence_transient`, reopens only on confirmed fresh grant authority).
    /// A newer connection generation is spared.
    #[tokio::test]
    async fn b3_archived_b_omission_and_replacement_still_fence_warm_a_on_revoked() {
        let make_script = || {
            let mut script = Script::connected();
            script.projects = vec![project("p1", Some("/drives/work/repo"))];
            script.threads = vec![thread("thread-a", "p1", 100)];
            script.archived = vec![ThreadRecord {
                archived_at_ms: Some(100),
                ..thread("thread-b", "p1", 100)
            }];
            script.neighbour_facts.insert(
                "thread-a".to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 201,
                        url: "https://github.com/tgorka/keeper/pull/201".to_owned(),
                        at_ms: 100,
                    }],
                    ..NeighbourFacts::default()
                },
            );
            script
                .neighbour_facts
                .insert("thread-b".to_owned(), NeighbourFacts::default());
            script
        };

        for (replace_instead_of_omit, expected_b_fault) in
            [(false, Fault::UnknownThread), (true, Fault::Busy)]
        {
            let bench = ready_bench(make_script(), Vec::new()).await;

            // Load the first-page archive so archived thread B is cached and current.
            let initial_archive = index::threads(
                &bench.companion,
                ThreadsInput {
                    shelf: Shelf::Archived,
                    cursor: None,
                    limit: Some(50),
                    machines: None,
                },
            )
            .await
            .expect("initial archive");
            assert_eq!(initial_archive.rows.len(), 1);
            assert_eq!(initial_archive.rows[0].id, "thread-b");
            let epoch_before = bench.companion.index().epoch();

            // 1. Warm active thread A at t = 0.
            let vm_a = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
                .await
                .expect("warm thread A");
            assert_eq!(vm_a.pulls.len(), 1);
            assert_eq!(bench.fake.neighbour_calls().len(), 1);

            // 2. Advance 6 s, start archived thread B (leader + coalesced waiter)
            //    and hold the provider call.
            bench.clock.advance(6_000);
            let hold_nf = bench.fake.hold("neighbour_facts");
            let c_leader = Arc::clone(&bench.companion);
            let leader_b =
                tokio::spawn(
                    async move { neighbours(&c_leader, input(ENVIRONMENT, "thread-b")).await },
                );
            soon(bench.fake.called("neighbour_facts", 2)).await;

            let c_waiter = Arc::clone(&bench.companion);
            let waiter_b =
                tokio::spawn(
                    async move { neighbours(&c_waiter, input(ENVIRONMENT, "thread-b")).await },
                );
            soon(async {
                while lock(&bench.companion.neighbours().state)
                    .in_flight
                    .as_ref()
                    .map_or(0, |active| active.waiters.load(Ordering::SeqCst))
                    < 1
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await;
            settle().await;

            // 3. While B is held, run a successful first-page archive refresh
            //    in the same listing epoch that omits B or replaces B's
            //    freshness fields (`updated_at_ms`).
            if replace_instead_of_omit {
                bench.fake.script(|s| {
                    s.archived = vec![ThreadRecord {
                        archived_at_ms: Some(100),
                        ..thread("thread-b", "p1", 200)
                    }];
                });
            } else {
                bench.fake.script(|s| s.archived.clear());
            }
            let refreshed = index::threads(
                &bench.companion,
                ThreadsInput {
                    shelf: Shelf::Archived,
                    cursor: None,
                    limit: Some(50),
                    machines: None,
                },
            )
            .await
            .expect("refresh archive");
            assert_eq!(bench.companion.index().epoch(), epoch_before);
            if replace_instead_of_omit {
                assert_eq!(refreshed.rows.len(), 1);
                assert_eq!(
                    bench
                        .companion
                        .index()
                        .archived("thread-b")
                        .expect("replaced B")
                        .updated_at_ms,
                    200
                );
            } else {
                assert!(refreshed.rows.is_empty());
                assert!(bench.companion.index().archived("thread-b").is_none());
            }

            // 4. Deliver `Revoked` for held B.
            bench
                .fake
                .fail_next("neighbour_facts", CompanionError::Revoked);
            hold_nf.release();

            assert_eq!(
                soon(leader_b).await.expect("leader join"),
                Err(expected_b_fault.clone())
            );
            assert_eq!(
                soon(waiter_b).await.expect("waiter join"),
                Err(expected_b_fault)
            );

            // 5. Warm A must already be evicted and fenced: zero transport calls,
            //    unaffected by `unfence_transient`, reopened only by fresh grant
            //    authority (`unfence`).
            assert!(lock(&bench.companion.neighbours().state).cached.is_none());
            assert_eq!(
                bench.companion.neighbours().fenced_reason(),
                Some(CompanionReason::Revoked)
            );
            assert_eq!(
                neighbours(&bench.companion, input(ENVIRONMENT, "thread-a")).await,
                Err(Fault::Unavailable(CompanionReason::Revoked))
            );
            assert_eq!(
                bench.fake.neighbour_calls().len(),
                2,
                "fenced thread A must make zero transport calls"
            );

            bench.companion.neighbours().unfence_transient();
            assert_eq!(
                neighbours(&bench.companion, input(ENVIRONMENT, "thread-a")).await,
                Err(Fault::Unavailable(CompanionReason::Revoked))
            );
            assert_eq!(
                bench.fake.neighbour_calls().len(),
                2,
                "unfence_transient must not reopen authoritative Revoked fence"
            );

            let _ = status::status(&bench.companion).await;
            let reopened = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
                .await
                .expect("reopened after fresh grant authority");
            assert_eq!(reopened, vm_a);
            assert_eq!(bench.fake.neighbour_calls().len(), 3);
        }

        // 6. Newer-generation guard: if connection generation bumped before B's
        //    `Revoked` arrived, the newer generation must NOT be fenced.
        let bench = ready_bench(make_script(), Vec::new()).await;
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Archived,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("initial archive");
        let gen_0 = bench.companion.connection_generation();
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
            .await
            .expect("warm A on gen 0");
        bench.clock.advance(6_000);

        let hold_nf = bench.fake.hold("neighbour_facts");
        let c = Arc::clone(&bench.companion);
        let old_b =
            tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "thread-b")).await });
        soon(bench.fake.called("neighbour_facts", 2)).await;

        bench.fake.script(|s| s.archived.clear());
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Archived,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("refresh archive");

        // Bump connection generation directly before releasing `Revoked` so
        // `old_b` actually reaches `fence_and_clear_for_generation_with_outcome`
        // with a stale `gen_before` against `gen_1`.
        bench
            .companion
            .connection_gen
            .fetch_add(1, Ordering::SeqCst);
        let gen_1 = bench.companion.connection_generation();
        assert!(gen_1 > gen_0);
        bench
            .fake
            .fail_next("neighbour_facts", CompanionError::Revoked);
        hold_nf.release();

        assert_eq!(
            soon(old_b).await.expect("old b join"),
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(bench.companion.neighbours().fenced_reason(), None);

        bench.clock.advance(IDENTITY_COOLDOWN_MS);
        let vm_gen1 = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
            .await
            .expect("warm A on gen 1");
        let calls_after_gen1 = bench.fake.neighbour_calls().len();
        let dummy_owner = Arc::new(AtomicBool::new(false));
        assert!(!bench
            .companion
            .neighbours()
            .fence_and_clear_for_generation_with_outcome(
                &bench.companion,
                gen_0,
                CompanionReason::Revoked,
                Some((&dummy_owner, Fault::UnknownThread)),
            ));
        assert_eq!(bench.companion.neighbours().fenced_reason(), None);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
                .await
                .expect("gen 1 warm cache preserved"),
            vm_gen1
        );
        assert_eq!(bench.fake.neighbour_calls().len(), calls_after_gen1);
    }

    /// S2: pausing the very first cold `neighbours_stamp` call reserves the
    /// single stamp slot before spawning; concurrent cold calls for different
    /// threads fail `Fault::Busy` immediately without spawning extra stamp
    /// walks, identical cold callers coalesce onto the single paused stamp,
    /// and cold admission completes with 1 `neighbours_stamp` and 1 provider
    /// call.
    #[tokio::test]
    async fn s2_paused_first_stamp_refuses_different_threads_and_coalesces_identical_callers() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::{Condvar, PoisonError};

        use keeper_testkit::companion::FixedDrives;
        use tokio::sync::Notify;

        struct PausedFirstStampDrives {
            inner: Arc<FixedDrives>,
            stamp_calls: Arc<AtomicUsize>,
            entered: Arc<Notify>,
            gate: Arc<(Mutex<bool>, Condvar)>,
        }

        impl Drives for PausedFirstStampDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                self.inner.drives()
            }
            fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
                self.inner.keeps_path(id, path)
            }
            fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
                self.inner.session_template(title, date, stamp)
            }
            fn resolve_neighbours(
                &self,
                query: &NeighbourDriveQuery,
                expected_stamp: &str,
                cancelled: &AtomicBool,
            ) -> NeighbourDriveReply {
                self.inner
                    .resolve_neighbours(query, expected_stamp, cancelled)
            }
            fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
                let call = self.stamp_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    self.entered.notify_one();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released && !cancelled.load(Ordering::Acquire) {
                        let (next, _) = cv
                            .wait_timeout(released, Duration::from_millis(10))
                            .unwrap_or_else(PoisonError::into_inner);
                        released = next;
                    }
                    if cancelled.load(Ordering::Acquire) {
                        return None;
                    }
                }
                self.inner.neighbours_stamp(cancelled)
            }
            fn binding_revision(&self) -> u64 {
                self.inner.binding_revision()
            }
        }

        let stamp_calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let inner_drives = Arc::new(FixedDrives::default());
        inner_drives.set_neighbours_stamp("stamp-cold");
        let drives = Arc::new(PausedFirstStampDrives {
            inner: Arc::clone(&inner_drives),
            stamp_calls: Arc::clone(&stamp_calls),
            entered: Arc::clone(&entered),
            gate: Arc::clone(&gate),
        });

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t-a", "p1", 100),
            thread("t-b", "p1", 100),
            thread("t-c", "p1", 100),
        ];
        script.neighbour_facts.insert(
            "t-a".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 301,
                    url: "https://github.com/tgorka/keeper/pull/301".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("t-b".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("t-c".to_owned(), NeighbourFacts::default());

        let fake = FakeCompanionServer::new(script);
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake.clone())),
            switch: Arc::new(FakeSwitch::new(true)),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(FakeClock::at(100_000)),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });
        companion.probe().await.expect("probe");
        companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![
                        thread("t-a", "p1", 100),
                        thread("t-b", "p1", 100),
                        thread("t-c", "p1", 100),
                    ],
                    ..Snapshot::default()
                },
                100_000,
            );
            l.set_live(true, 100_000);
        });

        // Hold `neighbour_facts` so we can verify cold-admission stamp count
        // before post-wait verification stamps run.
        let hold_nf = fake.hold("neighbour_facts");

        // 1. Launch first cold caller for `t-a` and wait until its stamp is paused.
        let c1 = Arc::clone(&companion);
        let a1 = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t-a")).await });
        soon(entered.notified()).await;
        assert_eq!(stamp_calls.load(Ordering::SeqCst), 1);

        // 2. While the first stamp is paused, different cold threads fail `Busy`
        //    immediately without spawning extra `neighbours_stamp` work.
        let (res_b1, res_c1, res_b2) = tokio::join!(
            neighbours(&companion, input(ENVIRONMENT, "t-b")),
            neighbours(&companion, input(ENVIRONMENT, "t-c")),
            neighbours(&companion, input(ENVIRONMENT, "t-b")),
        );
        assert_eq!(res_b1, Err(Fault::Busy));
        assert_eq!(res_c1, Err(Fault::Busy));
        assert_eq!(res_b2, Err(Fault::Busy));
        assert_eq!(
            stamp_calls.load(Ordering::SeqCst),
            1,
            "different cold threads during paused first stamp must not spawn neighbours_stamp"
        );

        // 3. Launch multiple identical cold callers for `t-a`: they coalesce onto
        //    the single paused stamp without spawning extra blocking walks.
        let c2 = Arc::clone(&companion);
        let c3 = Arc::clone(&companion);
        let a2 = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t-a")).await });
        let a3 = tokio::spawn(async move { neighbours(&c3, input(ENVIRONMENT, "t-a")).await });
        soon(async {
            while lock(&companion.neighbours().state)
                .stamp_in_flight
                .as_ref()
                .map_or(0, |sf| sf.waiters.load(Ordering::SeqCst))
                < 2
            {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        settle().await;
        assert_eq!(
            stamp_calls.load(Ordering::SeqCst),
            1,
            "identical cold callers must coalesce onto the single paused stamp"
        );

        // 4. Release the paused stamp: cold admission transitions atomically into
        //    1 `in_flight` provider call and 2 coalesced waiters with 1 total
        //    cold-admission `neighbours_stamp` invocation.
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        soon(fake.called("neighbour_facts", 1)).await;
        soon(async {
            while lock(&companion.neighbours().state)
                .in_flight
                .as_ref()
                .map_or(0, |active| active.waiters.load(Ordering::SeqCst))
                < 2
            {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        settle().await;
        assert_eq!(
            stamp_calls.load(Ordering::SeqCst),
            1,
            "cold admission across leader and identical callers must invoke neighbours_stamp once"
        );
        assert_eq!(
            fake.neighbour_calls().len(),
            1,
            "cold admission must invoke neighbour_facts once"
        );
        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "t-b")).await,
            Err(Fault::Busy)
        );
        assert_eq!(stamp_calls.load(Ordering::SeqCst), 1);

        // 5. Release the provider call: all three callers succeed with the same VM
        //    from the single provider call.
        hold_nf.release();
        let vm1 = soon(a1).await.expect("a1 join").expect("a1 ok");
        let vm2 = soon(a2).await.expect("a2 join").expect("a2 ok");
        let vm3 = soon(a3).await.expect("a3 join").expect("a3 ok");
        assert_eq!(vm1.pulls.len(), 1);
        assert_eq!(vm2, vm1);
        assert_eq!(vm3, vm1);
        assert_eq!(fake.neighbour_calls().len(), 1);
    }

    /// S2: idle pruning wakes at the strict 30,000 ms boundary (never
    /// 30,100 ms): records remain present at 29,999 ms and are pruned at
    /// exactly `IDENTITY_COOLDOWN_MS` (30,000 ms) with no further activity.
    #[tokio::test]
    async fn s2_idle_start_records_prune_at_strict_30s_boundary() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("t2".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("t1");
        bench.clock.advance(10_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2");
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(state.starts.len(), 2);
            assert!(state.prune_scheduled);
        }

        // Pause Tokio time once blocking stamp/resolve work finishes, then
        // synchronize the idle timer onto paused time right before t1 expires so
        // t2's remaining 10,000 ms sleep starts at a paused instant.
        tokio::time::pause();
        bench.clock.advance(19_999);
        tokio::time::advance(Duration::from_millis(IDENTITY_COOLDOWN_MS + 1)).await;
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(
                state.starts.len(),
                2,
                "t1 must not be pruned at age 29,999 ms"
            );
        }

        // Crossing age 30,000 ms for t1 prunes t1 and schedules t2 for its
        // exact remaining 10,000 ms (no +100 ms slack).
        bench.clock.advance(1);
        tokio::time::advance(Duration::from_millis(2)).await;
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(state.starts.len(), 1);
            assert_eq!(state.starts[0].thread_id, "t2");
            assert!(state.prune_scheduled);
        }

        // At t2 age 29,999 ms (9,999 ms elapsed since t1 pruned): still present.
        bench.clock.advance(9_999);
        tokio::time::advance(Duration::from_millis(9_999)).await;
        settle().await;
        {
            let state = lock(&bench.companion.neighbours().state);
            assert_eq!(
                state.starts.len(),
                1,
                "t2 must still be retained at age 29,999 ms"
            );
            assert!(state.prune_scheduled);
        }

        // At exact 30,000 ms age (10,001 ms total including 1 ms timer-wheel
        // tick rounding, well below the removed 100 ms slack): pruned.
        bench.clock.advance(1);
        tokio::time::advance(Duration::from_millis(2)).await;
        settle().await;
        tokio::time::resume();
        {
            let state = lock(&bench.companion.neighbours().state);
            assert!(
                state.starts.is_empty(),
                "t2 must be pruned at exact IDENTITY_COOLDOWN_MS (30,000 ms)"
            );
            assert!(!state.prune_scheduled);
        }
    }

    /// B3: a delayed positive `status::status` (`GrantState::Valid`) that began
    /// before an intervening authoritative refusal must not clear that later
    /// refusal's fence when it finishes; only a fresh `status::status` initiated
    /// after the refusal reopens admission.
    #[tokio::test]
    async fn b3_delayed_positive_status_check_does_not_clear_later_refusal_fence() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("thread-a", "p1", 100), thread("thread-b", "p1", 100)];
        script.neighbour_facts.insert(
            "thread-a".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 205,
                    url: "https://github.com/tgorka/keeper/pull/205".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("thread-b".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;

        // Warm thread A first so we also prove the refusal evicts warm cache.
        let vm_a = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
            .await
            .expect("warm thread A");
        assert_eq!(vm_a.pulls.len(), 1);
        assert_eq!(bench.fake.neighbour_calls().len(), 1);
        bench.clock.advance(GLOBAL_COOLDOWN_MS);

        // 1. Start `status::status` while `server.check()` is held (positive
        //    `GrantState::Valid` queued in `Script::connected()`).
        let well = bench.companion.notices().well();
        let hold_check = bench.fake.hold("check");
        let c_status = Arc::clone(&bench.companion);
        let delayed_status = tokio::spawn(async move { status::status(&c_status).await });
        soon(bench.fake.called("check", 1)).await;

        // 2. While that earlier positive check is in flight, a concurrent
        //    neighbours call receives `NotConnected` and fences admission.
        bench
            .fake
            .fail_next("neighbour_facts", CompanionError::NotConnected);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "thread-b")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 2);
        assert_eq!(
            bench.companion.neighbours().fenced_reason(),
            Some(CompanionReason::NotConnected)
        );
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // 3. Release the earlier held positive `status::status` and let it finish:
        //    it must NOT clear the later refusal fence or signal `found_well`.
        hold_check.release();
        let delayed = soon(delayed_status).await.expect("delayed status join");
        assert!(delayed.connected);
        assert_eq!(
            bench.companion.neighbours().fenced_reason(),
            Some(CompanionReason::NotConnected)
        );
        assert!(
            !well.has_changed().expect("well channel open"),
            "delayed positive check must not emit found_well after a later refusal"
        );

        // 4. Admission stays fenced with ZERO transport calls.
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "thread-a")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "thread-b")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(
            bench.fake.neighbour_calls().len(),
            2,
            "fenced admission must make zero transport calls after delayed positive status"
        );

        // 5. A fresh `status::status` initiated AFTER the refusal reopens
        //    admission and lets the next neighbours call succeed.
        let fresh = status::status(&bench.companion).await;
        assert!(fresh.connected);
        assert_eq!(bench.companion.neighbours().fenced_reason(), None);
        assert!(well.has_changed().expect("well channel open"));

        let reopened = neighbours(&bench.companion, input(ENVIRONMENT, "thread-a"))
            .await
            .expect("reopened after fresh post-refusal status");
        assert_eq!(reopened, vm_a);
        assert_eq!(bench.fake.neighbour_calls().len(), 3);
    }

    /// S2: when a blocking `neighbours_stamp` worker stalls without observing
    /// cancellation and the awaiting request is cancelled/rebound, the single
    /// blocking stamp permit stays held inside the `spawn_blocking` closure
    /// until that worker actually returns; subsequent cold calls fail
    /// `Fault::Busy` immediately with zero overlapping workers, and once the
    /// stalled worker exits, a fresh cold call succeeds.
    #[tokio::test]
    async fn s2_cancelled_stalled_stamp_blocks_overlapping_worker_until_exit() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::{Condvar, PoisonError};

        use keeper_testkit::companion::FixedDrives;
        use tokio::sync::Notify;

        struct ReleaseOnDrop(Arc<(Mutex<bool>, Condvar)>);

        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let (m, cv) = &*self.0;
                *lock(m) = true;
                cv.notify_all();
            }
        }

        struct StalledStampDrives {
            inner: Arc<FixedDrives>,
            stamp_calls: Arc<AtomicUsize>,
            entered: Arc<Notify>,
            exited: Arc<Notify>,
            gate: Arc<(Mutex<bool>, Condvar)>,
        }

        impl Drives for StalledStampDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                self.inner.drives()
            }
            fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
                self.inner.keeps_path(id, path)
            }
            fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
                self.inner.session_template(title, date, stamp)
            }
            fn resolve_neighbours(
                &self,
                query: &NeighbourDriveQuery,
                expected_stamp: &str,
                cancelled: &AtomicBool,
            ) -> NeighbourDriveReply {
                self.inner
                    .resolve_neighbours(query, expected_stamp, cancelled)
            }
            fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
                let call = self.stamp_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    // Deliberately ignore `cancelled` until the test releases
                    // `gate`, simulating a blocking filesystem call stuck
                    // between cancellation checks.
                    self.entered.notify_one();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv.wait(released).unwrap_or_else(PoisonError::into_inner);
                    }
                    self.exited.notify_one();
                    return None;
                }
                self.inner.neighbours_stamp(cancelled)
            }
            fn binding_revision(&self) -> u64 {
                self.inner.binding_revision()
            }
        }

        let stamp_calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let exited = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let _release_on_drop = ReleaseOnDrop(Arc::clone(&gate));
        let inner_drives = Arc::new(FixedDrives::default());
        inner_drives.set_neighbours_stamp("stamp-after-stall");
        let drives = Arc::new(StalledStampDrives {
            inner: Arc::clone(&inner_drives),
            stamp_calls: Arc::clone(&stamp_calls),
            entered: Arc::clone(&entered),
            exited: Arc::clone(&exited),
            gate: Arc::clone(&gate),
        });

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t-a", "p1", 100), thread("t-b", "p1", 100)];
        script.neighbour_facts.insert(
            "t-a".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 302,
                    url: "https://github.com/tgorka/keeper/pull/302".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("t-b".to_owned(), NeighbourFacts::default());

        let fake = FakeCompanionServer::new(script);
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake.clone())),
            switch: Arc::new(FakeSwitch::new(true)),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(FakeClock::at(100_000)),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });
        companion.probe().await.expect("probe");
        companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t-a", "p1", 100), thread("t-b", "p1", 100)],
                    ..Snapshot::default()
                },
                100_000,
            );
            l.set_live(true, 100_000);
        });

        // 1. Launch cold call 1 for `t-a` and wait until it enters the stalled
        //    blocking `neighbours_stamp` closure.
        let c1 = Arc::clone(&companion);
        let call1 = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t-a")).await });
        soon(entered.notified()).await;
        assert_eq!(stamp_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            companion
                .neighbours()
                .blocking_stamp_permit
                .available_permits(),
            0
        );

        // 2. Trigger `neighbours_rebound()` so call 1 exits immediately while
        //    its blocking closure remains stuck inside `neighbours_stamp`.
        companion.neighbours_rebound();
        assert_eq!(soon(call1).await.expect("call1 join"), Err(Fault::Busy));
        assert!(lock(&companion.neighbours().state)
            .stamp_in_flight
            .is_none());
        assert_eq!(
            companion
                .neighbours()
                .blocking_stamp_permit
                .available_permits(),
            0,
            "stalled blocking closure must keep holding the single stamp permit"
        );

        // 3. Cold calls 2 and 3 while the stalled closure is still stuck fail
        //    immediately with `Fault::Busy` and spawn ZERO overlapping workers.
        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "t-a")).await,
            Err(Fault::Busy)
        );
        assert_eq!(
            neighbours(&companion, input(ENVIRONMENT, "t-b")).await,
            Err(Fault::Busy)
        );
        assert_eq!(
            stamp_calls.load(Ordering::SeqCst),
            1,
            "no overlapping blocking worker may start while the stalled one is running"
        );
        assert_eq!(fake.neighbour_calls().len(), 0);

        // 4. Release the stalled closure and wait for both exit and permit
        //    release; cold call 4 now succeeds with `stamp_calls == 2`.
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        soon(exited.notified()).await;
        soon(async {
            while companion
                .neighbours()
                .blocking_stamp_permit
                .available_permits()
                == 0
            {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        let vm = neighbours(&companion, input(ENVIRONMENT, "t-a"))
            .await
            .expect("call4 succeeds after stalled worker returns");
        assert_eq!(vm.pulls.len(), 1);
        assert_eq!(stamp_calls.load(Ordering::SeqCst), 2);
        assert_eq!(fake.neighbour_calls().len(), 1);
    }

    /// Story 3.4: local subject evidence is captured BEFORE the Markdown
    /// filter (so non-Markdown / collection / graph-only nodes with `None` in
    /// `reply.notes` are still retained), keeps the public `CompanionNeighboursVm`
    /// unchanged, replaces a thread's entire entry (including clearing on empty),
    /// never populates on refused/cancelled reads, and evicts synchronously
    /// independently of the single forward cache/in-flight key.
    #[tokio::test]
    async fn subject_index_captures_pre_markdown_replaces_and_evicts_independently() {
        use keeper_ports::companion::{AboutDriveTarget, AboutSubjectLink};

        let subj = |domain: &str, id: &str| AboutSubjectLink {
            domain: domain.to_owned(),
            node_id: id.to_owned(),
            uri: keeper_link_api::node_link(domain, id),
        };
        let target_of = |domain: &str, id: &str| AboutDriveTarget {
            server: "https://hq.example".to_owned(),
            domain: domain.to_owned(),
            node_id: id.to_owned(),
        };

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t1", "p1", 100),
            thread("t2", "p1", 200),
            thread("t3", "p1", 300),
        ];
        // t1 references a non-Markdown collection node (`col-1`): NOT resolved in
        // `reply.notes` (Markdown filter), yet MUST still enter the subject index.
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/col-1".to_owned(),
                    at_ms: 100,
                }],
                explicit_subjects: vec![subj("work", "col-1")],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t2".to_owned(),
            NeighbourFacts {
                explicit_subjects: vec![subj("work", "col-2")],
                ..NeighbourFacts::default()
            },
        );
        // t3 will fail transport -> must NEVER populate the subject index.
        script.neighbour_facts.insert(
            "t3".to_owned(),
            NeighbourFacts {
                explicit_subjects: vec![subj("work", "col-3")],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, vec!["SECRET-NODE"]).await;
        bench.drives.set_neighbours_stamp("stamp-1");
        bench
            .drives
            .verify_subject("https://hq.example", "work", "col-1");
        bench
            .drives
            .verify_subject("https://hq.example", "work", "col-2");
        bench
            .drives
            .verify_subject("https://hq.example", "work", "col-3");

        // 1. Check t1: public VM has 0 nodes (not Markdown), subject index has t1 -> col-1.
        let vm1 = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("t1 ok");
        assert!(vm1.nodes.is_empty(), "public VM unchanged for non-Markdown");
        let snap1 = bench.companion.neighbours().snapshot_subjects_for_target(
            &target_of("work", "col-1"),
            ENVIRONMENT,
            bench.companion.connection_generation(),
            bench.drives.binding_revision(),
        );
        assert_eq!(snap1.matches.len(), 1);
        assert_eq!(snap1.matches[0].thread_id, "t1");
        assert!(!snap1.partial);

        // 2. Check t2 after global cooldown -> forward cache now holds ONLY t2,
        //    NOT t1, while subject index holds BOTH t1 and t2!
        bench.clock.advance(GLOBAL_COOLDOWN_MS + 1);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2 ok");
        assert_eq!(bench.companion.neighbours().subject_index_stats().0, 2);

        // 3. Refused read on t3 must NEVER populate subject index.
        bench.clock.advance(GLOBAL_COOLDOWN_MS + 1);
        bench
            .fake
            .fail_next("neighbour_facts", CompanionError::Unreachable);
        assert!(neighbours(&bench.companion, input(ENVIRONMENT, "t3"))
            .await
            .is_err());
        assert_eq!(bench.companion.neighbours().subject_index_stats().0, 2);

        // 4. `invalidate_thread("t1")` evicts t1 from subject index EVEN THOUGH
        //    forward cache holds t2!
        bench
            .companion
            .neighbours()
            .invalidate_thread("t1", bench.companion.now_ms());
        assert_eq!(bench.companion.neighbours().subject_index_stats().0, 1);
        let after_gone = bench.companion.neighbours().snapshot_subjects_for_target(
            &target_of("work", "col-1"),
            ENVIRONMENT,
            bench.companion.connection_generation(),
            bench.drives.binding_revision(),
        );
        assert!(after_gone.matches.is_empty());

        // 5. Re-populate t1, then re-populate t2 so forward cache holds t2 again.
        //    t1 goes on (a new finished run): its evidence stays. Moved to
        //    another project via `invalidate_thread_changed`: evicts t1
        //    independently of forward cache!
        bench.clock.advance(IDENTITY_COOLDOWN_MS + 1);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("t1 re-checked");
        bench.clock.advance(GLOBAL_COOLDOWN_MS + 1);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2 re-checked");
        let finished_t1 = ThreadRecord {
            finished: Some(FinishedRun {
                id: "run-new".to_owned(),
                ended_at_ms: 100,
            }),
            ..thread("t1", "p1", 100)
        };
        bench
            .companion
            .neighbours()
            .invalidate_thread_changed(&finished_t1, bench.companion.now_ms());
        assert_eq!(bench.companion.neighbours().subject_index_stats().0, 2);
        let moved_t1 = ThreadRecord {
            project_id: "p2".to_owned(),
            ..finished_t1
        };
        bench
            .companion
            .neighbours()
            .invalidate_thread_changed(&moved_t1, bench.companion.now_ms());
        assert_eq!(bench.companion.neighbours().subject_index_stats().0, 1);

        // 6. Replacement with empty explicit_subjects removes t2's stale subject entry!
        bench.fake.script(|s| {
            s.neighbour_facts
                .insert("t2".to_owned(), NeighbourFacts::default());
        });
        bench.clock.advance(IDENTITY_COOLDOWN_MS + 1);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2 empty");
        assert_eq!(bench.companion.neighbours().subject_index_stats().0, 0);

        // 7. Redacted subject and freshness Debug never leak sensitive canaries.
        let key = SubjectNodeKey {
            server: "https://SENTINEL-SRV.example".to_owned(),
            domain: "SENTINEL-DOM".to_owned(),
            node_id: "SENTINEL-NODE".to_owned(),
        };
        let printed = format!("{key:?}");
        assert!(!printed.contains("SENTINEL"), "{printed}");

        let freshness = SubjectThreadFreshness {
            project_id: "SENTINEL-PROJECT-ID".to_owned(),
            updated_at_ms: 42,
            active: true,
            finished_run_id: Some("SENTINEL-RUN-ID".to_owned()),
            archived: false,
        };
        let fresh_printed = format!("{freshness:?}");
        for canary in ["SENTINEL-PROJECT-ID", "SENTINEL-RUN-ID"] {
            assert!(!fresh_printed.contains(canary), "{fresh_printed}");
        }
        assert!(
            fresh_printed.contains("has_finished_run: true"),
            "{fresh_printed}"
        );
    }

    /// Story 3.4: Explicit subjects are resolved against held servers BEFORE
    /// the cap on valid subjects; never borrow an unrelated server or store a
    /// wildcard; nonexistent targets never displace valid older matches and
    /// creating a previously missing node later creates zero evidence without
    /// another observation.
    #[tokio::test]
    async fn story_3_4_explicit_subjects_verify_server_and_ignore_missing_before_cap() {
        use keeper_ports::companion::{
            AboutDriveTarget, AboutSubjectLink, NeighbourNoteRequest, NeighbourNoteTarget,
            ResolvedNeighbourKind, ResolvedNeighbourNode,
        };

        let subj = |domain: &str, id: &str| AboutSubjectLink {
            domain: domain.to_owned(),
            node_id: id.to_owned(),
            uri: keeper_link_api::node_link(domain, id),
        };
        let target_of = |server: &str, domain: &str, id: &str| AboutDriveTarget {
            server: server.to_owned(),
            domain: domain.to_owned(),
            node_id: id.to_owned(),
        };

        let srv_a = "https://srv-a.example";
        let srv_b = "https://srv-b.example";

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t-mix", "p1", 100), thread("t-many", "p1", 200)];

        // t-mix has:
        // - an unrelated Markdown note on srv-a / dom-a (in `note_tokens`)
        // - 8 nonexistent/missing explicit subjects FIRST (newest)
        // - a duplicate-domain subject on `dup` (Ambiguous)
        // - a verified graph-only node on srv-b / dom-b
        // - a verified directory/collection node on srv-b / dom-b
        // - a verified file node on srv-a / dom-a
        let mut mix_subjects: Vec<AboutSubjectLink> = (0..8)
            .map(|i| subj("domb", &format!("missing-{i}")))
            .collect();
        mix_subjects.push(subj("dup", "dup-node"));
        mix_subjects.push(subj("domb", "graph-only-1"));
        mix_subjects.push(subj("domb", "dir-1"));
        mix_subjects.push(subj("doma", "file-a-1"));
        script.neighbour_facts.insert(
            "t-mix".to_owned(),
            NeighbourFacts {
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/doma/node/unrelated-note-a".to_owned(),
                    at_ms: 100,
                }],
                explicit_subjects: mix_subjects,
                ..NeighbourFacts::default()
            },
        );

        // t-many has 2 verified subjects more than are kept + 2 missing newer
        // ones -> the 2 missing MUST NOT take slots, so the newest verified
        // survive and the oldest, which the first message names; the 2 between
        // them are truncated with partial=true!
        const MANY: usize = MAX_SUBJECTS_PER_THREAD + 2;
        let mut many_subjects = vec![subj("domb", "ghost-a"), subj("domb", "ghost-b")];
        for i in 0..MANY {
            many_subjects.push(subj("domb", &format!("real-{i}")));
        }
        script.neighbour_facts.insert(
            "t-many".to_owned(),
            NeighbourFacts {
                explicit_subjects: many_subjects,
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.set_neighbours_stamp("stamp-verified-subjects");
        // Unrelated note lives on srv-a / doma.
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "doma".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "unrelated-note-a".to_owned(),
                },
            },
            ResolvedNeighbourNode {
                server: srv_a.to_owned(),
                domain: "doma".to_owned(),
                node_id: "unrelated-note-a".to_owned(),
                title: "Unrelated A".to_owned(),
                kind: ResolvedNeighbourKind::Note,
            },
        );
        bench.drives.ambiguous_subject("dup", "dup-node");
        bench.drives.verify_subject(srv_b, "domb", "graph-only-1");
        bench.drives.verify_subject(srv_b, "domb", "dir-1");
        bench.drives.verify_subject(srv_a, "doma", "file-a-1");
        for i in 0..MANY {
            bench
                .drives
                .verify_subject(srv_b, "domb", format!("real-{i}"));
        }

        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t-mix"))
            .await
            .expect("t-mix ok");

        let conn_gen = bench.companion.connection_generation();
        let binding_rev = bench.drives.binding_revision();

        // Verified subjects survive with EXACT servers (NEVER borrowing srv-a for domb!).
        for (srv, dom, id) in [
            (srv_b, "domb", "graph-only-1"),
            (srv_b, "domb", "dir-1"),
            (srv_a, "doma", "file-a-1"),
        ] {
            let snap = bench.companion.neighbours().snapshot_subjects_for_target(
                &target_of(srv, dom, id),
                ENVIRONMENT,
                conn_gen,
                binding_rev,
            );
            assert_eq!(
                snap.matches.len(),
                1,
                "expected match for ({srv}, {dom}, {id})"
            );
            assert!(
                snap.partial,
                "duplicate domain `dup` must mark index partial"
            );
            let wrong_srv = if srv == srv_a { srv_b } else { srv_a };
            let wrong = bench.companion.neighbours().snapshot_subjects_for_target(
                &target_of(wrong_srv, dom, id),
                ENVIRONMENT,
                conn_gen,
                binding_rev,
            );
            assert!(
                wrong.matches.is_empty(),
                "wrong server {wrong_srv} must NEVER match ({dom}, {id})"
            );
        }

        // Duplicate domain and missing targets are NOT retained.
        assert!(bench
            .companion
            .neighbours()
            .snapshot_subjects_for_target(
                &target_of(srv_a, "dup", "dup-node"),
                ENVIRONMENT,
                conn_gen,
                binding_rev,
            )
            .matches
            .is_empty());

        // Creating a previously missing node later MUST NOT create evidence without
        // another observation!
        bench.drives.verify_subject(srv_b, "domb", "missing-0");
        assert!(
            bench
                .companion
                .neighbours()
                .snapshot_subjects_for_target(
                    &target_of(srv_b, "domb", "missing-0"),
                    ENVIRONMENT,
                    conn_gen,
                    binding_rev,
                )
                .matches
                .is_empty(),
            "previously missing node must not materialize evidence retroactively"
        );

        // Missing take 0 slots; the newest verified survive with the oldest, and
        // the two before it are truncated with partial=true.
        bench.clock.advance(GLOBAL_COOLDOWN_MS + 1);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t-many"))
            .await
            .expect("t-many ok");
        for i in (0..MAX_SUBJECTS_PER_THREAD - 1).chain([MANY - 1]) {
            let snap = bench.companion.neighbours().snapshot_subjects_for_target(
                &target_of(srv_b, "domb", &format!("real-{i}")),
                ENVIRONMENT,
                conn_gen,
                binding_rev,
            );
            assert_eq!(snap.matches.len(), 1, "real-{i} must survive");
        }
        for i in [MANY - 3, MANY - 2] {
            let snap = bench.companion.neighbours().snapshot_subjects_for_target(
                &target_of(srv_b, "domb", &format!("real-{i}")),
                ENVIRONMENT,
                conn_gen,
                binding_rev,
            );
            assert!(snap.matches.is_empty(), "real-{i} has no place");
            assert!(snap.partial);
        }
    }

    /// Rows of the drives change all day, by anybody's hand. What a
    /// conversation was found to say of a node outlives that, the links read
    /// around it and a lookup under way do not; and once other drives are
    /// bound, what was found is gone as well.
    #[tokio::test]
    async fn a_change_of_rows_keeps_what_was_found_and_nothing_else() {
        use keeper_ports::companion::{AboutDriveTarget, AboutSubjectLink};

        const SERVER: &str = "https://hq.example";
        let naming = |id: &str| NeighbourFacts {
            explicit_subjects: vec![AboutSubjectLink {
                domain: "work".to_owned(),
                node_id: id.to_owned(),
                uri: keeper_link_api::node_link("work", id),
            }],
            ..NeighbourFacts::default()
        };
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100)];
        script
            .neighbour_facts
            .insert("t1".to_owned(), naming("first"));
        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.set_neighbours_stamp("stamp-1");
        bench.drives.verify_subject(SERVER, "work", "first");
        bench.drives.verify_subject(SERVER, "work", "second");
        let companion = &bench.companion;
        let slot = companion.neighbours();
        let about = |id: &str| -> Vec<String> {
            slot.snapshot_subjects_for_target(
                &AboutDriveTarget {
                    server: SERVER.to_owned(),
                    domain: "work".to_owned(),
                    node_id: id.to_owned(),
                },
                ENVIRONMENT,
                companion.connection_generation(),
                bench.drives.binding_revision(),
            )
            .matches
            .into_iter()
            .map(|found| found.thread_id)
            .collect()
        };
        let rows_change = || {
            companion.neighbours_rows_changed();
            companion.notices().drives_moved();
        };
        let open = || {
            bench.clock.advance(IDENTITY_COOLDOWN_MS + 1);
            let companion = Arc::clone(companion);
            tokio::spawn(async move { neighbours(&companion, input(ENVIRONMENT, "t1")).await })
        };

        soon(open()).await.expect("join").expect("read");
        assert_eq!(about("first"), ["t1"]);
        let held = slot.subject_index_stats();
        rows_change();
        assert!(
            lock(&slot.state).cached.is_none(),
            "its links are read anew"
        );
        assert_eq!(about("first"), ["t1"]);
        assert_eq!(slot.subject_index_stats(), held);

        // It names another node now; rows change while that is read.
        bench.fake.script(|script| {
            script
                .neighbour_facts
                .insert("t1".to_owned(), naming("second"));
        });
        let (entered, release) = bench.drives.hold_resolve_neighbours();
        let mut entered = Box::pin(entered.notified());
        entered.as_mut().enable();
        let reading = open();
        soon(entered).await;
        rows_change();
        release();
        assert_eq!(soon(reading).await.expect("join"), Err(Fault::Busy));
        assert_eq!(about("first"), ["t1"]);
        assert!(about("second").is_empty(), "nothing is told of that read");

        soon(open()).await.expect("join").expect("read again");
        assert!(about("first").is_empty());
        assert_eq!(about("second"), ["t1"]);

        companion.neighbours_rebound();
        assert!(about("second").is_empty(), "other drives are bound");
        assert_eq!(slot.subject_index_stats().0, 0);

        // Bound anew, before anybody was told.
        soon(open()).await.expect("join").expect("read once more");
        assert_eq!(about("second"), ["t1"]);
        bench.drives.bump_binding_revision();
        assert!(about("second").is_empty());
    }

    /// A conversation that goes on takes what was found of it along; any other
    /// change of its row ends that. What it holds is counted as before.
    #[test]
    fn what_was_found_follows_a_conversation_that_goes_on() {
        let row = |updated_at_ms: u64| ThreadRecord {
            active: true,
            ..thread("t1", "p1", updated_at_ms)
        };
        let ended = |id: &str, updated_at_ms: u64| ThreadRecord {
            active: false,
            finished: Some(FinishedRun {
                id: id.to_owned(),
                ended_at_ms: updated_at_ms,
            }),
            ..row(updated_at_ms)
        };
        let found = |incomplete: bool| {
            let mut index = SubjectIndex::default();
            index.replace_thread(
                1,
                1,
                ENVIRONMENT.to_owned(),
                "t1".to_owned(),
                SubjectThreadFreshness::from_record(&row(100), false),
                false,
                vec![SubjectNodeKey {
                    server: "https://hq.example".to_owned(),
                    domain: "work".to_owned(),
                    node_id: "n1".to_owned(),
                }],
                incomplete,
            );
            index
        };
        let key = (ENVIRONMENT.to_owned(), "t1".to_owned());

        for incomplete in [false, true] {
            let mut index = found(incomplete);
            let (was, mutation) = (index.total_bytes, index.mutation_gen);
            let long = "r".repeat(300);
            for now in [
                row(100),
                row(200),
                ended("run-1", 200),
                row(200),
                ended(&long, 900),
            ] {
                assert!(!index.follow_thread(&now), "it is forgotten");
                let entry = &index.entries[&key];
                let fresh = SubjectThreadFreshness::from_record(&now, false);
                assert!(entry.freshness == fresh);
                assert_eq!(entry.incomplete, incomplete);
            }
            assert!(index.total_bytes >= was + long.len(), "its room is counted");
            assert_eq!(index.mutation_gen, mutation, "it is as much evidence");
            assert!(!index.follow_thread(&row(900)));
            assert_eq!(index.total_bytes, was);
        }

        let archived = ThreadRecord {
            archived_at_ms: Some(300),
            ..row(300)
        };
        let elsewhere = ThreadRecord {
            project_id: "p2".to_owned(),
            ..row(300)
        };
        for now in [row(99), archived, elsewhere] {
            let mut index = found(false);
            assert!(index.follow_thread(&now));
            assert!(index.entries.is_empty());
        }
        // A whole list says the same, and one without it that it is gone.
        let listed = |row: &ThreadRecord| {
            let fresh = SubjectThreadFreshness::from_record(row, false);
            HashMap::from([("t1".to_owned(), fresh)])
        };
        let mut index = found(false);
        assert!(!index.reconcile_listing(ENVIRONMENT, &listed(&ended("run-1", 500))));
        assert!(index.reconcile_listing(ENVIRONMENT, &listed(&row(499))));
        let mut index = found(false);
        assert!(index.reconcile_listing("another-home", &listed(&row(100))));
        let mut index = found(false);
        assert!(index.reconcile_listing(ENVIRONMENT, &HashMap::new()));
    }

    /// What is not known belongs to one conversation: it makes every answer
    /// incomplete until that one is read whole or gone, and no longer. For want
    /// of room it goes first, and only then nobody can say any more which
    /// conversation it was.
    #[test]
    fn what_is_not_known_belongs_to_its_conversation() {
        let node = |id: &str| SubjectNodeKey {
            server: "https://hq.example".to_owned(),
            domain: "work".to_owned(),
            node_id: id.to_owned(),
        };
        let read = |index: &mut SubjectIndex, id: &str, nodes: &[&str], incomplete: bool| {
            index.replace_thread(
                1,
                1,
                ENVIRONMENT.to_owned(),
                id.to_owned(),
                SubjectThreadFreshness::from_record(&thread(id, "p1", 100), false),
                false,
                nodes.iter().map(|id| node(id)).collect(),
                incomplete,
            );
        };
        let about = |index: &mut SubjectIndex, id: &str| {
            let target = AboutDriveTarget {
                server: "https://hq.example".to_owned(),
                domain: "work".to_owned(),
                node_id: id.to_owned(),
            };
            let found = index.snapshot_for_target(&target, ENVIRONMENT, 1, 1);
            (found.matches.len(), found.partial)
        };

        let mut index = SubjectIndex::default();
        read(&mut index, "t-known", &["n1"], false);
        assert_eq!(about(&mut index, "n1"), (1, false));
        read(&mut index, "t-long", &[], true);
        assert_eq!(about(&mut index, "n1"), (1, true));
        assert_eq!(about(&mut index, "n2"), (0, true));
        read(&mut index, "t-long", &["n2"], true);
        assert_eq!(about(&mut index, "n1"), (1, true));
        assert_eq!(about(&mut index, "n2"), (1, true));
        read(&mut index, "t-long", &[], false);
        assert_eq!(about(&mut index, "n1"), (1, false));
        assert_eq!(index.entries.len(), 1, "nothing is kept of it");
        read(&mut index, "t-long", &[], true);
        assert!(index.remove_thread("t-long"));
        assert_eq!(about(&mut index, "n1"), (1, false));

        read(&mut index, "t-long", &[], true);
        for i in 2..MAX_SUBJECT_THREADS {
            read(&mut index, &format!("t-{i}"), &["n3"], false);
        }
        assert_eq!(index.entries.len(), MAX_SUBJECT_THREADS);
        assert!(!index.evicted);
        read(&mut index, "t-one-more", &["n3"], false);
        assert_eq!(index.entries.len(), MAX_SUBJECT_THREADS);
        assert_eq!(about(&mut index, "n1"), (1, true), "t-long made room");
        assert!(index.evicted);
        index.clear_all();
        assert_eq!(about(&mut index, "n1"), (0, false));
    }

    /// The agent goes on while its conversation is read. Before anything of it
    /// was asked for, it is read as it stands then; later, nobody is given links
    /// of a moment that passed, and what its messages name is kept. A
    /// conversation that did anything else meanwhile leaves nothing, and neither
    /// does one that went on while keeper itself was switched off, disconnected
    /// or given other drives.
    #[tokio::test]
    async fn a_reading_outlives_a_step_of_the_agent() {
        #[derive(Clone, Copy, Debug)]
        enum At {
            Stamp,
            Facts,
            Drives,
        }
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Then {
            WentOn,
            WentBack,
            Moved,
            Gone,
            WentOnSwitchedOff,
            WentOnRebound,
            WentOnDisconnected,
        }

        for at in [At::Stamp, At::Facts, At::Drives] {
            for then in [
                Then::WentOn,
                Then::WentBack,
                Then::Moved,
                Then::Gone,
                Then::WentOnSwitchedOff,
                Then::WentOnRebound,
                Then::WentOnDisconnected,
            ] {
                let mut script = Script::connected();
                script.projects = vec![
                    project("p1", Some("/drives/work/repo")),
                    project("p2", Some("/drives/work/other")),
                ];
                script.threads = vec![thread("t1", "p1", 100)];
                script.neighbour_facts.insert(
                    "t1".to_owned(),
                    NeighbourFacts {
                        explicit_subjects: vec![AboutSubjectLink {
                            domain: "work".to_owned(),
                            node_id: "n1".to_owned(),
                            uri: keeper_link_api::node_link("work", "n1"),
                        }],
                        ..NeighbourFacts::default()
                    },
                );
                let bench = ready_bench(script, Vec::new()).await;
                bench.drives.set_neighbours_stamp("stamp-1");
                bench
                    .drives
                    .verify_subject("https://hq.example", "work", "n1");
                let slot = bench.companion.neighbours();

                let c = Arc::clone(&bench.companion);
                let read = async move { neighbours(&c, input(ENVIRONMENT, "t1")).await };
                let mut held = None;
                let mut release: Option<Box<dyn FnOnce()>> = None;
                let reading = match at {
                    At::Facts => {
                        held = Some(bench.fake.hold("neighbour_facts"));
                        let reading = tokio::spawn(read);
                        soon(bench.fake.called("neighbour_facts", 1)).await;
                        reading
                    }
                    At::Stamp | At::Drives => {
                        let entered = if matches!(at, At::Stamp) {
                            let (entered, go) = bench.drives.hold_neighbours_stamp();
                            release = Some(Box::new(go));
                            entered
                        } else {
                            let (entered, go) = bench.drives.hold_resolve_neighbours();
                            release = Some(Box::new(go));
                            entered
                        };
                        let mut entered = Box::pin(entered.notified());
                        entered.as_mut().enable();
                        let reading = tokio::spawn(read);
                        soon(entered).await;
                        reading
                    }
                };

                let now_ms = bench.companion.now_ms();
                let row = match then {
                    Then::WentBack => thread("t1", "p1", 99),
                    Then::Moved => thread("t1", "p2", 101),
                    Then::Gone => thread("t1", "p1", 100),
                    _ => ThreadRecord {
                        active: true,
                        ..thread("t1", "p1", 101)
                    },
                };
                let change = match then {
                    Then::Gone => Change::RowGone("t1".to_owned()),
                    _ => Change::Row(Box::new(row.clone())),
                };
                bench.companion.listing(|listing| {
                    let _ = listing.apply(2, change, now_ms);
                });
                if then == Then::Gone {
                    slot.invalidate_thread("t1", now_ms);
                } else {
                    slot.invalidate_thread_changed(&row, now_ms);
                }
                bench.companion.notices().moved();
                match then {
                    Then::WentOnSwitchedOff => bench.switch.turn(false),
                    Then::WentOnRebound => bench.companion.neighbours_rebound(),
                    Then::WentOnDisconnected => {
                        let _ = crate::connect::disconnect(&bench.companion).await;
                    }
                    _ => {}
                }
                drop(held);
                if let Some(go) = release {
                    go();
                }

                let answer = soon(reading).await.expect("join");
                let found = slot.subject_index_stats().0;
                let case = format!("{at:?} {then:?}: {answer:?}");
                match (at, then) {
                    (At::Stamp, Then::WentOn) => {
                        assert!(answer.is_ok(), "{case}");
                        assert_eq!(found, 1, "{case}");
                    }
                    (_, Then::WentOn) => {
                        assert_eq!(answer, Err(Fault::Busy), "{case}");
                        assert_eq!(found, 1, "{case}");
                        assert!(!slot.has_cached(), "{case}");
                        assert!(!slot.has_in_flight(), "{case}");
                        let fresh = SubjectThreadFreshness::from_record(&row, false);
                        assert!(lock(&slot.state)
                            .subjects
                            .entries
                            .values()
                            .all(|entry| entry.freshness == fresh));
                    }
                    _ => {
                        assert!(answer.is_err(), "{case}");
                        assert_eq!(found, 0, "{case}");
                    }
                }
            }
        }
    }

    /// Story 3.4: A stalled settings database reader (`Switch::on`) never
    /// holds `neighbours.state`; concurrent `rebound()` / invalidation acquires
    /// the leaf lock immediately, and releasing after deadline produces zero
    /// late success or index publication.
    #[tokio::test(start_paused = true)]
    async fn story_3_4_stalled_settings_reader_never_blocks_leaf_lock_or_publishes_late() {
        use std::sync::atomic::AtomicUsize;

        struct BarrierSwitch {
            on: AtomicBool,
            gen: AtomicU64,
            block_on_call: AtomicUsize,
            calls: AtomicUsize,
            entered: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
            changed: watch::Sender<u64>,
        }

        impl keeper_ports::companion::Switch for BarrierSwitch {
            fn on(&self) -> bool {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if n == self.block_on_call.load(Ordering::SeqCst) {
                    self.entered.notify_waiters();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv
                            .wait(released)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                }
                self.on.load(Ordering::SeqCst)
            }
            fn changed(&self) -> keeper_ports::companion::BoxFuture<'static, ()> {
                let mut rx = self.changed.subscribe();
                Box::pin(async move {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                })
            }
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let switch = Arc::new(BarrierSwitch {
            on: AtomicBool::new(true),
            gen: AtomicU64::new(1),
            block_on_call: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            entered: Arc::clone(&entered),
            gate: Arc::clone(&gate),
            changed: watch::Sender::new(0),
        });

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                explicit_subjects: vec![AboutSubjectLink {
                    domain: "work".to_owned(),
                    node_id: "n1".to_owned(),
                    uri: keeper_link_api::node_link("work", "n1"),
                }],
                ..NeighbourFacts::default()
            },
        );
        let fake = FakeCompanionServer::new(script);
        let clock = FakeClock::at(100_000);
        let drives = Arc::new(keeper_testkit::companion::FixedDrives::default());
        drives.set_neighbours_stamp("stamp-stalled-switch");
        drives.verify_subject("https://hq.example", "work", "n1");
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake)),
            switch: Arc::clone(&switch) as Arc<dyn keeper_ports::companion::Switch>,
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(clock),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn keeper_ports::companion::Drives>,
        });
        // Prime probe & live listing before arming the barrier on call index `calls`.
        switch.block_on_call.store(usize::MAX, Ordering::SeqCst);
        companion.probe().await.expect("probe");
        companion.listing(|listing| {
            listing.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 100)],
                    older_settled: 0,
                },
                100_000,
            );
            listing.set_live(true, 100_000);
        });

        // Arm barrier on the VERY NEXT `Switch::on()` call (entry check of `neighbours`).
        let arm_at = switch.calls.load(Ordering::SeqCst);
        switch.block_on_call.store(arm_at, Ordering::SeqCst);

        let mut entered_wait = Box::pin(entered.notified());
        entered_wait.as_mut().enable();
        let c = Arc::clone(&companion);
        let task = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        entered_wait.await;

        // While settings reader is stalled, concurrent rebind & invalidation MUST
        // obtain the leaf lock IMMEDIATELY without stalling!
        companion.neighbours_rebound();
        companion.neighbours().invalidate_thread("t1", 100_000);

        // Advance past deadline while settings reader is still blocked -> fails with timeout!
        tokio::time::advance(DEADLINE + Duration::from_millis(50)).await;
        settle().await;
        assert_eq!(
            task.await.expect("join"),
            Err(Fault::Unavailable(CompanionReason::NotRunning))
        );

        // Release stalled reader AFTER deadline -> zero late publication!
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        companion.wait_switch_probe_idle().await;
        assert_eq!(companion.neighbours().subject_index_stats().0, 0);
    }

    /// Story 3.4: Cancelling/aborting a forward lookup leader while suspended
    /// inside `InFlightGuard::finish`'s final `Switch::on()` read MUST clear
    /// the forward flight slot via `Drop`, wake any joined waiter promptly,
    /// publish zero stale cache/subject entries, and allow a subsequent lookup
    /// for a different key after cooldown.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn story_3_4_cancel_during_finish_settings_read_releases_slot_and_wakes_waiter() {
        struct ReleaseOnDrop(Arc<(Mutex<bool>, std::sync::Condvar)>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let (m, cv) = &*self.0;
                *lock(m) = true;
                cv.notify_all();
            }
        }

        struct ArmableBarrierSwitch {
            on: AtomicBool,
            gen: AtomicU64,
            armed: AtomicBool,
            entered: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
            changed: watch::Sender<u64>,
        }

        impl keeper_ports::companion::Switch for ArmableBarrierSwitch {
            fn on(&self) -> bool {
                if self.armed.swap(false, Ordering::SeqCst) {
                    self.entered.notify_waiters();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv
                            .wait(released)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                }
                self.on.load(Ordering::SeqCst)
            }
            fn changed(&self) -> keeper_ports::companion::BoxFuture<'static, ()> {
                let mut rx = self.changed.subscribe();
                Box::pin(async move {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                })
            }
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let _release_guard = ReleaseOnDrop(Arc::clone(&gate));
        let switch = Arc::new(ArmableBarrierSwitch {
            on: AtomicBool::new(true),
            gen: AtomicU64::new(1),
            armed: AtomicBool::new(false),
            entered: Arc::clone(&entered),
            gate: Arc::clone(&gate),
            changed: watch::Sender::new(0),
        });

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 200)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                explicit_subjects: vec![AboutSubjectLink {
                    domain: "work".to_owned(),
                    node_id: "n1".to_owned(),
                    uri: keeper_link_api::node_link("work", "n1"),
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t2".to_owned(),
            NeighbourFacts {
                explicit_subjects: vec![AboutSubjectLink {
                    domain: "work".to_owned(),
                    node_id: "n2".to_owned(),
                    uri: keeper_link_api::node_link("work", "n2"),
                }],
                ..NeighbourFacts::default()
            },
        );

        let fake = FakeCompanionServer::new(script);
        let clock = Arc::new(FakeClock::at(100_000));
        let drives = Arc::new(keeper_testkit::companion::FixedDrives::default());
        drives.set_neighbours_stamp("stamp-cancel-finish");
        drives.verify_subject("https://hq.example", "work", "n1");
        drives.verify_subject("https://hq.example", "work", "n2");

        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake)),
            switch: Arc::clone(&switch) as Arc<dyn keeper_ports::companion::Switch>,
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn keeper_ports::companion::Drives>,
        });

        companion.probe().await.expect("probe");
        companion.listing(|listing| {
            listing.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 100), thread("t2", "p1", 200)],
                    older_settled: 0,
                },
                100_000,
            );
            listing.set_live(true, 100_000);
        });

        // Arm the switch barrier specifically when `InFlightGuard::finish` enters
        // its final `check_switched_on_before_deadline`!
        let sw_arm = Arc::clone(&switch);
        companion
            .neighbours()
            .set_before_finish_switch_hook(Some(Arc::new(move || {
                sw_arm.armed.store(true, Ordering::SeqCst);
            })));

        // Hold `resolve_neighbours` so a waiter can deterministically join `t1`'s
        // forward flight before the leader enters `InFlightGuard::finish`.
        let (resolve_entered, release_resolve) = drives.hold_resolve_neighbours();
        let mut resolve_wait = Box::pin(resolve_entered.notified());
        resolve_wait.as_mut().enable();

        let mut finish_switch_wait = Box::pin(entered.notified());
        finish_switch_wait.as_mut().enable();

        let c1 = Arc::clone(&companion);
        let c2 = Arc::clone(&companion);
        let leader = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        tokio::time::timeout(Duration::from_secs(2), resolve_wait)
            .await
            .expect("leader entered resolve_neighbours");

        let waiter = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if companion.neighbours().in_flight_waiters_count() == Some(1) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("waiter joined t1 in-flight slot");

        // Release resolve_neighbours -> leader enters `InFlightGuard::finish` and
        // suspends in the final `Switch::on()` read!
        release_resolve();
        tokio::time::timeout(Duration::from_secs(2), finish_switch_wait)
            .await
            .expect("leader paused in InFlightGuard::finish Switch::on()");
        assert!(
            companion.neighbours().has_in_flight(),
            "in-flight slot is held while leader awaits finish switch check"
        );

        // Abort/drop the leader future while suspended in `InFlightGuard::finish`!
        leader.abort();
        let _ = leader.await;

        // 1. Waiter MUST complete promptly (even while Switch::on() barrier is still held!).
        let waiter_res = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("waiter must not hang after leader abort")
            .expect("waiter join");
        assert!(
            waiter_res.is_err(),
            "aborted leader must never publish stale VM to waiter: {waiter_res:?}"
        );

        // 2. Slot MUST be cleared and ZERO stale cache/subject entries published!
        assert!(
            !companion.neighbours().has_in_flight(),
            "forward lookup slot must NOT be stranded after leader abort"
        );
        assert!(
            !companion.neighbours().has_cached(),
            "aborted leader must not populate neighbour cache"
        );
        assert_eq!(
            companion.neighbours().subject_index_stats().0,
            0,
            "aborted leader must not publish stale subject index entries"
        );

        // 3. Release barrier, clear test hook, advance past cooldown -> lookup for
        //    a DIFFERENT key (`t2`) succeeds cleanly!
        companion.neighbours().set_before_finish_switch_hook(None);
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        companion.wait_switch_probe_idle().await;
        clock.advance(GLOBAL_COOLDOWN_MS + 1);
        let t2_res = neighbours(&companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("subsequent lookup for different key must succeed after cooldown");
        assert!(!t2_res.partial);
        assert_eq!(companion.neighbours().subject_index_stats().0, 1);
    }

    /// Story 3.4: subject index enforces 64-thread LRU cap, 8-subject-per-thread
    /// cap, conservative 256 KiB retained RAM cap, and marks `partial = true`
    /// on truncation/eviction; `rebound()`, `fence_and_clear()`,
    /// `invalidate_archived()`, and `reconcile_listing()` evict synchronously.
    #[test]
    fn subject_index_bounds_lru_eviction_and_reconciliation() {
        let mut idx = SubjectIndex::default();
        let fresh = |p: &str, ts: u64| SubjectThreadFreshness {
            project_id: p.to_owned(),
            updated_at_ms: ts,
            active: false,
            finished_run_id: None,
            archived: false,
        };
        let key = |id: &str| SubjectNodeKey {
            server: "https://hq.example".to_owned(),
            domain: "work".to_owned(),
            node_id: id.to_owned(),
        };

        // Independent conservative retained allocation calculator verifying
        // `SubjectIndex` never undercounts map table, cloned keys, or Vec/String capacity.
        let independent_retained_bytes = |idx: &SubjectIndex| -> usize {
            let table =
                hashmap_table_bytes::<(String, String), SubjectThreadEntry>(idx.entries.capacity());
            let mut heap = size_of::<SubjectIndex>().saturating_add(table);
            for ((env, tid), entry) in &idx.entries {
                heap += string_heap_bytes(env)
                    + string_heap_bytes(tid)
                    + string_heap_bytes(&entry.freshness.project_id)
                    + entry
                        .freshness
                        .finished_run_id
                        .as_ref()
                        .map_or(0, string_heap_bytes);
                if entry.subjects.capacity() > 0 {
                    heap +=
                        entry.subjects.capacity() * size_of::<SubjectNodeKey>() + ALLOC_OVERHEAD;
                }
                for s in &entry.subjects {
                    heap += string_heap_bytes(&s.server)
                        + string_heap_bytes(&s.domain)
                        + string_heap_bytes(&s.node_id);
                }
            }
            heap
        };

        // 1. More subjects on one thread than are kept truncates and marks partial.
        let many: Vec<SubjectNodeKey> = (0..MAX_SUBJECTS_PER_THREAD + 4)
            .map(|i| key(&format!("n-{i}")))
            .collect();
        idx.replace_thread(
            0,
            0,
            ENVIRONMENT.to_owned(),
            "t-many".to_owned(),
            fresh("p1", 1),
            false,
            many,
            false,
        );
        assert!(idx.entries.values().all(|entry| entry.incomplete));
        assert_eq!(
            idx.entries
                .get(&(ENVIRONMENT.to_owned(), "t-many".to_owned()))
                .expect("stored")
                .subjects
                .len(),
            MAX_SUBJECTS_PER_THREAD
        );
        assert_eq!(idx.total_bytes, independent_retained_bytes(&idx));
        assert!(idx.total_bytes <= MAX_SUBJECT_INDEX_BYTES);
        // Twenty such conversations fit beside each other.
        assert!(idx.total_bytes * 20 <= MAX_SUBJECT_INDEX_BYTES);

        // 2. 64-thread LRU eviction: insert t0..t63, touch t0, insert t64 -> t1 evicted, t0 kept!
        idx.clear_all();
        for i in 0..MAX_SUBJECT_THREADS {
            idx.replace_thread(
                0,
                0,
                ENVIRONMENT.to_owned(),
                format!("t-{i:03}"),
                fresh("p1", i as u64),
                false,
                vec![key(&format!("node-{i}"))],
                false,
            );
            assert!(independent_retained_bytes(&idx) <= MAX_SUBJECT_INDEX_BYTES);
        }
        assert_eq!(idx.entries.len(), MAX_SUBJECT_THREADS);
        assert!(!idx.evicted);
        idx.touch(ENVIRONMENT, "t-000");
        idx.replace_thread(
            0,
            0,
            ENVIRONMENT.to_owned(),
            "t-064".to_owned(),
            fresh("p1", 64),
            false,
            vec![key("node-64")],
            false,
        );
        assert_eq!(idx.entries.len(), MAX_SUBJECT_THREADS);
        assert!(idx.evicted);
        assert!(independent_retained_bytes(&idx) <= MAX_SUBJECT_INDEX_BYTES);
        assert!(
            idx.entries
                .contains_key(&(ENVIRONMENT.to_owned(), "t-000".to_owned())),
            "touched LRU entry must survive"
        );
        assert!(
            !idx.entries
                .contains_key(&(ENVIRONMENT.to_owned(), "t-001".to_owned())),
            "least recently observed entry must be evicted"
        );

        // 3. 256 KiB total retained allocation cap with maximal keys & 1-element
        //    buckets AND 8-element maximal buckets.
        idx.clear_all();
        let max_env = "e".repeat(128);
        let max_proj = "p".repeat(512);
        let max_run = "r".repeat(512);
        let max_srv = "s".repeat(1_024);
        let max_node = "x".repeat(900);
        for i in 0..64 {
            let subjects: Vec<SubjectNodeKey> = (0..8)
                .map(|j| SubjectNodeKey {
                    server: max_srv.clone(),
                    domain: "work".to_owned(),
                    node_id: format!("{max_node}-{i:02}-{j}"),
                })
                .collect();
            idx.replace_thread(
                0,
                0,
                max_env.clone(),
                format!("{}-{i:02}", "t".repeat(500)),
                SubjectThreadFreshness {
                    project_id: max_proj.clone(),
                    updated_at_ms: i as u64,
                    active: true,
                    finished_run_id: Some(max_run.clone()),
                    archived: false,
                },
                false,
                subjects,
                false,
            );
            let actual = independent_retained_bytes(&idx);
            assert_eq!(idx.total_bytes, actual);
            assert!(
                actual <= MAX_SUBJECT_INDEX_BYTES,
                "independent retained bytes exceeded 256 KiB: {actual}"
            );
        }
        assert!(idx.evicted);
        assert!(idx.entries.len() < 64);

        // Many 1-element buckets with maximal thread/project/server/node keys.
        idx.clear_all();
        for i in 0..64 {
            idx.replace_thread(
                0,
                0,
                max_env.clone(),
                format!("{}-{i:02}", "u".repeat(500)),
                SubjectThreadFreshness {
                    project_id: max_proj.clone(),
                    updated_at_ms: i as u64,
                    active: false,
                    finished_run_id: Some(max_run.clone()),
                    archived: false,
                },
                false,
                vec![SubjectNodeKey {
                    server: max_srv.clone(),
                    domain: "work".to_owned(),
                    node_id: format!("{max_node}-{i:02}"),
                }],
                false,
            );
            let actual = independent_retained_bytes(&idx);
            assert_eq!(idx.total_bytes, actual);
            assert!(
                actual <= MAX_SUBJECT_INDEX_BYTES,
                "1-element maximal buckets exceeded 256 KiB: {actual}"
            );
        }

        // 4. `remove_archived` and `reconcile_listing` evict archived/lost/changed entries
        //    and advance `mutation_gen`.
        idx.clear_all();
        let gen_before = idx.mutation_gen;
        idx.replace_thread(
            0,
            0,
            ENVIRONMENT.to_owned(),
            "t-live-keep".to_owned(),
            fresh("p1", 10),
            false,
            vec![key("n1")],
            false,
        );
        idx.replace_thread(
            0,
            0,
            ENVIRONMENT.to_owned(),
            "t-live-lost".to_owned(),
            fresh("p1", 11),
            false,
            vec![key("n1")],
            false,
        );
        idx.replace_thread(
            0,
            0,
            ENVIRONMENT.to_owned(),
            "t-arch".to_owned(),
            SubjectThreadFreshness {
                archived: true,
                ..fresh("p1", 12)
            },
            true,
            vec![key("n1")],
            false,
        );
        assert!(idx.mutation_gen > gen_before);
        let mut live_map = HashMap::new();
        live_map.insert("t-live-keep".to_owned(), fresh("p1", 10));
        let gen_before_reconcile = idx.mutation_gen;
        assert!(idx.reconcile_listing(ENVIRONMENT, &live_map));
        assert!(idx.mutation_gen > gen_before_reconcile);
        assert_eq!(idx.entries.len(), 1);
        assert!(idx
            .entries
            .contains_key(&(ENVIRONMENT.to_owned(), "t-live-keep".to_owned())));
    }
}
