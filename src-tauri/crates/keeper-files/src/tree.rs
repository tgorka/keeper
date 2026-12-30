//! The tree, read from the replica's rows alone: drives from `files_head`,
//! a folder's entries by `parent_id`, an entry's path derived by walking
//! `parent_id` to its drive's root, a typed path resolved segment by
//! segment under the stored fold. Nothing here makes a request.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use keeper_files_api::facts::EntryFacts;
use keeper_files_api::local::{FileState, LocalState, PinSource};
use keeper_files_api::names::fold;
use keeper_files_api::rows::{Drive, Entry, Kind, Lifecycle};
use keeper_files_api::rules::is_reserved_drive_key;
use keeper_files_api::view::{DriveVm, EntryVm};
use keeper_files_api::{DomainRef, MAX_DEPTH, RESERVED_DRIVE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::graph::NodeMark;
use crate::live_tree::Named;
use crate::{Files, FilesError, Target};

/// Whether a drive's file list (`files_entries`) is whole in this replica,
/// still arriving (first pull or in parts), or unavailable (revoked, failed,
/// fenced per-table, or not subscribed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileListState {
    Whole,
    Arriving,
    Unavailable,
}

/// One listed entry: the contract's view model, its derived drive-relative
/// path, its state on this device and its graph node and tags (119.1), and
/// its `facts` from `files_facts` (122.6, G-26), absent when it has none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    #[serde(flatten)]
    pub entry: EntryVm,
    /// The drive-relative path, derived anew on every read (`""` for a
    /// root).
    pub path: String,
    /// Where its bytes are on this device (a listing fills it; `Virtual`
    /// elsewhere).
    pub local: LocalState,
    /// The graph node bound to it, from the replica's `kg_file_refs`.
    pub node: Option<NodeMark>,
    /// Its node's tags.
    pub tags: Vec<String>,
    /// What its bytes say about it, marked as outside content by its own
    /// path (122.6); a listing fills it, absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<EntryFacts>,
    /// The entry of the text from outside that stands beside it until a person
    /// chooses one of the two (D-95); a listing fills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside: Option<String>,
    /// It is such a text itself, of the file with this entry: a person sees the
    /// two as one. The runner that wrote it finds it by its listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_of: Option<String>,
    /// The revision whose bytes this device has, where they are not the newest
    /// one's: those are not here yet. Only for a person's listing.
    #[serde(skip)]
    pub behind: Option<String>,
}

/// A folder and its live entries, root excluded, ordered by fold then id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Listing {
    pub at: DomainRef,
    pub folder: Listed,
    pub entries: Vec<Listed>,
    /// The title of the `Collection` the folder is bound to.
    pub collection: Option<String>,
}

/// One keyset-paginated page of a folder's listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListingPage {
    pub listing: Listing,
    /// Cursor for the next page of entries when more entries remain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// Total live entries in the folder when paginated (`next.is_some()` or `after.is_some()`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u32>,
}

/// Encode a keyset listing cursor `(name_fold, id)` into an opaque ASCII token.
#[must_use]
pub fn encode_cursor(name_fold: &str, id: &str) -> String {
    let bytes = serde_json::to_vec(&(name_fold, id)).unwrap_or_default();
    hex::encode(bytes)
}

/// Decode a keyset listing cursor previously returned by [`encode_cursor`].
/// Returns `None` for any malformed cursor.
#[must_use]
pub fn parse_cursor(cursor: &str) -> Option<(String, String)> {
    if cursor.is_empty() {
        return None;
    }
    let bytes = hex::decode(cursor).ok()?;
    let (name_fold, id): (String, String) = serde_json::from_slice(&bytes).ok()?;
    if id.is_empty() {
        return None;
    }
    Some((name_fold, id))
}

/// The fields of `files_entries` an [`Entry`] holds; a replica row carries
/// more (its authorship), which a listing never shows.
const ENTRY_FIELDS: [&str; 17] = [
    "id",
    "domain",
    "drive_key",
    "parent_id",
    "name",
    "name_fold",
    "kind",
    "content_id",
    "size",
    "media_type",
    "mtime_ms",
    "mode",
    "revision",
    "lifecycle",
    "created_event_id",
    "updated_event_id",
    "updated_seq",
];

/// Where folders lie, while someone goes over many entries of the domain
/// ([`Files::path_through`]). What it knows is as old as it is itself.
#[derive(Default)]
pub(crate) struct Folders(HashMap<String, FolderPlace>);

impl Folders {
    /// The drive and the path of the folder `id`, where it was read already.
    pub(crate) fn of(&self, id: &str) -> Option<(String, String)> {
        let place = self.0.get(id)?;
        Some((place.drive.clone(), place.path.to_str()?.to_owned()))
    }
}

