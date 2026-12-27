//! Story S2: opt-in `settings_owner` pull & `settings_devices` binding plus
//! live in-process account settings preview over already-open `StateStore` and
//! `Replica` handles (`window.call` only — never exposed on `wire.sock`).
//!
//! **Hard invariant:** ZERO `settings_values` rows are applied to `wire/state.db`
//! or `keeper.db` in S2, `keeperd` NEVER opens `keeper.db`, and
//! [`preview_live`] NEVER copies files, NEVER calls `preview::inspect_*_readonly`,
//! NEVER subscribes units, and NEVER creates `settings-device-id`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_accounts_api::DomainKind;
use keeper_core::org_account::settings_sync::{self, Catalog, ProviderRef};
use keeper_daemon_api::DaemonMode;
use keeper_files_api::roles::FilesRef;
use keeper_hq_client::default_agent::KEEPER_VERSION;
use keeper_hq_client::Hq;
use keeper_ports::Unit;
use keeper_settings::device::{self, ThisDevice};
use keeper_settings::live_preview::{
    inspect_open_replica, mark_unresolved_remote_with_catalog, replica_files_references,
    translate_local_with_catalog, AccountSettingsPreviewAnswer, OptInAnswer, OptInBindStatus,
};
use keeper_settings::policy::{
    compute_store_divergences, diff_snapshot, AccountState, FirstSyncPolicy, LocalSnapshot,
    RedactionMode, ReplicaSnapshot,
};
use keeper_settings::records::VALUES;
use keeper_settings::{identity, moved, Translate};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::daemon_hq::{
    consent_matches_pairing, expected_subject_for_pairing, AccountPrincipalState, SubjectReader,
};
use crate::state::{locked_sentence, may_work_now, StateStore};

/// Resolves the current [`AccountPrincipalState`] from `subject_reader` (or
/// `NoAccountConfigured` when no reader is wired).
fn read_current_principal(
    subject_reader: Option<&SubjectReader>,
) -> Result<AccountPrincipalState, ()> {
    match subject_reader {
        Some(reader) => reader(),
        None => Ok(AccountPrincipalState::NoAccountConfigured),
    }
}

/// Returns `Ok(true)` ONLY when `wire/state.db` explicitly records opt-in
/// (`"1"`) AND the stored consenting subject hash matches the required subject
/// for `(principal, hq.pairing_ownership())` (Round 9, P0 #1):
/// - `SignedIn(cur)` requires `VerifiedOidc { cur }` AND `stored == Some(cur)`.
/// - `NoAccountConfigured` requires `Manual { server, actor_id }` with
///   `stored == Some(preview_manual_subject_hash(server, actor_id))`, or
///   `Unpaired` with `stored == None`.
/// - `UnverifiedOidc` and `VerifiedOidc` are NEVER accepted under
///   `NoAccountConfigured`, and `SignedOut` never matches.
fn effective_opt_in_for_hq(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
) -> Result<bool, String> {
    let opted_in = store
        .try_account_settings_preview_opt_in_raw()
        .map_err(|error| error.to_string())?
        .as_deref()
        == Some("1");
    if !opted_in {
        return Ok(false);
    }
    let stored_subject = store
        .try_account_settings_preview_subject()
        .map_err(|error| error.to_string())?;
    let Ok(principal) = read_current_principal(subject_reader) else {
        return Ok(false);
    };
    Ok(consent_matches_pairing(
        stored_subject.as_deref(),
        &principal,
        &hq.pairing_ownership(),
    ))
}

/// Arguments to `window.call("account_settings_preview_opt_in")`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OptInAsk {
    pub enabled: bool,
    /// Optional 64-hex-character SHA-256 machine fingerprint from the window's
    /// signed-in account so reinstall adoption matches `settings_devices.machine`.
    #[serde(default)]
    pub machine: Option<String>,
    /// Optional 64-hex-character SHA-256 hash identifying the consenting OIDC
    /// principal `(iss, sub)` so consent can never carry over to another person
    /// across a crash or failed cleanup.
    #[serde(default)]
    pub subject: Option<String>,
}

/// Non-secret model provider reference sent by the window so `keeperd` can
/// check remote catalog resolution using `keeper-core`'s exact rules.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveCatalogProvider {
    pub id: String,
    pub kind: String,
    pub base_url: String,
}

