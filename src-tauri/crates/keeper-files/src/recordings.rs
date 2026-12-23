//! The recordings of a domain's drives, as their rows tell them (graph-modules
//! E03 S2): a recording made elsewhere is listed before any of its files is on
//! this device.
//!
//! A recording is a folder with a `manifest.json` below the drive's recordings
//! folder: the folder of the domain's node of the module [`MODULE`], and in a
//! drive without one the folder of its `recordings` role. Nothing in it is a
//! recording of its own, and a folder whose name begins with a dot is passed
//! over, as the index of the recordings on this disk does.
//!
//! Read from the replica and this device's store alone: no request, and no file
//! is opened. So a recording has here what its folder's name says of it, and no
//! length. A domain's files are one [`Files`], so no other domain is read.

use std::collections::HashSet;
use std::path::Path;

use keeper_files_api::roles;
use keeper_files_api::rows::{Entry, Kind};
use keeper_files_api::RESERVED_DRIVE;
use keeper_paths::civil_from_unix_ms;
use keeper_paths::names::name_fold;
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;

use crate::readonly::{entry_kind, ReadOnlyKind};
use crate::{Files, FilesError};

/// The `keeper:module` of the node recordings are kept under.
pub const MODULE: &str = "recordings";

/// How many of a drive's recordings one read answers: the newest.
pub const PAGE: usize = 50;

/// What makes a folder a recording.
const MANIFEST: &str = "manifest.json";

/// One recording, as the rows of its drive tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DriveRecordingVm {
    /// Its folder, drive-relative.
    pub folder: String,
    /// The folder's entry.
    pub folder_id: String,
    /// The entries of its sound and picture files, by name.
    pub media_ids: Vec<String>,
    /// The bytes of the files in its folder.
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// What the folder's name says after the time; the whole name where it
    /// begins with none, and `None` for a recording nobody gave a title.
    pub title: Option<String>,
    /// `2026-12-22T14:03`: the time the folder's name begins with, on the clock
    /// of the place it was recorded in, so with no zone.
    pub recorded_at: Option<String>,
    /// When its manifest last changed: its place in the order where its folder's
    /// name says no time.
    #[ts(type = "number | null")]
    pub changed_ms: Option<i64>,
    /// Whether its sound and pictures are in the drive's folder on this device.
    pub here: bool,
}

/// The recordings of one drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RecordingsInDriveVm {
    pub domain: String,
    /// `None` where the domain itself could not be opened: which drives it has
    /// is then not known.
    pub drive: Option<String>,
    /// The id keeper keys the drive by where it keeps recordings.
    pub profile_id: Option<String>,
    /// The newest of them, newest first.
    pub recordings: Vec<DriveRecordingVm>,
    /// All there are.
    pub total: u32,
    /// They could not be read, or the drive's rows have not all arrived: what is
    /// here may not be all.
    pub unread: bool,
}

impl RecordingsInDriveVm {
    /// A domain that could not be opened: named, so that the others can be
    /// listed beside it.
    #[must_use]
    pub fn unread(domain: &str) -> Self {
        Self {
            domain: domain.to_owned(),
            drive: None,
            profile_id: None,
            recordings: Vec::new(),
            total: 0,
            unread: true,
        }
    }
}

/// The recordings of each of `domains`, opened by `open` and read by itself, so
/// what is said of one holds nothing of another. One that cannot be opened or
/// read is answered as unread, and the others are listed.
pub fn in_domains(
    domains: &[String],
    open: impl Fn(&str) -> Result<Files, String>,
) -> Vec<RecordingsInDriveVm> {
    let mut drives = Vec::new();
    for domain in domains {
        let read = open(domain).and_then(|files| {
            files
                .recordings_in_drives(PAGE)
                .map_err(|error| error.to_string())
        });
        match read {
            Ok(found) => drives.extend(found),
            Err(error) => {
                tracing::info!(%domain, %error, "files: a domain's recordings are not read");
                drives.push(RecordingsInDriveVm::unread(domain));
            }
        }
    }
    drives
}

