//! Where a connection's files lie in its drive, from the rows this device holds:
//! whether the folder it follows into is there, and where a file that a run
//! names is now.

use std::cell::RefCell;
use std::collections::BTreeMap;

use keeper_files_api::RESERVED_DRIVE;
use keeper_paths::names::name_fold;
use keeper_ports::outside::{beside, folders, Among, Beside};
use keeper_ports::Source;
use keeper_settings_api::connections::{both_ways, drive_of};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use ts_rs::TS;

/// A drive is no deeper than this.
const DEEPEST: usize = 256;

/// A file of the drive, where it lies now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionFileVm {
    pub drive: String,
    /// The folder it is in, by its path in the drive.
    pub folder: String,
    pub name: String,
    pub entry_id: String,
    /// Its node on the map, where it has one there.
    pub node: Option<String>,
}

#[derive(Clone)]
struct Entry {
    parent: String,
    name: String,
    drive_key: String,
    revision: String,
    live: bool,
}

/// The text from outside that stands beside a file until a person chooses one of
/// the two (D-95).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionOutsideVm {
    pub entry_id: String,
    /// What its text is compared and read by.
    pub revision: String,
}

/// The files of a domain as far as they are here. A row it was asked for once
/// is not read again.
pub(super) struct Places<'a> {
    source: &'a Source,
    seen: RefCell<BTreeMap<String, Option<Entry>>>,
    folders: RefCell<BTreeMap<String, bool>>,
    /// The texts from outside right in each folder that was asked about.
    besides: RefCell<BTreeMap<String, Vec<Beside>>>,
}

impl<'a> Places<'a> {
    pub(super) fn of(source: &'a Source) -> Self {
        Self {
            source,
            seen: RefCell::default(),
            folders: RefCell::default(),
            besides: RefCell::default(),
        }
    }

    /// Whether the drive has no folder at `path`, by the rules of a drive's
    /// names. `false` too while its rows are not all here: that says nothing.
    pub(super) fn is_missing(&self, path: &str) -> bool {
        if let Some(missing) = self.folders.borrow().get(path) {
            return *missing;
        }
        let missing = self.look(path) == Some(false);
        self.folders.borrow_mut().insert(path.to_owned(), missing);
        missing
    }

    /// The root of the drive that connections write into.
    fn root(&self) -> Option<Map<String, Value>> {
        let roots = self.rows(
            "SELECT id, parent_id, name, kind, drive_key, lifecycle FROM files_entries \
             WHERE id = parent_id",
            &[],
        );
        let drives: Vec<(&str, &Map<String, Value>)> = roots
            .iter()
            .filter(|row| text(row, "id") == text(row, "parent_id") && is_live(row))
            .map(|row| (text(row, "name"), row))
            .filter(|(name, _)| *name != RESERVED_DRIVE)
            .collect();
        let names: Vec<&str> = drives.iter().map(|(name, _)| *name).collect();
        let drive = drive_of(&names)?;
        let (_, root) = drives.iter().find(|(name, _)| *name == drive)?;
        Some((*root).clone())
    }

    /// Whether `file` lies in the drive that connections write into.
    pub(super) fn is_followed(&self, file: &ConnectionFileVm) -> bool {
        self.root()
            .is_some_and(|root| text(&root, "name") == file.drive)
    }

    fn look(&self, path: &str) -> Option<bool> {
        let root = &self.root()?;
        let key = text(root, "drive_key");
        let granted = self.source.replica.granted("files_entries", "files_drive");
        if !granted.is_ok_and(|granted| granted.iter().any(|unit| unit == key)) {
            return None;
        }
        let mut at = text(root, "id").to_owned();
        for name in path.split('/') {
            let below = self.rows(
                "SELECT id, parent_id, name, kind, drive_key, lifecycle FROM files_entries \
                 WHERE parent_id = ?1 AND kind = 'dir'",
                &[json!(at)],
            );
            let found = below.iter().find(|row| {
                text(row, "parent_id") == at
                    && text(row, "id") != at
                    && text(row, "kind") == "dir"
                    && is_live(row)
                    && name_fold(text(row, "name")) == name_fold(name)
            });
            match found {
                Some(row) => at = text(row, "id").to_owned(),
                None => return Some(false),
            }
        }
        Some(true)
    }