#[derive(Clone)]
struct FolderPlace {
    drive: String,
    path: PathBuf,
    /// How many folders are above it.
    depth: usize,
}

/// A `files_entries` row as the contract's [`Entry`].
pub(crate) fn entry_of(row: &Map<String, Value>) -> Result<Entry, FilesError> {
    let mut fields = Map::new();
    for name in ENTRY_FIELDS {
        fields.insert(
            name.to_owned(),
            row.get(name).cloned().unwrap_or(Value::Null),
        );
    }
    Entry::deserialize(Value::Object(fields)).map_err(|error| FilesError::Row(error.to_string()))
}

/// A JSON column, whether the replica answers its text or its value.
fn json_column(value: Option<&Value>) -> Result<Value, FilesError> {
    match value {
        Some(Value::String(text)) => {
            serde_json::from_str(text).map_err(|error| FilesError::Row(error.to_string()))
        }
        Some(value) => Ok(value.clone()),
        None => Ok(Value::Null),
    }
}

/// Whether the drive named `drive` is the one devices send their logs to.
pub(crate) fn is_for_logs(drive: &str) -> bool {
    fold(drive) == fold(RESERVED_DRIVE)
}

/// Read the domain's drives from `files_head.drives`, sorted by name.
pub(crate) fn query_drives(
    source: &keeper_ports::Source,
    domain: &str,
) -> Result<Vec<Drive>, FilesError> {
    if keeper_private::deadline_over() {
        return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
            "search_too_long".to_owned(),
        )));
    }
    let rows = source.replica.query(
        "SELECT drives FROM files_head WHERE id = ?",
        &[json!(domain)],
    )?;
    let Some(row) = rows.first() else {
        return Ok(Vec::new());
    };
    let mut drives = match json_column(row.get("drives"))? {
        Value::Null => Vec::new(),
        value => {
            Vec::<Drive>::deserialize(value).map_err(|error| FilesError::Row(error.to_string()))?
        }
    };
    drives.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(drives)
}

/// Read a single `files_entries` row by `id`, whatever its lifecycle.
pub(crate) fn query_entry(
    source: &keeper_ports::Source,
    id: &str,
) -> Result<Option<Entry>, FilesError> {
    if keeper_private::deadline_over() {
        return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
            "search_too_long".to_owned(),
        )));
    }
    let rows = source
        .replica
        .query("SELECT * FROM files_entries WHERE id = ?", &[json!(id)])?;
    rows.first().map(entry_of).transpose()
}

/// Read the live child of `parent_id` whose stored fold is `fold`.
pub(crate) fn query_child_by_fold(
    source: &keeper_ports::Source,
    parent_id: &str,
    fold: &str,
) -> Result<Option<Entry>, FilesError> {
    let rows = source.replica.query(
        "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
         AND lifecycle = 'live' AND name_fold = ? ORDER BY id",
        &[json!(parent_id), json!(fold)],
    )?;
    rows.first().map(entry_of).transpose()
}

