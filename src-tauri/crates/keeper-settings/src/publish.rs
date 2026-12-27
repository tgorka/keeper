//! A home document a person saved in their own drive, published: its text
//! written to its domain's `config_values` row as that person.
//!
//! [`refusal`] judges the text before anything is written; [`save`] writes
//! the row, or keeps the document waiting; [`publication`] says how it
//! stands, for the line beside the file. The server is the authority and may
//! still refuse what passes here.
//!
//! **Waiting.** While the replica has no live link, or an earlier commit of
//! the same row is still on its way, the document is a file beside the
//! replica, one per key, and not yet a commit: a commit in the outbox cannot
//! be taken back, and a later Save must replace the document, not follow it.
//! [`send_waiting`] commits it once the link is live and the row is free.
//!
//! **The base.** A commit names the version of the row as it was at the Save,
//! so a document published elsewhere in the meantime is a conflict, never
//! silently replaced. After an earlier commit of this device's own it names
//! the version that commit made.
//!
//! A connection's documents (`crate::connections`) go the same way, each under
//! a key of its own. An empty text takes one of them away.

use std::path::{Path, PathBuf};

use keeper_ports::{LinkState, RowOp, Source, CONFLICT};
use keeper_settings_api::config::{check_config_write, ConfigWriter, Role};
use keeper_settings_api::connections;
use keeper_settings_api::home::{HomeFault, LayerKind, CHANNELS_KEY, FEATURES_KEY, KEYS};
use keeper_settings_api::publish::check_document;
use keeper_settings_api::search::SEARCH_KEY;
use keeper_settings_api::versions::VERSIONS_KEY;
use keeper_settings_api::write::DomainKind;
use keeper_settings_api::{limits, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use ts_rs::TS;

use crate::seed::row_text;
use crate::SettingsError;

/// The table of a domain's shared documents.
pub(crate) const TABLE: &str = "config_values";

/// The documents this device publishes: those of a drive's home, what the drive
/// leaves out of the search ([`crate::left_out`]) and how long it keeps old
/// versions ([`crate::old_versions`]). A connection's is beside them where it
/// waits ([`waiting_connections`]).
fn documents() -> impl Iterator<Item = &'static str> {
    KEYS.into_iter().chain([SEARCH_KEY, VERSIONS_KEY])
}

/// The keys of the connections' documents that wait in `dir`.
pub(crate) fn waiting_connections(dir: &Path) -> Result<Vec<String>, SettingsError> {
    let first = waiting_name(connections::PREFIX);
    let mut keys = Vec::new();
    for name in waiting_io::list(dir)? {
        let key = name
            .strip_prefix(&first)
            .and_then(|rest| rest.strip_suffix(".json"))
            .map(|rest| format!("{}{rest}", connections::PREFIX));
        keys.extend(key.filter(|key| connections::name_of(key).is_some_and(connections::is_name)));
    }
    keys.sort();
    Ok(keys)
}

/// Whether `name` carries the sealed file ending (`.kseal`) under the exact
/// Unicode case-folding rule `keeper_ports::sealed` uses
/// (`keeper_paths::names::same_entry_folded`), catching `.kseal`, `.KSEAL`,
/// `.Kseal`, and `.kſeal` even on case-sensitive volumes.
#[must_use]
pub fn has_sealed_ending(name: &str) -> bool {
    let Some((at, _)) = name.rmatch_indices('.').next() else {
        return false;
    };
    let (stem, end) = name.split_at(at);
    !stem.is_empty()
        && keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING)
}

/// Whether `entry` is a sealed companion of `plain` under the exact Unicode
/// case-folding rule `keeper_ports::sealed` uses (`same_entry_folded`).
#[must_use]
pub fn is_sealed_companion(entry: &str, plain: &str) -> bool {
    let Some((at, _)) = entry.rmatch_indices('.').next() else {
        return false;
    };
    let (stem, end) = entry.split_at(at);
    keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING)
        && keeper_paths::names::same_entry_folded(stem, plain)
}

/// Remove every readable waiting document in `dir` and then remove `dir` if
/// empty (used when the person leaves a domain).
///
/// Fails closed: if `dir` holds a sealed (`.kseal`), unreadable, symlinked,
/// non-regular, or corrupt waiting file, that file is **never** deleted and an
/// error is returned.
///
/// # Errors
///
/// One or more files in `dir` could not be verified or removed safely.
pub fn drop_waiting(dir: &Path) -> Result<(), SettingsError> {
    waiting_io::drop_dir(dir)
}

