//! The recordings of a domain's drives, as their rows tell them (graph-modules
//! E03 S2): a recording made elsewhere is listed before any of its files is on
//! this device.
//!
//! A recording is a folder with a `manifest.json`, or with another program's
//! `recording.json` and the audio it names ([`keeper_files_api::recording`],
//! D-66), below the drive's recordings folder: the folder of the domain's node of
//! the module [`MODULE`], and in a drive without one the folder of its
//! `recordings` role. Nothing in it is a recording of its own, and a folder whose
//! name begins with a dot is passed over, as the index of the recordings on this
//! disk does.
//!
//! Read from the replica and this device's store alone: no request, and no
//! manifest is opened. So a recording has here what its folder's name says of it,
//! and no length. A `recording.json` that is on this device is read, because all
//! that is known of such a recording is in it; until it is here the folder's name
//! is shown as it stands, and no time is made of it. A domain's files are one
//! [`Files`], so no other domain is read.

use std::collections::hash_map::Entry as Slot;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};

use keeper_files_api::recording::{
    parse, OutsideRecording, OutsideRecordingVm, Parsed, DOCUMENT, MANIFEST, MAX_DOCUMENT,
    TRANSCRIPT_JSON,
};
use keeper_files_api::roles;
use keeper_files_api::rows::{Entry, Kind};
use keeper_files_api::RESERVED_DRIVE;
use keeper_paths::civil_from_unix_ms;
use keeper_paths::names::name_fold;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::readonly::{entry_kind, ReadOnlyKind};
use crate::{Files, FilesError};

/// The `keeper:module` of the node recordings are kept under.
pub const MODULE: &str = "recordings";

/// What the tags begin with that say what kind of recording one is, on the node of its folder or of
/// its sound: a person's, or keeper-hq's `recording.classify`.
const KIND: &str = "recording/";

/// Which recordings are asked for, where not all of them: by the kind their node says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum RecordingsOf {
    Conversation,
    Monologue,
    /// The owner to themselves.
    #[serde(rename = "self")]
    #[ts(rename = "self")]
    Own,
    /// All but those in which nobody says a word, as nothing contradicts.
    Spoken,
}

impl RecordingsOf {
    /// Whether a recording whose nodes say `kinds` is one of these. One nobody has sorted yet is of no
    /// kind, and is not said to be silent either.
    fn holds(self, kinds: &HashSet<&str>) -> bool {
        let is = |kind: &str| kinds.contains(kind);
        match self {
            Self::Conversation => is("conversation"),
            Self::Monologue => is("monologue"),
            Self::Own => is("self"),
            // One node says so of the folder and a person of its sound: what is heard counts.
            Self::Spoken => !is("silence") || is("conversation") || is("monologue") || is("self"),
        }
    }
}

/// A recording by both names the index on this disk may have it by: of two folders that hold one, the index
/// may have taken the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NamedRecordingVm {
    /// Its folder, drive-relative.
    pub folder: String,
    /// Its id, where its document says one ([`DriveRecordingVm::session_id`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
}

/// How many of a drive's recordings one read answers: the newest.
pub const PAGE: usize = 50;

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
    /// of the place it was recorded in, so with no zone. Of a recording another
    /// program made, the time its document says, with its offset.
    pub recorded_at: Option<String>,
    /// When its manifest last changed: its place in the order where its folder's
    /// name says no time.
    #[ts(type = "number | null")]
    pub changed_ms: Option<i64>,
    /// Whether its sound and pictures are in the drive's folder on this device.
    pub here: bool,
    /// The id the index has it by, where its document says one: another
    /// program's recording whose document is on this device.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// How long it is, where its document says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub duration_ms: Option<u64>,
    /// Who made it and with what, where its document says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outside: Option<OutsideRecordingVm>,
}

impl DriveRecordingVm {
    fn named(&self) -> NamedRecordingVm {
        NamedRecordingVm {
            folder: self.folder.clone(),
            session_id: self.session_id.clone(),
        }
    }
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
    /// All there are, of those asked for.
    pub total: u32,
    /// Some node of the domain says what kind of recording it is, so asking for one kind makes sense.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub sorted: bool,
    /// Where some were left out: those as new as this page. The index on this disk may list them, and
    /// nothing there says of what kind they are.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub left_out: Option<Vec<NamedRecordingVm>>,
    /// Where some were left out: how many there are of every kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub of_all: Option<u32>,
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
            sorted: false,
            left_out: None,
            of_all: None,
            unread: true,
        }
    }
}

/// A recording another program made, as what transcribes it by itself asks of a drive
/// (D-73): only one whose document is on this device, since all that is known of it is
/// in there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrival {
    /// Its folder, drive-relative.
    pub folder: String,
    /// Its identity ([`OutsideRecording::id`]).
    pub id: String,
    pub revision: u32,
    pub recorded_ms: i64,
    /// Its audio is in the drive's folder on this device, of the size the drive has it
    /// in; else it is on the server.
    pub here: bool,
    /// The drive has a transcript of it, on whatever device that was made.
    pub transcribed: bool,
}

/// One file or folder in a drive's folder: its name, and which bytes it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holding {
    pub name: String,
    /// `sha256:<hex>` of a file's bytes; `None` for a folder.
    pub content: Option<String>,
}

/// The recordings of one drive that a search of the index on this disk goes by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SortedInDriveVm {
    /// The id keeper keys the drive by where it keeps recordings, as the index does.
    pub profile_id: String,
    pub recordings: Vec<NamedRecordingVm>,
}

/// Which recordings are of a kind, for the index, which knows no kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RecordingsSortedVm {
    /// Something says of a recording here what kind it is; else there is nothing to ask for.
    pub sorted: bool,
    /// Whether `drives` name all that are of the kind, or all that are not: one that nobody has sorted is
    /// not said to be silent.
    pub stay: bool,
    pub drives: Vec<SortedInDriveVm>,
    /// A drive could not be read: what it has is of no kind here.
    pub unread: bool,
}

