//! The A2UI store's sync link (E04 story 1, A2UI/AD-3, AD-14; moved here by
//! story E05 S1): `a2ui.sync_target`, read from `wire/state.db`, turned into
//! the `keeper_a2ui::SyncLink` the store is composed over — through the
//! target's domain on the agents server this device holds a link to (its
//! `Hq`), waited for at most [`LINK_WAIT`]. Both hosts of the core call it:
//! the embedded app (`Listener::App`) and `keeperd` over its own `Hq`
//! (`Listener::Daemon`, E05-REQ-11). What may travel — action rows, and an
//! agent's surfaces when the target is on the listener's reach list — is
//! read again at every decision ([`policy_inputs`]).
//!
//! The backend is chosen once, when the store opens: a target set, cleared
//! or moved later takes effect at the next start.

use std::sync::Arc;
use std::time::Duration;

use keeper_hq_client::vm::HqPhase;
use keeper_hq_client::Hq;
use keeper_runtime_api::Listener;

use crate::state::StateStore;

/// How long the store waits at start for the agents server to link the
/// target's domain (its replicas open, then discovery links them): past
/// it, the store opens on this device alone until the next start.
pub const LINK_WAIT: Duration = Duration::from_secs(10);

/// How often the wait asks the agents server again.
const LINK_POLL: Duration = Duration::from_millis(250);

/// The session state the settings are read from (`wire/state.db`).
pub type State = Arc<StateStore>;

/// Why the target's domain cannot be linked at this start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unreachable {
    /// No agents server is set.
    NoServer,
    /// The agents server set is not the target's.
    OtherServer,
    /// The target's server is set but this device is not paired with it.
    NotPaired,
    /// The desktop keyring is closed, so this device's pairing cannot be read yet.
    KeyringClosed,
}

/// Whether waiting for the target's link can end in one, from the server
/// set (`stored`, as `agents.server_url` names it) and the agents server's status: no
/// server or another than the target's is known at once; not paired, once
/// the agents server has read the setting (its status names `stored`).
/// Only the target's server, paired (or not read yet), is waited for
/// (Review 3 (Neon), finding 8); also one that did not know this device the
/// last time, for its next answer may.
pub(crate) fn reachable(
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
    if status_server == Some(stored) {
        match phase {
            HqPhase::Paired | HqPhase::Removed => {}
            HqPhase::KeyringClosed => return Err(Unreachable::KeyringClosed),
            HqPhase::NoServer | HqPhase::Refused | HqPhase::NotPaired => {
                return Err(Unreachable::NotPaired);
            }
        }
    }
    Ok(())
}

/// The link the store replicates through, or `None` for a store on this
/// device alone: no target set (or one that does not parse), no agents
/// server, the device set to another server than the target's or not
/// paired with it (known without waiting), or the target's domain not
/// linked within [`LINK_WAIT`]. Each `None` with a target set is logged
/// with what to do about it.
pub async fn sync_link(
    state: Option<State>,
    settings: &keeper_a2ui::SyncSettings,
    stored: Option<&str>,
    hq: Option<Arc<Hq>>,
    listener: Listener,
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
                Unreachable::KeyringClosed => "a2ui: the desktop keyring is closed, so the sync target's domain cannot open yet; surfaces stay on this device until the next start",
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
    let state = state?;
    let sync = settings.link(&link.server, link.source, move || {
        policy_inputs(&state, listener)
    });
    if sync.is_none() {
        tracing::warn!(
            domain = %target.domain,
            "a2ui: the sync target names another server than the one this device is paired with; surfaces stay on this device"
        );
    }
    sync
}

/// The settings a link's policy reads, as they stand now, with the reach
/// list `listener` serves.
pub fn policy_inputs(state: &State, listener: Listener) -> keeper_a2ui::PolicyInputs {
    let sync_actions = state.a2ui_sync().1;
    let reach = state
        .policy_for(listener)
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
        assert_eq!(
            reachable(TARGET, Some(TARGET), Some(TARGET), HqPhase::NotPaired),
            Err(Unreachable::NotPaired)
        );
        assert_eq!(
            reachable(TARGET, Some(TARGET), Some(TARGET), HqPhase::KeyringClosed),
            Err(Unreachable::KeyringClosed)
        );
        assert_eq!(
            reachable(TARGET, Some(TARGET), Some(TARGET), HqPhase::Removed),
            Ok(()),
            "its next answer may know this device again"
        );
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
        let settings = keeper_a2ui::SyncSettings::parse(
            Some(r#"{"server": "https://hq.example", "domain": "tgdrive"}"#),
            None,
        );
        assert!(settings.target.is_some(), "a target is set");
        let linked = tokio::time::timeout(
            Duration::from_secs(1),
            sync_link(None, &settings, Some(TARGET), None, Listener::Daemon),
        )
        .await
        .expect("answered without waiting for a link");
        assert!(linked.is_none());
    }
}
