//! Proposal-only runner half for `keeper-cli workflows` (epic-workflows 5.5b,
//! variant B): takes untrusted `suggestions` from a finished T3 workflow run,
//! validates every field and bound against the proposer credential's own synced
//! replica, and submits same-drive file move proposals (`files.propose`) and
//! topic tag / Resource proposals (`graph.propose`) under deterministic ULIDs.
//!
//! # Exact workflow `result.suggestions` shape
//!
//! A workflow whose `[[domain.allow]]` entry sets `may_suggest = true` (off by
//! default) and whose domain configures `[domain.proposer]` may include a
//! `suggestions` array in its T3 run `result` object:
//!
//! ```json
//! {
//!   "suggestions": [
//!     {
//!       "domain": "alpha",
//!       "drive": "alpha",
//!       "entry_id": "01J00000000000000000000001",
//!       "revision": "1",
//!       "folder": "archive/2026",
//!       "tags": ["finance", "invoices"],
//!       "reason": "Quarterly invoice belongs in archive."
//!     }
//!   ]
//! }
//! ```
//!
//! Validation rules (the runner trusts nothing of `suggestions`):
//! - Bounded to at most [`MAX_SUGGESTIONS`] (50) entries per job; overflow is
//!   dropped and counted without querying the replica or server.
//! - Unknown keys on a suggestion object are refused.
//! - At most one suggestion per `entry_id` per job (at most one move and at
//!   most five tags per file); duplicates are dropped and counted.
//! - `domain` must equal the claimed job's domain (never `"makidrive"`).
//! - `drive` must be a live non-reserved drive of this domain present in the
//!   proposer's readable replica (and must match `params.input.drive` when the
//!   job input specified a drive).
//! - `entry_id` must be a valid ULID of a live `file` entry on that drive.
//! - `revision` must be a canonical decimal string matching the entry's current
//!   revision on the replica (stale revisions are dropped).
//! - `folder` (optional, `null` or string): drive-relative path passing
//!   `keeper_paths::plain_segments` (no `..`, leading `/`, `\`, control chars,
//!   or `.keeper-logs`/`.okf`/`.git`), resolving on the SAME drive to an
//!   existing live `dir` (a file target is refused), different from the file's
//!   current parent, with no live sibling of the same name.
//! - `tags` (optional, `null` or array of 0..=5 strings): each tag must
//!   normalise via `keeper_graph::protocol::tag::normalise` and belong to this
//!   drive's own active topic `Collection` nodes (`keeper:tag` under the drive
//!   root's bound Collection, or domain topics when the domain has a single
//!   drive without a bound root). Six or more tags, or any unknown tag, causes
//!   the suggestion to be dropped.
//! - At least one of `folder` or non-empty `tags` must be present.
//! - `reason`: required single sentence, trimmed, non-empty, <= 280 characters,
//!   no ASCII control characters or line breaks. Placed into the job result's
//!   `proposals[].summary` without any other content of the file.
//!
//! # Idempotency, bounds, and refusal handling
//! - `proposal_id`, `request_id`, and any newly created `Resource` node `id`
//!   are deterministic ULIDs derived from SHA-256 of
//!   `(purpose, domain, job_id, entry_id, kind)`, so retries, crashes,
//!   restarts, and takeovers by another runner never create a second proposal.
//! - Before submitting, the runner checks its synced `files_proposals` and
//!   `kg_proposals`: a proposal already created by this job is reused in the
//!   result; an open (unexpired) or rejected proposal for the same entry at
//!   the same revision from an earlier job is skipped without creating another.
//! - `hq.proposer.open_limit` and grant/auth refusals (`forbidden`,
//!   `context_revoked`, `unauthorised`, etc.) stop proposal making quietly for
//!   this run, record every proposal already made, and report why the rest
//!   waits for another run.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_files_api::ids::drive_key;
use keeper_files_api::names::{admit_name, fold as name_fold};
use keeper_files_api::RESERVED_DRIVE;
use keeper_graph::outcome::{GraphOutcome, GraphRequests};
use keeper_graph::protocol::change::{Change, ChangeOp};
use keeper_graph::protocol::file_ref;
use keeper_graph::protocol::is_ulid;
use keeper_graph::protocol::okf::TAG as TOPIC_TAG_KEY;
use keeper_graph::protocol::proposal::{Proposal as GraphProposal, PROPOSE as GRAPH_PROPOSE};
use keeper_graph::protocol::request::Request as GraphRequest;
use keeper_graph::protocol::scope as graph_scope;
use keeper_graph::protocol::tag::normalise as normalise_tag;
use keeper_ports::{Link, LinkState, ReplicaError, ReplicaSpec, Source, StoreSlot, Unit};
use keeper_replica::SyncularReplica;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use crate::runner_common::{
    err_failure, has_control_char, now_ms, sanitize_single_line, truncate_utf8, write_json_atomic,
};

/// Maximum number of suggestions inspected per job; any overflow is dropped and
/// counted without touching the replica or server.
pub(crate) const MAX_SUGGESTIONS: usize = 50;
/// Maximum number of tags permitted per file suggestion.
pub(crate) const MAX_TAGS_PER_FILE: usize = 5;
/// Maximum length (in Unicode scalar values) of a suggestion's one-sentence reason.
pub(crate) const MAX_REASON_CHARS: usize = 280;
/// Maximum number of reviewers accepted by both `files.propose` and `graph.propose`.
pub(crate) const MAX_REVIEWERS: usize = 16;

const PROPOSER_OPEN_LIMIT: &str = "hq.proposer.open_limit";
const OPEN_RUN: &str = "hq.tool.open_run";
const ADMIT_READ: &str = "graph.admit_read";
const RECEIPT_WAIT: Duration = Duration::from_secs(10);
const SYNC_WAIT: Duration = Duration::from_secs(10);
const MAX_TRANSIENT_RETRIES: usize = 3;

fn is_reserved_drive(name: &str) -> bool {
    name_fold(name) == name_fold(RESERVED_DRIVE)
}

const EXCLUDED_FOLDER_PREFIXES: &[&str] = &[".keeper-logs", ".okf", ".git"];

/// Validated proposer credential for one domain. Never implements `Debug` with
/// the raw token so secrets cannot leak into logs.
#[derive(Clone)]
pub(crate) struct ProposerConfig {
    pub(crate) actor: String,
    pub(crate) client: String,
    pub(crate) token: String,
    /// Strictly ascending, distinct reviewer actor ids (1..=16).
    pub(crate) reviewers: Vec<String>,
}

impl std::fmt::Debug for ProposerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProposerConfig")
            .field("actor", &self.actor)
            .field("client", &self.client)
            .field("token", &"<redacted>")
            .field("reviewers", &self.reviewers)
            .finish()
    }
}

/// One proposal made (or recovered as already made by this job) to include in
/// the job result's `proposals` array (`docs/jobs.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MadeProposal {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    pub(crate) summary: String,
}

/// Why proposal making ended early for this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopReason {
    OpenLimit,
    GrantRefused(String),
    FailedHalfWay(String),
    Cancelled,
    Shutdown,
}

/// Summary of the proposal phase for one finished workflow run.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProposalBatchOutcome {
    pub(crate) made: Vec<MadeProposal>,
    pub(crate) dropped: usize,
    pub(crate) skipped_existing: usize,
    pub(crate) remaining: usize,
    pub(crate) stop: Option<StopReason>,
}

/// Local durable index of proposals made by this proposer, mapping
/// `proposal_id -> RecordedProposal` so cross-job revision suppression works
/// cleanly even on fast back-to-back runs within the same millisecond.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecordedProposal {
    entry_id: String,
    entry_revision: String,
    kind: String,
    job_id: String,
}

#[derive(Default)]
struct ProposerStateStore {
    path: PathBuf,
    records: Mutex<BTreeMap<String, RecordedProposal>>,
}

impl ProposerStateStore {
    fn load(path: PathBuf) -> Self {
        let records = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<BTreeMap<String, RecordedProposal>>(&bytes)
                .unwrap_or_default(),
            Err(_) => BTreeMap::new(),
        };
        Self {
            path,
            records: Mutex::new(records),
        }
    }

    fn get(&self, proposal_id: &str) -> Option<RecordedProposal> {
        self.records.lock().ok()?.get(proposal_id).cloned()
    }

    fn insert(&self, proposal_id: String, record: RecordedProposal) {
        let snapshot = {
            let Ok(mut guard) = self.records.lock() else {
                return;
            };
            guard.insert(proposal_id, record);
            guard.clone()
        };
        let _ = write_json_atomic(&self.path, &snapshot, 0o600);
    }
}

/// Persistent proposer replica and state for one domain.
pub(crate) struct ProposerHandle {
    domain: String,
    cfg: ProposerConfig,
    source: Source,
    store: ProposerStateStore,
    drives_subscribed: Mutex<HashSet<String>>,
    /// Open tool run context for `graph.propose`, reopened if unbound/expired.
    run_context: Mutex<Option<String>>,
}

