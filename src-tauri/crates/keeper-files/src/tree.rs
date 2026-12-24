//! The tree, read from the replica's rows alone: drives from `files_head`,
//! a folder's entries by `parent_id`, an entry's path derived by walking
//! `parent_id` to its drive's root, a typed path resolved segment by
//! segment under the stored fold. Nothing here makes a request.

use std::collections::HashMap;
use std::path::PathBuf;

use keeper_files_api::facts::EntryFacts;
use keeper_files_api::local::{LocalState, PinSource};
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

impl Files {
    /// The domain's drives, from `files_head.drives`, sorted by name.
    pub fn drives(&self) -> Result<Vec<DriveVm>, FilesError> {
        let rows = self.source.replica.query(
            "SELECT drives FROM files_head WHERE id = ?",
            &[json!(self.at.domain)],
        )?;
        let Some(row) = rows.first() else {
            return Ok(Vec::new());
        };
        let drives = match json_column(row.get("drives"))? {
            Value::Null => Vec::new(),
            value => Vec::<Drive>::deserialize(value)
                .map_err(|error| FilesError::Row(error.to_string()))?,
        };
        let mut drives: Vec<DriveVm> = drives
            .into_iter()
            .map(|drive| DriveVm {
                at: self.at.clone(),
                name: drive.name,
                root_id: drive.root_id,
            })
            .collect();
        drives.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(drives)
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
        let rows = self
            .source
            .replica
            .query("SELECT * FROM files_entries WHERE id = ?", &[json!(id)])?;
        rows.first().map(entry_of).transpose()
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
        let rows = self.source.replica.query(
            "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
             AND lifecycle = 'live' AND name_fold = ? ORDER BY id",
            &[json!(parent_id), json!(fold)],
        )?;
        rows.first().map(entry_of).transpose()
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
        let mut current = self
            .entry(&drive.root_id)?
            .filter(|root| root.lifecycle == Lifecycle::Live)
            .ok_or_else(|| FilesError::NotFound(format!("drive {}", drive.name)))?;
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
            Target::Entry(id) => self
                .entry(id)?
                .filter(|entry| entry.lifecycle == Lifecycle::Live)
                .filter(|entry| self.shows(entry))
                .ok_or_else(|| FilesError::NotFound(format!("entry {id}"))),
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
            let parent_id = current.parent_id.clone();
            below.push(current);
            current = self
                .entry(&parent_id)?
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
        }
    }

    /// The folder `target` names and its live entries, from the replica
    /// and this device's store alone: offline as online, no file read and
    /// no request. The folder's path is derived once; each entry's is the
    /// folder's joined with its name through `keeper-paths`. Each entry
    /// carries its state here, its graph node and tags (119.1) and its
    /// facts (122.6).
    pub fn list(&self, target: &Target) -> Result<Listing, FilesError> {
        let folder = self.resolve(target)?;
        if folder.kind != Kind::Dir {
            return Err(FilesError::NotAFolder(folder.id));
        }
        let (drive, folder_path) = self.path_of(&folder)?;
        let base = PathBuf::from(&folder_path);
        let folder_pin = self.pinned_by(&drive, &folder, &folder_path)?;
        let pins = self.local.pins(&drive)?;
        let children = self.children(&folder.id)?;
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
        let root = self.entry(&self.drive(&drive)?.root_id)?;
        let untrusted = root
            .as_ref()
            .map_or_else(crate::facts::Untrusted::defaults, |root| {
                self.untrusted(root)
            });
        let pairs: Vec<(&Entry, &str)> = children
            .iter()
            .zip(&paths)
            .map(|(entry, path)| (entry, path.as_str()))
            .collect();
        let mut facts = self.facts_of(&pairs, &untrusted)?;
        let besides = self.besides(&folder.id, &children)?;
        let entries = children
            .iter()
            .zip(paths)
            .map(|(entry, path)| {
                let pinned = if pins.contains(&entry.id) {
                    PinSource::Entry
                } else if folder_pin.is_pinned() && folder_pin != PinSource::Rule {
                    PinSource::Folder
                } else {
                    self.rule_pin_of(&drive, &path, entry.size)?
                };
                let mut listed = self.listed_at(entry, drive.clone(), path);
                listed.local = self.local_state_of(&drive, entry, pinned)?;
                if let Some(note) = notes.remove(&entry.id) {
                    listed.node = note.node;
                    listed.tags = note.tags;
                }
                listed.facts = facts.remove(&entry.id);
                for one in &besides {
                    if one.of == entry.id {
                        listed.outside = Some(one.text.clone());
                    } else if one.text == entry.id {
                        listed.outside_of = Some(one.of.clone());
                    }
                }
                Ok(listed)
            })
            .collect::<Result<Vec<_>, FilesError>>()?;
        let mut folder_listed = self.listed_at(&folder, drive.clone(), folder_path);
        folder_listed.local = self.local_state_of(&drive, &folder, folder_pin)?;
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
        Ok(Listing {
            at: self.at.clone(),
            folder: folder_listed,
            entries,
            collection,
        })
    }
}
