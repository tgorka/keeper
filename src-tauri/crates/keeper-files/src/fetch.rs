//! Fetch on demand: a file's bytes come into the cache only when asked
//! for, through the files download grant and 115.3's transfer (presigned,
//! ranged, resumed from the bytes already on disk, its SHA-256 checked
//! before it is renamed onto its key). A cached body whose digest still
//! matches is used with no byte read from the store, once the server lets
//! the caller read the entry now (119.6: a labelled entry is never served
//! from the cache to a reader the server refuses).

use std::path::{Path, PathBuf};

use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::rows::{Entry, Kind};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::{DownloadReference, Downloaded, Progress, ScopedFileTransfer};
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
    /// The body is not what `entry` names but newer: it waits here to be sent.
    pub unsent: Option<crate::unsent::Unsent>,
    /// Something newer than these was saved here, and it cannot be shown.
    pub not_shown: Option<crate::unsent::NotShown>,
}

impl Files {
    /// The file `target` names, in the cache: the cached body when its
    /// digest matches, else fetched (or continued from its `.part`). A
    /// labelled entry (ruling 56) is refused before any shortcut: by this
    /// replica's entry sources when it holds them, and by the server's
    /// download grant, asked for (no byte read) before a cached or empty
    /// body is handed out; only a server that cannot be reached leaves the
    /// cached body to answer.
    ///
    /// `progress` is called synchronously while a capped fetch
    /// ([`Files::with_cache_ceiling`]) holds its cache's lock: it must not
    /// call back into a capped fetch of the same cache, nor wait on one it
    /// starts elsewhere. A nested capped fetch on the same thread is refused
    /// with [`FilesError::Reentrant`]; one waited for on another thread
    /// would never be let in.
    pub fn get(
        &self,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Fetched, FilesError> {
        self.obtain(target, progress, &|content_id| self.now_theirs(content_id))
    }

    /// The cached body `content_id` is about to be handed to somebody, so it is
    /// theirs, whatever it was brought for ([`Files::bring`]): [`Files::tidy`]
    /// lets go of it no more. It may have the moment before, so this comes before
    /// the look whether it is there.
    pub(crate) fn now_theirs(&self, content_id: &str) {
        if let Err(error) = self.local.forget_brought(content_id) {
            // At worst it is fetched once more.
            tracing::warn!(%error, "files: an opened body may be let go of");
        }
    }

    /// [`Files::get`], with `taken` told of the body before it is looked for, and
    /// again when it came.
    pub(crate) fn obtain(
        &self,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
        taken: &dyn Fn(&str),
    ) -> Result<Fetched, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        if entry.kind != Kind::File {
            return Err(FilesError::NotAFile(entry.id));
        }
        let (Some(content_id), Some(size)) = (entry.content_id.as_deref(), entry.size) else {
            return Err(FilesError::Row(format!("file {} has no content", entry.id)));
        };
        self.obtain_body(&entry, content_id, size, progress, taken)
    }

    /// [`Files::obtain`] for a content the live file `entry` holds or held. An
    /// older one is asked for, handed out and refused like the file's own, but it
    /// is no use of the file: no pin keeps it, and nobody hears that it came.
    ///
    /// Room is made and a body is written in directories that are made where there are none, so
    /// whatever came of it, of a domain that was left meanwhile nothing stays.
    pub(crate) fn obtain_body(
        &self,
        entry: &Entry,
        content_id: &str,
        size: u64,
        progress: &mut dyn FnMut(Progress),
        taken: &dyn Fn(&str),
    ) -> Result<Fetched, FilesError> {
        let got = self.here_or_fetched(entry, content_id, size, progress, taken);
        self.refuse_late_body(content_id)?;
        got
    }