/// Resolve a typed drive-relative path directly against `source`'s replica.
pub(crate) fn resolve_path_in(
    source: &keeper_ports::Source,
    domain: &str,
    logs_hidden: bool,
    drive: &str,
    path: &str,
) -> Result<Entry, FilesError> {
    let segments = keeper_paths::plain_segments(path)
        .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
    let names = segments
        .iter()
        .map(|segment| {
            segment
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| FilesError::PathRefused(path.to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut drives = query_drives(source, domain)?;
    if logs_hidden {
        drives.retain(|candidate| !is_for_logs(&candidate.name));
    }
    let fold = keeper_paths::names::name_fold(drive);
    let drive = drives
        .iter()
        .find(|candidate| candidate.name == drive)
        .or_else(|| {
            drives
                .iter()
                .find(|candidate| keeper_paths::names::name_fold(&candidate.name) == fold)
        })
        .ok_or_else(|| FilesError::NotFound(format!("drive {drive}")))?;
    let mut current = query_entry(source, &drive.root_id)?
        .filter(|root| root.lifecycle == Lifecycle::Live)
        .ok_or_else(|| FilesError::NotFound(format!("drive {}", drive.name)))?;
    for name in names {
        if current.kind != Kind::Dir {
            return Err(FilesError::NotFound(path.to_owned()));
        }
        current = query_child_by_fold(source, &current.id, &keeper_paths::names::name_fold(&name))?
            .ok_or_else(|| FilesError::NotFound(path.to_owned()))?;
    }
    Ok(current)
}

/// Derive the drive name and drive-relative path of `entry` directly from
/// `source`'s replica.
pub(crate) fn path_through_in(
    source: &keeper_ports::Source,
    entry: &Entry,
    known: &mut Folders,
) -> Result<(String, String), FilesError> {
    let too_deep = || {
        let id = &entry.id;
        FilesError::Row(format!("entry {id} is deeper than {MAX_DEPTH}"))
    };
    let mut below: Vec<Entry> = Vec::new();
    let mut current = entry.clone();
    let mut place = loop {
        if let Some(place) = known.0.get(&current.id) {
            break place.clone();
        }
        if current.is_root() {
            let place = FolderPlace {
                drive: current.name,
                path: PathBuf::new(),
                depth: 0,
            };
            known.0.insert(current.id, place.clone());
            break place;
        }
        if below.len() == MAX_DEPTH {
            return Err(too_deep());
        }
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        let parent_id = current.parent_id.clone();
        below.push(current);
        current = query_entry(source, &parent_id)?
            .ok_or_else(|| FilesError::Row(format!("entry {} has no root", entry.id)))?;
    };
    for step in below.into_iter().rev() {
        place.path = keeper_paths::lexical_join(&place.path, &step.name)
            .map_err(|refusal| FilesError::Row(format!("{refusal:?}")))?;
        place.depth += 1;
        if place.depth > MAX_DEPTH {
            return Err(too_deep());
        }
        if step.kind == Kind::Dir {
            known.0.insert(step.id, place.clone());
        }
    }
    let path = place
        .path
        .to_str()
        .ok_or_else(|| FilesError::Row(format!("entry {}", entry.id)))?
        .to_owned();
    Ok((place.drive, path))
}

impl Files {
    /// The domain's drives, from `files_head.drives`, sorted by name.
    pub fn drives(&self) -> Result<Vec<DriveVm>, FilesError> {
        Ok(query_drives(&self.source, &self.at.domain)?
            .into_iter()
            .map(|drive| DriveVm {
                at: self.at.clone(),
                name: drive.name,
                root_id: drive.root_id,
            })
            .collect())
    }

    /// The drives a person has files in: [`Files::drives`] without the one their
    /// devices send logs to, which is no drive of the map, of Files or of a
    /// program (D-94).
    ///
    /// # Errors
    ///
    /// As [`Files::drives`].
    pub fn person_drives(&self) -> Result<Vec<DriveVm>, FilesError> {
        let mut drives = self.drives()?;
        drives.retain(|drive| !is_for_logs(&drive.name));
        Ok(drives)
    }

    /// The drives a name is looked for among ([`Files::without_logs`]).
    pub(crate) fn named_drives(&self) -> Result<Vec<DriveVm>, FilesError> {
        if self.logs_hidden {
            self.person_drives()
        } else {
            self.drives()
        }
    }

    /// The entry `id`, whatever its lifecycle.
    pub fn entry(&self, id: &str) -> Result<Option<Entry>, FilesError> {
        query_entry(&self.source, id)
    }

    /// Batch-read entries by id in chunks of 500, whatever their lifecycle.
    pub(crate) fn entries_by_ids(
        &self,
        ids: &[&str],
    ) -> Result<HashMap<String, Entry>, FilesError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        const CHUNK_SIZE: usize = 500;
        let mut found = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(CHUNK_SIZE) {
            let (sql, params): (String, Vec<Value>) = if chunk.len() == 1 {
                (
                    "SELECT * FROM files_entries WHERE id = ?".to_owned(),
                    vec![json!(chunk[0])],
                )
            } else {
                let placeholders = vec!["?"; chunk.len()].join(", ");
                (
                    format!("SELECT * FROM files_entries WHERE id IN ({placeholders})"),
                    chunk.iter().map(|id| json!(*id)).collect(),
                )
            };
            for row in self.source.replica.query(&sql, &params)? {
                let entry = entry_of(&row)?;
                found.insert(entry.id.clone(), entry);
            }
        }
        Ok(found)
    }

    /// The live entries of folder `parent_id`, its own row excluded (a
    /// root's `parent_id` is itself), ordered by fold, then id.
    pub(crate) fn children(&self, parent_id: &str) -> Result<Vec<Entry>, FilesError> {
        self.source
            .replica
            .query(
                "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
                 AND lifecycle = 'live' ORDER BY name_fold, id",
                &[json!(parent_id)],
            )?
            .iter()
            .map(entry_of)
            .collect()
    }

    /// Batch-load live children for every non-dot folder reachable below
    /// `root_ids` (up to [`MAX_DEPTH`]) in a single recursive CTE query,
    /// grouped by `parent_id` in `(name_fold, id)` order. Replaces N+1
    /// `children()` round-trips when scanning recording folders.
    pub(crate) fn recording_subtree_children(
        &self,
        root_ids: &[String],
    ) -> Result<HashMap<String, Vec<Entry>>, FilesError> {
        if root_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = if let [single] = root_ids {
            let sql = format!(
                "WITH RECURSIVE sub (id, depth) AS ( \
                   SELECT f.id, 1 FROM files_entries f \
                   WHERE f.parent_id = ?1 AND f.lifecycle = 'live' \
                     AND f.id <> f.parent_id AND f.kind = 'dir' \
                     AND substr(f.name, 1, 1) <> '.' \
                   UNION ALL \
                   SELECT f.id, s.depth + 1 \
                   FROM sub s \
                   CROSS JOIN files_entries f \
                     ON f.parent_id = s.id AND f.lifecycle = 'live' \
                    AND f.id <> f.parent_id AND f.kind = 'dir' \
                    AND substr(f.name, 1, 1) <> '.' \
                   WHERE s.depth < {MAX_DEPTH} \
                 ), \
                 parents (id) AS ( \
                   SELECT ?1 \
                   UNION \
                   SELECT id FROM sub \
                 ) \
                 SELECT f.* \
                 FROM parents p \
                 CROSS JOIN files_entries f \
                   ON f.parent_id = p.id AND f.lifecycle = 'live' AND f.id <> f.parent_id \
                 ORDER BY f.parent_id, f.name_fold, f.id"
            );
            self.source.replica.query(&sql, &[json!(single)])?
        } else {
            let sql = format!(
                "WITH RECURSIVE sub (id, depth) AS ( \
                   SELECT value, 0 FROM json_each(?1) \
                   UNION ALL \
                   SELECT f.id, s.depth + 1 \
                   FROM sub s \
                   CROSS JOIN files_entries f \
                     ON f.parent_id = s.id AND f.lifecycle = 'live' \
                    AND f.id <> f.parent_id AND f.kind = 'dir' \
                    AND substr(f.name, 1, 1) <> '.' \
                   WHERE s.depth < {MAX_DEPTH} \
                 ) \
                 SELECT f.* \
                 FROM (SELECT DISTINCT id FROM sub) p \
                 CROSS JOIN files_entries f \
                   ON f.parent_id = p.id AND f.lifecycle = 'live' AND f.id <> f.parent_id \
                 ORDER BY f.parent_id, f.name_fold, f.id"
            );
            let ids_json = json!(root_ids).to_string();
            self.source.replica.query(&sql, &[json!(ids_json)])?
        };
        let mut by_parent: HashMap<String, Vec<Entry>> = HashMap::new();
        for row in &rows {
            let entry = entry_of(row)?;
            by_parent
                .entry(entry.parent_id.clone())
                .or_default()
                .push(entry);
        }
        Ok(by_parent)
    }

    /// Up to `limit` live entries of folder `parent_id` after keyset cursor
    /// `(name_fold, id)`, ordered by `name_fold, id`.
    pub(crate) fn children_page(
        &self,
        parent_id: &str,
        after: Option<(&str, &str)>,
        limit: usize,
    ) -> Result<Vec<Entry>, FilesError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = match after {
            None => self.source.replica.query(
                "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
                 AND lifecycle = 'live' ORDER BY name_fold, id LIMIT ?",
                &[json!(parent_id), json!(limit)],
            )?,
            Some((fold, id)) => self.source.replica.query(
                "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
                 AND lifecycle = 'live' AND (name_fold, id) > (?, ?) \
                 ORDER BY name_fold, id LIMIT ?",
                &[json!(parent_id), json!(fold), json!(id), json!(limit)],
            )?,
        };
        rows.iter().map(entry_of).collect()
    }

    /// Total number of live entries directly inside folder `parent_id`.
    pub(crate) fn children_count(&self, parent_id: &str) -> Result<u32, FilesError> {
        let rows = self.source.replica.query(
            "SELECT COUNT(*) AS count FROM files_entries WHERE parent_id = ? \
             AND id <> parent_id AND lifecycle = 'live'",
            &[json!(parent_id)],
        )?;
        let count = rows
            .first()
            .and_then(|row| row.get("count"))
            .and_then(Value::as_u64)
            .ok_or_else(|| FilesError::Row("missing children count".to_owned()))?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// The live files of the domain, of every drive, that `named` names, by id.
    /// It looks at every entry's row: once a pass, not once a file.
    pub(crate) fn live_files(&self, named: Named<'_>) -> Result<Vec<Entry>, FilesError> {
        let (condition, name) = match named {
            Named::Exactly(name) => ("name = ?", name),
            Named::Holding(part) => ("instr(name, ?) > 0", part),
        };
        self.source
            .replica
            .query(
                &format!(
                    "SELECT * FROM files_entries WHERE {condition} AND kind = 'file' \
                     AND lifecycle = 'live' ORDER BY id"
                ),
                &[json!(name)],
            )?
            .iter()
            .map(entry_of)
            .collect()
    }

    /// Every entry of folder `parent_id`, whatever its lifecycle, its own row
    /// excluded, ordered by fold, then id.
    pub(crate) fn rows_under(&self, parent_id: &str) -> Result<Vec<Entry>, FilesError> {
        self.source
            .replica
            .query(
                "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
                 ORDER BY name_fold, id",
                &[json!(parent_id)],
            )?
            .iter()
            .map(entry_of)
            .collect()
    }

    /// The live child of `parent_id` whose stored fold is `fold`.
    pub(crate) fn child_by_fold(
        &self,
        parent_id: &str,
        fold: &str,
    ) -> Result<Option<Entry>, FilesError> {
        query_child_by_fold(&self.source, parent_id, fold)
    }

    /// Every child of `parent_id` whose stored fold is `fold`, whatever its
    /// lifecycle.
    pub(crate) fn children_by_fold_ever(
        &self,
        parent_id: &str,
        fold: &str,
    ) -> Result<Vec<Entry>, FilesError> {
        self.source
            .replica
            .query(
                "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
                 AND name_fold = ? ORDER BY id",
                &[json!(parent_id), json!(fold)],
            )?
            .iter()
            .map(entry_of)
            .collect()
    }

    /// The drive named `drive` (exactly, or under the fold).
    pub(crate) fn drive(&self, drive: &str) -> Result<DriveVm, FilesError> {
        let drives = self.named_drives()?;
        let fold = keeper_paths::names::name_fold(drive);
        drives
            .iter()
            .find(|candidate| candidate.name == drive)
            .or_else(|| {
                drives
                    .iter()
                    .find(|candidate| keeper_paths::names::name_fold(&candidate.name) == fold)
            })
            .cloned()
            .ok_or_else(|| FilesError::NotFound(format!("drive {drive}")))
    }

    /// Whether this credential lacks the synced file list for `drive`: either the
    /// server explicitly revoked its `files_drive` unit, or `files_entries` has
    /// no grant for `drive` and the unit is not pending its first pull.
    pub(crate) fn drive_missing_file_list(&self, drive: &str) -> Result<bool, FilesError> {
        let base = keeper_ports::WindowBase::along(crate::DRIVE_VARIABLE);
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        let revoked = self.source.replica.revoked_units(&base)?;
        if revoked.iter().any(|unit| unit == &key) {
            return Ok(true);
        }
        let granted = self
            .source
            .replica
            .granted("files_entries", crate::DRIVE_VARIABLE)?;
        if granted.iter().any(|unit| unit == &key) {
            return Ok(false);
        }
        let state = self.source.replica.window_state(&base)?;
        Ok(!state.pending.iter().any(|unit| unit == &key))
    }

    /// Whether the list of `drive`'s files is whole here, still arriving, or unavailable.
    pub(crate) fn file_list_state(&self, drive: &str) -> Result<FileListState, FilesError> {
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        if !self.awaits_file_list_key(&key)? {
            return Ok(FileListState::Whole);
        }
        let base = keeper_ports::WindowBase::along(crate::DRIVE_VARIABLE);
        if self
            .source
            .replica
            .revoked_units(&base)?
            .iter()
            .any(|unit| unit == &key)
        {
            return Ok(FileListState::Unavailable);
        }
        let unit = keeper_ports::Unit::of(crate::DRIVE_VARIABLE, &key);
        if self.source.replica.awaited(&unit)? {
            return Ok(FileListState::Arriving);
        }
        Ok(FileListState::Unavailable)
    }

    /// Whether the list of `drive`'s files is not whole here: the server took it away, or it is on its
    /// way, for the first time or again, and comes in parts. What it does not name says nothing then: no
    /// file on the disk is new, changed or gone by it.
    pub(crate) fn awaits_file_list(&self, drive: &str) -> Result<bool, FilesError> {
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        self.awaits_file_list_key(&key)
    }

    /// [`Self::awaits_file_list`] for a drive's scope key (`<domain>/<drive>`).
    pub(crate) fn awaits_file_list_key(&self, key: &str) -> Result<bool, FilesError> {
        let granted = self
            .source
            .replica
            .granted("files_entries", crate::DRIVE_VARIABLE)?;
        Ok(!granted.iter().any(|unit| unit == key))
    }

    /// Whether the domain's graph nodes (`kg_nodes`) are not whole here.
    pub(crate) fn awaits_graph_nodes(&self) -> Result<bool, FilesError> {
        let granted = self
            .source
            .replica
            .granted("kg_nodes", crate::graph::GRAPH_VARIABLE)?;
        Ok(!granted.iter().any(|unit| unit == &self.at.domain))
    }

    /// Standard error when an operation requires a drive's whole file list and it is not here.
    pub(crate) fn no_file_list(&self, drive: &str) -> FilesError {
        if matches!(self.file_list_state(drive), Ok(FileListState::Unavailable)) {
            FilesError::NoFileList(format!(
                "this credential no longer receives the file list for drive {drive}; \
                 connect to keeper's local socket (without --state) or use a device \
                 credential that syncs the drive"
            ))
        } else {
            FilesError::NoFileList(format!(
                "the file list for drive {drive} is not whole here yet; try again once it arrives"
            ))
        }
    }

    /// [`Self::no_file_list`] for a drive's scope key (`<domain>/<drive>`).
    pub(crate) fn no_file_list_key(&self, key: &str) -> FilesError {
        let prefix = format!("{}/", self.at.domain);
        let drive = key.strip_prefix(&prefix).unwrap_or(key);
        self.no_file_list(drive)
    }

    /// Whether any user drive named in `files_head` lacks its synced file list
    /// (its root entry is absent from `files_entries` and its `files_drive` unit
    /// is revoked or ungranted and not pending).
    pub(crate) fn any_drive_missing_file_list(&self) -> Result<bool, FilesError> {
        let drives = self.named_drives()?;
        for drive in &drives {
            let key = keeper_files_api::ids::drive_key(&self.at.domain, &drive.name);
            if is_reserved_drive_key(&key) {
                continue;
            }
            let root_here = self
                .entry(&drive.root_id)?
                .is_some_and(|root| root.lifecycle == Lifecycle::Live);
            if !root_here && self.drive_missing_file_list(&drive.name)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The live entry a typed path names in `drive`: each segment is
    /// matched under the fold, so `notes/Plan.MD` finds `Notes/plan.md`. A
    /// path `keeper-paths` refuses is refused before anything is read.
    pub fn resolve_path(&self, drive: &str, path: &str) -> Result<Entry, FilesError> {
        let segments = keeper_paths::plain_segments(path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
        let names = segments
            .iter()
            .map(|segment| {
                segment
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| FilesError::PathRefused(path.to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let drive = self.drive(drive)?;
        let mut current = match self
            .entry(&drive.root_id)?
            .filter(|root| root.lifecycle == Lifecycle::Live)
        {
            Some(root) => root,
            None if self.drive_missing_file_list(&drive.name)? => {
                return Err(FilesError::NoFileList(format!(
                    "this credential no longer receives the file list for drive {}; \
                     connect to keeper's local socket (without --state) or use a device \
                     credential that syncs the drive",
                    drive.name
                )));
            }
            None => return Err(FilesError::NotFound(format!("drive {}", drive.name))),
        };
        for name in names {
            if current.kind != Kind::Dir {
                return Err(FilesError::NotFound(path.to_owned()));
            }
            current = self
                .child_by_fold(&current.id, &keeper_paths::names::name_fold(&name))?
                .ok_or_else(|| FilesError::NotFound(path.to_owned()))?;
        }
        Ok(current)
    }

    /// Whether whoever opened this may know of `entry` ([`Files::without_logs`]).
    /// Every way from an id to a file asks here, one that was removed too.
    pub(crate) fn shows(&self, entry: &Entry) -> bool {
        !self.logs_hidden || !is_reserved_drive_key(&entry.drive_key)
    }

    /// The live entry `target` names.
    pub fn resolve(&self, target: &Target) -> Result<Entry, FilesError> {
        match target {
            Target::Path { drive, path } => self.resolve_path(drive, path),
            Target::Entry(id) => match self
                .entry(id)?
                .filter(|entry| entry.lifecycle == Lifecycle::Live)
                .filter(|entry| self.shows(entry))
            {
                Some(entry) => Ok(entry),
                None if self.any_drive_missing_file_list()? => Err(FilesError::NoFileList(
                    "this credential no longer receives the file list from the server; \
                     connect to keeper's local socket (without --state) or use a device \
                     credential that syncs the drive"
                        .to_owned(),
                )),
                None => Err(FilesError::NotFound(format!("entry {id}"))),
            },
        }
    }

    /// The drive name and drive-relative path of `entry`, derived by
    /// walking `parent_id` to its drive's root and joining the names
    /// through `keeper-paths`.
    pub fn path_of(&self, entry: &Entry) -> Result<(String, String), FilesError> {
        self.path_through(entry, &mut Folders::default())
    }

    /// [`Files::path_of`] for one of many entries: `known` has where each folder
    /// on the way lies, read once for all of them.
    pub(crate) fn path_through(
        &self,
        entry: &Entry,
        known: &mut Folders,
    ) -> Result<(String, String), FilesError> {
        path_through_in(&self.source, entry, known)
    }

    /// `entry` as a listing shows it.
    pub fn listed(&self, entry: &Entry) -> Result<Listed, FilesError> {
        let (drive, path) = self.path_of(entry)?;
        Ok(self.listed_at(entry, drive, path))
    }

    pub(crate) fn listed_at(&self, entry: &Entry, drive: String, path: String) -> Listed {
        Listed {
            entry: EntryVm {
                at: self.at.clone(),
                drive,
                id: entry.id.clone(),
                parent_id: entry.parent_id.clone(),
                name: entry.name.clone(),
                kind: entry.kind,
                content_id: entry.content_id.clone(),
                size: entry.size,
                media_type: entry.media_type.clone(),
                mtime_ms: entry.mtime_ms,
                mode: entry.mode,
                revision: entry.revision.clone(),
            },
            path,
            local: LocalState::VIRTUAL,
            node: None,
            tags: Vec::new(),
            facts: None,
            outside: None,
            outside_of: None,
            behind: None,
        }
    }

    /// Like [`Files::path_of`], also returning the drive's root [`Entry`]
    /// reached at the top of the walk so listing does not re-query `files_head`
    /// and the root entry.
    fn path_and_root(&self, entry: &Entry) -> Result<(String, String, Entry), FilesError> {
        let too_deep = || {
            let id = &entry.id;
            FilesError::Row(format!("entry {id} is deeper than {MAX_DEPTH}"))
        };
        let mut below: Vec<Entry> = Vec::new();
        let mut current = entry.clone();
        let root = loop {
            if current.is_root() {
                break current;
            }
            if below.len() == MAX_DEPTH {
                return Err(too_deep());
            }
            let parent_id = current.parent_id.clone();
            below.push(current);
            current = self
                .entry(&parent_id)?
                .ok_or_else(|| FilesError::Row(format!("entry {} has no root", entry.id)))?;
        };
        let mut path = PathBuf::new();
        for step in below.into_iter().rev() {
            path = keeper_paths::lexical_join(&path, &step.name)
                .map_err(|refusal| FilesError::Row(format!("{refusal:?}")))?;
        }
        let path = path
            .to_str()
            .ok_or_else(|| FilesError::Row(format!("entry {}", entry.id)))?
            .to_owned();
        Ok((root.name.clone(), path, root))
    }

    /// The folder `target` names and its live entries, from the replica
    /// and this device's store alone: offline as online, no file read and
    /// no request. The folder's path is derived once; each entry's is the
    /// folder's joined with its name through `keeper-paths`. Each entry
    /// carries its state here, its graph node and tags (119.1) and its
    /// facts (122.6).
    pub fn list(&self, target: &Target) -> Result<Listing, FilesError> {
        self.list_inner(target, None, None).map(|page| page.listing)
    }

    /// Like [`Files::list`], returning at most `limit` entries after keyset
    /// cursor `after = Some((name_fold, id))`. When `limit` is `None`, every
    /// live entry (after `after`, if given) is returned with `next = None`.
    pub fn list_page(
        &self,
        target: &Target,
        after: Option<(&str, &str)>,
        limit: Option<usize>,
    ) -> Result<ListingPage, FilesError> {
        self.list_inner(target, after, limit)
    }

    fn list_inner(
        &self,
        target: &Target,
        after: Option<(&str, &str)>,
        limit: Option<usize>,
    ) -> Result<ListingPage, FilesError> {
        let folder = self.resolve(target)?;
        if folder.kind != Kind::Dir {
            return Err(FilesError::NotAFolder(folder.id));
        }
        let (drive, folder_path, root) = self.path_and_root(&folder)?;
        let base = PathBuf::from(&folder_path);
        let drive_pins = self.drive_pins(&drive)?;
        let folder_pin = self.pinned_by_one_of(&drive_pins, &folder, &folder_path)?;
        let ttl = self.ttl(&drive)?;

        let (children, has_more) = match limit {
            Some(page_limit) => {
                let page_limit = page_limit.max(1);
                let mut rows =
                    self.children_page(&folder.id, after, page_limit.saturating_add(1))?;
                let more = rows.len() > page_limit;
                rows.truncate(page_limit);
                (rows, more)
            }
            None => match after {
                Some(_) => (self.children_page(&folder.id, after, usize::MAX)?, false),
                None => (self.children(&folder.id)?, false),
            },
        };
        let next = if has_more {
            children
                .last()
                .map(|last| encode_cursor(&last.name_fold, &last.id))
        } else {
            None
        };
        let total = if has_more || after.is_some() {
            Some(self.children_count(&folder.id)?)
        } else {
            None
        };

        let mut ids: Vec<&str> = children.iter().map(|entry| entry.id.as_str()).collect();
        ids.push(&folder.id);
        let mut notes = self.annotations(&ids)?;
        let paths = children
            .iter()
            .map(|entry| {
                keeper_paths::lexical_join(&base, &entry.name)
                    .ok()
                    .and_then(|joined| joined.to_str().map(str::to_owned))
                    .ok_or_else(|| FilesError::Row(format!("entry {}", entry.id)))
            })
            .collect::<Result<Vec<_>, FilesError>>()?;
        let untrusted = self.untrusted(&root);
        let pairs: Vec<(&Entry, &str)> = children
            .iter()
            .zip(&paths)
            .map(|(entry, path)| (entry, path.as_str()))
            .collect();
        let mut facts = self.facts_of(&pairs, &untrusted)?;

        let besides = self.besides(&folder.id, &children, has_more || after.is_some())?;
        let mut outside_by_of: HashMap<&str, &str> = HashMap::with_capacity(besides.len());
        let mut outside_of_by_text: HashMap<&str, &str> = HashMap::with_capacity(besides.len());
        for one in &besides {
            outside_by_of.insert(one.of.as_str(), one.text.as_str());
            outside_of_by_text.insert(one.text.as_str(), one.of.as_str());
        }

        let file_ids: Vec<&str> = children
            .iter()
            .filter(|entry| entry.kind == Kind::File)
            .map(|entry| entry.id.as_str())
            .collect();
        let mat_rows = self.local.rows_by_ids(&file_ids)?;
        let mut materialized_complete: Option<HashSet<String>> = None;

        let entries = children
            .iter()
            .zip(paths)
            .map(|(entry, path)| {
                let pinned = if drive_pins.entries.contains(&entry.id) {
                    PinSource::Entry
                } else if folder_pin.is_pinned() && folder_pin != PinSource::Rule {
                    PinSource::Folder
                } else {
                    drive_pins.rules.source_of(&path, entry.size)
                };
                let mut listed = self.listed_at(entry, drive.clone(), path);
                let here = mat_rows.get(&entry.id);
                listed.local = self.local_state_of_listed(
                    &drive,
                    entry,
                    pinned,
                    here,
                    ttl,
                    &mut materialized_complete,
                )?;
                listed.behind = here
                    .filter(|row| {
                        row.fetch_tmp.is_none()
                            && Some(row.content_id.as_str()) != entry.content_id.as_deref()
                    })
                    .map(|row| row.revision.clone());
                if let Some(note) = notes.remove(&entry.id) {
                    listed.node = note.node;
                    listed.tags = note.tags;
                }
                listed.facts = facts.remove(&entry.id);
                if let Some(&text) = outside_by_of.get(entry.id.as_str()) {
                    listed.outside = Some(text.to_owned());
                }
                if let Some(&of) = outside_of_by_text.get(entry.id.as_str()) {
                    listed.outside_of = Some(of.to_owned());
                }
                Ok(listed)
            })
            .collect::<Result<Vec<_>, FilesError>>()?;
        let mut folder_listed = self.listed_at(&folder, drive.clone(), folder_path);
        folder_listed.local = if !has_more
            && after.is_none()
            && folder_pin.is_pinned()
            && folder_pin != PinSource::Rule
        {
            LocalState {
                state: FileState::Virtual,
                pinned: folder_pin,
                release_at_ms: None,
                arriving: entries.iter().any(|entry| entry.local.arriving),
            }
        } else {
            self.local_state_of_listed(
                &drive,
                &folder,
                folder_pin,
                None,
                ttl,
                &mut materialized_complete,
            )?
        };
        let mut collection = None;
        if let Some(note) = notes.remove(&folder.id) {
            collection = note
                .node
                .as_ref()
                .filter(|node| node.kind == "Collection")
                .map(|node| node.title.clone());
            folder_listed.node = note.node;
            folder_listed.tags = note.tags;
        }
        Ok(ListingPage {
            listing: Listing {
                at: self.at.clone(),
                folder: folder_listed,
                entries,
                collection,
            },
            next,
            total,
        })
    }
}
