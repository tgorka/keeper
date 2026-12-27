//! Authenticated migration journal and AD-23 state machine (Story 3.1:
//! `E03-REQ-01`, `E03-REQ-02`, `INV-1`, `INV-2`, `INV-5`, `Q3 = A`).
//!
//! Disk framing (`<data_dir>/protection/migration.json`):
//! ```text
//! prefix := "KMIG" [4] | version:u8(1) | auth:u8 | header_B[46] | len:u32(BE)
//! body   := UTF-8 JSON (JournalRecord, deny_unknown_fields) [len]
//! mac    := [32] = JournalKey::mac(prefix || body)    // present iff auth != 0
//! ```
//!
//! Every write is atomic (`migration.json.new` -> `sync_all` -> `rename` ->
//! `sync_folder`). Pre-allocated disk headroom (`protection/migration.reserve`,
//! 1 MiB of real zero blocks) is created at `PLANNED` and released only if an
//! `ENOSPC` occurs during a critical switch/rollback/LIVE journal update.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

use keeper_paths::protection::{
    envelope_folder, latch_folder, real, MIGRATION_JOURNAL, MIGRATION_JOURNAL_NEW, MIGRATION_LOCK,
    MIGRATION_RESERVE,
};
use keeper_vault::{Header, InstallationId, JournalKey, RootId};
use serde::{Deserialize, Serialize};

use crate::SQLITE_PLAIN_HEADER;

const MAGIC: &[u8; 4] = b"KMIG";
const FORMAT_VERSION: u8 = 1;
const HEADER_PREFIX_LEN: usize = 4 + 1 + 1 + Header::LEN + 4; // 56 bytes
const MAC_LEN: usize = 32;
/// Maximum permitted journal payload size (512 KiB), strictly bounded below
/// [`RESERVE_BYTES`] so reclaiming `migration.reserve` guarantees enough room
/// to persist the largest valid journal frame.
pub const MAX_PAYLOAD_BYTES: usize = 512 * 1024;
/// Pre-allocated disk headroom reserved for critical journal updates (1 MiB).
pub const RESERVE_BYTES: usize = 1024 * 1024;

const _: () = assert!(RESERVE_BYTES >= MAX_PAYLOAD_BYTES + HEADER_PREFIX_LEN + MAC_LEN);

const AUTH_UNKEYED_PLANNED: u8 = 0;
const AUTH_TARGET_ROOT: u8 = 1;
const AUTH_SOURCE_ROOT: u8 = 2;

/// Direction of a journalled migration (AD-10, AD-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Unprotected -> encrypted at rest.
    Forward,
    /// Encrypted at rest -> unprotected (way back).
    Back,
    /// Root generation `n` -> `n + 1` with fresh keys and closed folder.
    RotateRoot,
}

/// Sub-phases of `SWITCHING_MOUNT` (AD-23, Review 6 F-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountSwitchPhase {
    UnmountStaging,
    OldAside,
    MakeBare,
    MountFinal,
}

/// Exact AD-23 migration state machine (no `LIVE_UNWRITTEN`: `Live` is durable
/// on disk before any switched store may be written to).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MigrationState {
    Planned,
    Keyed,
    Quiet,
    Copy,
    Verified,
    Ready,
    SwitchingStores { next_index: usize },
    SwitchingMount { phase: MountSwitchPhase },
    BindingFolders,
    Pairing,
    VerifyLive,
    Live,
    OldRemoved,
}

impl MigrationState {
    /// Numeric phase ordinal for monotonic progression checks.
    #[must_use]
    pub const fn ordinal(&self) -> u8 {
        match self {
            Self::Planned => 0,
            Self::Keyed => 1,
            Self::Quiet => 2,
            Self::Copy => 3,
            Self::Verified => 4,
            Self::Ready => 5,
            Self::SwitchingStores { .. } => 6,
            Self::SwitchingMount { .. } => 7,
            Self::BindingFolders => 8,
            Self::Pairing => 9,
            Self::VerifyLive => 10,
            Self::Live => 11,
            Self::OldRemoved => 12,
        }
    }

    /// Whether a rollback to the kept originals is still allowed (AD-23,
    /// `E03-REQ-02`, `E03-REQ-14`, `E03-REQ-15`): strictly before `LIVE`.
    #[must_use]
    pub const fn allows_rollback_to_originals(&self) -> bool {
        self.ordinal() < Self::Live.ordinal()
    }

    /// Whether this state is critical for switching/rollback completion and may
    /// consume the pre-allocated journal headroom on `ENOSPC`.
    #[must_use]
    pub const fn may_consume_reserve(&self) -> bool {
        self.ordinal() >= Self::SwitchingStores { next_index: 0 }.ordinal()
    }

    /// Validates that transitioning from `self` to `next` follows the AD-23
    /// state graph without skipping states or retreating past `LIVE`.
    #[must_use]
    pub fn can_transition_to(&self, next: &Self) -> bool {
        use MigrationState as S;
        match (self, next) {
            (S::Planned, S::Planned | S::Keyed) => true,
            (S::Keyed, S::Keyed | S::Quiet) => true,
            (S::Quiet, S::Quiet | S::Copy) => true,
            (S::Copy, S::Copy | S::Verified) => true,
            // Source modified after VERIFIED or READY forces re-copy (AD-23).
            (S::Verified, S::Verified | S::Ready | S::Copy) => true,
            (S::Ready, S::Ready | S::Copy) => true,
            (S::Ready, S::SwitchingStores { next_index: 0 }) => true,
            (S::SwitchingStores { next_index: cur }, S::SwitchingStores { next_index: nxt }) => {
                *nxt == *cur || *nxt == cur.saturating_add(1)
            }
            (
                S::SwitchingStores { .. },
                S::SwitchingMount {
                    phase: MountSwitchPhase::UnmountStaging,
                },
            ) => true,
            // Allow skipping mount switch when no closed folder applies (e.g. non-Linux).
            (S::SwitchingStores { .. }, S::VerifyLive) => true,
            (S::SwitchingMount { phase: cur }, S::SwitchingMount { phase: nxt }) => {
                match (cur, nxt) {
                    (a, b) if a == b => true,
                    (MountSwitchPhase::UnmountStaging, MountSwitchPhase::OldAside)
                    | (MountSwitchPhase::OldAside, MountSwitchPhase::MakeBare)
                    | (MountSwitchPhase::MakeBare, MountSwitchPhase::MountFinal) => true,
                    _ => false,
                }
            }
            (
                S::SwitchingMount {
                    phase: MountSwitchPhase::MountFinal,
                },
                S::BindingFolders,
            ) => true,
            (S::BindingFolders, S::BindingFolders | S::Pairing) => true,
            (S::Pairing, S::Pairing | S::VerifyLive) => true,
            (S::VerifyLive, S::VerifyLive | S::Live) => true,
            (S::Live, S::Live | S::OldRemoved) => true,
            (S::OldRemoved, S::OldRemoved) => true,
            _ => false,
        }
    }
}

