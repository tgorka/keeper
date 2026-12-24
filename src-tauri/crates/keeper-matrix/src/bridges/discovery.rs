//! Zero-config, per-Account bridge discovery (Story 6.2, FR-25, AD-16).
//!
//! Replaces Story 6.1's static per-account catalog projection with a real,
//! best-effort discovery pass that merges **three sources** into a per-Network
//! setup/login status, keyed Network × Account:
//!
//! - **(a) `thirdparty/protocols`** — `GET
//!   /_matrix/client/v3/thirdparty/protocols`. Its keys are protocol ids that map
//!   directly to catalog `networkId`s. A homeserver that does not implement it
//!   (404 / `M_UNRECOGNIZED`) is *normal*: the source degrades to empty, never an
//!   error.
//! - **(b) known-bot MXID probe** — a `get_profile` existence check of the
//!   `known-bots.json` localparts and their self-hosted `sh-` twins
//!   (`@{localpart}:{server_name}`), each one (c) has not already found.
//! - **(c) room scan** — `client.joined_rooms()`: an `m.bridge` `protocol.id`
//!   portal room marks a Network **logged in**; a bot management DM (a direct room
//!   whose target is a known bot) marks it as having a bot DM.
//!
//! The **merge is a pure function** ([`merge_discovery`]) over per-Network
//! evidence with a fixed precedence (portal > bot-DM > protocol/mxid > absent), so
//! the whole I/O matrix is unit-tested without a homeserver. All Matrix I/O lives
//! in the impure shell ([`discover`]); a single source failing is logged via
//! `tracing` and skipped — never a panic, never an abort of the whole discovery.
//!
//! Discovered Networks are **catalog-gated**: only Networks present in the 6.1
//! [`catalog`](crate::bridges::catalog) surface as [`DiscoveredBridgeVm`]s; a
//! discovered protocol with no catalog entry is logged and dropped (keeper has no
//! vetted risk data for it). Every published id is first resolved through
//! [`data::canonical_network_id`], so a self-hosted bridge's own id (`slackgo`,
//! `discordgo`) counts as its network.
//!
//! Evidence is kept per bridge **instance** `(network_id, bot localpart)` (E01-REQ-22):
//! a hosted bridge (`discordbot`) and a self-hosted one (`sh-discordbot`) of one
//! network are two instances and two discovered entries. No bot MXID, token, or
//! session material crosses back to the caller — only non-secret network ids, bot
//! localparts and statuses.

use std::collections::{BTreeMap, BTreeSet};

use matrix_sdk::ruma::api::client::profile::get_profile;
use matrix_sdk::ruma::api::client::thirdparty::get_protocols;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::{OwnedUserId, ServerName, UserId};
use matrix_sdk::Client;

use crate::bridge::room_bridge_info;
use crate::bridges::data::{self, KnownBotEntry, SELF_HOSTED_BOT_PREFIX};
use keeper_core::error::BridgeError;
use keeper_core::vm::{BridgeDiscoveryVm, BridgeNetworkVm, BridgeStatus, DiscoveredBridgeVm};

/// One bridge instance: its catalogue `network_id` and its bot localpart. The bot is
/// empty when the network has no known bot to attribute it to.
pub type Instance = (String, String);

/// Per-instance evidence gathered by the three sources, fed to the pure
/// [`merge_discovery`]. Keyed by [`Instance`] in the shell.
///
/// `Default` is all-`false` (no evidence → the Network is not discovered).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NetworkEvidence {
    /// Source (a): the Network id appeared in `thirdparty/protocols`.
    pub in_protocols: bool,
    /// Source (b): a known-bot MXID for the Network resolved via `get_profile`.
    pub mxid_resolves: bool,
    /// Source (c): a bot management DM with a known bot exists (no portal).
    pub has_bot_dm: bool,
    /// Source (c): an `m.bridge` portal room for the Network exists.
    pub has_portal: bool,
}

/// The **pure** source-merge: map one Network's gathered [`NetworkEvidence`] to a
/// [`BridgeStatus`], or `None` when the Network is not discovered at all.
///
/// Precedence (honest, evidence-based):
/// 1. a portal room → **logged in** (the Network is bridged and connected);
/// 2. else a bot DM with a known bot → **not logged in** (bridge present, not yet
///    logged into the Network);
/// 3. else present only via `thirdparty/protocols` or a resolving known-bot MXID
///    → **configured**;
/// 4. else absent → `None` (no card).
///
/// This is the sole status-derivation logic; the shell only gathers evidence.
pub fn merge_discovery(evidence: NetworkEvidence) -> Option<BridgeStatus> {
    if evidence.has_portal {
        Some(BridgeStatus::LoggedIn)
    } else if evidence.has_bot_dm {
        Some(BridgeStatus::NotLoggedIn)
    } else if evidence.in_protocols || evidence.mxid_resolves {
        Some(BridgeStatus::Configured)
    } else {
        None
    }
}