/// What the recordings of `domains` are sorted into, and with `only` which of them that is.
pub fn sorted_in_domains(
    domains: &[String],
    only: Option<RecordingsOf>,
    open: impl Fn(&str) -> Result<Files, String>,
) -> RecordingsSortedVm {
    let mut said = RecordingsSortedVm {
        sorted: false,
        stay: only != Some(RecordingsOf::Spoken),
        drives: Vec::new(),
        unread: false,
    };
    for domain in domains {
        let read = open(domain).and_then(|files| {
            files
                .sorted_into(only, &mut said)
                .map_err(|e| e.to_string())
        });
        if let Err(error) = read {
            tracing::info!(%domain, %error, "files: the kinds of a domain's recordings are not read");
            said.unread = true;
        }
    }
    said
}

/// The recordings of each of `domains`, opened by `open` and read by itself, so
/// what is said of one holds nothing of another. One that cannot be opened or
/// read is answered as unread, and the others are listed. `only` those of a kind.
pub fn in_domains(
    domains: &[String],
    only: Option<RecordingsOf>,
    open: impl Fn(&str) -> Result<Files, String>,
) -> Vec<RecordingsInDriveVm> {
    let mut drives = Vec::new();
    for domain in domains {
        let read = open(domain).and_then(|files| {
            files
                .recordings_of(only, PAGE)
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

/// What is answered of one drive.
#[derive(Default)]
struct Page {
    recordings: Vec<DriveRecordingVm>,
    total: usize,
    left_out: Option<Vec<NamedRecordingVm>>,
    of_all: Option<u32>,
}

/// A recording found, before it is known to be on the page.
struct Found {
    vm: DriveRecordingVm,
    /// When, as [`DriveRecordingVm::recorded_at`] is written; `None` is oldest.
    order: Option<String>,
    /// What has to be in its folder for it to be here: names, and their sizes in the
    /// drive.
    files: Vec<(String, Option<u64>)>,
    /// When another program's was heard, where its document is here.
    heard_ms: Option<i64>,
    /// There is a transcript of it.
    transcribed: bool,
    /// The entries of another folder that holds the same recording: a tag on one of those is its, too.
    beside: Vec<String>,
}

/// What each document says, by its content, which always says the same: the list
/// is read once a minute while somebody looks, and most of it is as it was. An
/// entry whose content is asked for is one this device's rows show.
static SAID: LazyLock<Mutex<HashMap<String, Option<Box<OutsideRecording>>>>> =
    LazyLock::new(Mutex::default);

/// How many are kept before they are read anew.
const SAID_MAX: usize = 10_000;

/// What a folder is by the files in it.
enum Holds {
    /// A recording of keeper's own.
    Manifest,
    /// Another program's. `None`: its document is not on this device.
    Outside(Option<Box<OutsideRecording>>),
}

/// `ms` as [`Found::order`] is written, on this device's clock.
fn on_this_clock(ms: i64, offset_minutes: i32) -> String {
    let local = ms.saturating_add(i64::from(offset_minutes) * 60_000);
    let (year, month, day, hour, minute, _) = civil_from_unix_ms(local);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}")
}

fn is_audio(file: &Entry) -> bool {
    file.kind == Kind::File
        && entry_kind(file.kind, file.media_type.as_deref()) == ReadOnlyKind::Audio
}

impl Found {
    fn new(
        id: String,
        folder: String,
        children: &[Entry],
        holds: Holds,
        offset_minutes: i32,
    ) -> Self {
        let name = folder.rsplit('/').next().unwrap_or(&folder);
        let (by_name, title) = said_by(name);
        let (document, outside) = match holds {
            Holds::Manifest => (MANIFEST, None),
            Holds::Outside(outside) => (DOCUMENT, Some(outside)),
        };
        let files = || children.iter().filter(|child| child.kind == Kind::File);
        let manifest = files().find(|file| file.name == document);
        let changed_ms = manifest.and_then(|file| file.mtime_ms);
        let mut media: Vec<&Entry> = files()
            .filter(|file| {
                matches!(
                    entry_kind(file.kind, file.media_type.as_deref()),
                    ReadOnlyKind::Audio | ReadOnlyKind::Video
                )
            })
            .collect();
        let mut order = by_name
            .clone()
            .or_else(|| Some(on_this_clock(changed_ms?, offset_minutes)));
        let (mut title, mut recorded_at) = (title, by_name);
        let mut said = None;
        match outside {
            None => {}
            // The name is its label, not its time and not its title.
            Some(None) => (title, recorded_at) = (Some(name.to_owned()), None),
            Some(Some(one)) => {
                order = Some(on_this_clock(one.recorded_ms, offset_minutes));
                (title, recorded_at) = (one.title.clone(), Some(one.recorded_at.clone()));
                media.retain(|file| file.name == one.audio);
                said = Some(one);
            }
        }
        // Under a session's name for it, or a file's: a person may have transcribed the
        // audio alone.
        let transcribed = files().any(|file| {
            file.name == TRANSCRIPT_JSON
                || media
                    .iter()
                    .any(|media| file.name == format!("{}.{TRANSCRIPT_JSON}", media.name))
        });
        Self {
            heard_ms: said.as_ref().map(|one| one.recorded_ms),
            transcribed,
            beside: Vec::new(),
            files: if media.is_empty() {
                vec![(document.to_owned(), None)]
            } else {
                media
                    .iter()
                    .map(|file| (file.name.clone(), file.size))
                    .collect()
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
                session_id: said.as_ref().map(|one| one.id()),
                duration_ms: said.as_ref().map(|one| one.duration_ms),
                outside: said.map(|one| one.vm(false)),
                folder,
            },
            order,
        }
    }

    /// The entries a node of which speaks for it: its folder's and its sound's, here and beside.
    fn entries(&self) -> impl Iterator<Item = &String> {
        let own = self.vm.media_ids.iter().chain([&self.vm.folder_id]);
        own.chain(&self.beside)
    }

    /// Whether it is one of those asked for. A kind somebody gave its sound is the recording's.
    fn is_of(&self, only: RecordingsOf, kinds: &HashMap<String, HashSet<String>>) -> bool {
        let said = self.entries().filter_map(|id| kinds.get(id)).flatten();
        only.holds(&said.map(String::as_str).collect())
    }

    /// Whether this folder counts of two that hold one recording: the higher
    /// revision, then the newer document, then the path that sorts first.
    fn counts_over(&self, other: &Self) -> bool {
        let age = |one: &Self| {
            let revision = one.vm.outside.as_ref().map(|outside| outside.revision);
            (revision, one.vm.changed_ms)
        };
        (age(self), &other.vm.folder) > (age(other), &self.vm.folder)
    }

    /// Whether every file it needs is a file below `root`, the drive's folder.
    fn is_in(&self, root: &Path) -> bool {
        self.sizes_in(root).all(|(here, _)| here.is_some())
    }

    /// Whether every one of them is the drive's: while a newer audio is on its way, the
    /// one it replaces still lies there under the same name.
    fn is_the_drives_in(&self, root: &Path) -> bool {
        self.sizes_in(root)
            .all(|(here, size)| here.is_some() && (size.is_none() || here == size))
    }

    /// The size each file it needs has below `root`, beside the one in the drive.
    fn sizes_in<'a>(
        &'a self,
        root: &'a Path,
    ) -> impl Iterator<Item = (Option<u64>, Option<u64>)> + 'a {
        self.files.iter().map(move |(name, size)| {
            let here = keeper_paths::lexical_join(root, &format!("{}/{name}", self.vm.folder))
                .ok()
                .and_then(|path| std::fs::metadata(path).ok())
                .filter(std::fs::Metadata::is_file)
                .map(|file| file.len());
            (here, *size)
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
        self.recordings_of(None, limit)
    }

    /// The same, `only` those of a kind: the newest of that kind, however many others are newer.
    ///
    /// # Errors
    ///
    /// Any [`FilesError`] reading which drives the domain has, or what kinds there are.
    pub fn recordings_of(
        &self,
        only: Option<RecordingsOf>,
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
        let kinds = self.recording_kinds()?;
        let mut out = Vec::with_capacity(drives.len());
        for drive in drives {
            // The devices' logs: no person's drive.
            if name_fold(&drive.name) == name_fold(RESERVED_DRIVE) {
                continue;
            }
            let asked = only.map(|only| (only, &kinds));
            let page = self.recordings_in(&drive.name, &nodes, asked, limit);
            let (page, read) = match page {
                Ok(page) => (page, true),
                Err(error) => {
                    tracing::info!(
                        domain = %self.at().domain, drive = %drive.name, %error,
                        "files: a drive's recordings are not read"
                    );
                    (Page::default(), false)
                }
            };
            out.push(RecordingsInDriveVm {
                domain: self.at().domain.clone(),
                profile_id: Some(self.reference(&drive.name).drive_id()),
                recordings: page.recordings,
                total: u32::try_from(page.total).unwrap_or(u32::MAX),
                sorted: !kinds.is_empty(),
                left_out: page.left_out,
                of_all: page.of_all,
                unread: !read
                    || arriving.contains(&drive.name)
                    || self.awaits_file_list(&drive.name)?,
                drive: Some(drive.name),
            });
        }
        Ok(out)
    }

    /// Adds to `said` what kinds this domain's recordings are sorted into, and with `only` the folders it
    /// names: all of that kind, or where silence is hidden the silent ones.
    fn sorted_into(
        &self,
        only: Option<RecordingsOf>,
        said: &mut RecordingsSortedVm,
    ) -> Result<(), FilesError> {
        let kinds = self.recording_kinds()?;
        said.sorted |= !kinds.is_empty();
        let Some(only) = only.filter(|_| !kinds.is_empty()) else {
            return Ok(());
        };
        let nodes = self.folders_of_module(MODULE)?;
        let drives = self.drives()?;
        let arriving = self.drives_pending(&drives)?;
        for drive in drives {
            if name_fold(&drive.name) == name_fold(RESERVED_DRIVE) {
                continue;
            }
            // What has not arrived may be of the kind, too.
            said.unread |= arriving.contains(&drive.name) || self.awaits_file_list(&drive.name)?;
            let found = match self.found_in(&drive.name, &nodes) {
                Ok(found) => found.into_iter(),
                Err(error) => {
                    tracing::info!(
                        domain = %self.at().domain, drive = %drive.name, %error,
                        "files: the kinds of a drive's recordings are not read"
                    );
                    said.unread = true;
                    continue;
                }
            };
            let named = found.filter(|one| one.is_of(only, &kinds) == said.stay);
            said.drives.push(SortedInDriveVm {
                profile_id: self.reference(&drive.name).drive_id(),
                recordings: named.map(|one| one.vm.named()).collect(),
            });
        }
        Ok(())
    }

    /// The recordings another program made in `drive` whose documents are here.
    /// `None` while the drive's rows have not all arrived: what is missing then may
    /// only not be known.
    ///
    /// # Errors
    ///
    /// Any [`FilesError`] reading the drive's rows.
    pub fn arrivals(&self, drive: &str) -> Result<Option<Vec<Arrival>>, FilesError> {
        if !self.rows_are_here(drive)? || self.awaits_graph_nodes()? {
            return Ok(None);
        }
        let nodes = self.folders_of_module(MODULE)?;
        let root = self.local.drive(drive)?.and_then(|row| row.folder);
        let arrival = |one: Found| {
            Some(Arrival {
                here: root
                    .as_deref()
                    .is_some_and(|root| one.is_the_drives_in(root)),
                recorded_ms: one.heard_ms?,
                revision: one.vm.outside.as_ref()?.revision,
                id: one.vm.session_id?,
                folder: one.vm.folder,
                transcribed: one.transcribed,
            })
        };
        let found = self.found_in(drive, &nodes)?;
        Ok(Some(found.into_iter().filter_map(arrival).collect()))
    }

    /// What `folder` of `drive` holds in the drive, whether it is on this device or
    /// not; nothing where the drive has no such folder, and `None` while the drive's
    /// rows have not all arrived.
    ///
    /// # Errors
    ///
    /// Any [`FilesError`] reading the drive's rows.
    pub fn known_holdings(
        &self,
        drive: &str,
        folder: &str,
    ) -> Result<Option<Vec<Holding>>, FilesError> {
        if !self.rows_are_here(drive)? {
            return Ok(None);
        }
        let tree = self.live_tree(drive)?;
        let Some(at) = tree.at(folder)?.filter(|entry| entry.kind == Kind::Dir) else {
            return Ok(Some(Vec::new()));
        };
        let holding = |child: Entry| Holding {
            name: child.name,
            content: child.content_id,
        };
        let children = self.children(&at.id)?;
        Ok(Some(children.into_iter().map(holding).collect()))
    }

    /// Whether this domain has `drive` and all of its rows have arrived.
    fn rows_are_here(&self, drive: &str) -> Result<bool, FilesError> {
        let drives = self.drives()?;
        Ok(drives.iter().any(|one| one.name == drive) && !self.awaits_file_list(drive)?)
    }

    /// The newest `limit` recordings of `drive`, newest first, and how many it
    /// has. `nodes` are the folders of the module's nodes, of every drive.
    fn recordings_in(
        &self,
        drive: &str,
        nodes: &[String],
        asked: Option<(RecordingsOf, &HashMap<String, HashSet<String>>)>,
        limit: usize,
    ) -> Result<Page, FilesError> {
        let mut found = self.found_in(drive, nodes)?;
        found.sort_by(|a, b| (&b.order, &b.vm.folder).cmp(&(&a.order, &a.vm.folder)));
        let (mut left_out, mut of_all) = (None, None);
        if let Some((only, kinds)) = asked {
            of_all = Some(u32::try_from(found.len()).unwrap_or(u32::MAX));
            let (kept, others): (Vec<Found>, Vec<Found>) =
                found.into_iter().partition(|one| one.is_of(only, kinds));
            // Past the page the index is not asked about either.
            let last = (kept.len() > limit)
                .then(|| {
                    kept.get(limit.saturating_sub(1))
                        .map(|one| one.order.clone())
                })
                .flatten();
            let is_near = |one: &Found| last.as_ref().is_none_or(|last| one.order >= *last);
            let others = others.into_iter().filter(is_near);
            left_out = Some(others.map(|one| one.vm.named()).collect());
            found = kept;
        }
        let total = found.len();
        found.truncate(limit);
        let root = self.local.drive(drive)?.and_then(|row| row.folder);
        let page = found
            .into_iter()
            .map(|one| {
                let here = root.as_deref().is_some_and(|root| one.is_in(root));
                let outside = one.vm.outside.clone();
                DriveRecordingVm {
                    here,
                    outside: outside.map(|outside| OutsideRecordingVm { here, ..outside }),
                    ..one.vm
                }
            })
            .collect();
        Ok(Page {
            recordings: page,
            total,
            left_out,
            of_all,
        })
    }

    /// Every recording of `drive`, in no order.
    fn found_in(&self, drive: &str, nodes: &[String]) -> Result<Vec<Found>, FilesError> {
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

        if tops.is_empty() {
            return Ok(Vec::new());
        }
        let top_ids: Vec<String> = tops.iter().map(|(id, _)| id.clone()).collect();
        let mut subtrees = self.recording_subtree_children(&top_ids)?;
        let offset = self.probes.utc_offset_minutes;
        let kept_in: HashSet<String> = tops.iter().map(|(id, _)| id.clone()).collect();
        let mut found: Vec<Found> = Vec::new();
        // Where in `found` a recording from elsewhere is, by its id.
        let mut known: HashMap<String, usize> = HashMap::new();
        let mut read = HashSet::new();
        let mut pending: Vec<(String, String, usize)> = tops
            .into_iter()
            .map(|(id, path)| (id, path, 0usize))
            .collect();
        while let Some((id, path, depth)) = pending.pop() {
            if !read.insert(id.clone()) {
                continue;
            }
            let children = match subtrees.remove(&id) {
                Some(children) => children,
                None if depth <= keeper_files_api::MAX_DEPTH => Vec::new(),
                None => self.children(&id)?,
            };
            let holds = match kept_in.contains(&id) {
                true => None,
                false => self.recording_in(&children)?,
            };
            if let Some(holds) = holds {
                let one = Found::new(id, path, &children, holds, offset);
                match one.vm.session_id.clone().map(|id| known.entry(id)) {
                    Some(Slot::Occupied(at)) => {
                        let there = &mut found[*at.get()];
                        let mut one = one;
                        if one.counts_over(there) {
                            std::mem::swap(there, &mut one);
                        }
                        there.beside.extend(one.entries().cloned());
                    }
                    Some(Slot::Vacant(at)) => {
                        at.insert(found.len());
                        found.push(one);
                    }
                    None => found.push(one),
                }
                continue;
            }
            for child in children {
                if child.kind == Kind::Dir && !child.name.starts_with('.') {
                    let below = keeper_paths::lexical_join(Path::new(&path), &child.name)
                        .ok()
                        .and_then(|joined| joined.to_str().map(str::to_owned))
                        .ok_or_else(|| FilesError::Row(format!("entry {}", child.id)))?;
                    pending.push((child.id, below, depth + 1));
                }
            }
        }

        Ok(found)
    }

    /// What recording a folder with these `children` holds, if it holds one. A
    /// document from elsewhere counts with an audio file beside it, and where it is
    /// on this device it has to be one, of that very file.
    fn recording_in(&self, children: &[Entry]) -> Result<Option<Holds>, FilesError> {
        let file = |name: &str| {
            children
                .iter()
                .find(|child| child.kind == Kind::File && child.name == name)
        };
        if file(MANIFEST).is_some() {
            return Ok(Some(Holds::Manifest));
        }
        let Some(document) = file(DOCUMENT).filter(|_| children.iter().any(is_audio)) else {
            return Ok(None);
        };
        let (Some(content), Some(size)) = (document.content_id.as_deref(), document.size) else {
            return Ok(None);
        };
        if size > MAX_DOCUMENT {
            return Ok(None);
        }
        let Some(said) = self.said_by_document(&document.id, content, size) else {
            return Ok(Some(Holds::Outside(None)));
        };
        Ok(said
            .filter(|one| file(&one.audio).is_some_and(is_audio))
            .map(|one| Holds::Outside(Some(one))))
    }

    /// What the document `entry` with this content says: `None` while it is not on
    /// this device, and `Some(None)` when it is no recording. One that cannot be
    /// read is not here, so that it hides none of the others.
    fn said_by_document(
        &self,
        entry: &str,
        content: &str,
        size: u64,
    ) -> Option<Option<Box<OutsideRecording>>> {
        let said = || SAID.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = said().get(content) {
            return Some(known.clone());
        }
        let bytes = match self.held_bytes(entry, content, size) {
            Ok(bytes) => bytes?,
            Err(error) => {
                tracing::debug!(%error, "files: a recording's document is not read");
                return None;
            }
        };
        let one = match parse(&bytes) {
            Parsed::Recording(one) => Some(one),
            Parsed::Other | Parsed::Unreadable => None,
        };
        let mut said = said();
        if said.len() >= SAID_MAX {
            said.clear();
        }
        said.insert(content.to_owned(), one.clone());
        Some(one)
    }

    /// What kind each recording is that somebody or something has sorted, by the entry of its folder or
    /// of its sound. A replica without graph rows has none.
    fn recording_kinds(&self) -> Result<HashMap<String, HashSet<String>>, FilesError> {
        let rows = match self.source.replica.query(
            "SELECT r.entry_id AS entry_id, t.text AS text FROM kg_tags t \
             JOIN kg_node_tags nt ON nt.tag_id = t.id AND nt.graph = t.graph \
             JOIN kg_nodes n ON n.id = nt.node_id AND n.graph = nt.graph \
             JOIN kg_file_refs r ON r.node_id = n.id AND r.graph = n.graph \
             WHERE t.graph = ? AND substr(t.text, 1, ?) = ? \
             AND n.lifecycle = 'active' AND n.merged_into_id IS NULL",
            &[json!(self.at().domain), json!(KIND.len()), json!(KIND)],
        ) {
            Ok(rows) => rows,
            Err(error) if crate::graph::absent_table(&error) => return Ok(HashMap::new()),
            Err(error) => return Err(error.into()),
        };
        let mut kinds: HashMap<String, HashSet<String>> = HashMap::new();
        for row in rows {
            let said = |key: &str| row.get(key).and_then(Value::as_str);
            if let (Some(entry), Some(text)) = (said("entry_id"), said("text")) {
                kinds
                    .entry(entry.to_owned())
                    .or_default()
                    .insert(text[KIND.len()..].to_owned());
            }
        }
        Ok(kinds)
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

    /// What another program says of a recording.
    fn document(changes: &Value) -> Vec<u8> {
        let mut one = json!({
            "schema": "keeper.recording.v1", "source": "omi", "source_id": "one",
            "revision": 1, "audio": "audio.mp3",
            "recorded_at": "2026-12-21T09:05:00+02:00",
            "ended_at": "2026-12-21T09:25:00+02:00",
            "duration_ms": 1_200_000, "time_quality": "good",
            "device": { "name": "Omi", "model": "Omi CV 1" }, "overlaps": [],
        });
        for (key, value) in changes.as_object().expect("keys") {
            one[key] = value.clone();
        }
        one.to_string().into_bytes()
    }

    impl World {
        /// Another program's recording at `folder`: its audio and its document,
        /// whose bytes it answers.
        fn outside(&self, folder: &str, changes: &Value) -> Vec<u8> {
            let id = Self::folders(&self.server, &self.kept, folder);
            self.file(&id, "audio.mp3", 'b', 4_000);
            let bytes = document(changes);
            self.server
                .create_file("owner", &id, DOCUMENT, &content(&bytes), bytes.len() as u64);
            bytes
        }
    }

    fn content(bytes: &[u8]) -> String {
        use sha2::{Digest as _, Sha256};
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    impl Device {
        /// `bytes` as they are kept once they were fetched.
        fn holds(&self, bytes: &[u8]) {
            let path = self.files.cache().path(&content(bytes)).expect("a path");
            fs::create_dir_all(path.parent().expect("parent")).expect("folders");
            fs::write(path, bytes).expect("write");
        }
    }

    /// E13-REQ-01, E13-REQ-02: all that is said of it is its document's, whatever
    /// its folder is called, and it stands among the others by its own moment.
    #[test]
    fn a_recording_from_elsewhere_is_listed_as_its_document_says() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        world.record(&world.kept, "2026/2026-12-22 1403 after");
        world.record(&world.kept, "2026/2026-12-20 0905 before");
        let bytes = world.outside("2026/2024-01-01 0000 omi", &json!({ "audio_sha256": "ab" }));
        let device = device(&world, "alpha");
        device.holds(&bytes);
        let asked = device.replica.requests();
        let read = device.read();
        assert_eq!(
            folders(&read),
            [
                "media/recordings/2026/2026-12-22 1403 after",
                "media/recordings/2026/2024-01-01 0000 omi",
                "media/recordings/2026/2026-12-20 0905 before",
            ]
        );
        let one = &read.recordings[1];
        assert_eq!(
            one.recorded_at.as_deref(),
            Some("2026-12-21T09:05:00+02:00")
        );
        assert_eq!(
            (one.duration_ms, one.title.as_deref()),
            (Some(1_200_000), None)
        );
        assert_eq!(one.session_id.as_deref(), Some("outside.omi.one"));
        let said = |here| OutsideRecordingVm {
            source: "omi".to_owned(),
            device: Some("Omi".to_owned()),
            time_uncertain: false,
            revision: 1,
            here,
        };
        assert_eq!(
            (one.here, one.outside.as_ref()),
            (false, Some(&said(false)))
        );
        assert_eq!(read.recordings[0].outside, None);
        device.put_on_disk(&format!("{KEPT}/2026/2024-01-01 0000 omi/audio.mp3"));
        let read = device.read();
        let one = &read.recordings[1];
        assert_eq!((one.here, one.outside.as_ref()), (true, Some(&said(true))));
        assert_eq!(device.replica.requests(), asked);
    }

    /// E13-REQ-04: what is asked before one is transcribed by itself. A transcript in
    /// the drive counts wherever it was made, under the folder's name or the audio's.
    #[test]
    fn an_arrival_says_whether_its_audio_is_here_and_whether_it_has_a_transcript() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        world.record(&world.kept, "2026/2026-12-22 1403 own");
        let held = [
            world.outside("2026/a", &json!({ "revision": 3 })),
            world.outside("2026/b", &json!({ "source_id": "two" })),
            world.outside("2026/c", &json!({ "source_id": "three" })),
        ];
        world.outside("2026/d", &json!({ "source_id": "not-here-yet" }));
        for (folder, name) in [
            ("2026/b", TRANSCRIPT_JSON),
            ("2026/c", "audio.mp3.transcript.json"),
        ] {
            let id = World::folders(&world.server, &world.kept, folder);
            world.file(&id, name, 'c', 50);
        }
        let device = device(&world, "alpha");
        for bytes in &held {
            device.holds(bytes);
        }
        // The audio of the revision before lies there until the new one has come.
        device.put_on_disk(&format!("{KEPT}/2026/a/audio.mp3"));
        let arrivals = || {
            let read = device.files.arrivals("alpha").expect("read");
            let mut read = read.expect("known");
            read.sort_by(|one, other| one.folder.cmp(&other.folder));
            read
        };
        assert!(!arrivals()[0].here);
        let audio = format!("{KEPT}/2026/a/audio.mp3");
        fs::write(device.folder.path().join(audio), vec![0; 4_000]).expect("write");
        let read = arrivals();
        assert_eq!(
            read.iter()
                .map(|one| (one.id.as_str(), one.revision, one.here, one.transcribed))
                .collect::<Vec<_>>(),
            [
                ("outside.omi.one", 3, true, false),
                ("outside.omi.two", 1, false, true),
                ("outside.omi.three", 1, false, true),
            ]
        );
        assert_eq!(read[0].folder, format!("{KEPT}/2026/a"));
        assert_eq!(
            Some(read[0].recorded_ms),
            keeper_paths::epoch_ms_from_rfc3339("2026-12-21T09:05:00+02:00")
        );
        // A drive this device does not know, and one whose rows are on their way.
        assert_eq!(device.files.arrivals("beta").expect("read"), None);
        world.server.create_drive("owner", "late");
        device.replica.pull();
        assert_eq!(device.files.arrivals("late").expect("read"), None);
        assert_eq!(device.files.known_holdings("late", "").expect("read"), None);
    }

    /// `arrivals` and `known_holdings` return `None` when the drive's
    /// `files_entries` grant is revoked or arriving in parts, and `arrivals`
    /// also returns `None` when `kg_nodes` is revoked — never returning
    /// `Some([])` so transcripts on disk are never deleted.
    #[test]
    fn arrivals_and_holdings_return_none_when_file_list_or_graph_nodes_are_revoked_or_partial() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let _ = world.outside("2026/a", &json!({ "revision": 1 }));
        let device = device(&world, "alpha");
        let folder = format!("{KEPT}/2026/a");
        assert!(device.files.arrivals("alpha").expect("baseline").is_some());
        assert!(device
            .files
            .known_holdings("alpha", &folder)
            .expect("baseline")
            .is_some());

        let drive_unit = keeper_ports::Unit::of(
            crate::DRIVE_VARIABLE,
            &keeper_files_api::ids::drive_key("alpha", "alpha"),
        );
        let graph_unit = keeper_ports::Unit::of(crate::graph::GRAPH_VARIABLE, "alpha");

        // 1. Revoked `files_drive` (even with rows still present in SQLite).
        device.replica.revoke(drive_unit.clone());
        assert_eq!(device.files.arrivals("alpha").expect("revoked drive"), None);
        assert_eq!(
            device
                .files
                .known_holdings("alpha", &folder)
                .expect("revoked drive"),
            None
        );

        // 2. Partial `files_drive`.
        device.replica.come_in_parts(&drive_unit, false);
        assert_eq!(device.files.arrivals("alpha").expect("partial drive"), None);
        assert_eq!(
            device
                .files
                .known_holdings("alpha", &folder)
                .expect("partial drive"),
            None
        );

        // 3. `files_drive` restored whole, but `kg_nodes` revoked.
        device.replica.come_in_parts(&drive_unit, true);
        device.replica.pull();
        device.replica.revoke(graph_unit.clone());
        assert_eq!(
            device.files.arrivals("alpha").expect("revoked kg_nodes"),
            None
        );
        assert!(device
            .files
            .known_holdings("alpha", &folder)
            .expect("holdings need only files_entries")
            .is_some());

        // 4. `kg_nodes` restored whole.
        device.replica.come_in_parts(&graph_unit, true);
        device.replica.pull();
        assert!(device.files.arrivals("alpha").expect("restored").is_some());
    }

    #[test]
    fn a_folders_holdings_are_the_drives_and_not_this_disks() {
        let world = World::new("alpha");
        let folder = World::folders(&world.server, &world.kept, "2026/a");
        world.file(&folder, TRANSCRIPT_JSON, 'c', 50);
        World::folders(&world.server, &folder, "more");
        let device = device(&world, "alpha");
        device.put_on_disk(&format!("{KEPT}/2026/a/audio.mp3"));
        let holds = |folder: &str| {
            let holds = device.files.known_holdings("alpha", folder).expect("read");
            let mut holds: Vec<_> = holds
                .expect("known")
                .into_iter()
                .map(|one| (one.name, one.content))
                .collect();
            holds.sort();
            holds
        };
        assert_eq!(
            holds(&format!("{KEPT}/2026/a")),
            [
                ("more".to_owned(), None),
                (
                    TRANSCRIPT_JSON.to_owned(),
                    Some(format!("sha256:{}", "c".repeat(64)))
                ),
            ]
        );
        assert_eq!(holds(&format!("{KEPT}/2026/gone")), []);
    }

    /// Before its document is here nothing is made of its folder's name.
    #[test]
    fn a_recording_whose_document_is_not_here_is_called_as_its_folder_is() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        world.outside("2026/2026-12-21 0705 omi", &json!({ "source_id": "far" }));
        let read = device(&world, "alpha").read();
        let one = &read.recordings[0];
        assert_eq!(one.title.as_deref(), Some("2026-12-21 0705 omi"));
        assert_eq!(
            (one.recorded_at.as_deref(), one.outside.as_ref()),
            (None, None)
        );
        assert!(!one.here);
    }

    /// E13-REQ-03.
    #[test]
    fn a_folder_without_a_whole_recording_from_elsewhere_is_none() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let held = [
            world.outside("2026/other", &json!({ "schema": "keeper.recording.v2" })),
            // The audio it names is not the one beside it.
            world.outside("2026/another", &json!({ "audio": "talk.mp3" })),
            world.outside("2026/.building-one", &json!({ "source_id": "two" })),
        ];
        let silent = World::folders(&world.server, &world.kept, "2026/silent");
        world.file(&silent, DOCUMENT, 'd', 300);
        let unsaid = World::folders(&world.server, &world.kept, "2026/unsaid");
        world.file(&unsaid, "audio.mp3", 'e', 300);
        let device = device(&world, "alpha");
        for bytes in &held {
            device.holds(bytes);
        }
        assert_eq!(folders(&device.read()), Vec::<&str>::new());
    }

    /// INV-2.
    #[test]
    fn two_folders_of_one_recording_are_one_of_the_higher_revision() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let held = [
            world.outside("2026/a", &json!({ "revision": 2 })),
            world.outside("2026/b", &json!({})),
            world.outside("2026/c", &json!({ "source": "omi-cloud" })),
        ];
        let device = device(&world, "alpha");
        for bytes in &held {
            device.holds(bytes);
        }
        let read = device.read();
        assert_eq!(read.total, 2);
        let mut read = folders(&read);
        read.sort_unstable();
        assert_eq!(read, ["media/recordings/2026/a", "media/recordings/2026/c"]);
    }

    /// A device set up before there were any keeps their documents too.
    #[test]
    fn a_device_that_keeps_every_manifest_keeps_every_document() {
        let world = World::new("alpha");
        let device = device(&world, "alpha");
        let keeps = |path: &str| device.files.keeps_path("alpha", path).expect("asked");
        let document = format!("{KEPT}/2026/one/{DOCUMENT}");
        assert!(!keeps(&document));
        let rules = [format!("{KEPT}/**/{MANIFEST}"), "notes/**".to_owned()];
        device.files.set_pin_rules("alpha", &rules).expect("rules");
        assert!(keeps(&document));
        assert!(!keeps(&format!("{KEPT}/2026/one/audio.mp3")));
        assert!(!keeps(&format!("elsewhere/one/{DOCUMENT}")));
        assert_eq!(
            device
                .files
                .local_store()
                .pin_rules("alpha")
                .expect("rules"),
            rules,
            "what a person sees of their rules stays as it is"
        );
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
        let read = in_domains(&domains, None, |domain| {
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

    /// Asked for one kind it answers the newest of that kind, though many others are newer.
    #[test]
    fn asked_for_one_kind_it_looks_past_the_others() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let sorted = |day: u32, kinds: &[&str]| {
            let folder = world.record(&world.kept, &format!("2026/2026-12-{day} 0905 one"));
            let node = world.server.bind_node(&folder, "Collection", "One");
            for kind in kinds {
                world.server.tag_node(&node, kind);
            }
            folder
        };
        let plain = device(&world, "alpha");
        assert!(!plain.read().sorted);
        sorted(10, &["recording/conversation"]);
        sorted(11, &["recording/conversation", "recording/uncertain"]);
        sorted(12, &["recording/silence"]);
        sorted(13, &["recording/self", "work"]);
        // Nobody has sorted this one, and of that one somebody tagged the sound.
        sorted(14, &[]);
        let by_sound = world.record(&world.kept, "2026/2026-12-15 0905 one");
        let entries = world.server.entries();
        let sound = entries
            .iter()
            .find(|entry| entry.parent_id == by_sound && entry.name.starts_with("audio"))
            .expect("a sound");
        let node = world.server.bind_node(&sound.id, "Resource", "Sound");
        world.server.tag_node(&node, "recording/silence");
        sorted(16, &["recording/silence"]);

        let files = device(&world, "alpha").files;
        let day = |folder: &str| folder[folder.len() - 11..folder.len() - 9].to_owned();
        let days = |only, limit| {
            let mut read = files.recordings_of(only, limit).expect("read");
            let one = read.remove(0);
            assert!(one.sorted);
            let listed: Vec<String> = folders(&one).iter().map(|f| day(f)).collect();
            let left: Option<Vec<String>> = one
                .left_out
                .map(|left| left.iter().map(|one| day(&one.folder)).collect());
            (listed.join(" "), one.total, left.map(|left| left.join(" ")))
        };
        let left = |days: &str| Some(days.to_owned());
        assert_eq!(days(None, 2), ("16 15".to_owned(), 7, None));
        assert_eq!(
            days(Some(RecordingsOf::Conversation), PAGE),
            ("11 10".to_owned(), 2, left("16 15 14 13 12"))
        );
        // Of a page that is cut, only what is as new as it.
        assert_eq!(
            days(Some(RecordingsOf::Conversation), 1),
            ("11".to_owned(), 2, left("16 15 14 13 12"))
        );
        assert_eq!(
            days(Some(RecordingsOf::Spoken), 2),
            ("14 13".to_owned(), 4, left("16 15"))
        );
        assert_eq!(
            days(Some(RecordingsOf::Own), PAGE),
            ("13".to_owned(), 1, left("16 15 14 12 11 10"))
        );
        assert_eq!(days(Some(RecordingsOf::Monologue), PAGE).1, 0);

        // The same for the index on this disk, by folder and of every one: which stay, or which go.
        let domains = ["alpha".to_owned()];
        let state = TempDir::new().expect("state");
        let sorted_by = |only| {
            sorted_in_domains(&domains, only, |_| {
                Ok(opened(&world, "alpha", state.path()).1)
            })
        };
        let told = |only| {
            let said = sorted_by(Some(only));
            assert!(said.sorted && !said.unread);
            let [drive] = said.drives.as_slice() else {
                panic!("one drive");
            };
            assert_eq!(drive.profile_id, files.reference("alpha").drive_id());
            let named = drive.recordings.iter();
            let mut days: Vec<String> = named.map(|one| day(&one.folder)).collect();
            days.sort();
            (said.stay, days.join(" "))
        };
        let folders = |days: &str| days.to_owned();
        assert_eq!(told(RecordingsOf::Conversation), (true, folders("10 11")));
        assert_eq!(told(RecordingsOf::Spoken), (false, folders("12 15 16")));
        assert_eq!(sorted_by(None).drives, []);
        assert!(sorted_in_domains(&domains, None, |_| Err("closed".to_owned())).unread);
    }

    /// What a node says counts while the node stands, and a person's word for what is heard over silence.
    #[test]
    fn silence_hides_only_what_nothing_contradicts() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let entry = |parent: &str, name: &str| {
            let entries = world.server.entries();
            let found = entries
                .iter()
                .find(|e| e.parent_id == parent && e.name == name);
            found.expect("an entry").id.clone()
        };
        let tagged = |id: &str, kind: &str, tag: &str| {
            let node = world.server.bind_node(id, kind, "One");
            world.server.tag_node(&node, tag);
            node
        };
        let put_away = world.record(&world.kept, "2026/2026-12-10 0905 one");
        let node = tagged(&put_away, "Collection", "recording/silence");
        world.server.set_node_lifecycle(&node, "archived");
        let heard = world.record(&world.kept, "2026/2026-12-11 0905 one");
        tagged(&heard, "Collection", "recording/silence");
        tagged(
            &entry(&heard, "audio-0000.m4a"),
            "Resource",
            "recording/conversation",
        );
        let silent = world.record(&world.kept, "2026/2026-12-12 0905 one");
        tagged(&silent, "Collection", "recording/silence");

        let files = device(&world, "alpha").files;
        let spoken = files
            .recordings_of(Some(RecordingsOf::Spoken), PAGE)
            .expect("read");
        assert_eq!(
            folders(&spoken[0]),
            [
                "media/recordings/2026/2026-12-11 0905 one",
                "media/recordings/2026/2026-12-10 0905 one",
            ]
        );
        assert_eq!((spoken[0].total, spoken[0].of_all), (2, Some(3)));
        let talks = files
            .recordings_of(Some(RecordingsOf::Conversation), PAGE)
            .expect("read");
        assert_eq!(
            folders(&talks[0]),
            ["media/recordings/2026/2026-12-11 0905 one"]
        );
    }

    /// A drive that cannot be read says so, and the kinds of the others are told all the same.
    #[test]
    fn the_kinds_of_a_drive_that_cannot_be_read_are_said_to_be_missing() {
        let world = World::new("alpha");
        world.node(&world.kept, MODULE);
        let folder = world.record(&world.kept, "2026/2026-12-20 0905 first");
        let node = world.server.bind_node(&folder, "Collection", "One");
        world.server.tag_node(&node, "recording/conversation");
        let second = world.server.create_drive("owner", "another");
        let sound = world.server.mkdir("owner", &second, "sound");
        let state = TempDir::new().expect("state");
        let domains = ["alpha".to_owned()];
        let said = |broken: bool| {
            sorted_in_domains(&domains, Some(RecordingsOf::Conversation), |_| {
                let (replica, files) = opened(&world, "alpha", state.path());
                let mut roles = DriveRoles::default();
                roles.set(roles::RECORDINGS, "sound").expect("a role");
                files
                    .local_store()
                    .set_roles("another", &roles)
                    .expect("roles");
                let sound = sound.clone();
                replica.listen(move |sql, params| {
                    let asked =
                        sql.contains("parent_id = ?") && params.first() == Some(&json!(sound));
                    match broken && asked {
                        true => Err(ReplicaError::Client("no such page".to_owned())),
                        false => Ok(()),
                    }
                });
                Ok(files)
            })
        };
        assert!(!said(false).unread);
        let broken = said(true);
        assert!(broken.unread);
        let named: Vec<_> = broken
            .drives
            .iter()
            .flat_map(|drive| &drive.recordings)
            .collect();
        assert_eq!(named.len(), 1);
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
        let found = |name: &str, mtime| {
            let children = [entry(mtime)];
            Found::new(
                "f".to_owned(),
                name.to_owned(),
                &children,
                Holds::Manifest,
                60,
            )
        };
        // 2026-12-22 13:03 UTC, an hour behind this device's clock.
        let loose = found("rec/harbor-walk", Some(1_797_944_580_000));
        assert_eq!(loose.order.as_deref(), Some("2026-12-22T14:03"));
        assert_eq!(loose.vm.recorded_at, None);
        assert_eq!(loose.vm.title.as_deref(), Some("harbor-walk"));
        assert_eq!(found("rec/harbor-walk", None).order, None);
    }
}
