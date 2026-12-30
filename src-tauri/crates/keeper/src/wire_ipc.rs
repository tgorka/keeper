//! Settings › Local socket (story 123.4, UX-DR-E123-1): the switch, the reach
//! list, the write mode, and the list where a proposal the wire made is
//! decided. Registered on every desktop; where the wire is not linked (every
//! target but macOS and Linux, XR-7) each command answers `unsupported` and
//! the section renders itself away (AD-179).
//!
//! Since story E02 S3 (KD/AD-18) the switches and the ledger are the core
//! host's: these commands are thin call sites over the Local-only `wire.*`
//! operations (`wire.settings`, `wire.settings_set`, `wire.proposals`,
//! `wire.proposal_decide`), reached as the person through the webview's own
//! transport ([`crate::core_ipc::person_call`]): in this process when keeper
//! hosts its core, over the shell's socket pair when `keeperd` does. What
//! only this window knows stays here: the domains it holds and whether each
//! may be listed (its agents server), its vaults, and each proposal's status
//! from its replicas. The frontend contract is unchanged but for two fields
//! (`host`, `panelsLocal`).

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_graph_api::{WireDecisionVm, WireProposalsVm, WireSettingsVm};
use serde::Deserialize;
use tauri::ipc::Channel;

/// What `wire_settings_set` changes; a field left out stays as it is.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
// Read only where the socket is linked; elsewhere the command answers
// `unsupported` after deserializing, so the fields are never read there.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub struct WireSettingsChange {
    pub enabled: Option<bool>,
    pub writes: Option<String>,
    pub domains: Option<Vec<WirePair>>,
    /// The listed group domains (`wire.group_domains`, D-52).
    pub group_domains: Option<Vec<WirePair>>,
    /// The ticked notes vaults, by id (`wire.vaults`, story 123.8).
    pub vaults: Option<Vec<String>>,
    /// Whether agents may draw surfaces in keeper (`wire.surfaces`,
    /// A2UI/AD-8): written `on` or `off`.
    pub surfaces: Option<bool>,
    /// Whether keeper's browser extension may use keeper (`wire.web`,
    /// KD/AD-6): written `on` or `off`.
    pub web: Option<bool>,
    /// Whether keeper speaks to the person's own companion server
    /// (`companion.enabled`, CO/AD-2).
    pub companion: Option<bool>,
    /// Whether this device shares what it uses with the person's others
    /// (`device.share_figures`, D-91).
    pub share_figures: Option<bool>,
}

/// A `(server, domain)` pair as the section sends it.
#[derive(Debug, Deserialize, serde::Serialize, Clone, PartialEq, Eq)]
pub struct WirePair {
    pub server: String,
    pub domain: String,
}

