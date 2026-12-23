//! What this device knows of a drive's recordings (D-69): when each was made, read
//! once from the document in its folder, and whether the rule by time was asked for it.
//!
//! The document is keeper's own manifest or another program's `recording.json` (D-66),
//! read by the rule every reader of one has ([`keeper_files_api::recording`]). Two
//! folders may hold one recording of another program: which of them counts is what the
//! drive's list says ([`keeper_files::recordings`]), once both documents are here.
//!
//! It is a file beside the domain's replica and never synced. It is only what this
//! device need not ask again: without it the recordings are read anew, and a tie that
//! was taken away is found taken away in the graph.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::DateTime;
use keeper_calendar::ties::{Recording, Span};
use keeper_files::recordings::{DriveRecordingVm, PAGE};
use keeper_files::{Files, FilesError};
use keeper_files_api::recording::{parse, Parsed, DOCUMENT, MANIFEST};
use keeper_files_api::rows::Entry;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::text_of;

/// How many are kept in mind: far more than are listed at once.
const KEPT: usize = 1_000;

/// One recording as it was read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct One {
    /// The content its document had then.
    document: Option<String>,
    folder: String,
    title: String,
    #[serde(flatten)]
    made: Made,
    /// Which recording it is, where another program made it: another folder may hold
    /// the same one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
    /// Another folder of the same recording counts.
    #[serde(default)]
    passed: bool,
    #[serde(default)]
    decided: bool,
}

/// When a recording was made, as its document says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    from_ms: i64,
    to_ms: i64,
    /// Its source does not vouch for that.
    #[serde(default)]
    uncertain: bool,
}

/// The file, by the entry of a recording's folder.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Known(BTreeMap<String, One>);

/// What a document says of a recording.
#[derive(Debug, PartialEq, Eq)]
struct Said {
    made: Made,
    title: String,
    identity: Option<String>,
}

/// The instant `text` names.
fn at(text: &str) -> Option<i64> {
    let at = DateTime::parse_from_rfc3339(text).ok()?;
    Some(at.timestamp_millis())
}

/// What the document called `name` says, of a recording its folder calls `named`; `None`
/// while it is recorded, and for one that is no recording or says no end. The folder of
/// another program's is a label: without a title it is called after what heard it.
fn said_in(name: &str, text: &str, named: &str) -> Option<Said> {
    if name == DOCUMENT {
        let Parsed::Recording(one) = parse(text.as_bytes()) else {
            return None;
        };
        return Some(Said {
            made: Made {
                from_ms: one.recorded_ms,
                to_ms: at(&one.ended_at)?,
                uncertain: one.time_uncertain,
            },
            identity: Some(one.id()),
            title: one.title.or(one.device).unwrap_or(one.source),
        });
    }
    let document: Value = serde_json::from_str(text).ok()?;
    let word = |key: &str| document.get(key).and_then(Value::as_str);
    if word("status") == Some("recording") {
        return None;
    }
    let title = document.pointer("/meta/title").and_then(Value::as_str);
    Some(Said {
        made: Made {
            from_ms: at(word("startedAt")?)?,
            to_ms: at(word("endedAt")?)?,
            uncertain: false,
        },
        title: title.unwrap_or(named).to_owned(),
        identity: None,
    })
}

/// The document of the recording at `folder`: its name, its path and its entry. A folder
/// with a manifest is keeper's own, whatever else lies in it.
fn document_of(
    files: &Files,
    drive: &str,
    folder: &str,
) -> Result<(&'static str, String, Entry), FilesError> {
    let mut missing = FilesError::NotFound(folder.to_owned());
    for name in [MANIFEST, DOCUMENT] {
        let path = format!("{folder}/{name}");
        match files.resolve_path(drive, &path) {
            Ok(entry) => return Ok((name, path, entry)),
            Err(error) => missing = error,
        }
    }
    Err(missing)
}

