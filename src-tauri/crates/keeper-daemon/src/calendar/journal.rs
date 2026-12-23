//! The journal page of a day in a drive (D-69): the notes tagged as one, the place it
//! is written in, and the writing. The place and the template are those `Today's
//! journal` uses (`docs/notes.md`), so that both lead to one page.

use chrono::{Datelike as _, Local, NaiveDate};
use keeper_calendar::journal::{Note, Place, TAG};
use keeper_core::notes::{naming, templates};
use keeper_files::{Change, Files, FilesError, PutOutcome, Target};
use keeper_files_api::refusal::Code;
use keeper_files_api::rows::Kind;
use keeper_ports::Source;
use serde_json::{json, Map, Value};

use super::{no_graph, text_of};

/// Said of a drive in which nobody keeps notes.
pub(super) const NO_NOTES: &str = "This drive keeps no notes. Give it a notes folder in Files.";
/// Said when the page cannot be written now.
const AWAY: &str = "The server could not be reached, so the page was not made.";
const NO_TEMPLATE: &str =
    "The template of this drive's journal could not be read, so the page was not made.";
const NOT_MADE: &str = "The page could not be made.";
/// The module whose folder holds the notes of a drive shaped by modules.
const WIKI: &str = "wiki";
/// The most notes of one day that are looked at.
const MOST: u32 = 50;

fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The notes of `drive` tagged [`TAG`], or below it, that say `day` or are called after
/// it; those in no drive too. `drive_key` is `drive`'s.
pub(super) fn notes_of(
    source: &Source,
    files: &Files,
    drive_key: &str,
    day: NaiveDate,
) -> Result<Vec<Note>, String> {
    let day = day.to_string();
    let rows = source.replica.query(
        "SELECT DISTINCT n.id AS id, n.title AS title, r.entry_id AS entry, \
           CAST(json_extract(n.properties, '$.\"okf:extra\".date') AS TEXT) AS date \
         FROM kg_node_tags nt \
         JOIN kg_tags t ON t.id = nt.tag_id AND t.graph = nt.graph \
         JOIN kg_nodes n ON n.id = nt.node_id AND n.graph = nt.graph \
         LEFT JOIN kg_file_refs r ON r.node_id = n.id AND r.graph = n.graph \
         LEFT JOIN files_entries f ON f.id = r.entry_id \
         WHERE nt.graph = ?1 AND (t.text = ?2 OR t.text LIKE ?2 || '/%') \
           AND n.lifecycle = 'active' AND n.merged_into_id IS NULL \
           AND (r.entry_id IS NULL OR (f.lifecycle = 'live' AND f.drive_key = ?3)) \
           AND ?4 IN (substr(json_extract(n.properties, '$.\"okf:extra\".date'), 1, 10), \
                      substr(f.name, 1, 10), substr(n.title, 1, 10)) \
         ORDER BY n.id LIMIT ?5",
        &[
            json!(source.database),
            json!(TAG),
            json!(drive_key),
            json!(day),
            json!(MOST),
        ],
    );
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) if no_graph(&error) => Vec::new(),
        Err(error) => return Err(error.to_string()),
    };
    Ok(rows
        .iter()
        .map(|row| Note {
            node: text(row, "id"),
            title: text(row, "title").unwrap_or_default(),
            date: text(row, "date"),
            path: text(row, "entry")
                .and_then(|id| files.entry(&id).ok().flatten())
                .and_then(|entry| files.path_of(&entry).ok())
                .map(|(_, path)| path),
        })
        .collect())
}

