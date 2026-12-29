//! Read-only root presentation and freshness rules for shadowed drives.
//!
//! A domain whose `files_writes` is `shadow` is shown as a read-only root
//! beside its git-synced folder until cutover. Write verdicts and freshness
//! sentences are decided here in Rust so the webview renders without deciding.

use keeper_files_api::view::{DriveVm, Freshness, RunResult};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::unsent::{Look, Waits};
use crate::{Files, FilesError};

/// A domain's `files_writes` setting as `keeper-files` needs it.
///
/// The caller maps discovery's field into this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Writes {
    /// The drive is a read-only shadow copy of a git repository.
    Shadow,
    /// The drive accepts writes directly.
    Open,
}

impl From<keeper_accounts_api::FilesWrites> for Writes {
    fn from(writes: keeper_accounts_api::FilesWrites) -> Self {
        match writes {
            keeper_accounts_api::FilesWrites::Shadow => Writes::Shadow,
            keeper_accounts_api::FilesWrites::Open => Writes::Open,
        }
    }
}

/// Whether an entry may be changed here, and why not.
///
/// The pane renders this verdict directly without deciding policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WriteVerdict {
    /// Whether entries in this drive may be changed here.
    pub writable: bool,
    /// Plain-English explanation shown when writes are refused.
    pub reason: Option<String>,
}

/// Explanation shown when a drive is read-only because git remains the source of truth.
pub const SHADOW_REASON: &str = "This drive is a read-only copy of its git repository. Change it in the git-synced folder; the copy follows on its next update.";

/// Decides whether a drive with the given `files_writes` value accepts writes.
///
/// `Shadow` or an unknown value (`None`, closed by default) is not writable and
/// carries [`SHADOW_REASON`]; `Some(Writes::Open)` is writable with no reason.
#[must_use]
pub fn write_verdict(writes: Option<Writes>) -> WriteVerdict {
    match writes {
        Some(Writes::Open) => WriteVerdict {
            writable: true,
            reason: None,
        },
        Some(Writes::Shadow) | None => WriteVerdict {
            writable: false,
            reason: Some(SHADOW_REASON.to_owned()),
        },
    }
}

/// What a person reads where a file's content is neither here nor to be had now.
pub const NOT_HERE_SENTENCE: &str =
    "This file is not on this device yet, and its server cannot be reached.";

/// Why a file could not be brought here, in words for its reader.
#[must_use]
pub fn not_brought(error: &FilesError) -> String {
    match error {
        FilesError::Offline(_) => NOT_HERE_SENTENCE.to_owned(),
        FilesError::Replica(error) if crate::command::unreachable(error) => {
            NOT_HERE_SENTENCE.to_owned()
        }
        error => error.to_string(),
    }
}

/// One cadence period in milliseconds; a copy is stale after two (NFR-E118-3).
pub const PERIOD_MS: i64 = 24 * 3600 * 1000;

/// Derived freshness state for a shadowed drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FreshnessState {
    /// No import run has been recorded yet.
    Never,
    /// An import run is currently in progress within the freshness window.
    Updating,
    /// The latest import succeeded within the freshness window.
    Current,
    /// More than two cadence periods have passed without a fresh import.
    Stale,
    /// The latest import run failed.
    Failed,
}

/// Sentence shown when no git import has run yet.
pub const NEVER_SENTENCE: &str = "This copy has not been updated from git yet.";

/// Sentence shown when the copy has not been updated for more than two periods.
pub const STALE_SENTENCE: &str =
    "This copy may be out of date: it has not been updated from git for more than two days.";

/// Sentence shown when the most recent git import failed.
pub const FAILED_SENTENCE: &str =
    "The last update from git failed; this copy shows the drive as of its last good update.";

/// What a read-only root shows about its freshness.
///
/// Carries the git commit time of the copy (`as_of_ms`), the derived state, and
/// a sentence for [`FreshnessState::Never`], [`FreshnessState::Stale`], and
/// [`FreshnessState::Failed`] (`None` for [`FreshnessState::Current`] and
/// [`FreshnessState::Updating`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FreshnessVm {
    /// Timestamp of the imported git commit (`last_commit_time_ms`).
    #[ts(type = "number | null")]
    pub as_of_ms: Option<i64>,
    /// Derived freshness state.
    pub state: FreshnessState,
    /// Explanatory sentence when the state is `Never`, `Stale`, or `Failed`.
    pub sentence: Option<String>,
}

