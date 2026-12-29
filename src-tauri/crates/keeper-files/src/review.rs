//! Proposals, decisions, acknowledgements, reversals and history against a
//! domain's files server.
//!
//! Every mutation is planned against the local replica, uploaded when it
//! carries new file bytes, and sent through [`Files::deliver`]; queries page
//! through [`Files::read`], while a proposer's own revisions are also readable
//! directly from the replica's `files_proposals` table.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use keeper_files_api::history::{HistoryFilter, HistoryPage, HistoryParams, LIMIT_MAX};
use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::local::LocalRefusal;
use keeper_files_api::refusal::Code;
use keeper_files_api::reversal::{Preview, PreviewStatus};
use keeper_files_api::review::{
    DecideItem, DecideReceipt, ProposalsPage, ProposedDetail, UnreviewedPage, PAGE_MAX,
};
use keeper_files_api::rows::{Entry, Kind, Op, Operation, Outcome, Proposal};
use keeper_files_api::wire::{Decision, ProposedChange, Reviewers, WireOp};
use keeper_files_api::CHANGE_LIMIT;
use keeper_ports::transfer::DownloadReference;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::command::{code_of, refusal, unreachable, Delivered};
use crate::local::MarkCleanup;
use crate::put::{mtime_ms, place};
use crate::queue::PendingOp;
use crate::{Files, FilesError, Target};

/// A change a caller asks to apply directly or submit as a proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Create a new file or replace an existing file's bytes from `file`.
    Put { file: PathBuf, target: Target },
    /// Create the new file `name` in the folder `parent_id` from `file`, and
    /// replace nothing: where the name is taken by then, the server refuses it.
    New {
        file: PathBuf,
        parent_id: String,
        name: String,
    },
    /// Move or rename `target` to `to`.
    Move { target: Target, to: Target },
    /// Delete `target`.
    Delete { target: Target },
}

/// A command the server accepted and committed to the domain's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub request_id: String,
    pub event_id: Option<String>,
    pub seq: Option<String>,
}

/// A proposal revision the server recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposed {
    pub request_id: String,
    pub detail: ProposedDetail,
    pub operations: Vec<WireOp>,
}

/// One file body opened from a proposal revision into the device's cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub entry_id: String,
    pub content_id: String,
    pub size: u64,
    pub file: PathBuf,
    pub fetched: bool,
}

#[derive(Deserialize)]
struct ProposalAnswer {
    proposals: Vec<Proposal>,
}

const PROPOSAL_JSON_COLS: [&str; 4] = ["change", "reviewers", "origin_chain", "source_labels"];
const PROPOSAL_INT_COLS: [&str; 4] = [
    "expires_at_ms",
    "created_at_ms",
    "decided_at_ms",
    "job_ordinal",
];

fn proposal_of(row: &Map<String, Value>) -> Result<Proposal, FilesError> {
    let mut fields = row.clone();
    fields.remove("author_actor");
    fields.remove("author_client");
    for col in PROPOSAL_JSON_COLS {
        if let Some(Value::String(text)) = fields.get(col) {
            let parsed: Value = serde_json::from_str(text)
                .map_err(|error| FilesError::Row(format!("proposal {col}: {error}")))?;
            fields.insert(col.to_owned(), parsed);
        }
    }
    for col in PROPOSAL_INT_COLS {
        if let Some(Value::String(text)) = fields.get(col) {
            let number: i64 = text
                .parse()
                .map_err(|error| FilesError::Row(format!("proposal {col}: {error}")))?;
            fields.insert(col.to_owned(), Value::from(number));
        }
    }
    serde_json::from_value(Value::Object(fields))
        .map_err(|error| FilesError::Row(format!("proposal row: {error}")))
}

