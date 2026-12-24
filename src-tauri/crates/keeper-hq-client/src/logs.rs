//! The logs of the person's devices, for keeper's own window alone (graph-modules E05 S5, D-94): who sent
//! one into their own drive and when, and the newest lines of one, masked as a log that is sent is.
//!
//! Each device puts its log as `<device id>.log` into the drive `.keeper-logs` of the person's own domain
//! ([`keeper_files::log`]). Nothing here is for a domain that is not theirs alone, nothing is kept, and no
//! operation of a program names any of it: `graph.level` is told how many there are and how old they are.

use std::path::PathBuf;

use keeper_files::{Files, FilesError, Target};
use keeper_files_api::names::fold;
use keeper_files_api::rows::Kind;
use keeper_files_api::view::DriveVm;
use keeper_files_api::RESERVED_DRIVE;
use keeper_ports::Source;
use keeper_settings::device::devices;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{lock, Hq};
use keeper_core::org_account::log_upload::{bundle, Header};

/// The most lines of one log that are shown: its newest.
pub const MOST_LINES: usize = 500;
/// Why a domain has no logs to show.
pub const NOT_YOURS: &str = "Logs are shown in your own drive alone.";
/// Why a log that another device sent cannot be brought here now.
pub const NOT_REACHED: &str = "This log cannot be fetched before your server is reached.";
/// Why the log of one device cannot be shown.
pub const NOT_SENT: &str = "This device's log is not in your drive.";

/// A log that a device sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SentLogVm {
    /// The id of the device's record, which its log is called after.
    pub device_id: String,
    /// The device in the person's list of devices; `null` where its record is not here.
    pub client_id: Option<String>,
    /// What it last called itself.
    pub name: Option<String>,
    pub this_device: bool,
    /// When it sent it.
    #[ts(type = "number | null")]
    pub at_ms: Option<i64>,
}

/// The logs the person's devices sent into one domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SentLogsVm {
    /// Whether the domain has the drive they go to.
    pub drive: bool,
    /// The newest first; `null` while this device cannot say which there are.
    pub logs: Option<Vec<SentLogVm>>,
}

impl SentLogsVm {
    const NOT_KNOWN: Self = Self {
        drive: true,
        logs: None,
    };
}

/// A sent log on this device, for keeper's window to read. Its path never reaches the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchedLog {
    pub file: PathBuf,
    pub at_ms: Option<i64>,
}

impl Hq {
    /// Whether `domain` is the person's own (D-86): in any other, logs do not exist.
    #[must_use]
    pub fn shows_logs(&self, domain: &str) -> bool {
        let inner = lock(&self.inner);
        let mut domains = inner.domains.domains.iter();
        domains.any(|one| one.name == domain && one.is_own())
    }

    /// Which logs the person's devices sent into `domain`, read over `open`'s files. Blocking.
    ///
    /// # Errors
    ///
    /// [`NOT_YOURS`]: nothing of the domain was opened.
    pub fn sent_logs(
        &self,
        domain: &str,
        open: impl FnOnce() -> Result<Files, String>,
    ) -> Result<SentLogsVm, String> {
        let read = self.over_logs(domain, open, sent)?;
        Ok(read.unwrap_or_else(|why| {
            tracing::info!(%domain, %why, "logs: which were sent is not read");
            SentLogsVm::NOT_KNOWN
        }))
    }

    /// The log `device` sent into `domain`, brought to this device over `open`'s files. Blocking.
    ///
    /// # Errors
    ///
    /// [`NOT_YOURS`], [`NOT_SENT`], or why it could not be fetched.
    pub fn sent_log(
        &self,
        domain: &str,
        device: &str,
        open: impl FnOnce() -> Result<Files, String>,
    ) -> Result<FetchedLog, String> {
        self.over_logs(
            domain,
            || match self.domain_link(domain) {
                Some(_) => open(),
                None => Err(NOT_REACHED.to_owned()),
            },
            |files, _| fetched(files, device),
        )?
    }

    /// `read` over the files of `domain` where they may be shown at all.
    fn over_logs<T>(
        &self,
        domain: &str,
        open: impl FnOnce() -> Result<Files, String>,
        read: impl FnOnce(&Files, &Source) -> Result<T, String>,
    ) -> Result<Result<T, String>, String> {
        if !self.shows_logs(domain) {
            return Err(NOT_YOURS.to_owned());
        }
        let sources = self.sources();
        let source = sources.iter().find(|source| source.database == domain);
        Ok(open().and_then(|files| {
            let source = source.ok_or("this device holds no copy of the domain")?;
            read(&files, source)
        }))
    }
}

/// One file of the drive for logs, and whose it is.
struct Listed {
    device_id: String,
    entry_id: String,
    at_ms: Option<i64>,
}