/// Non-secret catalog summary from the window (`keeper.db` providers + held
/// drive references + account trusted origins; zero secrets).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveCatalogInputs {
    #[serde(default)]
    pub providers: Vec<LiveCatalogProvider>,
    #[serde(default)]
    pub files_drives: Option<Vec<String>>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub trusted_origins: Vec<String>,
    #[serde(default)]
    pub forge_origins: Vec<(String, String)>,
}

impl LiveCatalogInputs {
    fn to_catalog(&self) -> Catalog {
        let providers = self
            .providers
            .iter()
            .map(|p| (p.id.clone(), ProviderRef::new(&p.kind, &p.base_url)))
            .collect();
        let files_drives = self.files_drives.as_ref().map(|refs| {
            refs.iter()
                .filter_map(|raw| FilesRef::parse(raw))
                .collect::<Vec<_>>()
        });
        Catalog {
            drives: Vec::new(),
            drives_known: true,
            providers,
            account_id: self.account_id.clone(),
            trusted_origins: self.trusted_origins.clone(),
            forge_origins: self.forge_origins.clone(),
            files_drives,
        }
    }
}

/// Window-collected local inputs from its already-open `keeper.db`, live
/// `keeper_core::config::overrides()`, and live `RecordCatalog`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveLocalInputs {
    #[serde(default)]
    pub keeper_settings: BTreeMap<String, String>,
    #[serde(default)]
    pub pending_changed: BTreeSet<String>,
    #[serde(default)]
    pub synced_base: BTreeMap<String, String>,
    #[serde(default)]
    pub file_layer_pins: BTreeMap<String, String>,
    #[serde(default)]
    pub file_layers_inspected: bool,
    #[serde(default)]
    pub catalog_translated: bool,
    #[serde(default)]
    pub untranslated_local_keys: BTreeSet<String>,
    #[serde(default)]
    pub catalog: Option<LiveCatalogInputs>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub moved: bool,
    #[serde(default)]
    pub restored: bool,
}

/// Arguments to `window.call("account_settings_preview")`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSettingsPreviewAsk {
    #[serde(default)]
    pub local: LiveLocalInputs,
    #[serde(default)]
    pub policy: FirstSyncPolicy,
    #[serde(default)]
    pub redaction: RedactionMode,
}

/// Validates and normalizes an optional 64-char hex machine fingerprint.
pub fn validate_machine_fingerprint(raw: Option<&str>) -> Result<Option<String>, String> {
    validate_sha256_hex(raw, "machine fingerprint")
}

/// Validates and normalizes an optional 64-char hex consenting subject hash.
pub fn validate_subject_hash(raw: Option<&str>) -> Result<Option<String>, String> {
    validate_sha256_hex(raw, "subject hash")
}

fn validate_sha256_hex(raw: Option<&str>, label: &str) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{label} must be 64 hexadecimal characters"));
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
}

/// Reads `settings-device-id` strictly read-only without following symlinks
/// (atomic `openat(O_NOFOLLOW)` + `fstat` on Unix; never creating files).
fn read_device_id_nofollow(data_dir: &Path) -> Result<Option<String>, String> {
    identity::read_device_id_nofollow(data_dir).map_err(|error| error.to_string())
}

/// Collects replica-listed `keeper-files` drive references across all open
/// domains on `hq` strictly read-only from `files_head`, matching embedded
/// `files_drives::references_in()` with ZERO `Files::new`, ZERO local DB opens,
/// and ZERO `left`-marker side effects.
fn open_files_references(hq: &Hq) -> Option<Vec<FilesRef>> {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let mut links = Vec::with_capacity(names.len());
    for domain in &names {
        let link = hq.domain_link(domain).or_else(|| hq.domain_here(domain))?;
        links.push(link);
    }
    let pairs: Vec<(&str, &keeper_ports::Source)> = links
        .iter()
        .map(|link| (link.server.as_str(), &link.source))
        .collect();
    replica_files_references(&pairs)
}

/// Finds this account's personal domain name from `hq`'s latest discovery.
fn personal_domain(hq: &Hq) -> Option<String> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == DomainKind::Personal)
        .map(|entry| entry.name.clone())
}

/// Releases any explicit `settings_owner` subscription on this device's open
/// personal domain replica so opting out stops pulling `settings_values` and
/// `settings_devices` (including across restarts).
fn unsubscribe_settings_owner(hq: &Hq) -> Result<(), String> {
    let Some(link) =
        personal_domain(hq).and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
    else {
        return Ok(());
    };
    link.source
        .replica
        .unsubscribe(Unit::of("settings_owner", &link.source.actor))
        .map_err(|error| error.to_string())
}

