//! The A2UI store's sync target on this device (E04 story 1, A2UI/AD-3,
//! AD-14): the two device-local settings, `a2ui.sync_target` and
//! `a2ui.sync_actions`, read from `wire/state.db`, the embedded core's
//! session state (KD/AD-18, story E02 S3). The link itself is
//! `keeper_daemon::a2ui_sync`'s (story E05 S1: `keeperd` composes its store
//! over the same code), called here as the embedded app (`Listener::App`).
//! macOS and Linux, beside the store: only the process holding the data
//! directory's lock opens `a2ui.db` (story 123.3, E02.2).

use std::path::Path;
use std::sync::Arc;

use keeper_hq_client::Hq;
use keeper_ports::server::ServerUrl;
use keeper_runtime_api::Listener;

/// The session state the settings are read from (`wire/state.db`).
pub(crate) type State = keeper_daemon::a2ui_sync::State;

/// The device's A2UI sync settings as stored now in `state` (none while it
/// is not open; `a2ui.sync_actions` is read again at every decision
/// through the link's policy, not here).
pub(crate) fn settings(state: Option<&State>) -> keeper_a2ui::SyncSettings {
    let target = state.and_then(|state| state.a2ui_sync().0);
    keeper_a2ui::SyncSettings::parse(target.as_deref(), None)
}

/// The agents server this device is set to (`agents.server_url`), as the
/// agents server names it: `None` when blank or one keeper will not contact.
pub(crate) fn stored_server(data_dir: &Path) -> Option<String> {
    let raw = keeper_core::registry::get_agents_server_url(data_dir)
        .ok()
        .flatten()?;
    ServerUrl::parse(&raw)
        .ok()
        .flatten()
        .map(|server| server.as_str().to_owned())
}

/// The link the embedded store replicates through, or `None` for a store
/// on this device alone (`keeper_daemon::a2ui_sync::sync_link`, as the
/// app).
pub(crate) async fn sync_link(
    state: Option<State>,
    settings: &keeper_a2ui::SyncSettings,
    stored: Option<&str>,
    hq: Option<Arc<Hq>>,
) -> Option<keeper_a2ui::SyncLink> {
    keeper_daemon::a2ui_sync::sync_link(state, settings, stored, hq, Listener::App).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: &str = "https://hq.example";

    /// The server set is read as the agents server names it, so it compares
    /// with the target's and with the status's.
    #[test]
    fn the_stored_server_is_read_as_the_agents_server_names_it() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(stored_server(dir.path()), None);
        keeper_core::registry::set_setting(
            dir.path(),
            "agents.server_url",
            " https://hq.example/ ",
        )
        .expect("set the setting");
        assert_eq!(stored_server(dir.path()).as_deref(), Some(TARGET));
    }
}
