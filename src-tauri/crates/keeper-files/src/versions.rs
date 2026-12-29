//! A file's versions (graph-modules E09 S1): which it had, the bytes of one,
//! and one of them put back.
//!
//! They are read from `files.history` as it is, all of the file's events from
//! the first on, for the newest are at the end of it. A version is what the
//! contract calls one: a content the file held, from the operation that gave it
//! until another gave other bytes. A move, a deletion and a change of the mode
//! alone make none.
//!
//! Putting one back is an ordinary replace that names a content the server has
//! already, so no byte travels. It is asked for once and never waits in the
//! queue: whoever restores looks at the list, and a restore sent later would
//! come over what they did not see.
//!
//! A version whose content was removed (D-97) keeps its row, for the history does.
//! That it went, and when, is asked beside it ([`Files::removed_of`]).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use keeper_files_api::history::{HistoryFilter, HistoryParams, LIMIT_MAX};
use keeper_files_api::refusal::Refusal;
use keeper_files_api::rows::{
    ApprovalBasis, Entry, Event, Kind, Op, Operation, OriginClass, Outcome,
};
use keeper_files_api::versions::{FileVersion, VersionChange, VersionName};
use keeper_graph_protocol::{file_ref, okf};
use keeper_ports::transfer::Progress;
use serde_json::{json, Value};

use crate::command::{refusal, Delivered};
use crate::editor::Unmarked;
#[cfg(feature = "module")]
use crate::live_draft::LiveDrafts;
use crate::local::MarkCleanup;
#[cfg(feature = "module")]
use crate::outside::Side;
use crate::queue::{Pending, Queue};
use crate::tree::Listed;
use crate::{Fetched, Files, FilesError, Layout, Target};

/// The largest file whose copy in the drive's folder follows a restore before
/// that is answered: 16 MiB, what is read or looked at. A long video is not
/// waited for.
const AT_ONCE_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// One page of a file's versions, the newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionsPage {
    /// The file as it is now.
    pub entry: Listed,
    pub versions: Vec<FileVersion>,
    /// What the next page asks for the versions before; `None` on the last.
    pub next: Option<String>,
    /// The version the file holds now, whatever page this is.
    pub newest: Option<String>,
    /// Whether this drive knows names of versions (graph-modules E09 S3).
    pub can_name: bool,
}

/// What became of a version somebody wanted back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// The file holds it again, as its newest version.
    Restored,
    /// The file holds that content now: there was nothing to do.
    Unchanged,
    /// The file has a newer version than the one it was asked over: nothing
    /// was written.
    Changed,
    /// This device has bytes of the file that the server has not: nothing was
    /// written, and they go first.
    Unsent,
    /// The version's content was removed, and when: nothing was written, and
    /// nothing brings it back.
    Removed { at_ms: i64 },
}

/// A version as the history tells it, before anybody is named.
struct Stood {
    revision: String,
    event_id: String,
    at_ms: i64,
    /// Whose bytes they are, and what that is where the event says it.
    by: String,
    origin: Option<OriginClass>,
    approved_by: Option<String>,
    change: VersionChange,
    size: Option<u64>,
    content_id: String,
    /// Every distinct effective filename held by this content version while it
    /// stood as the file's content (including moves and mode changes).
    #[cfg(feature = "module")]
    names_held: Vec<String>,
    removed_at_ms: Option<i64>,
    names: Vec<VersionName>,
}

/// One explicitly requested revision resolved against a file's history.
#[cfg(feature = "module")]
pub(crate) struct MatchedRevision {
    pub(crate) version: FileVersion,
    /// Every effective filename held by this revision's content version across
    /// the entry's history (including the effective filename at the requested
    /// revision itself), without tainting unrelated content versions.
    pub(crate) names: Vec<String>,
}

/// All versions of a file plus the subset matching explicitly requested revisions.
#[cfg(feature = "module")]
pub(crate) struct RevisionHistory {
    pub(crate) versions: Vec<(FileVersion, Vec<String>)>,
    pub(crate) matched: Vec<MatchedRevision>,
}

#[cfg(feature = "module")]
fn push_unique_name(names: &mut Vec<String>, name: &str) {
    if !name.is_empty() && !names.iter().any(|existing| existing == name) {
        names.push(name.to_owned());
    }
}

/// Everything a file held, the oldest first.
#[derive(Default)]
struct Past {
    versions: Vec<Stood>,
    /// Each revision of the file with the version that stood at it, by its
    /// place in `versions`, and the effective filename at that revision.
    revisions: Vec<(String, usize, Option<String>)>,
    #[cfg(feature = "module")]
    current_name: Option<String>,
}