/// Public (non-secret) identity of one vault root generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootRef {
    pub installation: [u8; 16],
    pub root: [u8; 16],
    pub generation: u64,
}

impl RootRef {
    #[must_use]
    pub fn from_header(header: &Header) -> Self {
        let InstallationId(installation) = header.installation();
        let RootId(root) = header.root();
        Self {
            installation,
            root,
            generation: header.generation(),
        }
    }

    #[must_use]
    pub fn matches_header(&self, header: &Header) -> bool {
        Self::from_header(header) == *self
    }
}

/// Byte fingerprint of a store before copy/switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileFingerprint {
    pub size: u64,
    pub mtime_ns: Option<i128>,
    pub sha256_hex: String,
    pub wal_sha256_hex: Option<String>,
    pub journal_sha256_hex: Option<String>,
}

/// Status of an individual store tracked in the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreStatus {
    Pending,
    Copied,
    Verified,
    Switched,
    RolledBack,
    OldRemoved,
}

/// Category of a store entry in the migration plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedKind {
    Database,
    Sealed,
    FolderTree,
    Drive,
}

/// One store entry recorded in the journal (zero content, zero secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreJournalEntry {
    pub logical_path: String,
    pub kind: PlannedKind,
    pub source_fingerprint: Option<FileFingerprint>,
    pub copy_path: Option<String>,
    pub copy_sha256_hex: Option<String>,
    pub old_backup_path: Option<String>,
    pub unsent_digest_hex: Option<String>,
    pub status: StoreStatus,
}

/// Authenticated payload of `<data_dir>/protection/migration.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalRecord {
    pub format_version: u8,
    pub migration_id: [u8; 16],
    pub direction: Direction,
    pub from_root: Option<RootRef>,
    pub to_root: Option<RootRef>,
    pub folder_id: Option<[u8; 16]>,
    pub state: MigrationState,
    pub stores: Vec<StoreJournalEntry>,
    /// Exact paths of plain originals retained after `LIVE` (AD-26, Story 3.5).
    pub old_originals: Vec<String>,
    /// Arbitrary non-secret summary counts recorded at `QUIET` (e.g. unsent totals).
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
}

impl JournalRecord {
    /// Creates a fresh `PLANNED` journal record for a new run.
    #[must_use]
    pub fn planned(
        migration_id: [u8; 16],
        direction: Direction,
        from_root: Option<RootRef>,
        to_root: Option<RootRef>,
        stores: Vec<StoreJournalEntry>,
    ) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            migration_id,
            direction,
            from_root,
            to_root,
            folder_id: None,
            state: MigrationState::Planned,
            stores,
            old_originals: Vec::new(),
            counts: BTreeMap::new(),
        }
    }
}

/// Key context used to authenticate or verify a journal record.
pub enum JournalAuth<'a> {
    /// Allowed ONLY for `Forward` in state `Planned` on a completely
    /// unprotected installation before any root key exists.
    UnkeyedPlanned,
    /// Authenticated with `to_root.journal_key()` (`auth = 1`).
    TargetRoot { header: Header, key: &'a JournalKey },
    /// Authenticated with `from_root.journal_key()` (`auth = 2`).
    SourceRoot { header: Header, key: &'a JournalKey },
}

/// Unauthenticated header preview parsed from a journal file before key
/// selection (never trusted until MAC verification passes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalPrefix {
    pub version: u8,
    pub auth_mode: u8,
    pub header_bytes: [u8; Header::LEN],
    pub payload_len: usize,
}

/// Errors returned by journal encoding, verification, persistence, and
/// fail-closed standing checks. Never includes key bytes or user content.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("migration journal is absent")]
    Missing,
    #[error("migration journal is truncated or malformed")]
    TruncatedOrCorrupt,
    #[error("migration journal has unsupported format version {0}")]
    UnknownVersion(u8),
    #[error("migration journal MAC or root identity does not match this installation")]
    ForeignOrTampered,
    #[error("unauthenticated migration journal is only valid for Forward PLANNED on an unprotected installation")]
    UnauthenticatedNotAllowed,
    #[error("migration journal is missing while encrypted stores or migration artifacts exist: {evidence}")]
    MissingBesideEncryptedStores { evidence: String },
    #[error("illegal migration state transition from {from:?} to {to:?}")]
    IllegalTransition {
        from: MigrationState,
        to: MigrationState,
    },
    #[error("rollback to originals is refused once migration reached LIVE")]
    RollbackRefusedAfterLive,
    #[error("migration journal already exists; use advance() rather than write_initial()")]
    AlreadyExists,
    #[error("another migration run already holds protection/migration.lock")]
    AlreadyRunning,
    #[error("migration run lock belongs to {actual}, expected {expected}")]
    MismatchedLock { expected: PathBuf, actual: PathBuf },
    #[error("refusing unsafe migration reserve file: {reason}")]
    UnsafeReserveFile { reason: String },
    #[error(
        "migration journal on disk ({on_disk:?}) differs from expected caller state ({expected:?})"
    )]
    StaleState {
        on_disk: MigrationState,
        expected: MigrationState,
    },
    #[error("journal payload exceeds maximum size ({0} bytes)")]
    TooLarge(usize),
    #[error("journal cryptographic operation failed")]
    CryptoBounds,
    #[error("journal I/O error: {0}")]
    Io(#[from] io::Error),
}

#[cfg(unix)]
impl From<rustix::io::Errno> for JournalError {
    fn from(err: rustix::io::Errno) -> Self {
        Self::Io(io::Error::from(err))
    }
}

