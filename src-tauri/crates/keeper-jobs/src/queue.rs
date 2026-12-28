//! The jobs commands this device wrote and the server has not resolved, kept in one device-local
//! JSON file beside the replica (never in it), rewritten whole and renamed into place so a quit
//! process loses none.
//!
//! Each entry keeps the request id and the exact envelope it was queued with: sending it again is
//! answered from the server's binding (same request id, same digest), never applied twice. The
//! file also keeps `as_of_ms`, when this device last held the server's state.

use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use keeper_jobs_api::command::Descriptor;
use keeper_jobs_api::model::Job;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::JobsError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    /// Written here, never sent.
    Queued,
    /// Sent at least once, no receipt yet (asking again under the same id is safe).
    Sent,
    /// The server's receipt accepted it.
    Accepted,
    /// The server refused it; `code` and `sentence` are its.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub request_id: String,
    pub descriptor: Descriptor,
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The envelope `{version, request_id, context_id, payload}` as first queued.
    pub params: Value,
    pub state: EntryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentence: Option<String>,
    /// The job's revision a cancel (its `expected_revision`) or the end of an attempt was
    /// written against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<u64>,
    pub queued_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at_ms: Option<u64>,
}

impl Entry {
    /// Still owed to the server: `Queued` or `Sent`.
    pub fn is_pending(&self) -> bool {
        matches!(self.state, EntryState::Queued | EntryState::Sent)
    }

    /// Whether the job's row `shown` (`None`: not in the replica) already reflects this accepted
    /// command: a submit once its row is here; a cancel or the end of an attempt once the row's
    /// revision is above `base_revision` (0 when `None`) or its state is terminal.
    pub fn reflected_by(&self, shown: Option<&Job>) -> bool {
        match self.descriptor {
            Descriptor::Submit => shown.is_some(),
            Descriptor::Cancel | Descriptor::Complete | Descriptor::Fail => {
                shown.is_some_and(|job| {
                    job.revision > self.base_revision.unwrap_or(0) || job.state.is_terminal()
                })
            }
            _ => shown.is_some(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    pub as_of_ms: Option<u64>,
    #[serde(default)]
    pub commands: Vec<Entry>,
}

#[derive(Clone, Debug)]
pub struct Queue {
    file: PathBuf,
}

impl Queue {
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// What the file holds; an absent file is `Kept::default()`.
    pub fn load(&self) -> Result<Kept, JobsError> {
        let bytes = match fs::read(&self.file) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Kept::default()),
            Err(err) => return Err(storage_err(err)),
        };
        serde_json::from_slice(&bytes).map_err(storage_err)
    }

    /// Replace the file with `kept`, durably.
    ///
    /// Creates parent directories if needed, writes `<file>.tmp` as pretty-printed JSON via
    /// [`BufWriter`], flushes, syncs the file, renames it into place, and (on Unix) syncs the
    /// parent directory.
    pub fn save(&self, kept: &Kept) -> Result<(), JobsError> {
        if let Some(parent) = self.file.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(storage_err)?;
            }
        }

        let bytes = serde_json::to_vec_pretty(kept).map_err(storage_err)?;
        let tmp = tmp_path(&self.file);
        {
            let file = File::create(&tmp).map_err(storage_err)?;
            let mut writer = BufWriter::new(file);
            writer.write_all(&bytes).map_err(storage_err)?;
            writer.flush().map_err(storage_err)?;
            writer.get_ref().sync_all().map_err(storage_err)?;
        }

        fs::rename(&tmp, &self.file).map_err(storage_err)?;

        #[cfg(unix)]
        if let Some(parent) = self.file.parent() {
            let dir = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            File::open(dir)
                .and_then(|d| d.sync_all())
                .map_err(storage_err)?;
        }

        Ok(())
    }
}