/// The newest recordings of `drive`, as the list of them has them.
fn listed(files: &Files, drive: &str) -> Result<Vec<DriveRecordingVm>, String> {
    let drives = files.recordings_in_drives(PAGE);
    let of = drives
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|one| one.drive.as_deref() == Some(drive));
    Ok(of.map(|one| one.recordings).unwrap_or_default())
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
            let oldest = self.0.iter().min_by_key(|(_, one)| one.made.to_ms);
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

    /// Those that count.
    pub(super) fn recordings(&self) -> Vec<Recording> {
        let counts = self.0.iter().filter(|(_, one)| !one.passed);
        counts
            .map(|(entry, one)| self.recording(entry, one))
            .collect()
    }

    fn recording(&self, entry: &str, one: &One) -> Recording {
        Recording {
            entry: entry.to_owned(),
            folder: one.folder.clone(),
            title: one.title.clone(),
            same: self
                .same(entry, one)
                .map(|(other, _)| other.clone())
                .collect(),
            span: Some(Span {
                from_ms: one.made.from_ms,
                to_ms: one.made.to_ms,
            }),
            uncertain: one.made.uncertain,
            decided: one.decided,
        }
    }

    /// The other folders of the recording `one`, whose folder is `entry`.
    fn same<'a>(
        &'a self,
        entry: &'a str,
        one: &'a One,
    ) -> impl Iterator<Item = (&'a String, &'a One)> {
        let of = |other: &One| one.identity.is_some() && other.identity == one.identity;
        self.0
            .iter()
            .filter(move |(other, held)| *other != entry && of(held))
    }

    /// The newest recordings of `drive`, those not known yet read first. One whose
    /// document is not here and cannot be brought now is listed without a time.
    pub(super) fn look(files: &Files, drive: &str, state: &Path) -> Result<Vec<Recording>, String> {
        let mut known = Self::read(state);
        let mut news = false;
        let mut rows = listed(files, drive)?;
        let mut unread = known.learn(files, drive, &rows, &mut news);
        // Which of two folders counts is said once the documents of both are here.
        if news || known.bring_back(files, drive, &rows) {
            rows = listed(files, drive)?;
            unread = known.learn(files, drive, &rows, &mut news);
        }
        news |= known.count(&rows);
        if news {
            known.keep(state);
        }
        let mut out = Vec::new();
        for row in rows {
            let one = known.0.get(&row.folder_id);
            match one.filter(|_| !unread.contains(&row.folder_id)) {
                Some(one) if one.passed => {}
                Some(one) => out.push(known.recording(&row.folder_id, one)),
                None => out.push(Recording {
                    entry: row.folder_id,
                    folder: row.folder,
                    title: row.title.unwrap_or_default(),
                    same: Vec::new(),
                    span: None,
                    uncertain: false,
                    decided: false,
                }),
            }
        }
        Ok(out)
    }

    /// Bring the documents of several of `rows` that hold one recording, where the cache let
    /// go of them: without them the list does not know that it is one. Whether it brought any.
    fn bring_back(&self, files: &Files, drive: &str, rows: &[DriveRecordingVm]) -> bool {
        let identity = |row: &DriveRecordingVm| self.0.get(&row.folder_id)?.identity.as_ref();
        let twice = |row: &&DriveRecordingVm| {
            let of = identity(row);
            of.is_some() && rows.iter().filter(|other| identity(other) == of).count() > 1
        };
        let mut brought = false;
        for row in rows.iter().filter(twice) {
            if let Ok((_, path, entry)) = document_of(files, drive, &row.folder) {
                brought |= text_of(files, &path, &entry).is_ok();
            }
        }
        brought
    }

    /// Read what the documents of `rows` say, where that is not known; the entries of those
    /// whose document says nothing now.
    fn learn(
        &mut self,
        files: &Files,
        drive: &str,
        rows: &[DriveRecordingVm],
        news: &mut bool,
    ) -> BTreeSet<String> {
        let mut unread = BTreeSet::new();
        for row in rows {
            let (name, path, entry) = match document_of(files, drive, &row.folder) {
                Ok(found) => found,
                Err(error) => {
                    tracing::debug!(%error, "a recording's document is not in the rows");
                    unread.insert(row.folder_id.clone());
                    continue;
                }
            };
            let held = self.0.get(&row.folder_id);
            let one = match held.filter(|one| one.document == entry.content_id) {
                // A folder that was renamed is the same recording.
                Some(one) => One {
                    folder: row.folder.clone(),
                    ..one.clone()
                },
                None => {
                    let text = text_of(files, &path, &entry).ok();
                    let named = row.title.as_deref().unwrap_or_default();
                    let said = text.as_deref().and_then(|text| said_in(name, text, named));
                    let Some(said) = said else {
                        unread.insert(row.folder_id.clone());
                        continue;
                    };
                    One {
                        document: entry.content_id,
                        folder: row.folder.clone(),
                        title: said.title,
                        // A source that corrects the time says something new of it.
                        decided: held.is_some_and(|one| one.decided && one.made == said.made),
                        passed: held.is_some_and(|one| one.passed),
                        made: said.made,
                        identity: said.identity,
                    }
                }
            };
            if held != Some(&one) {
                self.0.insert(row.folder_id.clone(), one);
                *news = true;
            }
        }
        unread
    }

    /// Of the folders of one recording the one among `rows` counts, and no other; whether
    /// that is new. Where `rows` have several, since a document of theirs is not here, the
    /// one that counted does still, or the first.
    fn count(&mut self, rows: &[DriveRecordingVm]) -> bool {
        let mut counts: BTreeMap<String, String> = BTreeMap::new();
        for row in rows {
            let Some(one) = self.0.get(&row.folder_id) else {
                continue;
            };
            let Some(identity) = one.identity.clone() else {
                continue;
            };
            let first = !counts.contains_key(&identity);
            let others = rows.iter().filter(|other| {
                let other = self.0.get(&other.folder_id);
                other.is_some_and(|other| other.identity == one.identity && !other.passed)
            });
            if first || (!one.passed && others.count() == 1) {
                counts.insert(identity, row.folder_id.clone());
            }
        }
        let mut news = false;
        for (entry, one) in &mut self.0 {
            let counting = one
                .identity
                .as_ref()
                .and_then(|identity| counts.get(identity));
            if let Some(counting) = counting {
                let passed = counting != entry;
                news |= one.passed != passed;
                one.passed = passed;
            }
        }
        news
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Both documents say when a recording was made, with the zone of the place. One
    /// that goes on, or whose end nobody wrote, has no length yet.
    #[test]
    fn a_recordings_document_says_when_it_was_made() {
        let (from, to) = ("2026-12-23T10:02:00+01:00", "2026-12-23T10:41:00+01:00");
        let made = |uncertain| Made {
            from_ms: at(from).expect("a time"),
            to_ms: at(to).expect("a time"),
            uncertain,
        };
        let own = |status: &str, ended: &str| {
            let text = format!(
                "{{\"version\": 1, \"session\": \"s\", \"status\": \"{status}\", \
                 \"startedAt\": \"{from}\"{ended}}}"
            );
            said_in(MANIFEST, &text, "Harbor talk")
        };
        let ended = format!(", \"endedAt\": \"{to}\"");
        let said = own("finalized", &ended).expect("a recording");
        assert_eq!((said.made, &*said.title), (made(false), "Harbor talk"));
        assert_eq!(said.identity, None);
        assert_eq!(own("recording", &ended), None);
        assert_eq!(own("finalized", ""), None);
        let titled =
            format!("{{\"startedAt\": \"{from}\"{ended}, \"meta\": {{\"title\": \"Pier\"}}}}");
        let said = said_in(MANIFEST, &titled, "Harbor talk").expect("a recording");
        assert_eq!(said.title, "Pier");

        // Another program's: its folder is a label, and only some times are vouched for.
        let brought = |changes: Value| {
            let mut one = serde_json::json!({
                "schema": "keeper.recording.v1", "source": "omi", "source_id": "one",
                "revision": 1, "audio": "audio.mp3", "recorded_at": from, "ended_at": to,
                "duration_ms": 2_340_000, "time_quality": "good", "device": {"name": "Omi"},
            });
            for (key, value) in changes.as_object().expect("keys") {
                one[key] = value.clone();
            }
            said_in(DOCUMENT, &one.to_string(), "2024-01-01 0000 omi")
        };
        let said = brought(serde_json::json!({})).expect("a recording");
        assert_eq!((said.made, &*said.title), (made(false), "Omi"));
        assert_eq!(said.identity.as_deref(), Some("outside.omi.one"));
        let said = brought(serde_json::json!({"device": null})).expect("a recording");
        assert_eq!(said.title, "omi");
        let said = brought(serde_json::json!({"title": "Pier", "time_quality": "uncertain"}));
        let said = said.expect("a recording");
        assert_eq!((said.made, &*said.title), (made(true), "Pier"));
        assert_eq!(
            brought(serde_json::json!({"schema": "keeper.recording.v2"})),
            None
        );
        assert_eq!(said_in(DOCUMENT, "no document", ""), None);
        assert_eq!(said_in(MANIFEST, "no document", ""), None);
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
            made: Made {
                from_ms: n,
                to_ms: n + 1,
                uncertain: false,
            },
            identity: None,
            passed: false,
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