/// Encodes `record` into the authenticated `KMIG` binary frame.
pub fn encode(record: &JournalRecord, auth: &JournalAuth<'_>) -> Result<Vec<u8>, JournalError> {
    if record.format_version != FORMAT_VERSION {
        return Err(JournalError::UnknownVersion(record.format_version));
    }
    let (auth_mode, header_bytes, key_opt) = match auth {
        JournalAuth::UnkeyedPlanned => {
            if record.direction != Direction::Forward || record.state != MigrationState::Planned {
                return Err(JournalError::UnauthenticatedNotAllowed);
            }
            (AUTH_UNKEYED_PLANNED, [0_u8; Header::LEN], None)
        }
        JournalAuth::TargetRoot { header, key } => {
            if let Some(to_ref) = &record.to_root {
                if !to_ref.matches_header(header) {
                    return Err(JournalError::ForeignOrTampered);
                }
            }
            let bytes = header_array(header)?;
            (AUTH_TARGET_ROOT, bytes, Some(*key))
        }
        JournalAuth::SourceRoot { header, key } => {
            if let Some(from_ref) = &record.from_root {
                if !from_ref.matches_header(header) {
                    return Err(JournalError::ForeignOrTampered);
                }
            }
            let bytes = header_array(header)?;
            (AUTH_SOURCE_ROOT, bytes, Some(*key))
        }
    };

    let payload = serde_json::to_vec(record).map_err(|_| JournalError::TruncatedOrCorrupt)?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(JournalError::TooLarge(payload.len()));
    }
    let len_u32 =
        u32::try_from(payload.len()).map_err(|_| JournalError::TooLarge(payload.len()))?;

    let mut out = Vec::with_capacity(
        HEADER_PREFIX_LEN + payload.len() + if key_opt.is_some() { MAC_LEN } else { 0 },
    );
    out.extend_from_slice(MAGIC);
    out.push(FORMAT_VERSION);
    out.push(auth_mode);
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&len_u32.to_be_bytes());
    out.extend_from_slice(&payload);

    if let Some(key) = key_opt {
        let mac = key.mac(&out).map_err(|_| JournalError::CryptoBounds)?;
        out.extend_from_slice(&mac);
    }
    Ok(out)
}

/// Parses only the fixed 56-byte prefix (magic, version, auth mode, root header,
/// payload length) without trusting payload contents.
pub fn inspect_prefix(bytes: &[u8]) -> Result<JournalPrefix, JournalError> {
    if bytes.len() < HEADER_PREFIX_LEN {
        return Err(JournalError::TruncatedOrCorrupt);
    }
    if &bytes[0..4] != MAGIC {
        return Err(JournalError::TruncatedOrCorrupt);
    }
    let version = bytes[4];
    if version != FORMAT_VERSION {
        return Err(JournalError::UnknownVersion(version));
    }
    let auth_mode = bytes[5];
    if !matches!(
        auth_mode,
        AUTH_UNKEYED_PLANNED | AUTH_TARGET_ROOT | AUTH_SOURCE_ROOT
    ) {
        return Err(JournalError::TruncatedOrCorrupt);
    }
    let mut header_bytes = [0_u8; Header::LEN];
    header_bytes.copy_from_slice(&bytes[6..6 + Header::LEN]);
    let len_slice: [u8; 4] = bytes[6 + Header::LEN..HEADER_PREFIX_LEN]
        .try_into()
        .map_err(|_| JournalError::TruncatedOrCorrupt)?;
    let payload_len = u32::from_be_bytes(len_slice) as usize;
    if payload_len == 0 || payload_len > MAX_PAYLOAD_BYTES {
        return Err(JournalError::TruncatedOrCorrupt);
    }
    Ok(JournalPrefix {
        version,
        auth_mode,
        header_bytes,
        payload_len,
    })
}

/// Verifies framing and MAC **before** parsing JSON, then decodes and
/// cross-checks the [`JournalRecord`] against `auth` and `protected_evidence`.
pub fn decode_and_verify(
    bytes: &[u8],
    auth: &JournalAuth<'_>,
    protected_evidence_present: bool,
) -> Result<JournalRecord, JournalError> {
    let prefix = inspect_prefix(bytes)?;
    let mac_len = if prefix.auth_mode == AUTH_UNKEYED_PLANNED {
        0
    } else {
        MAC_LEN
    };
    let expected_total = HEADER_PREFIX_LEN
        .checked_add(prefix.payload_len)
        .and_then(|n| n.checked_add(mac_len))
        .ok_or(JournalError::TruncatedOrCorrupt)?;
    if bytes.len() != expected_total {
        return Err(JournalError::TruncatedOrCorrupt);
    }

    let signed_end = HEADER_PREFIX_LEN + prefix.payload_len;
    let payload_slice = &bytes[HEADER_PREFIX_LEN..signed_end];

    // Verify authentication BEFORE touching JSON!
    match (prefix.auth_mode, auth) {
        (AUTH_UNKEYED_PLANNED, JournalAuth::UnkeyedPlanned) => {
            if protected_evidence_present || prefix.header_bytes != [0_u8; Header::LEN] {
                return Err(JournalError::UnauthenticatedNotAllowed);
            }
        }
        (AUTH_TARGET_ROOT, JournalAuth::TargetRoot { header, key })
        | (AUTH_SOURCE_ROOT, JournalAuth::SourceRoot { header, key }) => {
            let expected_header = header_array(header)?;
            if prefix.header_bytes != expected_header {
                return Err(JournalError::ForeignOrTampered);
            }
            let mac: [u8; MAC_LEN] = bytes[signed_end..expected_total]
                .try_into()
                .map_err(|_| JournalError::TruncatedOrCorrupt)?;
            if !key.fits(&bytes[..signed_end], &mac) {
                return Err(JournalError::ForeignOrTampered);
            }
        }
        (AUTH_UNKEYED_PLANNED, _) => return Err(JournalError::UnauthenticatedNotAllowed),
        _ => return Err(JournalError::ForeignOrTampered),
    }

    let record: JournalRecord =
        serde_json::from_slice(payload_slice).map_err(|_| JournalError::TruncatedOrCorrupt)?;
    if record.format_version != FORMAT_VERSION {
        return Err(JournalError::UnknownVersion(record.format_version));
    }

    // Cross-check authenticated record against auth posture.
    match auth {
        JournalAuth::UnkeyedPlanned => {
            if record.direction != Direction::Forward || record.state != MigrationState::Planned {
                return Err(JournalError::UnauthenticatedNotAllowed);
            }
        }
        JournalAuth::TargetRoot { header, .. } => {
            if let Some(to_ref) = &record.to_root {
                if !to_ref.matches_header(header) {
                    return Err(JournalError::ForeignOrTampered);
                }
            }
        }
        JournalAuth::SourceRoot { header, .. } => {
            if let Some(from_ref) = &record.from_root {
                if !from_ref.matches_header(header) {
                    return Err(JournalError::ForeignOrTampered);
                }
            }
        }
    }

    Ok(record)
}