fn failure(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
        account_id: None,
        retriable: false,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn unsupported<T>() -> Result<T, IpcError> {
    Err(failure(
        IpcErrorCode::Unsupported,
        "keeper's local socket is not part of this build",
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod linked {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, PoisonError};
    use std::time::Duration;

    use keeper_core::platform::Platform as _;
    use keeper_core::vm::{IpcError, IpcErrorCode};
    use keeper_daemon_api::{
        HostState, LedgerAnswer, ProposalDecided, SettingsAnswer, SettingsChange, WirePair,
        WriteModeName,
    };
    use keeper_graph::wire_host::WireProposalRecord;
    use keeper_graph::wire_list::{
        decide_input, decide_operation, decision_vm, file_decision_vm, wire_proposals_from,
    };
    use keeper_graph_api::{
        WireDecisionVm, WireProposalsVm, WireReachVm, WireSettingsVm, WireVaultVm,
    };
    use keeper_runtime::system_now_ms;
    use keeper_runtime_api::{DomainRef, ErrorCode, OpError, Standing, WireHost as _};
    use serde_json::{json, Value};
    use tauri::async_runtime::JoinHandle;
    use tauri::ipc::Channel;

    use keeper_daemon::settings::Manifests;

    use super::{failure, WireSettingsChange};
    use crate::core_ipc::CoreError;

    /// How often the open list is read again while open proposals exist.
    const LIST_EVERY: Duration = Duration::from_secs(2);
    /// How often the list is read again while idle (no open proposals): the
    /// map keeps one subscription open permanently.
    const IDLE_LIST_EVERY: Duration = Duration::from_secs(15);

    static STREAMS: LazyLock<Mutex<HashMap<String, JoinHandle<()>>>> =
        LazyLock::new(Mutex::default);

    fn data_dir() -> Result<PathBuf, IpcError> {
        crate::ipc::DesktopPlatform
            .data_dir()
            .map_err(|e| failure(IpcErrorCode::Internal, e.to_string()))
    }

    fn internal(message: impl Into<String>) -> IpcError {
        failure(IpcErrorCode::Internal, message)
    }

    /// A refusal of the core, as Settings shows it: its sentence.
    fn refused(error: &CoreError) -> IpcError {
        internal(if error.message.is_empty() {
            error.reason.clone()
        } else {
            error.message.clone()
        })
    }

    /// The refusal of a change or a decision by a keeper that does not hold
    /// the data directory's lock (`crate::wire::held_elsewhere`).
    fn not_holder(holder: &str) -> IpcError {
        internal(format!(
            "this keeper does not hold the data directory's lock ({holder}); the socket's settings and proposals are changed in the keeper that does"
        ))
    }

    /// `operation` as the person, through this window's transport (the
    /// core started first when it is not yet: Settings' own composition
    /// always started it).
    async fn person(operation: &str, input: Value) -> Result<Value, CoreError> {
        if let Err(error) = crate::shell_registry::core() {
            tracing::error!(%error, "keeper's modules did not start");
        }
        crate::core_ipc::person_call(operation, input).await
    }

    /// The switches as the core's host holds them; while it does not hold
    /// the data directory yet (`state_unavailable`), their closed defaults,
    /// so the section still names the lock's holder.
    async fn answer() -> Result<SettingsAnswer, IpcError> {
        match person("wire.settings", json!({})).await {
            Ok(value) => serde_json::from_value(value).map_err(|e| internal(e.to_string())),
            Err(error) if error.reason == "state_unavailable" => Ok(closed_answer()),
            Err(error) => Err(refused(&error)),
        }
    }

    fn closed_answer() -> SettingsAnswer {
        SettingsAnswer {
            enabled: false,
            domains: Vec::new(),
            group_domains: Vec::new(),
            writes: WriteModeName::Refuse,
            vaults: Vec::new(),
            surfaces: false,
            web: false,
            companion: false,
            share_figures: false,
            daemon_mode: keeper_daemon_api::DaemonMode::Embedded,
            host: match crate::shell_mode::hosting() {
                crate::shell_mode::Hosting::Embedded(host) => host,
                crate::shell_mode::Hosting::Shell => HostState::Daemon,
            },
            panels_local: false,
            held: Vec::new(),
        }
    }

    fn host_name(host: HostState) -> &'static str {
        match host {
            HostState::Daemon => "daemon",
            HostState::Embedded => "embedded",
            HostState::EmbeddedFallback => "embedded_fallback",
        }
    }

    pub async fn settings() -> Result<WireSettingsVm, IpcError> {
        settings_in(&data_dir()?).await
    }

    /// The section's settings for `data_dir`: the core host's switches, and
    /// this window's domains (with whether each may be listed) and vaults.
    pub(crate) async fn settings_in(data_dir: &Path) -> Result<WireSettingsVm, IpcError> {
        let answer = answer().await?;
        let (own, groups) = (refs(&answer.domains), refs(&answer.group_domains));
        let domains = held(data_dir, &answer)?
            .into_iter()
            .map(|(d, standing)| WireReachVm {
                listed: if standing.group { &groups } else { &own }.contains(&d),
                group: standing.group,
                reason: standing.reason,
                server: d.server,
                domain: d.domain,
            })
            .collect();
        Ok(WireSettingsVm {
            enabled: answer.enabled,
            writes: answer.writes.as_str().to_owned(),
            domains,
            lock_holder: crate::wire::lock_holder(),
            vaults: vaults(&answer.vaults),
            surfaces: answer.surfaces,
            web: answer.web,
            companion: answer.companion,
            share_figures: answer.share_figures,
            host: host_name(answer.host).to_owned(),
            panels_local: answer.panels_local,
        })
    }

    fn refs(pairs: &[WirePair]) -> Vec<DomainRef> {
        pairs
            .iter()
            .map(|pair| DomainRef::new(&pair.server, &pair.domain))
            .collect()
    }

    /// The domains the core's host holds, each with its list and why it may
    /// not be listed there (`None`: it may): in keeper's window attached to `keeperd`, keeperd's
    /// own (`SettingsAnswer::held`, story E05 S1: the window holds no
    /// replica); embedded, this process's agents server's.
    fn held(
        data_dir: &Path,
        answer: &SettingsAnswer,
    ) -> Result<Vec<(DomainRef, Standing)>, IpcError> {
        if crate::shell_mode::is_shell() {
            return Ok(answer
                .held
                .iter()
                .map(|d| {
                    let standing = Standing {
                        group: d.group,
                        reason: d.eligible.clone(),
                    };
                    (DomainRef::new(&d.server, &d.domain), standing)
                })
                .collect());
        }
        let composed = crate::wire::compose_runtime(data_dir).map_err(internal)?;
        let host = composed.host;
        Ok(host
            .held()
            .into_iter()
            .map(|d| {
                let standing = host.standing(&d);
                (d, standing)
            })
            .collect())
    }

    /// Every vault this device holds and whether it is ticked (story 123.8, DR-13).
    fn vaults(ticked: &[String]) -> Vec<WireVaultVm> {
        crate::notes_vault::vaults()
            .into_iter()
            .map(|vault| WireVaultVm {
                ticked: ticked.contains(&vault.id),
                id: vault.id,
                name: vault.name,
            })
            .collect()
    }

    pub async fn set(change: WireSettingsChange) -> Result<WireSettingsVm, IpcError> {
        set_in(&data_dir()?, change).await
    }

    /// Change the switches: what only this window can check (a domain it
    /// holds and may list, a vault it holds) here, then `wire.settings_set`
    /// as the person; the section's settings as they now stand. A change of
    /// `wire.web` writes or removes this install's browser host manifests
    /// (none on a Nix install, whose module writes them).
    pub(crate) async fn set_in(
        data_dir: &Path,
        change: WireSettingsChange,
    ) -> Result<WireSettingsVm, IpcError> {
        set_in_with(data_dir, change, Manifests::this_install().as_ref()).await
    }

    /// [`set_in`], with `wire.web`'s manifests written to `manifests`
    /// (`None` writes none). The setting is written first: a manifest that
    /// cannot be written is the set's error, naming why, with the switch
    /// already where the person put it.
    pub(crate) async fn set_in_with(
        data_dir: &Path,
        change: WireSettingsChange,
        manifests: Option<&Manifests>,
    ) -> Result<WireSettingsVm, IpcError> {
        // A keeper refused the lock (Linux) changes nothing here: the
        // switches are the holder's, read by its live socket. keeper's
        // window attached to `keeperd` holds `shell.lock` and changes them
        // through `keeperd`.
        if let Some(holder) = crate::wire::held_elsewhere() {
            return Err(not_holder(&holder));
        }
        let mut sent = SettingsChange::default();
        if let Some(writes) = change.writes {
            let Some(mode) = keeper_runtime_api::WriteMode::parse(&writes) else {
                return Err(internal(format!("{writes} is not a write mode")));
            };
            sent.writes = Some(match mode {
                keeper_runtime_api::WriteMode::Refuse => WriteModeName::Refuse,
                keeper_runtime_api::WriteMode::Propose => WriteModeName::Propose,
                keeper_runtime_api::WriteMode::Apply => WriteModeName::Apply,
            });
        }
        if change.domains.is_some() || change.group_domains.is_some() {
            // Only a domain that passes its list's rule now may be listed
            // (MA/OQ-3, D-52); one already listed may stay, and stops being
            // visible at the next call while it fails.
            let current = answer().await?;
            let held = held(data_dir, &current)?;
            let check = |pairs: Option<Vec<super::WirePair>>, group: bool| {
                let Some(pairs) = pairs else { return Ok(None) };
                let listed = refs(if group {
                    &current.group_domains
                } else {
                    &current.domains
                });
                let mut kept = Vec::with_capacity(pairs.len());
                for super::WirePair { server, domain } in pairs {
                    let d = DomainRef::new(&server, &domain);
                    if !listed.contains(&d) {
                        let Some((_, standing)) = held.iter().find(|(h, _)| *h == d) else {
                            return Err(internal(format!("{domain} is not held on this device")));
                        };
                        if let Some(reason) = &standing.reason {
                            return Err(internal(reason.clone()));
                        }
                        if standing.group != group {
                            return Err(internal(if group {
                                format!("{domain} is not a group's domain")
                            } else {
                                format!("{domain} is a group's domain, listed apart from your own")
                            }));
                        }
                    }
                    kept.push(WirePair { server, domain });
                }
                Ok(Some(kept))
            };
            sent.domains = check(change.domains, false)?;
            sent.group_domains = check(change.group_domains, true)?;
        }
        if let Some(vaults) = change.vaults {
            // Only a vault this device holds may be ticked (DR-13).
            let held: Vec<String> = crate::notes_vault::vaults()
                .into_iter()
                .map(|v| v.id)
                .collect();
            if let Some(unknown) = vaults.iter().find(|id| !held.contains(id)) {
                return Err(internal(format!("{unknown} is not a vault on this device")));
            }
            sent.vaults = Some(vaults);
        }
        sent.surfaces = change.surfaces;
        if let Some(enabled) = change.enabled {
            if enabled && crate::wire::lock_holder().is_some() {
                return Err(internal("the socket cannot be switched on here"));
            }
            sent.enabled = Some(enabled);
        }
        sent.web = change.web;
        sent.companion = change.companion;
        sent.share_figures = change.share_figures;
        let input = serde_json::to_value(&sent).map_err(|e| internal(e.to_string()))?;
        person("wire.settings_set", input)
            .await
            .map_err(|error| refused(&error))?;
        // The embedded app's manifests are this window's to write (keeperd
        // writes its own in daemon mode); the switch is already where the
        // person put it, and a manifest that cannot be written is this
        // set's error, naming why.
        if let (Some(web), Some(manifests)) = (change.web, manifests) {
            if !crate::shell_mode::is_shell() {
                let value = if web { "on" } else { "off" };
                manifests.sync(web).map_err(|error| {
                    internal(format!(
                        "the browser extension's switch is {value}, but its host manifests could not be {}: {error}",
                        if web { "written" } else { "removed" }
                    ))
                })?;
            }
        }
        settings_in(data_dir).await
    }

    /// The ledger's records, as `wire.proposals` answers them.
    async fn records() -> Result<Vec<WireProposalRecord>, IpcError> {
        let value = person("wire.proposals", json!({}))
            .await
            .map_err(|error| refused(&error))?;
        let ledger: LedgerAnswer =
            serde_json::from_value(value).map_err(|e| internal(e.to_string()))?;
        Ok(ledger
            .entries
            .into_iter()
            .map(|entry| WireProposalRecord {
                proposal_id: entry.proposal_id,
                revision: entry.revision,
                digest: entry.digest,
                server: entry.server,
                domain: entry.domain,
                at_ms: entry.made_at_ms,
                expires_at_ms: entry.expires_at_ms,
                door: entry.door,
                bytes: entry.bytes,
                gated: entry.gated,
                module: Some(entry.module),
                hand_in: entry
                    .hand_in
                    .and_then(|hand_in| serde_json::from_value(hand_in).ok()),
            })
            .collect())
    }

    /// The list as Settings renders it: the ledger's records, each read
    /// from the replicas of whoever holds them (this window's, or keeperd's
    /// in daemon mode).
    async fn list() -> Result<WireProposalsVm, IpcError> {
        let records = records().await?;
        if records.is_empty() {
            return Ok(WireProposalsVm::default());
        }
        // Daemon mode (story E05 S2): the statuses are read from keeperd's
        // replicas; this window holds none.
        if crate::shell_mode::is_shell() {
            return crate::relay::call_as("proposal_statuses", json!({"records": records})).await;
        }
        let data_dir = data_dir()?;
        tauri::async_runtime::spawn_blocking(move || {
            let composed = crate::wire::compose_runtime(&data_dir).map_err(internal)?;
            Ok(wire_proposals_from(
                &composed.host,
                records,
                system_now_ms(),
            ))
        })
        .await
        .map_err(|e| internal(e.to_string()))?
    }

    /// What the stream says of one reading. One that failed says why, beside the
    /// entries last read: a list that silently stands still would tell a person
    /// that nothing waits.
    pub(crate) fn said(
        read: Result<WireProposalsVm, IpcError>,
        last: Option<&WireProposalsVm>,
    ) -> WireProposalsVm {
        read.unwrap_or_else(|error| WireProposalsVm {
            entries: last.map_or_else(Vec::new, |last| last.entries.clone()),
            failed: Some(error.message),
        })
    }

    pub fn subscribe(channel: Channel<WireProposalsVm>) -> Result<String, IpcError> {
        let id = ulid::Ulid::new().to_string();
        let task = tauri::async_runtime::spawn(async move {
            let mut last: Option<WireProposalsVm> = None;
            loop {
                let current = said(list().await, last.as_ref());
                let idle = current.failed.is_none()
                    && !current.entries.iter().any(|entry| {
                        matches!(
                            entry.status,
                            keeper_graph_api::WireProposalStatus::Open
                                | keeper_graph_api::WireProposalStatus::Unknown
                        )
                    });
                if last.as_ref() != Some(&current) {
                    if channel.send(current.clone()).is_err() {
                        return;
                    }
                    last = Some(current);
                }
                let wait = if idle { IDLE_LIST_EVERY } else { LIST_EVERY };
                tokio::time::sleep(wait).await;
            }
        });
        STREAMS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), task);
        Ok(id)
    }

    pub fn unsubscribe(subscription_id: &str) {
        let task = STREAMS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(subscription_id);
        if let Some(task) = task {
            task.abort();
        }
    }

    pub async fn decide(
        proposal_id: String,
        revision: String,
        decision: String,
    ) -> Result<WireDecisionVm, IpcError> {
        // A keeper that does not hold the lock (Linux: refused, or still
        // asking) decides nothing: the proposals are the holder's socket's.
        if let Some(holder) = crate::wire::held_elsewhere() {
            return Err(not_holder(&holder));
        }
        let approve = match decision.as_str() {
            "approve" => true,
            "reject" => false,
            other => return Err(internal(format!("{other} is not a decision"))),
        };
        let entries = list().await?;
        let Some(entry) = entries
            .entries
            .into_iter()
            .find(|e| e.proposal_id == proposal_id && e.revision == revision)
        else {
            return Err(internal(
                "this proposal is not one this device's socket made",
            ));
        };
        // What the person may decide, as rendered here (DR-12): the core's
        // host decides it through the proposal's module's own `decide`, as
        // the person, with the digest shown.
        decide_input(&entry, approve).map_err(internal)?;
        let operation = decide_operation(&entry);
        let decided = person(
            "wire.proposal_decide",
            json!({"proposal_id": entry.proposal_id, "revision": entry.revision,
                   "digest": entry.digest, "approve": approve}),
        )
        .await;
        let answer = match decided {
            Ok(value) => serde_json::from_value::<ProposalDecided>(value)
                .map(|decided| decided.answer)
                .map_err(|e| OpError::new(ErrorCode::Internal, "decided", e.to_string())),
            Err(error) => Err(op_error(&error)),
        };
        Ok(if operation == "files.decide" {
            file_decision_vm(&answer)
        } else {
            decision_vm(&answer)
        })
    }

    /// The core's refusal back as the module's error.
    pub(crate) fn op_error(error: &CoreError) -> OpError {
        let code = match error.code.as_str() {
            "NOT_FOUND" => ErrorCode::NotFound,
            "INVALID_ARGUMENT" => ErrorCode::InvalidArgument,
            "REFUSED" => ErrorCode::Refused,
            "UNAVAILABLE" => ErrorCode::Unavailable,
            "CONFLICT" => ErrorCode::Conflict,
            "DEADLINE_EXCEEDED" => ErrorCode::DeadlineExceeded,
            "CANCELLED" => ErrorCode::Cancelled,
            "RESOURCE_EXHAUSTED" => ErrorCode::ResourceExhausted,
            _ => ErrorCode::Internal,
        };
        OpError::new(code, error.reason.clone(), error.message.clone()).retryable(error.retryable)
    }
}