impl Files {
    /// Plan `change` against the replica into one [`WireOp`]; a `Put` and a
    /// `New` upload their bytes to the store first.
    pub fn operation(&self, change: &Change) -> Result<WireOp, FilesError> {
        match change {
            Change::Put { file, .. } | Change::New { file, .. } => {
                let op = match change {
                    Change::New {
                        parent_id, name, ..
                    } => PendingOp::Create {
                        entry_id: ulid::Ulid::new().to_string(),
                        parent_id: parent_id.clone(),
                        name: name.clone(),
                    },
                    Change::Put { target, .. }
                    | Change::Move { target, .. }
                    | Change::Delete { target } => self.plan(target)?.1,
                };
                let (upload_file, checked_dev, checked_sample) =
                    self.may_leave(file, op.upload_target())?;
                let transfer = self
                    .transfer
                    .as_ref()
                    .ok_or_else(|| FilesError::Offline("no transfer for upload".to_owned()))?;
                let uploaded = transfer.upload_proposal(
                    &upload_file,
                    Some(keeper_files_api::names::media_type(place(&op).1)),
                    op.upload_target(),
                    &mut |_| {},
                );
                self.sweep_after_upload();
                let uploaded = match uploaded {
                    Ok(uploaded) => uploaded,
                    Err(error) if matches!(&error, keeper_ports::ReplicaError::Remote { code, .. } if code == keeper_ports::transfer::PLACEMENT_PENDING) => {
                        return Err(error.into())
                    }
                    Err(error) if unreachable(&error) => {
                        return Err(FilesError::Offline(error.to_string()));
                    }
                    Err(error) => return Err(error.into()),
                };
                let meta = std::fs::symlink_metadata(&upload_file)
                    .map_err(|error| FilesError::storage("propose", &error))?;
                let now_dev = crate::local::held::dev_of_metadata(&upload_file, &meta);
                let now_ino = keeper_folder::stability::FileSample::from_metadata(&meta).inode;
                if meta.file_type().is_symlink()
                    || !meta.is_file()
                    || now_dev != checked_dev
                    || now_ino != checked_sample.inode
                {
                    return Err(FilesError::PathRefused(format!(
                        "{} changed during proposal upload",
                        upload_file.display()
                    )));
                }
                let mtime = mtime_ms(&upload_file);
                match op {
                    PendingOp::Create {
                        entry_id,
                        parent_id,
                        name,
                    } => Ok(WireOp::Create {
                        id: entry_id,
                        kind: Kind::File,
                        parent_id: Some(parent_id),
                        name,
                        content_id: Some(uploaded.content_id),
                        size: Some(uploaded.size),
                        mtime_ms: mtime,
                        mode: None,
                        git_mode: None,
                        provenance: None,
                    }),
                    PendingOp::Replace {
                        entry_id,
                        expected_revision,
                        ..
                    } => Ok(WireOp::Replace {
                        id: entry_id,
                        expected_revision,
                        content_id: uploaded.content_id,
                        size: uploaded.size,
                        mtime_ms: mtime,
                        mode: None,
                        git_mode: None,
                        provenance: None,
                    }),
                }
            }
            Change::Move { target, to } => {
                let (entry, parent, leaf) = self.resolve_move(target, to)?;
                self.refuse_held(&entry)?;
                Ok(WireOp::Move {
                    id: entry.id,
                    expected_revision: entry.revision,
                    parent_id: parent.id,
                    name: leaf,
                    provenance: None,
                })
            }
            Change::Delete { target } => {
                let entry = self.resolve(target)?;
                self.refuse_held(&entry)?;
                Ok(WireOp::Delete {
                    id: entry.id,
                    expected_revision: entry.revision,
                    provenance: None,
                })
            }
        }
    }

    /// Apply a `Move` or `Delete` directly through `files.move` / `files.delete`.
    /// `Put` must go through [`Files::put`].
    pub fn change_now(
        &self,
        change: &Change,
        change_set_id: Option<&str>,
    ) -> Result<Committed, FilesError> {
        let (descriptor, op) = match change {
            Change::Put { .. } | Change::New { .. } => {
                return Err(FilesError::Storage(
                    "put goes through Files::put".to_owned(),
                ));
            }
            Change::Move { target, to } => {
                let (entry, parent, leaf) = self.resolve_move(target, to)?;
                self.refuse_held(&entry)?;
                if entry.kind == Kind::Dir
                    && !entry.is_root()
                    && entry.drive_key != parent.drive_key
                {
                    if self.awaits_file_list_key(&entry.drive_key)? {
                        return Err(self.no_file_list_key(&entry.drive_key));
                    }
                    if self.awaits_file_list_key(&parent.drive_key)? {
                        return Err(self.no_file_list_key(&parent.drive_key));
                    }
                    if self.cross_charge(&entry)? > CHANGE_LIMIT
                        || self.local_store().split_target(&entry.id)?.is_some()
                    {
                        return self.move_across(&entry, &parent, &leaf, change_set_id);
                    }
                }
                (
                    "files.move",
                    WireOp::Move {
                        id: entry.id,
                        expected_revision: entry.revision,
                        parent_id: parent.id,
                        name: leaf,
                        provenance: None,
                    },
                )
            }
            Change::Delete { target } => {
                self.refuse_held(&self.resolve(target)?)?;
                ("files.delete", self.operation(change)?)
            }
        };
        let mut payload = json!({ "operation": op });
        if let (Some(change_set_id), Some(map)) = (change_set_id, payload.as_object_mut()) {
            map.insert("change_set_id".to_owned(), json!(change_set_id));
        }
        let request_id = ulid::Ulid::new().to_string();
        self.expect_committed(descriptor, request_id, payload)
    }