fn header_array(header: &Header) -> Result<[u8; Header::LEN], JournalError> {
    header
        .bytes()
        .try_into()
        .map_err(|_| JournalError::CryptoBounds)
}

/// Exclusive file lock (`<data_dir>/protection/migration.lock`) held for the
/// lifetime of one active migration run. Released automatically on drop.
///
/// Binds to the canonicalized `protection/` directory AND (on Unix) the exact
/// open-file `(dev, ino)` identity, so a lock from another `data_dir` or an
/// unlinked/replaced `migration.lock` is rejected (`JournalError::MismatchedLock`),
/// and mutation APIs take `&mut MigrationRunLock` to serialize state
/// transitions within a process.
#[derive(Debug)]
pub struct MigrationRunLock {
    file: File,
    protection_dir: PathBuf,
    path: PathBuf,
    #[cfg(unix)]
    dev_ino: (u64, u64),
}

impl MigrationRunLock {
    #[must_use]
    pub fn protection_dir(&self) -> &Path {
        &self.protection_dir
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Verifies that this lock still binds to the live regular `migration.lock`
    /// inside `protection_dir` — on Unix comparing `fstat(self.file)` `(dev, ino)`
    /// against `statat(protection_dir_fd, "migration.lock", AT_SYMLINK_NOFOLLOW)`
    /// so an unlinked and recreated lock file is never accepted as ours.
    pub fn matches_disk_lock(&self, protection_dir: &Path) -> io::Result<bool> {
        let expected = real(protection_dir)?;
        if self.protection_dir != expected {
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use rustix::fs::{fstat, open, statat, AtFlags, FileType, Mode, OFlags};
            use rustix::io::Errno;
            let held_st = fstat(&self.file)?;
            if FileType::from_raw_mode(held_st.st_mode) != FileType::RegularFile {
                return Ok(false);
            }
            let dir_fd = open(
                &expected,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            match statat(&dir_fd, MIGRATION_LOCK, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(disk_st) => Ok(FileType::from_raw_mode(disk_st.st_mode)
                    == FileType::RegularFile
                    && held_st.st_dev == disk_st.st_dev
                    && held_st.st_ino == disk_st.st_ino
                    && (held_st.st_dev as u64, held_st.st_ino as u64) == self.dev_ino),
                Err(Errno::NOENT) => Ok(false),
                Err(err) => Err(err.into()),
            }
        }
        #[cfg(not(unix))]
        {
            match std::fs::symlink_metadata(&self.path) {
                Ok(meta) => Ok(meta.file_type().is_file()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
                Err(err) => Err(err),
            }
        }
    }

    /// Returns `true` iff `candidate` is the exact open regular lock file held
    /// by this guard (same canonical path AND on Unix identical `(dev, ino)`).
    pub fn matches_lock_path(&self, protection_dir: &Path, candidate: &Path) -> bool {
        if !self.matches_disk_lock(protection_dir).unwrap_or(false) {
            return false;
        }
        if real(candidate).ok().as_deref() != Some(self.path.as_path()) {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            match std::fs::symlink_metadata(candidate) {
                Ok(meta) => meta.file_type().is_file() && (meta.dev(), meta.ino()) == self.dev_ino,
                Err(_) => false,
            }
        }
        #[cfg(not(unix))]
        {
            std::fs::symlink_metadata(candidate)
                .map(|m| m.file_type().is_file())
                .unwrap_or(false)
        }
    }
}

/// On-disk store for `<data_dir>/protection/migration.json`, its run lock
/// `<data_dir>/protection/migration.lock`, and its reserved headroom
/// `<data_dir>/protection/migration.reserve`.
#[derive(Debug, Clone)]
pub struct JournalStore {
    data_dir: PathBuf,
    protection_dir: PathBuf,
}

impl JournalStore {
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        let protection_dir = envelope_folder(&data_dir);
        Self {
            data_dir,
            protection_dir,
        }
    }

    #[must_use]
    pub fn journal_path(&self) -> PathBuf {
        self.protection_dir.join(MIGRATION_JOURNAL)
    }

    #[must_use]
    pub fn reserve_path(&self) -> PathBuf {
        self.protection_dir.join(MIGRATION_RESERVE)
    }

    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.protection_dir.join(MIGRATION_LOCK)
    }

    /// Acquires the exclusive non-blocking `flock` on
    /// `<data_dir>/protection/migration.lock` without following symlinks or
    /// truncating the lock file.
    pub fn acquire_run_lock(&self) -> Result<MigrationRunLock, JournalError> {
        ensure_private_dir(&self.protection_dir)?;
        let canonical_prot = real(&self.protection_dir)?;
        let path = canonical_prot.join(MIGRATION_LOCK);
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        let file = opts.open(&path)?;
        #[cfg(unix)]
        let dev_ino = {
            use rustix::fs::{fstat, FileType};
            let st = fstat(&file)?;
            if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                return Err(JournalError::UnsafeReserveFile {
                    reason: "protection/migration.lock is not a regular file".to_owned(),
                });
            }
            (st.st_dev as u64, st.st_ino as u64)
        };
        match file.try_lock() {
            Ok(()) => {
                let lock = MigrationRunLock {
                    file,
                    protection_dir: canonical_prot.clone(),
                    path,
                    #[cfg(unix)]
                    dev_ino,
                };
                if !lock.matches_disk_lock(&canonical_prot)? {
                    return Err(JournalError::AlreadyRunning);
                }
                Ok(lock)
            }
            Err(TryLockError::WouldBlock) => Err(JournalError::AlreadyRunning),
            Err(TryLockError::Error(err)) => Err(JournalError::Io(err)),
        }
    }

    fn verify_lock_matches(&self, lock: &MigrationRunLock) -> Result<(), JournalError> {
        let expected = real(&self.protection_dir)?;
        if !lock.matches_disk_lock(&self.protection_dir)? {
            return Err(JournalError::MismatchedLock {
                expected,
                actual: lock.protection_dir.clone(),
            });
        }
        Ok(())
    }