/// Returns this device's verified bound `device_id` in `settings_devices` for
/// the window (used by `transcribe_arrivals` in daemon mode so fresh installs
/// without `keeper.db`'s `account.<id>.device_id` work seamlessly).
///
/// When `settings_owner` is granted on the personal domain replica, answers
/// directly from live `settings_devices` (never returning a stale adopted-away
/// ID). When not yet synced, falls back to `wire/state.db`'s cached bound ID
/// only while opted in. Fails closed if [`may_work_now`] is `false`.
pub fn bound_device_id(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    subject_reader: Option<&SubjectReader>,
) -> Result<Option<String>, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let opted_in = effective_opt_in_for_hq(hq, store, subject_reader)?;
    if !opted_in {
        return Ok(None);
    }
    if let Some(link) =
        personal_domain(hq).and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
    {
        let granted = link
            .source
            .replica
            .granted(VALUES, "settings_owner")
            .map_err(|error| error.to_string())?;
        if granted.iter().any(|owner| owner == &link.source.actor) {
            let live = device::devices(link.source.replica.as_ref(), &link.source.actor)
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|row| row.client_id == link.source.client)
                .map(|row| row.device_id);
            return Ok(live);
        }
    }
    store
        .try_account_settings_bound_device_id()
        .map_err(|error| error.to_string())
}

/// Runs one opt-in subscribe + `settings_devices` bind attempt over `hq` and
/// `store` (writes ZERO `settings_values` rows and NEVER opens `keeper.db`).
///
/// Fails closed if [`may_work_now`] is `false`. Does nothing if not opted in.
/// Callers must hold `WindowHost::opt_in_gate` so opt-in, opt-out, and
/// background follower binding never interleave.
pub fn try_opt_in_bind(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    now_ms: i64,
    nudge_sync: bool,
    subject_reader: Option<&SubjectReader>,
) -> Result<OptInBindStatus, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    if !effective_opt_in_for_hq(hq, store, subject_reader)? {
        return Ok(OptInBindStatus::NotOptedIn);
    }
    let Some(domain) = personal_domain(hq) else {
        return Ok(OptInBindStatus::WaitingForPersonalDomain);
    };
    let Some(link) = hq.domain_link(&domain) else {
        return Ok(OptInBindStatus::WaitingForPersonalDomain);
    };
    let source = link.source;
    // Validate identity path (no symlink) before subscribing or binding.
    let _ = read_device_id_nofollow(data_dir)?;
    source
        .replica
        .subscribe(Unit::of("settings_owner", &source.actor))
        .map_err(|error| error.to_string())?;
    let granted = source
        .replica
        .granted(VALUES, "settings_owner")
        .map_err(|error| error.to_string())?;
    if !granted.iter().any(|owner| owner == &source.actor) {
        if nudge_sync {
            source.replica.sync_now();
        }
        return Ok(OptInBindStatus::WaitingForGrant { domain });
    }
    let install_id = identity::device_id(data_dir).map_err(|error| error.to_string())?;
    let machine = store
        .try_account_settings_preview_machine()
        .map_err(|error| error.to_string())?;
    let host_name = crate::daemon_hq::device_hosts(data_dir).name;
    let name = if host_name.trim().is_empty() {
        "keeper".to_owned()
    } else {
        host_name
    };
    let this = ThisDevice {
        device_id: install_id,
        name,
        class: "desktop".to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: KEEPER_VERSION.to_owned(),
        machine,
    };

    // Fingerprint preservation is decided inside `moved::link_preserving_machine`
    // from the exact same `devices()` row snapshot used for the binding write.
    match moved::link_preserving_machine(source.clone(), &this, now_ms)
        .map_err(|error| error.to_string())?
    {
        None => {
            if nudge_sync {
                source.replica.sync_now();
            }
            Ok(OptInBindStatus::WaitingForGrant { domain })
        }
        Some((_, bound)) => {
            if let Err(error) = store.set_account_settings_bound_device_id(&bound.device_id) {
                tracing::warn!(
                    target: "keeper::daemon",
                    %error,
                    "settings preview: bound device id could not be cached in wire/state.db"
                );
            }
            Ok(OptInBindStatus::Bound {
                domain,
                device_id: bound.device_id,
                client_id: source.client,
                adopted_from: bound.adopted_from,
                created: bound.created,
            })
        }
    }
}