/// Like [`drop_waiting`], additionally rejecting any symbolic link at ANY path
/// component strictly below `root` down to `dir` so a symlinked server or
/// database directory inside a data directory can never redirect cleanup
/// outside `root`.
///
/// # Errors
///
/// `dir` escapes `root`, traverses a symbolic link below `root`, or contains a
/// waiting file that could not be verified or removed safely.
pub fn drop_waiting_under(root: &Path, dir: &Path) -> Result<(), SettingsError> {
    waiting_io::drop_dir_under(root, dir)
}

/// Whether `text` takes the connection `key` away: its document is never empty.
fn is_removal(key: &str, text: &str) -> bool {
    text.is_empty() && connections::name_of(key).is_some()
}

/// How a settings file stands with its domain, as the editor shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SettingsPublicationVm {
    pub state: SettingsPublicationState,
    /// One line of plain English.
    pub sentence: String,
    /// Saving the same text again may publish it.
    pub again: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SettingsPublicationState {
    /// The domain holds this text.
    Published,
    /// It is on its way, or waits for this device to be online.
    Waiting,
    NotPublished,
}

/// Why a document is not published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotPublished {
    /// The file names no domain the person is in. One sentence for a domain
    /// that exists and for one that does not.
    NoSuchDrive,
    /// The server no longer accepts this device: nothing of it syncs.
    DeviceRemoved,
    /// The device opens several personal domains and cannot tell whose is
    /// whose, as [`crate::home::read`] cannot.
    SeveralPersonal,
    /// The domain's documents never reached this device: what a write would
    /// replace is not known.
    NotHere,
    /// The general domain: the operator's alone.
    OperatorOnly,
    /// The person holds no delegation of this key.
    NotDelegated(&'static str),
    /// The document is its drive's owner's alone, and that is somebody else.
    NotOwner,
    Fault(HomeFault),
    /// The text names a domain of the person's own list.
    NamesDrive,
    TooLong,
    /// Another write of the row came first.
    ChangedElsewhere,
    /// The server refused it. Its reason is not said: it can tell that a word
    /// in the text is the name of a domain the person is not in.
    Refused,
    /// The file holds a text its domain does not, and nobody pressed Save.
    NotSaved,
    /// The device could not write it.
    Failed,
    /// keeper's background service does not know how to publish.
    OlderService,
}

impl NotPublished {
    pub(crate) fn sentence(&self) -> String {
        match self {
            Self::NoSuchDrive => {
                "Not published. This file's name does not start with the name of a drive you \
                 are in."
                    .to_owned()
            }
            Self::DeviceRemoved => "Not published. This device was removed from the server and no \
                                    longer syncs."
                .to_owned(),
            Self::SeveralPersonal => "Not published. This device opens more than one personal \
                                      drive, so keeper cannot tell which is yours."
                .to_owned(),
            Self::NotHere => "Not published. That drive's settings are not on this device yet. \
                              Save again in a moment."
                .to_owned(),
            Self::OperatorOnly => "Not published. Only the operator of your keeper server \
                                   changes that drive's settings."
                .to_owned(),
            Self::NotDelegated(key) => format!(
                "Not published. You may not change that drive's {}. The operator of your keeper \
                 server can allow it.",
                match *key {
                    CHANNELS_KEY => "channel",
                    FEATURES_KEY => "features",
                    _ => "card",
                }
            ),
            Self::NotOwner => {
                "Not published. Only the owner of that drive can change this.".to_owned()
            }
            Self::Fault(fault) => format!("Not published. {fault}"),
            Self::NamesDrive => "Not published. The text names a drive, and settings may not, \
                                 even in a comment."
                .to_owned(),
            Self::TooLong => format!(
                "Not published. This document is longer than {} KB.",
                limits().setting_value_max_bytes / 1024
            ),
            Self::ChangedElsewhere => "Not published. These settings were changed elsewhere \
                                       first. Save again to replace them."
                .to_owned(),
            Self::Refused => "Not published. The server did not accept this document.".to_owned(),
            Self::NotSaved => "Not published yet. Save to publish it.".to_owned(),
            Self::Failed => {
                "Not published. keeper could not write it on this device. Save again.".to_owned()
            }
            Self::OlderService => "Saved, but not published. keeper's background service is older \
                                   than this window. Restart it, then save again."
                .to_owned(),
        }
    }