/// Derives the freshness view model for a domain at `now_ms`.
///
/// If there is no `last_run`, the state is [`FreshnessState::Never`]. If the
/// last run failed, the state is [`FreshnessState::Failed`]. Otherwise the
/// reference time is `ended_at_ms` (falling back to `started_at_ms`) when `Ok`,
/// or `started_at_ms` when `Running`; if `now_ms - reference > 2 * PERIOD_MS`,
/// the state is [`FreshnessState::Stale`], otherwise `Running` maps to
/// [`FreshnessState::Updating`] and `Ok` maps to [`FreshnessState::Current`].
#[must_use]
pub fn freshness_vm(freshness: &Freshness, now_ms: i64) -> FreshnessVm {
    let state = match &freshness.last_run {
        None => FreshnessState::Never,
        Some(run) => match run.result {
            RunResult::Failed => FreshnessState::Failed,
            RunResult::Ok => {
                let reference = run.ended_at_ms.unwrap_or(run.started_at_ms);
                if now_ms.saturating_sub(reference) > 2 * PERIOD_MS {
                    FreshnessState::Stale
                } else {
                    FreshnessState::Current
                }
            }
            RunResult::Running => {
                if now_ms.saturating_sub(run.started_at_ms) > 2 * PERIOD_MS {
                    FreshnessState::Stale
                } else {
                    FreshnessState::Updating
                }
            }
        },
    };

    let sentence = match state {
        FreshnessState::Never => Some(NEVER_SENTENCE.to_owned()),
        FreshnessState::Stale => Some(STALE_SENTENCE.to_owned()),
        FreshnessState::Failed => Some(FAILED_SENTENCE.to_owned()),
        FreshnessState::Current | FreshnessState::Updating => None,
    };

    FreshnessVm {
        as_of_ms: freshness.last_commit_time_ms,
        state,
        sentence,
    }
}

fn offline_freshness_vm() -> FreshnessVm {
    FreshnessVm {
        as_of_ms: None,
        state: FreshnessState::Current,
        sentence: None,
    }
}

/// The read-only root of one shadowed drive: the drive, the verdict every entry
/// carries, and freshness.
#[allow(clippy::module_name_repetitions)]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyRoot {
    /// The drive metadata.
    pub drive: DriveVm,
    /// The write verdict carried by every entry under this root.
    pub write: WriteVerdict,
    /// The freshness view model for the domain.
    pub freshness: FreshnessVm,
}

impl Files {
    /// Reads `files.freshness` for this domain (`{version: 1, domain}`) and
    /// parses it into [`Freshness`].
    ///
    /// # Errors
    ///
    /// Returns any transport or read error from `files.freshness`, or
    /// `FilesError::Row("files.freshness: <err>")` if the payload cannot be
    /// deserialized into [`Freshness`].
    pub fn freshness(&self) -> Result<Freshness, FilesError> {
        let raw = self.read(
            "files.freshness",
            json!({ "version": 1, "domain": self.at().domain.as_str() }),
        )?;
        serde_json::from_value(raw)
            .map_err(|err| FilesError::Row(format!("files.freshness: {err}")))
    }

    /// Returns one [`ReadOnlyRoot`] per drive of this domain when `writes` is
    /// not `Some(Writes::Open)`, or an empty list for an open domain.
    ///
    /// Calls [`Files::freshness`] once and attaches the resulting freshness and
    /// write verdict to each drive.
    ///
    /// # Errors
    ///
    /// Returns any error from [`Files::freshness`] or [`Files::drives`].
    pub fn read_only_roots(
        &self,
        writes: Option<Writes>,
        now_ms: i64,
    ) -> Result<Vec<ReadOnlyRoot>, FilesError> {
        if writes == Some(Writes::Open) {
            return Ok(Vec::new());
        }
        let verdict = write_verdict(writes);
        let freshness = freshness_vm(&self.freshness()?, now_ms);
        let drives = self.person_drives()?;
        Ok(drives
            .into_iter()
            .map(|drive| ReadOnlyRoot {
                drive,
                write: verdict.clone(),
                freshness: freshness.clone(),
            })
            .collect())
    }
}

/// Custom URI scheme used to serve read-only drive files to the webview.
pub const FILE_SCHEME: &str = "keeper-hq-file";

const FILE_HOST: &str = "file";

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'%' {
            let hi = hex_value(*bytes.get(i + 1)?)?;
            let lo = hex_value(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(byte);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn starts_with_ignore_ascii_case(value: &str, prefix: &str) -> bool {
    value
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// What a read-only file URL names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUrl {
    /// The domain.
    pub domain: String,
    /// The file's entry in it.
    pub entry_id: String,
    /// An older content of the file; `None` is what it holds now.
    pub content_id: Option<String>,
}

/// Parses a read-only file URL.
///
/// Accepts `keeper-hq-file://file/<domain>/<entryId>`, for an older version
/// followed by `/<the 64 hex digits of its content id>`, as well as `http` and
/// `https` localhost spellings, ignoring any query string or fragment.
pub fn parse_file_url(raw: &str) -> Option<FileUrl> {
    let before_fragment = raw.split_once('#').map_or(raw, |(head, _)| head);
    let clean = before_fragment
        .split_once('?')
        .map_or(before_fragment, |(head, _)| head);

    let after_origin = clean
        .strip_prefix(FILE_SCHEME)
        .and_then(|rest| rest.strip_prefix("://"))
        .or_else(|| {
            clean
                .strip_prefix("http://")
                .or_else(|| clean.strip_prefix("https://"))
                .and_then(|rest| rest.strip_prefix(FILE_SCHEME))
                .and_then(|rest| rest.strip_prefix(".localhost/"))
        })?;

    let segments = after_origin
        .strip_prefix(FILE_HOST)
        .and_then(|rest| rest.strip_prefix('/'))?;

    let (raw_domain, raw_entry) = segments.split_once('/')?;
    let (raw_entry_id, content_id) = match raw_entry.split_once('/') {
        None => (raw_entry, None),
        Some((entry, hex)) => {
            let content_id = format!("sha256:{hex}");
            if !keeper_files_api::ids::is_content_id(&content_id) {
                return None;
            }
            (entry, Some(content_id))
        }
    };

    let domain = percent_decode(raw_domain)?;
    if domain.is_empty()
        || !domain
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }

    let entry_id = percent_decode(raw_entry_id)?;
    if entry_id.is_empty()
        || !entry_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }

    Some(FileUrl {
        domain,
        entry_id,
        content_id,
    })
}

