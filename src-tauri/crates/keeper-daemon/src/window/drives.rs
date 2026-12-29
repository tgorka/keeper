//! The drives keeperd holds, as keeper's window reads them in daemon mode
//! (story 0.14.1 S1): the window builds no `Hq`, so its path readers ask
//! keeperd for the held drives (`files_held`, a command and a stream) and
//! for every answer that needs a domain's replica.
//!
//! [`held_drives`] is the one list, inside keeperd and (over the pair) in the
//! window alike: the notes vaults and the session zones that move to keeperd
//! next read it here.

use std::sync::Arc;

use keeper_accounts::view::DomainsState;
use keeper_daemon_api::window::HeldDriveVm;
use keeper_files::readonly::Writes;
use keeper_hq_client::vm::{HqHolderVm, HqPhase};
use keeper_hq_client::Hq;

use crate::ports;

/// Every held domain's drives with a folder on this device, in the order
/// discovery lists the domains: each one's domain, drive, id, folder,
/// roles, reference and its domain's `files_writes`. A domain that does not
/// open is left out (logged).
#[must_use]
pub fn held_drives(hq: &Hq) -> Vec<HeldDriveVm> {
    let domains: Vec<(String, Option<Writes>)> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| (entry.name.clone(), entry.files_writes.map(Writes::from)))
        .collect();
    let mut out = Vec::new();
    for (domain, writes) in domains {
        let listed = ports::open_files_with(hq, &domain, false, false)
            .and_then(|files| files.held_drives().map_err(|error| error.to_string()));
        match listed {
            Ok(rows) => out.extend(rows.into_iter().map(|row| HeldDriveVm {
                domain: domain.clone(),
                id: row.reference.drive_id(),
                reference: row.reference.to_string(),
                drive: row.drive,
                folder: row.folder,
                roles: row.roles.0,
                writes: writes.map(writes_word),
            })),
            Err(error) => {
                tracing::debug!(target: "keeper::daemon", %domain, %error, "files: drives not listed");
            }
        }
    }
    out
}

/// Whether [`held_drives`] names every drive there is here, or some may only not be open
/// yet. A drive opens once its domain is linked, and that takes the agents server's word in
/// this run: so not while keeper starts, nor all the while the server is out of reach. One
/// that is not linked and has no drive on this device keeps nobody waiting. Ask this before
/// the drives, so that those which open in between are among them.
#[must_use]
pub fn are_all(hq: &Hq) -> bool {
    let (holder, phase) = {
        let status = hq.status();
        let status = status.borrow();
        (status.holder.clone(), status.phase)
    };
    if matches!(holder, None | Some(HqHolderVm::Failed)) {
        return false;
    }
    let view = hq.domains().borrow().clone();
    match view.state {
        // The status is said a moment before the domains: a device that is paired (or waiting
        // on a closed desktop keyring) has some server to ask.
        DomainsState::NotConnected => {
            return !matches!(phase, HqPhase::Paired | HqPhase::KeyringClosed)
        }
        DomainsState::Removed => return true,
        // The server never said which domains there are.
        DomainsState::Reading | DomainsState::Offline
            if view.domains.is_empty() && view.read_at_ms.is_none() =>
        {
            return false
        }
        DomainsState::Reading | DomainsState::Offline | DomainsState::Current => {}
    }
    let has_none = |domain: &str| {
        ports::open_files_here(hq, domain)
            .and_then(|files| files.held_drives().map_err(|error| error.to_string()))
            .is_ok_and(|drives| drives.is_empty())
    };
    let domains = view.domains.iter().map(|entry| entry.name.as_str());
    domains
        .into_iter()
        .all(|domain| hq.domain_link(domain).is_some() || has_none(domain))
}

/// `writes` as discovery's word for it (`open`, `shadow`).
fn writes_word(writes: Writes) -> String {
    match writes {
        Writes::Open => "open",
        Writes::Shadow => "shadow",
    }
    .to_owned()
}

/// [`held_drives`] off the async workers.
pub(crate) async fn held_now(hq: Arc<Hq>) -> Vec<HeldDriveVm> {
    tokio::task::spawn_blocking(move || held_drives(&hq))
        .await
        .unwrap_or_else(|join| {
            tracing::warn!(target: "keeper::daemon", %join, "files: the held drives were not read");
            Vec::new()
        })
}

// ── the reads the window relays (0.14.1 S1) ───────────────────────────────