/// The folder `drive` keeps its notes in: that of its `notes` role, else of the module
/// [`WIKI`]'s node.
fn notes_folder(source: &Source, files: &Files, drive: &str) -> Result<Option<String>, String> {
    let roles = files.roles(drive).map_err(|error| error.to_string())?;
    if let Some(folder) = roles.get(keeper_files_api::roles::NOTES) {
        return Ok((!folder.is_empty()).then(|| folder.to_owned()));
    }
    let rows = source.replica.query(
        "SELECT r.entry_id AS entry FROM kg_file_refs r \
         JOIN kg_nodes n ON n.id = r.node_id AND n.graph = r.graph \
         WHERE r.graph = ?1 AND n.kind = 'Collection' AND n.lifecycle = 'active' \
         AND n.merged_into_id IS NULL \
         AND json_extract(n.properties, '$.\"keeper:module\"') = ?2 ORDER BY r.entry_id",
        &[json!(source.database), json!(WIKI)],
    );
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) if no_graph(&error) => Vec::new(),
        Err(error) => return Err(error.to_string()),
    };
    Ok(rows
        .iter()
        .filter_map(|row| files.entry(&text(row, "entry")?).ok().flatten())
        .filter_map(|entry| files.path_of(&entry).ok())
        .find(|(of, path)| of == drive && !path.is_empty())
        .map(|(_, path)| path))
}

fn path_of(notes: &str, day: NaiveDate) -> String {
    let within = naming::journal_path(
        naming::DEFAULT_JOURNAL_TEMPLATE,
        day.year(),
        day.month(),
        day.day(),
    );
    format!("{notes}/{within}")
}

/// What stands where the page of `day` would be written in `drive`: in its rows, or in
/// its folder on this device alone, not sent yet.
pub(super) fn place_of(
    source: &Source,
    files: &Files,
    drive: &str,
    day: NaiveDate,
) -> Result<Place, String> {
    let Some(notes) = notes_folder(source, files, drive)? else {
        return Ok(Place::Closed(NO_NOTES.to_owned()));
    };
    let path = path_of(&notes, day);
    let taken = |node: Option<String>| {
        Place::Taken(Note {
            node,
            title: day.to_string(),
            date: None,
            path: Some(path.clone()),
        })
    };
    match files.resolve_path(drive, &path) {
        Ok(entry) => {
            let rows = source.replica.query(
                "SELECT node_id FROM kg_file_refs WHERE graph = ?1 AND entry_id = ?2",
                &[json!(source.database), json!(entry.id)],
            );
            let node = rows.ok().and_then(|rows| text(rows.first()?, "node_id"));
            Ok(taken(node))
        }
        Err(FilesError::NotFound(_)) => {
            let row = files.local_store().drive(drive);
            let folder = row.ok().flatten().and_then(|row| row.folder);
            let here = folder.and_then(|root| keeper_paths::lexical_join(&root, &path).ok());
            Ok(if here.is_some_and(|file| file.exists()) {
                taken(None)
            } else {
                Place::Free
            })
        }
        Err(error) => Err(error.to_string()),
    }
}

/// A page that was written.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Written {
    pub(super) path: String,
    /// Its entry and what it says, once the drive has it.
    pub(super) entry: Option<(String, String)>,
}