    /// [`Files::change_now`] of a delete that relies on `expected`, the
    /// revision its caller read: checked with the queue's lock held until the
    /// server answered, which is asked to delete that very revision. Nothing is
    /// deleted while this device has something of the file that the server
    /// never had ([`Files::holds_unsent`]).
    ///
    /// # Errors
    /// [`FilesError::Changed`] where it is at another revision or a save or a
    /// draft of it waits here, [`FilesError::Local`] (`modified`) where the file
    /// in the drive's folder is none of its versions, [`FilesError::NotFound`]
    /// where it is gone, [`FilesError::Offline`] only where nothing was sent,
    /// and [`FilesError::Unanswered`] wherever it may have been done.
    pub fn delete_at(
        &self,
        target: &Target,
        expected: &str,
        change_set_id: Option<&str>,
    ) -> Result<Committed, FilesError> {
        self.guard_left()?;
        // The file in the folder is read whole, so nobody waits for the queue meanwhile.
        let entry = self.resolve(target)?;
        if self.folder_has_another(&entry)? {
            let (_, path) = self.path_of(&entry)?;
            return Err(FilesError::Local(LocalRefusal::Modified { path }));
        }
        let _queue_guard = self.lock_queue();
        let entry = self.resolve(target)?;
        self.still_at(&entry, expected)?;
        self.refuse_held(&entry)?;
        // The revision the caller read, and not the one the row has by now:
        // the replica is not held by the queue's lock.
        let mut payload = json!({ "operation": WireOp::Delete {
            id: entry.id.clone(),
            expected_revision: expected.to_owned(),
            provenance: None,
        } });
        if let (Some(change_set_id), Some(map)) = (change_set_id, payload.as_object_mut()) {
            map.insert("change_set_id".to_owned(), json!(change_set_id));
        }
        let request_id = ulid::Ulid::new().to_string();
        let delivered = self.deliver("files.delete", &request_id, payload)?;
        match committed("files.delete", request_id, delivered) {
            Err(FilesError::Refused {
                code: Code::Conflict,
                detail,
            }) => Err(self.changed_or_gone(&entry.id, expected, detail.as_ref())),
            done => done,
        }
    }

    /// The server had not `expected`: whether the entry is at another revision
    /// or gone is told once this device has heard of it, or as the server's
    /// refusal has it where that takes too long.
    fn changed_or_gone(
        &self,
        entry_id: &str,
        expected: &str,
        detail: Option<&Value>,
    ) -> FilesError {
        const STEP: Duration = Duration::from_millis(50);
        let started = Instant::now();
        let most = self.receipt_wait.min(Duration::from_secs(2));
        loop {
            match self.revision_of(entry_id) {
                Ok(None) => return FilesError::NotFound(entry_id.to_owned()),
                Ok(Some(now)) if now == expected && started.elapsed() < most => {}
                _ => return self.changed_there(entry_id, expected, detail),
            }
            self.source.replica.sync_now();
            std::thread::sleep(STEP.min(most));
        }
    }