    /// Creates `<data_dir>/protection/` (0700 on Unix) if absent and writes a
    /// real non-sparse 1 MiB zero-filled headroom file (`migration.reserve`),
    /// synced to disk along with its parent directory (AD-23).
    ///
    /// Requires `&mut MigrationRunLock` verified against this store's
    /// `protection/` directory and live lock-file identity.
    ///
    /// Never opens an existing `migration.reserve` with `truncate(true)`: an
    /// existing file is inspected with `AT_SYMLINK_NOFOLLOW` and unlinked only
    /// if it is a regular file with `nlink == 1`, then recreated exclusively
    /// (`O_CREAT | O_EXCL | O_NOFOLLOW`, `0600`) so a hard-link attack against
    /// a live database can never truncate or corrupt another file.
    pub fn reserve_room(&self, lock: &mut MigrationRunLock) -> Result<(), JournalError> {
        self.verify_lock_matches(lock)?;
        ensure_private_dir(&self.protection_dir)?;
        #[cfg(unix)]
        {
            use rustix::fs::{open, openat, statat, unlinkat, AtFlags, FileType, Mode, OFlags};
            use rustix::io::Errno;
            let dir_fd = open(
                &self.protection_dir,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            match statat(&dir_fd, MIGRATION_RESERVE, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => {
                    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                        return Err(JournalError::UnsafeReserveFile {
                            reason: "migration.reserve is not a regular file".to_owned(),
                        });
                    }
                    if st.st_nlink != 1 {
                        return Err(JournalError::UnsafeReserveFile {
                            reason: format!(
                                "migration.reserve has link count {} (expected 1)",
                                st.st_nlink
                            ),
                        });
                    }
                    unlinkat(&dir_fd, MIGRATION_RESERVE, AtFlags::empty())?;
                }
                Err(Errno::NOENT) => {}
                Err(err) => return Err(JournalError::Io(err.into())),
            }
            let fd = openat(
                &dir_fd,
                MIGRATION_RESERVE,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )?;
            let mut file = File::from(fd);
            let chunk = [0_u8; 64 * 1024];
            let mut remaining = RESERVE_BYTES;
            while remaining > 0 {
                let to_write = remaining.min(chunk.len());
                file.write_all(&chunk[..to_write])?;
                remaining -= to_write;
            }
            file.sync_all()?;
            drop(file);
            File::from(dir_fd).sync_all()?;
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let reserve = self.reserve_path();
            match std::fs::symlink_metadata(&reserve) {
                Ok(meta) if meta.file_type().is_file() => {
                    std::fs::remove_file(&reserve)?;
                }
                Ok(_) => {
                    return Err(JournalError::UnsafeReserveFile {
                        reason: "migration.reserve is not a regular file".to_owned(),
                    });
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(JournalError::Io(err)),
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&reserve)?;
            let chunk = [0_u8; 64 * 1024];
            let mut remaining = RESERVE_BYTES;
            while remaining > 0 {
                let to_write = remaining.min(chunk.len());
                file.write_all(&chunk[..to_write])?;
                remaining -= to_write;
            }
            file.sync_all()?;
            Ok(())
        }
    }

    /// Removes the headroom file (after `OLD_REMOVED`, aborted `PLANNED`, or
    /// critical-phase `ENOSPC`), refusing symlinks or multi-link hard-links.
    /// Requires `&mut MigrationRunLock` verified against this store.
    pub fn release_reserve(&self, lock: &mut MigrationRunLock) -> Result<(), JournalError> {
        self.verify_lock_matches(lock)?;
        self.release_reserve_inner()
    }

    fn release_reserve_inner(&self) -> Result<(), JournalError> {
        #[cfg(unix)]
        {
            use rustix::fs::{open, statat, unlinkat, AtFlags, FileType, Mode, OFlags};
            use rustix::io::Errno;
            let dir_fd = match open(
                &self.protection_dir,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => return Ok(()),
                Err(err) => return Err(JournalError::Io(err.into())),
            };
            match statat(&dir_fd, MIGRATION_RESERVE, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => {
                    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile
                        || st.st_nlink != 1
                    {
                        return Err(JournalError::UnsafeReserveFile {
                            reason:
                                "refusing to remove non-regular or hard-linked migration.reserve"
                                    .to_owned(),
                        });
                    }
                    unlinkat(&dir_fd, MIGRATION_RESERVE, AtFlags::empty())?;
                    File::from(dir_fd).sync_all()?;
                    Ok(())
                }
                Err(Errno::NOENT) => Ok(()),
                Err(err) => Err(JournalError::Io(err.into())),
            }
        }
        #[cfg(not(unix))]
        {
            match std::fs::symlink_metadata(self.reserve_path()) {
                Ok(meta) if meta.file_type().is_file() => {
                    std::fs::remove_file(self.reserve_path())?;
                    Ok(())
                }
                Ok(_) => Err(JournalError::UnsafeReserveFile {
                    reason: "migration.reserve is not a regular file".to_owned(),
                }),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                Err(err) => Err(JournalError::Io(err)),
            }
        }
    }

    /// Reads the raw bytes of `migration.json` without following symlinks.
    pub fn read_raw(&self) -> Result<Option<Vec<u8>>, JournalError> {
        Ok(read_regular_file(
            &self.journal_path(),
            MAX_PAYLOAD_BYTES + HEADER_PREFIX_LEN + MAC_LEN + 1,
        )?)
    }

    /// Reads and verifies `migration.json`, settling the file and its directory
    /// first (`vault-format.md §80`) so later durable steps never rely on an
    /// unsynced rename.
    pub fn load_verified(&self, auth: &JournalAuth<'_>) -> Result<JournalRecord, JournalError> {
        let Some(bytes) = self.read_raw()? else {
            return Err(JournalError::Missing);
        };
        let evidence = detect_protected_or_migration_evidence(&self.data_dir)?;
        let record = decode_and_verify(&bytes, auth, evidence.is_some())?;
        // Settle the verified journal on disk before callers act on it.
        sync_existing_file(&self.journal_path())?;
        sync_directory(&self.protection_dir)?;
        Ok(record)
    }

    /// Writes the initial `PLANNED` journal record for a brand-new migration
    /// run. Refuses if `migration.json` already exists on disk (use [`Self::advance`]
    /// for all subsequent state transitions so a `LIVE` journal can never be
    /// overwritten or regressed).
    pub fn write_initial(
        &self,
        lock: &mut MigrationRunLock,
        record: &JournalRecord,
        auth: &JournalAuth<'_>,
    ) -> Result<(), JournalError> {
        self.verify_lock_matches(lock)?;
        if record.state != MigrationState::Planned {
            return Err(JournalError::IllegalTransition {
                from: MigrationState::Planned,
                to: record.state.clone(),
            });
        }
        if self.read_raw()?.is_some() {
            return Err(JournalError::AlreadyExists);
        }
        let framed = encode(record, auth)?;
        self.write_framed(&framed, false)
    }

    /// Re-reads and authenticates the current on-disk journal under
    /// `current_auth`, verifies it matches `expected_current`, validates the
    /// transition into `next`, and writes `next` durably under `next_auth`
    /// (`E03-REQ-01`).
    ///
    /// Re-reading from disk under `&mut MigrationRunLock` guarantees that a
    /// prior transition whose `rename` succeeded before `sync_folder` errored
    /// (for instance reaching `LIVE`) can never be overwritten or regressed by
    /// stale caller state.
    pub fn advance(
        &self,
        lock: &mut MigrationRunLock,
        expected_current: &JournalRecord,
        next: &JournalRecord,
        current_auth: &JournalAuth<'_>,
        next_auth: &JournalAuth<'_>,
    ) -> Result<(), JournalError> {
        self.verify_lock_matches(lock)?;
        let on_disk = self.load_verified(current_auth)?;
        if on_disk != *expected_current {
            return Err(JournalError::StaleState {
                on_disk: on_disk.state,
                expected: expected_current.state.clone(),
            });
        }
        if !on_disk.state.can_transition_to(&next.state) {
            return Err(JournalError::IllegalTransition {
                from: on_disk.state,
                to: next.state.clone(),
            });
        }
        if on_disk.migration_id != next.migration_id || on_disk.direction != next.direction {
            return Err(JournalError::ForeignOrTampered);
        }
        let framed = encode(next, next_auth)?;
        self.write_framed(&framed, next.state.may_consume_reserve())
    }

    /// Re-reads and authenticates the live on-disk journal and refuses
    /// rollback unconditionally once `LIVE` has been reached (`E03-REQ-02`,
    /// `E03-REQ-15`), even if a prior `LIVE` write's `sync_folder` errored
    /// after the atomic `rename`.
    pub fn assert_rollback_allowed(
        &self,
        lock: &mut MigrationRunLock,
        auth: &JournalAuth<'_>,
    ) -> Result<JournalRecord, JournalError> {
        self.verify_lock_matches(lock)?;
        let on_disk = self.load_verified(auth)?;
        if !on_disk.state.allows_rollback_to_originals() {
            return Err(JournalError::RollbackRefusedAfterLive);
        }
        Ok(on_disk)
    }

    /// Fail-closed check before starting a brand-new `PLANNED` migration when
    /// `migration.json` is absent: refuses if encrypted stores, `.kseal` files,
    /// partial protection files, or staging leftovers exist beside a missing
    /// journal (Story 3.1 AC).
    pub fn check_absent_journal_for_new_run(
        &self,
        direction: Direction,
    ) -> Result<(), JournalError> {
        if self.read_raw()?.is_some() {
            return Err(JournalError::TruncatedOrCorrupt);
        }
        let evidence = detect_protected_or_migration_evidence(&self.data_dir)?;
        match direction {
            Direction::Forward => {
                if let Some(evidence) = evidence {
                    return Err(JournalError::MissingBesideEncryptedStores { evidence });
                }
                Ok(())
            }
            Direction::Back | Direction::RotateRoot => {
                // Reverse / root rotation requires a clean, non-partial protected
                // installation: refuse if leftover staging artifacts or mixed
                // plain/encrypted stores exist, or if envelope/latch is missing
                // beside encrypted stores.
                if let Some(problem) = detect_partial_or_staging_evidence(&self.data_dir)? {
                    return Err(JournalError::MissingBesideEncryptedStores { evidence: problem });
                }
                Ok(())
            }
        }
    }

    fn write_framed(&self, bytes: &[u8], may_consume_reserve: bool) -> Result<(), JournalError> {
        self.write_framed_with(bytes, may_consume_reserve, atomic_write_in_dir)
    }

    fn write_framed_with(
        &self,
        bytes: &[u8],
        may_consume_reserve: bool,
        mut writer: impl FnMut(&Path, &str, &str, &[u8]) -> io::Result<()>,
    ) -> Result<(), JournalError> {
        ensure_private_dir(&self.protection_dir)?;
        match writer(
            &self.protection_dir,
            MIGRATION_JOURNAL_NEW,
            MIGRATION_JOURNAL,
            bytes,
        ) {
            Ok(()) => Ok(()),
            Err(err) if may_consume_reserve && is_no_space(&err) => {
                tracing::warn!(
                    "migration journal write hit ENOSPC in critical phase; reclaiming reserved headroom"
                );
                self.release_reserve_inner()?;
                writer(
                    &self.protection_dir,
                    MIGRATION_JOURNAL_NEW,
                    MIGRATION_JOURNAL,
                    bytes,
                )
                .map_err(JournalError::Io)
            }
            Err(err) => Err(JournalError::Io(err)),
        }
    }
}

fn is_no_space(err: &io::Error) -> bool {
    if err.kind() == ErrorKind::StorageFull {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(rustix::io::Errno::NOSPC.raw_os_error()) {
        return true;
    }
    false
}

/// Detects any sign of existing protection, encrypted databases, `.kseal`
/// files, or migration staging artifacts under `data_dir` or its sibling latch.
pub fn detect_protected_or_migration_evidence(
    data_dir: &Path,
) -> Result<Option<String>, JournalError> {
    // 1. Envelope or previous envelope in protection/.
    let prot = envelope_folder(data_dir);
    for name in [
        "envelope",
        "envelope.previous",
        "pair.kseal",
        "cut-drives.kseal",
    ] {
        match std::fs::symlink_metadata(prot.join(name)) {
            Ok(_) => return Ok(Some(format!("protection/{name}"))),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(JournalError::Io(err)),
        }
    }
    // 2. Sibling latch folder.
    match latch_folder(data_dir) {
        Ok(latch_dir) => {
            for name in ["latch", "latch.previous"] {
                match std::fs::symlink_metadata(latch_dir.join(name)) {
                    Ok(_) => return Ok(Some(format!(".latch/{name}"))),
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(err) => return Err(JournalError::Io(err)),
                }
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(JournalError::Io(err)),
    }
    // 3. Staging artifacts, `.kseal` files, or non-plain SQLite databases inside data_dir.
    scan_dir_for_evidence(data_dir, data_dir, true)
}

/// Detects leftover staging artifacts or mixed plain/encrypted databases (used
/// for `Back` / `RotateRoot` when `migration.json` is absent).
pub fn detect_partial_or_staging_evidence(data_dir: &Path) -> Result<Option<String>, JournalError> {
    let prot = envelope_folder(data_dir);
    let has_envelope = match std::fs::symlink_metadata(prot.join("envelope")) {
        Ok(meta) if meta.file_type().is_file() => true,
        Ok(_) => return Ok(Some("protection/envelope is not a regular file".to_owned())),
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(err) => return Err(JournalError::Io(err)),
    };
    if !has_envelope {
        if let Some(ev) = detect_protected_or_migration_evidence(data_dir)? {
            return Ok(Some(format!("missing envelope beside {ev}")));
        }
    }
    // Check for leftover staging artifacts or plain databases among encrypted ones.
    scan_dir_for_staging_or_plain_db(data_dir, data_dir)
}

fn is_staging_artifact_name(name: &str) -> bool {
    name.starts_with(".stage-")
        || name.starts_with("db-stage-")
        || name.starts_with(".keeper-mig-")
        || name.ends_with(".migrating")
        || name == MIGRATION_JOURNAL_NEW
        || name.contains(".enc-new-")
        || name.contains(".plain-new-")
        || name.contains(".old-")
}

fn is_sqlite_store_name(name: &str) -> bool {
    name.ends_with(".db")
        || name.ends_with(".sqlite")
        || name.ends_with(".sqlite3")
        || name.ends_with(".graph-queue")
        || name.ends_with(".prev-context")
}

fn scan_dir_for_evidence(
    root: &Path,
    dir: &Path,
    flag_encrypted_and_kseal: bool,
) -> Result<Option<String>, JournalError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(JournalError::Io(err)),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();

        if is_staging_artifact_name(&name_str) {
            return Ok(Some(rel));
        }
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            // Skip WebView / cache body trees when checking DB headers.
            if matches!(
                name_str.as_ref(),
                "cache"
                    | "localstorage"
                    | "databases"
                    | "storage"
                    | "WebKitCache"
                    | "CacheStorage"
                    | "serviceworkers"
                    | "window"
            ) {
                continue;
            }
            if let Some(found) = scan_dir_for_evidence(root, &path, flag_encrypted_and_kseal)? {
                return Ok(Some(found));
            }
            continue;
        }
        if !flag_encrypted_and_kseal || !meta.file_type().is_file() {
            continue;
        }
        if name_str.ends_with(".kseal") {
            return Ok(Some(rel));
        }
        if is_sqlite_store_name(&name_str)
            && name_str != "hsts-storage.sqlite"
            && meta.len() >= 16
            && !starts_with_plain_sqlite(&path)?
        {
            return Ok(Some(rel));
        }
    }
    Ok(None)
}

fn scan_dir_for_staging_or_plain_db(
    root: &Path,
    dir: &Path,
) -> Result<Option<String>, JournalError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(JournalError::Io(err)),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if is_staging_artifact_name(&name_str) {
            return Ok(Some(rel));
        }
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            if matches!(
                name_str.as_ref(),
                "cache"
                    | "localstorage"
                    | "databases"
                    | "storage"
                    | "WebKitCache"
                    | "CacheStorage"
                    | "serviceworkers"
                    | "window"
            ) || name_str.ends_with(".projection")
            {
                continue;
            }
            if let Some(found) = scan_dir_for_staging_or_plain_db(root, &path)? {
                return Ok(Some(found));
            }
            continue;
        }
        if meta.file_type().is_file()
            && is_sqlite_store_name(&name_str)
            && name_str != "hsts-storage.sqlite"
            && meta.len() >= 16
            && starts_with_plain_sqlite(&path)?
        {
            return Ok(Some(format!("plain database beside envelope: {rel}")));
        }
    }
    Ok(None)
}

