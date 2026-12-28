//! Which backend a data directory's store runs on (A2UI/AD-3, AD-14): the
//! composition root reads the device's `a2ui.sync_target`, finds its
//! domain's replica, and hands [`compose`] the [`SyncLink`]
//! [`SyncSettings::link`] makes of them, or none. What may travel
//! (`a2ui.sync_actions`, the wire's reach list) it reads again at every
//! decision through the link's policy. No operation's input names a
//! backend or a target: only this device's settings do.

use std::path::Path;
use std::sync::Arc;

use keeper_a2ui_api::OwnerProvider;
use keeper_ports::Source;
use serde::Deserialize;

use crate::clock::Clock;
use crate::error::A2uiError;
use crate::sqlite::LocalSqliteBackend;
use crate::store::{default_owner_provider, Store};
use crate::syncular::{PolicyFn, SyncPolicy, SyncularBackend};

/// The one `(server, domain)` a device replicates its surfaces into.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SyncTarget {
    pub server: String,
    pub domain: String,
}

/// What a link's policy reads again at every decision: the stored
/// `a2ui.sync_actions`, and the wire's reach list as `(server, domain)`
/// pairs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyInputs {
    pub sync_actions: Option<String>,
    pub reach: Vec<(String, String)>,
}

/// `a2ui.sync_actions`: only `"1"` turns it on.
fn actions_on(raw: Option<&str>) -> bool {
    raw.map(str::trim) == Some("1")
}

impl SyncTarget {
    /// The policy of a link to this target as `inputs` stand: action rows
    /// travel when `a2ui.sync_actions` is on; an agent's surfaces only
    /// when this very `(server, domain)` is on the reach list (the same
    /// domain name on another server is not).
    #[must_use]
    pub fn policy(&self, inputs: &PolicyInputs) -> SyncPolicy {
        SyncPolicy {
            sync_actions: actions_on(inputs.sync_actions.as_deref()),
            wire_reach: inputs
                .reach
                .iter()
                .any(|(server, domain)| *server == self.server && *domain == self.domain),
        }
    }
}

/// The device's two A2UI settings, parsed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncSettings {
    /// `a2ui.sync_target`: `{"server": …, "domain": …}`, both non-empty
    /// once trimmed (and kept trimmed); anything else (absent, empty,
    /// unparsable) is no target: local only.
    pub target: Option<SyncTarget>,
    /// `a2ui.sync_actions`: only `"1"` turns it on.
    pub sync_actions: bool,
}

impl SyncSettings {
    /// Parse the two stored strings.
    #[must_use]
    pub fn parse(target: Option<&str>, actions: Option<&str>) -> Self {
        let target = target
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| serde_json::from_str::<SyncTarget>(raw).ok())
            .map(|target| SyncTarget {
                server: target.server.trim().to_owned(),
                domain: target.domain.trim().to_owned(),
            })
            .filter(|target| !target.server.is_empty() && !target.domain.is_empty());
        Self {
            target,
            sync_actions: actions_on(actions),
        }
    }

    /// The link to the target through `source`, a domain link this device
    /// holds on `linked_server`; `read` answers the policy's inputs, and is
    /// called at every decision. `None` when no target is set or the link
    /// is on another server than the target's.
    #[must_use]
    pub fn link(
        &self,
        linked_server: &str,
        source: Source,
        read: impl Fn() -> PolicyInputs + Send + Sync + 'static,
    ) -> Option<SyncLink> {
        let target = self.target.clone()?;
        if linked_server != target.server {
            return None;
        }
        Some(SyncLink {
            source,
            policy: Arc::new(move || target.policy(&read())),
        })
    }
}

/// The target's replica and what the device lets travel there.
#[derive(Clone)]
pub struct SyncLink {
    /// The target domain's replica, and who this device is in it.
    pub source: Source,
    /// Whether action rows travel (`a2ui.sync_actions`) and whether an
    /// agent's surfaces do (the target on the wire's reach list,
    /// A2UI/AD-14), as the settings stand at each call.
    pub policy: PolicyFn,
}

impl std::fmt::Debug for SyncLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncLink")
            .field("database", &self.source.database)
            .finish_non_exhaustive()
    }
}

/// A data directory's store, and its replication when it has one. The
/// caller spawns [`SyncularBackend::run`] on `sync`.
#[derive(Debug)]
pub struct Composed {
    pub store: Arc<Store>,
    pub sync: Option<SyncularBackend>,
}

/// The store of `<data_dir>/a2ui/a2ui.db`: on the local backend alone, or,
/// with a `link`, on a [`SyncularBackend`] over it whose arrivals reach the
/// store.
///
/// # Errors
/// `INTERNAL`: the database, or the replica's subscription, failed.
pub fn compose(
    data_dir: &Path,
    clock: Arc<dyn Clock>,
    link: Option<SyncLink>,
) -> Result<Composed, A2uiError> {
    compose_with_owner(data_dir, clock, link, default_owner_provider())
}