/// `2026-12-22 1403 harbor-call`, or with `14.03`: when it was recorded and what
/// it is called. A name that begins with no time is its title as it stands.
fn said_by(name: &str) -> (Option<String>, Option<String>) {
    let Some((at, rest)) = time_of(name) else {
        return (None, Some(name.to_owned()));
    };
    let title = rest.trim();
    // ` (2)` tells it from another of that minute; nobody called it so.
    let ordinal = title
        .strip_prefix('(')
        .and_then(|inner| inner.strip_suffix(')'))
        .is_some_and(|inner| !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()));
    let title = (!title.is_empty() && !ordinal).then(|| title.to_owned());
    (Some(at), title)
}

fn time_of(name: &str) -> Option<(String, &str)> {
    let date = name.get(..10)?;
    let mut parts = date.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    let clock = name.get(10..)?.strip_prefix(' ')?;
    let hour = clock.get(..2)?;
    let after = clock.get(2..)?;
    let after = after.strip_prefix('.').unwrap_or(after);
    let minute = after.get(..2)?;
    let rest = after.get(2..)?;
    let number = |text: &str, digits: usize| {
        (text.len() == digits && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok())
            .flatten()
    };
    number(year, 4)?;
    let real = (1..=12).contains(&number(month, 2)?)
        && (1..=31).contains(&number(day, 2)?)
        && number(hour, 2)? < 24
        && number(minute, 2)? < 60
        && (rest.is_empty() || rest.starts_with(' '));
    real.then(|| (format!("{date}T{hour}:{minute}"), rest))
}

/// A recording found, before it is known to be on the page.
struct Found {
    vm: DriveRecordingVm,
    /// When, as [`DriveRecordingVm::recorded_at`] is written; `None` is oldest.
    order: Option<String>,
    /// The names of what has to be in its folder for it to be here.
    files: Vec<String>,
}

impl Found {
    fn new(id: String, folder: String, children: &[Entry], offset_minutes: i32) -> Self {
        let (recorded_at, title) = said_by(folder.rsplit('/').next().unwrap_or(&folder));
        let files = || children.iter().filter(|child| child.kind == Kind::File);
        let manifest = files().find(|file| file.name == MANIFEST);
        let changed_ms = manifest.and_then(|file| file.mtime_ms);
        let media: Vec<&Entry> = files()
            .filter(|file| {
                matches!(
                    entry_kind(file.kind, file.media_type.as_deref()),
                    ReadOnlyKind::Audio | ReadOnlyKind::Video
                )
            })
            .collect();
        let order = recorded_at.clone().or_else(|| {
            let local = changed_ms?.saturating_add(i64::from(offset_minutes) * 60_000);
            let (year, month, day, hour, minute, _) = civil_from_unix_ms(local);
            Some(format!(
                "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}"
            ))
        });
        Self {
            files: if media.is_empty() {
                vec![MANIFEST.to_owned()]
            } else {
                media.iter().map(|file| file.name.clone()).collect()
            },
            vm: DriveRecordingVm {
                folder_id: id,
                media_ids: media.iter().map(|file| file.id.clone()).collect(),
                size_bytes: files()
                    .filter_map(|file| file.size)
                    .fold(0, u64::saturating_add),
                title,
                recorded_at,
                changed_ms,
                here: false,
                folder,
            },
            order,
        }
    }

    /// Whether every file it needs is a file below `root`, the drive's folder.
    fn is_in(&self, root: &Path) -> bool {
        self.files.iter().all(|name| {
            keeper_paths::lexical_join(root, &format!("{}/{name}", self.vm.folder))
                .is_ok_and(|path| path.is_file())
        })
    }
}