    fn resolve_move(
        &self,
        target: &Target,
        to: &Target,
    ) -> Result<(Entry, Entry, String), FilesError> {
        let entry = self.resolve(target)?;
        let Target::Path { drive, path } = to else {
            return Err(FilesError::NameRefused(
                "move destination must be a path".to_owned(),
            ));
        };
        let segments = keeper_paths::plain_segments(path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
        let Some(leaf) = segments.last().and_then(|leaf| leaf.to_str()) else {
            return Err(FilesError::PathRefused(path.clone()));
        };
        keeper_files_api::names::admit_name(leaf)
            .map_err(|_| FilesError::NameRefused(leaf.to_owned()))?;
        let parent_path = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        let parent = self.resolve_path(drive, parent_path)?;
        if parent.kind != Kind::Dir {
            return Err(FilesError::NotAFolder(parent.id));
        }
        Ok((entry, parent, leaf.to_owned()))
    }

    /// Submit `change` as a new proposal through `files.propose`.
    pub fn propose(
        &self,
        change: &Change,
        reviewers: &Reviewers,
        expires_at_ms: Option<i64>,
        change_set_id: Option<&str>,
    ) -> Result<Proposed, FilesError> {
        let op = self.operation(change)?;
        let operations = vec![op];
        let proposal_id = ulid::Ulid::new().to_string();
        let mut payload = json!({
            "proposal_id": proposal_id,
            "base_revision": null,
            "change": { "operations": &operations },
            "reviewers": reviewers,
            "expires_at_ms": expires_at_ms,
        });
        if let (Some(change_set_id), Some(map)) = (change_set_id, payload.as_object_mut()) {
            map.insert("change_set_id".to_owned(), json!(change_set_id));
        }
        let request_id = ulid::Ulid::new().to_string();
        match self.deliver("files.propose", &request_id, payload)? {
            Delivered::Looking(why) => Err(why),
            Delivered::NotSent | Delivered::Unreached => Err(FilesError::Offline(
                "files.propose could not reach server".to_owned(),
            )),
            Delivered::Unseen => Err(FilesError::Unanswered(request_id)),
            Delivered::Receipt(row) => match row.outcome {
                Outcome::Proposed => {
                    let detail_value = row.detail.ok_or_else(|| {
                        FilesError::Row("files.propose receipt missing detail".to_owned())
                    })?;
                    let detail: ProposedDetail =
                        serde_json::from_value(detail_value).map_err(|error| {
                            FilesError::Row(format!("files.propose detail: {error}"))
                        })?;
                    Ok(Proposed {
                        request_id,
                        detail,
                        operations,
                    })
                }
                Outcome::Conflict => Err(FilesError::Refused {
                    code: Code::Conflict,
                    detail: row.detail,
                }),
                Outcome::Rejected => Err(refusal(row.reason.as_deref(), row.detail)),
                Outcome::Accepted => Err(FilesError::Row(
                    "files.propose receipt outcome accepted".to_owned(),
                )),
            },
        }
    }

    /// This actor's own proposal revisions from the local replica, ordered by id.
    pub fn own_proposals(&self) -> Result<Vec<Proposal>, FilesError> {
        let rows = self.source.replica.query(
            "SELECT * FROM files_proposals WHERE proposer_actor = ? ORDER BY id",
            &[json!(self.source.actor)],
        )?;
        rows.iter().map(proposal_of).collect()
    }

    /// Every page of open, unexpired proposal revisions addressed to this caller.
    pub fn proposals(&self, change_set_id: Option<&str>) -> Result<Vec<Proposal>, FilesError> {
        let mut all = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let mut params = json!({
                "version": 1,
                "limit": PAGE_MAX,
            });
            if let Some(map) = params.as_object_mut() {
                if let Some(cursor) = &after {
                    map.insert("after".to_owned(), json!(cursor));
                }
                if let Some(change_set_id) = change_set_id {
                    map.insert("change_set_id".to_owned(), json!(change_set_id));
                }
            }
            let value = self.read("files.proposals", params)?;
            let page: ProposalsPage = serde_json::from_value(value)
                .map_err(|error| FilesError::Row(format!("files.proposals: {error}")))?;
            all.extend(page.proposals);
            match page.next {
                Some(next) if after.as_deref() != Some(next.as_str()) => after = Some(next),
                _ => break,
            }
        }
        Ok(all)
    }

    /// Every revision of `proposal_id` visible to this caller.
    pub fn proposal(&self, proposal_id: &str) -> Result<Vec<Proposal>, FilesError> {
        let value = self.read(
            "files.proposal",
            json!({
                "version": 1,
                "proposal_id": proposal_id,
            }),
        )?;
        let answer: ProposalAnswer = serde_json::from_value(value)
            .map_err(|error| FilesError::Row(format!("files.proposal: {error}")))?;
        Ok(answer.proposals)
    }