/// The label a drive root shows: its domain and its name, so two domains'
/// drives of one name (`main`) are told apart, and a read-only copy says so
/// (`tgdrive · main · read-only copy`; an open drive `makidrive · maki`).
#[must_use]
pub fn drive_label(domain: &str, drive: &str, writes: Option<Writes>) -> String {
    if writes == Some(Writes::Open) {
        format!("{domain} · {drive}")
    } else {
        format!("{domain} · {drive} · read-only copy")
    }
}

/// What an empty folder of a drive says: a writable one also says how files
/// get in, as far as this device offers it (the chooser, and a drop on a
/// desktop); a read-only one only that it is empty.
#[must_use]
pub fn empty_sentence(root: bool, writes: Option<Writes>) -> String {
    let what = if root { "drive" } else { "folder" };
    let invite = match (
        writes == Some(Writes::Open),
        crate::organise::PICKER_GIVES_PATHS,
        crate::organise::DROP_GIVES_PATHS,
    ) {
        (true, true, true) => " Upload files or drop them here.",
        (true, true, false) => " Upload files here.",
        _ => "",
    };
    format!("This {what} is empty.{invite}")
}

/// High-level entry kind shown in the read-only file browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ReadOnlyKind {
    /// Directory entry.
    Folder,
    /// Image file entry.
    Image,
    /// Video file entry.
    Video,
    /// Audio file entry.
    Audio,
    /// Generic non-media file entry.
    File,
}

/// Maps a stored entry kind and optional media type to a [`ReadOnlyKind`].
///
/// Directories map to [`ReadOnlyKind::Folder`]; files are classified by ASCII
/// case-insensitive `image/`, `video/`, and `audio/` prefixes.
#[must_use]
pub fn entry_kind(kind: keeper_files_api::rows::Kind, media_type: Option<&str>) -> ReadOnlyKind {
    if matches!(kind, keeper_files_api::rows::Kind::Dir) {
        return ReadOnlyKind::Folder;
    }
    let Some(mime) = media_type else {
        return ReadOnlyKind::File;
    };
    if starts_with_ignore_ascii_case(mime, "image/") {
        ReadOnlyKind::Image
    } else if starts_with_ignore_ascii_case(mime, "video/") {
        ReadOnlyKind::Video
    } else if starts_with_ignore_ascii_case(mime, "audio/") {
        ReadOnlyKind::Audio
    } else {
        ReadOnlyKind::File
    }
}

/// Webview view model describing a read-only drive root.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReadOnlyRootVm {
    /// Domain that owns this drive.
    pub domain: String,
    /// Drive name within the domain.
    pub drive: String,
    /// Display label for the read-only root.
    pub label: String,
    /// Entry identifier of the drive root folder.
    pub root_id: String,
    /// Write availability verdict for this drive's domain.
    pub write: WriteVerdict,
    /// Replica freshness state and copy for this drive.
    pub freshness: FreshnessVm,
}

/// Webview view model describing a single entry inside a read-only folder listing.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReadOnlyEntryVm {
    /// Stable entry identifier.
    pub id: String,
    /// Display name of the entry.
    pub name: String,
    /// Path of the entry within its drive.
    pub path: String,
    /// The revision it is at: what a change that relies on this listing names.
    pub revision: String,
    /// High-level entry kind for icon and preview selection.
    pub kind: ReadOnlyKind,
    /// File size in bytes when known.
    #[ts(type = "number | null")]
    pub size: Option<u64>,
    /// MIME media type when known.
    pub media_type: Option<String>,
    /// Modification timestamp in milliseconds since the Unix epoch when known.
    #[ts(type = "number | null")]
    pub mtime_ms: Option<i64>,
    /// Where its bytes are on this device, and what pins it (119.1).
    pub local: keeper_files_api::local::LocalState,
    /// The graph node bound to it (119.1, AC13).
    pub node: Option<crate::graph::NodeMark>,
    /// Its node's tags.
    pub tags: Vec<String>,
    /// The entry of the text from outside that stands beside it until a person
    /// chooses one of the two (D-95). That one has no row of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outside: Option<String>,
    /// The revision whose bytes this device has, where they are not the newest
    /// one's: those are not here yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub behind: Option<String>,
    /// What was saved or typed into it on this device still waits here to be
    /// sent, so neither its revision nor its size tells of that.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub unsent: bool,
}

/// Default page size for paginated read-only folder listings in the webview.
pub const DEFAULT_READ_ONLY_PAGE_LIMIT: usize = 500;

