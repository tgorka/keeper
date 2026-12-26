//! The ports a phone's and a tablet's shell lends keeper's core (story keeperbook 4.1, D-108),
//! and the moments it tells it of: the start, the app going behind others, and its return.
//!
//! The core binds the files module and the graph's map (D-116) to the domains this device holds
//! (`keeper_daemon::Core::follow_phone`), so `files.*`, `files.live_*` and what the River view reads
//! answer keeper's own window as on a laptop. A phone has no `keeperd`, no socket and no lock to win: the app is the
//! one process on its data.

use std::sync::Arc;

use keeper_files::Files;
use keeper_hq_client::Hq;

/// The shell's ports.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) struct PhonePorts;

impl keeper_daemon::Phone for PhonePorts {
    fn hq(&self) -> Option<Arc<Hq>> {
        crate::hq_ipc::service()
    }

    fn hq_ready(&self) -> bool {
        crate::hq_ipc::started()
    }

    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        or_from_here(
            crate::files_readonly_ipc::open(hq, domain, true),
            hq.domain_here(domain).is_none(),
            || crate::files_readonly_ipc::open_here(hq, domain),
        )
    }
}

/// `linked`, or the domain as it lies on this device while its server was not reached since the
/// start: a tablet is opened on a train. What is on the device reads, and a put waits in the
/// queue. A server whose last word was no (it knows this device no longer, or the person left the
/// domain) is no absence, and gets no copy read.
#[cfg_attr(desktop, allow(dead_code))]
fn or_from_here<T>(
    linked: Result<T, String>,
    refused: bool,
    here: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    match linked {
        Err(error) if !refused => here().map_err(|_| error),
        linked => linked,
    }
}

/// Follow the domains this device holds for the rest of the run. From `setup`, after the agents
/// server was asked to start.
#[cfg(not(desktop))]
pub(crate) fn start(app: &tauri::AppHandle) {
    use tauri::Manager as _;

    let core = match crate::shell_registry::core() {
        Ok(core) => core,
        Err(error) => {
            tracing::error!(%error, "keeper's modules did not start; no domain is bound");
            return;
        }
    };
    let data_dir = app.state::<crate::ipc::AppState>().platform.data_dir();
    match data_dir {
        Ok(data_dir) => {
            // The app never quits the binding: the process's end stops it.
            let (quit, watching) = tokio::sync::watch::channel(false);
            std::mem::forget(quit);
            tauri::async_runtime::spawn(core.follow_phone(
                data_dir,
                Arc::new(PhonePorts),
                watching,
            ));
        }
        Err(error) => {
            tracing::warn!(%error, "no data directory: no domain is bound");
            core.no_binding();
        }
    }
}

/// The app goes behind others, where the system may end it without a word: what the open live
/// pages have not delivered is on the disk when this returns.
#[cfg(not(desktop))]
pub(crate) async fn suspended() {
    let Some(core) = crate::shell_registry::started_core() else {
        return;
    };
    let kept = tauri::async_runtime::spawn_blocking(move || core.suspend_live_files()).await;
    if let Err(error) = kept {
        tracing::error!(%error, "open live pages were not kept before the app was left");
    }
}

/// The app is in front again: the open live pages find their files.
#[cfg(not(desktop))]
pub(crate) fn resumed() {
    if let Some(core) = crate::shell_registry::started_core() {
        tauri::async_runtime::spawn_blocking(move || core.resume_live_files());
    }
}

#[cfg(test)]
mod tests {
    use super::or_from_here;

    #[test]
    fn a_domain_opens_from_the_device_only_while_its_server_is_merely_away() {
        let away = || Err::<&str, _>("not linked".to_owned());
        assert_eq!(
            or_from_here(Ok("linked"), false, || Ok("here")),
            Ok("linked")
        );
        assert_eq!(or_from_here(away(), false, || Ok("here")), Ok("here"));
        assert_eq!(
            or_from_here(away(), true, || Ok("here")),
            Err("not linked".to_owned()),
            "a removed device reads no copy, and nobody one of a domain they left"
        );
        assert_eq!(
            or_from_here(away(), false, || Err("nothing here".to_owned())),
            Err("not linked".to_owned()),
            "the first reason is the one that is told"
        );
    }
}