    /// Ensure every file body referenced by `revision`'s create/replace
    /// operations is present in the device's cache.
    pub fn open_revision(&self, revision: &Proposal) -> Result<Vec<Opened>, FilesError> {
        let change: ProposedChange = serde_json::from_value(revision.change.clone())
            .map_err(|error| FilesError::Row(format!("proposal change: {error}")))?;
        let mut opened = Vec::new();
        for op in change.operations {
            let (entry_id, content_id, size) = match op {
                WireOp::Create {
                    id,
                    kind: Kind::File,
                    content_id: Some(content_id),
                    size: Some(size),
                    ..
                }
                | WireOp::Replace {
                    id,
                    content_id,
                    size,
                    ..
                } => (id, content_id, size),
                _ => continue,
            };
            self.now_theirs(&content_id);
            let cached = self.cache.valid(&content_id, size)?;
            if cached.is_some() || content_id == EMPTY_CONTENT_ID {
                self.may_hand_out(
                    &content_id,
                    DownloadReference::Proposal {
                        proposal_id: &revision.proposal_id,
                        proposal_revision: &revision.revision,
                    },
                    &entry_id,
                )?;
                let file = match cached {
                    Some(file) => file,
                    None => self.cache.store_empty()?,
                };
                opened.push(Opened {
                    entry_id,
                    content_id,
                    size,
                    file,
                    fetched: false,
                });
                continue;
            }
            let transfer = self
                .transfer
                .as_ref()
                .ok_or_else(|| FilesError::Offline(format!("{content_id} is not cached")))?;
            let file = self.cache.path(&content_id)?;
            let reference = DownloadReference::Proposal {
                proposal_id: &revision.proposal_id,
                proposal_revision: &revision.revision,
            };
            match self.download(&**transfer, &content_id, reference, size, &mut |_| {})? {
                Ok(_) => {}
                Err(error) if unreachable(&error) => {
                    return Err(FilesError::Offline(error.to_string()));
                }
                Err(error) => return Err(error.into()),
            }
            opened.push(Opened {
                entry_id,
                content_id,
                size,
                file,
                fetched: true,
            });
        }
        Ok(opened)
    }

    /// Submit one or more proposal decisions through `files.decide`.
    pub fn decide(&self, decisions: Vec<Decision>) -> Result<DecideReceipt, FilesError> {
        let request_id = ulid::Ulid::new().to_string();
        match self.deliver(
            "files.decide",
            &request_id,
            json!({ "decisions": decisions }),
        )? {
            Delivered::Looking(why) => Err(why),
            Delivered::NotSent | Delivered::Unreached => Err(FilesError::Offline(
                "files.decide could not reach server".to_owned(),
            )),
            Delivered::Unseen => Err(FilesError::Unanswered(request_id)),
            Delivered::Receipt(row) => {
                if let Some(detail) = row.detail.as_ref() {
                    if let Ok(items) = serde_json::from_value::<Vec<DecideItem>>(detail.clone()) {
                        if !items.is_empty() {
                            return Ok(DecideReceipt {
                                outcome: row.outcome,
                                code: row.reason.as_deref().and_then(code_of),
                                event_id: row.event_id,
                                seq: row.seq,
                                detail: items,
                            });
                        }
                    }
                }
                match row.outcome {
                    Outcome::Conflict => Err(FilesError::Refused {
                        code: Code::Conflict,
                        detail: row.detail,
                    }),
                    Outcome::Rejected => Err(refusal(row.reason.as_deref(), row.detail)),
                    Outcome::Accepted | Outcome::Proposed => Err(FilesError::Row(
                        "files.decide receipt missing items".to_owned(),
                    )),
                }
            }
        }
    }

    /// One page of unreviewed non-human events from `files.unreviewed`.
    pub fn unreviewed(
        &self,
        after: &str,
        limit: u32,
        change_set_id: Option<&str>,
    ) -> Result<UnreviewedPage, FilesError> {
        let mut params = json!({
            "version": 1,
            "after": after,
            "limit": limit,
        });
        if let (Some(change_set_id), Some(map)) = (change_set_id, params.as_object_mut()) {
            map.insert("change_set_id".to_owned(), json!(change_set_id));
        }
        let value = self.read("files.unreviewed", params)?;
        serde_json::from_value(value)
            .map_err(|error| FilesError::Row(format!("files.unreviewed: {error}")))
    }

    /// Acknowledge `event_ids` through `files.acknowledge`, resolving each
    /// event's `delta_digest` from `files.unreviewed` and then `files.history`.
    pub fn acknowledge(&self, event_ids: &[String]) -> Result<Committed, FilesError> {
        let wanted: HashSet<&str> = event_ids.iter().map(String::as_str).collect();
        let mut digests: HashMap<String, String> = HashMap::new();
        if !wanted.is_empty() {
            let mut cursor = "0".to_owned();
            loop {
                let page = self.unreviewed(&cursor, PAGE_MAX, None)?;
                let count = page.events.len();
                for item in page.events {
                    if wanted.contains(item.event.id.as_str()) {
                        digests.insert(item.event.id, item.event.delta_digest);
                    }
                }
                if digests.len() == wanted.len()
                    || count < PAGE_MAX as usize
                    || page.scanned_through == cursor
                {
                    break;
                }
                cursor = page.scanned_through;
            }
            if digests.len() < wanted.len() {
                let mut cursor = "0".to_owned();
                loop {
                    let page = self.history(&HistoryParams {
                        version: 1,
                        after: cursor.clone(),
                        limit: LIMIT_MAX,
                        filter: HistoryFilter::default(),
                    })?;
                    let count = page.events.len();
                    for item in page.events {
                        if wanted.contains(item.event.id.as_str()) {
                            digests.insert(item.event.id, item.event.delta_digest);
                        }
                    }
                    let short = count < LIMIT_MAX as usize && !self.lesser;
                    if digests.len() == wanted.len() || short || page.scanned_through == cursor {
                        break;
                    }
                    cursor = page.scanned_through;
                }
            }
        }
        let targets: Vec<Value> = event_ids
            .iter()
            .map(|id| {
                let digest = digests.get(id).map_or("", String::as_str);
                json!({
                    "target_event_id": id,
                    "target_delta_digest": digest,
                })
            })
            .collect();
        let request_id = ulid::Ulid::new().to_string();
        self.expect_committed(
            "files.acknowledge",
            request_id,
            json!({ "targets": targets }),
        )
    }

