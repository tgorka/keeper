//! Settings › Local socket (story 123.4, UX-DR-E123-1): the switch, the reach
//! list, the write mode, and the list where a proposal the wire made is
//! decided. Registered on every desktop; where the wire is not linked (every
//! target but macOS and Linux, XR-7) each command answers `unsupported` and
//! the section renders itself away (AD-179).
//!
//! The switches are written here and nowhere else (`linked::set_in`): no
//! file sets them.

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
    /// The ticked notes vaults, by id (`wire.vaults`, story 123.8).
    pub vaults: Option<Vec<String>>,
    /// Whether agents may draw surfaces in keeper (`wire.surfaces`,
    /// A2UI/AD-8): written `on` or `off`.
    pub surfaces: Option<bool>,
    /// Whether keeper's browser extension may use keeper (`wire.web`,
    /// KD/AD-6): written `on` or `off`.
    pub web: Option<bool>,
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
    use keeper_graph::wire_list::{
        decide_input, decide_operation, decision_vm, file_decision_vm, wire_proposals,
    };
    use keeper_graph_api::{
        WireDecisionVm, WireProposalsVm, WireReachVm, WireSettingsVm, WireVaultVm,
    };
    use keeper_runtime::system_now_ms;
    use keeper_runtime_api::{WireHost as _, WriteMode};
    use tauri::async_runtime::JoinHandle;
    use tauri::ipc::Channel;

    use keeper_daemon::settings::Manifests;

    use super::{failure, WireSettingsChange};

    /// How often the open list is read again while Settings shows it.
    const LIST_EVERY: Duration = Duration::from_secs(2);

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

    /// The refusal of a change or a decision by a keeper that does not hold
    /// the data directory's lock (`crate::wire::held_elsewhere`).
    fn not_holder(holder: &str) -> IpcError {
        internal(format!(
            "this keeper does not hold the data directory's lock ({holder}); the socket's settings and proposals are changed in the keeper that does"
        ))
    }

    pub fn settings() -> Result<WireSettingsVm, IpcError> {
        settings_in(&data_dir()?)
    }

    /// The section's settings for `data_dir`.
    pub(crate) fn settings_in(data_dir: &Path) -> Result<WireSettingsVm, IpcError> {
        let composed = crate::wire::compose_runtime(data_dir).map_err(internal)?;
        let host = composed.host;
        let policy = host.policy();
        let enabled = keeper_core::registry::get_setting(data_dir, "wire.enabled")
            .ok()
            .flatten()
            .is_some_and(|v| v.trim() == "1");
        let domains = host
            .held()
            .into_iter()
            .map(|d| WireReachVm {
                listed: policy.domains.contains(&d),
                reason: host.eligible(&d).err(),
                server: d.server,
                domain: d.domain,
            })
            .collect();
        Ok(WireSettingsVm {
            enabled,
            writes: policy.writes.as_str().to_owned(),
            domains,
            lock_holder: crate::wire::lock_holder(),
            vaults: vaults(data_dir),
            surfaces: policy.surfaces,
            web: policy.web,
        })
    }

    /// Every vault this device holds and whether it is ticked (story 123.8, DR-13).
    fn vaults(data_dir: &Path) -> Vec<WireVaultVm> {
        let ticked = keeper_runtime::parse_vaults(
            keeper_core::registry::get_setting(data_dir, "wire.vaults")
                .ok()
                .flatten()
                .as_deref(),
        );
        crate::notes_vault::vaults()
            .into_iter()
            .map(|vault| WireVaultVm {
                ticked: ticked.contains(&vault.id),
                id: vault.id,
                name: vault.name,
            })
            .collect()
    }

    pub fn set(change: WireSettingsChange) -> Result<WireSettingsVm, IpcError> {
        set_in(&data_dir()?, change)
    }

    /// Change `data_dir`'s switches: the one writer of `wire.*` (the
    /// Settings path), then the section's settings as they now stand. A
    /// change of `wire.web` writes or removes this install's browser host
    /// manifests (none on a Nix install, whose module writes them).
    pub(crate) fn set_in(
        data_dir: &Path,
        change: WireSettingsChange,
    ) -> Result<WireSettingsVm, IpcError> {
        set_in_with(data_dir, change, Manifests::this_install().as_ref())
    }

    /// [`set_in`], with `wire.web`'s manifests written to `manifests`
    /// (`None` writes none). The setting is written first: a manifest that
    /// cannot be written is the set's error, naming why, with the switch
    /// already where the person put it.
    pub(crate) fn set_in_with(
        data_dir: &Path,
        change: WireSettingsChange,
        manifests: Option<&Manifests>,
    ) -> Result<WireSettingsVm, IpcError> {
        // A keeper refused the lock (Linux) changes nothing here: the
        // switches are the holder's, read by its live socket.
        if let Some(holder) = crate::wire::held_elsewhere() {
            return Err(not_holder(&holder));
        }
        if let Some(writes) = change.writes {
            let Some(mode) = WriteMode::parse(&writes) else {
                return Err(internal(format!("{writes} is not a write mode")));
            };
            keeper_core::registry::set_setting(data_dir, "wire.writes", mode.as_str())
                .map_err(|e| internal(e.to_string()))?;
        }
        if let Some(domains) = change.domains {
            // Only a domain that passes the eligibility rule now may be
            // listed (MA/OQ-3); one already listed may stay, and stops being
            // visible at the next call while it fails.
            let composed = crate::wire::compose_runtime(data_dir).map_err(internal)?;
            let listed = composed.host.policy().domains;
            for pair in &domains {
                let d = keeper_runtime_api::DomainRef::new(&pair.server, &pair.domain);
                if listed.contains(&d) {
                    continue;
                }
                if !composed.host.held().contains(&d) {
                    return Err(internal(format!(
                        "{} is not held on this device",
                        pair.domain
                    )));
                }
                if let Err(reason) = composed.host.eligible(&d) {
                    return Err(internal(reason));
                }
            }
            let json = serde_json::to_string(&domains).map_err(|e| internal(e.to_string()))?;
            keeper_core::registry::set_setting(data_dir, "wire.domains", &json)
                .map_err(|e| internal(e.to_string()))?;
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
            let json = serde_json::to_string(&vaults).map_err(|e| internal(e.to_string()))?;
            keeper_core::registry::set_setting(data_dir, "wire.vaults", &json)
                .map_err(|e| internal(e.to_string()))?;
        }
        if let Some(surfaces) = change.surfaces {
            let value = if surfaces { "on" } else { "off" };
            keeper_core::registry::set_setting(data_dir, "wire.surfaces", value)
                .map_err(|e| internal(e.to_string()))?;
        }
        if let Some(enabled) = change.enabled {
            if enabled && crate::wire::lock_holder().is_some() {
                return Err(internal("the socket cannot be switched on here"));
            }
            let value = if enabled { "1" } else { "0" };
            keeper_core::registry::set_setting(data_dir, "wire.enabled", value)
                .map_err(|e| internal(e.to_string()))?;
        }
        if let Some(web) = change.web {
            let value = if web { "on" } else { "off" };
            keeper_core::registry::set_setting(data_dir, "wire.web", value)
                .map_err(|e| internal(e.to_string()))?;
            if let Some(manifests) = manifests {
                manifests.sync(web).map_err(|error| {
                    internal(format!(
                        "the browser extension's switch is {value}, but its host manifests could not be {}: {error}",
                        if web { "written" } else { "removed" }
                    ))
                })?;
            }
        }
        settings_in(data_dir)
    }

    fn list() -> Result<WireProposalsVm, IpcError> {
        let data_dir = data_dir()?;
        let composed = crate::wire::compose_runtime(&data_dir).map_err(internal)?;
        Ok(wire_proposals(&composed.host, system_now_ms()))
    }

    pub fn subscribe(channel: Channel<WireProposalsVm>) -> Result<String, IpcError> {
        let id = ulid::Ulid::new().to_string();
        let task = tauri::async_runtime::spawn(async move {
            let mut last: Option<WireProposalsVm> = None;
            loop {
                let read = tauri::async_runtime::spawn_blocking(list).await;
                if let Ok(Ok(current)) = read {
                    if last.as_ref() != Some(&current) {
                        if channel.send(current.clone()).is_err() {
                            return;
                        }
                        last = Some(current);
                    }
                }
                tokio::time::sleep(LIST_EVERY).await;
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
        let data_dir = data_dir()?;
        let approve = match decision.as_str() {
            "approve" => true,
            "reject" => false,
            other => return Err(internal(format!("{other} is not a decision"))),
        };
        let composed = crate::wire::compose_runtime(&data_dir).map_err(internal)?;
        let host = std::sync::Arc::clone(&composed.host);
        let entries =
            tauri::async_runtime::spawn_blocking(move || wire_proposals(&host, system_now_ms()))
                .await
                .map_err(|e| internal(e.to_string()))?;
        let Some(entry) = entries
            .entries
            .into_iter()
            .find(|e| e.proposal_id == proposal_id && e.revision == revision)
        else {
            return Err(internal(
                "this proposal is not one this device's socket made",
            ));
        };
        let input = decide_input(&entry, approve).map_err(internal)?;
        // The person's act, in keeper's window: the local dispatcher with
        // its `decide` witness, never the wire (A-18); a file proposal
        // through `files.decide` (123.7).
        let operation = decide_operation(&entry);
        let answer = composed.local.call(operation, input).await;
        Ok(if operation == "files.decide" {
            file_decision_vm(&answer)
        } else {
            decision_vm(&answer)
        })
    }
}

/// The section's settings: the switch, every held domain with whether it is
/// listed and why it may not be, the write mode, and the lock's holder.
#[tauri::command]
pub fn wire_settings_get() -> Result<WireSettingsVm, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::settings();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    unsupported()
}

/// Change the switch, the write mode or the reach list on this device.
#[tauri::command]
pub fn wire_settings_set(change: WireSettingsChange) -> Result<WireSettingsVm, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::set(change);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = change;
        unsupported()
    }
}

/// Stream the proposals this device's wire made, at once and at every change.
#[tauri::command]
pub fn wire_proposals_subscribe(channel: Channel<WireProposalsVm>) -> Result<String, IpcError> {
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
    proposal_id: String,
    revision: String,
    decision: String,
) -> Result<WireDecisionVm, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::decide(proposal_id, revision, decision).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (proposal_id, revision, decision);
        unsupported()
    }
}
