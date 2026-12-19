//! The A2UI store's sync target on this device (E04 story 1, A2UI/AD-3,
//! AD-14): the two device-local settings, `a2ui.sync_target` and
//! `a2ui.sync_actions`, read here and nowhere else, turned into the
//! `keeper_a2ui::SyncLink` [`crate::a2ui_store`] hands `keeper_a2ui::compose`.
//! A target is reached only through a domain this device holds a link to
//! on that very server (`keeper_a2ui::SyncSettings::link` decides); what may
//! travel — action rows, and an agent's surfaces when the target is on the
//! local socket's reach list (`wire.domains`) — is read again at every
//! decision.
//!
//! The backend is chosen once, when the store opens: a target set, cleared
//! or moved later takes effect at the next start (logged when the store
//! opens). macOS only, beside the store: only the process holding the data
//! directory's lock opens `a2ui.db`, and that lock is macOS's (story 123.3).
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS job is this file's gate.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_core::hq::Hq;
use keeper_runtime_api::Listener;

/// How long the store waits at start for the agents server to link the
/// target's domain (its replicas open, then discovery links them): past
/// it, the store opens on this device alone until the next start.
const LINK_WAIT: Duration = Duration::from_secs(10);

/// How often the wait asks the agents server again.
const LINK_POLL: Duration = Duration::from_millis(250);

/// The device's A2UI sync settings as stored now (`a2ui.sync_actions` is
/// read again at every decision through the link's policy, not here).
pub(crate) fn settings(data_dir: &Path) -> keeper_a2ui::SyncSettings {
    let target = keeper_core::registry::get_setting(data_dir, "a2ui.sync_target")
        .ok()
        .flatten();
    keeper_a2ui::SyncSettings::parse(target.as_deref(), None)
}

/// The link the store replicates through, or `None` for a store on this
/// device alone: no target set (or one that does not parse), no agents
/// server, the target's domain not linked within [`LINK_WAIT`], or linked
/// on another server than the target's. Each `None` with a target set is
/// logged with what to do about it.
pub(crate) async fn sync_link(
    data_dir: &Path,
    settings: &keeper_a2ui::SyncSettings,
    hq: Option<Arc<Hq>>,
) -> Option<keeper_a2ui::SyncLink> {
    let target = settings.target.as_ref()?;
    let Some(hq) = hq else {
        tracing::warn!(
            domain = %target.domain,
            "a2ui: a sync target is set but the agents server is not started; surfaces stay on this device until the next start"
        );
        return None;
    };
    let linked = tokio::time::timeout(LINK_WAIT, async {
        loop {
            if let Some(link) = hq.domain_link(&target.domain) {
                return link;
            }
            tokio::time::sleep(LINK_POLL).await;
        }
    })
    .await;
    let Ok(link) = linked else {
        tracing::warn!(
            domain = %target.domain,
            "a2ui: the sync target's domain was not linked in time; surfaces stay on this device until the next start"
        );
        return None;
    };
    let dir: PathBuf = data_dir.to_path_buf();
    let sync = settings.link(&link.server, link.source, move || policy_inputs(&dir));
    if sync.is_none() {
        tracing::warn!(
            domain = %target.domain,
            "a2ui: the sync target names another server than the one this device is paired with; surfaces stay on this device"
        );
    }
    sync
}

/// The settings a link's policy reads, as they stand now.
fn policy_inputs(data_dir: &Path) -> keeper_a2ui::PolicyInputs {
    let sync_actions = keeper_core::registry::get_setting(data_dir, "a2ui.sync_actions")
        .ok()
        .flatten();
    let domains = keeper_core::registry::get_setting(data_dir, "wire.domains")
        .ok()
        .flatten();
    let reach = keeper_runtime::parse_policy(Listener::App, domains.as_deref(), None, None)
        .domains
        .into_iter()
        .map(|reach| (reach.server, reach.domain))
        .collect();
    keeper_a2ui::PolicyInputs {
        sync_actions,
        reach,
    }
}