    /// Ask the server for the planned inverse of `event_id` without writing.
    pub fn preview_reversal(&self, event_id: &str) -> Result<Preview, FilesError> {
        let value = self.read(
            "files.preview_reversal",
            json!({
                "version": 1,
                "event_id": event_id,
            }),
        )?;
        serde_json::from_value(value)
            .map_err(|error| FilesError::Row(format!("files.preview_reversal: {error}")))
    }

    /// Reverse `event_id` through `files.reverse`. A file that gets other bytes
    /// by it loses the mark that its text is its person's own, before they go
    /// and once more after, as in [`Files::restore`]; nothing is sent while one
    /// stays. Per-target cleanup obligations are persisted before sending so a
    /// lost response, timeout or slow server commit never drops mark cleanup.
    ///
    /// # Errors
    /// The server's refusal; [`FilesError::Marked`] when a mark stays,
    /// [`FilesError::Offline`] when nobody could tell or the server was not
    /// reached, [`FilesError::Unanswered`] when it may have been done, and
    /// [`FilesError::Row`] on a mismatched or empty preview.
    pub fn reverse(&self, event_id: &str) -> Result<Committed, FilesError> {
        self.guard_left()?;
        let _queue_guard = self.lock_queue();
        // What the server would write says which files get other bytes.
        let preview = self.preview_reversal(event_id)?;
        if preview.target_event_id != event_id {
            return Err(FilesError::Row(format!(
                "files.preview_reversal: target {} does not match {event_id}",
                preview.target_event_id
            )));
        }
        if preview.status != PreviewStatus::Ready {
            // Refused as it stands, so no mark is taken and nothing is sent.
            return Err(FilesError::Refused {
                code: preview.code.unwrap_or(Code::InvalidChange),
                detail: preview.detail,
            });
        }
        if preview.plan.is_empty() {
            return Err(FilesError::Row(
                "files.preview_reversal: ready preview has an empty plan".to_owned(),
            ));
        }
        // Gate the entire reversal plan (Delete, Restore, Move, Replace) before taking
        // any mark or sending `files.reverse`.
        self.refuse_if_looking(&preview.plan)?;
        let mut seen = HashSet::new();
        let mut given: Vec<&WireOp> = Vec::new();
        for op in &preview.plan {
            let WireOp::Replace {
                id,
                expected_revision,
                content_id,
                ..
            } = op
            else {
                continue;
            };
            if self.keeps_same_content(event_id, id, expected_revision, content_id) {
                continue;
            }
            if seen.insert(id.as_str()) {
                given.push(op);
            }
        }
        for op in &given {
            if !self.take_mark(op.id())? {
                return Err(FilesError::Offline(
                    "files.reverse: the note's mark could not be asked about".to_owned(),
                ));
            }
        }
        let request_id = ulid::Ulid::new().to_string();
        let obligations: Vec<MarkCleanup> = given
            .iter()
            .filter_map(|op| {
                let WireOp::Replace {
                    id,
                    expected_revision,
                    ..
                } = op
                else {
                    return None;
                };
                Some(Self::staged_obligation(
                    id,
                    "files.reverse",
                    &request_id,
                    expected_revision,
                ))
            })
            .collect();
        self.local.stage_mark_cleanups(&obligations)?;
        let retire = || {
            let ids: Vec<String> = obligations.iter().map(|ob| ob.id.clone()).collect();
            if let Err(error) = self.local.delete_mark_cleanups(&ids) {
                tracing::warn!(%error, "files.reverse: staged cleanup retirement deferred");
            }
        };
        let done = match self.deliver(
            "files.reverse",
            &request_id,
            json!({ "event_id": event_id }),
        )? {
            // Refused locally before any network dispatch: nothing reached the
            // server, so retire staged obligations immediately.
            Delivered::Looking(why) => {
                retire();
                return Err(why);
            }
            Delivered::NotSent => {
                retire();
                return Err(FilesError::Offline(
                    "files.reverse could not reach server".to_owned(),
                ));
            }
            // Ambiguous outcome: keep staged obligations in the local store for
            // `flush` to reconcile against `files_receipts` under `request_id`.
            Delivered::Unreached => {
                return Err(FilesError::Offline(
                    "files.reverse could not reach server".to_owned(),
                ));
            }
            Delivered::Unseen => return Err(FilesError::Unanswered(request_id)),
            Delivered::Receipt(row) => match row.outcome {
                Outcome::Accepted => Committed {
                    request_id,
                    event_id: row.event_id,
                    seq: row.seq,
                },
                Outcome::Conflict => {
                    retire();
                    return Err(FilesError::Refused {
                        code: Code::Conflict,
                        detail: row.detail,
                    });
                }
                Outcome::Rejected => {
                    retire();
                    return Err(refusal(row.reason.as_deref(), row.detail));
                }
                Outcome::Proposed => {
                    retire();
                    return Err(FilesError::Row(
                        "files.reverse receipt outcome proposed".to_owned(),
                    ));
                }
            },
        };
        self.finish_staged(&obligations)?;
        Ok(done)
    }

