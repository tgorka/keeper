//! Fetch on demand: a file's bytes come into the cache only when asked
//! for, through the files download grant and 115.3's transfer (presigned,
//! ranged, resumed from the bytes already on disk, its SHA-256 checked
//! before it is renamed onto its key). A cached body whose digest still
//! matches is used with no request.

use std::path::PathBuf;

use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::rows::Kind;
use keeper_ports::transfer::{DownloadReference, Progress};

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
    /// digest matches, else fetched (or continued from its `.part`).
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
        if let Some(file) = self.cache.valid(content_id, size)? {
            crate::cache::Cache::touch(&file);
            self.local.note_use(&entry.id, self.now())?;
            return Ok(Fetched {
                entry: listed,
                file,
                fetched: false,
                bytes_fetched: 0,
                grants: 0,
            });
        }
        if content_id == EMPTY_CONTENT_ID {
            let file = self.cache.store_empty()?;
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
            let open = &self.probes.open;
            let in_use = |path: &std::path::Path| {
                !matches!(open(path), keeper_folder::platform::OpenFileState::Closed)
            };
            if let Err(held) = self.cache.make_room(content_id, size, ceiling, &in_use)? {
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
            .map_err(|error| crate::local::labelled_or(error, &listed.path))?;
        self.local.note_use(&entry.id, self.now())?;
        Ok(Fetched {
            entry: listed,
            file,
            fetched: true,
            bytes_fetched: downloaded.bytes_fetched,
            grants: downloaded.grants,
        })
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