impl Past {
    fn add(&mut self, held: &mut HashSet<String>, event: &Event, op: &Op) {
        #[cfg(feature = "module")]
        {
            let next_name = op
                .after_value
                .as_ref()
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
                .or_else(|| {
                    self.current_name
                        .is_none()
                        .then_some(op.before_value.as_ref())
                        .flatten()
                        .and_then(|value| value.get("name"))
                        .and_then(Value::as_str)
                });
            if let Some(name) = next_name {
                self.current_name = Some(name.to_owned());
            }
        }
        let gives = matches!(op.operation, Operation::Create | Operation::Replace);
        if let Some(content_id) = op.after_content_id.as_ref().filter(|_| gives) {
            let stands = self.versions.last().map(|version| &version.content_id);
            if stands != Some(content_id) {
                let again = !held.insert(content_id.clone());
                #[cfg_attr(not(feature = "module"), allow(unused_mut))]
                let mut version = stood(event, op, content_id, again);
                #[cfg(feature = "module")]
                if let Some(name) = &self.current_name {
                    push_unique_name(&mut version.names_held, name);
                }
                self.versions.push(version);
            }
        }
        #[cfg(feature = "module")]
        if let (Some(name), Some(active)) = (&self.current_name, self.versions.last_mut()) {
            push_unique_name(&mut active.names_held, name);
        }
        if let (Some(revision), Some(at)) = (&op.after_revision, self.versions.len().checked_sub(1))
        {
            #[cfg(feature = "module")]
            let rev_name = self.current_name.clone();
            #[cfg(not(feature = "module"))]
            let rev_name = None;
            self.revisions.push((revision.clone(), at, rev_name));
        }
    }

    /// The place of the version that stood at `revision`.
    fn place(&self, revision: &str) -> Option<usize> {
        let found = self.revisions.iter().rfind(|(at, _, _)| at == revision)?;
        Some(found.1)
    }

    /// The version that stood at `revision`.
    fn at(&self, revision: &str) -> Option<&Stood> {
        self.versions.get(self.place(revision)?)
    }

    /// The version and exact effective filename that stood at `revision`.
    #[cfg(feature = "module")]
    fn at_with_name(&self, revision: &str) -> Option<(&Stood, Option<&str>)> {
        let (_, idx, name) = self.revisions.iter().rfind(|(at, _, _)| at == revision)?;
        Some((self.versions.get(*idx)?, name.as_deref()))
    }

    /// Give each version its names: one holds on whichever revision of it it
    /// stands. A name at a revision the file never had is no version's.
    fn name(&mut self, names: Vec<VersionName>) {
        for name in names {
            let place = self.place(&name.revision);
            if let Some(version) = place.and_then(|at| self.versions.get_mut(at)) {
                version.names.push(name);
            }
        }
    }

    /// The file's revision now.
    fn present(&self) -> Option<&str> {
        self.revisions
            .last()
            .map(|(revision, _, _)| revision.as_str())
    }
}

fn stood(event: &Event, op: &Op, content_id: &str, again: bool) -> Stood {
    let change = match op.operation {
        Operation::Create => VersionChange::Created,
        _ if event.reverses_event_id.is_some() => VersionChange::Reversed,
        _ if again => VersionChange::Restored,
        _ => VersionChange::Changed,
    };
    // What was proposed is its proposer's, though the event is of whoever
    // approved it.
    let (by, origin, approved_by) = match &event.approval_basis {
        ApprovalBasis::Proposal { proposer_actor, .. } => {
            (proposer_actor.clone(), None, Some(event.actor_id.clone()))
        }
        _ => (event.actor_id.clone(), Some(event.origin_class), None),
    };
    Stood {
        revision: op.after_revision.clone().unwrap_or_default(),
        event_id: event.id.clone(),
        at_ms: event.event_time_ms.unwrap_or(event.recorded_at_ms),
        by,
        origin,
        approved_by,
        change,
        size: op
            .after_value
            .as_ref()
            .and_then(|value| value.get("size"))
            .and_then(Value::as_u64),
        content_id: content_id.to_owned(),
        #[cfg(feature = "module")]
        names_held: op
            .after_value
            .as_ref()
            .and_then(|value| value.get("name"))
            .and_then(Value::as_str)
            .map(|name| vec![name.to_owned()])
            .unwrap_or_default(),
        removed_at_ms: None,
        names: Vec::new(),
    }
}

/// Names each actor once.
struct Names<'f> {
    files: &'f Files,
    known: HashMap<String, (String, Option<OriginClass>)>,
}

impl Names<'_> {
    fn of(&mut self, actor: &str) -> &(String, Option<OriginClass>) {
        self.known
            .entry(actor.to_owned())
            .or_insert_with(|| (self.files.actor_name(actor), self.files.actor_is(actor)))
    }

    fn shown(&mut self, stood: &Stood) -> FileVersion {
        let (by, is) = self.of(&stood.by).clone();
        FileVersion {
            revision: stood.revision.clone(),
            event_id: stood.event_id.clone(),
            at_ms: stood.at_ms,
            by,
            origin: stood.origin.or(is),
            approved_by: stood.approved_by.as_ref().map(|who| self.of(who).0.clone()),
            change: stood.change,
            size: stood.size,
            content_id: stood.content_id.clone(),
            removed_at_ms: stood.removed_at_ms,
            names: stood.names.clone(),
        }
    }
}