    /// Whether the same text, saved again, may be published: not one its own
    /// words keep back, nor a file of the wrong name or domain.
    fn again(&self) -> bool {
        !matches!(
            self,
            Self::NoSuchDrive
                | Self::SeveralPersonal
                | Self::OperatorOnly
                | Self::Fault(_)
                | Self::NamesDrive
                | Self::TooLong
        )
    }
}

impl From<NotPublished> for SettingsPublicationVm {
    fn from(why: NotPublished) -> Self {
        Self {
            state: SettingsPublicationState::NotPublished,
            sentence: why.sentence(),
            again: why.again(),
        }
    }
}

/// The domain a document goes to, as this device knows it.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub source: &'a Source,
    pub kind: DomainKind,
    /// The keys discovery says the person was delegated there.
    pub delegated: &'a [String],
    /// Every domain the person is in.
    pub domains: &'a [&'a str],
    /// Whether the server removed this device.
    pub removed: bool,
    /// Where a document waits ([`send_waiting`]): the replica's own place.
    pub waiting: &'a Path,
}

/// Why `text` may not be published as `key` in `target`, as far as this
/// device can tell; `None` when it may.
#[must_use]
pub fn refusal(target: &Target<'_>, key: &str, text: &str) -> Option<NotPublished> {
    let layer = match target.kind {
        DomainKind::General => return Some(NotPublished::OperatorOnly),
        DomainKind::Group => LayerKind::Group,
        DomainKind::Personal => LayerKind::Person,
    };
    // What was delegated is not known any more either.
    if target.removed {
        return Some(NotPublished::DeviceRemoved);
    }
    // The contract's own rule, as a member: discovery listed the domain. What
    // the drive leaves out and what it follows is its owner's to say, and
    // whether that is this person no device is told: the server judges it.
    let home = KEYS.into_iter().find(|home| *home == key);
    let writer = ConfigWriter::Person {
        role: home.is_none().then_some(Role::Owner),
        member: true,
        delegated: target.delegated.to_vec(),
    };
    let ruled = check_config_write(&writer, target.kind, key, text, target.domains, &limits());
    // The others are written by keeper itself.
    if let Some(home) = home {
        if ruled == Err(Refusal::ConfigNotDelegated) {
            return Some(NotPublished::NotDelegated(home));
        }
        if let Err(fault) = check_document(home, text, layer) {
            return Some(NotPublished::Fault(fault));
        }
    }
    match ruled {
        Ok(()) => None,
        Err(Refusal::ConfigNamesDomain) => Some(NotPublished::NamesDrive),
        // The key is one keeper made and well formed: only the length is left.
        Err(Refusal::ConfigMalformed) => Some(NotPublished::TooLong),
        Err(_) => Some(NotPublished::Refused),
    }
}

/// The person saved `text` as `key` of `target`: whatever waited for the key
/// is set aside, and the text is written, or waits for the link, unless
/// [`refusal`] names a reason or the domain holds it already.
///
/// # Errors
///
/// Nothing was written and nothing waits.
pub fn save(target: &Target<'_>, key: &str, text: &str, now_ms: i64) -> Result<(), SettingsError> {
    withdraw(target.waiting, key)?;
    if refusal(target, key, text).is_some() {
        return Ok(());
    }
    let row = Row::read(target.source, key)?;
    if row.holds(key, text) {
        return Ok(());
    }
    let sent = target.source.replica.row_writes(TABLE, key, None)?.pending;
    if connected(target.source) && sent.is_empty() {
        match commit(target.source, key, text, row.version, now_ms) {
            Ok(()) => return Ok(()),
            // The replica may be closing to open again: the next one sends it.
            Err(error) => tracing::warn!(
                domain = %target.source.database, key, %error,
                "a saved settings document was not written; it waits"
            ),
        }
    }
    keep(
        target.waiting,
        &Waiting {
            key: key.to_owned(),
            text: text.to_owned(),
            base_version: row.version,
            // The row as this device sees it is the commit on its way.
            after: row.text.filter(|_| !sent.is_empty()),
        },
    )
}

