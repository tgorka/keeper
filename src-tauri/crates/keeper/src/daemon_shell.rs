//! The ports the shell lends `keeper-daemon`'s composition (KD/AD-1, story
//! E01 S1), on macOS and Linux: the agents server `setup` starts
//! (`hq_ipc::init`), Files' opener with its transfer, the notes vaults
//! (`module_ports::ShellVaults`) and keeper's own window
//! ([`crate::wire_open`]).

use std::sync::Arc;

use keeper_core_adapter::notes::NotesVaults;
use keeper_files::Files;
use keeper_hq_client::Hq;

/// How long a window's page may take to say what it has. keeperd, and this process's own close check,
/// give the whole answer one second.
const ANSWERS_WITHIN: std::time::Duration = std::time::Duration::from_millis(700);

/// What closing this window would cut or lose, for keeperd's close check and this process's own.
/// Asked off the windows' thread, which has to carry the pages' answers meanwhile.
pub(crate) fn window_facts(app: &tauri::AppHandle) -> keeper_daemon::shell::WindowFacts {
    use tauri::Manager as _;
    let state = app.try_state::<crate::ipc::AppState>();
    let windows = app.webview_windows();
    let unsaved = crate::close_work::totals(windows.keys().map(String::as_str), ANSWERS_WITHIN);
    keeper_daemon::shell::WindowFacts {
        recording: state.and_then(|state| crate::ipc::recording_under_way(&state.recording_run)),
        unsaved_files: unsaved.map(|held| held.files),
        unsaved_drafts: unsaved.map(|held| held.drafts),
        transcription: Some(crate::transcribe_ipc::requested()),
        uploads: Some(crate::files_organise_ipc::uploads_here()),
    }
}

/// The shell's ports.
pub(crate) struct ShellPorts;

impl keeper_daemon::Shell for ShellPorts {
    fn hq(&self) -> Option<Arc<Hq>> {
        // Daemon mode: the window builds no agents server; keeperd's is
        // keeperd's own (0.14.1 S1).
        if crate::hq_ipc::in_daemon_mode() {
            return None;
        }
        crate::hq_ipc::service()
    }

    fn hq_ready(&self) -> bool {
        crate::hq_ipc::started()
    }

    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        // Daemon mode: the window opens no replica (keeperd's ports do).
        if crate::hq_ipc::in_daemon_mode() {
            return Err("keeper's background service holds this domain".to_owned());
        }
        crate::files_readonly_ipc::open(hq, domain, true)
    }

    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        // Daemon mode: keeperd's search index is keeperd's own.
        if crate::hq_ipc::in_daemon_mode() {
            return Err("keeper's background service holds this domain".to_owned());
        }
        keeper_daemon::ports::open_files_here(hq, domain)
    }

    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        // Daemon mode: keeperd fetches for its own index.
        if crate::hq_ipc::in_daemon_mode() {
            return Err("keeper's background service holds this domain".to_owned());
        }
        keeper_daemon::ports::open_files_with(hq, domain, true, false)
    }

    fn vaults(&self) -> Arc<dyn NotesVaults> {
        Arc::new(crate::module_ports::ShellVaults)
    }

    fn close_facts(&self) -> keeper_daemon::shell::WindowFacts {
        crate::module_ports::app()
            .map(window_facts)
            .unwrap_or_default()
    }

    fn folder_changes(
        &self,
        domain: &str,
        queued: &std::collections::BTreeSet<String>,
    ) -> Option<u32> {
        crate::files_ipc::unsent_in_folders(domain, queued)
    }

    fn window(&self) -> Option<Arc<dyn keeper_daemon::Launcher>> {
        let app = crate::module_ports::app()?.clone();
        Some(Arc::new(crate::wire_open::OwnWindow(app)))
    }

    fn show_in_window(
        &self,
        event: keeper_daemon_api::WindowShowEvent,
    ) -> keeper_runtime_api::BoxFuture<'static, Result<(), keeper_runtime_api::OpError>> {
        let Some(app) = crate::module_ports::app().cloned() else {
            return Box::pin(std::future::ready(Err(
                keeper_daemon::shell::window_closed(),
            )));
        };
        Box::pin(async move {
            crate::wire_open::show_event(app, event)
                .await
                .map_err(|()| keeper_daemon::shell::window_closed())
        })
    }
}

/// The shell's ports, as the composition takes them.
pub(crate) fn ports() -> Arc<dyn keeper_daemon::Shell> {
    Arc::new(ShellPorts)
}
