//! The A2UI store's sync target on this device (E04 story 1, A2UI/AD-14):
//! the two device-local settings, `a2ui.sync_target` and
//! `a2ui.sync_actions`, read here and nowhere else, turned into the
//! `keeper_a2ui::SyncLink` the store's composition hands `keeper_a2ui::compose`.
//! A target is reached only through a domain this device holds a link to
//! on that very server (`keeper_a2ui::SyncSettings::link` decides); what may
//! travel — action rows, and an agent's surfaces when the target is on the
//! local socket's reach list (`wire.domains`) — is read again at every
//! decision. Desktop only.

#![allow(dead_code, reason = "the a2ui store's composition (E02 S1) calls it")]

use std::path::Path;

use keeper_core::hq::Hq;
use keeper_runtime_api::Listener;

/// The link the store replicates through, or `None` for a store on this
/// device alone: no target set, one that does not parse, or a domain this
/// device holds no link to on the target's server.
pub(crate) fn sync_link(data_dir: &Path, hq: &Hq) -> Option<keeper_a2ui::SyncLink> {
    let target = keeper_core::registry::get_setting(data_dir, "a2ui.sync_target")
        .ok()
        .flatten();
    let settings = keeper_a2ui::SyncSettings::parse(target.as_deref(), None);
    let link = hq.domain_link(&settings.target.as_ref()?.domain)?;
    let data_dir = data_dir.to_path_buf();
    settings.link(&link.server, link.source, move || policy_inputs(&data_dir))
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