/// Webview view model describing a listed folder inside a read-only drive.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReadOnlyListingVm {
    /// Domain that owns this drive.
    pub domain: String,
    /// Drive name within the domain.
    pub drive: String,
    /// Display label for the read-only root.
    pub label: String,
    /// Canonical path of the listed folder within the drive.
    pub path: String,
    /// Entries contained in the listed folder.
    pub entries: Vec<ReadOnlyEntryVm>,
    /// Write availability verdict for this drive's domain.
    pub write: WriteVerdict,
    /// The listed folder's own state here (pinned, arriving).
    pub folder_local: keeper_files_api::local::LocalState,
    /// The `Collection` the listed folder is bound to (119.1, AC13).
    pub collection: Option<String>,
    /// The drive's card on this device: its folder, mode and holdings.
    pub card: crate::local::DriveCardVm,
    /// The id the in-app viewers read and save this drive's files by
    /// (`files-<hex>`): set only when the drive is writable and has a folder
    /// on this device, where a save lands and write-back sends it. `None`
    /// keeps the viewer a read-only preview from the cache.
    pub edit_id: Option<String>,
    /// The files put into this folder from this device that still wait for
    /// the server (queued offline, or refused and kept), in one sentence;
    /// `None` when none waits.
    pub queued: Option<String>,
    /// Whether the pane offers to upload from the system's file chooser: the
    /// drive is writable and the chooser here answers paths keeper can read
    /// ([`crate::organise::PICKER_GIVES_PATHS`]; not on Android).
    pub pick_upload: bool,
    /// Whether files dropped from the system's file manager upload into this
    /// folder, or into a folder row they are dropped on: the drive is
    /// writable and this device's webview hands dropped paths
    /// ([`crate::organise::DROP_GIVES_PATHS`]; a desktop).
    pub drop_upload: bool,
    /// What the folder says when it holds nothing, `None` while it holds
    /// something ([`empty_sentence`]).
    pub empty: Option<String>,
    /// Whether the drive itself may be deleted from here: it is writable,
    /// its top folder holds no live entry (the listed folder is that top
    /// folder, empty) and no put from this device waits to be sent into it.
    /// Its confirmation is [`Files::delete_plan`] of `""`.
    pub delete_drive: bool,
    /// Cursor for the next page of entries when the folder has more than one page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next: Option<String>,
    /// Total live entries in the folder when paginated (`next.is_some()` or `after.is_some()`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub total: Option<u32>,
}

impl Files {
    /// Builds read-only root view models for every drive in this domain when writes are not open.
    ///
    /// Returns an empty list immediately when `writes` is `Some(Writes::Open)` or
    /// when the local replica holds no drives.
    ///
    /// # Errors
    ///
    /// Returns any [`FilesError`] raised while reading drives or replica freshness.
    pub fn read_only_root_vms(
        &self,
        writes: Option<Writes>,
        now_ms: i64,
    ) -> Result<Vec<ReadOnlyRootVm>, FilesError> {
        if writes == Some(Writes::Open) {
            return Ok(Vec::new());
        }
        let drives = self.person_drives()?;
        if drives.is_empty() {
            return Ok(Vec::new());
        }
        let write = write_verdict(writes);
        let freshness = freshness_vm(&self.freshness()?, now_ms);
        let domain = &self.at().domain;
        Ok(drives
            .into_iter()
            .map(|drive| {
                let label = drive_label(domain, &drive.name, writes);
                ReadOnlyRootVm {
                    domain: domain.clone(),
                    drive: drive.name,
                    label,
                    root_id: drive.root_id,
                    write: write.clone(),
                    freshness: freshness.clone(),
                }
            })
            .collect())
    }

    /// Builds root view models for every drive in this domain, including
    /// write-open domains and offline devices.
    ///
    /// Unlike [`Files::read_only_root_vms`], this does not skip
    /// [`Writes::Open`] domains, and when the device is offline (so
    /// `files.freshness` cannot be queried), it falls back to a neutral
    /// [`FreshnessVm`] rather than failing so the local replica's drives
    /// remain listable.
    ///
    /// # Errors
    ///
    /// Returns any [`FilesError`] raised while reading drives from the replica,
    /// or a non-offline error from [`Files::freshness`].
    pub fn drive_root_vms(
        &self,
        writes: Option<Writes>,
        now_ms: i64,
    ) -> Result<Vec<ReadOnlyRootVm>, FilesError> {
        let drives = self.person_drives()?;
        if drives.is_empty() {
            return Ok(Vec::new());
        }
        let write = write_verdict(writes);
        let freshness = if writes == Some(Writes::Open) {
            offline_freshness_vm()
        } else {
            match self.freshness() {
                Ok(freshness) => freshness_vm(&freshness, now_ms),
                Err(FilesError::Offline(_)) => offline_freshness_vm(),
                Err(error) => return Err(error),
            }
        };
        let domain = &self.at().domain;
        Ok(drives
            .into_iter()
            .map(|drive| {
                let label = drive_label(domain, &drive.name, writes);
                ReadOnlyRootVm {
                    domain: domain.clone(),
                    drive: drive.name,
                    label,
                    root_id: drive.root_id,
                    write: write.clone(),
                    freshness: freshness.clone(),
                }
            })
            .collect())
    }

    /// Lists a folder in a read-only drive and projects its entries for the webview.
    ///
    /// # Errors
    ///
    /// Returns any [`FilesError`] raised while listing the requested path.
    pub fn read_only_listing(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
    ) -> Result<ReadOnlyListingVm, FilesError> {
        self.read_only_listing_inner(writes, drive, path, None, None)
    }