/// Handles `window.call("account_settings_preview_opt_in")`: persists opt-in in
/// `wire/state.db` and, if enabled, immediately runs one opt-in subscribe/bind
/// step (never applying `settings_values`); if disabled, releases the explicit
/// `settings_owner` subscription on the personal domain replica.
///
/// Callers must hold `WindowHost::opt_in_gate`.
pub fn set_opt_in(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    ask: OptInAsk,
    now_ms: i64,
    subject_reader: Option<&SubjectReader>,
) -> Result<OptInAnswer, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let machine = validate_machine_fingerprint(ask.machine.as_deref())?;
    let subject = validate_subject_hash(ask.subject.as_deref())?;
    let effective_subject = if ask.enabled {
        // Validate identity path (no symlink) before persisting opt-in.
        let _ = read_device_id_nofollow(data_dir)?;
        // Enforce strict principal binding AND active pairing ownership before
        // persisting opt-in (Round 9, P0 #1):
        // - `SignedIn(cur)` requires caller `subject == Some(cur)` AND either
        //   `VerifiedOidc { cur }` or `Unpaired` (with no personal domain open).
        // - `NoAccountConfigured` requires caller `subject == None` AND either
        //   `Manual { server, actor_id }` (binding consent to
        //   `preview_manual_subject_hash(server, actor_id)`) or `Unpaired`.
        //   Legacy `UnverifiedOidc` and `VerifiedOidc` pairings are ALWAYS
        //   refused under `NoAccountConfigured`.
        // - `SignedOut` is always refused.
        let verified_principal = match subject_reader {
            Some(reader) => match reader() {
                Ok(AccountPrincipalState::NoAccountConfigured) => {
                    if subject.is_some() {
                        return Err(
                            "signed-in account changed before settings preview opt-in completed; try again"
                                .to_owned(),
                        );
                    }
                    AccountPrincipalState::NoAccountConfigured
                }
                Ok(AccountPrincipalState::SignedOut) => {
                    return Err(
                        "Sign in to your account before enabling account settings preview."
                            .to_owned(),
                    );
                }
                Ok(AccountPrincipalState::SignedIn(cur)) => {
                    if subject.as_deref() != Some(cur.as_str()) {
                        return Err(
                            "signed-in account changed before settings preview opt-in completed; try again"
                                .to_owned(),
                        );
                    }
                    AccountPrincipalState::SignedIn(cur)
                }
                Err(()) => {
                    return Err(
                        "could not verify the signed-in account before enabling settings preview"
                            .to_owned(),
                    );
                }
            },
            None => {
                if subject.is_some() {
                    return Err(
                        "could not verify the signed-in account before enabling settings preview"
                            .to_owned(),
                    );
                }
                AccountPrincipalState::NoAccountConfigured
            }
        };
        let ownership = hq.pairing_ownership();
        match &verified_principal {
            AccountPrincipalState::NoAccountConfigured => {
                match expected_subject_for_pairing(&verified_principal, &ownership) {
                    Some(bound_subject) => bound_subject,
                    None => {
                        return Err(
                            "this device's agents server is paired to an account; forget this server or sign in before enabling settings preview"
                                .to_owned(),
                        );
                    }
                }
            }
            AccountPrincipalState::SignedIn(cur) => match &ownership {
                keeper_hq_client::PairingOwnership::VerifiedOidc { subject_hash }
                    if subject_hash == cur =>
                {
                    Some(cur.clone())
                }
                keeper_hq_client::PairingOwnership::Unpaired if personal_domain(hq).is_none() => {
                    Some(cur.clone())
                }
                _ => {
                    return Err(
                        "this device's agents server is not signed in as the current account yet; wait for sign-in to finish and try again"
                            .to_owned(),
                    );
                }
            },
            AccountPrincipalState::SignedOut => {
                return Err(
                    "Sign in to your account before enabling account settings preview.".to_owned(),
                );
            }
        }
    } else {
        None
    };
    store
        .set_account_settings_preview_opt_in_for_subject(
            ask.enabled,
            machine.as_deref(),
            effective_subject.as_deref(),
        )
        .map_err(|error| error.to_string())?;
    if !ask.enabled {
        unsubscribe_settings_owner(hq)?;
        // Never return a cached or disqualified binding on opt-out (P0 #2).
        return Ok(OptInAnswer {
            opted_in: false,
            bound_device_id: None,
            status: OptInBindStatus::NotOptedIn,
        });
    }
    let status = try_opt_in_bind(hq, store, data_dir, now_ms, true, subject_reader)?;
    let bound_device_id = match &status {
        OptInBindStatus::Bound { device_id, .. } => Some(device_id.clone()),
        _ => store
            .try_account_settings_bound_device_id()
            .map_err(|error| error.to_string())?,
    };
    Ok(OptInAnswer {
        opted_in: true,
        bound_device_id,
        status,
    })
}

