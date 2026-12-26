//! The puts waiting for their commit, kept in one device-local JSON file
//! beside the replica (never in it), rewritten whole and renamed into
//! place, so a quit process loses none. Each keeps the request id it was
//! given when it was queued: sending it again is answered from the
//! server's receipt, never applied twice.

use std::path::PathBuf;

use keeper_ports::transfer::{PlacementPlan, StagedPut, UploadTarget};
use serde::{Deserialize, Serialize};

use crate::FilesError;

/// What a waiting put writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PendingOp {
    /// A new file `entry_id` named `name` in folder `parent_id`.
    Create {
        entry_id: String,
        parent_id: String,
        name: String,
    },
    /// New bytes for file `entry_id` at `expected_revision`.
    Replace {
        entry_id: String,
        expected_revision: String,
        /// Its folder and name when the put was planned: a conflict copy
        /// lands beside it.
        parent_id: String,
        name: String,
    },
}

impl PendingOp {
    pub(crate) fn upload_target(&self) -> UploadTarget<'_> {
        match self {
            Self::Create {
                parent_id, name, ..
            } => UploadTarget::Create { parent_id, name },
            Self::Replace { entry_id, .. } => UploadTarget::Replace { entry_id },
        }
    }
}

/// Older queues used a path here (or null once ready to name). A placement
/// record is distinct: its source may no longer exist and must never be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PendingBody {
    Source(PathBuf),
    Placement {
        plan: PlacementPlan,
        bytes_sent: u64,
        parts_sent: u32,
        parts_skipped: u32,
    },
}

impl PendingBody {
    pub(crate) fn after_stage(stage: StagedPut) -> (String, u64, Option<Self>) {
        let upload = stage.upload;
        let body = stage.placement.map(|plan| Self::Placement {
            plan,
            bytes_sent: upload.bytes_sent,
            parts_sent: upload.parts_sent,
            parts_skipped: upload.parts_skipped,
        });
        (upload.content_id, upload.size, body)
    }
}

/// One put waiting for its commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub request_id: String,
    pub drive: String,
    pub op: PendingOp,
    pub content_id: String,
    pub size: u64,
    pub mtime_ms: Option<i64>,
    /// `None` only once ready for command submission.
    pub body: Option<PendingBody>,
    /// The entry this put is a conflict copy of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    /// The conflict copy takes the original's own name and folder: the
    /// original was deleted elsewhere, and a change beats a delete (119.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recreates: bool,
    /// What the server last answered when it refused this conflict copy or
    /// re-created file (119.3), or why its file's mark was not taken away. It stays in the queue and is sent again by
    /// every flush: the person's bytes are never settled away, and the
    /// card names the path while it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// Keeper's own editor wrote these bytes ([`crate::editor`]). A put that
    /// does not say so, an older keeper's too, takes the mark of the person's
    /// own writing off its file before it sends anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub written: bool,
    /// The server took these bytes, and the mark that they are the person's
    /// own may stand over them: nothing is sent any more, and the put is let
    /// go of only once that mark is off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub landed: bool,
    /// The domain that queued this put, when written with membership tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The membership generation (`departures` count) of this domain when this put was queued.
    /// `None` only on queues written before membership generations existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<i64>,
}

impl Pending {
    /// The entry the put writes.
    #[must_use]
    pub fn entry_id(&self) -> &str {
        match &self.op {
            PendingOp::Create { entry_id, .. } | PendingOp::Replace { entry_id, .. } => entry_id,
        }
    }

    /// The folder and name the put was planned under.
    #[must_use]
    pub fn place(&self) -> (&str, &str) {
        match &self.op {
            PendingOp::Create {
                parent_id, name, ..
            }
            | PendingOp::Replace {
                parent_id, name, ..
            } => (parent_id, name),
        }
    }
}