    /// Whether authoritative `files.history` establishes that reversing
    /// `expected_revision` of `entry_id` in `event_id` keeps the file's
    /// content bytes identical (`before_content_id == after_content_id ==
    /// content_id`). Unknown or unreadable history returns `false`
    /// (conservative).
    fn keeps_same_content(
        &self,
        event_id: &str,
        entry_id: &str,
        expected_revision: &str,
        content_id: &str,
    ) -> bool {
        let filter = HistoryFilter {
            entity_id: Some(entry_id.to_owned()),
            ..HistoryFilter::default()
        };
        let mut after = "0".to_owned();
        loop {
            let Ok(page) = self.history(&HistoryParams {
                version: 1,
                after: after.clone(),
                limit: LIMIT_MAX,
                filter: filter.clone(),
            }) else {
                return false;
            };
            if let Some(item) = page.events.iter().find(|item| item.event.id == event_id) {
                let replaces: Vec<&Op> = item
                    .ops
                    .iter()
                    .filter(|op| {
                        op.entity_id == entry_id
                            && op.operation == Operation::Replace
                            && op.after_revision.as_deref() == Some(expected_revision)
                    })
                    .collect();
                return !replaces.is_empty()
                    && replaces.iter().all(|op| {
                        op.before_content_id.as_deref() == Some(content_id)
                            && op.after_content_id.as_deref() == Some(content_id)
                    });
            }
            let short = page.events.len() < LIMIT_MAX as usize && !self.lesser;
            if short || page.scanned_through == after {
                return false;
            }
            after = page.scanned_through;
        }
    }

    /// [`Files::reverse`] under a request id of the caller's (a ULID): sent again
    /// under the same one it is answered from its receipt and done once.
    /// Marks are the caller's to take ([`Files::take_mark`]).
    ///
    /// # Errors
    /// As [`Files::reverse`].
    pub fn reverse_as(&self, event_id: &str, request_id: &str) -> Result<Committed, FilesError> {
        let drives = self.looked_at_now()?;
        if !drives.is_empty() {
            let preview = self.preview_reversal(event_id)?;
            if preview.plan.is_empty() {
                if let Some(drive) = drives.into_iter().next() {
                    return Err(FilesError::Local(
                        keeper_files_api::local::LocalRefusal::Looking { drive },
                    ));
                }
            }
            self.refuse_if_looking(&preview.plan)?;
        }
        self.expect_committed(
            "files.reverse",
            request_id.to_owned(),
            json!({ "event_id": event_id }),
        )
    }

    /// Apply `operations` as one event, whole or not at all, under a request id
    /// and a change set id of the caller's (both ULIDs); at most
    /// [`CHANGE_LIMIT`] of them. Nothing is queued.
    ///
    /// # Errors
    /// The server's refusal, [`FilesError::Offline`] when it was not reached and
    /// [`FilesError::Unanswered`] when it may have been done.
    pub fn change_as(
        &self,
        operations: &[WireOp],
        change_set_id: &str,
        request_id: &str,
    ) -> Result<Committed, FilesError> {
        self.expect_committed(
            "files.change",
            request_id.to_owned(),
            json!({ "operations": operations, "change_set_id": change_set_id }),
        )
    }

