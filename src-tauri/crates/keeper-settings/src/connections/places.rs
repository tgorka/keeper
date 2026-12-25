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
    /// The drive root that connections write into, resolved at most once.
    root: RefCell<Option<Option<Map<String, Value>>>>,
}

impl<'a> Places<'a> {
    pub(super) fn of(source: &'a Source) -> Self {
        Self {
            source,
            seen: RefCell::default(),
            folders: RefCell::default(),
            besides: RefCell::default(),
            root: RefCell::default(),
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

    /// The root of the drive that connections write into, cached for this
    /// pass. Prefers `files_head` primary-key lookups so large replicas do not
    /// full-scan `files_entries`, falling back to `id = parent_id` when
    /// `files_head` has no row for this domain.
    fn root(&self) -> Option<Map<String, Value>> {
        if let Some(cached) = self.root.borrow().as_ref() {
            return cached.clone();
        }
        let resolved = self.resolve_root();
        *self.root.borrow_mut() = Some(resolved.clone());
        resolved
    }

    fn resolve_root(&self) -> Option<Map<String, Value>> {
        let head = self.rows(
            "SELECT id, drives FROM files_head WHERE id = ?1",
            &[json!(self.source.database)],
        );
        let domain_head = head
            .iter()
            .find(|row| text(row, "id") == self.source.database);
        let roots = if let Some(head_row) = domain_head {
            let ids: Vec<String> = head_row
                .get("drives")
                .and_then(|value| match value {
                    Value::String(raw) => serde_json::from_str::<Value>(raw).ok(),
                    other => Some(other.clone()),
                })
                .and_then(|value| value.as_array().cloned())
                .into_iter()
                .flatten()
                .filter_map(|drive| {
                    let name = drive.get("name")?.as_str()?;
                    (name != RESERVED_DRIVE)
                        .then(|| drive.get("root_id")?.as_str().map(str::to_owned))
                        .flatten()
                })
                .collect();
            if ids.is_empty() {
                Vec::new()
            } else {
                let placeholders = (1..=ids.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "SELECT id, parent_id, name, kind, drive_key, lifecycle FROM files_entries \
                     WHERE id IN ({placeholders})"
                );
                let params: Vec<Value> = ids.iter().cloned().map(Value::String).collect();
                self.rows(&sql, &params)
                    .into_iter()
                    .filter(|row| ids.iter().any(|id| id == text(row, "id")))
                    .collect()
            }
        } else {
            self.rows(
                "SELECT id, parent_id, name, kind, drive_key, lifecycle FROM files_entries \
                 WHERE id = parent_id",
                &[],
            )
        };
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_ports::Unit;
    use keeper_testkit::hub::Hub;
    use serde_json::{json, Map, Value};

    use super::{ConnectionFileVm, Places};

    fn obj(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => unreachable!("object"),
        }
    }

    fn seed_entries(hub: &Hub) {
        hub.put(
            "files_entries",
            obj(json!({
                "id": "r-main", "parent_id": "r-main", "name": "main",
                "kind": "dir", "drive_key": "own/main", "lifecycle": "live",
            })),
        );
        hub.put(
            "files_entries",
            obj(json!({
                "id": "d-code", "parent_id": "r-main", "name": "code",
                "kind": "dir", "drive_key": "own/main", "lifecycle": "live",
            })),
        );
    }

    #[test]
    fn root_uses_files_head_and_caches_without_scanning_files_entries() {
        let hub = Hub::new();
        hub.put(
            "files_head",
            obj(json!({
                "id": "own",
                "drives": json!([
                    {"name": ".keeper-logs", "root_id": "r-logs"},
                    {"name": "main", "root_id": "r-main"},
                ]).to_string(),
            })),
        );
        seed_entries(&hub);
        let (source, replica) = hub.source("own", "ana", "ana.1");
        source
            .replica
            .subscribe(Unit::of("files_drive", "own/main"))
            .expect("subscribe");
        source.replica.sync_now();
        let places = Places::of(&source);

        assert!(!places.is_missing("code"));
        assert!(places.is_missing("missing-a"));
        assert!(places.is_missing("missing-b"));
        assert!(places.is_followed(&ConnectionFileVm {
            drive: "main".to_owned(),
            folder: "code".to_owned(),
            name: "a.rs".to_owned(),
            entry_id: "f1".to_owned(),
            node: None,
        }));

        let sqls = replica.recorded_queries();
        assert_eq!(
            sqls.iter()
                .filter(|s| s.contains("WHERE id = parent_id"))
                .count(),
            0,
            "must never full-scan files_entries when files_head is present: {sqls:?}"
        );
        assert_eq!(
            sqls.iter()
                .filter(|s| s.contains("FROM files_head"))
                .count(),
            1,
            "files_head root lookup must be cached per Places: {sqls:?}"
        );
        assert_eq!(
            sqls.iter().filter(|s| s.contains("WHERE id IN")).count(),
            1,
            "primary-key root lookup must run only once: {sqls:?}"
        );
    }

    #[test]
    fn root_falls_back_when_files_head_absent_and_caches() {
        let hub = Hub::new();
        seed_entries(&hub);
        let (source, replica) = hub.source("own", "ana", "ana.1");
        source
            .replica
            .subscribe(Unit::of("files_drive", "own/main"))
            .expect("subscribe");
        source.replica.sync_now();
        let places = Places::of(&source);

        assert!(!places.is_missing("code"));
        assert!(places.is_missing("missing"));
        assert!(places.is_followed(&ConnectionFileVm {
            drive: "main".to_owned(),
            folder: "code".to_owned(),
            name: "a.rs".to_owned(),
            entry_id: "f1".to_owned(),
            node: None,
        }));

        let sqls = replica.recorded_queries();
        assert_eq!(
            sqls.iter()
                .filter(|s| s.contains("WHERE id = parent_id"))
                .count(),
            1,
            "fallback scan must be cached across multiple calls: {sqls:?}"
        );
    }

    #[test]
    fn root_with_real_sqlite_files_head_handles_empty_unsynced_and_present_roots() {
        use std::sync::Arc;

        use keeper_ports::{Replica as _, ReplicaSpec, Source};
        use keeper_replica::SyncularReplica;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("own.sqlite");
        let replica = Arc::new(
            SyncularReplica::open(ReplicaSpec {
                database: "own".to_owned(),
                path: path.clone(),
                client_id: None,
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("opens real sqlite replica"),
        );
        let source = Source {
            database: "own".to_owned(),
            replica: Arc::clone(&replica) as Arc<dyn keeper_ports::Replica>,
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        };
        let conn = rusqlite::Connection::open(&path).expect("opens sqlite");

        // 1. Empty `files_head.drives` -> `root()` returns `None` without error.
        conn.execute(
            "INSERT OR REPLACE INTO files_head \
             (id, domain, seq, event_id, digest, drives, author_actor, author_client, _syncular_version) \
             VALUES (?1, ?1, '1', 'e0', 'sha256:00', ?2, 'ana', 'ana.1', 1)",
            rusqlite::params!["own", "[]"],
        )
        .expect("empty head");
        assert!(Places::of(&source).root().is_none());

        // 2. `files_head` lists a drive whose `files_entries` root has not synced yet -> `None`.
        let drives_json = json!([
            {"name": ".keeper-logs", "root_id": "r-logs"},
            {"name": "main", "root_id": "r-main"},
        ])
        .to_string();
        conn.execute(
            "UPDATE files_head SET seq = '2', drives = ?1, _syncular_version = 2 WHERE id = 'own'",
            rusqlite::params![drives_json],
        )
        .expect("head with drives");
        assert!(Places::of(&source).root().is_none());

        // 3. Once the root entry lands, `WHERE id IN (?1)` against real SQLite resolves it.
        conn.execute(
            "INSERT INTO files_entries \
             (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, \
              media_type, mtime_ms, mode, revision, lifecycle, created_event_id, \
              updated_event_id, updated_seq, author_actor, author_client, _syncular_version) \
             VALUES ('r-main', 'own', 'own/main', 'r-main', 'main', 'main', 'dir', NULL, NULL, \
              NULL, NULL, 'normal', '1', 'live', 'e1', 'e1', '1', 'ana', 'ana.1', 1)",
            [],
        )
        .expect("root entry");
        let places = Places::of(&source);
        let root = places.root().expect("resolved root from real sqlite");
        assert_eq!(super::text(&root, "id"), "r-main");
        assert_eq!(super::text(&root, "name"), "main");
        drop(conn);
        replica.close();
        replica.join();
    }
}