    /// Where the live file `id` is now; `None` when this device has it not.
    pub(super) fn file(&self, id: &str) -> Option<ConnectionFileVm> {
        let file = self.entry(id).filter(|entry| entry.live)?;
        let (_, drive) = file.drive_key.split_once('/')?;
        let mut names = Vec::new();
        let mut at = file.parent.clone();
        for _ in 0..DEEPEST {
            let folder = self.entry(&at)?;
            // A drive's root is its own parent, and its name is the drive's.
            if folder.parent == at {
                names.reverse();
                return Some(ConnectionFileVm {
                    drive: drive.to_owned(),
                    folder: names.join("/"),
                    name: file.name,
                    entry_id: id.to_owned(),
                    node: self.node(id),
                });
            }
            names.push(folder.name);
            at = folder.parent;
        }
        None
    }

    /// The revision the live file `id` has now.
    pub(super) fn revision(&self, id: &str) -> Option<String> {
        let file = self.entry(id).filter(|entry| entry.live)?;
        Some(file.revision)
    }

    /// The text from outside beside the live file `id`.
    pub(super) fn outside(&self, id: &str) -> Option<ConnectionOutsideVm> {
        let folder = self.entry(id).filter(|entry| entry.live)?.parent;
        let known = self.besides.borrow().contains_key(&folder);
        if !known {
            let (domain, at) = (&self.source.database, [folder.clone()]);
            let replica = self.source.replica.as_ref();
            let found = folders(replica, both_ways)
                .and_then(|kept| beside(replica, domain, &kept, Among::Folders(&at)));
            let found = found.unwrap_or_else(|error| {
                tracing::debug!(%domain, %error, "connections: a folder was not read");
                Vec::new()
            });
            self.besides.borrow_mut().insert(folder.clone(), found);
        }
        let besides = self.besides.borrow();
        let text = &besides.get(&folder)?.iter().find(|one| one.of == id)?.text;
        Some(ConnectionOutsideVm {
            revision: self.revision(text)?,
            entry_id: text.clone(),
        })
    }

    fn entry(&self, id: &str) -> Option<Entry> {
        if let Some(known) = self.seen.borrow().get(id) {
            return known.clone();
        }
        let rows = self.rows(
            "SELECT id, parent_id, name, drive_key, revision, lifecycle FROM files_entries \
             WHERE id = ?1",
            &[json!(id)],
        );
        let entry = rows
            .iter()
            .find(|row| text(row, "id") == id)
            .map(|row| Entry {
                parent: text(row, "parent_id").to_owned(),
                name: text(row, "name").to_owned(),
                drive_key: text(row, "drive_key").to_owned(),
                revision: text(row, "revision").to_owned(),
                live: is_live(row),
            });
        self.seen.borrow_mut().insert(id.to_owned(), entry.clone());
        entry
    }

    /// The node of the map that is the file `id`; an archived one is not on it.
    fn node(&self, id: &str) -> Option<String> {
        let refs = self.rows(
            "SELECT entry_id, node_id FROM kg_file_refs WHERE entry_id = ?1",
            &[json!(id)],
        );
        let node = refs.iter().find(|row| text(row, "entry_id") == id)?;
        let node = text(node, "node_id");
        let nodes = self.rows(
            "SELECT id, lifecycle FROM kg_nodes WHERE id = ?1",
            &[json!(node)],
        );
        nodes
            .iter()
            .any(|row| text(row, "id") == node && text(row, "lifecycle") == "active")
            .then(|| node.to_owned())
    }

    /// Rows of the replica; none where it does not read: nothing is claimed then.
    fn rows(&self, sql: &str, params: &[Value]) -> Vec<Map<String, Value>> {
        self.source
            .replica
            .query(sql, params)
            .unwrap_or_else(|error| {
                let domain = &self.source.database;
                tracing::debug!(%domain, %error, "connections: a drive's rows were not read");
                Vec::new()
            })
    }
}

fn is_live(row: &Map<String, Value>) -> bool {
    text(row, "lifecycle") == "live"
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}