impl ProposerHandle {
    pub(crate) fn open(
        domain: &str,
        url: &str,
        cfg: ProposerConfig,
        state: &Path,
    ) -> Result<Self, (u8, Value)> {
        let files_cscope = keeper_files::client_scope(&cfg.actor, &cfg.client);
        let graph_cscope = graph_scope::client_scope(&cfg.actor, &cfg.client);
        // Subscribe ONLY to units the server grants a `proposer` tool
        // (`keeper-hq/server/src/files/scopes.ts` & `graph/authority.ts`):
        // never `files_page`, `files_sources`, `files_reviewer`, `files_facts`,
        // `files_live`, or `kg_reviewer`.
        let units = vec![
            Unit::of(keeper_files::DOMAIN_VARIABLE, domain),
            Unit::of(keeper_files::CLIENT_VARIABLE, &files_cscope),
            Unit::of(keeper_files::PROPOSAL_VARIABLE, &cfg.actor),
            Unit::of(graph_scope::GRAPH_VARIABLE, domain),
            Unit::of(graph_scope::CLIENT_VARIABLE, &graph_cscope),
            Unit::of(graph_scope::PROPOSAL_VARIABLE, &cfg.actor),
        ];
        let replica = SyncularReplica::open(ReplicaSpec {
            database: domain.to_owned(),
            path: state.join(format!("{domain}.proposer.sqlite")),
            client_id: Some(cfg.client.clone()),
            link: Some(Link {
                base_url: format!("{url}/{domain}"),
                token: cfg.token.clone(),
                store: StoreSlot::default(),
            }),
            units,
            watch_presence: None,
        })
        .map_err(|e| err_failure("replica", &format!("failed to open proposer replica: {e}")))?;

        let source = Source {
            database: domain.to_owned(),
            replica: Arc::new(replica),
            actor: cfg.actor.clone(),
            client: cfg.client.clone(),
        };
        let store = ProposerStateStore::load(state.join(format!("{domain}.proposer-state.json")));

        Ok(Self {
            domain: domain.to_owned(),
            cfg,
            source,
            store,
            drives_subscribed: Mutex::new(HashSet::new()),
            run_context: Mutex::new(None),
        })
    }

    pub(crate) fn close(&self) {
        self.source.replica.close();
        let _ = self.source.replica.join();
    }

    /// Sync core proposer units (`files_domain`, `files_proposal`, `kg_graph`,
    /// `kg_proposal`) and subscribe to any requested non-reserved drives.
    fn sync_for_drives(&self, drives: &BTreeSet<String>) -> Result<(), StopReason> {
        self.wait_connected()?;

        let head_drives = self.live_head_drives();
        let mut newly_subscribed = false;
        for drive in drives {
            if is_reserved_drive(drive) || !head_drives.contains_key(drive) {
                continue;
            }
            let dkey = drive_key(&self.domain, drive);
            let need = self
                .drives_subscribed
                .lock()
                .map_or(true, |set| !set.contains(&dkey));
            if need
                && self
                    .source
                    .replica
                    .subscribe(Unit::of(keeper_files::DRIVE_VARIABLE, &dkey))
                    .is_ok()
            {
                if let Ok(mut set) = self.drives_subscribed.lock() {
                    set.insert(dkey);
                }
                newly_subscribed = true;
            }
        }

        if newly_subscribed {
            self.source.replica.sync_now();
            self.wait_connected()?;
            // Wait briefly for newly subscribed drive units to settle (either
            // granted or revoked by the server).
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if self.source.replica.state().link == LinkState::Refused {
                    return Err(StopReason::GrantRefused("credential_refused".to_owned()));
                }
                let granted = self
                    .source
                    .replica
                    .granted("files_entries", keeper_files::DRIVE_VARIABLE)
                    .unwrap_or_default();
                let wanted_keys: Vec<String> = drives
                    .iter()
                    .filter(|d| !is_reserved_drive(d) && head_drives.contains_key(*d))
                    .map(|d| drive_key(&self.domain, d))
                    .collect();
                if wanted_keys.is_empty()
                    || wanted_keys.iter().all(|k| {
                        granted.contains(k) || self.unit_revoked(keeper_files::DRIVE_VARIABLE, k)
                    })
                {
                    break;
                }
                self.source.replica.sync_now();
                std::thread::sleep(Duration::from_millis(25));
            }
        } else {
            // Pull latest proposals & entries so duplicate checks and revision
            // checks see the freshest state.
            self.source.replica.sync_now();
            std::thread::sleep(Duration::from_millis(60));
            if self.source.replica.state().link == LinkState::Refused {
                return Err(StopReason::GrantRefused("credential_refused".to_owned()));
            }
        }