impl Files {
    fn names(&self) -> Names<'_> {
        Names {
            files: self,
            known: HashMap::new(),
        }
    }

    /// What `actor` is in this domain's directory, where that knows them.
    fn actor_is(&self, actor: &str) -> Option<OriginClass> {
        let found = self
            .source
            .replica
            .query("SELECT kind FROM actors WHERE id = ?1", &[json!(actor)])
            .ok()?;
        match found.first()?.get("kind")?.as_str()? {
            "person" => Some(OriginClass::Human),
            "agent" => Some(OriginClass::Agent),
            "tool" => Some(OriginClass::Tool),
            _ => None,
        }
    }

    /// The live file `target` names.
    pub(crate) fn file_at(&self, target: &Target) -> Result<Entry, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        if entry.kind == Kind::File {
            Ok(entry)
        } else {
            Err(FilesError::NotAFile(entry.id))
        }
    }

    fn past(&self, entry_id: &str) -> Result<Past, FilesError> {
        let mut past = Past::default();
        let mut held = HashSet::new();
        self.each_change(entry_id, &mut |event, op| past.add(&mut held, event, op))?;
        Ok(past)
    }

    /// [`Files::past`], each version with its names: for whoever is shown one.
    fn named_past(&self, entry_id: &str) -> Result<Past, FilesError> {
        let mut past = self.past(entry_id)?;
        past.name(self.names_given(entry_id)?);
        Ok(past)
    }

    /// [`Files::named_past`], each version whose content was removed with when.
    /// The list stands where that cannot be asked: such a version then says so
    /// once somebody wants it.
    fn told_past(&self, entry_id: &str) -> Result<Past, FilesError> {
        let mut past = self.named_past(entry_id)?;
        // Only what another content replaced can be gone.
        if past.versions.len() > 1 {
            match self.removed_of(entry_id) {
                Ok(removed) => {
                    for version in &mut past.versions {
                        version.removed_at_ms = removed.get(&version.revision).copied();
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "files: which versions were removed is not known");
                }
            }
        }
        Ok(past)
    }

    /// The names given to revisions of file `entry_id`, as this device's rows
    /// have them: from every node that stands for the file, an archived one too,
    /// for each of them keeps its version. A list keeper cannot read says none.
    fn names_given(&self, entry_id: &str) -> Result<Vec<VersionName>, FilesError> {
        let found = self.source.replica.query(
            &format!(
                "SELECT json_extract(properties, '$.\"{0}\"') AS names FROM kg_nodes \
                 WHERE graph = ?1 AND kind = 'Resource' AND instr(properties, '{0}') > 0 \
                 AND json_valid(properties) \
                 AND json_extract(properties, '$.\"$locator\".locator') = ?2 ORDER BY id",
                okf::VERSIONS
            ),
            &[
                json!(self.at().domain),
                json!(file_ref::text(&self.at().domain, entry_id)),
            ],
        );
        let rows = match found {
            Ok(rows) => rows,
            Err(error) if crate::graph::absent_table(&error) => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        let mut names: Vec<VersionName> = Vec::new();
        for row in rows {
            let list = row.get("names").and_then(Value::as_str);
            let list = list.and_then(|raw| serde_json::from_str::<Value>(raw).ok());
            let Some(list) = list.filter(okf::admits_versions) else {
                continue;
            };
            for name in serde_json::from_value::<Vec<VersionName>>(list).unwrap_or_default() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        Ok(names)
    }

    /// Whether this drive's graph has the name `keeper:versions`, as this device
    /// holds it: a change that uses a name it does not declare is refused whole.
    fn declares_names(&self) -> Result<bool, FilesError> {
        let found = self.source.replica.query(
            "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 AND kind = 'Vocabulary' \
             AND lifecycle = 'active' AND json_valid(properties) \
             AND json_extract(properties, '$.\"$definition\".defines') = ?2 LIMIT 1",
            &[json!(self.at().domain), json!(okf::VERSIONS)],
        );
        match found {
            Ok(rows) => Ok(!rows.is_empty()),
            Err(error) if crate::graph::absent_table(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// The versions of the file `target` names, the newest first: at most
    /// `limit` of those before the version `before`, or from the newest on; with
    /// `named` only those that have a name, however far back they lie.
    ///
    /// # Errors
    ///
    /// [`FilesError::Offline`] when the server cannot be asked, its refusal when
    /// this caller may not read the history, and [`FilesError::NotFound`] for a
    /// `before` that is none of the file's versions.
    pub fn versions(
        &self,
        target: &Target,
        before: Option<&str>,
        limit: usize,
        named: bool,
    ) -> Result<VersionsPage, FilesError> {
        let entry = self.file_at(target)?;
        let past = self.told_past(&entry.id)?;
        let end = match before {
            None => past.versions.len(),
            Some(before) => past
                .versions
                .iter()
                .position(|version| version.revision == before)
                .ok_or_else(|| no_version(before))?,
        };
        let mut page: Vec<&Stood> = past.versions[..end]
            .iter()
            .rev()
            .filter(|one| !named || !one.names.is_empty())
            .take(limit.max(1).saturating_add(1))
            .collect();
        let more = page.len() > limit.max(1);
        page.truncate(limit.max(1));
        let mut names = self.names();
        Ok(VersionsPage {
            entry: self.listed(&entry)?,
            next: page
                .last()
                .filter(|_| more)
                .map(|oldest| oldest.revision.clone()),
            versions: page.into_iter().map(|one| names.shown(one)).collect(),
            newest: past.versions.last().map(|newest| newest.revision.clone()),
            can_name: self.declares_names()?,
        })
    }

    /// The versions that stood at each of `revisions`, in their order.
    ///
    /// # Errors
    ///
    /// As [`Files::versions`], and [`FilesError::NotFound`] for a revision the
    /// file never had.
    pub fn versions_at(
        &self,
        target: &Target,
        revisions: [&str; 2],
    ) -> Result<(Entry, [FileVersion; 2]), FilesError> {
        let entry = self.file_at(target)?;
        let past = self.told_past(&entry.id)?;
        let mut names = self.names();
        let mut one = |revision: &str| {
            let stood = past.at(revision).ok_or_else(|| no_version(revision))?;
            Ok::<_, FilesError>(names.shown(stood))
        };
        let both = [one(revisions[0])?, one(revisions[1])?];
        Ok((entry, both))
    }

    /// The version that stood at `revision` of the file `target` names, and the
    /// file, also of one that was removed ([`Files::file_ever`]).
    ///
    /// # Errors
    ///
    /// As [`Files::versions_at`].
    #[cfg(feature = "module")]
    pub(crate) fn version_at(&self, target: &Target, revision: &str) -> Result<Side, FilesError> {
        let entry = self.file_ever(target)?;
        let past = self.past(&entry.id)?;
        let stood = past.at(revision).ok_or_else(|| no_version(revision))?;
        let version = self.names().shown(stood);
        Ok((entry, version))
    }

    /// Every version of the file `entry`, the newest first.
    pub(crate) fn versions_of(&self, entry: &Entry) -> Result<Vec<FileVersion>, FilesError> {
        let past = self.past(&entry.id)?;
        let mut names = self.names();
        Ok(past
            .versions
            .iter()
            .rev()
            .map(|one| names.shown(one))
            .collect())
    }

    /// Every version of the file `entry` (newest first), plus each explicitly
    /// requested revision that resolves in its history (including revisions from
    /// moves or mode changes) paired with every effective filename held by that
    /// content across the entry's history.
    #[cfg(feature = "module")]
    pub(crate) fn versions_and_revisions(
        &self,
        entry: &Entry,
        revisions: &[String],
    ) -> Result<RevisionHistory, FilesError> {
        let past = self.past(&entry.id)?;
        let mut by_content: HashMap<&str, Vec<String>> = HashMap::new();
        for stood in &past.versions {
            let entry_names = by_content.entry(stood.content_id.as_str()).or_default();
            for name in &stood.names_held {
                push_unique_name(entry_names, name);
            }
        }
        let names_for_content = |content_id: &str, rev_name: Option<&str>| -> Vec<String> {
            let mut out = Vec::new();
            if let Some(name) = rev_name {
                push_unique_name(&mut out, name);
            }
            if let Some(names) = by_content.get(content_id) {
                for name in names {
                    push_unique_name(&mut out, name);
                }
            }
            if entry.content_id.as_deref() == Some(content_id) || out.is_empty() {
                push_unique_name(&mut out, &entry.name);
            }
            out
        };
        let mut names = self.names();
        let versions = past
            .versions
            .iter()
            .rev()
            .map(|one| {
                let held = names_for_content(&one.content_id, None);
                (names.shown(one), held)
            })
            .collect();
        let mut matched = Vec::new();
        for rev in revisions {
            if let Some((stood, rev_name)) = past.at_with_name(rev) {
                matched.push(MatchedRevision {
                    version: names.shown(stood),
                    names: names_for_content(&stood.content_id, rev_name),
                });
            }
        }
        Ok(RevisionHistory { versions, matched })
    }

    /// The bytes the file `target` names held at `revision`, in the cache:
    /// [`Files::get`] of that version, under the same rules, and which version
    /// it is. At the one the file has now it is [`Files::get`]: that needs no
    /// history, so it is answered offline too, with no version. Without a
    /// revision it is the file as this device has it: the bytes that wait here
    /// to be sent ([`crate::unsent`]), else [`Files::get`] as well.
    ///
    /// # Errors
    ///
    /// As [`Files::get`] and [`Files::versions_at`].
    pub fn get_at(
        &self,
        target: &Target,
        revision: Option<&str>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(Fetched, Option<FileVersion>), FilesError> {
        let Some(asked) = revision else {
            return Ok((self.get_newest(target, progress)?, None));
        };
        let entry = self.file_ever(target)?;
        if asked == entry.revision {
            return self.get(target, progress).map(|fetched| (fetched, None));
        }
        let past = self.named_past(&entry.id)?;
        let stood = past.at(asked).ok_or_else(|| no_version(asked))?;
        let version = self.names().shown(stood);
        let fetched = self.get_version(&entry, &version, progress)?;
        Ok((fetched, Some(version)))
    }

    /// The bytes of `version` of the file `entry`, in the cache.
    ///
    /// # Errors
    ///
    /// As [`Files::get`].
    pub fn get_version(
        &self,
        entry: &Entry,
        version: &FileVersion,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Fetched, FilesError> {
        let size = version
            .size
            .ok_or_else(|| FilesError::Row(format!("version {} has no size", version.revision)))?;
        self.obtain_body(entry, &version.content_id, size, progress, &|content_id| {
            self.now_theirs(content_id);
        })
    }

    /// Give the file `target` names the content it held at `revision` again, as
    /// a version of its own, if its newest version is still `over`. The mark that
    /// its text is its person's own goes first, as before any bytes that
    /// keeper's editor did not write just now ([`crate::editor`]).
    ///
    /// # Errors
    ///
    /// As [`Files::versions_at`]; [`FilesError::Marked`] when the mark stays;
    /// [`FilesError::Unanswered`] when it was sent and nobody said what became
    /// of it, so it may have been done; the server's refusal, `content_absent` for a content that it
    /// does not hold and did not say it removed. No byte upload is queued in
    /// any of them; mark-cleanup obligations wait in the local store until
    /// settled.
    pub fn restore(
        &self,
        target: &Target,
        revision: &str,
        over: &str,
    ) -> Result<Restored, FilesError> {
        let entry = self.file_at(target)?;
        // The rules of any put: nothing is written into the drive's `temp`.
        let (drive, _) = self.plan(&Target::Entry(entry.id.clone()))?;
        let past = self.past(&entry.id)?;
        let wanted = past.at(revision).ok_or_else(|| no_version(revision))?;
        let (Some(newest), Some(present)) = (past.versions.last(), past.present()) else {
            return Err(no_version(over));
        };
        if newest.revision != over {
            return Ok(Restored::Changed);
        }
        if newest.content_id == wanted.content_id {
            return Ok(Restored::Unchanged);
        }
        if self.has_unsent(&entry, &past)? {
            return Ok(Restored::Unsent);
        }
        // Before anything of the file is touched: the mark that goes first does not
        // come back. What goes in this very moment the server refuses by itself.
        if let Ok(removed) = self.removed_of(&entry.id) {
            if let Some(at_ms) = removed.get(&wanted.revision) {
                return Ok(Restored::Removed { at_ms: *at_ms });
            }
        }
        let size = wanted
            .size
            .ok_or_else(|| FilesError::Row(format!("version {revision} has no size")))?;
        let done = self.give_again(&entry, drive, present, &wanted.content_id, size)?;
        if done == Restored::Restored && size <= AT_ONCE_MAX_BYTES && self.is_here(&entry)? {
            // What is open from the folder on this device is read again right
            // away. A larger one comes with the next round, as from any device.
            if let Err(error) = self.materialize(&Target::Entry(entry.id), &mut |_| {}) {
                tracing::warn!(%error, "files: a restored file is not in its folder yet");
            }
        }
        Ok(done)
    }

    /// The content of `entry`'s newest version and its size, as the server has it now:
    /// this device's row may still be on its way. `None` where this device holds
    /// bytes of it that were not sent.
    pub(crate) fn newest_content(
        &self,
        entry: &Entry,
    ) -> Result<Option<(String, u64)>, FilesError> {
        let past = self.past(&entry.id)?;
        if self.has_unsent(entry, &past)? {
            return Ok(None);
        }
        let newest = past.versions.last();
        let held = newest.and_then(|newest| Some((newest.content_id.clone(), newest.size?)));
        held.map(Some)
            .ok_or_else(|| FilesError::Row(format!("{} holds no content", entry.id)))
    }

    /// Whether this device holds bytes of `entry` that the server never had: a
    /// put that waits, or a file in the drive's folder that is none of its
    /// versions.
    fn has_unsent(&self, entry: &Entry, past: &Past) -> Result<bool, FilesError> {
        let mut waiting = self.queue.load()?.into_iter();
        if waiting.any(|put| put.entry_id() == entry.id && !put.landed) {
            return Ok(true);
        }
        let Some(file) = self.in_folder(entry)? else {
            return Ok(false);
        };
        Ok(crate::local::content_at(&file)?
            .is_some_and(|content| !past.versions.iter().any(|one| one.content_id == content)))
    }

    /// Where the file `entry` stands in its drive's folder on this device, if it
    /// does.
    #[cfg(feature = "module")]
    pub(crate) fn stands_at(&self, entry: &str) -> Option<PathBuf> {
        if keeper_private::deadline_over() {
            return None;
        }
        if !self.local.has_any_folder().ok()? {
            return None;
        }
        if keeper_private::deadline_over() {
            return None;
        }
        let entry = self.entry(entry).ok()??;
        if keeper_private::deadline_over() {
            return None;
        }
        self.in_folder(&entry).ok()?
    }

    /// Read the raw bytes of `entry` (expected content id `content`, at most
    /// `most` bytes) strictly from this device's local cache or bound drive
    /// folder — never contacts the server.
    #[cfg(feature = "module")]
    #[must_use]
    pub fn read_here(&self, entry: &str, content: &str, most: u64) -> Option<Vec<u8>> {
        use sha2::{Digest as _, Sha256};

        if keeper_private::deadline_over() {
            return None;
        }
        let small = |at: &std::path::Path| -> Option<Vec<u8>> {
            if keeper_private::deadline_over() {
                return None;
            }
            let size = std::fs::metadata(at).ok()?.len();
            (size <= most).then(|| std::fs::read(at).ok())?
        };
        let cached = self.cache().path(content).ok()?;
        small(&cached).or_else(|| {
            if keeper_private::deadline_over() {
                return None;
            }
            let bytes = small(&self.stands_at(entry)?)?;
            if keeper_private::deadline_over() {
                return None;
            }
            let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
            (digest == content).then_some(bytes)
        })
    }

    /// What waits in this device's own state, read once for many entries.
    ///
    /// # Errors
    ///
    /// As [`Waiting::read`].
    pub fn waiting(&self) -> Result<Waiting, FilesError> {
        Waiting::read(&self.layout)
    }

    /// Whether this device holds something of the entry `entry_id`, or for the
    /// name it has, that the server never had: a put that waits, a draft of its
    /// text (both by `waiting`, [`Files::waiting`]), or a file in the drive's
    /// folder that is none of its versions. Also
    /// of an entry that was deleted. The history is asked only where a file
    /// stands in the folder.
    ///
    /// # Errors
    ///
    /// As [`Files::versions`].
    pub fn holds_unsent(&self, entry_id: &str, waiting: &Waiting) -> Result<bool, FilesError> {
        let entry = self
            .entry(entry_id)?
            .ok_or_else(|| FilesError::NotFound(entry_id.to_owned()))?;
        Ok(waiting.holds(&entry) || self.folder_has_another(&entry)?)
    }

    /// Whether the file in the drive's folder where `entry` stands is none of
    /// its versions. It is read whole, and the history is asked only where it
    /// is not the newest one.
    pub(crate) fn folder_has_another(&self, entry: &Entry) -> Result<bool, FilesError> {
        if entry.kind != Kind::File {
            return Ok(false);
        }
        let Some(file) = self.in_folder(entry)?.filter(|file| file.is_file()) else {
            return Ok(false);
        };
        let Some(content) = crate::local::content_at(&file)? else {
            return Ok(false);
        };
        if entry.content_id.as_ref() == Some(&content) {
            return Ok(false);
        }
        let past = self.past(&entry.id)?;
        Ok(!past.versions.iter().any(|one| one.content_id == content))
    }

    /// Take the mark that its text is its person's own off file `entry_id`, for
    /// whoever gives it other bytes by its history: before they go, and once
    /// more when they are there, as [`Files::restore`] does. `false`: nobody can
    /// tell yet whether it stands.
    ///
    /// # Errors
    ///
    /// [`FilesError::Marked`]: the mark stays, so the bytes may not go.
    pub fn take_mark(&self, entry_id: &str) -> Result<bool, FilesError> {
        if let Some(looking) = self.still_looked_at(&json!({ "id": entry_id }))? {
            return Err(looking);
        }
        Ok(self.unmark(entry_id)? == Unmarked::Done)
    }
    /// Where `entry` lies in its drive's folder on this device; `None` for a
    /// drive with no folder here.
    fn in_folder(&self, entry: &Entry) -> Result<Option<PathBuf>, FilesError> {
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        if !self.local.has_any_folder()? {
            return Ok(None);
        }
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        let (drive, path) = self.path_of(entry)?;
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        Ok(self.local_path(&drive, &path).ok())
    }

    fn is_here(&self, entry: &Entry) -> Result<bool, FilesError> {
        Ok(self.in_folder(entry)?.is_some_and(|file| file.is_file()))
    }

    /// Pending mark-cleanup obligations tracked in the local store outside the
    /// byte-upload queue.
    ///
    /// # Errors
    ///
    /// [`FilesError::Storage`] on local store failure.
    pub fn mark_cleanups(&self) -> Result<Vec<MarkCleanup>, FilesError> {
        self.local.mark_cleanups()
    }

    /// Whether any mark-cleanup obligation waits in the local store.
    ///
    /// # Errors
    ///
    /// [`FilesError::Storage`] on local store failure.
    pub fn has_mark_cleanups(&self) -> Result<bool, FilesError> {
        self.local.has_mark_cleanups()
    }

    fn give_again(
        &self,
        entry: &Entry,
        drive: String,
        present: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Restored, FilesError> {
        let _queue_guard = self.lock_queue();
        if self.is_looked_at(&drive)? {
            return Err(FilesError::Local(
                keeper_files_api::local::LocalRefusal::Looking { drive },
            ));
        }
        if self.unmark(&entry.id)? != Unmarked::Done {
            return Err(FilesError::Offline(
                "files.put: the note's mark could not be asked about".to_owned(),
            ));
        }
        let request_id = ulid::Ulid::new().to_string();
        let now = self.now();
        let obligation = Self::staged_obligation(&entry.id, "files.put", &request_id, present);
        self.local
            .stage_mark_cleanups(std::slice::from_ref(&obligation))?;
        let operation = json!({
            "op": "replace",
            "id": entry.id,
            "expected_revision": present,
            "content_id": content_id,
            "size": size,
            "mtime_ms": now,
        });
        let payload = json!({ "operation": operation });
        match self.deliver("files.put", &request_id, payload)? {
            // Refused locally before any network dispatch: nothing reached the
            // server, so retire the staged obligation immediately.
            Delivered::Looking(why) => {
                if let Err(error) = self
                    .local
                    .delete_mark_cleanups(std::slice::from_ref(&obligation.id))
                {
                    tracing::warn!(%error, "files.put: staged cleanup retirement deferred");
                }
                return Err(why);
            }
            Delivered::NotSent => {
                if let Err(error) = self
                    .local
                    .delete_mark_cleanups(std::slice::from_ref(&obligation.id))
                {
                    tracing::warn!(%error, "files.put: staged cleanup retirement deferred");
                }
                return Err(FilesError::Offline(
                    "files.put: replica is not syncing".to_owned(),
                ));
            }
            // The server may have heard it and not been heard: the staged
            // obligation stays in the local store until the receipt settles it.
            Delivered::Unreached | Delivered::Unseen => {
                return Err(FilesError::Unanswered(request_id))
            }
            Delivered::Receipt(receipt) => match receipt.outcome {
                Outcome::Accepted => {}
                // Somebody was faster by a moment, or the file went: nothing
                // landed, so retire the staged obligation.
                Outcome::Conflict => {
                    if let Err(error) = self
                        .local
                        .delete_mark_cleanups(std::slice::from_ref(&obligation.id))
                    {
                        tracing::warn!(%error, "files.put: staged cleanup retirement deferred");
                    }
                    return Ok(Restored::Changed);
                }
                Outcome::Rejected | Outcome::Proposed => {
                    if let Err(error) = self
                        .local
                        .delete_mark_cleanups(std::slice::from_ref(&obligation.id))
                    {
                        tracing::warn!(%error, "files.put: staged cleanup retirement deferred");
                    }
                    let error = refusal(receipt.reason.as_deref(), receipt.detail);
                    return match removed_by(&error) {
                        Some(at_ms) => Ok(Restored::Removed { at_ms }),
                        None => Err(error),
                    };
                }
            },
        }
        // Another device may have marked it since it was asked: post-check and
        // delete if clear, or confirm in the local store until the mark is off.
        self.finish_staged(std::slice::from_ref(&obligation))?;
        Ok(Restored::Restored)
    }

    /// Build a pre-send mark-cleanup obligation tied to `(descriptor,
    /// request_id, expected_revision)`.
    pub(crate) fn staged_obligation(
        entry_id: &str,
        descriptor: &str,
        request_id: &str,
        expected_revision: &str,
    ) -> MarkCleanup {
        MarkCleanup {
            id: ulid::Ulid::new().to_string(),
            entry_id: entry_id.to_owned(),
            descriptor: descriptor.to_owned(),
            request_id: request_id.to_owned(),
            expected_revision: expected_revision.to_owned(),
            confirmed: false,
        }
    }

    /// After an accepted command, post-check every staged target without
    /// short-circuiting: targets whose mark is now off are deleted, and any
    /// whose mark still stands (or could not be asked) are confirmed
    /// (`confirmed = true`) in one local-store transaction so `flush` retries
    /// them until clear. If updating the local store fails, every target has
    /// already been post-checked and the pre-send obligations remain safely on
    /// disk. The caller holds the queue's lock.
    pub(crate) fn finish_staged(&self, staged: &[MarkCleanup]) -> Result<(), FilesError> {
        if staged.is_empty() {
            return Ok(());
        }
        let mut delete_ids: Vec<&str> = Vec::new();
        let mut confirm_ids: Vec<&str> = Vec::new();
        for obligation in staged {
            if matches!(self.unmark(&obligation.entry_id), Ok(Unmarked::Done)) {
                delete_ids.push(obligation.id.as_str());
            } else {
                confirm_ids.push(obligation.id.as_str());
            }
        }
        self.local.finish_mark_cleanups(&delete_ids, &confirm_ids)
    }

    /// Reconcile every durable mark-cleanup obligation in the local store
    /// independently of FIFO byte uploads. Per-obligation errors are isolated
    /// so remaining obligations and byte uploads still make progress; the first
    /// error is returned after all obligations have been processed. The caller
    /// holds the queue's lock.
    pub(crate) fn reconcile_mark_cleanups(&self) -> Result<(), FilesError> {
        let obligations = self.local.mark_cleanups()?;
        if obligations.is_empty() {
            return Ok(());
        }
        let unwalked = self.looked_at_now()?;
        let mut first_err: Option<FilesError> = None;
        let mut synced = false;
        for ob in obligations {
            match self.mark_cleanup_waits(&ob, &unwalked) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(err) => {
                    first_err.get_or_insert(err);
                    continue;
                }
            }
            if let Err(err) = self.reconcile_one_mark_cleanup(&ob, &mut synced) {
                first_err.get_or_insert(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Whether `ob` belongs to a drive still looked at after an unclean stop
    /// (or to an entry not yet known in this replica while any drive is still
    /// looked at), so its mark stays until that drive's first walk ends.
    fn mark_cleanup_waits(
        &self,
        ob: &MarkCleanup,
        unwalked: &[String],
    ) -> Result<bool, FilesError> {
        if unwalked.is_empty() {
            return Ok(false);
        }
        let Some(entry) = self.entry(&ob.entry_id)? else {
            return Ok(true);
        };
        Ok(unwalked.iter().any(|drive| {
            keeper_files_api::ids::drive_key(&self.at.domain, drive) == entry.drive_key
        }))
    }

    fn reconcile_one_mark_cleanup(
        &self,
        ob: &MarkCleanup,
        synced: &mut bool,
    ) -> Result<(), FilesError> {
        if ob.confirmed {
            if matches!(self.unmark(&ob.entry_id), Ok(Unmarked::Done)) {
                self.local
                    .delete_mark_cleanups(std::slice::from_ref(&ob.id))?;
            }
            return Ok(());
        }
        let mut receipt = self.receipt_row(&ob.descriptor, &ob.request_id)?;
        if receipt.is_none() && !*synced {
            self.source.replica.sync_now();
            *synced = true;
            receipt = self.receipt_row(&ob.descriptor, &ob.request_id)?;
        }
        if let Some(receipt) = receipt {
            return match receipt.outcome {
                Outcome::Accepted => self.settle_accepted_mark_cleanup(ob),
                Outcome::Conflict | Outcome::Rejected | Outcome::Proposed => self
                    .local
                    .delete_mark_cleanups(std::slice::from_ref(&ob.id)),
            };
        }
        // Receipt absent: never retire while the command may still be in flight
        // at `ob.expected_revision`. Only when the entry has moved past
        // `expected_revision` do we check authoritative `files.history` to see
        // whether `ob.request_id` itself landed (pruned receipt) or another
        // write superseded `expected_revision` (crash-before-send / conflict).
        if let Ok(Some(entry)) = self.entry(&ob.entry_id) {
            if entry.revision != ob.expected_revision {
                match self.history_outcome_of(ob) {
                    Some(true) => return self.settle_accepted_mark_cleanup(ob),
                    Some(false) => {
                        return self
                            .local
                            .delete_mark_cleanups(std::slice::from_ref(&ob.id));
                    }
                    None => {}
                }
            }
        }
        Ok(())
    }

    fn settle_accepted_mark_cleanup(&self, ob: &MarkCleanup) -> Result<(), FilesError> {
        if matches!(self.unmark(&ob.entry_id), Ok(Unmarked::Done)) {
            self.local
                .delete_mark_cleanups(std::slice::from_ref(&ob.id))
        } else {
            self.local
                .confirm_mark_cleanups(std::slice::from_ref(&ob.id))
        }
    }

    /// Check authoritative `files.history` for `ob.entry_id` when its receipt
    /// is absent and `expected_revision` is no longer current:
    /// - `Some(true)` if `(ob.descriptor, ob.request_id)` landed in history;
    /// - `Some(false)` if another event already consumed `ob.expected_revision`
    ///   (so `ob.request_id` can never succeed);
    /// - `None` if history could not be read or does not prove either.
    fn history_outcome_of(&self, ob: &MarkCleanup) -> Option<bool> {
        let filter = HistoryFilter {
            entity_id: Some(ob.entry_id.clone()),
            ..HistoryFilter::default()
        };
        let mut after = "0".to_owned();
        let mut superseded = false;
        loop {
            let page = self
                .history(&HistoryParams {
                    version: 1,
                    after: after.clone(),
                    limit: LIMIT_MAX,
                    filter: filter.clone(),
                })
                .ok()?;
            for item in &page.events {
                if item.event.request_id == ob.request_id && item.event.descriptor == ob.descriptor
                {
                    return Some(true);
                }
                if !item.event.request_id.is_empty()
                    && item.ops.iter().any(|op| {
                        op.entity_id == ob.entry_id
                            && op.before_revision.as_deref() == Some(ob.expected_revision.as_str())
                    })
                {
                    superseded = true;
                }
            }
            let short = page.events.len() < LIMIT_MAX as usize && !self.lesser;
            if short || page.scanned_through == after {
                return superseded.then_some(false);
            }
            after = page.scanned_through;
        }
    }
}

/// The puts and drafts that wait in a state. It is only read, without a lock or a
/// link, so it may be asked of a state another keeper runs on.
pub struct Waiting {
    puts: Vec<Pending>,
    #[cfg(feature = "module")]
    drafts: crate::live_draft::DraftIndex,
}

impl Waiting {
    /// Read what waits in the state `layout` names now.
    ///
    /// # Errors
    ///
    /// [`FilesError::Storage`] where that cannot be told.
    pub fn read(layout: &Layout) -> Result<Self, FilesError> {
        let mut puts = Queue::new(layout.queue_file.clone()).load()?;
        puts.retain(|put| !put.landed);
        #[cfg(feature = "module")]
        let drafts = LiveDrafts::draft_names_in(layout)?;
        Ok(Self {
            puts,
            #[cfg(feature = "module")]
            drafts,
        })
    }

    /// Whether a put or a draft of `entry`, or a put for the name it has, waits.
    #[must_use]
    pub fn holds(&self, entry: &Entry) -> bool {
        self.for_many()
            .holds(&entry.id, &entry.parent_id, &entry.name_fold)
    }

    /// The same, for whoever asks of a whole folder: each put is read once.
    pub(crate) fn for_many(&self) -> WaitingOf<'_> {
        let mut puts = WaitingOf {
            entries: HashSet::new(),
            places: HashMap::new(),
            #[cfg(feature = "module")]
            drafts: &self.drafts,
        };
        for put in &self.puts {
            let (parent_id, name) = put.place();
            puts.entries.insert(put.entry_id());
            let names = puts.places.entry(parent_id).or_default();
            names.insert(keeper_files_api::names::fold(name));
        }
        puts
    }
}

/// [`Waiting`], by what it waits for.
pub(crate) struct WaitingOf<'a> {
    entries: HashSet<&'a str>,
    places: HashMap<&'a str, HashSet<String>>,
    #[cfg(feature = "module")]
    drafts: &'a crate::live_draft::DraftIndex,
}

impl WaitingOf<'_> {
    pub(crate) fn holds(&self, id: &str, parent_id: &str, name_fold: &str) -> bool {
        let put = self.entries.contains(id)
            || self
                .places
                .get(parent_id)
                .is_some_and(|names| names.contains(name_fold));
        #[cfg(feature = "module")]
        let put = put || LiveDrafts::has_entry_in(self.drafts, id);
        put
    }
}

/// When the content went that `error` refuses as removed; `None` for any other.
fn removed_by(error: &FilesError) -> Option<i64> {
    let FilesError::Refused { code, detail } = error else {
        return None;
    };
    let (code, detail) = (*code, detail.clone());
    Refusal { code, detail }.removed_at_ms()
}

fn no_version(revision: &str) -> FilesError {
    FilesError::NotFound(format!("version {revision} of this file"))
}