/// Whether webview `label` may reach these commands: only keeper's app
/// window, the one the person's authority reaches the Core API from
/// (`core_ipc::admit`, D1.2's rule; security review MED 4). A print, voice
/// or quick-capture window changes no switch and decides no proposal.
fn admitted(label: &str) -> Result<(), IpcError> {
    crate::core_ipc::admit(label)
        .map_err(|refused| failure(IpcErrorCode::Internal, refused.message))
}

/// The section's settings: the switch, every held domain with whether it is
/// listed and why it may not be, the write mode, and the lock's holder.
#[tauri::command]
pub async fn wire_settings_get(webview: tauri::Webview) -> Result<WireSettingsVm, IpcError> {
    admitted(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::settings().await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    unsupported()
}

/// Change the switch, the write mode or the reach list on this device.
#[tauri::command]
pub async fn wire_settings_set(
    webview: tauri::Webview,
    change: WireSettingsChange,
) -> Result<WireSettingsVm, IpcError> {
    admitted(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::set(change).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = change;
        unsupported()
    }
}

/// Stream the proposals this device's wire made, at once and at every change.
#[tauri::command]
pub fn wire_proposals_subscribe(
    webview: tauri::Webview,
    channel: Channel<WireProposalsVm>,
) -> Result<String, IpcError> {
    admitted(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::subscribe(channel);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = channel;
        unsupported()
    }
}

/// End a [`wire_proposals_subscribe`] stream; an unknown id is a no-op.
#[tauri::command]
pub fn wire_proposals_unsubscribe(subscription_id: String) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    linked::unsubscribe(&subscription_id);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = subscription_id;
}