        Ok(())
    }

    fn wait_connected(&self) -> Result<(), StopReason> {
        self.source.replica.sync_now();
        let deadline = Instant::now() + SYNC_WAIT;
        loop {
            match self.source.replica.state().link {
                LinkState::Connected => {
                    let has_domain = self
                        .source
                        .replica
                        .granted("files_head", keeper_files::DOMAIN_VARIABLE)
                        .is_ok_and(|v| v.contains(&self.domain));
                    let has_graph = self
                        .source
                        .replica
                        .granted("kg_nodes", graph_scope::GRAPH_VARIABLE)
                        .is_ok_and(|v| v.contains(&self.domain));
                    let domain_revoked =
                        self.unit_revoked(keeper_files::DOMAIN_VARIABLE, &self.domain);
                    let graph_revoked =
                        self.unit_revoked(graph_scope::GRAPH_VARIABLE, &self.domain);
                    if domain_revoked && graph_revoked {
                        return Err(StopReason::GrantRefused("forbidden".to_owned()));
                    }
                    if (has_domain || domain_revoked) && (has_graph || graph_revoked) {
                        return Ok(());
                    }
                }
                LinkState::Refused => {
                    return Err(StopReason::GrantRefused("credential_refused".to_owned()));
                }
                LinkState::Closed | LinkState::Local => {
                    return Err(StopReason::FailedHalfWay(
                        "proposer replica closed".to_owned(),
                    ));
                }
                LinkState::Offline | LinkState::Connecting => {}
            }
            if Instant::now() >= deadline {
                return Err(StopReason::FailedHalfWay(
                    "proposer replica could not sync".to_owned(),
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn unit_revoked(&self, variable: &str, value: &str) -> bool {
        let Ok(rows) = self.source.replica.query(
            "SELECT status FROM _keeper_units WHERE variable = ?1 AND value = ?2",
            &[json!(variable), json!(value)],
        ) else {
            return false;
        };
        rows.first()
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            == Some("revoked")
    }

    fn live_head_drives(&self) -> BTreeMap<String, String> {
        let Ok(rows) = self.source.replica.query(
            "SELECT drives FROM files_head WHERE domain = ?1",
            &[json!(self.domain)],
        ) else {
            return BTreeMap::new();
        };
        let Some(raw) = rows.first().and_then(|r| r.get("drives")) else {
            return BTreeMap::new();
        };
        let parsed: Option<Value> = match raw {
            Value::String(s) => serde_json::from_str(s).ok(),
            Value::Array(_) => Some(raw.clone()),
            _ => None,
        };
        let Some(Value::Array(arr)) = parsed else {
            return BTreeMap::new();
        };
        arr.iter()
            .filter_map(|item| {
                let name = item.get("name").and_then(Value::as_str)?;
                let root_id = item.get("root_id").and_then(Value::as_str)?;
                if name.is_empty() || root_id.is_empty() || is_reserved_drive(name) {
                    return None;
                }
                Some((name.to_owned(), root_id.to_owned()))
            })
            .collect()
    }

    /// Process validated suggestions for one finished job.
    ///
    /// `should_stop` is checked before every proposal submission so
    /// cancellation or runner shutdown halts immediately without creating
    /// further proposals.
    pub(crate) fn apply_suggestions<F>(
        &self,
        job_id: &str,
        expected_drive: Option<&str>,
        raw_suggestions: &Value,
        mut should_stop: F,
    ) -> ProposalBatchOutcome
    where
        F: FnMut() -> Option<StopReason>,
    {
        let mut outcome = ProposalBatchOutcome::default();

        if let Some(reason) = should_stop() {
            outcome.stop = Some(reason);
            return outcome;
        }

        let Some(items) = raw_suggestions.as_array() else {
            outcome.dropped = 1;
            return outcome;
        };
        if items.is_empty() {
            return outcome;
        }

        let overflow = items.len().saturating_sub(MAX_SUGGESTIONS);
        outcome.dropped += overflow;
        let bounded = &items[..items.len().min(MAX_SUGGESTIONS)];

        // Pre-parse shape & collect candidate drives to subscribe.
        let mut parsed: Vec<ParsedSuggestion> = Vec::new();
        let mut seen_entries: HashSet<String> = HashSet::new();
        let mut candidate_drives: BTreeSet<String> = BTreeSet::new();
        for raw in bounded {
            match parse_suggestion(raw, &self.domain, expected_drive) {
                Some(s) => {
                    if !seen_entries.insert(s.entry_id.clone()) {
                        outcome.dropped += 1;
                        continue;
                    }
                    candidate_drives.insert(s.drive.clone());
                    parsed.push(s);
                }
                None => {
                    outcome.dropped += 1;
                }
            }
        }

        if parsed.is_empty() {
            return outcome;
        }

        if let Some(reason) = should_stop() {
            outcome.stop = Some(reason);
            return outcome;
        }

        if let Err(stop) = self.sync_for_drives(&candidate_drives) {
            outcome.remaining = parsed.len();
            outcome.stop = Some(stop);
            return outcome;
        }

        // Cache drive topics per drive so we compute them at most once per run.
        let head_drives = self.live_head_drives();
        let single_drive = head_drives.len() == 1;
        let mut topics_cache: HashMap<String, BTreeSet<String>> = HashMap::new();

        // Validate every parsed suggestion against the live synced replica.
        let mut validated: Vec<ValidatedSuggestion> = Vec::new();
        for s in parsed {
            let Some(root_id) = head_drives.get(&s.drive) else {
                outcome.dropped += 1;
                continue;
            };
            let topics = topics_cache
                .entry(s.drive.clone())
                .or_insert_with(|| self.drive_topics(&s.drive, root_id, single_drive));
            match self.validate_against_replica(&s, root_id, topics) {
                Some(v) => validated.push(v),
                None => outcome.dropped += 1,
            }
        }

        if validated.is_empty() {
            return outcome;
        }

        // Build concrete proposal actions (deterministic order: as listed; file
        // move then graph tags per entry).
        let mut actions: Vec<PlannedAction> = Vec::new();
        for v in validated {
            if let Some(target_dir) = v.target_dir {
                actions.push(PlannedAction::FileMove {
                    entry: v.entry.clone(),
                    target_dir_id: target_dir.id,
                    target_folder: target_dir.folder_path,
                    reason: v.reason.clone(),
                });
            }
            if !v.tags.is_empty() {
                actions.push(PlannedAction::GraphTags {
                    entry: v.entry,
                    tags: v.tags,
                    reason: v.reason,
                });
            }
        }

        let total = actions.len();
        for (idx, action) in actions.into_iter().enumerate() {
            if let Some(reason) = should_stop() {
                outcome.remaining = total - idx;
                outcome.stop = Some(reason);
                return outcome;
            }

            match action {
                PlannedAction::FileMove {
                    entry,
                    target_dir_id,
                    target_folder,
                    reason,
                } => match self.execute_file_move(
                    job_id,
                    &entry,
                    &target_dir_id,
                    &target_folder,
                    &reason,
                    &mut should_stop,
                ) {
                    ActionResult::Made(p) => outcome.made.push(p),
                    ActionResult::SkippedExisting => outcome.skipped_existing += 1,
                    ActionResult::Dropped => outcome.dropped += 1,
                    ActionResult::Stop(stop) => {
                        outcome.remaining = total - idx;
                        outcome.stop = Some(stop);
                        return outcome;
                    }
                },
                PlannedAction::GraphTags {
                    entry,
                    tags,
                    reason,
                } => {
                    match self.execute_graph_tags(job_id, &entry, &tags, &reason, &mut should_stop)
                    {
                        ActionResult::Made(p) => outcome.made.push(p),
                        ActionResult::SkippedExisting => outcome.skipped_existing += 1,
                        ActionResult::Dropped => outcome.dropped += 1,
                        ActionResult::Stop(stop) => {
                            outcome.remaining = total - idx;
                            outcome.stop = Some(stop);
                            return outcome;
                        }
                    }
                }
            }
        }

        outcome
    }

    fn validate_against_replica(
        &self,
        s: &ParsedSuggestion,
        root_id: &str,
        drive_topics: &BTreeSet<String>,
    ) -> Option<ValidatedSuggestion> {
        let dkey = drive_key(&self.domain, &s.drive);

        // 1. Entry must exist as a live `file` on this exact drive and revision.
        let entry = self.live_entry(&s.entry_id)?;
        if entry.kind != "file"
            || entry.lifecycle != "live"
            || entry.drive_key != dkey
            || entry.revision != s.revision
        {
            return None;
        }
        if admit_name(&entry.name).is_err() {
            return None;
        }

        // 2. If a move folder is suggested, it must exist as a live `dir` on
        //    the SAME drive, differ from the current parent, and have no live
        //    sibling with the same folded filename.
        let target_dir = if let Some(folder_path) = &s.folder {
            let dir = self.resolve_live_dir(&dkey, root_id, folder_path)?;
            if entry.parent_id == dir.id {
                return None;
            }
            if self.dir_has_live_child(&dkey, &dir.id, &entry.name) {
                return None;
            }
            Some(ResolvedDir {
                id: dir.id,
                folder_path: folder_path.clone(),
            })
        } else {
            None
        };

        // 3. If tags are suggested, EVERY tag must belong to this drive's own
        //    topics (hostile/unknown tags drop the suggestion).
        let mut validated_tags = Vec::new();
        let mut seen_tags = BTreeSet::new();
        for tag in &s.tags {
            if !drive_topics.contains(tag) {
                return None;
            }
            if seen_tags.insert(tag.clone()) {
                validated_tags.push(tag.clone());
            }
        }

        if target_dir.is_none() && validated_tags.is_empty() {
            return None;
        }

        Some(ValidatedSuggestion {
            entry,
            target_dir,
            tags: validated_tags,
            reason: s.reason.clone(),
        })
    }

    fn live_entry(&self, entry_id: &str) -> Option<ReplicaEntry> {
        let rows = self
            .source
            .replica
            .query(
                "SELECT id, drive_key, parent_id, name, kind, lifecycle, revision, mtime_ms \
                 FROM files_entries WHERE id = ?1",
                &[json!(entry_id)],
            )
            .ok()?;
        row_to_entry(rows.first()?)
    }

    fn resolve_live_dir(
        &self,
        dkey: &str,
        root_id: &str,
        folder_path: &str,
    ) -> Option<ReplicaEntry> {
        let segments = keeper_paths::plain_segments(folder_path).ok()?;
        if segments.is_empty() {
            return None;
        }
        let root_rows = self
            .source
            .replica
            .query(
                "SELECT id, drive_key, parent_id, name, kind, lifecycle, revision, mtime_ms \
                 FROM files_entries \
                 WHERE id = ?1 AND drive_key = ?2 AND lifecycle = 'live' AND kind = 'dir'",
                &[json!(root_id), json!(dkey)],
            )
            .ok()?;
        let mut current = row_to_entry(root_rows.first()?)?;

        for seg in segments {
            let name = seg.to_str()?;
            let folded = keeper_paths::names::name_fold(name);
            let child_rows = self
                .source
                .replica
                .query(
                    "SELECT id, drive_key, parent_id, name, kind, lifecycle, revision, mtime_ms \
                     FROM files_entries \
                     WHERE drive_key = ?1 AND parent_id = ?2 AND id <> parent_id \
                       AND name_fold = ?3 AND lifecycle = 'live'",
                    &[json!(dkey), json!(current.id), json!(folded)],
                )
                .ok()?;
            let child = row_to_entry(child_rows.first()?)?;
            if child.kind != "dir" {
                return None;
            }
            current = child;
        }
        Some(current)
    }

    fn dir_has_live_child(&self, dkey: &str, parent_id: &str, name: &str) -> bool {
        let folded = keeper_paths::names::name_fold(name);
        let Ok(rows) = self.source.replica.query(
            "SELECT id FROM files_entries \
             WHERE drive_key = ?1 AND parent_id = ?2 AND id <> parent_id \
               AND name_fold = ?3 AND lifecycle = 'live' \
             LIMIT 1",
            &[json!(dkey), json!(parent_id), json!(folded)],
        ) else {
            return false;
        };
        !rows.is_empty()
    }

    /// Collect all normalised topic tags (`Collection` nodes with `keeper:tag`)
    /// belonging to `drive`.
    ///
    /// When the drive root entry has a bound active `Collection` node in
    /// `kg_file_refs`, walks reachable active `Collection` nodes from that root
    /// along active `contains` edges. When the drive root has no bound node:
    /// - if the domain has multiple drives, fails closed (returns empty set so
    ///   topics from another drive can never leak in);
    /// - if the domain has a single drive, accepts active `Collection` topics
    ///   in this domain.
    fn drive_topics(&self, _drive: &str, root_id: &str, single_drive: bool) -> BTreeSet<String> {
        let root_node_id = self
            .source
            .replica
            .query(
                "SELECT r.node_id FROM kg_file_refs r \
                 JOIN kg_nodes n ON n.id = r.node_id AND n.graph = r.graph \
                 WHERE r.graph = ?1 AND r.entry_id = ?2 AND n.lifecycle = 'active' LIMIT 1",
                &[json!(self.domain), json!(root_id)],
            )
            .ok()
            .and_then(|rows| rows.first().and_then(|r| text_col(r, "node_id")));

        let mut topics = BTreeSet::new();

        if let Some(root_id) = root_node_id {
            // Bounded BFS over active `contains` edges from the drive root node.
            let mut visited: HashSet<String> = HashSet::new();
            let mut queue: VecDeque<String> = VecDeque::new();
            visited.insert(root_id.clone());
            queue.push_back(root_id);

            const MAX_VISITED_COLLECTIONS: usize = 2_048;
            while let Some(node_id) = queue.pop_front() {
                if let Ok(rows) = self.source.replica.query(
                    "SELECT kind, properties FROM kg_nodes \
                     WHERE graph = ?1 AND id = ?2 AND lifecycle = 'active'",
                    &[json!(self.domain), json!(node_id)],
                ) {
                    if let Some(row) = rows.first() {
                        if text_col(row, "kind").as_deref() == Some("Collection") {
                            if let Some(tag) = extract_topic_tag(row.get("properties")) {
                                topics.insert(tag);
                            }
                        }
                    }
                }
                if visited.len() >= MAX_VISITED_COLLECTIONS {
                    break;
                }
                if let Ok(edges) = self.source.replica.query(
                    "SELECT e.to_id FROM kg_edges e \
                     JOIN kg_nodes n ON n.id = e.to_id AND n.graph = e.graph \
                     WHERE e.graph = ?1 AND e.from_id = ?2 AND e.type = 'contains' \
                       AND e.lifecycle = 'active' AND n.lifecycle = 'active' \
                       AND n.kind = 'Collection'",
                    &[json!(self.domain), json!(node_id)],
                ) {
                    for edge in edges {
                        if visited.len() >= MAX_VISITED_COLLECTIONS {
                            break;
                        }
                        if let Some(to_id) = text_col(&edge, "to_id") {
                            if visited.insert(to_id.clone()) {
                                queue.push_back(to_id);
                            }
                        }
                    }
                }
            }
            return topics;
        }

        if !single_drive {
            return topics;
        }

        if let Ok(rows) = self.source.replica.query(
            "SELECT properties FROM kg_nodes \
             WHERE graph = ?1 AND kind = 'Collection' AND lifecycle = 'active'",
            &[json!(self.domain)],
        ) {
            for row in rows {
                if let Some(tag) = extract_topic_tag(row.get("properties")) {
                    topics.insert(tag);
                }
            }
        }
        topics
    }

    fn execute_file_move<F>(
        &self,
        job_id: &str,
        entry: &ReplicaEntry,
        target_dir_id: &str,
        target_folder: &str,
        reason: &str,
        should_stop: &mut F,
    ) -> ActionResult
    where
        F: FnMut() -> Option<StopReason>,
    {
        let proposal_id =
            deterministic_ulid("proposal_id", &self.domain, job_id, &entry.id, "file");
        let request_id = deterministic_ulid("request_id", &self.domain, job_id, &entry.id, "file");
        let summary = format_file_proposal_summary(target_folder, reason);

        // 1. Check synced `files_proposals` for this job's proposal or an
        //    earlier open/refused proposal for the same entry at this revision.
        match self.check_existing_file_proposal(&proposal_id, &entry.id, &entry.revision) {
            ExistingCheck::MadeByThisJob => {
                return ActionResult::Made(MadeProposal {
                    id: proposal_id,
                    kind: "file",
                    summary,
                });
            }
            ExistingCheck::SuppressedByEarlier => return ActionResult::SkippedExisting,
            ExistingCheck::None => {}
        }

        let payload = json!({
            "proposal_id": proposal_id,
            "base_revision": null,
            "change": {
                "operations": [
                    {
                        "op": "move",
                        "id": entry.id,
                        "expected_revision": entry.revision,
                        "parent_id": target_dir_id,
                        "name": entry.name,
                    }
                ]
            },
            "reviewers": self.cfg.reviewers,
            "expires_at_ms": null,
        });
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": payload,
        });

        let receipt_id = format!(
            "files.propose/{request_id}/{}",
            keeper_files::client_scope(&self.cfg.actor, &self.cfg.client)
        );

        let mut backoff = Duration::from_millis(100);
        for attempt in 0..=MAX_TRANSIENT_RETRIES {
            if let Some(stop) = should_stop() {
                return ActionResult::Stop(stop);
            }
            match self
                .source
                .replica
                .remote_command("files.propose", &request_id, params.clone())
            {
                Ok(_) => match self.wait_files_receipt(&receipt_id) {
                    Some(FilesReceiptOutcome::Proposed) => {
                        self.store.insert(
                            proposal_id.clone(),
                            RecordedProposal {
                                entry_id: entry.id.clone(),
                                entry_revision: entry.revision.clone(),
                                kind: "file".to_owned(),
                                job_id: job_id.to_owned(),
                            },
                        );
                        return ActionResult::Made(MadeProposal {
                            id: proposal_id,
                            kind: "file",
                            summary,
                        });
                    }
                    Some(FilesReceiptOutcome::OpenLimit) => {
                        return ActionResult::Stop(StopReason::OpenLimit);
                    }
                    Some(FilesReceiptOutcome::GrantRefused(code)) => {
                        return ActionResult::Stop(StopReason::GrantRefused(code));
                    }
                    Some(FilesReceiptOutcome::InvalidChange) => {
                        self.source.replica.sync_now();
                        std::thread::sleep(Duration::from_millis(50));
                        if self.files_proposal_exists(&proposal_id) {
                            return ActionResult::Made(MadeProposal {
                                id: proposal_id,
                                kind: "file",
                                summary,
                            });
                        }
                        return ActionResult::Dropped;
                    }
                    Some(FilesReceiptOutcome::ItemRefused) => return ActionResult::Dropped,
                    None => {
                        if attempt == MAX_TRANSIENT_RETRIES {
                            return ActionResult::Stop(StopReason::FailedHalfWay(
                                "files.propose receipt timed out".to_owned(),
                            ));
                        }
                    }
                },
                Err(error) => match classify_transport_error(&error) {
                    TransportKind::OpenLimit => return ActionResult::Stop(StopReason::OpenLimit),
                    TransportKind::GrantRefused(code) => {
                        return ActionResult::Stop(StopReason::GrantRefused(code));
                    }
                    TransportKind::InvalidChange => {
                        self.source.replica.sync_now();
                        std::thread::sleep(Duration::from_millis(50));
                        if self.files_proposal_exists(&proposal_id) {
                            return ActionResult::Made(MadeProposal {
                                id: proposal_id,
                                kind: "file",
                                summary,
                            });
                        }
                        return ActionResult::Dropped;
                    }
                    TransportKind::ItemRefused => return ActionResult::Dropped,
                    TransportKind::Transient(msg) => {
                        if attempt == MAX_TRANSIENT_RETRIES {
                            return ActionResult::Stop(StopReason::FailedHalfWay(msg));
                        }
                    }
                },
            }
            std::thread::sleep(backoff);
            backoff = (backoff.saturating_mul(2)).min(Duration::from_secs(1));
        }

        ActionResult::Stop(StopReason::FailedHalfWay(
            "files.propose retries exhausted".to_owned(),
        ))
    }

    fn execute_graph_tags<F>(
        &self,
        job_id: &str,
        entry: &ReplicaEntry,
        tags: &[String],
        reason: &str,
        should_stop: &mut F,
    ) -> ActionResult
    where
        F: FnMut() -> Option<StopReason>,
    {
        let proposal_id =
            deterministic_ulid("proposal_id", &self.domain, job_id, &entry.id, "graph");
        let request_id = deterministic_ulid("request_id", &self.domain, job_id, &entry.id, "graph");
        let resource_node_id =
            deterministic_ulid("resource_node", &self.domain, job_id, &entry.id, "graph");

        let existing_node = self.active_file_node(&entry.id);
        if let Some(node) = &existing_node {
            if matches!(node.kind.as_str(), "Vocabulary" | "Guidance") {
                return ActionResult::Dropped;
            }
        }

        // Filter out tags already present on the active node.
        let effective_tags: Vec<String> = if let Some(node) = &existing_node {
            let current = self.node_tags(&node.id);
            tags.iter()
                .filter(|t| !current.contains(t.as_str()))
                .cloned()
                .collect()
        } else {
            tags.to_vec()
        };

        let summary = format_graph_proposal_summary(
            if effective_tags.is_empty() {
                tags
            } else {
                &effective_tags
            },
            reason,
        );

        // 1. Check synced `kg_proposals` for this job's proposal or an earlier
        //    open/refused proposal for the same entry at this revision.
        match self.check_existing_graph_proposal(
            &proposal_id,
            entry,
            existing_node.as_ref().map(|n| n.id.as_str()),
        ) {
            ExistingCheck::MadeByThisJob => {
                return ActionResult::Made(MadeProposal {
                    id: proposal_id,
                    kind: "graph",
                    summary,
                });
            }
            ExistingCheck::SuppressedByEarlier => return ActionResult::SkippedExisting,
            ExistingCheck::None => {}
        }

        if effective_tags.is_empty() {
            return ActionResult::SkippedExisting;
        }

        // Build and validate Change + Proposal using keeper-graph-protocol's
        // own contract builders so the payload is guaranteed valid.
        let mut ops: Vec<ChangeOp> = Vec::with_capacity(effective_tags.len() + 1);
        let (target_node_id, expected_node_rev) = match &existing_node {
            Some(node) => (node.id.clone(), Some(node.revision.clone())),
            None => {
                let mut properties = Map::new();
                properties.insert(
                    "$locator".to_owned(),
                    json!({
                        "kind": "internal",
                        "management": "managed",
                        "locator": file_ref::text(&self.domain, &entry.id),
                        "selector": null,
                        "version": null,
                        "format": null,
                    }),
                );
                ops.push(ChangeOp::CreateNode {
                    id: resource_node_id.clone(),
                    kind: "Resource".to_owned(),
                    title: sanitize_single_line(&entry.name, 200, &format!("File {}", entry.id)),
                    description: None,
                    properties,
                });
                (resource_node_id, None)
            }
        };
        for tag in &effective_tags {
            ops.push(ChangeOp::AddTag {
                node_id: target_node_id.clone(),
                tag: tag.clone(),
                expected_revision: expected_node_rev.clone(),
            });
        }

        let Ok(change) = Change::new(ops, None, None, normalise_tag) else {
            return ActionResult::Dropped;
        };
        let Ok(proposal) = GraphProposal::new(
            proposal_id.clone(),
            None,
            change,
            self.cfg.reviewers.clone(),
            None,
        ) else {
            return ActionResult::Dropped;
        };
        let payload = proposal.payload();

        let requests = GraphRequests::new(self.source.clone());
        let mut refreshed_context = false;
        let mut backoff = Duration::from_millis(100);

        for attempt in 0..=MAX_TRANSIENT_RETRIES {
            if let Some(stop) = should_stop() {
                return ActionResult::Stop(stop);
            }
            let context = match self.ensure_run_context() {
                Ok(ctx) => ctx,
                Err(stop) => return ActionResult::Stop(stop),
            };
            let request = GraphRequest {
                request_id: request_id.clone(),
                context_id: Some(context.clone()),
                payload: payload.clone(),
            };
            let Ok(key) = requests.key(GRAPH_PROPOSE, &request) else {
                return ActionResult::Dropped;
            };

            let submit_res = requests.submit(&key, &request);
            match submit_res {
                Ok(submitted) => {
                    if let Err(err) = submitted.result() {
                        match classify_transport_error(err) {
                            TransportKind::OpenLimit => {
                                return ActionResult::Stop(StopReason::OpenLimit);
                            }
                            TransportKind::GrantRefused(code) => {
                                return ActionResult::Stop(StopReason::GrantRefused(code));
                            }
                            TransportKind::InvalidChange => {
                                self.source.replica.sync_now();
                                std::thread::sleep(Duration::from_millis(50));
                                if self.graph_proposal_exists(&proposal_id) {
                                    return ActionResult::Made(MadeProposal {
                                        id: proposal_id,
                                        kind: "graph",
                                        summary,
                                    });
                                }
                                return ActionResult::Dropped;
                            }
                            TransportKind::ItemRefused => {
                                if is_stale_context_error(err) && !refreshed_context {
                                    self.clear_run_context();
                                    refreshed_context = true;
                                    continue;
                                }
                                return ActionResult::Dropped;
                            }
                            TransportKind::Transient(msg) => {
                                if attempt == MAX_TRANSIENT_RETRIES {
                                    return ActionResult::Stop(StopReason::FailedHalfWay(msg));
                                }
                                std::thread::sleep(backoff);
                                backoff = (backoff.saturating_mul(2)).min(Duration::from_secs(1));
                                continue;
                            }
                        }
                    }

                    match self.wait_graph_outcome(&requests, &key, &submitted, &context) {
                        Some(GraphOutcomeResult::Proposed) => {
                            self.store.insert(
                                proposal_id.clone(),
                                RecordedProposal {
                                    entry_id: entry.id.clone(),
                                    entry_revision: entry.revision.clone(),
                                    kind: "graph".to_owned(),
                                    job_id: job_id.to_owned(),
                                },
                            );
                            return ActionResult::Made(MadeProposal {
                                id: proposal_id,
                                kind: "graph",
                                summary,
                            });
                        }
                        Some(GraphOutcomeResult::OpenLimit) => {
                            return ActionResult::Stop(StopReason::OpenLimit);
                        }
                        Some(GraphOutcomeResult::GrantRefused(code)) => {
                            return ActionResult::Stop(StopReason::GrantRefused(code));
                        }
                        Some(GraphOutcomeResult::StaleContext) if !refreshed_context => {
                            self.clear_run_context();
                            refreshed_context = true;
                            continue;
                        }
                        Some(GraphOutcomeResult::StaleContext) => {
                            return ActionResult::Stop(StopReason::GrantRefused(
                                "context_unbound".to_owned(),
                            ));
                        }
                        Some(GraphOutcomeResult::InvalidChange) => {
                            self.source.replica.sync_now();
                            std::thread::sleep(Duration::from_millis(50));
                            if self.graph_proposal_exists(&proposal_id) {
                                return ActionResult::Made(MadeProposal {
                                    id: proposal_id,
                                    kind: "graph",
                                    summary,
                                });
                            }
                            return ActionResult::Dropped;
                        }
                        Some(GraphOutcomeResult::ItemRefused) => return ActionResult::Dropped,
                        None => {
                            if attempt == MAX_TRANSIENT_RETRIES {
                                return ActionResult::Stop(StopReason::FailedHalfWay(
                                    "graph.propose receipt timed out".to_owned(),
                                ));
                            }
                        }
                    }
                }
                Err(_) => {
                    return ActionResult::Dropped;
                }
            }
            std::thread::sleep(backoff);
            backoff = (backoff.saturating_mul(2)).min(Duration::from_secs(1));
        }

        ActionResult::Stop(StopReason::FailedHalfWay(
            "graph.propose retries exhausted".to_owned(),
        ))
    }

    fn ensure_run_context(&self) -> Result<String, StopReason> {
        if let Ok(guard) = self.run_context.lock() {
            if let Some(ctx) = guard.as_ref() {
                return Ok(ctx.clone());
            }
        }
        let rows = self
            .source
            .replica
            .remote_query(OPEN_RUN, json!({ "version": 1 }))
            .map_err(|e| match classify_transport_error(&e) {
                TransportKind::OpenLimit => StopReason::OpenLimit,
                TransportKind::GrantRefused(code) => StopReason::GrantRefused(code),
                TransportKind::Transient(msg) => StopReason::FailedHalfWay(msg),
                TransportKind::InvalidChange | TransportKind::ItemRefused => {
                    StopReason::GrantRefused(error_code_of(&e))
                }
            })?;
        let context = rows
            .first()
            .and_then(|r| text_col(r, "context"))
            .ok_or_else(|| {
                StopReason::FailedHalfWay("hq.tool.open_run returned no context".to_owned())
            })?;
        self.source
            .replica
            .remote_query(
                ADMIT_READ,
                json!({
                    "version": 1,
                    "context": context,
                    "domain": self.domain,
                }),
            )
            .map_err(|e| match classify_transport_error(&e) {
                TransportKind::OpenLimit => StopReason::OpenLimit,
                TransportKind::GrantRefused(code) => StopReason::GrantRefused(code),
                TransportKind::Transient(msg) => StopReason::FailedHalfWay(msg),
                TransportKind::InvalidChange | TransportKind::ItemRefused => {
                    StopReason::GrantRefused(error_code_of(&e))
                }
            })?;
        if let Ok(mut guard) = self.run_context.lock() {
            *guard = Some(context.clone());
        }
        Ok(context)
    }

    fn clear_run_context(&self) {
        if let Ok(mut guard) = self.run_context.lock() {
            *guard = None;
        }
    }

    fn active_file_node(&self, entry_id: &str) -> Option<ReplicaNode> {
        let rows = self
            .source
            .replica
            .query(
                "SELECT n.id, n.kind, n.revision FROM kg_file_refs r \
                 JOIN kg_nodes n ON n.id = r.node_id AND n.graph = r.graph \
                 WHERE r.graph = ?1 AND r.entry_id = ?2 AND n.lifecycle = 'active' LIMIT 1",
                &[json!(self.domain), json!(entry_id)],
            )
            .ok()?;
        let row = rows.first()?;
        Some(ReplicaNode {
            id: text_col(row, "id")?,
            kind: text_col(row, "kind")?,
            revision: decimal_col(row, "revision")?,
        })
    }

    fn node_tags(&self, node_id: &str) -> HashSet<String> {
        let Ok(rows) = self.source.replica.query(
            "SELECT t.text FROM kg_node_tags nt \
             JOIN kg_tags t ON t.id = nt.tag_id AND t.graph = nt.graph \
             WHERE nt.graph = ?1 AND nt.node_id = ?2",
            &[json!(self.domain), json!(node_id)],
        ) else {
            return HashSet::new();
        };
        rows.into_iter()
            .filter_map(|r| text_col(&r, "text"))
            .collect()
    }

    fn files_proposal_exists(&self, proposal_id: &str) -> bool {
        self.source
            .replica
            .query(
                "SELECT id FROM files_proposals WHERE domain = ?1 AND proposal_id = ?2 LIMIT 1",
                &[json!(self.domain), json!(proposal_id)],
            )
            .is_ok_and(|rows| !rows.is_empty())
    }

    fn graph_proposal_exists(&self, proposal_id: &str) -> bool {
        self.source
            .replica
            .query(
                "SELECT id FROM kg_proposals WHERE graph = ?1 AND proposal_id = ?2 LIMIT 1",
                &[json!(self.domain), json!(proposal_id)],
            )
            .is_ok_and(|rows| !rows.is_empty())
    }

    fn check_existing_file_proposal(
        &self,
        this_job_proposal_id: &str,
        entry_id: &str,
        entry_revision: &str,
    ) -> ExistingCheck {
        let Ok(rows) = self.source.replica.query(
            "SELECT proposal_id, status, expires_at_ms, change FROM files_proposals \
             WHERE domain = ?1 AND proposer_actor = ?2",
            &[json!(self.domain), json!(self.cfg.actor)],
        ) else {
            return ExistingCheck::None;
        };
        let now = now_ms();
        let mut suppressed = false;
        for row in rows {
            let pid = text_col(&row, "proposal_id").unwrap_or_default();
            if pid == this_job_proposal_id {
                return ExistingCheck::MadeByThisJob;
            }
            let status = text_col(&row, "status").unwrap_or_default();
            let active_or_refused = match status.as_str() {
                "rejected" => true,
                "open" => int_col(&row, "expires_at_ms").is_none_or(|exp| exp > now),
                _ => false,
            };
            if !active_or_refused {
                continue;
            }
            let Some(change) = parse_json_col(row.get("change")) else {
                continue;
            };
            let ops = change
                .get("operations")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            for op in ops {
                if op.get("op").and_then(Value::as_str) == Some("move")
                    && op.get("id").and_then(Value::as_str) == Some(entry_id)
                    && op.get("expected_revision").and_then(Value::as_str) == Some(entry_revision)
                {
                    suppressed = true;
                }
            }
        }
        if suppressed {
            ExistingCheck::SuppressedByEarlier
        } else {
            ExistingCheck::None
        }
    }

    fn check_existing_graph_proposal(
        &self,
        this_job_proposal_id: &str,
        entry: &ReplicaEntry,
        existing_node_id: Option<&str>,
    ) -> ExistingCheck {
        let Ok(rows) = self.source.replica.query(
            "SELECT proposal_id, status, expires_at_ms, created_at_ms, change FROM kg_proposals \
             WHERE graph = ?1 AND proposer_actor = ?2",
            &[json!(self.domain), json!(self.cfg.actor)],
        ) else {
            return ExistingCheck::None;
        };
        let now = now_ms();
        let expected_locator = file_ref::text(&self.domain, &entry.id);
        let mut suppressed = false;

        for row in rows {
            let pid = text_col(&row, "proposal_id").unwrap_or_default();
            if pid == this_job_proposal_id {
                return ExistingCheck::MadeByThisJob;
            }
            let status = text_col(&row, "status").unwrap_or_default();
            let active_or_refused = match status.as_str() {
                "rejected" => true,
                "open" => int_col(&row, "expires_at_ms").is_none_or(|exp| exp > now),
                _ => false,
            };
            if !active_or_refused {
                continue;
            }
            let Some(change) = parse_json_col(row.get("change")) else {
                continue;
            };
            if !graph_change_targets_entry(&change, &expected_locator, existing_node_id) {
                continue;
            }
            // Match revision: local record first (exact string match), else
            // server timestamp (`mtime_ms` <= `created_at_ms`: file has not
            // been modified since the earlier proposal was recorded).
            let same_revision = if let Some(rec) = self.store.get(&pid) {
                rec.entry_id == entry.id && rec.entry_revision == entry.revision
            } else if let Some(created_at_ms) = int_col(&row, "created_at_ms") {
                entry.mtime_ms.is_none_or(|m| m <= created_at_ms)
            } else {
                true
            };
            if same_revision {
                suppressed = true;
            }
        }

        if suppressed {
            ExistingCheck::SuppressedByEarlier
        } else {
            ExistingCheck::None
        }
    }

    fn wait_files_receipt(&self, receipt_id: &str) -> Option<FilesReceiptOutcome> {
        let started = Instant::now();
        loop {
            if let Ok(rows) = self.source.replica.query(
                "SELECT outcome, reason, detail FROM files_receipts WHERE id = ?1",
                &[json!(receipt_id)],
            ) {
                if let Some(row) = rows.first() {
                    let outcome = text_col(row, "outcome").unwrap_or_default();
                    let reason = text_col(row, "reason");
                    let detail = parse_json_col(row.get("detail"));
                    let code = reason
                        .as_deref()
                        .or_else(|| {
                            detail
                                .as_ref()
                                .and_then(|d| d.get("code"))
                                .and_then(Value::as_str)
                        })
                        .unwrap_or_default();
                    return Some(match outcome.as_str() {
                        "proposed" => FilesReceiptOutcome::Proposed,
                        "conflict" => FilesReceiptOutcome::ItemRefused,
                        "rejected" => classify_files_rejection(code),
                        _ => FilesReceiptOutcome::ItemRefused,
                    });
                }
            }
            if started.elapsed() >= RECEIPT_WAIT {
                return None;
            }
            self.source.replica.sync_now();
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn wait_graph_outcome(
        &self,
        requests: &GraphRequests,
        key: &keeper_graph::outcome::RequestKey,
        attempt: &keeper_graph::outcome::Attempt,
        context_id: &str,
    ) -> Option<GraphOutcomeResult> {
        let started = Instant::now();
        loop {
            let receipt = requests.receipt(key).ok().flatten().or_else(|| {
                requests
                    .remote_receipt(key, Some(context_id))
                    .ok()
                    .flatten()
            });
            if let Some(r) = receipt {
                let resolved = requests.resolve(key, attempt, Some(&r));
                return Some(classify_graph_outcome(&resolved));
            }
            if started.elapsed() >= RECEIPT_WAIT {
                return None;
            }
            self.source.replica.sync_now();
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

#[derive(Debug, Clone)]
struct ReplicaEntry {
    id: String,
    drive_key: String,
    parent_id: String,
    name: String,
    kind: String,
    lifecycle: String,
    revision: String,
    mtime_ms: Option<u64>,
}

#[derive(Debug, Clone)]
struct ReplicaNode {
    id: String,
    kind: String,
    revision: String,
}

#[derive(Debug, Clone)]
struct ResolvedDir {
    id: String,
    folder_path: String,
}

#[derive(Debug, Clone)]
struct ParsedSuggestion {
    drive: String,
    entry_id: String,
    revision: String,
    folder: Option<String>,
    tags: Vec<String>,
    reason: String,
}

#[derive(Debug, Clone)]
struct ValidatedSuggestion {
    entry: ReplicaEntry,
    target_dir: Option<ResolvedDir>,
    tags: Vec<String>,
    reason: String,
}

enum PlannedAction {
    FileMove {
        entry: ReplicaEntry,
        target_dir_id: String,
        target_folder: String,
        reason: String,
    },
    GraphTags {
        entry: ReplicaEntry,
        tags: Vec<String>,
        reason: String,
    },
}

enum ActionResult {
    Made(MadeProposal),
    SkippedExisting,
    Dropped,
    Stop(StopReason),
}

enum ExistingCheck {
    MadeByThisJob,
    SuppressedByEarlier,
    None,
}

enum FilesReceiptOutcome {
    Proposed,
    OpenLimit,
    GrantRefused(String),
    InvalidChange,
    ItemRefused,
}

enum GraphOutcomeResult {
    Proposed,
    OpenLimit,
    GrantRefused(String),
    StaleContext,
    InvalidChange,
    ItemRefused,
}

enum TransportKind {
    OpenLimit,
    GrantRefused(String),
    InvalidChange,
    ItemRefused,
    Transient(String),
}

fn classify_files_rejection(code: &str) -> FilesReceiptOutcome {
    if code == PROPOSER_OPEN_LIMIT {
        return FilesReceiptOutcome::OpenLimit;
    }
    if is_grant_refusal_code(code) {
        return FilesReceiptOutcome::GrantRefused(code.to_owned());
    }
    if may_be_made_already(code) {
        return FilesReceiptOutcome::InvalidChange;
    }
    FilesReceiptOutcome::ItemRefused
}

fn classify_graph_code(code: &str) -> GraphOutcomeResult {
    if code == PROPOSER_OPEN_LIMIT {
        GraphOutcomeResult::OpenLimit
    } else if matches!(
        code,
        "context_unbound" | "context_expired" | "context_closed"
    ) {
        GraphOutcomeResult::StaleContext
    } else if is_grant_refusal_code(code) {
        GraphOutcomeResult::GrantRefused(code.to_owned())
    } else if may_be_made_already(code) {
        GraphOutcomeResult::InvalidChange
    } else {
        GraphOutcomeResult::ItemRefused
    }
}

fn classify_graph_outcome(outcome: &GraphOutcome) -> GraphOutcomeResult {
    match outcome {
        GraphOutcome::Proposed { .. } => GraphOutcomeResult::Proposed,
        GraphOutcome::Rejected { reason, detail } => {
            let code = detail
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or(reason.as_str());
            classify_graph_code(code)
        }
        GraphOutcome::TechnicalRefusal { code, .. } => classify_graph_code(code),
        GraphOutcome::Conflict { .. }
        | GraphOutcome::Accepted { .. }
        | GraphOutcome::PendingVisibility { .. }
        | GraphOutcome::Pending { .. }
        | GraphOutcome::Unsupported => GraphOutcomeResult::ItemRefused,
        GraphOutcome::IdempotencyMismatch => GraphOutcomeResult::InvalidChange,
    }
}

fn classify_transport_error(error: &ReplicaError) -> TransportKind {
    match error {
        ReplicaError::Rejected { code, .. }
        | ReplicaError::Remote {
            code,
            retryable: false,
            ..
        } => {
            if code == PROPOSER_OPEN_LIMIT {
                TransportKind::OpenLimit
            } else if is_grant_refusal_code(code) {
                TransportKind::GrantRefused(code.clone())
            } else if may_be_made_already(code) {
                TransportKind::InvalidChange
            } else {
                TransportKind::ItemRefused
            }
        }
        ReplicaError::Unheard { .. }
        | ReplicaError::NotSyncing
        | ReplicaError::Closed
        | ReplicaError::Client(_)
        | ReplicaError::Remote {
            retryable: true, ..
        } => TransportKind::Transient(sanitize_single_line(&error.to_string(), 160, "offline")),
    }
}

/// Refusals a proposal already made under the same ids also gets: the id is
/// taken, or the request was asked before from another run's context.
fn may_be_made_already(code: &str) -> bool {
    matches!(code, "invalid_change" | "idempotency_mismatch")
}

fn is_grant_refusal_code(code: &str) -> bool {
    matches!(
        code,
        "forbidden"
            | "unauthorised"
            | "unauthorized"
            | "outside_roots"
            | "propose_required"
            | "context_revoked"
            | "approval_binding"
            | "files.proposer_forbidden"
            | "kg.proposer_forbidden"
            | "sync.credential_refused"
            | "credential_refused"
    )
}

fn is_stale_context_error(error: &ReplicaError) -> bool {
    matches!(
        error,
        ReplicaError::Rejected { code, .. } | ReplicaError::Remote { code, .. }
        if matches!(code.as_str(), "context_unbound" | "context_expired" | "context_closed")
    )
}

fn error_code_of(error: &ReplicaError) -> String {
    match error {
        ReplicaError::Rejected { code, .. }
        | ReplicaError::Remote { code, .. }
        | ReplicaError::Unheard { code, .. } => code.clone(),
        ReplicaError::NotSyncing => "not_syncing".to_owned(),
        ReplicaError::Closed => "closed".to_owned(),
        ReplicaError::Client(_) => "client_error".to_owned(),
    }
}

fn graph_change_targets_entry(
    change: &Value,
    expected_locator: &str,
    existing_node_id: Option<&str>,
) -> bool {
    let Some(ops) = change.get("ops").and_then(Value::as_array) else {
        return false;
    };
    for op in ops {
        match op.get("op").and_then(Value::as_str) {
            Some("create_node") => {
                let loc = op
                    .get("properties")
                    .and_then(|p| p.get("$locator"))
                    .and_then(|l| l.get("locator"))
                    .and_then(Value::as_str);
                if loc == Some(expected_locator) {
                    return true;
                }
            }
            Some("add_tag") => {
                if let Some(nid) = existing_node_id {
                    if op.get("node_id").and_then(Value::as_str) == Some(nid) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Deterministic valid 26-char Crockford Base32 ULID derived from SHA-256 of
/// `(purpose, domain, job_id, entry_id, kind)`.
pub(crate) fn deterministic_ulid(
    purpose: &str,
    domain: &str,
    job_id: &str,
    entry_id: &str,
    kind: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"keeper.workflow.proposer.v1\0");
    hasher.update(purpose.as_bytes());
    hasher.update([0]);
    hasher.update(domain.as_bytes());
    hasher.update([0]);
    hasher.update(job_id.as_bytes());
    hasher.update([0]);
    hasher.update(entry_id.as_bytes());
    hasher.update([0]);
    hasher.update(kind.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    ulid::Ulid::from_bytes(bytes).to_string()
}

/// Pure shape and bound validation for one raw suggestion JSON value.
/// Returns `None` if any field is missing, unknown, malformed, or out of bounds.
fn parse_suggestion(
    raw: &Value,
    claimed_domain: &str,
    expected_drive: Option<&str>,
) -> Option<ParsedSuggestion> {
    let obj = raw.as_object()?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "domain" | "drive" | "entry_id" | "revision" | "folder" | "tags" | "reason"
        ) {
            return None;
        }
    }

    let domain = obj.get("domain")?.as_str()?;
    if domain != claimed_domain || domain == "makidrive" {
        return None;
    }

    let drive = obj.get("drive")?.as_str()?;
    if drive.is_empty()
        || drive != drive.trim()
        || has_control_char(drive)
        || drive.contains('/')
        || drive.contains('\\')
        || is_reserved_drive(drive)
    {
        return None;
    }
    if let Some(expected) = expected_drive.filter(|d| !d.is_empty()) {
        if drive != expected {
            return None;
        }
    }

    let entry_id = obj.get("entry_id")?.as_str()?;
    if !is_ulid(entry_id) {
        return None;
    }

    let revision = obj.get("revision")?.as_str()?;
    if !is_canonical_revision(revision) {
        return None;
    }

    let reason = validate_single_sentence_reason(obj.get("reason")?.as_str()?)?;

    let folder = match obj.get("folder") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(validate_folder_path(s)?),
        Some(_) => return None,
    };

    let tags = match obj.get("tags") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => {
            if arr.len() > MAX_TAGS_PER_FILE {
                return None;
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let raw_tag = item.as_str()?;
                if raw_tag.is_empty() || has_control_char(raw_tag) {
                    return None;
                }
                let norm = normalise_tag(raw_tag)?;
                out.push(norm);
            }
            out
        }
        Some(_) => return None,
    };

    if folder.is_none() && tags.is_empty() {
        return None;
    }

    Some(ParsedSuggestion {
        drive: drive.to_owned(),
        entry_id: entry_id.to_owned(),
        revision: revision.to_owned(),
        folder,
        tags,
        reason,
    })
}

fn is_canonical_revision(text: &str) -> bool {
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    text.parse::<u64>().is_ok()
}

fn validate_folder_path(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw != raw.trim()
        || has_control_char(raw)
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
        || raw.contains("//")
    {
        return None;
    }
    let segments = keeper_paths::plain_segments(raw).ok()?;
    if segments.is_empty() {
        return None;
    }
    let first = segments.first()?.to_str()?;
    if EXCLUDED_FOLDER_PREFIXES
        .iter()
        .any(|p| p.eq_ignore_ascii_case(first))
    {
        return None;
    }
    let mut parts = Vec::with_capacity(segments.len());
    for seg in segments {
        let s = seg.to_str()?;
        admit_name(s).ok()?;
        parts.push(s);
    }
    Some(parts.join("/"))
}

/// Validates a one-sentence reason: trimmed, non-empty, <= 280 chars, no
/// control chars or line breaks, at most one sentence.
pub(crate) fn validate_single_sentence_reason(raw: &str) -> Option<String> {
    if has_control_char(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_REASON_CHARS {
        return None;
    }
    // Reject multiple sentences: any `.`, `!`, or `?` followed by whitespace
    // and further non-whitespace text.
    let body = trimmed.trim_end_matches(['.', '!', '?']);
    if body.trim().is_empty() {
        return None;
    }
    let mut saw_end = false;
    let mut saw_space_after_end = false;
    for ch in body.chars() {
        if saw_space_after_end {
            if !ch.is_whitespace() {
                return None;
            }
        } else if saw_end {
            if ch.is_whitespace() {
                saw_space_after_end = true;
            } else {
                saw_end = false;
            }
        } else if matches!(ch, '.' | '!' | '?') {
            saw_end = true;
        }
    }
    Some(trimmed.to_owned())
}

fn format_file_proposal_summary(folder: &str, reason: &str) -> String {
    truncate_utf8(&format!("Move to {folder}: {reason}"), 512)
}

fn format_graph_proposal_summary(tags: &[String], reason: &str) -> String {
    truncate_utf8(&format!("Tag {}: {reason}", tags.join(", ")), 512)
}

/// Format a metadata-only status note to append to the job result's `summary`
/// (zero file content, zero tokens, zero untrusted filenames).
pub(crate) fn format_outcome_note(outcome: &ProposalBatchOutcome) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !outcome.made.is_empty() {
        parts.push(format!(
            "{} {} submitted",
            outcome.made.len(),
            if outcome.made.len() == 1 {
                "proposal"
            } else {
                "proposals"
            }
        ));
    }
    if outcome.skipped_existing > 0 {
        parts.push(format!(
            "{} already open or refused at this revision",
            outcome.skipped_existing
        ));
    }
    if outcome.dropped > 0 {
        parts.push(format!("{} invalid suggestions dropped", outcome.dropped));
    }
    match &outcome.stop {
        Some(StopReason::OpenLimit) => {
            parts.push(format!(
                "stopped at open-proposal limit ({PROPOSER_OPEN_LIMIT}); {} waiting for another run",
                outcome.remaining
            ));
        }
        Some(StopReason::GrantRefused(code)) => {
            parts.push(format!(
                "proposer grant refused ({code}); {} waiting for another run",
                outcome.remaining
            ));
        }
        Some(StopReason::FailedHalfWay(why)) => {
            parts.push(format!(
                "stopped half way ({}); {} waiting for another run",
                sanitize_single_line(why, 120, "transport error"),
                outcome.remaining
            ));
        }
        Some(StopReason::Cancelled | StopReason::Shutdown) | None => {}
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("{}.", parts.join("; ")))
    }
}

fn extract_topic_tag(value: Option<&Value>) -> Option<String> {
    let parsed = parse_json_col(value)?;
    let raw = parsed.get(TOPIC_TAG_KEY)?.as_str()?;
    normalise_tag(raw)
}

fn parse_json_col(value: Option<&Value>) -> Option<Value> {
    match value? {
        Value::String(s) => serde_json::from_str(s).ok(),
        other if !other.is_null() => Some(other.clone()),
        _ => None,
    }
}

fn row_to_entry(row: &Map<String, Value>) -> Option<ReplicaEntry> {
    Some(ReplicaEntry {
        id: text_col(row, "id")?,
        drive_key: text_col(row, "drive_key")?,
        parent_id: text_col(row, "parent_id")?,
        name: text_col(row, "name")?,
        kind: text_col(row, "kind")?,
        lifecycle: text_col(row, "lifecycle")?,
        revision: decimal_col(row, "revision")?,
        mtime_ms: int_col(row, "mtime_ms"),
    })
}

fn text_col(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key)?.as_str().map(str::to_owned)
}

fn decimal_col(row: &Map<String, Value>, key: &str) -> Option<String> {
    match row.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn int_col(row: &Map<String, Value>, key: &str) -> Option<u64> {
    match row.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse::<u64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const VALID_ENTRY: &str = "01J00000000000000000000001";

    #[test]
    fn a_request_asked_before_is_looked_up_rather_than_dropped() {
        assert!(matches!(
            classify_graph_outcome(&GraphOutcome::IdempotencyMismatch),
            GraphOutcomeResult::InvalidChange
        ));
        assert!(matches!(
            classify_graph_code("idempotency_mismatch"),
            GraphOutcomeResult::InvalidChange
        ));
        assert!(matches!(
            classify_files_rejection("idempotency_mismatch"),
            FilesReceiptOutcome::InvalidChange
        ));
    }

    #[test]
    fn deterministic_ulids_are_valid_and_distinct_by_purpose_job_entry_kind() {
        let a = deterministic_ulid("proposal_id", "alpha", "job-1", VALID_ENTRY, "file");
        let a2 = deterministic_ulid("proposal_id", "alpha", "job-1", VALID_ENTRY, "file");
        let b = deterministic_ulid("proposal_id", "alpha", "job-1", VALID_ENTRY, "graph");
        let c = deterministic_ulid("proposal_id", "alpha", "job-2", VALID_ENTRY, "file");
        let req = deterministic_ulid("request_id", "alpha", "job-1", VALID_ENTRY, "file");
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, req);
        for id in [&a, &b, &c, &req] {
            assert!(is_ulid(id), "not a valid ULID: {id}");
        }
    }

    #[test]
    fn parse_suggestion_rejects_hostile_shapes_and_bounds() {
        // Another domain
        assert!(parse_suggestion(
            &json!({
                "domain": "beta",
                "drive": "alpha",
                "entry_id": VALID_ENTRY,
                "revision": "1",
                "folder": "archive",
                "reason": "Belongs in archive."
            }),
            "alpha",
            None
        )
        .is_none());

        // Another drive when expected_drive is pinned
        assert!(parse_suggestion(
            &json!({
                "domain": "alpha",
                "drive": "beta",
                "entry_id": VALID_ENTRY,
                "revision": "1",
                "folder": "archive",
                "reason": "Belongs in archive."
            }),
            "alpha",
            Some("alpha")
        )
        .is_none());

        // Path traversal `../`
        for bad_folder in [
            "../secret",
            "archive/../../etc",
            "/etc/passwd",
            ".keeper-logs/x",
            ".okf/registry",
            "a\\b",
            "archive/",
        ] {
            assert!(
                parse_suggestion(
                    &json!({
                        "domain": "alpha",
                        "drive": "alpha",
                        "entry_id": VALID_ENTRY,
                        "revision": "1",
                        "folder": bad_folder,
                        "reason": "Belongs in archive."
                    }),
                    "alpha",
                    None
                )
                .is_none(),
                "folder={bad_folder}"
            );
        }

        // Six tags refused
        assert!(parse_suggestion(
            &json!({
                "domain": "alpha",
                "drive": "alpha",
                "entry_id": VALID_ENTRY,
                "revision": "1",
                "tags": ["t1", "t2", "t3", "t4", "t5", "t6"],
                "reason": "Tagged."
            }),
            "alpha",
            None
        )
        .is_none());

        // Multi-sentence or control-char reason refused
        for bad_reason in [
            "",
            "   ",
            "First sentence. Second sentence.",
            "Line 1\nLine 2",
            &"a".repeat(MAX_REASON_CHARS + 1),
        ] {
            assert!(
                validate_single_sentence_reason(bad_reason).is_none(),
                "reason={bad_reason:?}"
            );
        }

        // Unknown key refused
        assert!(parse_suggestion(
            &json!({
                "domain": "alpha",
                "drive": "alpha",
                "entry_id": VALID_ENTRY,
                "revision": "1",
                "folder": "archive",
                "reason": "Fits archive.",
                "extra": true
            }),
            "alpha",
            None
        )
        .is_none());

        // Valid suggestion accepted
        let ok = parse_suggestion(
            &json!({
                "domain": "alpha",
                "drive": "alpha",
                "entry_id": VALID_ENTRY,
                "revision": "1",
                "folder": "finance/2026",
                "tags": ["Finance", "invoices"],
                "reason": "Quarterly invoice belongs in finance."
            }),
            "alpha",
            Some("alpha"),
        )
        .expect("valid suggestion");
        assert_eq!(ok.folder.as_deref(), Some("finance/2026"));
        assert_eq!(ok.tags, vec!["finance", "invoices"]);
    }

    #[test]
    fn proposer_config_debug_redacts_token() {
        let cfg = ProposerConfig {
            actor: "proposer-alpha".to_owned(),
            client: "proposer-alpha.runner".to_owned(),
            token: "super-secret-proposer-token".to_owned(),
            reviewers: vec!["alice".to_owned()],
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-proposer-token"));
        assert!(rendered.contains("<redacted>"));
    }
}