/// Clears per-account Story S2 preview state (`opt_in`, `machine`, and
/// `bound_device_id`) in `wire/state.db` and releases `settings_owner` when an
/// account is forgotten or replaced so the next person starts unopted with no
/// stale binding or subject-derived fingerprint.
///
/// Callers must hold `WindowHost::opt_in_gate`.
pub fn forget_preview_state(hq: &Hq, store: &StateStore, data_dir: &Path) -> Result<(), String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    store
        .clear_account_settings_preview_state()
        .map_err(|error| error.to_string())?;
    unsubscribe_settings_owner(hq)
}

/// Handles `window.call("account_settings_preview")`: reads strictly from
/// already-open `store` (`wire/state.db`) and `hq` (`Replica`) handles with
/// ZERO file copies, ZERO mutations, ZERO `keeper.db` opens, and ZERO
/// `settings_values` applications.
pub fn preview_live(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    ask: AccountSettingsPreviewAsk,
    subject_reader: Option<&SubjectReader>,
) -> Result<AccountSettingsPreviewAnswer, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }

    // Capture a consistent epoch + principal snapshot BEFORE inspecting local
    // or replica state so any concurrent sign-out, forget, lock, or pairing
    // replacement mid-preview discards stale results (Round 9, P0 #2).
    let epoch_before = (
        crate::state::preview_consent_generation(),
        keeper_keyed::transition_count(),
        hq.pairing_generation(),
    );
    let principal_before = read_current_principal(subject_reader);
    let opted_in = effective_opt_in_for_hq(hq, store, subject_reader)?;
    let cached_bound_id = if opted_in {
        store
            .try_account_settings_bound_device_id()
            .map_err(|error| error.to_string())?
    } else {
        None
    };

    let daemon_agents_migrated = store.migrated_agents().map_err(|error| error.to_string())?
        || store.daemon_mode() == DaemonMode::Daemon;
    let mut daemon_settings = BTreeMap::new();
    for (key, value) in store.agent_settings() {
        if let Some(value) = value {
            daemon_settings.insert(key.to_owned(), value);
        }
    }
    if let Some(mode) = store
        .get("daemon.mode")
        .map_err(|error| error.to_string())?
    {
        daemon_settings.insert("daemon.mode".to_owned(), mode);
    }

    let mut file_layer_pins = ask.local.file_layer_pins;
    if ask.local.file_layers_inspected {
        // Fill in any daemon-known file/drive layer overrides not already
        // shadowed by a higher tier reported by the window.
        for (key, source) in keeper_core::config::overrides() {
            file_layer_pins
                .entry(key)
                .or_insert_with(|| source.tier.label().to_owned());
        }
    }

    // Always validate and read `settings-device-id` atomically without
    // following symlinks (NEVER call `identity::device_id`, which creates
    // `settings-device-id` on disk!).
    let read_only_file_id = read_device_id_nofollow(data_dir)?;

    // When effective consent is false (unopted, opted-out, or disqualified by
    // a subject mismatch / configured account), produce a strictly local-only
    // report: NEVER inspect the personal domain replica and NEVER expose a
    // previous person's account records, client ID, or bound device ID.
    let (client_id, replica_snapshot) = if opted_in {
        match personal_domain(hq).and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d))) {
            Some(link) => {
                let client_id = Some(link.source.client.clone());
                let snap = inspect_open_replica(&link.source).map_err(|error| error.to_string())?;
                (client_id, snap)
            }
            None => (
                None,
                ReplicaSnapshot {
                    account_state: AccountState::UnknownNotSynced(
                        "no personal domain is open on this device yet".to_owned(),
                    ),
                    records: Vec::new(),
                    bound_devices: BTreeMap::new(),
                },
            ),
        }
    } else {
        (
            None,
            ReplicaSnapshot {
                account_state: AccountState::UnknownNotSynced(
                    "account settings preview is not enabled for the current account on this device"
                        .to_owned(),
                ),
                records: Vec::new(),
                bound_devices: BTreeMap::new(),
            },
        )
    };

    let bound_for_client = client_id.as_deref().and_then(|cid| {
        replica_snapshot
            .bound_devices
            .iter()
            .find_map(|(did, row_cid)| (row_cid == cid).then(|| did.clone()))
    });
    // Never trust unverified `ask.local.device_id` (such as a legacy
    // `account.<id>.device_id` row left across sign-out or crash): resolve the
    // preview device ID strictly from the active pairing's replica binding,
    // subject-verified `cached_bound_id`, or this install's neutral
    // `settings-device-id` file (Round 11, Finding #1).
    let _ = ask.local.device_id;
    let device_id = if !opted_in {
        read_only_file_id
    } else if matches!(replica_snapshot.account_state, AccountState::Synced) {
        bound_for_client
            .clone()
            .or_else(|| cached_bound_id.clone())
            .or(read_only_file_id)
    } else {
        cached_bound_id.clone().or(read_only_file_id)
    };

    let store_divergences = compute_store_divergences(&ask.local.keeper_settings, &daemon_settings);

    let mut local = LocalSnapshot {
        keeper_settings: ask.local.keeper_settings,
        daemon_settings,
        daemon_agents_migrated,
        pending_changed: ask.local.pending_changed,
        synced_base: ask.local.synced_base,
        file_layer_pins,
        file_layers_inspected: ask.local.file_layers_inspected,
        catalog_translated: ask.local.catalog_translated,
        untranslated_local_keys: ask.local.untranslated_local_keys,
        untranslated_remote_keys: BTreeSet::new(),
        device_id,
        client_id,
        moved: ask.local.moved,
        restored: ask.local.restored,
        store_divergences,
    };

    if let Some(catalog_inputs) = ask.local.catalog {
        let mut catalog = catalog_inputs.to_catalog();
        if !opted_in {
            // When effective consent is false, leave replica-backed drive
            // references unknown so local vault IDs never resolve through
            // another pairing's open `files_head` rows (Round 10, P0 #2).
            catalog.files_drives = None;
        } else if catalog.files_drives.is_none() {
            catalog.files_drives = open_files_references(hq);
        }
        let adapter = CoreCatalogTranslate(&catalog);
        if !local.catalog_translated {
            translate_local_with_catalog(&mut local, &adapter);
        }
        mark_unresolved_remote_with_catalog(&mut local, &replica_snapshot, &adapter);
    }

    let report = diff_snapshot(&local, &replica_snapshot, ask.policy, ask.redaction);
    let table = report.render_table(false);
    let bound_device_id = if !opted_in {
        None
    } else if matches!(replica_snapshot.account_state, AccountState::Synced) {
        bound_for_client
    } else {
        cached_bound_id
    };

    // Validate consistent lock, consent, pairing, and principal state BEFORE
    // publishing preview results; discard any stale snapshot (Round 9, P0 #2).
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let epoch_after = (
        crate::state::preview_consent_generation(),
        keeper_keyed::transition_count(),
        hq.pairing_generation(),
    );
    let principal_after = read_current_principal(subject_reader);
    let opted_in_after = effective_opt_in_for_hq(hq, store, subject_reader)?;
    if epoch_after != epoch_before
        || principal_after != principal_before
        || opted_in_after != opted_in
    {
        return Err(
            "account or consent state changed while building settings preview; try again"
                .to_owned(),
        );
    }

    Ok(AccountSettingsPreviewAnswer {
        opted_in,
        bound_device_id,
        report,
        table,
    })
}