/// Commit the documents waiting in `waiting` for `source`'s domain, once its
/// link is live and no earlier commit of the row is on its way. Each goes
/// once: one a crash left behind its own commit is only dropped.
///
/// # Errors
///
/// What was not committed still waits. Returns `true` only when at least one
/// waiting document was committed or withdrawn.
pub fn send_waiting(source: &Source, waiting: &Path, now_ms: i64) -> Result<bool, SettingsError> {
    if !connected(source) {
        return Ok(false);
    }
    let connections = waiting_connections(waiting)?;
    let mut keys: Vec<&str> = documents().collect();
    keys.extend(connections.iter().map(String::as_str));
    let mut changed = false;
    for key in keys {
        let Some(held) = held(waiting, key)? else {
            continue;
        };
        // Neither replaced nor followed while it may still be refused: the
        // replica's next change asks again.
        if !source
            .replica
            .row_writes(TABLE, key, None)?
            .pending
            .is_empty()
        {
            continue;
        }
        let row = Row::read(source, key)?;
        if !row.holds(key, &held.text) {
            let mut base = held.base_version;
            // The earlier commit was taken, and its row is what this one was
            // saved over. Any other text there is somebody else's, or the one
            // the earlier commit did not replace: the base of the Save judges.
            if held.after.is_some() && held.after == row.text {
                if row.version <= base {
                    // Taken, and its version has not come back yet.
                    continue;
                }
                base = row.version;
            }
            commit(source, key, &held.text, base, now_ms)?;
        }
        withdraw(waiting, key)?;
        changed = true;
    }
    Ok(changed)
}

/// How `text`, the text of the file, stands as `key` of `target`.
///
/// # Errors
///
/// This device's own copy does not read.
pub fn publication(
    target: &Target<'_>,
    key: &'static str,
    text: &str,
) -> Result<SettingsPublicationVm, SettingsError> {
    let source = target.source;
    let row = Row::read(source, key)?;
    let sent = source.replica.row_writes(TABLE, key, None)?.pending;
    // What the last Save left to be published, if it is not yet.
    let due = match held(target.waiting, key)? {
        Some(held) => Some(held.text),
        None if !sent.is_empty() => row.text.clone(),
        None => None,
    };
    if let Some(due) = due {
        // Of any other text the file holds, neither that it waits nor that it
        // is published would stay true.
        if due != text || target.removed {
            let why = refusal(target, key, text).unwrap_or(NotPublished::NotSaved);
            return Ok(why.into());
        }
        return Ok(SettingsPublicationVm {
            state: SettingsPublicationState::Waiting,
            sentence: if connected(source) {
                "Publishing…"
            } else {
                "Waiting. It is published when this device is online."
            }
            .to_owned(),
            again: false,
        });
    }
    if row.text.as_deref() == Some(text) {
        return Ok(SettingsPublicationVm {
            state: SettingsPublicationState::Published,
            sentence: "Published.".to_owned(),
            again: false,
        });
    }
    if let Some(why) = refusal(target, key, text) {
        return Ok(why.into());
    }
    // The refusal of this very text: one of an older text says nothing of it.
    let refused = source.replica.refused_commits(TABLE)?;
    let Some(refused) = refused.iter().find(|refused| {
        refused.rows.iter().any(|(table, row)| {
            table == TABLE
                && row.get("key").and_then(Value::as_str) == Some(key)
                && text_of(source, row).as_deref() == Some(text)
        })
    }) else {
        return Ok(NotPublished::NotSaved.into());
    };
    let why = match refused.rejection.code.as_str() {
        CONFLICT => NotPublished::ChangedElsewhere,
        code if code == Refusal::ConfigNotDelegated.code()
            || code == Refusal::ConfigWriterRefused.code() =>
        {
            NotPublished::NotDelegated(key)
        }
        _ => NotPublished::Refused,
    };
    Ok(why.into())
}

pub(crate) fn connected(source: &Source) -> bool {
    source.replica.state().link == LinkState::Connected
}

/// The row of a key as this device sees it, its own unsent writes included.
pub(crate) struct Row {
    pub(crate) text: Option<String>,
    /// Whether there is one at all, though its text may not read.
    pub(crate) is_there: bool,
    revision: i64,
    /// The server's version of the row; 0 when the server holds none, which
    /// as a base means "only if there is still none".
    version: i64,
}

impl Row {
    pub(crate) fn read(source: &Source, key: &str) -> Result<Row, SettingsError> {
        let rows = source.replica.query(
            "SELECT key, value, value_blob, revision, _sync_version AS version \
             FROM config_values WHERE key = ?1",
            &[json!(key)],
        )?;
        let Some(row) = rows
            .iter()
            .find(|row| row.get("key").and_then(Value::as_str) == Some(key))
        else {
            return Ok(Row {
                text: None,
                is_there: false,
                revision: 0,
                version: 0,
            });
        };
        let number = |column: &str| row.get(column).and_then(Value::as_i64).unwrap_or(0);
        Ok(Row {
            text: text_of(source, row),
            is_there: true,
            revision: number("revision"),
            version: number("version").max(0),
        })
    }