/// Run the per-Account discovery pass against a live `Client` (the impure shell).
///
/// Gathers the three sources, catalog-gates the union, merges each Network's
/// evidence via [`merge_discovery`], and returns a [`BridgeDiscoveryVm`] whose
/// `homeserver` is the account's server name. A *total* transport failure
/// (no resolvable user id / server name to probe against) surfaces as
/// [`BridgeError::Discovery`] (retriable); individual source failures degrade.
pub async fn discover(client: &Client) -> Result<BridgeDiscoveryVm, BridgeError> {
    // The account's own user id yields the server name every bot MXID and the
    // empty-state copy is built from. Absent it, discovery cannot proceed at all.
    let own_user = client.user_id().ok_or_else(|| {
        BridgeError::Discovery("account has no resolved user id (not logged in?)".to_owned())
    })?;
    let server_name = own_user.server_name().to_owned();

    let catalog = crate::bridges::catalog()?;
    let catalog_ids: BTreeSet<&str> = catalog.iter().map(|n| n.network_id.as_str()).collect();
    let known_bots = data::known_bots()?;

    // Source (a): protocols. A missing endpoint (404 / M_UNRECOGNIZED) is normal —
    // degrade to an empty set rather than failing discovery. A genuine transport
    // failure (homeserver unreachable) instead surfaces as a retriable error rather
    // than being silently indistinguishable from "no bridges".
    let protocol_ids = fetch_protocol_ids(client, &catalog_ids).await?;

    // Source (c): scan joined rooms once for portals and bot DMs.
    let scan = scan_rooms(client, &catalog_ids, &server_name).await;

    // Source (b): probe the known bots the scan did not find. A network that (a) or
    // (c) already found is probed too: its other bridge may be registered while
    // nobody has written to it yet.
    let mut answering = BTreeSet::new();
    for (network, bot) in unfound_bots(&known_bots.bots, &catalog_ids, &scan) {
        if probe_bot(client, &bot, server_name.as_str()).await {
            answering.insert((network, bot));
        }
    }

    let evidence = assemble_evidence(&protocol_ids, &scan, &answering);

    // Merge each Network's evidence to a status (catalog order for a stable list).
    let networks = merge_catalog(&catalog, &evidence);

    Ok(BridgeDiscoveryVm {
        homeserver: server_name.to_string(),
        networks,
    })
}

/// Merge gathered evidence into the catalog-ordered discovered set: one entry per
/// instance that merges to a status, networks in catalog order and, within a
/// network, its default (hosted) bot first, then the others by localpart. Only
/// Networks that exist in the catalog surface.
fn merge_catalog(
    catalog: &[BridgeNetworkVm],
    evidence: &BTreeMap<Instance, NetworkEvidence>,
) -> Vec<DiscoveredBridgeVm> {
    let mut networks = Vec::new();
    for network in catalog {
        let default = data::default_bot(&network.network_id).unwrap_or("");
        let mut instances: Vec<(&str, NetworkEvidence)> = evidence
            .iter()
            .filter(|((id, _), _)| *id == network.network_id)
            .map(|((_, bot), ev)| (bot.as_str(), *ev))
            .collect();
        instances.sort_by_key(|(bot, _)| (*bot != default, *bot));
        for (bot, ev) in instances {
            if let Some(status) = merge_discovery(ev) {
                networks.push(DiscoveredBridgeVm {
                    network_id: network.network_id.clone(),
                    bot: bot.to_owned(),
                    status,
                });
            }
        }
    }
    networks
}

/// The instances source (b) probes (pure): the hosted and the self-hosted (`sh-`) bot
/// of every catalog Network with a known bot, but for those the room scan found.
fn unfound_bots(
    known: &[KnownBotEntry],
    catalog_ids: &BTreeSet<&str>,
    scan: &RoomScan,
) -> Vec<Instance> {
    known
        .iter()
        .filter(|entry| catalog_ids.contains(entry.network_id.as_str()))
        .flat_map(|entry| {
            entry.localparts.iter().flat_map(|localpart| {
                [
                    localpart.clone(),
                    format!("{SELF_HOSTED_BOT_PREFIX}{localpart}"),
                ]
                .map(|bot| (entry.network_id.clone(), bot))
            })
        })
        .filter(|instance| !scan.portals.contains(instance) && !scan.bot_dms.contains(instance))
        .collect()
}