/// Write the page of `day` in `drive` from its template, where nothing stands: the
/// folders it lies in, then the file. What another device wrote there first is the page,
/// and is not written over. `beside` is where the bytes wait until the server has them.
pub(super) fn write(
    source: &Source,
    files: &Files,
    drive: &str,
    day: NaiveDate,
    beside: &std::path::Path,
) -> Result<Written, String> {
    let said = |error: FilesError| {
        tracing::info!(%error, "a day's page was not made");
        match error {
            FilesError::Offline(_) | FilesError::Unanswered(_) | FilesError::Replica(_) => AWAY,
            _ => NOT_MADE,
        }
        .to_owned()
    };
    let notes = notes_folder(source, files, drive)?.ok_or(NO_NOTES)?;
    let in_drive = |rel: &str| format!("{notes}/{rel}");
    let present = |rel: &str| {
        let entry = files.resolve_path(drive, &in_drive(rel));
        entry.is_ok_and(|entry| entry.kind == Kind::File)
    };
    let template = match templates::journal_template(&present) {
        Some(rel) => {
            let path = in_drive(&rel);
            let entry = files.resolve_path(drive, &path).map_err(said)?;
            // A page without it would not be the drive's, and is not made anew later.
            let source = text_of(files, &path, &entry).map_err(|_| NO_TEMPLATE)?;
            Some((rel, source))
        }
        None => None,
    };
    let page = templates::render_day_note(
        template
            .as_ref()
            .map(|(rel, source)| (rel.as_str(), source.as_str())),
        &day.to_string(),
        &ulid::Ulid::new().to_string(),
        &Local::now().to_rfc3339(),
    );
    let path = path_of(&notes, day);
    for (at, _) in path.match_indices('/') {
        let folder = || files.make_folder_at(drive, &path[..at]);
        folder()
            .or_else(|error| match error {
                // Another device made it first, and its row came with that answer.
                FilesError::Refused {
                    code: Code::Conflict,
                    ..
                } => folder(),
                error => Err(error),
            })
            .map_err(said)?;
    }
    std::fs::create_dir_all(beside)
        .and_then(|()| std::fs::write(beside.join(format!("{day}.md")), &page.text))
        .map_err(|error| {
            tracing::warn!(%error, "a day's page was not written beside the replica");
            NOT_MADE.to_owned()
        })?;
    let body = beside.join(format!("{day}.md"));
    let target = Target::Path {
        drive: drive.to_owned(),
        path: path.clone(),
    };
    let there = |path| Written { path, entry: None };
    let Some(report) = files.put_new(&body, &target, &mut |_| {}).map_err(said)? else {
        let _ = std::fs::remove_file(&body);
        return Ok(there(path));
    };
    let entry = match report.outcome {
        PutOutcome::Accepted => Some(report.entry_id),
        PutOutcome::Recreated { entry_id, .. } => Some(entry_id),
        // Another device wrote the day first: its page is the page. Ours says nothing but
        // the template, so it does not stay beside it.
        PutOutcome::ConflictCopy { entry_id, .. } => {
            let _ = std::fs::remove_file(&body);
            let copy = Change::Delete {
                target: Target::Entry(entry_id),
            };
            if let Err(error) = files.change_now(&copy, None) {
                tracing::warn!(%error, "a second page of a day stays beside the first");
            }
            return Ok(there(path));
        }
        // It waits in the drive's queue, which reads it from where it lies.
        PutOutcome::Queued | PutOutcome::Sent => None,
        PutOutcome::Refused { reason } => {
            tracing::warn!(%reason, "the server took no page of a day");
            return Err(NOT_MADE.to_owned());
        }
        PutOutcome::Dropped(_) => return Err(NOT_MADE.to_owned()),
    };
    if entry.is_some() {
        let _ = std::fs::remove_file(&body);
    }
    Ok(Written {
        path,
        entry: entry.map(|entry| (entry, page.text)),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use keeper_accounts_api::Role;
    use keeper_files::Layout;
    use keeper_files_api::roles::{DriveRoles, NOTES};
    use keeper_ports::transfer::ScopedFileTransfer;
    use keeper_ports::{Replica as _, StoreSlot};
    use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
    use keeper_testkit::files::{FilesReplica, FilesServer};
    use keeper_testkit::store::StandIn;
    use tempfile::TempDir;

    use super::*;

    const DOMAIN: &str = "alpha";
    const DRIVE: &str = "alpha";
    const TEMPLATE: &str =
        "---\nid: 01TEMPLATE\ntags: [template]\n---\n\n# {yyyy}-{mm}-{dd}\n\n## Sea\n";

    /// A drive whose notes are in `wiki`, on a server that keeps its bytes.
    struct World {
        server: Arc<FilesServer>,
        store: Arc<StandIn>,
        wiki: String,
    }

    struct Device {
        replica: Arc<FilesReplica>,
        source: Source,
        files: Files,
        dir: TempDir,
    }

    impl World {
        fn new() -> Self {
            let store = Arc::new(StandIn::start(DOMAIN));
            let server = FilesServer::new(DOMAIN);
            let named = Arc::clone(&store);
            server.set_objects(move |content| named.prepare_naming(content));
            let root = server.create_drive("owner", DRIVE);
            let wiki = server.mkdir("owner", &root, "wiki");
            Self {
                server,
                store,
                wiki,
            }
        }

        fn with_template(self) -> Self {
            let templates = self.server.mkdir("owner", &self.wiki, "templates");
            let content = keeper_testkit::blob_id(TEMPLATE.as_bytes());
            self.store.seed(TEMPLATE.as_bytes());
            let size = TEMPLATE.len() as u64;
            self.server
                .create_file("owner", &templates, "journal-entry.md", &content, size);
            self
        }

        fn device(&self, name: &str) -> Device {
            let dir = TempDir::new().expect("a folder");
            let replica = FilesReplica::new(Arc::clone(&self.server), name, name, Role::Editor);
            for unit in keeper_files::units(DOMAIN, name, name) {
                replica.subscribe(unit).expect("subscribed");
            }
            replica.pull();
            let wait = Duration::from_secs(5);
            let slot = StoreSlot::default();
            let (url, token) = (self.store.server_url(), self.store.token());
            slot.set(announced_store(&url, DOMAIN, token, wait).expect("a store"));
            let base = self.store.base_url();
            let grants = HttpGrants::new(&base, token, wait).expect("grants");
            let plans = TransferConfig::contract(dir.path().join("plans"));
            let transfer = StoreTransfer::new(Arc::new(grants), &base, slot, plans);
            let transfer: Arc<dyn ScopedFileTransfer> = Arc::new(transfer.expect("a transfer"));
            let source = replica.source(DOMAIN);
            let layout = Layout::under(dir.path());
            let files = Files::new("http://stand-in", source.clone(), Some(transfer), &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();
            let mut roles = DriveRoles::default();
            roles.set(NOTES, "wiki").expect("a role");
            files.local_store().set_roles(DRIVE, &roles).expect("roles");
            Device {
                replica,
                source,
                files,
                dir,
            }
        }
    }

    impl Device {
        fn place(&self, day: NaiveDate) -> Place {
            self.replica.pull();
            place_of(&self.source, &self.files, DRIVE, day).expect("a place")
        }

        fn write(&self, day: NaiveDate) -> Result<Written, String> {
            let beside = self.dir.path().join("days");
            write(&self.source, &self.files, DRIVE, day, &beside)
        }

        fn text_at(&self, path: &str) -> String {
            self.replica.pull();
            let entry = self.files.resolve_path(DRIVE, path).expect("the file");
            text_of(&self.files, path, &entry).expect("its text")
        }
    }

    fn day() -> NaiveDate {
        "2026-12-20".parse().expect("a date")
    }

    /// E10-REQ-12: a day that has no page gets one from the drive's own template, in the
    /// folders keeper keeps a journal in, tagged and dated so that it is found again; after
    /// that the place is taken, on every device.
    #[test]
    fn a_day_is_written_from_the_drives_template() {
        let world = World::new().with_template();
        let laptop = world.device("ana");
        assert_eq!(laptop.place(day()), Place::Free);
        let written = laptop.write(day()).expect("written");
        let path = "wiki/journal/2026/2026-12-20.md";
        assert_eq!(written.path, path);
        let (entry, text) = written.entry.expect("its entry");
        assert_eq!(laptop.text_at(path), text);
        assert!(text.contains("# 2026-12-20\n\n## Sea"), "{text}");
        assert!(text.contains("journal/daily") && text.contains("date: 2026-12-20"));
        assert!(text.contains("from_template_id: 01TEMPLATE"), "{text}");
        let left = std::fs::read_dir(laptop.dir.path().join("days")).expect("the folder");
        assert_eq!(left.count(), 0, "nothing of it stays beside the replica");

        let taken = |device: &Device| match device.place(day()) {
            Place::Taken(note) => note.path,
            other => panic!("{other:?}"),
        };
        assert_eq!(taken(&laptop).as_deref(), Some(path));
        assert_eq!(taken(&world.device("ben")).as_deref(), Some(path));
        assert_eq!(
            laptop
                .files
                .entry(&entry)
                .expect("read")
                .map(|e| e.name)
                .as_deref(),
            Some("2026-12-20.md")
        );
        // The day after shares its folders.
        let next = day() + chrono::Days::new(1);
        assert!(laptop.write(next).expect("written").entry.is_some());
    }

    /// E10-REQ-12 on two devices: the day has one page, the one that was there first, as it
    /// was written. Neither a device that has not heard of it nor one that heard of it
    /// while it was writing puts its own over it or beside it.
    #[test]
    fn two_devices_write_one_page() {
        let world = World::new().with_template();
        let [ana, ben, eve] = ["ana", "ben", "eve"].map(|name| world.device(name));
        for device in [&ana, &ben, &eve] {
            assert_eq!(device.place(day()), Place::Free);
        }
        let first = ana.write(day()).expect("written");
        let (_, text) = first.entry.expect("its entry");
        // Its rows came after it was looked for.
        eve.replica.pull();
        for late in [&ben, &eve] {
            let found = late.write(day()).expect("the page");
            assert_eq!((&found.path, &found.entry), (&first.path, &None));
            late.replica.pull();
            assert_eq!(late.text_at(&first.path), text);
            let folder = late.files.resolve_path(DRIVE, "wiki/journal/2026");
            let rows = late.source.replica.query(
                "SELECT name FROM files_entries WHERE parent_id = ? AND lifecycle = 'live'",
                &[json!(folder.expect("the folder").id)],
            );
            assert_eq!(rows.expect("rows").len(), 1, "one page");
            let left = std::fs::read_dir(late.dir.path().join("days")).expect("the folder");
            assert_eq!(left.count(), 0);
        }
    }

    /// Without a template the page is its date, and one that cannot be read makes none: it
    /// would not be made anew once the template is there.
    #[test]
    fn a_day_without_a_template_is_its_date() {
        let world = World::new();
        let device = world.device("ana");
        let (_, text) = device
            .write(day())
            .expect("written")
            .entry
            .expect("its entry");
        assert!(text.ends_with("# 2026-12-20\n"), "{text}");

        let world = World::new().with_template();
        let device = world.device("ana");
        world.store.set_reachable(false);
        assert_eq!(
            device.write(day()).as_ref().map(|_| ()),
            Err(&NO_TEMPLATE.to_owned())
        );
        assert_eq!(device.place(day()), Place::Free);
    }

    /// A page that is in the drive's folder on this disk and not in its rows yet, as one just
    /// begun in Notes, is the page; and a drive without a notes folder says so.
    #[test]
    fn a_page_on_this_disk_alone_is_the_page() {
        let world = World::new();
        let device = world.device("ana");
        let folder = TempDir::new().expect("a folder");
        device
            .files
            .set_folder(DRIVE, folder.path())
            .expect("bound");
        let path = "wiki/journal/2026/2026-12-20.md";
        let file = folder.path().join(path);
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("folders");
        std::fs::write(&file, "# mine\n").expect("written");
        assert!(
            matches!(device.place(day()), Place::Taken(note) if note.path.as_deref() == Some(path))
        );

        let none = DriveRoles::default();
        device
            .files
            .local_store()
            .set_roles(DRIVE, &none)
            .expect("roles");
        assert_eq!(device.place(day()), Place::Closed(NO_NOTES.to_owned()));
        // The folder of the drive's wiki is where its notes are, whatever it is called.
        let node = world
            .server
            .bind_node(&world.wiki, "Collection", "Handbook");
        world
            .server
            .set_node_properties(&node, json!({"keeper:module": "wiki"}));
        assert!(matches!(device.place(day()), Place::Taken(_)));
    }
}