    /// Whether writing `text` as `key` would change nothing.
    fn holds(&self, key: &str, text: &str) -> bool {
        self.text.as_deref() == Some(text) || (is_removal(key, text) && !self.is_there)
    }
}

/// The document a row holds; `None` for one with no readable text, which is no
/// document.
pub(crate) fn text_of(source: &Source, row: &Map<String, Value>) -> Option<String> {
    row_text(row, |blob| source.replica.cached_blob(blob)).ok()
}

fn commit(
    source: &Source,
    key: &str,
    text: &str,
    base_version: i64,
    now_ms: i64,
) -> Result<(), SettingsError> {
    let refused = source.replica.row_writes(TABLE, key, None)?.refused;
    let mut earlier: Vec<String> = refused
        .into_iter()
        .map(|refused| refused.commit_id)
        .collect();
    if connections::name_of(key).is_some() {
        // What was refused of the drive's other connections was said, and the
        // server judges anew whether this person is its owner.
        for write in crate::connections::refused(source)? {
            if !earlier.contains(&write.commit_id) {
                earlier.push(write.commit_id);
            }
        }
    }
    if is_removal(key, text) {
        let op = RowOp::Delete {
            table: TABLE.to_owned(),
            row_id: key.to_owned(),
            base_version: Some(base_version),
        };
        source.replica.mutate_superseding(vec![op], earlier)?;
        source.replica.sync_now();
        tracing::info!(domain = %source.database, key, "a settings document was taken away");
        return Ok(());
    }
    let revision = Row::read(source, key)?.revision + 1;
    let values = Map::from_iter([
        ("key".to_owned(), json!(key)),
        ("dir".to_owned(), json!(source.database)),
        // A JSON column: the text as a JSON string.
        ("value".to_owned(), json!(json!(text).to_string())),
        ("value_blob".to_owned(), Value::Null),
        ("revision".to_owned(), json!(revision)),
        ("issuer".to_owned(), json!(source.actor)),
        ("updated_at_ms".to_owned(), json!(now_ms)),
        ("author_actor".to_owned(), json!(source.actor)),
        ("author_client".to_owned(), json!(source.client)),
    ]);
    let op = RowOp::Upsert {
        table: TABLE.to_owned(),
        values,
        base_version: Some(base_version),
    };
    source.replica.mutate_superseding(vec![op], earlier)?;
    source.replica.sync_now();
    tracing::info!(domain = %source.database, key, "a settings document was sent to its domain");
    Ok(())
}

/// One document waiting for the link.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Waiting {
    key: String,
    pub(crate) text: String,
    /// The row's version at the Save ([`Row::version`]).
    base_version: i64,
    /// The text of this device's own commit that was on its way at the Save.
    #[serde(default)]
    after: Option<String>,
}

fn waiting_name(key: &str) -> String {
    key.replace('/', "-")
}

fn waiting_file(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{}.json", waiting_name(key)))
}

pub(crate) fn held(dir: &Path, key: &str) -> Result<Option<Waiting>, SettingsError> {
    waiting_io::read(dir, key)
}

/// Whole or not at all, and on the disk before it is answered as waiting.
fn keep(dir: &Path, waiting: &Waiting) -> Result<(), SettingsError> {
    waiting_io::write(dir, waiting)
}

fn withdraw(dir: &Path, key: &str) -> Result<(), SettingsError> {
    let _ = waiting_io::remove(dir, key)?;
    Ok(())
}

fn waiting_error(error: &std::io::Error) -> SettingsError {
    SettingsError::Table(format!("a waiting document: {error}"))
}

/// Single filesystem seam for `<waiting_dir>` (`settings_waiting`).
///
/// Ready for encryption story 1.8 to swap directly to
/// `keeper_ports::sealed::Store::SettingsWaiting` via `keeper_ports::sealed::files()`.
/// Intentionally does **not** call `keeper_ports::sealed::files()` yet (which
/// requires the startup side installer from 1.8), while already matching its
/// fail-closed guarantees:
/// - Uses `keeper_ports::sealed::open_folder` on Unix so dangling ancestor
///   symlinks and searchable-but-unlistable directories fail closed instead of
///   looking absent.
/// - Only an absent file (with no `.kseal` companion, checked case-insensitively)
///   returns `Ok(None)`.
/// - Unreadable, symlinked, non-regular, `.kseal`, corrupt-JSON, or
///   key-mismatched files return an error and are **never** treated as empty,
///   **never** overwritten, and **never** deleted.
/// - Note: before story 1.8 switches this seam to `keeper_ports::sealed::files()`
///   (which uses dirfd `openat(..., O_NOFOLLOW | O_NONBLOCK)`), pathname checks
///   cannot completely eliminate external out-of-process TOCTOU replacement.
mod waiting_io {
    use std::ffi::OsString;
    use std::io::{ErrorKind, Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, PoisonError};