pub(crate) fn starts_with_plain_sqlite(path: &Path) -> io::Result<bool> {
    let Some(bytes) = read_regular_file(path, 16)? else {
        return Ok(false);
    };
    Ok(bytes.len() == 16 && bytes.as_slice() == SQLITE_PLAIN_HEADER)
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "protection path is not a real directory",
            ));
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)?;
    }
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn read_regular_file(path: &Path, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    {
        use rustix::fs::{fstat, open, FileType, Mode, OFlags};
        use rustix::io::Errno;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match open(path, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let st = fstat(&fd)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        let file = File::from(fd);
        let mut out = Vec::new();
        file.take(u64::try_from(max_bytes).unwrap_or(u64::MAX))
            .read_to_end(&mut out)?;
        Ok(Some(out))
    }
    #[cfg(not(unix))]
    {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_file() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "expected a regular file",
                ));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        }
        let file = File::open(path)?;
        let mut out = Vec::new();
        file.take(u64::try_from(max_bytes).unwrap_or(u64::MAX))
            .read_to_end(&mut out)?;
        Ok(Some(out))
    }
}

fn atomic_write_in_dir(
    dir: &Path,
    temp_name: &str,
    final_name: &str,
    bytes: &[u8],
) -> io::Result<()> {
    #[cfg(unix)]
    {
        use keeper_vault::{Dir, Folder as _};
        let handle = Dir::open(dir)?;
        let _ = handle.remove(temp_name)?;
        let mut new = handle.create(temp_name)?;
        handle.write(&mut new, bytes)?;
        handle.sync(new)?;
        handle.rename(temp_name, final_name)?;
        handle.sync_folder()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let temp_path = dir.join(temp_name);
        let final_path = dir.join(final_name);
        let _ = std::fs::remove_file(&temp_path);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // Never unlink `final_path` before replacing it: `std::fs::rename`
        // replaces atomically (`MoveFileExW(MOVEFILE_REPLACE_EXISTING)` on
        // Windows), leaving the prior durable journal intact on error.
        if let Err(err) = std::fs::rename(&temp_path, &final_path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err);
        }
        sync_existing_file(&final_path)?;
        Ok(())
    }
}