    /// One page of `files.history`.
    pub fn history(&self, params: &HistoryParams) -> Result<HistoryPage, FilesError> {
        let params = serde_json::to_value(params)
            .map_err(|error| FilesError::Row(format!("files.history params: {error}")))?;
        let value = self.read("files.history", params)?;
        serde_json::from_value(value)
            .map_err(|error| FilesError::Row(format!("files.history: {error}")))
    }

    /// One page of `files.releases` (120.2): the domain's releases after
    /// `after`, by sequence, as the server answers this caller — `origin`
    /// only where the caller opens every source.
    ///
    /// # Errors
    /// The params are out of the contract's bounds (refused before anything
    /// is sent), or the page cannot be read.
    pub fn releases(
        &self,
        after: &str,
        limit: u32,
    ) -> Result<keeper_files_api::agent_write::ReleasesPage, FilesError> {
        let params = json!({"version": 1, "after": after, "limit": limit});
        keeper_files_api::agent_write::parse_releases(&params).map_err(|refusal| {
            FilesError::Refused {
                code: refusal.code,
                detail: refusal.detail,
            }
        })?;
        let value = self.read("files.releases", params)?;
        serde_json::from_value(value)
            .map_err(|error| FilesError::Row(format!("files.releases: {error}")))
    }

    /// `actor`'s display name in this domain's directory, or the id.
    #[must_use]
    pub fn actor_name(&self, actor: &str) -> String {
        self.source
            .replica
            .query(
                "SELECT display_name FROM actors WHERE id = ?1",
                &[serde_json::Value::from(actor)],
            )
            .ok()
            .and_then(|rows| rows.into_iter().next())
            .and_then(|row| {
                row.get("display_name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| actor.to_owned())
    }

    /// Every event after `after` matching `filter` whose `change_set_id` is
    /// `change_set_id`, walking `files.history`'s pages to the head and
    /// filtering here, so it also answers against a server older than the
    /// `change_set_id` filter (118.2); `scanned_through` is the last page's.
    pub fn change_set_history(
        &self,
        after: &str,
        filter: &HistoryFilter,
        change_set_id: &str,
    ) -> Result<HistoryPage, FilesError> {
        let mut events = Vec::new();
        let mut cursor = after.to_owned();
        loop {
            let page = self.history(&HistoryParams {
                version: 1,
                after: cursor.clone(),
                limit: LIMIT_MAX,
                filter: filter.clone(),
            })?;
            let count = page.events.len();
            events.extend(
                page.events
                    .into_iter()
                    .filter(|item| item.event.change_set_id.as_deref() == Some(change_set_id)),
            );
            // Whoever is not shown every event cannot tell the last page by its length.
            let short = count < LIMIT_MAX as usize && !self.lesser;
            if short || page.scanned_through == cursor {
                return Ok(HistoryPage {
                    events,
                    scanned_through: page.scanned_through,
                });
            }
            cursor = page.scanned_through;
        }
    }

    pub(crate) fn expect_committed(
        &self,
        descriptor: &str,
        request_id: String,
        payload: Value,
    ) -> Result<Committed, FilesError> {
        match self.deliver(descriptor, &request_id, payload)? {
            Delivered::Unreached => Err(not_reached(descriptor)),
            delivered => committed(descriptor, request_id, delivered),
        }
    }
}

fn not_reached(descriptor: &str) -> FilesError {
    FilesError::Offline(format!("{descriptor} could not reach server"))
}

/// What became of the command `request_id`, for whoever has to know whether it
/// may have been done: only one that never left this device was certainly not.
fn committed(
    descriptor: &str,
    request_id: String,
    delivered: Delivered,
) -> Result<Committed, FilesError> {
    match delivered {
        Delivered::Looking(why) => Err(why),
        Delivered::NotSent => Err(not_reached(descriptor)),
        Delivered::Unreached | Delivered::Unseen => Err(FilesError::Unanswered(request_id)),
        Delivered::Receipt(row) => match row.outcome {
            Outcome::Accepted => Ok(Committed {
                request_id,
                event_id: row.event_id,
                seq: row.seq,
            }),
            Outcome::Conflict => Err(FilesError::Refused {
                code: Code::Conflict,
                detail: row.detail,
            }),
            Outcome::Rejected => Err(refusal(row.reason.as_deref(), row.detail)),
            Outcome::Proposed => Err(FilesError::Row(format!(
                "{descriptor} receipt outcome proposed"
            ))),
        },
    }
}