/// Checks whether the personal domain replica still holds `settings_owner` and
/// binds `source.client` to `expected_device_id`. Used by [`follow_opt_in`] on
/// `hq_changes` so binding loss or reassignment never goes unnoticed.
fn live_binding_matches(
    hq: &Hq,
    domain: &str,
    expected_actor: &str,
    expected_client: &str,
    expected_device_id: &str,
) -> bool {
    let Some(link) = hq.domain_link(domain) else {
        return false;
    };
    if link.source.actor != expected_actor || link.source.client != expected_client {
        return false;
    }
    let Ok(granted) = link.source.replica.granted(VALUES, "settings_owner") else {
        return false;
    };
    if !granted.iter().any(|owner| owner == expected_actor) {
        return false;
    }
    device::devices(link.source.replica.as_ref(), expected_actor)
        .ok()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row.client_id == expected_client && row.device_id == expected_device_id)
        })
}

/// Background follower spawned by `keeperd` when `Hq` is present: watches
/// domain changes, replica changes, and `wire/state.db` opt-in flips. Only
/// subscribes `settings_owner` and binds `settings_devices` while explicitly
/// opted in AND [`may_work_now`] is `true`, serialized under `opt_in_gate`
/// against [`set_opt_in`]. Applies ZERO `settings_values`.
pub async fn follow_opt_in(
    hq: Arc<Hq>,
    store: Arc<StateStore>,
    data_dir: PathBuf,
    opt_in_gate: Arc<tokio::sync::Mutex<()>>,
    subject_reader: Option<SubjectReader>,
    mut quit: watch::Receiver<bool>,
) {
    let mut domains = hq.domains();
    let mut hq_changes = hq.changes();
    let mut store_changes = store.changes();
    let mut nudged: Option<(String, String, String)> = None;
    let mut bound_ok: Option<(String, String, String, String)> = None;
    let mut unsubscribed_when_off: Option<(String, String, String)> = None;

    loop {
        domains.borrow_and_update();
        hq_changes.borrow_and_update();
        store_changes.borrow_and_update();
        if *quit.borrow() {
            return;
        }

        let guard = Arc::clone(&opt_in_gate).lock_owned().await;
        let opt_in_decision = if !may_work_now(&data_dir) {
            None
        } else {
            match effective_opt_in_for_hq(&hq, &store, subject_reader.as_ref()) {
                Ok(allowed) => Some(allowed),
                Err(error) => {
                    tracing::warn!(
                        target: "keeper::daemon",
                        %error,
                        "settings preview: wire/state.db read failed in follower; staying idle"
                    );
                    None
                }
            }
        };
        if opt_in_decision.is_none() {
            nudged = None;
            bound_ok = None;
            unsubscribed_when_off = None;
            drop(guard);
        } else if opt_in_decision == Some(false) {
            nudged = None;
            bound_ok = None;
            // Ensure any personal domain that opened after opt-out (or whose
            // replica still reports `settings_owner` granted) releases its
            // explicit `settings_owner` subscription.
            let key = personal_domain(&hq).and_then(|d| {
                hq.domain_link(&d)
                    .or_else(|| hq.domain_here(&d))
                    .map(|link| (d, link.source.actor, link.source.client))
            });
            if let Some(cur_key) = key {
                let hq_step = Arc::clone(&hq);
                let already_done = unsubscribed_when_off.as_ref() == Some(&cur_key);
                let result = tokio::task::spawn_blocking(move || {
                    let _held = guard;
                    if already_done {
                        let still_granted = personal_domain(&hq_step)
                            .and_then(|d| {
                                hq_step.domain_link(&d).or_else(|| hq_step.domain_here(&d))
                            })
                            .is_some_and(|link| {
                                link.source
                                    .replica
                                    .granted(VALUES, "settings_owner")
                                    .is_ok_and(|owners| {
                                        owners.iter().any(|owner| owner == &link.source.actor)
                                    })
                            });
                        if !still_granted {
                            return Ok(());
                        }
                    }
                    unsubscribe_settings_owner(&hq_step)
                })
                .await;
                match result {
                    Ok(Ok(())) => unsubscribed_when_off = Some(cur_key),
                    Ok(Err(error)) => {
                        unsubscribed_when_off = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %error,
                            "settings preview: could not unsubscribe settings_owner while opted out"
                        );
                    }
                    Err(join) => {
                        unsubscribed_when_off = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %join,
                            "settings preview: unsubscribe task aborted"
                        );
                    }
                }
            } else {
                drop(guard);
            }
        } else if let Some(domain) = personal_domain(&hq) {
            unsubscribed_when_off = None;
            let link_key = hq
                .domain_link(&domain)
                .map(|link| (domain.clone(), link.source.actor, link.source.client));
            if let Some(key) = link_key {
                let prev_bound = bound_ok.clone();
                let should_nudge_if_unbound = nudged.as_ref() != Some(&key);
                let hq_step = Arc::clone(&hq);
                let store_step = Arc::clone(&store);
                let dir_step = data_dir.clone();
                let key_step = key.clone();
                let reader_step = subject_reader.clone();
                let now_ms = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
                let result = tokio::task::spawn_blocking(move || {
                    let _held = guard;
                    // Verify existing binding on the blocking thread so zero
                    // synchronous SQLite queries run on the async executor.
                    let still_bound = prev_bound.as_ref().is_some_and(|(d, a, c, dev_id)| {
                        *d == key_step.0
                            && *a == key_step.1
                            && *c == key_step.2
                            && store_step.account_settings_bound_device_id().as_deref()
                                == Some(dev_id.as_str())
                            && live_binding_matches(&hq_step, d, a, c, dev_id)
                    });
                    if still_bound {
                        return Ok(None);
                    }
                    let should_nudge = should_nudge_if_unbound || prev_bound.is_some();
                    try_opt_in_bind(
                        &hq_step,
                        &store_step,
                        &dir_step,
                        now_ms,
                        should_nudge,
                        reader_step.as_ref(),
                    )
                    .map(Some)
                })
                .await;
                match result {
                    Ok(Ok(None)) => {}
                    Ok(Ok(Some(OptInBindStatus::WaitingForGrant { .. }))) => {
                        nudged = Some(key);
                        bound_ok = None;
                    }
                    Ok(Ok(Some(OptInBindStatus::Bound { device_id, .. }))) => {
                        nudged = Some(key.clone());
                        bound_ok = Some((key.0, key.1, key.2, device_id));
                    }
                    Ok(Ok(Some(
                        OptInBindStatus::NotOptedIn | OptInBindStatus::WaitingForPersonalDomain,
                    ))) => {
                        nudged = None;
                        bound_ok = None;
                    }
                    Ok(Err(error)) => {
                        bound_ok = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %error,
                            "settings preview: opt-in bind step did not finish"
                        );
                    }
                    Err(join) => {
                        bound_ok = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %join,
                            "settings preview: opt-in bind task aborted"
                        );
                    }
                }
            } else {
                nudged = None;
                bound_ok = None;
                drop(guard);
            }
        } else {
            nudged = None;
            bound_ok = None;
            unsubscribed_when_off = None;
            drop(guard);
        }

        tokio::select! {
            _ = quit.wait_for(|done| *done) => return,
            changed = domains.changed() => {
                if changed.is_err() {
                    return;
                }
                bound_ok = None;
                unsubscribed_when_off = None;
            }
            changed = hq_changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            changed = store_changes.changed() => {
                if changed.is_err() {
                    return;
                }
                bound_ok = None;
                unsubscribed_when_off = None;
            }
        }
    }
}