fn tmp_path(file: &Path) -> PathBuf {
    let mut os = file.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn storage_err(error: impl Display) -> JobsError {
    JobsError::Storage(format!("jobs queue: {error}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    pub(crate) fn sample_job(state: &str, revision: u64) -> Job {
        serde_json::from_value::<Job>(json!({
            "id": "01JABCDEFGHJKMNPQRSTVWXYZ0",
            "domain": "d",
            "page_key": "d/open",
            "kind": "test.kind",
            "input": null,
            "input_blob": null,
            "input_digest": "sha256:00",
            "runs_on": "server",
            "state": state,
            "attempt": 0,
            "max_attempts": 3,
            "not_before_ms": 0,
            "plan_blob": null,
            "plan_attempt_id": null,
            "note": null,
            "result": null,
            "result_blob": null,
            "effects": null,
            "error_code": null,
            "error_sentence": null,
            "submitter_actor": "a",
            "submitter_client": "c",
            "submitter_context": null,
            "submitted_at_ms": 1,
            "updated_at_ms": 1,
            "ended_at_ms": null,
            "cancel_requested_at_ms": null,
            "revision": revision,
            "author_actor": "a",
            "author_client": "c"
        }))
        .expect("valid job json")
    }

    #[test]
    fn load_absent_file_is_default() {
        let dir = tempdir().expect("tempdir");
        let queue = Queue::new(dir.path().join("queue.json"));
        let kept = queue.load().expect("load absent file");
        assert_eq!(kept, Kept::default());
    }

    #[test]
    fn save_then_load_round_trips_and_leaves_no_tmp() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("queue.json");
        let queue = Queue::new(path.clone());
        assert_eq!(queue.file(), path.as_path());

        let kept = Kept {
            as_of_ms: Some(1_700_000_000_000),
            commands: vec![
                Entry {
                    request_id: "req-1".to_string(),
                    descriptor: Descriptor::Submit,
                    job_id: "01JABCDEFGHJKMNPQRSTVWXYZ0".to_string(),
                    kind: Some("test.kind".to_string()),
                    params: json!({}),
                    state: EntryState::Queued,
                    code: None,
                    sentence: None,
                    base_revision: None,
                    queued_at_ms: 100,
                    settled_at_ms: None,
                },
                Entry {
                    request_id: "req-2".to_string(),
                    descriptor: Descriptor::Cancel,
                    job_id: "01JABCDEFGHJKMNPQRSTVWXYZ0".to_string(),
                    kind: None,
                    params: json!({}),
                    state: EntryState::Refused,
                    code: Some("conflict".to_string()),
                    sentence: Some("revision mismatch".to_string()),
                    base_revision: Some(3),
                    queued_at_ms: 200,
                    settled_at_ms: Some(250),
                },
            ],
        };

        queue.save(&kept).expect("save queue");
        let loaded = queue.load().expect("load queue");
        assert_eq!(loaded, kept);

        let parent = path.parent().expect("parent dir");
        let has_tmp = fs::read_dir(parent).expect("read_dir").any(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        });
        assert!(!has_tmp, "no .tmp file should remain after save");
    }

    #[test]
    fn reflected_by_submit_and_cancel() {
        let submit = Entry {
            request_id: "req-submit".to_string(),
            descriptor: Descriptor::Submit,
            job_id: "01JABCDEFGHJKMNPQRSTVWXYZ0".to_string(),
            kind: Some("test.kind".to_string()),
            params: json!({}),
            state: EntryState::Accepted,
            code: None,
            sentence: None,
            base_revision: None,
            queued_at_ms: 1,
            settled_at_ms: Some(2),
        };

        let claimed_r3 = sample_job("claimed", 3);
        assert!(!submit.reflected_by(None));
        assert!(submit.reflected_by(Some(&claimed_r3)));

        let cancel = Entry {
            request_id: "req-cancel".to_string(),
            descriptor: Descriptor::Cancel,
            job_id: "01JABCDEFGHJKMNPQRSTVWXYZ0".to_string(),
            kind: None,
            params: json!({}),
            state: EntryState::Accepted,
            code: None,
            sentence: None,
            base_revision: Some(3),
            queued_at_ms: 10,
            settled_at_ms: Some(11),
        };

        let claimed_r4 = sample_job("claimed", 4);
        let terminal_r3 = sample_job("failed", 3);

        assert!(!cancel.reflected_by(None));
        assert!(!cancel.reflected_by(Some(&claimed_r3)));
        assert!(cancel.reflected_by(Some(&claimed_r4)));
        assert!(cancel.reflected_by(Some(&terminal_r3)));
    }
}
