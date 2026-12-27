//! Strictly read-only, non-adopting drive binding checks and replica manifest
//! queries.
//!
//! Unlike [`crate::Files::new`] and [`crate::Files::folder_is_here`], nothing
//! in this module creates directories or SQLite files, clears a domain's `left`
//! flag, adopts pre-generation bindings, writes folder markers, or mutates
//! `seen` rows. Any incomplete or unavailable drive binding is skipped and
//! reported via [`ReadOnlyDrives::incomplete`].

use std::collections::HashSet;
use std::path::PathBuf;

use keeper_files_api::rows::Entry as FileEntry;
use keeper_files_api::rules::is_reserved_drive_key;
use keeper_files_api::RESERVED_DRIVE;
use keeper_folder::volume::{self, VolumeStatus};
use keeper_ports::Source;
use rusqlite::{params, OpenFlags, OptionalExtension as _, TransactionBehavior};

use crate::folder::{DirHandle, Marker};
use crate::local::store::{db_err, LocalStore, BUSY_TIMEOUT};
use crate::local::{query_labelled_entries, DOMAIN_WIDE};
use crate::tree::{
    is_for_logs, path_through_in, query_drives, query_entry, resolve_path_in, Folders,
};
use crate::{FilesError, Layout};

/// A drive whose local folder binding is complete and verified against its
/// on-disk marker (and optional volume marker) without adopting or mutating
/// any local state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDrive {
    pub drive: String,
    pub folder: PathBuf,
    pub generation: String,
}

/// The verified local drives of one `(server, domain)` read from a single
/// read-only SQLite snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadOnlyDrives {
    pub drives: Vec<VerifiedDrive>,
    /// `true` when at least one non-reserved drive binding was incomplete
    /// (missing generation or marker identity) or unavailable on disk (directory
    /// unreadable, volume absent, or marker missing/foreign/unreadable).
    pub incomplete: bool,
}

struct DriveCandidate {
    drive: String,
    folder: PathBuf,
    generation: Option<String>,
    marker: Option<String>,
    volume: Option<String>,
}