/// Assemble per-instance evidence from the three sources (pure); `answering` are the
/// probed bots that resolved. The protocols endpoint names no bot, so it counts for
/// the network's default instance — but only when no bot of that network was found: a
/// self-hosted-only bridge whose homeserver lists `discordgo` must not gain a phantom
/// hosted card.
fn assemble_evidence(
    protocol_ids: &BTreeSet<String>,
    scan: &RoomScan,
    answering: &BTreeSet<Instance>,
) -> BTreeMap<Instance, NetworkEvidence> {
    let mut evidence: BTreeMap<Instance, NetworkEvidence> = BTreeMap::new();
    for instance in &scan.portals {
        evidence.entry(instance.clone()).or_default().has_portal = true;
    }
    for instance in &scan.bot_dms {
        evidence.entry(instance.clone()).or_default().has_bot_dm = true;
    }
    for instance in answering {
        evidence.entry(instance.clone()).or_default().mxid_resolves = true;
    }
    for id in protocol_ids {
        if evidence.keys().any(|(network, _)| network == id) {
            continue;
        }
        evidence
            .entry(default_instance(id))
            .or_default()
            .in_protocols = true;
    }
    evidence
}

/// The catalogue network a published `protocol.id` stands for, when it is a catalog
/// Network: an alias resolves to its network, an unknown or uncatalogued id to
/// `None` (pure).
fn protocol_network<'a>(protocol_id: &str, catalog_ids: &BTreeSet<&'a str>) -> Option<&'a str> {
    let network = data::canonical_network_id(protocol_id)?;
    catalog_ids.get(network).copied()
}

/// The instance of `network_id` that has its default (hosted) bot.
fn default_instance(network_id: &str) -> Instance {
    let bot = data::default_bot(network_id).unwrap_or("");
    (network_id.to_owned(), bot.to_owned())
}

/// The instance a portal room belongs to (pure): its `protocol.id` resolved to a
/// catalog Network, and its `bridgebot` when that bot is on the account's own server
/// and recognised for that network — else the network's default bot (a portal that
/// names no bot, or one keeper does not recognise, still counts for its network).
/// `None` when the protocol id is unknown or uncatalogued.
fn portal_instance(
    protocol_id: &str,
    bridgebot: Option<&UserId>,
    catalog_ids: &BTreeSet<&str>,
    own_server: &ServerName,
) -> Option<Instance> {
    let network = protocol_network(protocol_id, catalog_ids)?;
    let recognised = bridgebot
        .filter(|bot| bot.server_name() == own_server)
        .map(UserId::localpart)
        .filter(|localpart| data::bot_network(localpart).is_some_and(|(n, _)| n == network));
    match recognised {
        Some(bot) => Some((network.to_owned(), bot.to_owned())),
        None => Some(default_instance(network)),
    }
}

/// Whether a `thirdparty/protocols` error is the expected "endpoint not
/// implemented" case — degrade to sources (b)+(c) — rather than a real failure
/// that must surface as a retriable discovery error. Only the spec's named kinds
/// (`M_NOT_FOUND` / `M_UNRECOGNIZED`) degrade; a transport failure (no client-API
/// error kind → connection/DNS/TLS) or any other server errcode fails discovery
/// loudly so "couldn't check" is never rendered as the honest "no bridges found".
fn protocols_error_degrades(kind: Option<&ErrorKind>) -> bool {
    matches!(
        kind,
        Some(ErrorKind::NotFound) | Some(ErrorKind::Unrecognized)
    )
}