impl Files {
    /// The recordings of each drive of this domain, at most `limit` of each. A
    /// drive that cannot be read is answered as unread, beside the others.
    ///
    /// # Errors
    ///
    /// Any [`FilesError`] reading which drives the domain has.
    pub fn recordings_in_drives(
        &self,
        limit: usize,
    ) -> Result<Vec<RecordingsInDriveVm>, FilesError> {
        let drives = self.drives()?;
        // No drive, or its head has not arrived: which it has is not known yet.
        if drives.is_empty() {
            let heads = self
                .source
                .replica
                .granted("files_head", crate::DOMAIN_VARIABLE)?;
            let known = heads.contains(&self.at().domain);
            return Ok(if known {
                Vec::new()
            } else {
                vec![RecordingsInDriveVm::unread(&self.at().domain)]
            });
        }
        let arriving = self.drives_pending(&drives)?;
        let nodes = self.folders_of_module(MODULE)?;
        let mut out = Vec::with_capacity(drives.len());
        for drive in drives {
            // The devices' logs: no person's drive.
            if name_fold(&drive.name) == name_fold(RESERVED_DRIVE) {
                continue;
            }
            let (recordings, total, read) = match self.recordings_in(&drive.name, &nodes, limit) {
                Ok((recordings, total)) => (recordings, total, true),
                Err(error) => {
                    tracing::info!(
                        domain = %self.at().domain, drive = %drive.name, %error,
                        "files: a drive's recordings are not read"
                    );
                    (Vec::new(), 0, false)
                }
            };
            out.push(RecordingsInDriveVm {
                domain: self.at().domain.clone(),
                profile_id: Some(self.reference(&drive.name).drive_id()),
                recordings,
                total: u32::try_from(total).unwrap_or(u32::MAX),
                unread: !read || arriving.contains(&drive.name),
                drive: Some(drive.name),
            });
        }
        Ok(out)
    }

    /// The newest `limit` recordings of `drive`, newest first, and how many it
    /// has. `nodes` are the folders of the module's nodes, of every drive.
    fn recordings_in(
        &self,
        drive: &str,
        nodes: &[String],
        limit: usize,
    ) -> Result<(Vec<DriveRecordingVm>, usize), FilesError> {
        let tree = self.live_tree(drive)?;
        let mut tops = Vec::new();
        for id in nodes {
            if let Some(path) = tree.path_of(id)? {
                tops.push((id.clone(), path.to_string()));
            }
        }
        if tops.is_empty() {
            if let Some(role) = self.roles(drive)?.get(roles::RECORDINGS) {
                if let Some(folder) = tree.at(role)?.filter(|entry| entry.kind == Kind::Dir) {
                    let path = tree.path_of(&folder.id)?.unwrap_or_default();
                    tops.push((folder.id.clone(), path.to_string()));
                }
            }
        }

        let offset = self.probes.utc_offset_minutes;
        let kept_in: HashSet<String> = tops.iter().map(|(id, _)| id.clone()).collect();
        let mut found = Vec::new();
        let mut read = HashSet::new();
        let mut pending = tops;
        while let Some((id, path)) = pending.pop() {
            if !read.insert(id.clone()) {
                continue;
            }
            let children = self.children(&id)?;
            let recording = !kept_in.contains(&id)
                && children
                    .iter()
                    .any(|child| child.kind == Kind::File && child.name == MANIFEST);
            if recording {
                found.push(Found::new(id, path, &children, offset));
                continue;
            }
            for child in children {
                if child.kind == Kind::Dir && !child.name.starts_with('.') {
                    let below = keeper_paths::lexical_join(Path::new(&path), &child.name)
                        .ok()
                        .and_then(|joined| joined.to_str().map(str::to_owned))
                        .ok_or_else(|| FilesError::Row(format!("entry {}", child.id)))?;
                    pending.push((child.id, below));
                }
            }
        }

        let total = found.len();
        found.sort_by(|a, b| (&b.order, &b.vm.folder).cmp(&(&a.order, &a.vm.folder)));
        found.truncate(limit);
        let root = self.local.drive(drive)?.and_then(|row| row.folder);
        let page = found
            .into_iter()
            .map(|one| DriveRecordingVm {
                here: root.as_deref().is_some_and(|root| one.is_in(root)),
                ..one.vm
            })
            .collect();
        Ok((page, total))
    }

