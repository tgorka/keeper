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
//! opens). macOS and Linux, beside the store: only the process holding the
//! data directory's lock opens `a2ui.db` (story 123.3, E02.2).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_core::hq::vm::HqPhase;
use keeper_core::hq::Hq;
use keeper_ports::server::ServerUrl;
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

/// Why the target's domain cannot be linked at this start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unreachable {
    /// No agents server is set.
    NoServer,
    /// The agents server set is not the target's.
    OtherServer,
    /// The target's server is set but this device is not paired with it.
    NotPaired,
}

/// Whether waiting for the target's link can end in one, from the server
/// set (`stored`, [`stored_server`]) and the agents server's status: no
/// server or another than the target's is known at once; not paired, once
/// the agents server has read the setting (its status names `stored`).
/// Only the target's server, paired (or not read yet), is waited for
/// (Review 3 (Neon), finding 8).
fn reachable(
    target_server: &str,
    stored: Option<&str>,
    status_server: Option<&str>,
    phase: HqPhase,
) -> Result<(), Unreachable> {
    let Some(stored) = stored else {
        return Err(Unreachable::NoServer);
    };
    if stored != target_server {
        return Err(Unreachable::OtherServer);
    }
    if status_server == Some(stored) && phase != HqPhase::Paired {
        return Err(Unreachable::NotPaired);
    }
    Ok(())
}

/// The link the store replicates through, or `None` for a store on this
/// device alone: no target set (or one that does not parse), no agents
/// server, the device set to another server than the target's or not
/// paired with it (known without waiting), or the target's domain not
/// linked within [`LINK_WAIT`]. Each `None` with a target set is logged
/// with what to do about it.
pub(crate) async fn sync_link(
    data_dir: &Path,
    settings: &keeper_a2ui::SyncSettings,
    stored: Option<&str>,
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
    let status = hq.status();
    let linked = tokio::time::timeout(LINK_WAIT, async {
        loop {
            if let Some(link) = hq.domain_link(&target.domain) {
                return Ok(link);
            }
            let verdict = {
                let now = status.borrow();
                reachable(&target.server, stored, now.server.as_deref(), now.phase)
            };
            verdict?;
            tokio::time::sleep(LINK_POLL).await;
        }
    })
    .await;
    let link = match linked {
        Ok(Ok(link)) => link,
        Ok(Err(why)) => {
            let sentence = match why {
                Unreachable::NoServer => "a2ui: a sync target is set but no agents server is; surfaces stay on this device until the next start",
                Unreachable::OtherServer => "a2ui: the sync target names another server than the one this device is set to; surfaces stay on this device",
                Unreachable::NotPaired => "a2ui: this device is not paired with the sync target's server; surfaces stay on this device until the next start",
            };
            tracing::warn!(domain = %target.domain, "{sentence}");
            return None;
        }
        Err(_) => {
            tracing::warn!(
                domain = %target.domain,
                "a2ui: the sync target's domain was not linked in time; surfaces stay on this device until the next start"
            );
            return None;
        }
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
    let reach = keeper_runtime::parse_policy(Listener::App, domains.as_deref(), None, None, None)
        .domains
        .into_iter()
        .map(|reach| (reach.server, reach.domain))
        .collect();
    keeper_a2ui::PolicyInputs {
        sync_actions,
        reach,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: &str = "https://hq.example";

    /// Review 3 (Neon), finding 8: no server, another server, or the
    /// target's server unpaired is known without waiting; only the target's
    /// server, paired or not read yet by the agents server, is waited for.
    #[test]
    fn an_unreachable_target_is_known_without_waiting() {
        let other = "https://other.example";
        assert_eq!(
            reachable(TARGET, None, None, HqPhase::NoServer),
            Err(Unreachable::NoServer)
        );
        assert_eq!(
            reachable(TARGET, Some(other), Some(other), HqPhase::Paired),
            Err(Unreachable::OtherServer)
        );
        for phase in [HqPhase::NotPaired, HqPhase::Removed] {
            assert_eq!(
                reachable(TARGET, Some(TARGET), Some(TARGET), phase),
                Err(Unreachable::NotPaired),
                "{phase:?}"
            );
        }
        assert_eq!(
            reachable(TARGET, Some(TARGET), None, HqPhase::NoServer),
            Ok(()),
            "the agents server has not read the setting yet"
        );
        assert_eq!(
            reachable(TARGET, Some(TARGET), Some(TARGET), HqPhase::Paired),
            Ok(())
        );
    }

    /// E02-REQ-34: a target set with no agents server started links nothing,
    /// at once, so the store opens on this device alone (macOS and Linux).
    #[tokio::test]
    async fn a_target_without_an_agents_server_stays_local() {
        let dir = tempfile::tempdir().expect("dir");
        let settings = keeper_a2ui::SyncSettings::parse(
            Some(r#"{"server": "https://hq.example", "domain": "tgdrive"}"#),
            None,
        );
        assert!(settings.target.is_some(), "a target is set");
        let linked = tokio::time::timeout(
            Duration::from_secs(1),
            sync_link(dir.path(), &settings, Some(TARGET), None),
        )
        .await
        .expect("answered without waiting for a link");
        assert!(linked.is_none());
    }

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