/// Source (a): fetch the homeserver's `thirdparty/protocols` and keep the catalog
/// Networks its keys stand for (an alias such as `slackgo` counts as `slack`). A
/// missing endpoint (404 / `M_UNRECOGNIZED`) yields an empty set (logged) — degrade
/// to sources (b)+(c). A genuine transport failure or
/// other errcode returns [`BridgeError::Discovery`] (retriable). Uncatalogued
/// protocol ids are logged and dropped.
async fn fetch_protocol_ids(
    client: &Client,
    catalog_ids: &BTreeSet<&str>,
) -> Result<BTreeSet<String>, BridgeError> {
    let mut out = BTreeSet::new();
    match client.send(get_protocols::v3::Request::new()).await {
        Ok(resp) => {
            for protocol_id in resp.protocols.into_keys() {
                if let Some(network) = protocol_network(&protocol_id, catalog_ids) {
                    out.insert(network.to_owned());
                } else {
                    tracing::debug!(
                        protocol = %protocol_id,
                        "discovery: thirdparty/protocols listed an uncatalogued network; ignoring"
                    );
                }
            }
        }
        Err(e) => {
            if protocols_error_degrades(e.client_api_error_kind()) {
                // The common, expected case: the homeserver doesn't implement the
                // endpoint. Degrade to the bot probe + room scan.
                tracing::debug!(
                    error = %e,
                    "discovery: thirdparty/protocols not implemented; degrading to bot probe + room scan"
                );
            } else {
                // Transport failure or an unexpected errcode: the homeserver couldn't
                // be reached/queried, so we cannot honestly claim "no bridges".
                tracing::warn!(error = %e, "discovery: thirdparty/protocols request failed");
                return Err(BridgeError::Discovery(
                    "could not reach the homeserver to discover bridges".to_owned(),
                ));
            }
        }
    }
    Ok(out)
}

/// The instances found by the joined-room scan (source c).
#[derive(Debug, Default)]
struct RoomScan {
    /// Instances with an `m.bridge` portal room.
    portals: BTreeSet<Instance>,
    /// Instances with a bot management DM (known bot direct target).
    bot_dms: BTreeSet<Instance>,
}

/// Source (c): scan the account's joined rooms once. A room carrying `m.bridge`
/// with a known `protocol.id` is a portal for that Network's instance
/// ([`portal_instance`]); a direct room whose target is a known bot, hosted or
/// self-hosted, on this server is that instance's bot management DM.
async fn scan_rooms(
    client: &Client,
    catalog_ids: &BTreeSet<&str>,
    own_server: &ServerName,
) -> RoomScan {
    let mut scan = RoomScan::default();
    for room in client.joined_rooms() {
        // Portal: an m.bridge state event with a known protocol.id.
        if let Some((protocol_id, bridgebot)) = room_bridge_info(&room).await {
            if let Some(instance) =
                portal_instance(&protocol_id, bridgebot.as_deref(), catalog_ids, own_server)
            {
                scan.portals.insert(instance);
            } else {
                tracing::debug!(
                    protocol = %protocol_id,
                    "discovery: portal room bridges an uncatalogued network; ignoring"
                );
            }
        }

        // Bot management DM: a direct room whose target is a known bot on this
        // account's server. `is_direct` reads the store; a store error is logged
        // and the room skipped (best-effort).
        match room.is_direct().await {
            Ok(true) => {
                for target in room.direct_targets() {
                    if let Some(user_id) = target.as_user_id() {
                        if let Some(instance) = bot_network_for(user_id, catalog_ids, own_server) {
                            scan.bot_dms.insert(instance);
                        }
                    }
                }
            }
            Ok(false) => {}
            Err(e) => {
                tracing::debug!(error = %e, "discovery: could not read room directness; skipping");
            }
        }
    }
    scan
}

/// Resolve a DM target `user_id` to its instance iff its localpart is a known bot,
/// hosted or self-hosted ([`data::bot_network`]), of a catalog Network AND it lives on
/// the account's own server (a bot on a foreign server is not this account's
/// management DM). `own_server` is resolved once by the caller from the account's
/// user id, so this stays a pure lookup.
fn bot_network_for(
    user_id: &UserId,
    catalog_ids: &BTreeSet<&str>,
    own_server: &ServerName,
) -> Option<Instance> {
    if user_id.server_name() != own_server {
        return None;
    }
    let localpart = user_id.localpart();
    let (network, _self_hosted) = data::bot_network(localpart)?;
    if !catalog_ids.contains(network) {
        return None;
    }
    Some((network.to_owned(), localpart.to_owned()))
}

