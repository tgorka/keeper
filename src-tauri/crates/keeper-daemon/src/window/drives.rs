//! The drives keeperd holds, as keeper's window reads them in daemon mode
//! (story 0.14.1 S1): the window builds no `Hq`, so its path readers ask
//! keeperd for the held drives (`files_held`, a command and a stream) and
//! for every answer that needs a domain's replica.
//!
//! [`held_drives`] is the one list, inside keeperd and (over the pair) in the
//! window alike: the notes vaults and the session zones that move to keeperd
//! next read it here.

use std::sync::Arc;

use keeper_core::hq::Hq;
use keeper_daemon_api::window::HeldDriveVm;
use keeper_files::readonly::Writes;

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