    fn here_or_fetched(
        &self,
        entry: &Entry,
        content_id: &str,
        size: u64,
        progress: &mut dyn FnMut(Progress),
        taken: &dyn Fn(&str),
    ) -> Result<Fetched, FilesError> {
        // A file that was removed is in nobody's use, whatever of it is read.
        let own = entry.lifecycle == keeper_files_api::rows::Lifecycle::Live
            && entry.content_id.as_deref() == Some(content_id);
        let used = || -> Result<(), FilesError> {
            if own {
                self.local.note_use(&entry.id, self.now())?;
            }
            Ok(())
        };
        let listed = self.listed(entry)?;
        taken(content_id);
        let empty = content_id == EMPTY_CONTENT_ID;
        let cached = if empty {
            None
        } else {
            self.cache.valid(content_id, size)?
        };
        let reference = DownloadReference::Entry {
            entry_id: &entry.id,
        };
        if cached.is_some() || empty {
            self.may_hand_out(content_id, reference, &listed.path)?;
            let file = match cached {
                Some(file) => {
                    crate::cache::Cache::touch(&file);
                    file
                }
                None => self.cache.store_empty()?,
            };
            used()?;
            return Ok(Fetched {
                entry: listed,
                file,
                fetched: false,
                bytes_fetched: 0,
                grants: 0,
                unsent: None,
                not_shown: None,
            });
        }
        if self.labelled_entries()?.contains(&entry.id) {
            return Err(FilesError::Labelled(listed.path));
        }
        let pinned = own
            && self
                .pinned_by(&listed.entry.drive, entry, &listed.path)?
                .is_pinned();
        if !pinned {
            self.admit_fetch(&listed.path, size)?;
        }
        let transfer = self
            .transfer
            .as_ref()
            .ok_or_else(|| FilesError::Offline(format!("{content_id} is not cached")))?;
        let file = self.cache.path(content_id)?;
        let downloaded = if let Some(ceiling) = self.cache_ceiling {
            // Nothing is let go for a body the server would refuse: the
            // grant is held first (no byte read), room is made under it, and
            // the body is downloaded under that same grant. What made room
            // is only set aside until the download ends: a renewal refused
            // or a transfer failed drops its partial download and puts the
            // bodies back within the ceiling (`Cache::settle`).
            let granted = transfer
                .grant_download(content_id, reference)
                .map_err(|error| labelled_or(error, &listed.path))?;
            let retained = |path: &Path| self.retained(path);
            let aside = match self.cache.make_room(content_id, size, ceiling, &retained)? {
                Ok(crate::cache::Room::Admitted(aside)) => aside,
                // Cached while this fetch waited for the lock, under the
                // grant just held: answered as it is.
                Ok(crate::cache::Room::Warm(body)) => {
                    taken(content_id);
                    crate::cache::Cache::touch(&body);
                    used()?;
                    return Ok(Fetched {
                        entry: listed,
                        file: body,
                        fetched: false,
                        bytes_fetched: 0,
                        grants: 1,
                        unsent: None,
                        not_shown: None,
                    });
                }
                Err(held) => {
                    return Err(FilesError::Local(
                        keeper_files_api::local::LocalRefusal::NoSpace {
                            path: listed.path,
                            needed: size,
                            available: ceiling.saturating_sub(held),
                        },
                    ))
                }
            };
            let downloaded =
                transfer.download_granted(content_id, reference, granted, size, &file, progress);
            self.cache.settle(aside, downloaded.is_ok())?;
            downloaded
        } else {
            transfer.download_file(content_id, reference, size, &file, progress)
        };
        let downloaded = match downloaded {
            Ok(downloaded) => downloaded,
            // Two that fetch one body at a time write the same bytes into one
            // partial download, and the first to end puts it in its place under
            // the second, which was granted it as well.
            Err(ReplicaError::Client(_)) if self.cache.valid(content_id, size)?.is_some() => {
                taken(content_id);
                used()?;
                return Ok(Fetched {
                    entry: listed,
                    file,
                    fetched: false,
                    bytes_fetched: 0,
                    grants: 1,
                    unsent: None,
                    not_shown: None,
                });
            }
            Err(error) => return Err(labelled_or(error, &listed.path)),
        };
        taken(content_id);
        if own {
            crate::readers::arrived(&self.at.server, &self.at.domain, &entry.id);
        }
        used()?;
        Ok(Fetched {
            entry: listed,
            file,
            fetched: true,
            bytes_fetched: downloaded.bytes_fetched,
            grants: downloaded.grants,
            unsent: None,
            not_shown: None,
        })
    }

    /// Whether this caller may be handed the cached (or empty) body
    /// `content_id` through `reference` now (119.6): the one rule every
    /// cached-body hand-out follows. An entry this replica holds as labelled
    /// is refused outright. Then the server is asked for that reference's
    /// download grant (no byte read): its grant lets the body out, and any
    /// refusal of it — labelled ([`FilesError::Labelled`] naming `path`), a
    /// refused credential, a forbidden or unknown reference — refuses it.
    /// Only a server that cannot be reached (no transfer, no answer, a
    /// passing failure) leaves the decision to what this device holds. The
    /// empty body is the one exception: the store does not hold it, so the
    /// server's not-found answer is its grant (no byte to keep from anyone;
    /// the row that names it is already here).
    pub(crate) fn may_hand_out(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        path: &str,
    ) -> Result<(), FilesError> {
        self.server_lets(content_id, reference, path).map(|_| ())
    }

    /// [`Files::may_hand_out`], and whether it was the server that said so:
    /// `false` when it could not be asked.
    pub(crate) fn server_lets(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        path: &str,
    ) -> Result<bool, FilesError> {
        if let DownloadReference::Entry { entry_id } = reference {
            if self.labelled_entries()?.contains(entry_id) {
                return Err(FilesError::Labelled(path.to_owned()));
            }
        }
        let Some(transfer) = self.transfer.as_ref() else {
            return Ok(false);
        };
        match transfer.prove_held(content_id, reference) {
            Ok(()) => Ok(true),
            Err(error) if crate::command::unreachable(&error) => Ok(false),
            Err(ReplicaError::Remote { code, .. })
                if content_id == EMPTY_CONTENT_ID
                    && matches!(code.as_str(), "files.not_found" | "blob.not_found") =>
            {
                Ok(true)
            }
            Err(error) => Err(labelled_or(error, path)),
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
        self.now_theirs(content_id);
        let cached = self.cache.valid(content_id, size)?;
        let empty = content_id == EMPTY_CONTENT_ID;
        if cached.is_some() || empty {
            self.may_hand_out(
                content_id,
                DownloadReference::Approval {
                    approval_id: approval,
                },
                approval,
            )?;
            return match cached {
                Some(file) => Ok(file),
                None => self.cache.store_empty(),
            };
        }
        let transfer = self
            .transfer
            .as_ref()
            .ok_or_else(|| FilesError::Offline(format!("{content_id} is not cached")))?;
        let reference = DownloadReference::Approval {
            approval_id: approval,
        };
        self.download(&**transfer, content_id, reference, size, &mut |_| {})??;
        self.cache.path(content_id)
    }

    /// Download `content_id` to where the cache keeps it. Whether that ended well or not, of a
    /// domain that was left meanwhile nothing stays, as in [`Files::obtain_body`].
    pub(crate) fn download(
        &self,
        transfer: &dyn ScopedFileTransfer,
        content_id: &str,
        reference: DownloadReference<'_>,
        size: u64,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Result<Downloaded, ReplicaError>, FilesError> {
        self.guard_left()?;
        let file = self.cache.path(content_id)?;
        let downloaded = transfer.download_file(content_id, reference, size, &file, progress);
        self.refuse_late_body(content_id)?;
        Ok(downloaded)
    }
}