/// Prefix for sync drive credential source keys in the settings table.
const SYNC_CREDENTIAL: &str = "sync.credential_source.";

/// Prefix for bot provider credential source keys in the settings table.
const BOTS_CREDENTIAL: &str = "bots.provider_credential_source.";

/// [`Translate`] adapter over `keeper-core`'s [`Catalog`] used inside `keeperd`
/// for live local/remote catalog translation (identical to the window's
/// `account_settings::RecordCatalog`).
struct CoreCatalogTranslate<'a>(&'a Catalog);

impl Translate for CoreCatalogTranslate<'_> {
    fn record_value(&self, key: &str, stored: &str) -> Option<String> {
        if key.starts_with(SYNC_CREDENTIAL) || key.starts_with(BOTS_CREDENTIAL) {
            if stored.starts_with("account") {
                Some("account".to_owned())
            } else if matches!(stored, "own" | "none") {
                Some(stored.to_owned())
            } else {
                None
            }
        } else {
            settings_sync::to_portable(key, stored, self.0)
        }
    }

    fn stored_value(&self, key: &str, value: &str) -> Option<String> {
        settings_sync::from_portable(key, value, self.0)
    }

    fn record_key(&self, stored_key: &str) -> Option<String> {
        if let Some(profile_id) = stored_key.strip_prefix(SYNC_CREDENTIAL) {
            let reference = self.0.drive_reference(profile_id)?;
            Some(format!("{SYNC_CREDENTIAL}{reference}"))
        } else if let Some(provider_id) = stored_key.strip_prefix(BOTS_CREDENTIAL) {
            let reference = self
                .0
                .providers
                .iter()
                .find_map(|(id, provider)| (id == provider_id).then(|| provider.reference()))?;
            Some(format!("{BOTS_CREDENTIAL}{reference}"))
        } else {
            Some(stored_key.to_owned())
        }
    }

    fn stored_key(&self, record_key: &str) -> Option<String> {
        settings_sync::stored_key(record_key, self.0)
    }
}