/// Source (b): probe one bot localpart via `get_profile`. `Ok` → present; `Err`
/// with `M_NOT_FOUND` → absent (not an error); any other / unknown error kind →
/// absent, logged (best-effort). A malformed MXID is absent too.
async fn probe_bot(client: &Client, localpart: &str, server_name: &str) -> bool {
    let mxid = format!("@{localpart}:{server_name}");
    let user_id = match OwnedUserId::try_from(mxid.as_str()) {
        Ok(user_id) => user_id,
        Err(e) => {
            tracing::debug!(error = %e, "discovery: skipping malformed bot mxid");
            return false;
        }
    };
    match client.send(get_profile::v3::Request::new(user_id)).await {
        Ok(_) => true,
        Err(e) => {
            if !matches!(e.client_api_error_kind(), Some(ErrorKind::NotFound)) {
                tracing::debug!(
                    error = %e,
                    "discovery: bot mxid probe inconclusive; skipping this localpart"
                );
            }
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{server_name, user_id};

    use super::*;

    /// The full I/O matrix, exercised on the pure merge — no homeserver needed.
    #[test]
    fn portal_beats_everything_logged_in() {
        let ev = NetworkEvidence {
            in_protocols: true,
            mxid_resolves: true,
            has_bot_dm: true,
            has_portal: true,
        };
        assert_eq!(merge_discovery(ev), Some(BridgeStatus::LoggedIn));
    }

    #[test]
    fn bot_dm_no_portal_is_not_logged_in() {
        let ev = NetworkEvidence {
            has_bot_dm: true,
            // even with protocol/mxid evidence, a bot DM (no portal) is not-logged-in
            in_protocols: true,
            mxid_resolves: true,
            has_portal: false,
        };
        assert_eq!(merge_discovery(ev), Some(BridgeStatus::NotLoggedIn));
    }

    #[test]
    fn protocol_only_is_configured() {
        let ev = NetworkEvidence {
            in_protocols: true,
            ..NetworkEvidence::default()
        };
        assert_eq!(merge_discovery(ev), Some(BridgeStatus::Configured));
    }

    #[test]
    fn resolving_mxid_only_is_configured() {
        let ev = NetworkEvidence {
            mxid_resolves: true,
            ..NetworkEvidence::default()
        };
        assert_eq!(merge_discovery(ev), Some(BridgeStatus::Configured));
    }

    #[test]
    fn no_evidence_is_absent() {
        assert_eq!(merge_discovery(NetworkEvidence::default()), None);
    }

    #[test]
    fn precedence_portal_over_bot_dm() {
        let ev = NetworkEvidence {
            has_bot_dm: true,
            has_portal: true,
            ..NetworkEvidence::default()
        };
        // Portal wins even though a bot DM also exists.
        assert_eq!(merge_discovery(ev), Some(BridgeStatus::LoggedIn));
    }

    #[test]
    fn precedence_bot_dm_over_protocol_and_mxid() {
        let ev = NetworkEvidence {
            has_bot_dm: true,
            in_protocols: true,
            mxid_resolves: true,
            has_portal: false,
        };
        assert_eq!(merge_discovery(ev), Some(BridgeStatus::NotLoggedIn));
    }

    fn instance(network: &str, bot: &str) -> Instance {
        (network.to_owned(), bot.to_owned())
    }

    #[test]
    fn merge_catalog_gates_and_orders_and_drops_uncatalogued() {
        // A tiny catalog stand-in in a fixed order.
        let catalog = vec![
            sample_network("matrix"),
            sample_network("whatsapp"),
            sample_network("signal"),
        ];
        let mut evidence: BTreeMap<Instance, NetworkEvidence> = BTreeMap::new();
        // whatsapp: portal → logged in.
        evidence.insert(
            instance("whatsapp", "whatsappbot"),
            NetworkEvidence {
                has_portal: true,
                ..NetworkEvidence::default()
            },
        );
        // signal: protocol only → configured.
        evidence.insert(
            instance("signal", "signalbot"),
            NetworkEvidence {
                in_protocols: true,
                ..NetworkEvidence::default()
            },
        );
        // An uncatalogued network with evidence must NOT surface.
        evidence.insert(
            instance("bogusnet", ""),
            NetworkEvidence {
                in_protocols: true,
                ..NetworkEvidence::default()
            },
        );

        let discovered = merge_catalog(&catalog, &evidence);
        // matrix has no evidence → dropped; only whatsapp + signal, in catalog order.
        assert_eq!(discovered.len(), 2);
        assert_eq!(discovered[0].network_id, "whatsapp");
        assert_eq!(discovered[0].bot, "whatsappbot");
        assert_eq!(discovered[0].status, BridgeStatus::LoggedIn);
        assert_eq!(discovered[1].network_id, "signal");
        assert_eq!(discovered[1].status, BridgeStatus::Configured);
    }

    #[test]
    fn merge_catalog_emits_one_card_per_discord_bridge_default_first() {
        let catalog = vec![sample_network("discord"), sample_network("slack")];
        let mut evidence: BTreeMap<Instance, NetworkEvidence> = BTreeMap::new();
        evidence.insert(
            instance("discord", "sh-discordbot"),
            NetworkEvidence {
                has_bot_dm: true,
                ..NetworkEvidence::default()
            },
        );
        evidence.insert(
            instance("discord", "discordbot"),
            NetworkEvidence {
                has_portal: true,
                ..NetworkEvidence::default()
            },
        );
        let discovered = merge_catalog(&catalog, &evidence);
        let got: Vec<(&str, &str, BridgeStatus)> = discovered
            .iter()
            .map(|d| (d.network_id.as_str(), d.bot.as_str(), d.status))
            .collect();
        assert_eq!(
            got,
            vec![
                ("discord", "discordbot", BridgeStatus::LoggedIn),
                ("discord", "sh-discordbot", BridgeStatus::NotLoggedIn),
            ]
        );
    }

    #[test]
    fn protocols_evidence_never_adds_a_phantom_hosted_card() {
        let protocols: BTreeSet<String> = ["discord".to_owned(), "slack".to_owned()].into();
        // Discord: only a self-hosted bridge, by portal. Slack: nothing in the rooms.
        let scan = RoomScan {
            portals: [instance("discord", "sh-discordbot")].into(),
            bot_dms: BTreeSet::new(),
        };
        let evidence = assemble_evidence(&protocols, &scan, &BTreeSet::new());
        let catalog = vec![sample_network("discord"), sample_network("slack")];
        let got: Vec<(String, String, BridgeStatus)> = merge_catalog(&catalog, &evidence)
            .into_iter()
            .map(|d| (d.network_id, d.bot, d.status))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "discord".to_owned(),
                    "sh-discordbot".to_owned(),
                    BridgeStatus::LoggedIn
                ),
                (
                    "slack".to_owned(),
                    "slackbot".to_owned(),
                    BridgeStatus::Configured
                ),
            ]
        );

        // The same with the self-hosted bridge seen only by its bot DM.
        let scan = RoomScan {
            portals: BTreeSet::new(),
            bot_dms: [instance("discord", "sh-discordbot")].into(),
        };
        let evidence = assemble_evidence(&protocols, &scan, &BTreeSet::new());
        assert!(!evidence.contains_key(&instance("discord", "discordbot")));
        assert_eq!(evidence.len(), 2);
    }

    /// [`discover`] against a loopback homeserver: `thirdparty/protocols` lists
    /// `protocols`, one sync brings a portal of each `(protocol.id, bot)` in
    /// `portals`, and only the bots in `registered` have a profile. The cards, as
    /// `network bot status`.
    async fn discovered(
        protocols: &[&str],
        portals: &[(&str, &str)],
        registered: &'static [&'static str],
    ) -> Vec<String> {
        use crate::testing::{serve, Reply};
        use serde_json::{json, Value};

        let me = "@ana:example.org";
        let listed: serde_json::Map<String, Value> = protocols
            .iter()
            .map(|id| {
                let protocol = json!({
                    "user_fields": [], "location_fields": [], "icon": "",
                    "field_types": {}, "instances": [],
                });
                ((*id).to_owned(), protocol)
            })
            .collect();
        let listed = Value::Object(listed).to_string();
        let rooms: serde_json::Map<String, Value> = portals
            .iter()
            .enumerate()
            .map(|(n, (protocol, bot))| {
                let bot = format!("@{bot}:example.org");
                let state = |kind: &str, key: &str, content: Value| {
                    json!({
                        "type": kind, "state_key": key, "sender": bot, "content": content,
                        "event_id": format!("${kind}{n}:example.org"), "origin_server_ts": 1_000,
                    })
                };
                let bridge = json!({ "bridgebot": bot, "protocol": { "id": protocol } });
                let room = json!({ "state": { "events": [
                    state("m.room.create", "", json!({ "creator": bot, "room_version": "11" })),
                    state("m.room.member", me, json!({ "membership": "join" })),
                    state("m.bridge", "portal", bridge),
                ] } });
                (format!("!portal{n}:example.org"), room)
            })
            .collect();
        let sync = json!({ "next_batch": "s1", "rooms": { "join": rooms } }).to_string();
        let fake = serve(move |seen| {
            let path = seen.path.replace("%40", "@").replace("%3A", ":");
            if let Some((_, user)) = path.split_once("/profile/@") {
                let localpart = user.trim_end_matches(":example.org");
                return if registered.contains(&localpart) {
                    Reply::json(200, r#"{"displayname":"bridge bot"}"#)
                } else {
                    Reply::json(404, r#"{"errcode":"M_NOT_FOUND","error":"no"}"#)
                };
            }
            let known = [
                ("/sync", sync.as_str()),
                ("/thirdparty/protocols", listed.as_str()),
                ("/versions", r#"{"versions":["v1.1","v1.11"]}"#),
                ("/keys/upload", r#"{"one_time_key_counts":{}}"#),
                ("/keys/query", r#"{"device_keys":{}}"#),
            ];
            match known.iter().find(|(end, _)| path.ends_with(end)) {
                Some((_, body)) => Reply::json(200, body),
                None => Reply::json(404, r#"{"errcode":"M_NOT_FOUND","error":"no"}"#),
            }
        });
        let client = Client::builder()
            .homeserver_url(&fake.base)
            .build()
            .await
            .expect("client");
        let session: matrix_sdk::authentication::matrix::MatrixSession = serde_json::from_value(
            json!({ "user_id": me, "device_id": "MAC", "access_token": "t" }),
        )
        .expect("session");
        client.restore_session(session).await.expect("restore");
        client
            .sync_once(matrix_sdk::config::SyncSettings::default())
            .await
            .expect("sync");
        discover(&client)
            .await
            .expect("discover")
            .networks
            .iter()
            .map(|d| format!("{} {} {:?}", d.network_id, d.bot, d.status))
            .collect()
    }

    /// A second Discord bridge shows as soon as its bot is registered, before anyone
    /// wrote to it: a hosted portal does not hide it, nor a self-hosted one a hosted
    /// bridge.
    #[tokio::test]
    async fn a_newly_registered_second_bridge_shows_beside_a_bridged_one() {
        const BOTH: &[&str] = &["discordbot", "sh-discordbot"];
        assert_eq!(
            discovered(&["discord"], &[("discord", "discordbot")], BOTH).await,
            [
                "discord discordbot LoggedIn",
                "discord sh-discordbot Configured"
            ]
        );
        assert_eq!(
            discovered(&["discordgo"], &[("discordgo", "sh-discordbot")], BOTH).await,
            [
                "discord discordbot Configured",
                "discord sh-discordbot LoggedIn"
            ]
        );
    }

    /// The protocols endpoint lists a self-hosted bridge before any DM or portal: the
    /// card is that bridge's, never a hosted one nobody runs.
    #[tokio::test]
    async fn a_listed_protocol_is_credited_to_the_bot_that_answers() {
        assert_eq!(
            discovered(&["slackgo", "discordgo"], &[], &["sh-slackbot"]).await,
            [
                // Neither Discord bot answers: the listed network keeps its card.
                "discord discordbot Configured",
                "slack sh-slackbot Configured"
            ]
        );
        assert_eq!(
            discovered(&["discordgo"], &[], &["discordbot", "sh-discordbot"]).await,
            [
                "discord discordbot Configured",
                "discord sh-discordbot Configured"
            ]
        );
    }

    fn catalog_ids() -> BTreeSet<&'static str> {
        ["matrix", "whatsapp", "signal", "discord", "slack"]
            .into_iter()
            .collect()
    }

    fn own() -> &'static ServerName {
        server_name!("example.org")
    }

    #[test]
    fn a_slackgo_portal_is_slack_on_its_self_hosted_bot() {
        assert_eq!(
            portal_instance(
                "slackgo",
                Some(user_id!("@sh-slackbot:example.org")),
                &catalog_ids(),
                own()
            ),
            Some(instance("slack", "sh-slackbot"))
        );
    }

    #[test]
    fn a_discordgo_portal_is_discord() {
        assert_eq!(
            portal_instance(
                "discordgo",
                Some(user_id!("@sh-discordbot:example.org")),
                &catalog_ids(),
                own()
            ),
            Some(instance("discord", "sh-discordbot"))
        );
    }

    #[test]
    fn hosted_ids_and_bots_are_unchanged() {
        assert_eq!(
            portal_instance(
                "slack",
                Some(user_id!("@slackbot:example.org")),
                &catalog_ids(),
                own()
            ),
            Some(instance("slack", "slackbot"))
        );
        assert_eq!(
            portal_instance("discord", None, &catalog_ids(), own()),
            Some(instance("discord", "discordbot"))
        );
    }

    #[test]
    fn a_portal_without_a_recognised_bot_counts_for_the_default_bot() {
        // Missing.
        assert_eq!(
            portal_instance("discordgo", None, &catalog_ids(), own()),
            Some(instance("discord", "discordbot"))
        );
        // Not a known bot (a custom bbctl name).
        assert_eq!(
            portal_instance(
                "discordgo",
                Some(user_id!("@sh-mydiscordbot:example.org")),
                &catalog_ids(),
                own()
            ),
            Some(instance("discord", "discordbot"))
        );
        // Another network's bot.
        assert_eq!(
            portal_instance(
                "discordgo",
                Some(user_id!("@sh-slackbot:example.org")),
                &catalog_ids(),
                own()
            ),
            Some(instance("discord", "discordbot"))
        );
        // A recognised bot on a foreign server.
        assert_eq!(
            portal_instance(
                "discordgo",
                Some(user_id!("@sh-discordbot:elsewhere.example.net")),
                &catalog_ids(),
                own()
            ),
            Some(instance("discord", "discordbot"))
        );
    }

    #[test]
    fn an_unknown_protocol_stays_dropped() {
        assert_eq!(
            portal_instance(
                "bogusnet",
                Some(user_id!("@sh-bogusbot:example.org")),
                &catalog_ids(),
                own()
            ),
            None
        );
        // Known to the catalogue but not a catalog Network here.
        let only_matrix: BTreeSet<&str> = ["matrix"].into_iter().collect();
        assert_eq!(portal_instance("slackgo", None, &only_matrix, own()), None);
    }

    #[test]
    fn protocols_endpoint_aliases_resolve() {
        assert_eq!(protocol_network("slackgo", &catalog_ids()), Some("slack"));
        assert_eq!(
            protocol_network("discordgo", &catalog_ids()),
            Some("discord")
        );
        assert_eq!(protocol_network("bogusnet", &catalog_ids()), None);
        assert_eq!(default_instance("slack"), instance("slack", "slackbot"));
    }

    #[test]
    fn a_self_hosted_bot_dm_is_its_networks_instance() {
        assert_eq!(
            bot_network_for(
                user_id!("@sh-discordbot:example.org"),
                &catalog_ids(),
                own()
            ),
            Some(instance("discord", "sh-discordbot"))
        );
        assert_eq!(
            bot_network_for(user_id!("@discordbot:example.org"), &catalog_ids(), own()),
            Some(instance("discord", "discordbot"))
        );
        for (bot, network) in [
            ("@sh-whatsappbot:example.org", "whatsapp"),
            ("@sh-signalbot:example.org", "signal"),
            ("@sh-slackbot:example.org", "slack"),
        ] {
            let user = UserId::parse(bot).expect("valid user id");
            assert_eq!(
                bot_network_for(&user, &catalog_ids(), own()).map(|(n, _)| n),
                Some(network.to_owned())
            );
        }
    }

    #[test]
    fn a_bot_dm_on_a_foreign_server_or_unknown_bot_is_ignored() {
        assert_eq!(
            bot_network_for(
                user_id!("@sh-discordbot:elsewhere.example.net"),
                &catalog_ids(),
                own()
            ),
            None
        );
        assert_eq!(
            bot_network_for(user_id!("@sh-bogusbot:example.org"), &catalog_ids(), own()),
            None
        );
        // A known bot of a network that is not in the catalog set.
        assert_eq!(
            bot_network_for(
                user_id!("@sh-telegrambot:example.org"),
                &catalog_ids(),
                own()
            ),
            None
        );
    }

    #[test]
    fn protocols_error_only_degrades_on_endpoint_unsupported() {
        // The expected "endpoint not implemented" kinds degrade to sources (b)+(c).
        assert!(protocols_error_degrades(Some(&ErrorKind::NotFound)));
        assert!(protocols_error_degrades(Some(&ErrorKind::Unrecognized)));
        // A transport failure has no client-API error kind — it must NOT degrade, so a
        // genuinely unreachable homeserver surfaces a retriable error instead of a
        // false "no bridges found".
        assert!(!protocols_error_degrades(None));
    }

    fn sample_network(id: &str) -> BridgeNetworkVm {
        use keeper_core::vm::{BadgeStyle, RiskTier};
        BridgeNetworkVm {
            network_id: id.to_owned(),
            name: id.to_owned(),
            glyph: "XX".to_owned(),
            tier: RiskTier::Low,
            tier_label: "Low".to_owned(),
            badge_style: BadgeStyle::Secondary,
            requires_ack: false,
            ack_copy: None,
        }
    }
}