    use keeper_ports::sealed::{plain_names, SEALED_ENDING};
    use keeper_settings_api::connections;

    use super::{
        documents, has_sealed_ending, is_sealed_companion, waiting_error, waiting_file, Waiting,
    };
    use crate::SettingsError;

    /// Serialises read/write/remove operations on waiting files within one
    /// process so a concurrent write cannot race a read-before-replace check.
    static IO_LOCK: Mutex<()> = Mutex::new(());

    enum ReadOutcome {
        Absent,
        Open(Waiting),
        Closed(SettingsError),
    }

    fn append_ending(path: &Path, ending: &str) -> PathBuf {
        let mut os = path.as_os_str().to_os_string();
        os.push(ending);
        PathBuf::from(os)
    }

    /// True only for canonical publishable keys (`documents()` or
    /// `connections/<valid-name>.toml`), making `waiting_name`'s `/` -> `-`
    /// mapping injective so key-mismatched files cannot pass `read` or `drop_dir`.
    fn is_canonical_waiting_key(key: &str) -> bool {
        documents().any(|known| known == key)
            || connections::name_of(key).is_some_and(connections::is_name)
    }

    #[cfg(unix)]
    fn check_dir_mode(dir: &Path, follow_leaf: bool) -> Result<bool, SettingsError> {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        let linked = if follow_leaf {
            LinkedFolder::Followed
        } else {
            LinkedFolder::Refused
        };
        match open_folder(dir, linked) {
            Ok(Some(_)) => Ok(true),
            Ok(None) => Ok(false),
            Err(error) => Err(waiting_error(&error)),
        }
    }

