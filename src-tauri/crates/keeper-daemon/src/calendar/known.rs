//! What this device knows of a drive's recordings (D-69): when each was made, read
//! once from the document in its folder, and whether the rule by time was asked for it.
//!
//! It is a file beside the domain's replica and never synced. It is only what this
//! device need not ask again: without it the recordings are read anew, and a tie that
//! was taken away is found taken away in the graph.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use keeper_calendar::ties::{Recording, Span};
use keeper_files::recordings::PAGE;
use keeper_files::{Files, FilesError};
use keeper_files_api::rows::Entry;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::text_of;

/// How many are kept in mind: far more than are listed at once.
const KEPT: usize = 1_000;
/// What makes a folder a recording: keeper's own document, and that of one another
/// program brought.
const DOCUMENTS: [&str; 2] = ["manifest.json", "recording.json"];
/// The schema of the second.
const BROUGHT: &str = "keeper.recording.v1";

/// One recording as it was read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct One {
    /// The content its document had then.
    document: Option<String>,
    folder: String,
    title: String,
    from_ms: i64,
    to_ms: i64,
    #[serde(default)]
    decided: bool,
}

/// The file, by the entry of a recording's folder.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Known(BTreeMap<String, One>);

/// When and how a recording's document says it was made; `None` while it is recorded,
/// and for a document that says no end.
fn said_in(text: &str) -> Option<(Span, Option<String>)> {
    let document: Value = serde_json::from_str(text).ok()?;
    let word = |key: &str| document.get(key).and_then(Value::as_str);
    let (from, to) = match word("schema") {
        Some(BROUGHT) => ("recorded_at", "ended_at"),
        Some(_) => return None,
        None if word("status") == Some("recording") => return None,
        None => ("startedAt", "endedAt"),
    };
    let at = |key: &str| {
        Some(
            DateTime::parse_from_rfc3339(word(key)?)
                .ok()?
                .timestamp_millis(),
        )
    };
    let title = document.pointer("/meta/title").and_then(Value::as_str);
    let span = Span {
        from_ms: at(from)?,
        to_ms: at(to)?,
    };
    Some((span, title.map(str::to_owned)))
}

/// The document of the recording at `folder`, and its path.
fn document_of(files: &Files, drive: &str, folder: &str) -> Result<(String, Entry), FilesError> {
    let mut missing = FilesError::NotFound(folder.to_owned());
    for name in DOCUMENTS {
        let path = format!("{folder}/{name}");
        match files.resolve_path(drive, &path) {
            Ok(entry) => return Ok((path, entry)),
            Err(error) => missing = error,
        }
    }
    Err(missing)
}

impl Known {
    fn file(state: &Path) -> PathBuf {
        state.with_extension("recordings.json")
    }

    /// What was kept under `state`; nothing where that cannot be read.
    pub(super) fn read(state: &Path) -> Self {
        std::fs::read(Self::file(state))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Whole or not at all: another reader never sees half of it.
    fn keep(&mut self, state: &Path) {
        while self.0.len() > KEPT {
            let oldest = self.0.iter().min_by_key(|(_, one)| one.to_ms);
            let Some(oldest) = oldest.map(|(entry, _)| entry.clone()) else {
                break;
            };
            self.0.remove(&oldest);
        }
        let file = Self::file(state);
        let beside = file.with_extension("tmp");
        let written = serde_json::to_vec(&self)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&beside, bytes))
            .and_then(|()| std::fs::rename(&beside, &file));
        if let Err(error) = written {
            tracing::warn!(%error, "what is known of the recordings was not kept");
        }
    }

    pub(super) fn recordings(&self) -> Vec<Recording> {
        let of = |(entry, one): (&String, &One)| one.recording(entry);
        self.0.iter().map(of).collect()
    }

    /// The newest recordings of `drive`, those not known yet read first. One whose
    /// document is not here and cannot be brought now is listed without a time.
    pub(super) fn look(files: &Files, drive: &str, state: &Path) -> Result<Vec<Recording>, String> {
        let drives = files.recordings_in_drives(PAGE);
        let listed = drives
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|one| one.drive.as_deref() == Some(drive));
        let mut known = Self::read(state);
        let mut news = false;
        let mut out = Vec::new();
        for row in listed.into_iter().flat_map(|one| one.recordings) {
            let unnamed = row.title.clone().unwrap_or_default();
            let (path, entry) = match document_of(files, drive, &row.folder) {
                Ok(found) => found,
                Err(error) => {
                    tracing::debug!(%error, "a recording's document is not in the rows");
                    continue;
                }
            };
            let held = known.0.get(&row.folder_id);
            let one = match held.filter(|one| one.document == entry.content_id) {
                // A folder that was renamed is the same recording.
                Some(one) if one.folder == row.folder => one.clone(),
                Some(one) => One {
                    folder: row.folder.clone(),
                    ..one.clone()
                },
                None => {
                    let text = text_of(files, &path, &entry).ok();
                    let Some((span, title)) = text.as_deref().and_then(said_in) else {
                        out.push(Recording {
                            entry: row.folder_id,
                            folder: row.folder,
                            title: unnamed,
                            span: None,
                            decided: false,
                        });
                        continue;
                    };
                    One {
                        document: entry.content_id,
                        folder: row.folder.clone(),
                        title: title.unwrap_or(unnamed),
                        from_ms: span.from_ms,
                        to_ms: span.to_ms,
                        decided: held.is_some_and(|one| one.decided),
                    }
                }
            };
            out.push(one.recording(&row.folder_id));
            if held != Some(&one) {
                known.0.insert(row.folder_id, one);
                news = true;
            }
        }
        if news {
            known.keep(state);
        }
        Ok(out)
    }

    /// The rule has decided for `entries`.
    pub(super) fn decide(entries: &[String], state: &Path) {
        let mut known = Self::read(state);
        let mut news = false;
        for entry in entries {
            if let Some(one) = known.0.get_mut(entry).filter(|one| !one.decided) {
                one.decided = true;
                news = true;
            }
        }
        if news {
            known.keep(state);
        }
    }
}