/// [`compose`] with an authoritative [`OwnerProvider`] for per-account
/// isolation of unsent typed text.
///
/// # Errors
/// `INTERNAL`: the database, or the replica's subscription, failed.
pub fn compose_with_owner(
    data_dir: &Path,
    clock: Arc<dyn Clock>,
    link: Option<SyncLink>,
    owner: OwnerProvider,
) -> Result<Composed, A2uiError> {
    let Some(link) = link else {
        return Ok(Composed {
            store: Arc::new(Store::open_local_with_owner(data_dir, clock, owner)?),
            sync: None,
        });
    };
    let backend = SyncularBackend::open(
        LocalSqliteBackend::open(data_dir)?,
        link.source,
        link.policy,
        Arc::clone(&clock),
    )?;
    let store = Arc::new(Store::open_with_owner(
        Box::new(backend.clone()),
        clock,
        owner,
    )?);
    store.listen();
    Ok(Composed {
        store,
        sync: Some(backend),
    })
}

#[cfg(test)]
mod tests {
    use keeper_testkit::hub::Hub;

    use super::*;

    const SERVER: &str = "https://hq.example";

    fn settings() -> SyncSettings {
        SyncSettings::parse(
            Some(r#"{"server": "https://hq.example", "domain": "tgdrive"}"#),
            None,
        )
    }

    fn source() -> Source {
        Hub::new().source("tgdrive", "ana", "dev-a").0
    }

    fn pair(server: &str, domain: &str) -> (String, String) {
        (server.to_owned(), domain.to_owned())
    }

    /// E04-REQ-05: a link only to the target's own server, and none
    /// without a target.
    #[test]
    fn a_link_needs_a_target_on_its_server() {
        assert!(settings()
            .link("https://other.example", source(), PolicyInputs::default)
            .is_none());
        assert!(SyncSettings::default()
            .link(SERVER, source(), PolicyInputs::default)
            .is_none());
        assert!(settings()
            .link(SERVER, source(), PolicyInputs::default)
            .is_some());
    }

    /// E04-REQ-10: an agent's surfaces travel only when the exact
    /// `(server, domain)` is on the reach list; the policy follows the
    /// inputs at every call.
    #[test]
    fn the_wire_reaches_only_the_exact_pair() {
        let inputs = std::sync::Arc::new(std::sync::Mutex::new(PolicyInputs {
            sync_actions: Some("1".to_owned()),
            reach: vec![
                pair("https://other.example", "tgdrive"),
                pair(SERVER, "neuradrive"),
            ],
        }));
        let read = {
            let inputs = Arc::clone(&inputs);
            move || inputs.lock().map(|i| i.clone()).unwrap_or_default()
        };
        let link = settings().link(SERVER, source(), read).expect("a link");
        assert_eq!(
            (link.policy)(),
            SyncPolicy {
                sync_actions: true,
                wire_reach: false
            },
            "the same domain on another server, another domain on this one"
        );
        if let Ok(mut now) = inputs.lock() {
            now.reach.push(pair(SERVER, "tgdrive"));
            now.sync_actions = Some("0".to_owned());
        }
        assert_eq!(
            (link.policy)(),
            SyncPolicy {
                sync_actions: false,
                wire_reach: true
            }
        );
    }

    /// Review 2 (Neon), finding 11: a target's server and domain are read
    /// trimmed, so a stored value with surrounding spaces still links to its
    /// server and is matched against the reach list.
    #[test]
    fn a_target_is_read_trimmed() {
        let settings = SyncSettings::parse(
            Some(r#"{"server": " https://hq.example ", "domain": " tgdrive\n"}"#),
            None,
        );
        assert_eq!(
            settings.target,
            Some(SyncTarget {
                server: SERVER.to_owned(),
                domain: "tgdrive".to_owned(),
            })
        );
        let link = settings
            .link(SERVER, source(), || PolicyInputs {
                sync_actions: None,
                reach: vec![pair(SERVER, "tgdrive")],
            })
            .expect("a link");
        assert!((link.policy)().wire_reach);
    }

    /// E04-REQ-03: a target is a `(server, domain)` pair, both non-empty;
    /// anything else is no target (local only). Only `"1"` turns actions on.
    #[test]
    fn the_settings_parse_or_are_absent() {
        let target = Some(SyncTarget {
            server: "https://hq.example".to_owned(),
            domain: "tgdrive".to_owned(),
        });
        assert_eq!(
            SyncSettings::parse(
                Some(r#" {"server": "https://hq.example", "domain": "tgdrive"} "#),
                Some("1")
            ),
            SyncSettings {
                target,
                sync_actions: true
            }
        );
        for raw in [
            None,
            Some(""),
            Some("   "),
            Some("tgdrive"),
            Some("[]"),
            Some(r#"{"server": "https://hq.example"}"#),
            Some(r#"{"server": "", "domain": "tgdrive"}"#),
            Some(r#"{"server": "https://hq.example", "domain": " "}"#),
            Some(r#"[{"server": "https://hq.example", "domain": "tgdrive"}]"#),
        ] {
            assert_eq!(
                SyncSettings::parse(raw, None),
                SyncSettings::default(),
                "{raw:?}"
            );
        }
        for actions in [None, Some("0"), Some("true"), Some("on"), Some("")] {
            assert!(
                !SyncSettings::parse(None, actions).sync_actions,
                "{actions:?}"
            );
        }
    }
}