/// Exclusive cross-process file lock for serializing read-modify-write of the queue file.
struct QueueLock(#[allow(dead_code)] Option<std::fs::File>);

/// The queue's file.
#[derive(Debug, Clone)]
pub struct Queue {
    file: PathBuf,
    membership: Option<crate::Membership>,
}

impl Queue {
    #[must_use]
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            membership: None,
        }
    }

    /// Written only as long as the domain is held: what waited when it was left goes nowhere, also
    /// not when the domain is joined again.
    #[must_use]
    pub(crate) fn of(mut self, membership: crate::Membership) -> Self {
        self.membership = Some(membership);
        self
    }

    fn lock_file(&self) -> PathBuf {
        self.file.with_added_extension("lock")
    }

    fn acquire_lock(&self) -> Result<QueueLock, FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("queue lock", &error);
        if let Some(dir) = self.file.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.lock_file())
            .map_err(fail)?;
        match file.lock() {
            Ok(()) => Ok(QueueLock(Some(file))),
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                tracing::warn!(%error, "files: queue lock unsupported on this volume");
                Ok(QueueLock(None))
            }
            Err(error) => Err(fail(error)),
        }
    }

    /// Kept beside the queue, including offline, and isolated from other requests
    /// for the same bytes or target. A queue field is never a pathname component.
    pub(crate) fn handoff(&self, request_id: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        self.file.with_added_extension(format!(
            "{:x}.handoff",
            Sha256::digest(request_id.as_bytes())
        ))
    }

    pub(crate) fn release_handoff(path: &std::path::Path) -> Result<(), FilesError> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(FilesError::storage("release staged handoff", &e)),
        }
    }

    /// Every entry stored in the queue file without membership filtering.
    pub(crate) fn load_raw(&self) -> Result<Vec<Pending>, FilesError> {
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| FilesError::Storage(format!("queue: {error}"))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(FilesError::storage("queue", &error)),
        }
    }

    /// Every waiting put of this domain and membership generation, oldest first.
    pub fn load(&self) -> Result<Vec<Pending>, FilesError> {
        let all = self.load_raw()?;
        let Some(membership) = &self.membership else {
            return Ok(all);
        };
        let domain = membership.domain();
        let current = membership.departures();
        Ok(all
            .into_iter()
            .filter(|pending| {
                pending
                    .domain
                    .as_deref()
                    .is_none_or(|entry_domain| entry_domain == domain)
                    && crate::membership_matches(pending.membership, false, current)
            })
            .collect())
    }

    /// Remove any entries belonging to an earlier departure generation of this domain (along with
    /// their handoffs and any `.words` files under `drafts_dir`). Fast no-op when none are stale.
    pub(crate) fn purge_stale(&self, drafts_dir: &std::path::Path) -> Result<usize, FilesError> {
        let Some(membership) = &self.membership else {
            return Ok(0);
        };
        let domain = membership.domain();
        let current = membership.departures();
        let has_stale = self.load_raw()?.iter().any(|pending| {
            pending
                .domain
                .as_deref()
                .is_none_or(|entry_domain| entry_domain == domain)
                && crate::membership_is_stale(pending.membership, current)
        });
        if !has_stale {
            return Ok(0);
        }
        let _lock = self.acquire_lock()?;
        let (other_domains, newer, stale, mine) = self.partition_for(self.load_raw()?, membership);
        if stale.is_empty() {
            return Ok(0);
        }
        let combined: Vec<Pending> = other_domains.into_iter().chain(newer).chain(mine).collect();
        if combined.is_empty() {
            match std::fs::remove_file(&self.file) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(FilesError::storage("queue", &error)),
            }
        } else {
            self.write_atomic(combined.iter(), None)?;
        }
        let removed = stale.len();
        self.cleanup_stale(&stale, drafts_dir);
        Ok(removed)
    }

    /// Replace the queue with `pending`, durably.
    ///
    /// # Errors
    /// [`FilesError::Storage`], also when the domain was left since this began.
    pub fn save<'a>(
        &self,
        pending: impl IntoIterator<Item = &'a Pending>,
    ) -> Result<(), FilesError> {
        let items: Vec<Pending> = pending.into_iter().cloned().collect();
        self.mutate(|mine| {
            *mine = items;
            Ok((true, ()))
        })
    }

    /// Read, modify, and durably write this domain's queue under an exclusive cross-process file
    /// lock, without holding any SQLite transaction across disk `sync_all`.
    ///
    /// `edit` receives the current generation's waiting puts for this domain and returns
    /// `(changed, value)`. Stale entries from earlier departure generations are purged; entries
    /// of other domains or newer generations are preserved untouched.
    pub(crate) fn mutate<T>(
        &self,
        edit: impl FnOnce(&mut Vec<Pending>) -> Result<(bool, T), FilesError>,
    ) -> Result<T, FilesError> {
        let _lock = self.acquire_lock()?;
        if let Some(membership) = &self.membership {
            if !membership.is_held()? {
                return Err(FilesError::Storage("queue: the domain was left".into()));
            }
        }
        let raw = self.load_raw()?;
        let (other_domains, newer, stale, mut mine) = match &self.membership {
            Some(membership) => self.partition_for(raw, membership),
            None => (Vec::new(), Vec::new(), Vec::new(), raw),
        };
        let (changed, out) = edit(&mut mine)?;
        if !changed && stale.is_empty() {
            return Ok(out);
        }
        if let Some(membership) = &self.membership {
            let domain = membership.domain();
            let current = membership.departures();
            for entry in &mut mine {
                entry.domain = Some(domain.to_owned());
                entry.membership = Some(current);
            }
        }
        let combined: Vec<Pending> = other_domains.into_iter().chain(newer).chain(mine).collect();
        self.write_atomic(combined.iter(), self.membership.as_ref())?;
        if !stale.is_empty() {
            let drafts_dir = self.file.with_file_name("live-drafts");
            self.cleanup_stale(&stale, &drafts_dir);
        }
        Ok(out)
    }

    fn partition_for(
        &self,
        raw: Vec<Pending>,
        membership: &crate::Membership,
    ) -> (Vec<Pending>, Vec<Pending>, Vec<Pending>, Vec<Pending>) {
        let domain = membership.domain();
        let current = membership.departures();
        let mut other_domains = Vec::new();
        let mut newer = Vec::new();
        let mut stale = Vec::new();
        let mut mine = Vec::new();
        for entry in raw {
            if entry
                .domain
                .as_deref()
                .is_some_and(|entry_domain| entry_domain != domain)
            {
                other_domains.push(entry);
            } else if crate::membership_is_stale(entry.membership, current) {
                stale.push(entry);
            } else if crate::membership_matches(entry.membership, false, current) {
                mine.push(entry);
            } else {
                // Newer generation than `current`: leave untouched.
                newer.push(entry);
            }
        }
        (other_domains, newer, stale, mine)
    }

    fn cleanup_stale(&self, stale: &[Pending], drafts_dir: &std::path::Path) {
        for entry in stale {
            let _ = Self::release_handoff(&self.handoff(&entry.request_id));
            if let Some(PendingBody::Source(path)) = &entry.body {
                if path.starts_with(drafts_dir) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    fn write_atomic<'a>(
        &self,
        pending: impl IntoIterator<Item = &'a Pending>,
        membership: Option<&crate::Membership>,
    ) -> Result<(), FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("queue", &error);
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let mut staging = self.file.clone().into_os_string();
        staging.push(".tmp");
        let staging = PathBuf::from(staging);
        use serde::Serializer as _;
        {
            use std::io::{BufWriter, Write as _};
            let mut file = BufWriter::new(std::fs::File::create(&staging).map_err(fail)?);
            serde_json::Serializer::pretty(&mut file)
                .collect_seq(pending)
                .map_err(|error| FilesError::Storage(format!("queue: {error}")))?;
            file.flush().map_err(fail)?;
            file.get_ref().sync_all().map_err(fail)?;
        }
        // Re-check membership with a fast read-only query right before publishing, without
        // having held a SQLite transaction across `sync_all`.
        if let Some(membership) = membership {
            if !membership.is_held()? {
                let _ = std::fs::remove_file(&staging);
                return Err(FilesError::Storage("queue: the domain was left".into()));
            }
        }
        std::fs::rename(&staging, &self.file).map_err(fail)?;
        #[cfg(unix)]
        std::fs::File::open(
            self.file
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new(".")),
        )
        .and_then(|dir| dir.sync_all())
        .map_err(fail)?;
        Ok(())
    }

    /// Replace the put whose request id is `request_id` with `next`
    /// (`None` removes it), re-reading the queue inside the exclusive lock so concurrent
    /// updates from other processes are never lost.
    pub fn settle(&self, request_id: &str, next: Option<&Pending>) -> Result<(), FilesError> {
        self.mutate(|all| {
            let changed = if let Some(index) = all
                .iter()
                .position(|pending| pending.request_id == request_id)
            {
                match next {
                    Some(replacement) => all[index] = replacement.clone(),
                    None => {
                        all.remove(index);
                    }
                }
                true
            } else if let Some(replacement) = next {
                all.push(replacement.clone());
                true
            } else {
                false
            };
            Ok((changed, ()))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;

    fn pending(request_id: &str, name: &str) -> Pending {
        Pending {
            request_id: request_id.to_owned(),
            drive: "main".to_owned(),
            op: PendingOp::Create {
                entry_id: format!("e-{request_id}"),
                parent_id: "root".to_owned(),
                name: name.to_owned(),
            },
            content_id: format!("sha256:{request_id}"),
            size: 4,
            mtime_ms: None,
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: None,
            membership: None,
        }
    }

    /// Concurrent read-modify-write updates through distinct `Queue` handles (standing in for
    /// separate processes) serialize on the queue lock and never lose an entry.
    #[test]
    fn concurrent_queue_updates_lose_no_entry() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("files-queue.json");
        const WORKERS: usize = 6;
        const ITEMS: usize = 4;
        let barrier = Arc::new(Barrier::new(WORKERS));
        std::thread::scope(|scope| {
            for worker in 0..WORKERS {
                let file = file.clone();
                let barrier = Arc::clone(&barrier);
                scope.spawn(move || {
                    let queue = Queue::new(file);
                    barrier.wait();
                    for item in 0..ITEMS {
                        let req = format!("w{worker}-i{item}");
                        let entry = pending(&req, &format!("{req}.txt"));
                        queue
                            .mutate(|all| {
                                all.push(entry);
                                Ok((true, ()))
                            })
                            .expect("push");
                        if item == 0 {
                            queue.settle(&req, None).expect("remove first");
                        } else if item == 1 {
                            let mut updated = pending(&req, &format!("{req}.txt"));
                            updated.refused = Some("marked".to_owned());
                            queue.settle(&req, Some(&updated)).expect("update second");
                        }
                    }
                });
            }
        });
        let loaded = Queue::new(file).load().expect("load");
        assert_eq!(loaded.len(), WORKERS * (ITEMS - 1));
        for worker in 0..WORKERS {
            assert!(!loaded
                .iter()
                .any(|entry| entry.request_id == format!("w{worker}-i0")));
            let second = loaded
                .iter()
                .find(|entry| entry.request_id == format!("w{worker}-i1"))
                .expect("second kept");
            assert_eq!(second.refused.as_deref(), Some("marked"));
            for item in 2..ITEMS {
                assert!(
                    loaded
                        .iter()
                        .any(|entry| entry.request_id == format!("w{worker}-i{item}")),
                    "lost w{worker}-i{item}"
                );
            }
        }
    }
}