fn sync_existing_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::{fstat, open, FileType, Mode, OFlags};
        let fd = open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let st = fstat(&fd)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        File::from(fd).sync_all()
    }
    #[cfg(not(unix))]
    {
        // On Windows, `FlushFileBuffers` requires write access (`GENERIC_WRITE`);
        // open read+write without truncating or creating.
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?
            .sync_all()
    }
}

pub(crate) fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::{open, Mode, OFlags};
        let fd = open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        File::from(fd).sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use keeper_vault::{Dir, EntryKey, Folders, Platform, Protection, RecoveryKey};

    fn make_test_vault(base: &Path) -> keeper_vault::Vault {
        let env_dir = base.join("vault_env");
        let latch_dir = base.join("vault_latch");
        std::fs::create_dir_all(&env_dir).expect("env dir");
        std::fs::create_dir_all(&latch_dir).expect("latch dir");
        let entry = EntryKey::generate().expect("entry");
        let recovery = RecoveryKey::generate().expect("recovery");
        let mut prot = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&env_dir).expect("env"),
                latches: Dir::open(&latch_dir).expect("latch"),
            },
        );
        prot.create(&entry, &recovery, false)
            .expect("create vault")
            .vault
    }

    #[test]
    fn enospc_reclaims_reserve_only_in_critical_states() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let store = JournalStore::new(&data_dir);
        let mut lock = store.acquire_run_lock().expect("lock");
        store.reserve_room(&mut lock).expect("reserve");
        assert!(store.reserve_path().is_file());
        assert_eq!(
            std::fs::metadata(store.reserve_path())
                .expect("reserve meta")
                .len(),
            u64::try_from(RESERVE_BYTES).expect("reserve bytes fits u64")
        );

        let vault = make_test_vault(dir.path());
        let jkey = vault.journal_key().expect("jkey");
        let auth = JournalAuth::TargetRoot {
            header: *vault.header(),
            key: &jkey,
        };
        let mut rec = JournalRecord::planned(
            [7_u8; 16],
            Direction::Forward,
            None,
            Some(RootRef::from_header(vault.header())),
            Vec::new(),
        );
        rec.state = MigrationState::Copy;
        let bytes = encode(&rec, &auth).expect("encode");

        // Non-critical phase (`Copy`): ENOSPC must NOT consume the reserve.
        let mut attempts = 0_usize;
        let err = store
            .write_framed_with(&bytes, rec.state.may_consume_reserve(), |_, _, _, _| {
                attempts += 1;
                Err(io::Error::new(ErrorKind::StorageFull, "disk full"))
            })
            .expect_err("Copy phase must not spend reserve");
        assert!(matches!(err, JournalError::Io(_)));
        assert_eq!(attempts, 1);
        assert!(store.reserve_path().exists(), "reserve must stay intact");

        // Critical phase (`SwitchingStores`): ENOSPC releases reserve and retries once.
        rec.state = MigrationState::SwitchingStores { next_index: 0 };
        let critical_bytes = encode(&rec, &auth).expect("encode critical");
        let mut critical_attempts = 0_usize;
        store
            .write_framed_with(
                &critical_bytes,
                rec.state.may_consume_reserve(),
                |d, tmp, fin, b| {
                    critical_attempts += 1;
                    if critical_attempts == 1 {
                        Err(io::Error::new(ErrorKind::StorageFull, "disk full"))
                    } else {
                        atomic_write_in_dir(d, tmp, fin, b)
                    }
                },
            )
            .expect("critical write should succeed after reclaiming reserve");
        assert_eq!(critical_attempts, 2);
        assert!(
            !store.reserve_path().exists(),
            "reserve must be released to create room"
        );
        let loaded = store.load_verified(&auth).expect("load");
        assert_eq!(loaded, rec);
    }

    #[test]
    fn live_rename_followed_by_sync_folder_error_refuses_rollback_and_stale_advance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let store = JournalStore::new(&data_dir);
        let mut lock = store.acquire_run_lock().expect("lock");
        let vault = make_test_vault(dir.path());
        let jkey = vault.journal_key().expect("jkey");
        let auth = JournalAuth::TargetRoot {
            header: *vault.header(),
            key: &jkey,
        };

        let mut verify_live = JournalRecord::planned(
            [9_u8; 16],
            Direction::Forward,
            None,
            Some(RootRef::from_header(vault.header())),
            Vec::new(),
        );
        verify_live.state = MigrationState::VerifyLive;
        let verify_bytes = encode(&verify_live, &auth).expect("encode verify_live");
        store
            .write_framed(&verify_bytes, false)
            .expect("seed verify_live");

        let mut live = verify_live.clone();
        live.state = MigrationState::Live;
        let live_bytes = encode(&live, &auth).expect("encode live");

        // Simulate atomic rename landing on disk, followed by a sync_folder I/O failure!
        let write_err = store
            .write_framed_with(&live_bytes, true, |d, tmp, fin, b| {
                atomic_write_in_dir(d, tmp, fin, b)?;
                Err(io::Error::other(
                    "simulated sync_folder failure after rename",
                ))
            })
            .expect_err("sync_folder error surfaces to caller");
        assert!(matches!(write_err, JournalError::Io(_)));

        // Even though the caller still holds `verify_live` in memory, rollback
        // MUST re-read `LIVE` from disk and refuse unconditionally.
        let rb = store.assert_rollback_allowed(&mut lock, &auth);
        assert!(
            matches!(rb, Err(JournalError::RollbackRefusedAfterLive)),
            "expected RollbackRefusedAfterLive, got {rb:?}"
        );

        // And trying to advance using the stale in-memory `verify_live` record is rejected.
        let mut stale_next = verify_live.clone();
        stale_next.state = MigrationState::VerifyLive;
        let adv = store.advance(&mut lock, &verify_live, &stale_next, &auth, &auth);
        assert!(
            matches!(
                adv,
                Err(JournalError::StaleState {
                    on_disk: MigrationState::Live,
                    expected: MigrationState::VerifyLive,
                })
            ),
            "expected StaleState, got {adv:?}"
        );
    }
}
