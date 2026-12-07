//! Fetch on demand: a file's bytes come into the cache only when asked
//! for, through the files download grant and 115.3's transfer (presigned,
//! ranged, resumed from the bytes already on disk, its SHA-256 checked
//! before it is renamed onto its key). A cached body whose digest still
//! matches is used with no byte read from the store, once the server lets
//! the caller read the entry now (119.6: a labelled entry is never served
//! from the cache to a reader the server refuses).

use std::path::{Path, PathBuf};

use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::rows::Kind;
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::{DownloadReference, Progress};
use keeper_ports::ReplicaError;
use serde_json::json;

use crate::local::labelled_or;
use crate::tree::Listed;
use crate::{Files, FilesError, Target};

/// What a `get` did.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub entry: Listed,
    /// The body in the cache.
    pub file: PathBuf,
    /// Whether a transfer ran (`false`: the cached body was valid).
    pub fetched: bool,
    /// Body bytes received by this call.
    pub bytes_fetched: u64,
    /// Download URLs asked for by this call.
    pub grants: u32,
}

impl Files {
    /// The file `target` names, in the cache: the cached body when its
    /// digest matches, else fetched (or continued from its `.part`). A
    /// labelled entry (ruling 56) is refused before any shortcut: by this
    /// replica's entry sources when it holds them, and by the server's
    /// download grant, asked for (no byte read) before a cached or empty
    /// body is handed out; only a server that cannot be reached leaves the
    /// cached body to answer.
    pub fn get(
        &self,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Fetched, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        if entry.kind != Kind::File {
            return Err(FilesError::NotAFile(entry.id));
        }
        let listed = self.listed(&entry)?;
        let (Some(content_id), Some(size)) = (entry.content_id.as_deref(), entry.size) else {
            return Err(FilesError::Row(format!("file {} has no content", entry.id)));
        };
        if self.labelled_entries()?.contains(&entry.id) {
            return Err(FilesError::Labelled(listed.path));
        }
        let empty = content_id == EMPTY_CONTENT_ID;
        let cached = if empty {
            None
        } else {
            self.cache.valid(content_id, size)?
        };
        if cached.is_some() || empty {
            self.may_read(content_id, &entry.id, &listed.path, empty)?;
            let file = match cached {
                Some(file) => {
                    crate::cache::Cache::touch(&file);
                    file
                }
                None => self.cache.store_empty()?,
            };
            self.local.note_use(&entry.id, self.now())?;
            return Ok(Fetched {
                entry: listed,
                file,
                fetched: false,
                bytes_fetched: 0,
                grants: 0,
            });
        }
        if !self
            .pinned_by(&listed.entry.drive, &entry, &listed.path)?
            .is_pinned()
        {
            self.admit_fetch(&listed.path, size)?;
        }
        let transfer = self
            .transfer
            .as_ref()
            .ok_or_else(|| FilesError::Offline(format!("{content_id} is not cached")))?;
        if let Some(ceiling) = self.cache_ceiling {
            // Nothing is let go for a body the server would refuse: the
            // grant is asked for first (no byte read), then room is made.
            transfer
                .prove_held(
                    content_id,
                    DownloadReference::Entry {
                        entry_id: &entry.id,
                    },
                )
                .map_err(|error| labelled_or(error, &listed.path))?;
            let retained = |path: &Path| self.retained(path);
            if let Err(held) = self.cache.make_room(content_id, size, ceiling, &retained)? {
                return Err(FilesError::Local(
                    keeper_files_api::local::LocalRefusal::NoSpace {
                        path: listed.path,
                        needed: size,
                        available: ceiling.saturating_sub(held),
                    },
                ));
            }
        }
        let file = self.cache.path(content_id)?;
        let downloaded = transfer
            .download_file(
                content_id,
                DownloadReference::Entry {
                    entry_id: &entry.id,
                },
                size,
                &file,
                progress,
            )
            .map_err(|error| labelled_or(error, &listed.path))?;
        self.local.note_use(&entry.id, self.now())?;
        Ok(Fetched {
            entry: listed,
            file,
            fetched: true,
            bytes_fetched: downloaded.bytes_fetched,
            grants: downloaded.grants,
        })
    }

    /// Whether the server lets this caller read entry `entry_id`'s bytes
    /// (`content_id`) now: a download grant is asked for and no byte is
    /// read. A labelled refusal is [`FilesError::Labelled`] naming `path`.
    /// A server that cannot be reached (no transfer, no answer, a passing
    /// failure) leaves the decision to what this device holds. For the
    /// empty body (`empty`), which the store may not hold, only a labelled
    /// refusal refuses.
    fn may_read(
        &self,
        content_id: &str,
        entry_id: &str,
        path: &str,
        empty: bool,
    ) -> Result<(), FilesError> {
        let Some(transfer) = self.transfer.as_ref() else {
            return Ok(());
        };
        match transfer.prove_held(content_id, DownloadReference::Entry { entry_id }) {
            Ok(()) => Ok(()),
            Err(error) => match labelled_or(error, path) {
                FilesError::Labelled(path) => Err(FilesError::Labelled(path)),
                _ if empty => Ok(()),
                FilesError::Replica(
                    ReplicaError::Unheard { .. }
                    | ReplicaError::NotSyncing
                    | ReplicaError::Remote {
                        retryable: true, ..
                    },
                ) => Ok(()),
                other => Err(other),
            },
        }
    }

    /// Whether the cached body at `path` must stay when the cache makes
    /// room (119.6): a program holds it open or keeper cannot tell, or a
    /// live entry with its content is pinned on this device (by itself, a
    /// folder above it or a rule). Anything that cannot be read keeps it.
    fn retained(&self, path: &Path) -> bool {
        if !matches!((self.probes.open)(path), OpenFileState::Closed) {
            return true;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return true;
        };
        let hex = name.strip_suffix(".part").unwrap_or(name);
        let pinned = || -> Result<bool, FilesError> {
            let rows = self.source.replica.query(
                "SELECT id FROM files_entries WHERE domain = ? AND content_id = ? \
                 AND lifecycle = 'live'",
                &[json!(self.at.domain), json!(format!("sha256:{hex}"))],
            )?;
            for id in rows.iter().filter_map(|row| row.get("id")?.as_str()) {
                let Some(entry) = self.entry(id)? else {
                    continue;
                };
                let listed = self.listed(&entry)?;
                if self
                    .pinned_by(&listed.entry.drive, &entry, &listed.path)?
                    .is_pinned()
                {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        pinned().unwrap_or(true)
    }
}

impl Files {
    /// The body `content_id` (`size` bytes) a pending `drive_write`
    /// approval's call names (120.2), in the cache: the cached body when its
    /// digest matches, else fetched under that approval's download grant,
    /// `approval` its qualified id `<origin>/<approval>`. It is no entry of
    /// the drive yet.
    pub fn get_approved(
        &self,
        approval: &str,
        content_id: &str,
        size: u64,
    ) -> Result<PathBuf, FilesError> {
        self.guard_left()?;
        if let Some(file) = self.cache.valid(content_id, size)? {
            return Ok(file);
        }
        if content_id == EMPTY_CONTENT_ID {
            return self.cache.store_empty();
        }
        let transfer = self
            .transfer
            .as_ref()
            .ok_or_else(|| FilesError::Offline(format!("{content_id} is not cached")))?;
        let file = self.cache.path(content_id)?;
        transfer.download_file(
            content_id,
            DownloadReference::Approval {
                approval_id: approval,
            },
            size,
            &file,
            &mut |_| {},
        )?;
        Ok(file)
    }
}