/// Where keeperd stages an attachment's bytes (or its thumbnail) for the
/// window's `keeper-hq-blob://`, under the data directory.
pub const BLOB_DIR: &str = "shell/blobs";

/// The most paths or entries one relayed call names (a job folder's walk,
/// a listing's entries).
pub const BATCH_MAX: usize = keeper_files::readers::JOB_WALK_MAX;

/// The window's refusal of a read-only root's file: gone for good
/// (`not_found`), or worth asking again (`unreadable`).
#[must_use]
pub fn cached_refusal(error: &keeper_files::FilesError) -> &'static str {
    use keeper_files::FilesError;
    match error {
        FilesError::NotFound(_)
        | FilesError::NotAFile(_)
        | FilesError::PathRefused(_)
        | FilesError::NameRefused(_)
        | FilesError::Refused { .. } => "not_found",
        _ => "unreadable",
    }
}

/// The chat's file query over `drive`, from the manifest's rows (no fetch,
/// no disk walk), inside the inline menu's bounds: the window's
/// `files_drives::inline_names_in`.
pub fn inline_names(
    files: &keeper_files::Files,
    drive: &str,
    query: &str,
) -> Result<keeper_daemon_api::window::InlineNamesVm, keeper_files::FilesError> {
    use keeper_core::chat::inline;
    let found = files.find_names(
        drive,
        "",
        inline::INLINE_WALK_ENTRIES,
        inline::INLINE_WALK_KEEP,
        &inline::walk_enters,
        &|name| inline::walk_finds(query, name),
    )?;
    Ok(keeper_daemon_api::window::InlineNamesVm {
        paths: found.paths,
        capped: found.walk_capped,
    })
}

/// The name a staged blob has: the hex SHA-256 of what names it (keeperd
/// names each request's copy by a fresh ULID, so two requests never share
/// one, and the window removes its copy once read).
#[must_use]
pub fn staged_name(named: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(named.as_bytes()).iter().fold(
        String::with_capacity(64),
        |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        },
    )
}

/// Whether `name` is one [`staged_name`] gives: 64 lowercase hex digits,
/// so it never names a path outside [`BLOB_DIR`].
#[must_use]
pub fn is_staged_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Stage `bytes` (at most `ATTACHMENT_MAX_BYTES`) as `name` in
/// `<data_dir>/shell/blobs/`, owner-only, written whole then renamed in.
pub(crate) fn stage_blob(
    data_dir: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    let bound = keeper_hq_client::attachments::ATTACHMENT_MAX_BYTES;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > bound {
        return Err(std::io::Error::other("over the attachment bound"));
    }
    let dir = data_dir.join(BLOB_DIR);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let partial = dir.join(format!(".{}.part", ulid::Ulid::new()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(error);
    }
    std::fs::rename(&partial, dir.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// Remove every blob staged for the window (at keeperd's start: a window
/// that ended between keeperd's answer and its read left one behind).
pub(crate) fn clear_staged(data_dir: &std::path::Path) {
    let dir = data_dir.join(BLOB_DIR);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(target: "keeper::daemon", %error, "files: staged attachments were not removed");
        }
    }
}

/// The bytes of the blob keeperd staged as `name` under `data_dir`, read
/// as keeper's window reads them: the folder and the file opened
/// `O_NOFOLLOW` (the file from the folder's descriptor), a regular file,
/// no more than `ATTACHMENT_MAX_BYTES`; the staged copy is removed once
/// opened, whatever the read answers.
pub fn read_staged_blob(data_dir: &std::path::Path, name: &str) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;

    use rustix::fs::{Mode, OFlags};
    if !is_staged_name(name) {
        return Err(std::io::Error::other("not a staged blob's name"));
    }
    let folder = rustix::fs::open(
        data_dir.join(BLOB_DIR),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let opened = rustix::fs::openat(
        &folder,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let mut opened = std::fs::File::from(opened);
    if !opened.metadata()?.file_type().is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if let Err(error) = rustix::fs::unlinkat(&folder, name, rustix::fs::AtFlags::empty()) {
        tracing::debug!(target: "keeper::daemon", %error, "files: a staged attachment was not removed");
    }
    let bound = keeper_hq_client::attachments::ATTACHMENT_MAX_BYTES;
    let mut bytes = Vec::new();
    (&mut opened)
        .take(bound.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > bound {
        return Err(std::io::Error::other("over the attachment bound"));
    }
    Ok(bytes)
}