    #[cfg(not(unix))]
    fn check_dir_mode(dir: &Path, follow_leaf: bool) -> Result<bool, SettingsError> {
        if !follow_leaf {
            match std::fs::symlink_metadata(dir) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(SettingsError::Table(
                        "refusing to delete through a symbolic link waiting folder".to_owned(),
                    ));
                }
                Ok(_) | Err(_) => {}
            }
        }
        match std::fs::metadata(dir) {
            Ok(meta) if meta.is_dir() => {
                let _ = std::fs::read_dir(dir).map_err(|error| waiting_error(&error))?;
                Ok(true)
            }
            Ok(_) => Err(SettingsError::Table(
                "a waiting document folder is not a directory".to_owned(),
            )),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut cur = Some(dir);
                while let Some(path) = cur {
                    match std::fs::symlink_metadata(path) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            return Err(SettingsError::Table(
                                "a waiting document ancestor is a broken symbolic link".to_owned(),
                            ));
                        }
                        Ok(meta) if meta.is_dir() => {
                            let _ = std::fs::read_dir(path).map_err(|err| waiting_error(&err))?;
                            return Ok(false);
                        }
                        Ok(_) => {
                            return Err(SettingsError::Table(
                                "a waiting document ancestor is not a directory".to_owned(),
                            ));
                        }
                        Err(err) if err.kind() == ErrorKind::NotFound => {
                            cur = path.parent();
                        }
                        Err(err) => return Err(waiting_error(&err)),
                    }
                }
                Ok(false)
            }
            Err(error) => Err(waiting_error(&error)),
        }
    }

    fn check_dir(dir: &Path) -> Result<bool, SettingsError> {
        check_dir_mode(dir, true)
    }

    fn has_sealed_companion(path: &Path) -> Result<bool, SettingsError> {
        let sealed = append_ending(path, SEALED_ENDING);
        match std::fs::symlink_metadata(&sealed) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(waiting_error(&error)),
        }
        // Catch mixed-case & Unicode-folded `.kseal` companions (e.g. `.KSEAL`,
        // `.Kseal`, `.kſeal`) even on case-sensitive volumes.
        let (Some(parent), Some(plain_name)) =
            (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return Ok(false);
        };
        let entries = match std::fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(waiting_error(&error)),
        };
        for entry in entries {
            let entry = entry.map_err(|error| waiting_error(&error))?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| is_sealed_companion(name, plain_name))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn read_regular_file(path: &Path) -> Result<Option<Vec<u8>>, SettingsError> {
        if has_sealed_companion(path)? {
            return Err(SettingsError::Table(
                "a sealed waiting document stands here".to_owned(),
            ));
        }

        let lmeta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(waiting_error(&error)),
        };
        if lmeta.file_type().is_symlink() {
            return Err(SettingsError::Table(
                "a waiting document is a symbolic link".to_owned(),
            ));
        }
        if !lmeta.file_type().is_file() {
            return Err(SettingsError::Table(
                "a waiting document is not a regular file".to_owned(),
            ));
        }

        let mut file = std::fs::File::open(path).map_err(|error| waiting_error(&error))?;
        let fmeta = file.metadata().map_err(|error| waiting_error(&error))?;
        if !fmeta.file_type().is_file() {
            return Err(SettingsError::Table(
                "a waiting document is not a regular file".to_owned(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
                return Err(SettingsError::Table(
                    "a waiting document changed while opening".to_owned(),
                ));
            }
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| waiting_error(&error))?;
        Ok(Some(bytes))
    }

    fn read_locked(dir: &Path, key: &str) -> ReadOutcome {
        match check_dir(dir) {
            Ok(false) => return ReadOutcome::Absent,
            Ok(true) => {}
            Err(error) => return ReadOutcome::Closed(error),
        }
        let path = waiting_file(dir, key);
        let bytes = match read_regular_file(&path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return ReadOutcome::Absent,
            Err(error) => return ReadOutcome::Closed(error),
        };
        match serde_json::from_slice::<Waiting>(&bytes) {
            Ok(held) if held.key == key && is_canonical_waiting_key(&held.key) => {
                ReadOutcome::Open(held)
            }
            Ok(_) => ReadOutcome::Closed(SettingsError::Malformed(
                "waiting document key does not match file name".to_owned(),
            )),
            Err(error) => ReadOutcome::Closed(SettingsError::Malformed(error.to_string())),
        }
    }

    pub(super) fn list(dir: &Path) -> Result<Vec<String>, SettingsError> {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        if !check_dir(dir)? {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(dir).map_err(|error| waiting_error(&error))?;
        let mut raw = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| waiting_error(&error))?;
            raw.push(entry.file_name());
        }
        Ok(plain_names(raw))
    }

    pub(super) fn read(dir: &Path, key: &str) -> Result<Option<Waiting>, SettingsError> {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        match read_locked(dir, key) {
            ReadOutcome::Absent => Ok(None),
            ReadOutcome::Open(held) => Ok(Some(held)),
            ReadOutcome::Closed(error) => Err(error),
        }
    }

    pub(super) fn write(dir: &Path, waiting: &Waiting) -> Result<(), SettingsError> {
        if !is_canonical_waiting_key(&waiting.key) {
            return Err(SettingsError::Malformed(
                "waiting document key is not a canonical publishable key".to_owned(),
            ));
        }
        let bytes = serde_json::to_vec(waiting)
            .map_err(|error| SettingsError::Malformed(error.to_string()))?;
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        if let ReadOutcome::Closed(error) = read_locked(dir, &waiting.key) {
            return Err(error);
        }
        ensure_private_dir(dir).map_err(|error| waiting_error(&error))?;
        let mut staged =
            tempfile::NamedTempFile::new_in(dir).map_err(|error| waiting_error(&error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            staged
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|error| waiting_error(&error))?;
        }
        staged
            .write_all(&bytes)
            .and_then(|()| staged.as_file().sync_all())
            .map_err(|error| waiting_error(&error))?;
        staged
            .persist(waiting_file(dir, &waiting.key))
            .map_err(|error| waiting_error(&error.error))?;
        sync_dir(dir).map_err(|error| waiting_error(&error))
    }

    pub(super) fn remove(dir: &Path, key: &str) -> Result<bool, SettingsError> {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        match read_locked(dir, key) {
            ReadOutcome::Absent => Ok(false),
            ReadOutcome::Closed(error) => Err(error),
            ReadOutcome::Open(_) => {
                match std::fs::remove_file(waiting_file(dir, key)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
                    Err(error) => return Err(waiting_error(&error)),
                }
                sync_dir(dir).map_err(|error| waiting_error(&error))?;
                Ok(true)
            }
        }
    }

    fn is_unfinished_name(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        name.starts_with(".tmp")
            || lower.ends_with(".tmp")
            || lower.ends_with(".new")
            || lower.ends_with(".part")
    }

    pub(super) fn drop_dir(dir: &Path) -> Result<(), SettingsError> {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        drop_dir_locked(dir)
    }

    pub(super) fn drop_dir_under(root: &Path, dir: &Path) -> Result<(), SettingsError> {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let rel = dir.strip_prefix(root).map_err(|_| {
            SettingsError::Table("waiting directory lies outside data root".to_owned())
        })?;
        let mut cur = root.to_path_buf();
        for comp in rel.components() {
            let std::path::Component::Normal(part) = comp else {
                return Err(SettingsError::Table(
                    "waiting directory path contains non-normal component".to_owned(),
                ));
            };
            cur.push(part);
            match std::fs::symlink_metadata(&cur) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(waiting_error(&error)),
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(SettingsError::Table(
                        "refusing to delete waiting files through a symbolic link under data root"
                            .to_owned(),
                    ));
                }
                Ok(meta) if !meta.is_dir() => {
                    return Err(SettingsError::Table(
                        "a waiting document ancestor is not a directory".to_owned(),
                    ));
                }
                Ok(_) => {}
            }
        }
        drop_dir_locked(dir)
    }

    fn drop_dir_locked(dir: &Path) -> Result<(), SettingsError> {
        // Never follow a symlinked waiting directory during cleanup so files
        // outside `<data_dir>` cannot be deleted through a linked folder.
        if !check_dir_mode(dir, false)? {
            return Ok(());
        }
        let entries = std::fs::read_dir(dir).map_err(|error| waiting_error(&error))?;
        let mut names: Vec<OsString> = Vec::new();
        for entry in entries {
            names.push(entry.map_err(|error| waiting_error(&error))?.file_name());
        }

        let mut first_err: Option<SettingsError> = None;
        for raw_name in names {
            let path = dir.join(&raw_name);
            let Some(name) = raw_name.to_str() else {
                first_err.get_or_insert_with(|| {
                    SettingsError::Table("a waiting document has a non-UTF-8 name".to_owned())
                });
                continue;
            };
            if has_sealed_ending(name) {
                first_err.get_or_insert_with(|| {
                    SettingsError::Table("a sealed waiting document stands here".to_owned())
                });
                continue;
            }
            if is_unfinished_name(name) {
                match std::fs::symlink_metadata(&path) {
                    Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_file() => {
                        if let Err(error) = std::fs::remove_file(&path) {
                            if error.kind() != ErrorKind::NotFound {
                                first_err.get_or_insert_with(|| waiting_error(&error));
                            }
                        }
                    }
                    Ok(_) => {
                        first_err.get_or_insert_with(|| {
                            SettingsError::Table(
                                "a waiting staging entry is not a regular file".to_owned(),
                            )
                        });
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => {
                        first_err.get_or_insert_with(|| waiting_error(&error));
                    }
                }
                continue;
            }

            let verified = read_regular_file(&path).and_then(|opt| match opt {
                None => Ok(false),
                Some(bytes) => {
                    let held = serde_json::from_slice::<Waiting>(&bytes)
                        .map_err(|error| SettingsError::Malformed(error.to_string()))?;
                    if !is_canonical_waiting_key(&held.key) || waiting_file(dir, &held.key) != path
                    {
                        return Err(SettingsError::Malformed(
                            "waiting document key does not match file name".to_owned(),
                        ));
                    }
                    Ok(true)
                }
            });
            match verified {
                Ok(true) => {
                    if let Err(error) = std::fs::remove_file(&path) {
                        if error.kind() != ErrorKind::NotFound {
                            first_err.get_or_insert_with(|| waiting_error(&error));
                        }
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    first_err.get_or_insert(error);
                }
            }
        }

        if let Some(error) = first_err {
            return Err(error);
        }
        sync_dir(dir).map_err(|error| waiting_error(&error))?;
        match std::fs::remove_dir(dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(waiting_error(&error)),
        }
    }

    #[cfg(unix)]
    fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;
        if dir.exists() {
            return Ok(());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }

    #[cfg(not(unix))]
    fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)
    }

    #[cfg(unix)]
    fn sync_dir(dir: &Path) -> std::io::Result<()> {
        std::fs::File::open(dir)?.sync_all()
    }

    #[cfg(not(unix))]
    fn sync_dir(_dir: &Path) -> std::io::Result<()> {
        Ok(())
    }
}