    /// Lists one keyset-paginated page of a folder for the webview.
    ///
    /// `limit` is clamped to `1..=2000`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::PathRefused`] if `after` is not a valid listing
    /// cursor, or any [`FilesError`] raised while listing the requested path.
    pub fn read_only_listing_page(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<ReadOnlyListingVm, FilesError> {
        let parsed_after = match after {
            None => None,
            Some(cursor) => Some(
                crate::tree::parse_cursor(cursor)
                    .ok_or_else(|| FilesError::PathRefused("invalid listing cursor".to_owned()))?,
            ),
        };
        let clamped = limit.clamp(1, 2_000);
        self.read_only_listing_inner(
            writes,
            drive,
            path,
            parsed_after
                .as_ref()
                .map(|(fold, id)| (fold.as_str(), id.as_str())),
            Some(clamped),
        )
    }

    fn read_only_listing_inner(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
        after: Option<(&str, &str)>,
        limit: Option<usize>,
    ) -> Result<ReadOnlyListingVm, FilesError> {
        let target = crate::Target::Path {
            drive: drive.to_owned(),
            path: path.to_owned(),
        };
        let page = self.list_page(&target, after, limit)?;
        let listing = page.listing;
        let into_drive: Vec<crate::queue::Pending> = self
            .pending()?
            .into_iter()
            .filter(|pending| pending.drive == drive)
            .collect();
        let waiting = self.waiting()?;
        let waiting = waiting.for_many();
        let entries: Vec<ReadOnlyEntryVm> = listing
            .entries
            .into_iter()
            .filter(|listed| listed.outside_of.is_none())
            .map(|listed| {
                let entry = listed.entry;
                let kind = entry_kind(entry.kind, entry.media_type.as_deref());
                ReadOnlyEntryVm {
                    unsent: waiting.holds(
                        &entry.id,
                        &entry.parent_id,
                        &keeper_files_api::names::fold(&entry.name),
                    ),
                    id: entry.id,
                    name: entry.name,
                    path: listed.path,
                    revision: entry.revision,
                    kind,
                    size: entry.size,
                    media_type: entry.media_type,
                    mtime_ms: entry.mtime_ms,
                    local: listed.local,
                    node: listed.node,
                    tags: listed.tags,
                    outside: listed.outside,
                    behind: listed.behind,
                }
            })
            .collect();
        let folder_id = listing.folder.entry.id.clone();
        let waiting: Vec<String> = into_drive
            .iter()
            .filter_map(|pending| {
                let (parent, name) = pending.place();
                (parent == folder_id).then(|| name.to_owned())
            })
            .collect();
        let open = writes == Some(Writes::Open);
        let empty = entries.is_empty() && after.is_none() && page.next.is_none();
        let root = listing.folder.path.is_empty();
        Ok(ReadOnlyListingVm {
            domain: self.at().domain.clone(),
            drive: drive.to_owned(),
            label: drive_label(&self.at().domain, drive, writes),
            path: listing.folder.path,
            entries,
            write: write_verdict(writes),
            folder_local: listing.folder.local,
            collection: listing.collection,
            card: self.drive_card(drive)?,
            edit_id: if open { self.folder_id(drive)? } else { None },
            queued: queued_sentence(&waiting),
            pick_upload: open && crate::organise::PICKER_GIVES_PATHS,
            drop_upload: open && crate::organise::DROP_GIVES_PATHS,
            empty: empty.then(|| empty_sentence(root, writes)),
            delete_drive: open && root && empty && into_drive.is_empty(),
            next: page.next,
            total: page.total,
        })
    }
}

/// The files of a folder still waiting for the server, said once.
fn queued_sentence(waiting: &[String]) -> Option<String> {
    const SHOWN: usize = 5;
    let (first, rest) = waiting.split_at(waiting.len().min(SHOWN));
    let names = first
        .iter()
        .map(|name| format!("“{name}”"))
        .collect::<Vec<_>>()
        .join(", ");
    let more = if rest.is_empty() {
        String::new()
    } else {
        format!(" and {} more", rest.len())
    };
    match waiting.len() {
        0 => None,
        1 => Some(format!(
            "Waiting to be sent: {names}. It goes with the next sync."
        )),
        _ => Some(format!(
            "Waiting to be sent: {names}{more}. They go with the next sync."
        )),
    }
}

/// A body of a read-only root the device cache already holds, as `keeper-hq-file://` serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFile {
    /// Path to the cached body file on disk.
    pub file: std::path::PathBuf,
    /// Media type recorded for the entry, if present.
    pub media_type: Option<String>,
    /// The content, when it is newer than the drive's: it waits here to be sent.
    pub unsent: Option<String>,
    /// Something newer than these was saved here, and it cannot be shown
    /// ([`crate::unsent::NotShown::word`]).
    pub not_shown: Option<String>,
}