/// Approve or reject one wire-made proposal: approve sends the digest of the
/// change as the list rendered it (DR-12).
#[tauri::command]
pub async fn wire_proposal_decide(
    webview: tauri::Webview,
    proposal_id: String,
    revision: String,
    decision: String,
) -> Result<WireDecisionVm, IpcError> {
    admitted(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::decide(proposal_id, revision, decision).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (proposal_id, revision, decision);
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    /// Story 4.5: a list that cannot be read is told, with what was read last;
    /// the next that can be says nothing of it any more.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_list_that_cannot_be_read_is_told() {
        use super::linked::said;
        use keeper_core::vm::IpcErrorCode;
        use keeper_graph_api::WireProposalsVm;

        let broken = || Err(super::failure(IpcErrorCode::Internal, "too_large"));
        let first = said(broken(), None);
        assert_eq!(first.failed.as_deref(), Some("too_large"));
        assert!(first.entries.is_empty());
        let read = serde_json::json!({"entries": [{
            "module": "graph", "proposalId": "p", "revision": "1", "server": "s", "domain": "d",
            "madeAtMs": 1, "expiresAtMs": null, "door": "mcp", "status": "open", "gated": false,
            "eventTimeMs": null, "digest": "d", "approvable": true, "counts": [], "operations": [],
        }]});
        let read: WireProposalsVm = serde_json::from_value(read).expect("a list");
        let after = said(broken(), Some(&read));
        assert_eq!((after.entries.len(), after.failed.is_some()), (1, true));
        assert_eq!(said(Ok(read.clone()), Some(&after)), read);
    }

    /// Security review MED 4: only keeper's app window reaches Settings ›
    /// Local socket; a print, voice or quick-capture window is refused with
    /// the Core API's own sentence.
    #[test]
    fn only_the_app_window_reaches_the_socket_settings() {
        assert!(super::admitted("main").is_ok());
        for label in ["print", "voice", "capture", "notes-capture", "anything"] {
            let refused = super::admitted(label).expect_err(label);
            assert_eq!(
                refused.message, "this window does not reach keeper's Core API",
                "{label}"
            );
        }
    }
}