/// Inspect `layout.local_db` strictly read-only and verify every non-reserved
/// bound drive folder for `(server, domain)` without creating stores, clearing
/// `left`, adopting generations, or writing markers.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] if an existing `layout.local_db` cannot be
/// opened or queried read-only.
pub fn verified_drives(
    layout: &Layout,
    server: &str,
    domain: &str,
) -> Result<ReadOnlyDrives, FilesError> {
    if !layout.local_db.is_file() {
        return Ok(ReadOnlyDrives {
            drives: Vec::new(),
            incomplete: false,
        });
    }
    let mut conn = rusqlite::Connection::open_with_flags(
        &layout.local_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(db_err)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA temp_store = MEMORY;")
        .map_err(db_err)?;

    let (left, candidates) = {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(db_err)?;
        let left: Option<String> = tx
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![LocalStore::left_key_for(server, domain)],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if left.is_some() {
            (true, Vec::new())
        } else {
            let mut stmt = tx
                .prepare(
                    "SELECT drive, folder FROM drives \
                     WHERE server = ?1 AND domain = ?2 AND folder IS NOT NULL \
                     ORDER BY drive",
                )
                .map_err(db_err)?;
            let rows: Vec<(String, String)> = stmt
                .query_map(params![server, domain], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            drop(stmt);

            let mut candidates = Vec::with_capacity(rows.len());
            for (drive, folder) in rows {
                if drive == DOMAIN_WIDE || is_for_logs(&drive) || drive == RESERVED_DRIVE {
                    continue;
                }
                let (generation, marker, volume): (Option<String>, Option<String>, Option<String>) =
                    tx.query_row(
                        "SELECT \
                           (SELECT value FROM meta WHERE key = ?1), \
                           (SELECT value FROM meta WHERE key = ?2), \
                           (SELECT value FROM meta WHERE key = ?3)",
                        params![
                            LocalStore::generation_key_for(server, domain, &drive),
                            LocalStore::marker_key_for(server, domain, &drive),
                            LocalStore::volume_key_for(server, domain, &drive),
                        ],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(db_err)?;
                candidates.push(DriveCandidate {
                    drive,
                    folder: PathBuf::from(folder),
                    generation,
                    marker,
                    volume,
                });
            }
            (false, candidates)
        }
    };
    drop(conn);

    if left {
        return Ok(ReadOnlyDrives {
            drives: Vec::new(),
            incomplete: false,
        });
    }

    let mut drives = Vec::with_capacity(candidates.len());
    let mut incomplete = false;
    for candidate in candidates {
        let (Some(generation), Some(marker)) = (candidate.generation, candidate.marker) else {
            incomplete = true;
            continue;
        };
        if generation.is_empty() || marker.is_empty() {
            incomplete = true;
            continue;
        }
        let Ok(dir) = DirHandle::open(&candidate.folder) else {
            incomplete = true;
            continue;
        };
        if let Some(vol) = candidate.volume {
            if !matches!(
                volume::scan(&candidate.folder, Some(&vol)),
                Ok(VolumeStatus::Present { .. })
            ) {
                incomplete = true;
                continue;
            }
        }
        let marker_name = crate::folder::marker_name(server, domain, &candidate.drive);
        match dir.marker(&marker_name) {
            Marker::Here {
                generation: found,
                identity: file,
            } if found == generation && file == marker => {
                let folder = candidate.folder.canonicalize().unwrap_or(candidate.folder);
                drives.push(VerifiedDrive {
                    drive: candidate.drive,
                    folder,
                    generation,
                });
            }
            Marker::Here { .. } | Marker::Missing | Marker::Unreadable => {
                incomplete = true;
            }
        }
    }
    drives.sort_by(|a, b| {
        (&a.drive, &a.folder, &a.generation).cmp(&(&b.drive, &b.folder, &b.generation))
    });

    Ok(ReadOnlyDrives { drives, incomplete })
}

/// Strictly read-only manifest view over a single domain's replica. Holds no
/// [`LocalStore`], cache, or put queue, and creates no files or directories.
pub struct ManifestView {
    domain: String,
    source: Source,
    logs_hidden: bool,
}

impl ManifestView {
    /// Open a read-only manifest view over `source`'s replica.
    #[must_use]
    pub fn new(source: Source) -> Self {
        Self {
            domain: source.database.clone(),
            source,
            logs_hidden: false,
        }
    }

    /// Hide the reserved logs drive (matching [`crate::Files::without_logs`]).
    #[must_use]
    pub fn without_logs(mut self) -> Self {
        self.logs_hidden = true;
        self
    }

    /// Non-reserved drive names listed in `files_head.drives`, sorted by name.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Replica`] or [`FilesError::Row`] on replica failure.
    pub fn person_drives(&self) -> Result<Vec<String>, FilesError> {
        Ok(query_drives(&self.source, &self.domain)?
            .into_iter()
            .filter(|drive| !is_for_logs(&drive.name))
            .map(|drive| drive.name)
            .collect())
    }

    /// Entry ids whose `files_entry_sources` row names a source.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Replica`] on non-absent-table replica failure.
    pub fn labelled_entries(&self) -> Result<HashSet<String>, FilesError> {
        query_labelled_entries(&self.source, &self.domain)
    }

    /// Resolve a typed drive-relative path under the stored fold.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::PathRefused`], [`FilesError::NotFound`],
    /// [`FilesError::Row`], or [`FilesError::Replica`].
    pub fn resolve_path(&self, drive: &str, path: &str) -> Result<FileEntry, FilesError> {
        resolve_path_in(&self.source, &self.domain, self.logs_hidden, drive, path)
    }

    /// Look up one `files_entries` row by `id`, hiding reserved logs entries
    /// when [`Self::without_logs`] is set.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Row`] or [`FilesError::Replica`].
    pub fn entry(&self, id: &str) -> Result<Option<FileEntry>, FilesError> {
        let found = query_entry(&self.source, id)?;
        Ok(found.filter(|entry| !self.logs_hidden || !is_reserved_drive_key(&entry.drive_key)))
    }

    /// Derive the drive name and drive-relative path of `entry` by walking
    /// `parent_id` to its drive's root.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Row`] or [`FilesError::Replica`].
    pub fn path_of(&self, entry: &FileEntry) -> Result<(String, String), FilesError> {
        path_through_in(&self.source, entry, &mut Folders::default())
    }
}