impl Files {
    /// Locate a cached body for a file entry without hashing or fetching it,
    /// once the server lets this caller read the entry now.
    ///
    /// The body's SHA-256 was checked when [`Files::get`] filled the cache (the
    /// transfer verifies before its rename), so a request that only reads a range
    /// does not read the whole body again. A body that is absent or of another
    /// length is not served, and nothing is fetched. A body that is here is
    /// handed out as [`Files::get`] hands one out (119.6): the entry's own
    /// download grant is asked for (no byte read), and any refusal of it
    /// refuses the body; only a server that cannot be reached leaves the
    /// cache to answer. A root opened with no transfer cannot ask, so it
    /// serves nothing: it never answers for the server by omission.
    ///
    /// What the file holds now are the bytes that wait here to be sent, where
    /// any do ([`crate::unsent`]): the same grant lets them out.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::NotFound`] if `domain` does not match this root's
    /// domain or `entry_id` does not resolve to a live entry,
    /// [`FilesError::NotAFile`] if the entry is not a file, [`FilesError::Row`]
    /// if the file entry is missing its content metadata,
    /// [`FilesError::Offline`] if the cached body is absent or its length does
    /// not match or the root has no transfer, or the refusal of the entry's
    /// download grant ([`FilesError::Labelled`] for a labelled entry).
    pub fn cached_file(&self, domain: &str, entry_id: &str) -> Result<CachedFile, FilesError> {
        self.cached_body(domain, entry_id, None)
    }

    /// [`Files::cached_file`], or the body of an older version of the file, by
    /// the `content_id` it had: [`Files::get_at`] brought it and checked it. That
    /// it is a content of this file the server says, asked for the grant of just
    /// that content; the history is not read for every range of a video. Nothing
    /// here can say it, so without the server an older one is not served.
    ///
    /// # Errors
    ///
    /// As [`Files::cached_file`], and [`FilesError::Offline`] for an older
    /// version while the server cannot be asked.
    pub fn cached_body(
        &self,
        domain: &str,
        entry_id: &str,
        content_id: Option<&str>,
    ) -> Result<CachedFile, FilesError> {
        // A domain the person left serves nothing, cached or not (119.1).
        self.guard_left()?;
        if self.at().domain != domain {
            return Err(FilesError::NotFound(format!("entry {entry_id}")));
        }

        let named = crate::Target::Entry(entry_id.to_owned());
        // An older content of a file that was removed is read by its entry still.
        let entry = match content_id {
            Some(_) => self.file_ever(&named)?,
            None => self.resolve(&named)?,
        };
        if entry.kind != keeper_files_api::rows::Kind::File {
            return Err(FilesError::NotAFile(entry.id));
        }

        // Without a transfer it is refused below, as any body is.
        let waits = match content_id {
            None if self.transfer.is_some() => self.unsent(&entry, Look::Quick)?,
            _ => Waits::Nothing,
        };
        let not_shown = waits.not_shown().map(|why| why.word().to_owned());
        if let Waits::Here(unsent, file, _) = waits {
            self.lets_read(&entry, &self.listed(&entry)?.path)?;
            return Ok(CachedFile {
                file,
                media_type: entry.media_type,
                unsent: Some(unsent.content_id),
                not_shown,
            });
        }

        let (Some(own), Some(size)) = (entry.content_id.as_deref(), entry.size) else {
            return Err(FilesError::Row(format!("file {} has no content", entry.id)));
        };
        let content_id = content_id.unwrap_or(own);
        let own = content_id == own && entry.lifecycle == keeper_files_api::rows::Lifecycle::Live;

        self.now_theirs(content_id);
        let path = self.cache().path(content_id)?;
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() && (!own || meta.len() == size) => {}
            _ => return Err(FilesError::Offline(format!("{content_id} is not cached"))),
        }
        if self.transfer.is_none() {
            return Err(FilesError::Offline(format!(
                "{content_id} is not served: nothing here can ask the server for it"
            )));
        }
        let listed = self.listed(&entry)?;
        let asked = self.server_lets(
            content_id,
            keeper_ports::transfer::DownloadReference::Entry {
                entry_id: &entry.id,
            },
            &listed.path,
        )?;
        if own {
            self.local.note_use(&entry.id, self.now())?;
        } else if !asked {
            return Err(FilesError::Offline(format!(
                "{content_id} is not served: nobody can say that it is this file's"
            )));
        }
        Ok(CachedFile {
            file: path,
            media_type: entry.media_type,
            unsent: None,
            not_shown,
        })
    }
}

#[cfg(test)]
mod tests {
    use keeper_files_api::view::{Freshness, ImportRun, RunResult};

    use super::{
        freshness_vm, write_verdict, FreshnessState, FreshnessVm, WriteVerdict, Writes,
        FAILED_SENTENCE, NEVER_SENTENCE, PERIOD_MS, SHADOW_REASON, STALE_SENTENCE,
    };

    const NOW_MS: i64 = 1_700_000_000_000;
    const HOUR_MS: i64 = 3_600_000;

    #[test]
    fn write_verdict_shadow_none_and_open() {
        assert_eq!(
            write_verdict(Some(Writes::Shadow)),
            WriteVerdict {
                writable: false,
                reason: Some(SHADOW_REASON.to_owned()),
            }
        );
        assert_eq!(
            write_verdict(None),
            WriteVerdict {
                writable: false,
                reason: Some(SHADOW_REASON.to_owned()),
            }
        );
        assert_eq!(
            write_verdict(Some(Writes::Open)),
            WriteVerdict {
                writable: true,
                reason: None,
            }
        );
    }