    /// The entries of the folders that `module`'s nodes are, in every drive of
    /// this domain. A replica without graph rows has none.
    fn folders_of_module(&self, module: &str) -> Result<Vec<String>, FilesError> {
        let rows = match self.source.replica.query(
            "SELECT r.entry_id AS entry_id FROM kg_file_refs r \
             JOIN kg_nodes n ON n.id = r.node_id \
             WHERE r.graph = ? AND n.kind = 'Collection' \
             AND n.lifecycle = 'active' AND n.merged_into_id IS NULL \
             AND json_type(n.properties, '$.\"keeper:module\"') = 'text' \
             AND json_extract(n.properties, '$.\"keeper:module\"') = ? \
             ORDER BY r.entry_id",
            &[json!(self.at().domain), json!(module)],
        ) {
            Ok(rows) => rows,
            Err(error) if crate::graph::absent_table(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        Ok(rows
            .iter()
            .filter_map(|row| row.get("entry_id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use keeper_accounts_api::Role;
    use keeper_files_api::roles::DriveRoles;
    use keeper_ports::{Replica as _, ReplicaError};
    use keeper_testkit::files::{FilesReplica, FilesServer};
    use tempfile::TempDir;

    use super::*;
    use crate::Layout;

    const KEPT: &str = "media/recordings";

    /// A domain with one drive called after it, whose recordings folder is
    /// [`KEPT`].
    struct World {
        server: Arc<FilesServer>,
        root: String,
        kept: String,
    }

    impl World {
        fn new(domain: &str) -> Self {
            let server = FilesServer::new(domain);
            let root = server.create_drive("owner", domain);
            let kept = Self::folders(&server, &root, KEPT);
            Self { server, root, kept }
        }

        fn folders(server: &FilesServer, parent: &str, path: &str) -> String {
            path.split('/').fold(parent.to_owned(), |parent, name| {
                server
                    .entries()
                    .into_iter()
                    .find(|entry| entry.parent_id == parent && entry.name == name)
                    .map_or_else(|| server.mkdir("owner", &parent, name), |entry| entry.id)
            })
        }

        /// A recording at `folder` below `parent`: a manifest and its sound.
        fn record(&self, parent: &str, folder: &str) -> String {
            let id = Self::folders(&self.server, parent, folder);
            for (name, digit, size) in [(MANIFEST, 'a', 200), ("audio-0000.m4a", 'b', 4_000)] {
                self.file(&id, name, digit, size);
            }
            id
        }

        fn file(&self, parent: &str, name: &str, digit: char, size: u64) -> String {
            let content = format!("sha256:{}", String::from(digit).repeat(64));
            self.server
                .create_file("owner", parent, name, &content, size)
        }

        /// Binds the folder `id` to a node of `module`.
        fn node(&self, id: &str, module: &str) -> String {
            let node = self.server.bind_node(id, "Collection", "Sound");
            self.server
                .set_node_properties(&node, json!({ "keeper:module": module }));
            node
        }
    }

    struct Device {
        replica: Arc<FilesReplica>,
        files: Files,
        folder: TempDir,
        _state: TempDir,
    }

    /// `domain`'s rows as a device holds them, and its files with no way to the
    /// store.
    fn opened(world: &World, domain: &str, state: &Path) -> (Arc<FilesReplica>, Files) {
        let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let files = Files::new(
            "http://stand-in",
            replica.source(domain),
            None,
            &Layout::under(state),
        )
        .expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        (replica, files)
    }

    /// A device that has `domain`'s rows, a folder for its drive and none of its
    /// files.
    fn device(world: &World, domain: &str) -> Device {
        let state = TempDir::new().expect("state");
        let folder = TempDir::new().expect("folder");
        let (replica, files) = opened(world, domain, state.path());
        files.set_folder(domain, folder.path()).expect("folder");
        Device {
            replica,
            files,
            folder,
            _state: state,
        }
    }

    impl Device {
        fn role(&self, drive: &str, folder: &str) {
            let mut roles = DriveRoles::default();
            roles.set(roles::RECORDINGS, folder).expect("a role");
            self.files
                .local_store()
                .set_roles(drive, &roles)
                .expect("roles");
        }

        fn read(&self) -> RecordingsInDriveVm {
            let mut drives = self.files.recordings_in_drives(PAGE).expect("read");
            assert_eq!(drives.len(), 1);
            drives.remove(0)
        }

        fn put_on_disk(&self, rel: &str) {
            let path = self.folder.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("folders");
            fs::write(path, b"sound").expect("write");
        }
    }

    fn folders(read: &RecordingsInDriveVm) -> Vec<&str> {
        read.recordings
            .iter()
            .map(|one| one.folder.as_str())
            .collect()
    }

    /// E03-REQ-08: every one below the module node's folder, newest first,
    /// whatever year's folder it is in.
    #[test]
    fn the_recordings_of_a_drive_are_listed_newest_first() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let walk = world.record(&world.kept, "2026/2026-12-20 0905 harbor-walk");
        world.record(&world.kept, "2025/2025-12-31 2350");
        world.record(&world.kept, "2026/2026-12-22 1403 omi");
        // No recording: no manifest, not below the folder, or still being made.
        world.server.mkdir("owner", &world.kept, "drafts");
        world.record(&world.root, "elsewhere/2026-12-23 1000 not-kept-here");
        world.record(&world.kept, ".building-7");
        // What lies in a recording is a part of it.
        world.record(&walk, "copies/2026-12-23 1200 copy");
        let read = device(&world, "alpha").read();

        assert_eq!(
            folders(&read),
            [
                "media/recordings/2026/2026-12-22 1403 omi",
                "media/recordings/2026/2026-12-20 0905 harbor-walk",
                "media/recordings/2025/2025-12-31 2350",
            ]
        );
        assert_eq!((read.total, read.unread), (3, false));
        assert_eq!(
            (read.domain.as_str(), read.drive.as_deref()),
            ("alpha", Some("alpha"))
        );
        let [omi, harbor, untitled] = &read.recordings[..] else {
            panic!("three recordings");
        };
        assert_eq!(omi.recorded_at.as_deref(), Some("2026-12-22T14:03"));
        assert_eq!(harbor.title.as_deref(), Some("harbor-walk"));
        assert_eq!(
            (harbor.folder_id.as_str(), harbor.size_bytes),
            (walk.as_str(), 4_200)
        );
        assert_eq!(harbor.media_ids.len(), 1);
        assert_eq!(untitled.title, None);
    }

    /// E03-REQ-09: the rows alone name it, nothing is asked of the server, and
    /// it is here only once all of its sound is.
    #[test]
    fn a_recording_whose_files_are_not_here_is_listed_and_says_so() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let id = world.record(&world.kept, "2026/2026-12-20 0905 harbor-walk");
        world.file(&id, "audio-0001.m4a", 'c', 10);
        let device = device(&world, "alpha");
        let at = |name: &str| format!("{KEPT}/2026/2026-12-20 0905 harbor-walk/{name}");
        let asked = device.replica.requests();
        assert!(!device.read().recordings[0].here);
        device.put_on_disk(&at(MANIFEST));
        device.put_on_disk(&at("audio-0000.m4a"));
        assert!(!device.read().recordings[0].here, "half of its sound");
        device.put_on_disk(&at("audio-0001.m4a"));
        assert!(device.read().recordings[0].here);
        assert_eq!(device.replica.requests(), asked);
        device.replica.set_online(false);
        assert_eq!(device.read().total, 1);
    }

    /// INV-1, E03-REQ-10: the read of each domain names nothing of another one,
    /// and one that does not open keeps none of the others from being listed.
    #[test]
    fn a_read_for_alpha_has_no_row_of_beta() {
        let (alpha, beta) = (World::new("alpha"), World::new("beta"));
        for (world, name) in [(&alpha, "in-alpha"), (&beta, "in-beta")] {
            world.node(&world.kept, MODULE);
            world.record(&world.kept, &format!("2026/2026-12-20 0905 {name}"));
        }
        let domains = ["alpha", "gone", "beta"].map(str::to_owned);
        let state = TempDir::new().expect("state");
        let read = in_domains(&domains, |domain| {
            let world = match domain {
                "alpha" => &alpha,
                "beta" => &beta,
                _ => return Err(format!("This device holds no copy of {domain}.")),
            };
            Ok(opened(world, domain, &state.path().join(domain)).1)
        });
        assert_eq!(
            read.iter()
                .map(|one| (one.domain.as_str(), one.total, one.unread))
                .collect::<Vec<_>>(),
            [("alpha", 1, false), ("gone", 0, true), ("beta", 1, false)]
        );
        let said = |at: usize| serde_json::to_string(&read[at]).expect("json");
        assert!(said(0).contains("in-alpha") && !said(0).contains("beta"));
        assert!(said(2).contains("in-beta") && !said(2).contains("alpha"));

        // Rows of another graph in the same replica bind none of its folders.
        let device = device(&alpha, "alpha");
        assert_eq!(device.read().total, 1);
        device.replica.set_graph(&alpha.kept, "beta");
        assert_eq!(device.read().total, 0);
    }

    /// A domain whose head has not arrived is not said to have no drive.
    #[test]
    fn a_domain_whose_drives_are_not_known_yet_is_unread() {
        let world = World::new("alpha");
        let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
        let state = TempDir::new().expect("state");
        let files = |replica: &Arc<FilesReplica>| {
            Files::new(
                "http://stand-in",
                replica.source("alpha"),
                None,
                &Layout::under(state.path()),
            )
            .expect("files")
        };
        let read = files(&replica).recordings_in_drives(PAGE).expect("read");
        assert_eq!(read, [RecordingsInDriveVm::unread("alpha")]);

        // One that has none is no fault.
        let server = FilesServer::new("alpha");
        let replica = FilesReplica::new(server, "ana", "ana.1", Role::Editor);
        for unit in crate::units("alpha", "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let read = files(&replica).recordings_in_drives(PAGE).expect("read");
        assert_eq!(read, []);
    }

    /// Two drives of one domain: each has its own, and the module's node in one
    /// says nothing of where the other keeps them.
    #[test]
    fn each_drive_of_a_domain_has_its_own() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        world.record(&world.kept, "2026/2026-12-20 0905 first");
        let second = world.server.create_drive("owner", "second");
        let sound = world.server.mkdir("owner", &second, "sound");
        world.record(&sound, "2026-12-21 0905 other");
        let device = device(&world, "alpha");
        device.role("second", "sound");
        // On a drive with a node of the module its role says only where one is written.
        device.role("alpha", "media");
        let read = device.files.recordings_in_drives(PAGE).expect("read");
        assert_eq!(
            folders(&read[0]),
            ["media/recordings/2026/2026-12-20 0905 first"]
        );
        assert_eq!(folders(&read[1]), ["sound/2026-12-21 0905 other"]);
        assert_ne!(read[0].profile_id, read[1].profile_id);
        assert_eq!(
            read[1].profile_id,
            Some(device.files.reference("second").drive_id())
        );
    }

    /// E03-REQ-04: not shaped by modules yet.
    #[test]
    fn a_drive_without_the_modules_node_is_read_by_its_role() {
        let world = World::new("alpha");
        world.record(&world.kept, "2026/2026-12-20 0905 harbor-walk");
        let photos = world.server.mkdir("owner", &world.root, "photos");
        world.node(&photos, "photos");
        let device = device(&world, "alpha");
        assert_eq!(device.read().total, 0);
        device.role("alpha", KEPT);
        assert_eq!(device.read().total, 1);
        // A node put away is none.
        let away = world.node(&photos, MODULE);
        world.server.set_node_lifecycle(&away, "archived");
        device.replica.pull();
        assert_eq!(device.read().total, 1);
    }

    /// E03-REQ-10: a drive that cannot be read is named, and the others listed.
    #[test]
    fn a_drive_that_cannot_be_read_is_answered_as_unread() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        world.record(&world.kept, "2026/2026-12-20 0905 first");
        let second = world.server.create_drive("owner", "second");
        let sound = world.server.mkdir("owner", &second, "sound");
        let device = device(&world, "alpha");
        device.role("second", "sound");
        device.replica.listen(move |sql, params| {
            if sql.contains("parent_id = ?") && params.first() == Some(&json!(sound)) {
                return Err(ReplicaError::Client("no such page".to_owned()));
            }
            Ok(())
        });
        let read = device.files.recordings_in_drives(PAGE).expect("read");
        assert_eq!((read[0].total, read[0].unread), (1, false));
        assert_eq!((read[1].total, read[1].unread), (0, true));
        assert_eq!(read[1].drive.as_deref(), Some("second"));
    }

    /// A drive whose rows are still on their way is not said to have none.
    #[test]
    fn a_drive_whose_rows_have_not_arrived_is_unread() {
        let world = World::new("alpha");
        let device = device(&world, "alpha");
        world.server.create_drive("owner", "late");
        device.replica.pull();
        let read = device.files.recordings_in_drives(PAGE).expect("read");
        let unread: Vec<_> = read
            .iter()
            .filter(|one| one.unread)
            .filter_map(|one| one.drive.as_deref())
            .collect();
        assert_eq!(unread, ["late"]);
    }

    #[test]
    fn a_page_is_the_newest_with_the_whole_count_beside_it() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        for day in 10..15 {
            world.record(&world.kept, &format!("2026/2026-12-{day} 0905 one"));
        }
        let read = device(&world, "alpha")
            .files
            .recordings_in_drives(2)
            .expect("read");
        assert_eq!(
            folders(&read[0]),
            [
                "media/recordings/2026/2026-12-14 0905 one",
                "media/recordings/2026/2026-12-13 0905 one",
            ]
        );
        assert_eq!(read[0].total, 5);
    }

    #[test]
    fn a_folders_name_says_when_and_what() {
        let said = |name: &str| {
            let (at, title) = said_by(name);
            (at.unwrap_or_default(), title.unwrap_or_default())
        };
        for (name, at, title) in [
            ("2026-08-05 1432 standup", "2026-08-05T14:32", "standup"),
            (
                "2026-08-05 14.32 Café Standup",
                "2026-08-05T14:32",
                "Café Standup",
            ),
            ("2026-08-05 1432", "2026-08-05T14:32", ""),
            ("2026-08-05 1432 (2)", "2026-08-05T14:32", ""),
            (
                "2026-08-05 1432 standup (2)",
                "2026-08-05T14:32",
                "standup (2)",
            ),
            // Whatever else is shown as it is.
            ("2026-08-05 standup", "", "2026-08-05 standup"),
            ("2026-08-05 2532 standup", "", "2026-08-05 2532 standup"),
            ("2026-13-05 1432", "", "2026-13-05 1432"),
            ("2026-08-05 14320 x", "", "2026-08-05 14320 x"),
            ("żółta łódka", "", "żółta łódka"),
            ("", "", ""),
        ] {
            assert_eq!(said(name), (at.to_owned(), title.to_owned()), "{name}");
        }
    }

    /// One whose name says no time stands where its manifest's change puts it,
    /// on this device's clock.
    #[test]
    fn a_name_without_a_time_is_ordered_by_its_manifest() {
        let entry = |mtime: Option<i64>| -> Entry {
            serde_json::from_value(json!({
                "id": "m", "domain": "alpha", "drive_key": "alpha/alpha", "parent_id": "f",
                "name": MANIFEST, "name_fold": MANIFEST, "kind": "file",
                "content_id": format!("sha256:{}", "a".repeat(64)), "size": 1,
                "media_type": "application/json", "mtime_ms": mtime, "mode": "normal",
                "revision": "1", "lifecycle": "live", "created_event_id": "e",
                "updated_event_id": "e", "updated_seq": "1",
            }))
            .expect("an entry")
        };
        let found =
            |name: &str, mtime| Found::new("f".to_owned(), name.to_owned(), &[entry(mtime)], 60);
        // 2026-12-22 13:03 UTC, an hour behind this device's clock.
        let loose = found("rec/harbor-walk", Some(1_797_944_580_000));
        assert_eq!(loose.order.as_deref(), Some("2026-12-22T14:03"));
        assert_eq!(loose.vm.recorded_at, None);
        assert_eq!(loose.vm.title.as_deref(), Some("harbor-walk"));
        assert_eq!(found("rec/harbor-walk", None).order, None);
    }
}
