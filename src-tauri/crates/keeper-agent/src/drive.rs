//! The drive a sessions zone and a promotion live in, whichever machinery
//! keeps its folder (story 119.4): a git sync profile (`keeper-sync`) or a
//! `keeper-files` drive. The sessions runtime, promotion and the surface
//! read five facts of it — an id, a name, its folder, its sessions and
//! agents subfolders — and one clock, [`DriveHistory`], for when a file of
//! it last changed: the git repository's commits, or the manifest's
//! revisions (116.3). Nothing here knows which; the shell builds the value.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_sync::git::history;
use keeper_sync::SyncProfile;

/// One revision of a drive file, newest first in [`DriveHistory::log`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveRevision {
    /// What [`DriveHistory::bytes`] is asked with.
    pub id: String,
    /// When it was made, ms since the epoch.
    pub at_ms: i64,
}

/// A drive's history of one file: what dates a promoted copy "stale".
pub trait DriveHistory: Send + Sync {
    /// The revisions of the drive file `in_drive` (`/`-joined from the
    /// drive's root), newest first, at most `depth`. An error is "no
    /// history here" (a change not recorded yet).
    ///
    /// # Errors
    ///
    /// The sentence when the history cannot be read.
    fn log(&self, in_drive: &str, depth: usize) -> Result<Vec<DriveRevision>, String>;

    /// What `in_drive` held at `revision`; `None` when it was not there.
    ///
    /// # Errors
    ///
    /// The sentence when the revision's bytes cannot be read.
    fn bytes(&self, in_drive: &str, revision: &DriveRevision) -> Result<Option<Vec<u8>>, String>;
}

/// A git sync profile's history: the repository's commits.
#[derive(Debug, Clone)]
pub struct GitHistory {
    /// The repository's working tree.
    pub root: PathBuf,
}

impl DriveHistory for GitHistory {
    fn log(&self, in_drive: &str, depth: usize) -> Result<Vec<DriveRevision>, String> {
        history::file_log(&self.root, in_drive, depth)
            .map(|log| {
                log.into_iter()
                    .map(|rev| DriveRevision {
                        id: rev.id,
                        at_ms: rev.committed_secs.saturating_mul(1000),
                    })
                    .collect()
            })
            .map_err(|error| error.to_string())
    }

    fn bytes(&self, in_drive: &str, revision: &DriveRevision) -> Result<Option<Vec<u8>>, String> {
        history::blob_at(&self.root, &revision.id, in_drive).map_err(|error| error.to_string())
    }
}

/// A drive as the sessions runtime, promotion and the surface see it.
#[derive(Clone)]
pub struct DriveFolder {
    /// The id the shell keys it by: a sync profile's id, or a `keeper-files`
    /// drive's `files-<hex>` id.
    pub id: String,
    /// The drive's name, as a write's fence names it.
    pub name: String,
    /// Its folder on this device.
    pub root: PathBuf,
    /// The sessions zone's subfolder, when it keeps one.
    pub sessions: Option<String>,
    /// The agents zone's subfolder, when it keeps one.
    pub agents: Option<String>,
    /// When its files changed.
    pub history: Arc<dyn DriveHistory>,
}

impl std::fmt::Debug for DriveFolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DriveFolder")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("root", &self.root)
            .field("sessions", &self.sessions)
            .field("agents", &self.agents)
            .finish_non_exhaustive()
    }
}

impl DriveFolder {
    /// A git sync profile's drive, dated by its commits.
    #[must_use]
    pub fn of_profile(profile: &SyncProfile) -> Self {
        Self {
            id: profile.id.clone(),
            name: profile.name.clone(),
            root: profile.local_path.clone(),
            sessions: profile.sessions.as_ref().map(|s| s.subfolder.clone()),
            agents: profile.agents.as_ref().map(|a| a.subfolder.clone()),
            history: Arc::new(GitHistory {
                root: profile.local_path.clone(),
            }),
        }
    }

    /// The agents zone, when the drive keeps one.
    #[must_use]
    pub fn agents_root(&self) -> Option<PathBuf> {
        self.agents
            .as_ref()
            .map(|agents| self.root.join(agents.trim()))
    }

    /// The sessions zone, when the drive keeps one.
    #[must_use]
    pub fn sessions_root(&self) -> Option<PathBuf> {
        self.sessions
            .as_ref()
            .map(|sessions| self.root.join(sessions.trim()))
    }

    /// The drive's folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl From<&SyncProfile> for DriveFolder {
    fn from(profile: &SyncProfile) -> Self {
        Self::of_profile(profile)
    }
}