/// What this device holds of the drive for logs.
enum Held {
    /// Its rows, or the domain's own, are not here yet.
    NotYet,
    NoDrive,
    /// Its files, the newest first.
    Logs(Vec<Listed>),
}

fn held(files: &Files) -> Result<Held, FilesError> {
    let drives = files.drives()?;
    if drives.is_empty() {
        return Ok(Held::NotYet);
    }
    let named = |drive: &&DriveVm| fold(&drive.name) == fold(RESERVED_DRIVE);
    let Some(logs) = drives.iter().find(named) else {
        return Ok(Held::NoDrive);
    };
    if !files.drives_pending(std::slice::from_ref(logs))?.is_empty() {
        return Ok(Held::NotYet);
    }
    let top = files.list(&Target::Path {
        drive: logs.name.clone(),
        path: String::new(),
    })?;
    let mut found: Vec<Listed> = top
        .entries
        .into_iter()
        .map(|one| one.entry)
        .filter(|entry| entry.kind == Kind::File)
        .filter_map(|entry| {
            Some(Listed {
                device_id: entry.name.strip_suffix(".log")?.to_owned(),
                entry_id: entry.id,
                at_ms: entry.mtime_ms,
            })
        })
        .collect();
    found.sort_by_key(|one| std::cmp::Reverse(one.at_ms));
    Ok(Held::Logs(found))
}

fn sent(files: &Files, source: &Source) -> Result<SentLogsVm, String> {
    let found = match held(files).map_err(|error| error.to_string())? {
        Held::NotYet => return Ok(SentLogsVm::NOT_KNOWN),
        Held::NoDrive => {
            return Ok(SentLogsVm {
                drive: false,
                logs: Some(Vec::new()),
            })
        }
        Held::Logs(found) => found,
    };
    let known =
        devices(source.replica.as_ref(), &source.actor).map_err(|error| error.to_string())?;
    if known.is_empty() && !found.is_empty() {
        // Whoever sends a log has a record: these are on their way.
        return Ok(SentLogsVm::NOT_KNOWN);
    }
    let logs = found.into_iter().map(|log| {
        let record = known.iter().find(|one| one.device_id == log.device_id);
        SentLogVm {
            client_id: record.map(|one| one.client_id.clone()),
            name: record.map(|one| one.name.clone()),
            this_device: record.is_some_and(|one| one.client_id == source.client),
            device_id: log.device_id,
            at_ms: log.at_ms,
        }
    });
    Ok(SentLogsVm {
        drive: true,
        logs: Some(logs.collect()),
    })
}

fn fetched(files: &Files, device: &str) -> Result<FetchedLog, String> {
    // Only what is listed: the page names a device, never a path.
    let log = match held(files).map_err(|error| error.to_string())? {
        Held::Logs(found) => found.into_iter().find(|log| log.device_id == device),
        Held::NotYet | Held::NoDrive => None,
    }
    .ok_or(NOT_SENT)?;
    let brought = files
        .get(&Target::Entry(log.entry_id), &mut |_| {})
        .map_err(|error| error.to_string())?;
    Ok(FetchedLog {
        file: brought.file,
        at_ms: log.at_ms,
    })
}

/// The newest lines of a log, the oldest of them first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Newest {
    pub lines: Vec<String>,
    /// There are older ones.
    pub more: bool,
}

/// What begins the two lines [`bundle`] puts before a log.
const HEADER: [&str; 2] = ["# keeper.log of ", "# The newest "];

/// The newest [`MOST_LINES`] of what [`bundle`] made.
#[must_use]
pub fn newest(bundled: &[u8]) -> Newest {
    let text = String::from_utf8_lossy(bundled);
    let lines: Vec<&str> = without_header(&text).lines().collect();
    let from = lines.len().saturating_sub(MOST_LINES);
    Newest {
        lines: lines[from..]
            .iter()
            .map(|line| (*line).to_owned())
            .collect(),
        more: from > 0,
    }
}

/// The newest lines of a log another device sent. It masked them itself; they are masked once more, since
/// an older keeper may have known less of what a secret looks like.
#[must_use]
pub fn newest_sent(text: &str, home: Option<&str>) -> Newest {
    let header = Header {
        device: "",
        version: "",
        commit: "",
    };
    newest(&bundle("", without_header(text), home, header))
}

fn without_header(text: &str) -> &str {
    HEADER.iter().fold(text, |rest, begins| {
        if rest.starts_with(begins) {
            rest.split_once('\n').map_or("", |(_, rest)| rest)
        } else {
            rest
        }
    })
}

#[cfg(test)]
#[path = "logs_tests.rs"]
mod tests;