    #[test]
    fn freshness_never() {
        let freshness = Freshness {
            last_commit_time_ms: None,
            last_run: None,
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: None,
                state: FreshnessState::Never,
                sentence: Some(NEVER_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_current_ok_one_hour_ago() {
        let commit_ms = NOW_MS - 2 * HOUR_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - HOUR_MS - 5_000,
                ended_at_ms: Some(NOW_MS - HOUR_MS),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Current,
                sentence: None,
            }
        );
    }

    #[test]
    fn freshness_updating_running_started_one_hour_ago() {
        let commit_ms = NOW_MS - 3 * HOUR_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - HOUR_MS,
                ended_at_ms: None,
                result: RunResult::Running,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Updating,
                sentence: None,
            }
        );
    }

    #[test]
    fn freshness_stale_boundary() {
        let at_boundary = Freshness {
            last_commit_time_ms: Some(NOW_MS - 2 * PERIOD_MS),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2 * PERIOD_MS - 1_000,
                ended_at_ms: Some(NOW_MS - 2 * PERIOD_MS),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(
            freshness_vm(&at_boundary, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(NOW_MS - 2 * PERIOD_MS),
                state: FreshnessState::Current,
                sentence: None,
            }
        );

        let past_boundary = Freshness {
            last_commit_time_ms: Some(NOW_MS - 2 * PERIOD_MS - 1),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2 * PERIOD_MS - 2_000,
                ended_at_ms: Some(NOW_MS - 2 * PERIOD_MS - 1),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(
            freshness_vm(&past_boundary, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(NOW_MS - 2 * PERIOD_MS - 1),
                state: FreshnessState::Stale,
                sentence: Some(STALE_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_stale_while_running_over_two_periods() {
        let commit_ms = NOW_MS - 3 * PERIOD_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2 * PERIOD_MS - 1,
                ended_at_ms: None,
                result: RunResult::Running,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Stale,
                sentence: Some(STALE_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_failed_even_when_recent() {
        let commit_ms = NOW_MS - HOUR_MS;
        let freshness = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 2_000,
                ended_at_ms: Some(NOW_MS - 1_000),
                result: RunResult::Failed,
            }),
        };
        assert_eq!(
            freshness_vm(&freshness, NOW_MS),
            FreshnessVm {
                as_of_ms: Some(commit_ms),
                state: FreshnessState::Failed,
                sentence: Some(FAILED_SENTENCE.to_owned()),
            }
        );
    }

    #[test]
    fn freshness_as_of_ms_equals_last_commit_time_ms() {
        let commit_ms = NOW_MS - 5 * HOUR_MS;
        let with_commit = Freshness {
            last_commit_time_ms: Some(commit_ms),
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 10_000,
                ended_at_ms: Some(NOW_MS - 5_000),
                result: RunResult::Ok,
            }),
        };
        assert_eq!(freshness_vm(&with_commit, NOW_MS).as_of_ms, Some(commit_ms));

        let without_commit = Freshness {
            last_commit_time_ms: None,
            last_run: Some(ImportRun {
                started_at_ms: NOW_MS - 10_000,
                ended_at_ms: Some(NOW_MS - 5_000),
                result: RunResult::Failed,
            }),
        };
        assert_eq!(freshness_vm(&without_commit, NOW_MS).as_of_ms, None);
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn s1195_ac10_an_offline_phone_still_lists_its_drive_roots() {
        use std::sync::Arc;

        use keeper_accounts_api::Role;
        use keeper_ports::Replica;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use tempfile::TempDir;

        use crate::{Files, FilesError, Layout};

        let domain = "alpha";
        let server = FilesServer::new(domain);
        let root_id = server.create_drive("owner", "notes");
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.phone", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.phone") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = TempDir::new().expect("state dir");
        let files = Files::new(
            "http://stand-in",
            replica.source(domain),
            None,
            &Layout::under(state.path()),
        )
        .expect("files");
        files.subscribe_drives().expect("subscribe drives");
        replica.pull();

        replica.set_online(false);

        let open_roots = files
            .drive_root_vms(Some(Writes::Open), NOW_MS)
            .expect("offline open domain lists drives");
        assert_eq!(open_roots.len(), 1);
        assert_eq!(open_roots[0].domain, domain);
        assert_eq!(open_roots[0].drive, "notes");
        assert_eq!(open_roots[0].label, "alpha · notes");
        assert_eq!(open_roots[0].root_id, root_id);
        assert!(open_roots[0].write.writable);
        assert_eq!(open_roots[0].write.reason, None);
        assert_eq!(open_roots[0].freshness.sentence, None);

        let shadow_roots = files
            .drive_root_vms(Some(Writes::Shadow), NOW_MS)
            .expect("offline shadow domain lists drives");
        assert_eq!(shadow_roots.len(), 1);
        assert_eq!(shadow_roots[0].label, "alpha · notes · read-only copy");
        assert!(!shadow_roots[0].write.writable);
        assert_eq!(shadow_roots[0].write.reason, Some(SHADOW_REASON.to_owned()));

        assert!(files
            .read_only_root_vms(Some(Writes::Open), NOW_MS)
            .expect("desktop open returns empty")
            .is_empty());
        assert!(matches!(
            files.read_only_root_vms(Some(Writes::Shadow), NOW_MS),
            Err(FilesError::Offline(_))
        ));
    }
}

#[cfg(test)]
mod url_tests {
    use super::*;
    use keeper_files_api::rows::Kind;

    fn named(entry_id: &str) -> Option<FileUrl> {
        Some(FileUrl {
            domain: "tgdrive".to_owned(),
            entry_id: entry_id.to_owned(),
            content_id: None,
        })
    }

    #[test]
    fn an_older_version_is_named_by_its_content() {
        let hex = "0123456789abcdef".repeat(4);
        let url = format!("keeper-hq-file://file/tgdrive/01JENTRY/{hex}");
        let parsed = parse_file_url(&url).expect("a version");
        assert_eq!(parsed.entry_id, "01JENTRY");
        assert_eq!(parsed.content_id, Some(format!("sha256:{hex}")));
        for refused in [
            format!("{url}0"),
            format!("{url}/more"),
            url.replace("abcdef", "ABCDEF"),
            url.replace(&hex, ""),
        ] {
            assert_eq!(parse_file_url(&refused), None, "{refused}");
        }
    }

    #[test]
    fn parses_supported_url_spellings() {
        let expected = named("01JENTRY");
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tgdrive/01JENTRY"),
            expected
        );
        assert_eq!(
            parse_file_url("http://keeper-hq-file.localhost/file/tgdrive/01JENTRY"),
            expected
        );
        assert_eq!(
            parse_file_url("https://keeper-hq-file.localhost/file/tgdrive/01JENTRY"),
            expected
        );
    }

    #[test]
    fn ignores_query_and_fragment() {
        let expected = named("01JENTRY");
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tgdrive/01JENTRY?v=1#top"),
            expected
        );
        assert_eq!(
            parse_file_url("http://keeper-hq-file.localhost/file/tgdrive/01JENTRY#sec?ignored"),
            expected
        );
        assert_eq!(
            parse_file_url("https://keeper-hq-file.localhost/file/tgdrive/01JENTRY?download=1"),
            expected
        );
    }

    #[test]
    fn decodes_percent_encoded_segments() {
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tg%64rive/01JENTRY"),
            named("01JENTRY")
        );
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tgdrive/01J%2DENTRY%5F1"),
            named("01J-ENTRY_1")
        );
    }

    #[test]
    fn rejects_invalid_urls() {
        assert_eq!(parse_file_url("keeper-file://file/a/b"), None);
        assert_eq!(parse_file_url("keeper-hq-file://blob/a/b"), None);
        assert_eq!(
            parse_file_url("http://keeper-hq-file.localhost/blob/a/b"),
            None
        );
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tgdrive/01JENTRY/extra"),
            None
        );
        assert_eq!(parse_file_url("keeper-hq-file://file//01JENTRY"), None);
        assert_eq!(parse_file_url("keeper-hq-file://file/tgdrive/"), None);
        assert_eq!(
            parse_file_url("keeper-hq-file://file/TgDrive/01JENTRY"),
            None
        );
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tg%2Fdrive/01JENTRY"),
            None
        );
        assert_eq!(
            parse_file_url("keeper-hq-file://file/tgdrive/01JENTRY.png"),
            None
        );
        assert_eq!(parse_file_url("keeper-hq-file://file/tg%zz/01JENTRY"), None);
        assert_eq!(parse_file_url("keeper-hq-file://file/tgdrive/01J%zz"), None);
        assert_eq!(parse_file_url("keeper-hq-file://file/tgdrive/01J%2"), None);
    }

    #[test]
    fn classifies_entry_kinds() {
        assert_eq!(entry_kind(Kind::Dir, None), ReadOnlyKind::Folder);
        assert_eq!(
            entry_kind(Kind::Dir, Some("image/jpeg")),
            ReadOnlyKind::Folder
        );
        assert_eq!(
            entry_kind(Kind::File, Some("image/jpeg")),
            ReadOnlyKind::Image
        );
        assert_eq!(
            entry_kind(Kind::File, Some("VIDEO/MP4")),
            ReadOnlyKind::Video
        );
        assert_eq!(
            entry_kind(Kind::File, Some("audio/mpeg")),
            ReadOnlyKind::Audio
        );
        assert_eq!(
            entry_kind(Kind::File, Some("application/pdf")),
            ReadOnlyKind::File
        );
        assert_eq!(entry_kind(Kind::File, None), ReadOnlyKind::File);
    }

    #[test]
    fn a_drive_label_names_its_domain_so_two_mains_are_told_apart() {
        assert_eq!(
            drive_label("makidrive", "maki", Some(Writes::Open)),
            "makidrive · maki"
        );
        assert_eq!(
            drive_label("tgdrive", "main", Some(Writes::Shadow)),
            "tgdrive · main · read-only copy"
        );
        assert_eq!(
            drive_label("tgdrive", "main", None),
            "tgdrive · main · read-only copy",
            "an unknown writes value is closed, and says so"
        );
        assert_ne!(
            drive_label("tgdrive", "main", Some(Writes::Open)),
            drive_label("neuradrive", "main", Some(Writes::Open))
        );
    }

    #[test]
    fn an_empty_folder_invites_files_only_where_the_drive_takes_them() {
        let invite = if cfg!(target_os = "ios") {
            " Upload files here."
        } else if cfg!(target_os = "android") {
            ""
        } else {
            " Upload files or drop them here."
        };
        assert_eq!(
            empty_sentence(false, Some(Writes::Open)),
            format!("This folder is empty.{invite}")
        );
        assert_eq!(
            empty_sentence(true, Some(Writes::Open)),
            format!("This drive is empty.{invite}")
        );
        assert_eq!(
            empty_sentence(false, Some(Writes::Shadow)),
            "This folder is empty."
        );
        assert_eq!(empty_sentence(true, None), "This drive is empty.");
    }
}