impl One {
    fn recording(&self, entry: &str) -> Recording {
        Recording {
            entry: entry.to_owned(),
            folder: self.folder.clone(),
            title: self.title.clone(),
            span: Some(Span {
                from_ms: self.from_ms,
                to_ms: self.to_ms,
            }),
            decided: self.decided,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> i64 {
        let at = DateTime::parse_from_rfc3339(text).expect("a time");
        at.timestamp_millis()
    }

    /// Both documents say when a recording was made, with the zone of the place. One
    /// that goes on, or whose end nobody wrote, has no length yet.
    #[test]
    fn a_recordings_document_says_when_it_was_made() {
        let (from, to) = ("2026-12-23T10:02:00+01:00", "2026-12-23T10:41:00+01:00");
        let span = Span {
            from_ms: at(from),
            to_ms: at(to),
        };
        let own = |status: &str, ended: &str| {
            format!(
                "{{\"version\": 1, \"session\": \"s\", \"status\": \"{status}\", \
                 \"startedAt\": \"{from}\"{ended}, \"meta\": {{\"title\": \"Harbor talk\"}}}}"
            )
        };
        let ended = format!(", \"endedAt\": \"{to}\"");
        let title = Some("Harbor talk".to_owned());
        assert_eq!(said_in(&own("finalized", &ended)), Some((span, title)));
        assert_eq!(said_in(&own("recording", &ended)), None);
        assert_eq!(said_in(&own("finalized", "")), None);
        let brought = |schema: &str| {
            format!(
                "{{\"schema\": \"{schema}\", \"source\": \"omi\", \"recorded_at\": \"{from}\", \
                 \"ended_at\": \"{to}\", \"duration_ms\": 1}}"
            )
        };
        assert_eq!(said_in(&brought(BROUGHT)), Some((span, None)));
        assert_eq!(said_in(&brought("keeper.recording.v2")), None);
        assert_eq!(said_in("no document"), None);
    }

    /// What is kept outlives this process, a broken file is as none, and the oldest go
    /// first when there are too many.
    #[test]
    fn what_is_known_is_kept() {
        let dir = tempfile::TempDir::new().expect("a folder");
        let state = dir.path().join("alpha.sqlite");
        assert_eq!(Known::read(&state), Known::default());
        let one = |n: i64| One {
            document: None,
            folder: format!("media/{n}"),
            title: String::new(),
            from_ms: n,
            to_ms: n + 1,
            decided: false,
        };
        let many = i64::try_from(KEPT).expect("a number") + 2;
        let mut known = Known((0..many).map(|n| (format!("{n:05}"), one(n))).collect());
        known.keep(&state);
        Known::decide(&["00007".to_owned(), "gone".to_owned()], &state);
        let kept = Known::read(&state);
        assert_eq!(kept.0.len(), KEPT);
        assert!(!kept.0.contains_key("00001") && kept.0["00007"].decided);
        assert!(!kept.0["00008"].decided);
        std::fs::write(Known::file(&state), "{").expect("written");
        assert_eq!(Known::read(&state), Known::default());
    }
}
