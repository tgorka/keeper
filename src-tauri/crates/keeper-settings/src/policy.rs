//! Pure, I/O-free account settings sync policy, fail-closed value decoder,
//! trusted-base / deletion planner, and redacted dry-run diff engine.
//!
//! Every travelling key in [`Travel::contract()`] is classified exhaustively
//! (allowlist-only), every record is validated for scope via
//! [`keeper_settings_api::record::classify`], every value is shape-checked
//! fail-closed using the real getter defaults and parsing rules, `protection.*`
//! is hard-refused with one sentence, and all secrets (and by default
//! addresses, offers, and reference identifiers) are strictly redacted with
//! control-character escaping.
//!
//! This module performs **zero** filesystem or database I/O so it can be shared
//! directly by the offline CLI preview ([`crate::preview`]), live in-process
//! daemon previews (Story S2), and the unified settings sync host (Story S3).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use keeper_settings_api::credential::{check_value, credential_shaped, is_credential_choice};
use keeper_settings_api::keys::{self, Shape};
use keeper_settings_api::record::{classify, parse_key, Device, RecordKey};
use keeper_settings_api::travel::{Settable, Travel, TravelClass};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Plain sentence returned whenever a `protection.*` key appears in account
/// settings sync, regardless of conflict policy.
pub const PROTECTION_REFUSAL: &str =
    "Protection settings use their own channel and never travel through account settings sync.";

/// Plain sentence returned when an unknown key (outside [`Travel::contract()`])
/// appears in account records.
pub const UNKNOWN_KEY_REFUSAL: &str =
    "Unknown setting key; only keys allowlisted in the travel contract are accepted.";

/// Plain sentence returned when a `TravelClass::Never` or daemon-local key
/// appears in account records.
pub const NEVER_TRAVELS_REFUSAL: &str =
    "This key is local to one device and is refused from account settings sync.";

/// Plain sentence returned when a record's `(device, key)` violates the travel
/// contract's scope rule (e.g., a `ThisDevice` key written under `*`).
pub const WRONG_SCOPE_REFUSAL: &str =
    "This record is scoped to the wrong layer (person vs device) and is refused.";

/// Plain sentence returned when an account value fails exact `Shape` literal
/// validation (preventing fail-open getter interpretation).
pub const MALFORMED_VALUE_REFUSAL: &str =
    "Value is not a valid literal for this setting's shape; refused to prevent fail-open interpretation.";

/// Plain sentence returned for protocol-managed keys owned by `retire.rs`.
pub const MANAGED_PROTOCOL_NOTE: &str =
    "Managed by the retirement protocol (retire.rs), not generic preference sync.";

/// Plain sentence returned when a `notes.embedding_model` value would start
/// meaning indexing on this device.
pub const EMBEDDING_APPROVAL_NOTE: &str = "Needs explicit confirmation on this device and the private-notes exclusion guard before semantic indexing may start.";

/// Keys that live in `wire/state.db` in daemon mode.
pub const DAEMON_AGENT_KEYS: &[&str] = &[
    "agents.server_url",
    "agents.default",
    "agents.view_mode",
    "device.name",
    "ui.default_agent_chooser_dismissed",
];

/// Keys that are always device-local even outside `settings.travel.json`.
const EXTRA_LOCAL_ONLY_KEYS: &[&str] = &[
    "daemon.mode",
    "settings-device-id",
    "account.settings_preview_opt_in",
    "account.settings_preview_machine",
    "account.settings_bound_device_id",
];

/// Substrings indicating a key name may hold credential/protection material
/// that must never be echoed verbatim.
const SECRET_KEY_FRAGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passphrase",
    "api_key",
    "apikey",
    "private_key",
    "keychain",
    "credential",
    "kseal",
    "latch",
];

/// Keys whose local stored representation uses machine-local IDs (provider ID,
/// vault ID, drive profile ID) while account records carry portable references.
const CATALOG_TRANSLATED_KEYS: &[&str] = &[
    "notes.embedding_model",
    "notes.active_vault",
    "tasks.ledger_vault",
    "recording.destination_profile_id",
];

/// Keys whose local stored prefix uses machine-local IDs while account records
/// carry portable references.
const CATALOG_TRANSLATED_FAMILIES: &[&str] = &[
    "bots.provider_credential_source.",
    "sync.credential_source.",
];

/// Keys that carry URLs, filesystem paths, or structured endpoints that are
/// hidden in [`RedactionMode::Strict`] and shown only on the owner's screen.
const ADDRESS_OR_PATH_KEYS: &[&str] = &[
    "agents.server_url",
    "push.gateway_url",
    "notes.embedding_model",
    "recording.destination_dir",
    "recording.destination_profile_id",
    "sync.git_path",
    "sync.drive_folder",
    "notes.active_vault",
    "tasks.ledger_vault",
];

/// Controls how non-secret values are rendered in preview output.
///
/// Secrets (values matching [`credential_shaped`] or secret-named keys) AND
/// values of refused (`Protection`, `Unknown`, `LocalOnly`) keys are **always**
/// redacted in every mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionMode {
    /// Default safe mode for logs, reports, and terminal sharing: hides secrets
    /// AND redacts URLs, filesystem paths, offer payloads, and reference
    /// segments inside keys.
    #[default]
    Strict,
    /// Owner's local screen only (`--show-addresses`): shows non-secret URLs,
    /// paths, and offer references while STILL strictly redacting all secrets
    /// and all refused (`protection.*` / unknown / local-only) values.
    OwnerScreen,
}

/// First-sync conflict policy evaluated by the dry-run preview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstSyncPolicy {
    /// Recommended default: account records win only for safe preferences where
    /// the device has a trusted per-key base matching its current local value
    /// (or has no local value and no pending deletion); any differing local
    /// value without a trusted base (whether moved or not!), any pending edit
    /// or deletion, and any live split-store drift are flagged as
    /// [`DiffOutcome::ConflictNeedsChoice`]. Consents and active-work keys are
    /// never auto-enabled.
    #[default]
    AccountWinsDefault,
    /// Legacy `moved::sync` behaviour: pending local edits/deletions in
    /// `account.<id>.changed` overwrite newer account records. Included so the
    /// preview exposes this hazard explicitly.
    LocalPendingWins,
    /// Explicit "take account values" choice: prefers account over local
    /// pending edits for safe preferences, while STILL hard-refusing
    /// `protection.*`, refusing malformed values, and holding consents and
    /// active-work keys for explicit confirmation.
    AccountWinsAll,
}

/// Whether the replica provided a confirmed, synced `settings_owner` pull.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    /// The replica has an active, pulled `settings_owner` unit for this actor.
    Synced,
    /// No replica was supplied, or the replica has not granted/pulled
    /// `settings_owner` yet. Rollout approval MUST NOT be taken from this run.
    UnknownNotSynced(String),
}

/// Safety classification of a setting key or record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCategory {
    /// Ordinary allowlisted preference that can sync cleanly.
    SafePreference,
    /// Consent or privacy-posture switch: never auto-weakened.
    Consent,
    /// Triggers background indexing, egress, transcription, capture shortcuts,
    /// executable paths, token routing, or sensor capture: waits for explicit
    /// human confirmation on this device.
    ActiveWork,
    /// Protocol-managed state (e.g. `drives.retired`, `drives.retired.ack` owned
    /// by `retire.rs`), never synced by generic preference sync.
    ManagedProtocol,
    /// Person-wide offer (`offer:drive:*`, `offer:provider:*`, `offer:matrix:*`).
    Offer,
    /// Device-scoped drive roles (`roles:drive:*`).
    DriveRoles,
    /// `protection.*` namespace: strictly forbidden on account settings sync.
    Protection,
    /// Device-local key (`TravelClass::Never`, `daemon.mode`, `settings-device-id`).
    LocalOnly,
    /// Key not present in [`Travel::contract()`].
    Unknown,
}

/// Scope of the setting record in the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordScope {
    /// Person-wide preference (`*`).
    EveryDevice,
    /// Device-scoped preference (`<device_id>`).
    ThisDevice,
    /// Person-wide pin (`*/pin:<key>`).
    PersonPin,
    /// Device-scoped pin (`<device_id>/pin:<key>`).
    DevicePin,
    /// Person-wide offer (`*/offer:<kind>:<ref>`).
    Offer,
    /// Device-scoped drive roles (`<device_id>/roles:drive:<ref>`).
    DriveRoles,
    /// Local-only or refused scope.
    LocalOnly,
}

/// What enabling account settings sync would do for one key under the chosen
/// policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffOutcome {
    /// Effective value already matches on this device and on the account; no
    /// write needed.
    Unchanged,
    /// Would apply the account value to this device (safe preference or
    /// verified privacy-tightening / disabling change).
    WouldApplyFromAccount,
    /// Would push this device's pending local change to the account.
    WouldPushToAccount,
    /// Would delete the account record because of a pending local deletion
    /// (legacy `LocalPendingWins` hazard).
    WouldDeleteOnAccount,
    /// Would clear the local value because the key was deleted on the account
    /// since the trusted base and unchanged locally.
    WouldDeleteLocally,
    /// Local value exists only here (not marked pending, absent on account);
    /// would stay local until edited or explicitly seeded.
    LocalOnlyUnpublished,
    /// Both sides disagree without a safe automatic winner (pending local edit
    /// or deletion vs account, no trusted per-key base, local edit vs remote
    /// deletion, or live split-store drift); requires human choice on first
    /// sync.
    ConflictNeedsChoice,
    /// Blocked because applying the account value would enable a consent or
    /// weaken privacy on this device.
    BlockedConsent,
    /// Held for explicit human confirmation on this device (active work,
    /// egress, capture shortcuts, credential routing, unverified blob, blank
    /// model/server reset, or untranslated catalog ID).
    RequiresApproval,
    /// Account offer would be surfaced for explicit confirmation (never
    /// auto-joined).
    WouldSurfaceOffer,
    /// Managed by a dedicated protocol (`retire.rs`) rather than generic sync.
    ManagedElsewhere,
    /// Refused by allowlist, scope check, `Shape` literal validation, or the
    /// `protection.*` firewall.
    Refused,
}

/// One account record read from `settings_values`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    pub device: Device,
    pub key: String,
    /// Inline value when present; `None` when stored as a blob.
    pub value: Option<String>,
    /// True when the row stores its payload in `value_blob` instead of inline
    /// text. Blobs are never compared as literal strings offline.
    pub is_blob: bool,
    pub updated_by_client: String,
    pub updated_at_ms: i64,
    pub revision: i64,
}

impl AccountRecord {
    /// Convenience constructor for an inline text record.
    #[must_use]
    pub fn inline(
        device: Device,
        key: impl Into<String>,
        value: impl Into<String>,
        updated_by_client: impl Into<String>,
        updated_at_ms: i64,
        revision: i64,
    ) -> Self {
        Self {
            device,
            key: key.into(),
            value: Some(value.into()),
            is_blob: false,
            updated_by_client: updated_by_client.into(),
            updated_at_ms,
            revision,
        }
    }

    /// Convenience constructor for a blob-backed record.
    #[must_use]
    pub fn blob(
        device: Device,
        key: impl Into<String>,
        updated_by_client: impl Into<String>,
        updated_at_ms: i64,
        revision: i64,
    ) -> Self {
        Self {
            device,
            key: key.into(),
            value: None,
            is_blob: true,
            updated_by_client: updated_by_client.into(),
            updated_at_ms,
            revision,
        }
    }
}

/// Result of reading a replica file read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaSnapshot {
    pub account_state: AccountState,
    pub records: Vec<AccountRecord>,
    /// `device_id -> client_id` bindings present in `settings_devices` for this
    /// actor (matches `arrivals.rs:88` so reinstall/client adoption mismatches
    /// are surfaced).
    pub bound_devices: BTreeMap<String, String>,
}

/// Binding status of this device in `settings_devices` (mirrors `arrivals.rs:88`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceBindingStatus {
    /// Both `device_id` and `client_id` match `settings_devices`.
    BoundVerified,
    /// `device_id` appears in `settings_devices`, but local `client_id` was not
    /// supplied offline to verify against the row's `client_id`.
    BoundClientUnverified,
    /// `device_id` is bound to a different `client_id` in `settings_devices`
    /// (e.g., adopted by another client; `arrivals_read` will refuse).
    BoundToDifferentClient,
    /// `device_id` is missing from `settings_devices`.
    Unbound,
    /// Account state is unknown/unpulled or `settings_devices` was not supplied.
    Unknown,
}

/// Snapshot of local device state collected strictly read-only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalSnapshot {
    /// Rows from `keeper.db`'s `settings` table.
    pub keeper_settings: BTreeMap<String, String>,
    /// Rows from `wire/state.db`'s `settings` table (daemon mode).
    pub daemon_settings: BTreeMap<String, String>,
    /// Whether `wire/state.db` is authoritative for `DAEMON_AGENT_KEYS`
    /// (`meta.migrated_agents` is set or `daemon.mode == "daemon"`), including
    /// explicit absence (deletions) so stale `keeper.db` rows are never
    /// resurrected.
    pub daemon_agents_migrated: bool,
    /// Keys recorded in `account.<id>.changed` (unflushed local edits or
    /// deletions).
    pub pending_changed: BTreeSet<String>,
    /// Trusted last-synced per-key base values, when available.
    pub synced_base: BTreeMap<String, String>,
    /// Effective file/drive layer overrides currently pinning keys locally
    /// (`key -> tier label`), surfaced so preview notes shadowed preferences.
    pub file_layer_pins: BTreeMap<String, String>,
    /// Whether local file layers (`~/.keeper/keeper*.toml`,
    /// `settings/keeper.toml`) were actually loaded into `file_layer_pins`.
    pub file_layers_inspected: bool,
    /// Whether machine-local catalog keys/values in `keeper_settings`,
    /// `pending_changed`, and `synced_base` have been translated to portable
    /// references using a live [`crate::Translate`] (`RecordCatalog`).
    pub catalog_translated: bool,
    /// Bare catalog-translated keys whose local stored key or value could not
    /// be translated into a portable reference by the live catalog (so raw
    /// machine-local IDs are never compared directly against account records).
    pub untranslated_local_keys: BTreeSet<String>,
    /// Bare catalog-translated keys whose remote account reference could not
    /// resolve to a local drive/provider on this device in the live catalog.
    pub untranslated_remote_keys: BTreeSet<String>,
    /// Effective device ID (`account.<id>.device_id`, `settings-device-id`, or
    /// legacy `sync.db` device row), if known.
    pub device_id: Option<String>,
    /// Optional local Syncular `client_id` (for full `(device_id, client_id)`
    /// binding verification against `settings_devices`).
    pub client_id: Option<String>,
    /// Whether `account.<id>.moved` is `"1"`.
    pub moved: bool,
    /// Whether `account.<id>.restored` is `"1"`.
    pub restored: bool,
    /// Keys where `keeper.db` and `wire/state.db` currently disagree.
    pub store_divergences: BTreeMap<String, (Option<String>, Option<String>)>,
}

/// One redacted row in the dry-run diff report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffEntry {
    /// Redacted & control-character-escaped key label.
    pub key: String,
    pub scope: RecordScope,
    pub category: KeyCategory,
    /// Redacted & escaped representation of this device's current value.
    pub value_here: String,
    /// Redacted & escaped representation of the account record's value.
    pub value_on_account: String,
    pub outcome: DiffOutcome,
    /// Plain-language explanation of what would happen and why.
    pub reason: String,
    /// Whether this key was in `account.<id>.changed` or diverged between
    /// `keeper.db` and `wire/state.db`.
    pub local_pending: bool,
    /// Whether this key currently disagrees between `keeper.db` and
    /// `wire/state.db`.
    pub split_store_drift: bool,
    /// Present when a higher-precedence local file layer or account pin shadows
    /// this key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<String>,
}

/// How [`DiffEntry::shadowed_by`] begins where a settings file decides the key.
const FILE_LAYER: &str = "local file layer";

impl DiffEntry {
    /// Whether a settings file decides this key, and not a pin of the account.
    #[must_use]
    pub fn by_a_file(&self) -> bool {
        self.shadowed_by
            .as_deref()
            .is_some_and(|by| by.starts_with(FILE_LAYER))
    }
}

/// Full dry-run preview report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewReport {
    pub account_state: AccountState,
    pub policy: FirstSyncPolicy,
    pub redaction: RedactionMode,
    pub device_id: Option<String>,
    /// Binding status of `(device_id, client_id)` in `settings_devices` on a
    /// synced replica (matches `arrivals.rs:88`).
    pub device_binding: DeviceBindingStatus,
    /// Whether local file layers (`~/.keeper/keeper*.toml`,
    /// `settings/keeper.toml`) were inspected during this preview.
    pub file_layers_inspected: bool,
    pub moved: bool,
    pub restored: bool,
    pub local_only_skipped: usize,
    /// Count of account records belonging to other device IDs, keyed by
    /// redacted device marker (`other-device-1`, etc. in Strict; device ID in
    /// OwnerScreen).
    pub other_device_records_skipped: BTreeMap<String, usize>,
    pub entries: Vec<DiffEntry>,
}

impl PreviewReport {
    /// Counts how many entries fall into each [`DiffOutcome`].
    #[must_use]
    pub fn summary_counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for entry in &self.entries {
            *counts.entry(outcome_label(&entry.outcome)).or_insert(0) += 1;
        }
        counts
    }

    /// Formats a compact, control-character-safe plain-text table suitable for
    /// terminal inspection.
    #[must_use]
    pub fn render_table(&self, include_unchanged: bool) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Account settings sync dry-run preview (read-only; policy={:?}, redaction={:?})",
            self.policy, self.redaction
        );
        if let AccountState::UnknownNotSynced(why) = &self.account_state {
            let _ = writeln!(out, "ACCOUNT STATE UNKNOWN: {}", sanitize_text(why));
        }
        if !self.file_layers_inspected {
            let _ = writeln!(
                out,
                "NOTE: local file layers (~/.keeper/keeper*.toml, drive settings/keeper.toml) were not inspected in this run."
            );
        }
        match self.device_binding {
            DeviceBindingStatus::BoundVerified | DeviceBindingStatus::Unknown => {}
            DeviceBindingStatus::BoundClientUnverified => {
                let _ = writeln!(
                    out,
                    "NOTE: device_id appears in settings_devices, but client_id was not supplied (--client-id) so client binding was not verified offline."
                );
            }
            DeviceBindingStatus::BoundToDifferentClient => {
                let _ = writeln!(
                    out,
                    "WARNING: this device_id is bound to a different client_id in settings_devices (adopted by another client; arrivals_read will refuse)."
                );
            }
            DeviceBindingStatus::Unbound => {
                let _ = writeln!(
                    out,
                    "WARNING: this device_id is not bound in settings_devices (unbound daemon or reinstall mismatch; check skipped_other_devices)."
                );
            }
        }
        let other_total: usize = self.other_device_records_skipped.values().sum();
        let _ = writeln!(
            out,
            "device_id={} bound={} moved={} restored={} local_only_skipped={} other_device_records_skipped={}",
            self.device_id
                .as_deref()
                .map(sanitize_text)
                .as_deref()
                .unwrap_or("<unbound>"),
            match self.device_binding {
                DeviceBindingStatus::BoundVerified => "yes",
                DeviceBindingStatus::BoundClientUnverified => "device_only(client_unverified)",
                DeviceBindingStatus::BoundToDifferentClient => "WRONG_CLIENT",
                DeviceBindingStatus::Unbound => "NO",
                DeviceBindingStatus::Unknown => "unknown",
            },
            self.moved,
            self.restored,
            self.local_only_skipped,
            other_total,
        );
        if !self.other_device_records_skipped.is_empty() {
            let parts: Vec<String> = self
                .other_device_records_skipped
                .iter()
                .map(|(dev, n)| format!("{dev}:{n}"))
                .collect();
            let _ = writeln!(out, "skipped_other_devices={}", parts.join(", "));
        }
        let _ = writeln!(
            out,
            "{:<38} | {:<12} | {:<15} | {:<18} | {:<18} | {:<22} | reason",
            "key", "scope", "category", "value here", "value on account", "what would change"
        );
        let _ = writeln!(out, "{}", "-".repeat(154));
        for entry in &self.entries {
            if !include_unchanged && entry.outcome == DiffOutcome::Unchanged {
                continue;
            }
            let _ = writeln!(
                out,
                "{:<38} | {:<12} | {:<15} | {:<18} | {:<18} | {:<22} | {}",
                truncate(&entry.key, 38),
                scope_label(entry.scope),
                category_label(entry.category),
                truncate(&entry.value_here, 18),
                truncate(&entry.value_on_account, 18),
                outcome_label(&entry.outcome),
                entry.reason,
            );
        }
        out
    }
}

/// Exhaustive classification of every travelling entry in
/// [`Travel::contract()`] (all 65 `EveryDevice` + `ThisDevice` keys).
///
/// Returns `None` if a key is unknown or newly added to
/// `settings.travel.json` without a safety classification — caught immediately
/// by the exhaustive unit test!
#[must_use]
pub fn classify_travelling_bare(bare: &str) -> Option<KeyCategory> {
    if bare.starts_with("bots.provider_credential_source.")
        || bare.starts_with("sync.credential_source.")
    {
        return Some(KeyCategory::ActiveWork);
    }
    match bare {
        // Consents & privacy posture (never auto-weakened).
        "telemetry.diagnostics"
        | "telemetry.product_analytics"
        | "diagnostics.log_upload"
        | "update.auto"
        | "voice.wake_enabled"
        | "notify.previews_enabled"
        | "honor_remote_deletions"
        | "notes.include_private"
        | "incognito.global"
        | "sdk_encryption" => Some(KeyCategory::Consent),

        // Active work, remote egress, sensors, executables, capture hotkeys,
        // recording destination redirect, and voice routing/trigger.
        "notes.embedding_model"
        | "agents.server_url"
        | "push.gateway_url"
        | "transcription.after_recording"
        | "transcription.asr_model"
        | "transcription.diarization_model"
        | "transcription.smart_turn_model"
        | "transcription.vad_model"
        | "recording.microphone"
        | "recording.camera"
        | "recording.system_audio"
        | "recording.destination_dir"
        | "recording.destination_profile_id"
        | "sync.git_path"
        | "voice.target"
        | "voice.wake_phrase"
        | "hotkey.voice"
        | "hotkey.recording"
        | "debug.mode" => Some(KeyCategory::ActiveWork),

        // Dedicated protocol state owned by `retire.rs`.
        "drives.retired" | "drives.retired.ack" => Some(KeyCategory::ManagedProtocol),

        // Allowlisted safe preferences (UI/layout/formatting/non-capture
        // behaviour).
        "favorites_collapsed"
        | "agents.default"
        | "agents.view_mode"
        | "hotkey.global"
        | "hotkey.capture"
        | "hotkey.pinned"
        | "notes.active_vault"
        | "tasks.ledger_vault"
        | "notes.service_file_names"
        | "notes.hide_service_files"
        | "notify.dnd_global"
        | "notify.dock_badge_mode"
        | "recording.path_template"
        | "recording.fps"
        | "recording.codec"
        | "recording.scale_percent"
        | "recording.segment_mb"
        | "recording.duration_cap_minutes"
        | "recording.echo_cancellation"
        | "sessions.spaces_folded"
        | "sync.drive_folder"
        | "sync.list_folded"
        | "sync.list_unfolded"
        | "system.menu_bar_presence"
        | "transcription.language"
        | "ui.open_files_in_window"
        | "ui.start_fullscreen"
        | "ui.start_view"
        | "undo_send.agent_window"
        | "undo_send.window"
        | "voice.locale"
        | "voice.stop_phrase" => Some(KeyCategory::SafePreference),

        _ => None,
    }
}

/// Classify a setting or record key against [`Travel::contract()`] (allowlist
/// only) and an optional device scope.
#[must_use]
pub fn classify_key(
    travel: &Travel,
    key: &str,
    device: Option<&Device>,
) -> (RecordScope, KeyCategory) {
    if is_protection_key(key) {
        return (RecordScope::LocalOnly, KeyCategory::Protection);
    }
    if EXTRA_LOCAL_ONLY_KEYS.contains(&key) {
        return (RecordScope::LocalOnly, KeyCategory::LocalOnly);
    }

    let Ok(parsed) = parse_key(key) else {
        return (RecordScope::LocalOnly, KeyCategory::Unknown);
    };

    match parsed {
        RecordKey::Offer { .. } => (RecordScope::Offer, KeyCategory::Offer),
        RecordKey::DriveRoles(_) => (RecordScope::DriveRoles, KeyCategory::DriveRoles),
        RecordKey::Pin(bare) => {
            if is_protection_key(&bare) {
                return (RecordScope::LocalOnly, KeyCategory::Protection);
            }
            let Some(entry) = travel.entry(&bare) else {
                return (RecordScope::LocalOnly, KeyCategory::Unknown);
            };
            if entry.settable == Settable::Never {
                return (RecordScope::LocalOnly, KeyCategory::LocalOnly);
            }
            let scope = match device {
                Some(Device::Device(_)) => RecordScope::DevicePin,
                _ => RecordScope::PersonPin,
            };
            let cat = classify_travelling_bare(&bare).unwrap_or(KeyCategory::Unknown);
            (scope, cat)
        }
        RecordKey::Preference(bare) => {
            let Some(entry) = travel.entry(&bare) else {
                return (RecordScope::LocalOnly, KeyCategory::Unknown);
            };
            let scope = match entry.class {
                TravelClass::EveryDevice => RecordScope::EveryDevice,
                TravelClass::ThisDevice => RecordScope::ThisDevice,
                TravelClass::Never => return (RecordScope::LocalOnly, KeyCategory::LocalOnly),
            };
            let cat = classify_travelling_bare(&bare).unwrap_or(KeyCategory::Unknown);
            (scope, cat)
        }
    }
}

/// Whether `key` (bare or `pin:`, case-insensitive) belongs to the
/// `protection.*` namespace or local protection files.
#[must_use]
pub fn is_protection_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    let bare = lower.strip_prefix("pin:").unwrap_or(&lower);
    bare == "protection"
        || bare.starts_with("protection.")
        || bare.starts_with("protection/")
        || bare.ends_with(".kseal")
        || bare.contains(".latch")
}

/// Exact literal check against `keeper_settings_api::keys::Shape` so malformed
/// remote values (e.g., `notify.previews_enabled = "off"`, `incognito.global =
/// "2"`, `update.auto = ""`, `recording.microphone = "false"`) are refused
/// fail-closed rather than silently falling back to a getter's default.
#[must_use]
pub fn is_valid_shape_literal(bare: &str, value: &str) -> bool {
    if is_credential_choice(bare) {
        return keeper_settings_api::travel::CREDENTIAL_CHOICES.contains(&value);
    }
    let Some(spec) = keys::spec(bare) else {
        return true;
    };
    match spec.shape {
        Shape::Flag01 => matches!(value, "0" | "1"),
        Shape::FlagOnOff => matches!(value, "on" | "off"),
        Shape::FlagTrueFalse => matches!(value, "true" | "false"),
        Shape::Int { min, max } => value
            .parse::<i64>()
            .ok()
            .is_some_and(|n| (min..=max).contains(&n)),
        Shape::Choice(choices) => choices.contains(&value),
        Shape::Json => value.is_empty() || serde_json::from_str::<Value>(value).is_ok(),
        Shape::Text | Shape::AbsolutePath | Shape::Accelerator => true,
    }
}

/// Decode a boolean consent/active-work key using the **exact** getter rules
/// and defaults from `keeper-core/src/registry.rs`.
#[must_use]
pub fn effective_bool(bare: &str, stored: Option<&str>) -> Option<bool> {
    match bare {
        // Default ON: only explicit `"0"` disables.
        "update.auto"
        | "diagnostics.log_upload"
        | "notify.previews_enabled"
        | "recording.microphone"
        | "recording.camera"
        | "recording.system_audio"
        | "transcription.after_recording" => Some(stored != Some("0")),

        // Default OFF: only explicit `"1"` enables.
        "telemetry.diagnostics"
        | "telemetry.product_analytics"
        | "voice.wake_enabled"
        | "incognito.global"
        | "debug.mode"
        | "notes.include_private" => Some(stored == Some("1")),

        // FlagOnOff, default OFF: only `"on"` enables.
        "honor_remote_deletions" => Some(stored == Some("on")),

        _ => None,
    }
}

/// Whether transitioning `bare` from effective local state to `target`
/// (`Some(remote)` for an inbound value, or `None` when a remote deletion
/// restores the getter's default) weakens privacy or enables consent.
#[must_use]
pub fn consent_transition(
    bare: &str,
    local: Option<&str>,
    target: Option<&str>,
) -> ConsentTransition {
    if bare == "sdk_encryption" {
        return if local == target {
            ConsentTransition::AlreadySame
        } else {
            ConsentTransition::Blocked
        };
    }
    let (Some(local_on), Some(target_on)) =
        (effective_bool(bare, local), effective_bool(bare, target))
    else {
        return ConsentTransition::Blocked;
    };
    if local_on == target_on {
        return ConsentTransition::AlreadySame;
    }
    let weakens = match bare {
        "incognito.global" => !target_on,
        _ => target_on,
    };
    if weakens {
        ConsentTransition::Blocked
    } else {
        ConsentTransition::SafeTightening
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentTransition {
    AlreadySame,
    SafeTightening,
    Blocked,
}

/// Whether transitioning `bare` (`KeyCategory::ActiveWork`) from `local` to
/// `target` (`Some(remote)` for an inbound value, or `None` when a remote
/// deletion restores the getter's default) is safe to auto-apply/clear or must
/// wait for explicit human approval.
#[must_use]
pub fn active_work_transition(
    bare: &str,
    local: Option<&str>,
    target: Option<&str>,
) -> ActiveWorkTransition {
    match bare {
        "transcription.after_recording"
        | "recording.microphone"
        | "recording.camera"
        | "recording.system_audio"
        | "debug.mode" => {
            let (Some(local_on), Some(target_on)) =
                (effective_bool(bare, local), effective_bool(bare, target))
            else {
                return ActiveWorkTransition::NeedsApproval(
                    "Starts background work or sensor capture; requires explicit confirmation.",
                );
            };
            if local_on == target_on {
                ActiveWorkTransition::AlreadySame
            } else if target_on {
                ActiveWorkTransition::NeedsApproval(
                    "Enables or restores background work, logging, or sensor capture; waits for explicit confirmation on this device.",
                )
            } else {
                ActiveWorkTransition::SafeDisable
            }
        }
        "notes.embedding_model" => {
            if target.map(str::trim).unwrap_or("").is_empty() {
                if local.map(str::trim).unwrap_or("").is_empty() {
                    ActiveWorkTransition::AlreadySame
                } else {
                    ActiveWorkTransition::SafeDisable
                }
            } else {
                ActiveWorkTransition::NeedsApproval(EMBEDDING_APPROVAL_NOTE)
            }
        }
        "transcription.asr_model"
        | "transcription.diarization_model"
        | "transcription.smart_turn_model"
        | "transcription.vad_model" => {
            if local == target {
                ActiveWorkTransition::AlreadySame
            } else {
                ActiveWorkTransition::NeedsApproval(
                    "Changes or clears transcription/turn model (blank or absent falls back to org model set and may fetch models); waits for explicit confirmation.",
                )
            }
        }
        "agents.server_url" => {
            if local == target {
                ActiveWorkTransition::AlreadySame
            } else {
                ActiveWorkTransition::NeedsApproval(
                    "Changes or disconnects the agents server URL carrying sync; waits for explicit confirmation.",
                )
            }
        }
        _ => {
            if local == target {
                ActiveWorkTransition::AlreadySame
            } else {
                ActiveWorkTransition::NeedsApproval(
                    "Routes tokens, directs egress/capture, redirects recordings, or binds an executable/capture hotkey; waits for explicit confirmation on this device.",
                )
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveWorkTransition {
    AlreadySame,
    SafeDisable,
    NeedsApproval(&'static str),
}

#[must_use]
pub fn is_catalog_translated(bare: &str) -> bool {
    CATALOG_TRANSLATED_KEYS.contains(&bare)
        || CATALOG_TRANSLATED_FAMILIES
            .iter()
            .any(|prefix| bare.starts_with(prefix))
}

fn is_secret_material(key: &str, value: Option<&str>) -> bool {
    let lower = key.to_ascii_lowercase();
    if is_credential_choice(key) {
        // Only valid choices (`"own"`, `"account"`) are non-secret; any
        // refused/arbitrary string stored under a credential-choice key may be
        // a pasted secret and must be redacted in every mode.
        return value.is_some_and(|v| check_value(key, v).is_err());
    }
    if SECRET_KEY_FRAGMENTS.iter().any(|frag| lower.contains(frag)) {
        return true;
    }
    value.is_some_and(|v| credential_shaped(v).is_some())
}

fn is_address_or_offer(key: &str, category: KeyCategory) -> bool {
    if matches!(
        category,
        KeyCategory::Offer | KeyCategory::DriveRoles | KeyCategory::ManagedProtocol
    ) {
        return true;
    }
    let bare = key.strip_prefix("pin:").unwrap_or(key);
    ADDRESS_OR_PATH_KEYS.contains(&bare)
        || bare.contains("url")
        || bare.contains("path")
        || bare.contains("dir")
        || bare.contains("folder")
}

/// Escape ASCII C0/C1 control characters (including `\r`, `\n`, `\x1b`) so
/// malicious remote strings cannot forge terminal output lines or ANSI escapes.
#[must_use]
pub fn sanitize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_control() {
            let _ = write!(out, "\\u{{{:x}}}", ch as u32);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Redact the reference segment of keys that embed URLs, Matrix IDs, or
/// credentials (`offer:*`, `roles:drive:*`, `sync.credential_source.*`,
/// `bots.provider_credential_source.*`). Credential-shaped keys are ALWAYS
/// redacted even in [`RedactionMode::OwnerScreen`].
#[must_use]
pub fn redact_key(key: &str, mode: RedactionMode) -> String {
    let has_secret = credential_shaped(key).is_some();
    if let Some(rest) = key.strip_prefix("offer:") {
        if let Some((kind, reference)) = rest.split_once(':') {
            if matches!(kind, "drive" | "provider" | "matrix") {
                if has_secret || credential_shaped(reference).is_some() {
                    return format!("offer:{kind}:<redacted-secret>");
                }
                if mode == RedactionMode::Strict {
                    return format!("offer:{kind}:<redacted>");
                }
            } else {
                if has_secret {
                    return "<redacted-secret-key>".to_owned();
                }
                if mode == RedactionMode::Strict {
                    return "offer:<redacted>".to_owned();
                }
            }
        } else {
            if has_secret {
                return "<redacted-secret-key>".to_owned();
            }
            if mode == RedactionMode::Strict {
                return "offer:<redacted>".to_owned();
            }
        }
    }
    if let Some(rest) = key.strip_prefix("roles:drive:") {
        if has_secret || credential_shaped(rest).is_some() {
            return "roles:drive:<redacted-secret>".to_owned();
        }
        if mode == RedactionMode::Strict {
            return "roles:drive:<redacted>".to_owned();
        }
    } else if key.starts_with("roles:") {
        if has_secret {
            return "<redacted-secret-key>".to_owned();
        }
        if mode == RedactionMode::Strict {
            return "roles:<redacted>".to_owned();
        }
    }
    for prefix in [
        "pin:sync.credential_source.",
        "pin:bots.provider_credential_source.",
        "sync.credential_source.",
        "bots.provider_credential_source.",
    ] {
        if let Some(rest) = key.strip_prefix(prefix) {
            if has_secret || credential_shaped(rest).is_some() {
                return format!("{prefix}<redacted-secret>");
            }
            if mode == RedactionMode::Strict {
                return format!("{prefix}<redacted>");
            }
        }
    }
    if has_secret {
        return "<redacted-secret-key>".to_owned();
    }
    sanitize_text(key)
}

/// Redact a `(local, remote)` value pair so secrets and refused-category values
/// NEVER leak (not even hash or length) in ANY mode, and addresses/offers stay
/// redacted in [`RedactionMode::Strict`].
fn redact_pair(
    key: &str,
    category: KeyCategory,
    local: Option<&str>,
    remote: Option<&str>,
    remote_is_blob: bool,
    mode: RedactionMode,
) -> (String, String) {
    let force_status_only = matches!(
        category,
        KeyCategory::Protection | KeyCategory::Unknown | KeyCategory::LocalOnly
    ) || is_secret_material(key, local)
        || is_secret_material(key, remote);

    if force_status_only {
        if remote_is_blob {
            return (
                if local.is_some() { "set" } else { "absent" }.to_owned(),
                "set (blob)".to_owned(),
            );
        }
        return match (local, remote) {
            (None, None) => ("absent".to_owned(), "absent".to_owned()),
            (Some(_), None) => ("set".to_owned(), "absent".to_owned()),
            (None, Some(_)) => ("absent".to_owned(), "set".to_owned()),
            (Some(a), Some(b)) if a == b => ("set".to_owned(), "same".to_owned()),
            (Some(_), Some(_)) => ("set".to_owned(), "changed".to_owned()),
        };
    }

    if remote_is_blob {
        let local_shown = if mode == RedactionMode::Strict && is_address_or_offer(key, category) {
            if local.is_some() {
                "set (redacted)".to_owned()
            } else {
                "absent".to_owned()
            }
        } else {
            match local {
                None => "absent".to_owned(),
                Some("") => "\"\"".to_owned(),
                Some(t) => sanitize_text(t),
            }
        };
        return (local_shown, "set (blob, unverified)".to_owned());
    }

    if mode == RedactionMode::Strict && is_address_or_offer(key, category) {
        return match (local, remote) {
            (None, None) => ("absent".to_owned(), "absent".to_owned()),
            (Some(_), None) => ("set (redacted)".to_owned(), "absent".to_owned()),
            (None, Some(_)) => ("absent".to_owned(), "set (redacted)".to_owned()),
            (Some(a), Some(b)) if a == b => ("set (redacted)".to_owned(), "same".to_owned()),
            (Some(_), Some(_)) => ("set (redacted)".to_owned(), "changed (redacted)".to_owned()),
        };
    }

    let show = |v: Option<&str>| match v {
        None => "absent".to_owned(),
        Some("") => "\"\"".to_owned(),
        Some(text) => sanitize_text(text),
    };
    (show(local), show(remote))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum EntrySlot {
    Preference(String),
    PersonPin(String),
    DevicePin(String),
    Offer(String),
    DriveRoles(String),
    Refused(String, String),
}

impl EntrySlot {
    fn raw_key(&self) -> &str {
        match self {
            Self::Preference(k)
            | Self::PersonPin(k)
            | Self::DevicePin(k)
            | Self::Offer(k)
            | Self::DriveRoles(k)
            | Self::Refused(_, k) => k.as_str(),
        }
    }
}

/// Computes live split-store divergences between `keeper.db` and
/// `wire/state.db` across [`DAEMON_AGENT_KEYS`].
#[must_use]
pub fn compute_store_divergences(
    keeper_settings: &BTreeMap<String, String>,
    daemon_settings: &BTreeMap<String, String>,
) -> BTreeMap<String, (Option<String>, Option<String>)> {
    let mut divergences = BTreeMap::new();
    for key in DAEMON_AGENT_KEYS {
        let k_val = keeper_settings.get(*key).cloned();
        let d_val = daemon_settings.get(*key).cloned();
        if k_val != d_val && (k_val.is_some() || d_val.is_some()) {
            divergences.insert((*key).to_owned(), (k_val, d_val));
        }
    }
    divergences
}

/// Compute the dry-run diff between a device's read-only local snapshot and
/// a slice of synced account records (assuming `AccountState::Synced`).
#[must_use]
pub fn diff(
    local: &LocalSnapshot,
    account_records: &[AccountRecord],
    policy: FirstSyncPolicy,
    redaction: RedactionMode,
) -> PreviewReport {
    diff_with_context(
        local,
        account_records,
        AccountState::Synced,
        None,
        policy,
        redaction,
    )
}

/// Compute the dry-run diff between a device's read-only local snapshot and
/// a full [`ReplicaSnapshot`] (wiring `account_state` and `bound_devices`).
#[must_use]
pub fn diff_snapshot(
    local: &LocalSnapshot,
    replica: &ReplicaSnapshot,
    policy: FirstSyncPolicy,
    redaction: RedactionMode,
) -> PreviewReport {
    diff_with_context(
        local,
        &replica.records,
        replica.account_state.clone(),
        Some(&replica.bound_devices),
        policy,
        redaction,
    )
}

/// [`diff`] carrying explicit [`AccountState`] and optional `bound_devices`
/// (`device_id -> client_id`).
#[must_use]
pub fn diff_with_context(
    local: &LocalSnapshot,
    account_records: &[AccountRecord],
    account_state: AccountState,
    bound_devices: Option<&BTreeMap<String, String>>,
    policy: FirstSyncPolicy,
    redaction: RedactionMode,
) -> PreviewReport {
    let travel = Travel::contract();

    // Effective local value per key (matches the R3 migration precedence):
    // - When `wire/state.db` has migrated `DAEMON_AGENT_KEYS` (or runs in
    //   daemon mode), `wire/state.db` is authoritative for those keys —
    //   including explicit absence (deletions) — so stale `keeper.db` rows are
    //   never resurrected.
    // - Before `migrated_agents` (and outside daemon mode), `keeper.db` is
    //   authoritative for `DAEMON_AGENT_KEYS` (including explicit absence), so
    //   unmigrated `wire/state.db` rows never override `keeper.db`.
    let mut local_effective: BTreeMap<String, String> = local.keeper_settings.clone();
    if local.daemon_agents_migrated {
        for key in DAEMON_AGENT_KEYS {
            local_effective.remove(*key);
        }
        for (k, v) in &local.daemon_settings {
            if DAEMON_AGENT_KEYS.contains(&k.as_str()) || !local_effective.contains_key(k) {
                local_effective.insert(k.clone(), v.clone());
            }
        }
    } else {
        for (k, v) in &local.daemon_settings {
            if !DAEMON_AGENT_KEYS.contains(&k.as_str()) && !local_effective.contains_key(k) {
                local_effective.insert(k.clone(), v.clone());
            }
        }
    }

    let device_binding = match (&account_state, bound_devices) {
        (AccountState::Synced, Some(bound)) => match local.device_id.as_deref() {
            None => DeviceBindingStatus::Unbound,
            Some(dev_id) => match bound.get(dev_id) {
                None => DeviceBindingStatus::Unbound,
                Some(bound_client) => match local.client_id.as_deref() {
                    Some(local_client) if local_client == bound_client.as_str() => {
                        DeviceBindingStatus::BoundVerified
                    }
                    Some(_) => DeviceBindingStatus::BoundToDifferentClient,
                    None => DeviceBindingStatus::BoundClientUnverified,
                },
            },
        },
        _ => DeviceBindingStatus::Unknown,
    };

    // Index applicable account records by distinct `EntrySlot` so `*/pin:X` and
    // `<device>/pin:X` never overwrite each other, and validate every record
    // against `record::classify(travel, device, key)`.
    let mut remote_slots: BTreeMap<EntrySlot, (&AccountRecord, bool)> = BTreeMap::new();
    let mut other_device_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut other_device_aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut person_pins: BTreeSet<String> = BTreeSet::new();
    let mut device_pins: BTreeSet<String> = BTreeSet::new();

    for rec in account_records {
        let applies_here = match &rec.device {
            Device::Person => true,
            Device::Device(id) => local.device_id.as_deref() == Some(id.as_str()),
        };
        if !applies_here {
            if let Device::Device(id) = &rec.device {
                let label = match redaction {
                    RedactionMode::Strict => {
                        let next_idx = other_device_aliases.len() + 1;
                        other_device_aliases
                            .entry(id.clone())
                            .or_insert_with(|| format!("other-device-{next_idx}"))
                            .clone()
                    }
                    RedactionMode::OwnerScreen => sanitize_text(id),
                };
                *other_device_map.entry(label).or_insert(0) += 1;
            }
            continue;
        }

        let scope_ok =
            !is_protection_key(&rec.key) && classify(&travel, &rec.device, &rec.key).is_ok();

        let slot = if !scope_ok {
            EntrySlot::Refused(rec.device.as_str().to_owned(), rec.key.clone())
        } else {
            match parse_key(&rec.key) {
                Ok(RecordKey::Pin(bare)) => match rec.device {
                    Device::Person => {
                        person_pins.insert(bare);
                        EntrySlot::PersonPin(rec.key.clone())
                    }
                    Device::Device(_) => {
                        device_pins.insert(bare);
                        EntrySlot::DevicePin(rec.key.clone())
                    }
                },
                Ok(RecordKey::Offer { .. }) => EntrySlot::Offer(rec.key.clone()),
                Ok(RecordKey::DriveRoles(_)) => EntrySlot::DriveRoles(rec.key.clone()),
                Ok(RecordKey::Preference(_)) => EntrySlot::Preference(rec.key.clone()),
                Err(_) => EntrySlot::Refused(rec.device.as_str().to_owned(), rec.key.clone()),
            }
        };
        remote_slots.insert(slot, (rec, scope_ok));
    }

    let mut all_slots: BTreeSet<EntrySlot> = BTreeSet::new();
    for k in local_effective.keys() {
        all_slots.insert(EntrySlot::Preference(k.clone()));
    }
    for k in &local.pending_changed {
        all_slots.insert(EntrySlot::Preference(k.clone()));
    }
    for k in local.synced_base.keys() {
        all_slots.insert(EntrySlot::Preference(k.clone()));
    }
    for slot in remote_slots.keys() {
        all_slots.insert(slot.clone());
    }

    let mut entries = Vec::new();
    let mut local_only_skipped = 0usize;

    for slot in all_slots {
        let raw_key = slot.raw_key().to_owned();
        let remote_pair = remote_slots.get(&slot).copied();
        let remote_rec = remote_pair.map(|(r, _)| r);
        let scope_ok = remote_pair.is_none_or(|(_, ok)| ok);
        let remote_device = remote_rec.map(|r| &r.device);

        let (scope, category) = classify_key(&travel, &raw_key, remote_device);

        let is_pref_slot = matches!(slot, EntrySlot::Preference(_));
        let is_pin_slot = matches!(slot, EntrySlot::PersonPin(_) | EntrySlot::DevicePin(_));
        let bare = raw_key.strip_prefix("pin:").unwrap_or(&raw_key);

        // R1: For pin slots (`*/pin:<bare>`, `<device>/pin:<bare>`), look up the
        // bare key in `local_effective` so pins are compared against this
        // device's real value — NEVER against `None`/default!
        let local_val = if is_pref_slot {
            local_effective.get(&raw_key).map(String::as_str)
        } else if is_pin_slot {
            local_effective.get(bare).map(String::as_str)
        } else {
            None
        };
        let remote_val = remote_rec.and_then(|r| r.value.as_deref());
        let remote_is_blob = remote_rec.is_some_and(|r| r.is_blob);
        let base_val = if is_pref_slot {
            local.synced_base.get(&raw_key).map(String::as_str)
        } else {
            None
        };
        let in_pending_set = is_pref_slot && local.pending_changed.contains(&raw_key);
        let split_store_drift = is_pref_slot
            && local.daemon_agents_migrated
            && local.store_divergences.contains_key(&raw_key);

        if matches!(category, KeyCategory::LocalOnly | KeyCategory::Unknown)
            && remote_rec.is_none()
            && !in_pending_set
        {
            local_only_skipped += 1;
            continue;
        }

        let display_key = redact_key(&raw_key, redaction);
        let (value_here, value_on_account) = redact_pair(
            &raw_key,
            category,
            local_val,
            remote_val,
            remote_is_blob,
            redaction,
        );

        let shadowed_by = if is_pref_slot {
            if let Some(layer) = local.file_layer_pins.get(bare) {
                Some(format!("{FILE_LAYER} ({})", sanitize_text(layer)))
            } else if device_pins.contains(bare) {
                Some("device pin (<device>/pin:...)".to_owned())
            } else if person_pins.contains(bare) {
                Some("account pin (*/pin:...)".to_owned())
            } else {
                None
            }
        } else if matches!(slot, EntrySlot::PersonPin(_)) && device_pins.contains(bare) {
            Some("device pin overrides person pin".to_owned())
        } else if is_pin_slot {
            local
                .file_layer_pins
                .get(bare)
                .map(|layer| format!("{FILE_LAYER} ({})", sanitize_text(layer)))
        } else {
            None
        };

        let (outcome, reason) = if category == KeyCategory::Protection {
            (DiffOutcome::Refused, PROTECTION_REFUSAL.to_owned())
        } else if !scope_ok {
            let msg = match category {
                KeyCategory::Unknown => UNKNOWN_KEY_REFUSAL,
                KeyCategory::LocalOnly => NEVER_TRAVELS_REFUSAL,
                _ => WRONG_SCOPE_REFUSAL,
            };
            (DiffOutcome::Refused, msg.to_owned())
        } else {
            match category {
                KeyCategory::Protection => (DiffOutcome::Refused, PROTECTION_REFUSAL.to_owned()),
                KeyCategory::Unknown => (DiffOutcome::Refused, UNKNOWN_KEY_REFUSAL.to_owned()),
                KeyCategory::LocalOnly => (DiffOutcome::Refused, NEVER_TRAVELS_REFUSAL.to_owned()),
                KeyCategory::ManagedProtocol => (
                    DiffOutcome::ManagedElsewhere,
                    MANAGED_PROTOCOL_NOTE.to_owned(),
                ),
                KeyCategory::Offer => match remote_rec {
                    Some(_) => (
                        DiffOutcome::WouldSurfaceOffer,
                        "Account offer would be surfaced for explicit confirmation; never auto-joined."
                            .to_owned(),
                    ),
                    None => (
                        DiffOutcome::LocalOnlyUnpublished,
                        "Local offer only; no account record.".to_owned(),
                    ),
                },
                KeyCategory::DriveRoles => match (local_val, remote_rec) {
                    (_, Some(r)) if r.is_blob => (
                        DiffOutcome::RequiresApproval,
                        "Blob-backed drive role cannot be verified offline; held for explicit confirmation."
                            .to_owned(),
                    ),
                    (Some(a), Some(r)) if r.value.as_deref() == Some(a) => (
                        DiffOutcome::Unchanged,
                        "Matches account drive roles.".to_owned(),
                    ),
                    (_, Some(_)) => (
                        DiffOutcome::RequiresApproval,
                        "Drive role / transcriber assignment waits for explicit confirmation on this device."
                            .to_owned(),
                    ),
                    (Some(_), None) => (
                        DiffOutcome::LocalOnlyUnpublished,
                        "Local drive role only; not yet on account.".to_owned(),
                    ),
                    (None, None) => continue,
                },
                KeyCategory::SafePreference | KeyCategory::Consent | KeyCategory::ActiveWork => {
                    evaluate_preference(EvalInput {
                        bare,
                        is_pin: is_pin_slot,
                        category,
                        account_synced: matches!(account_state, AccountState::Synced),
                        local_val,
                        remote_val,
                        remote_is_blob,
                        base_val,
                        moved: local.moved,
                        in_pending_set,
                        split_store_drift,
                        catalog_translated: local.catalog_translated,
                        untranslated_local: local.untranslated_local_keys.contains(bare),
                        untranslated_remote: local.untranslated_remote_keys.contains(bare),
                        policy,
                    })
                }
            }
        };

        entries.push(DiffEntry {
            key: display_key,
            scope,
            category,
            value_here,
            value_on_account,
            outcome,
            reason,
            local_pending: in_pending_set || split_store_drift,
            split_store_drift,
            shadowed_by,
        });
    }

    PreviewReport {
        account_state,
        policy,
        redaction,
        device_id: local.device_id.clone(),
        device_binding,
        file_layers_inspected: local.file_layers_inspected,
        moved: local.moved,
        restored: local.restored,
        local_only_skipped,
        other_device_records_skipped: other_device_map,
        entries,
    }
}

struct EvalInput<'a> {
    bare: &'a str,
    is_pin: bool,
    category: KeyCategory,
    account_synced: bool,
    local_val: Option<&'a str>,
    remote_val: Option<&'a str>,
    remote_is_blob: bool,
    base_val: Option<&'a str>,
    moved: bool,
    in_pending_set: bool,
    split_store_drift: bool,
    catalog_translated: bool,
    untranslated_local: bool,
    untranslated_remote: bool,
    policy: FirstSyncPolicy,
}

fn evaluate_preference(inp: EvalInput<'_>) -> (DiffOutcome, String) {
    // 1. Blob-backed remote records can never be validated offline (B4).
    if inp.remote_is_blob {
        return match inp.category {
            KeyCategory::Consent => (
                DiffOutcome::BlockedConsent,
                "Blob-backed consent value cannot be verified offline; blocked fail-closed."
                    .to_owned(),
            ),
            _ => (
                DiffOutcome::RequiresApproval,
                "Blob-backed value cannot be verified offline without fetching; held for explicit review."
                    .to_owned(),
            ),
        };
    }

    // 2. Exact `Shape` literal validation (B4).
    if let Some(remote) = inp.remote_val {
        if !is_valid_shape_literal(inp.bare, remote) {
            return (DiffOutcome::Refused, MALFORMED_VALUE_REFUSAL.to_owned());
        }
    }

    // 2.5. When account state is unknown/unpulled (`UnknownNotSynced`), never
    //      emit actionable sync decisions (`WouldDeleteLocally`,
    //      `WouldApplyFromAccount`, `WouldPushToAccount`, `WouldDeleteOnAccount`):
    //      missing account records do not prove a remote deletion.
    if !inp.account_synced {
        return match (inp.local_val, inp.remote_val) {
            (None, None) => (
                DiffOutcome::Unchanged,
                "Absent locally; account state is unknown (not synced).".to_owned(),
            ),
            (Some(_), None) if inp.base_val.is_none() && !inp.in_pending_set => (
                DiffOutcome::LocalOnlyUnpublished,
                "Set locally; account state is unknown (not synced) until settings_owner has pulled."
                    .to_owned(),
            ),
            _ => (
                DiffOutcome::ConflictNeedsChoice,
                "Account state is unknown (not synced); cannot plan apply, push, or deletion until settings_owner has pulled."
                    .to_owned(),
            ),
        };
    }

    // 3. Pin records (`*/pin:<bare>`, `<device>/pin:<bare>`): compared against
    //    this device's REAL local value (`inp.local_val`, fixed in R1).
    if inp.is_pin {
        let Some(remote) = inp.remote_val else {
            return (DiffOutcome::Unchanged, "Absent pin.".to_owned());
        };
        return match inp.category {
            KeyCategory::Consent => {
                match consent_transition(inp.bare, inp.local_val, Some(remote)) {
                    ConsentTransition::AlreadySame => (
                        DiffOutcome::Unchanged,
                        "Pin matches effective local consent.".to_owned(),
                    ),
                    ConsentTransition::SafeTightening => (
                        DiffOutcome::WouldApplyFromAccount,
                        "Account pin tightens/disables consent; safe to apply.".to_owned(),
                    ),
                    ConsentTransition::Blocked => (
                        DiffOutcome::BlockedConsent,
                        "Account pin would enable consent or weaken privacy relative to this device; blocked fail-closed."
                            .to_owned(),
                    ),
                }
            }
            KeyCategory::ActiveWork => {
                if is_catalog_translated(inp.bare)
                    && (inp.untranslated_remote
                        || (inp.local_val.is_some()
                            && (!inp.catalog_translated || inp.untranslated_local)))
                {
                    let note = if inp.bare == "notes.embedding_model" {
                        EMBEDDING_APPROVAL_NOTE
                    } else if inp.untranslated_remote {
                        "Account pin references a drive or provider not present on this device; would remain unresolved until a matching local resource exists."
                    } else {
                        "Uses machine-local IDs locally vs portable reference on account; waits for explicit confirmation."
                    };
                    (DiffOutcome::RequiresApproval, note.to_owned())
                } else {
                    match active_work_transition(inp.bare, inp.local_val, Some(remote)) {
                        ActiveWorkTransition::AlreadySame => (
                            DiffOutcome::Unchanged,
                            "Pin matches effective local setting.".to_owned(),
                        ),
                        ActiveWorkTransition::SafeDisable => (
                            DiffOutcome::WouldApplyFromAccount,
                            "Account pin disables active work; safe to apply.".to_owned(),
                        ),
                        ActiveWorkTransition::NeedsApproval(note) => {
                            (DiffOutcome::RequiresApproval, note.to_owned())
                        }
                    }
                }
            }
            _ => {
                if is_catalog_translated(inp.bare) {
                    if inp.untranslated_remote {
                        (
                            DiffOutcome::RequiresApproval,
                            "Account pin references a drive or provider not present on this device; would remain unresolved until a matching local resource exists."
                                .to_owned(),
                        )
                    } else if inp.local_val.is_some()
                        && (!inp.catalog_translated || inp.untranslated_local)
                    {
                        (
                            DiffOutcome::RequiresApproval,
                            "Uses machine-local ID locally vs portable reference on account; verify with live catalog."
                                .to_owned(),
                        )
                    } else if inp.local_val == Some(remote) {
                        (
                            DiffOutcome::Unchanged,
                            "Pin matches this device's current value.".to_owned(),
                        )
                    } else {
                        (
                            DiffOutcome::WouldApplyFromAccount,
                            "Allowlisted account/device pin; overrides chosen preference unless a higher local file pins it."
                                .to_owned(),
                        )
                    }
                } else if inp.local_val == Some(remote) {
                    (
                        DiffOutcome::Unchanged,
                        "Pin matches this device's current value.".to_owned(),
                    )
                } else {
                    (
                        DiffOutcome::WouldApplyFromAccount,
                        "Allowlisted account/device pin; overrides chosen preference unless a higher local file pins it."
                            .to_owned(),
                    )
                }
            }
        };
    }

    // 4. Local vs remote preference comparison, including explicit deletions
    //    (B3), remote-deletion consent/active-work gates, missing trusted base
    //    on moved OR unmoved devices (B2 / R2), and untranslated catalog IDs
    //    (I3).
    match (inp.local_val, inp.remote_val) {
        (None, None) => {
            if inp.in_pending_set {
                (
                    DiffOutcome::Unchanged,
                    "Pending local deletion for a key already absent on account (stale marker)."
                        .to_owned(),
                )
            } else {
                (DiffOutcome::Unchanged, "Absent on both sides.".to_owned())
            }
        }

        (Some(local), None) => {
            if let Some(base) = inp.base_val {
                if local == base && !inp.in_pending_set {
                    return evaluate_remote_deletion_safety(inp.bare, inp.category, local);
                }
                return (
                    DiffOutcome::ConflictNeedsChoice,
                    "Modified locally while removed on account since last synced base; requires human choice."
                        .to_owned(),
                );
            }
            if inp.in_pending_set {
                if is_catalog_translated(inp.bare)
                    && (!inp.catalog_translated || inp.untranslated_local)
                {
                    return (
                        DiffOutcome::RequiresApproval,
                        "Pending local catalog reference could not be translated to a portable account reference; stays local and would not push."
                            .to_owned(),
                    );
                }
                if let Err(refusal) = validate_outbound(inp.bare, local) {
                    return refusal;
                }
                (
                    DiffOutcome::WouldPushToAccount,
                    "Pending local change with no account record yet; would push to account."
                        .to_owned(),
                )
            } else {
                (
                    DiffOutcome::LocalOnlyUnpublished,
                    "Set locally, absent on account; stays local until edited or explicitly uploaded."
                        .to_owned(),
                )
            }
        }

        (None, Some(remote)) => {
            if inp.in_pending_set || inp.split_store_drift {
                match inp.policy {
                    FirstSyncPolicy::AccountWinsDefault => {
                        let why = if inp.in_pending_set {
                            "Pending local deletion conflicts with existing account record; requires human choice on first sync."
                        } else {
                            "Explicitly deleted in live daemon store (wire/state.db) while stale keeper.db and account hold a value; requires human choice on first sync."
                        };
                        return (DiffOutcome::ConflictNeedsChoice, why.to_owned());
                    }
                    FirstSyncPolicy::LocalPendingWins => {
                        if inp.in_pending_set {
                            return (
                                DiffOutcome::WouldDeleteOnAccount,
                                "HAZARD (local_pending_wins): pending local deletion would delete the account record."
                                    .to_owned(),
                            );
                        }
                    }
                    FirstSyncPolicy::AccountWinsAll => {}
                }
            }
            evaluate_inbound_safety_with_catalog(
                inp.bare,
                inp.category,
                None,
                remote,
                inp.catalog_translated,
                inp.untranslated_local,
                inp.untranslated_remote,
            )
        }

        (Some(local), Some(remote)) => {
            if is_catalog_translated(inp.bare) {
                if !inp.catalog_translated || inp.untranslated_local {
                    if !inp.catalog_translated && local == remote {
                        // Exact string match only when offline literal equals
                        // (e.g., empty string or already-portable sentinel).
                        return if inp.split_store_drift {
                            (
                                DiffOutcome::Unchanged,
                                "Live daemon value already matches account (stale keeper.db copy only)."
                                    .to_owned(),
                            )
                        } else {
                            (
                                DiffOutcome::Unchanged,
                                "Already matches account.".to_owned(),
                            )
                        };
                    }
                    return match inp.category {
                        KeyCategory::ActiveWork => {
                            let note = if inp.bare == "notes.embedding_model" {
                                EMBEDDING_APPROVAL_NOTE
                            } else {
                                "Uses machine-local IDs locally vs portable reference on account (not directly comparable without live catalog) and starts active work; waits for explicit confirmation."
                            };
                            (DiffOutcome::RequiresApproval, note.to_owned())
                        }
                        _ => (
                            DiffOutcome::RequiresApproval,
                            "Uses machine-local ID locally vs portable reference on account; not comparable offline without live catalog translation."
                                .to_owned(),
                        ),
                    };
                }
                if inp.untranslated_remote {
                    let note = if inp.bare == "notes.embedding_model" {
                        EMBEDDING_APPROVAL_NOTE
                    } else {
                        "Account references a drive or provider not present on this device; would remain unresolved until a matching local resource exists."
                    };
                    return (DiffOutcome::RequiresApproval, note.to_owned());
                }
            }

            if local == remote {
                return if inp.split_store_drift {
                    (
                        DiffOutcome::Unchanged,
                        "Live daemon value already matches account (stale keeper.db copy only)."
                            .to_owned(),
                    )
                } else {
                    (
                        DiffOutcome::Unchanged,
                        "Already matches account.".to_owned(),
                    )
                };
            }

            // R2 (B2 complete): Whenever a differing local value has NO trusted
            // per-key sync base (`!has_trusted_base`) — whether the device
            // previously moved or not! — OR has a pending local edit, OR has
            // diverged from its trusted base, OR has live split-store drift,
            // never silently overwrite it under `AccountWinsDefault`.
            let has_trusted_base = inp.base_val.is_some();
            let base_matches_local = inp.base_val == Some(local);
            let local_has_unreconciled_value = inp.in_pending_set
                || inp.split_store_drift
                || !has_trusted_base
                || !base_matches_local;

            if local_has_unreconciled_value {
                match inp.policy {
                    FirstSyncPolicy::AccountWinsDefault => {
                        let why = if inp.in_pending_set {
                            "Local unpushed edit conflicts with account value; requires human choice on first sync."
                        } else if inp.split_store_drift {
                            "Local daemon store disagrees with account (and keeper.db); requires human choice on first sync."
                        } else if !inp.moved {
                            "Device never moved (no trusted sync base); differing local value requires human choice on first sync."
                        } else if !has_trusted_base {
                            "No trusted per-key sync base recorded; differing local value requires human choice on first sync."
                        } else {
                            "Local value diverged from last synced base; requires human choice on first sync."
                        };
                        return (DiffOutcome::ConflictNeedsChoice, why.to_owned());
                    }
                    FirstSyncPolicy::LocalPendingWins => {
                        if inp.in_pending_set {
                            if let Err(refusal) = validate_outbound(inp.bare, local) {
                                return refusal;
                            }
                            return (
                                DiffOutcome::WouldPushToAccount,
                                "HAZARD (local_pending_wins): stale pending local edit would overwrite the account record."
                                    .to_owned(),
                            );
                        }
                    }
                    FirstSyncPolicy::AccountWinsAll => {
                        // Even "take all from account" still runs through
                        // consent & active-work gates below.
                    }
                }
            }

            evaluate_inbound_safety_with_catalog(
                inp.bare,
                inp.category,
                Some(local),
                remote,
                inp.catalog_translated,
                inp.untranslated_local,
                inp.untranslated_remote,
            )
        }
    }
}

/// Validates an outbound pending local value before predicting
/// [`DiffOutcome::WouldPushToAccount`], matching `keeper_settings::records::Settings::write`'s
/// `check_value` guard and fail-closed `Shape` validation.
fn validate_outbound(bare: &str, local: &str) -> Result<(), (DiffOutcome, String)> {
    if check_value(bare, local).is_err() {
        return Err((
            DiffOutcome::Refused,
            "Local value is refused by the credential/value guard and cannot be pushed to the account."
                .to_owned(),
        ));
    }
    if !is_valid_shape_literal(bare, local) {
        return Err((DiffOutcome::Refused, MALFORMED_VALUE_REFUSAL.to_owned()));
    }
    Ok(())
}

#[must_use]
pub fn evaluate_remote_deletion_safety(
    bare: &str,
    category: KeyCategory,
    local: &str,
) -> (DiffOutcome, String) {
    match category {
        KeyCategory::Consent => match consent_transition(bare, Some(local), None) {
            ConsentTransition::AlreadySame | ConsentTransition::SafeTightening => (
                DiffOutcome::WouldDeleteLocally,
                "Removed on account since last synced base; clearing locally does not weaken privacy/consent."
                    .to_owned(),
            ),
            ConsentTransition::Blocked => (
                DiffOutcome::BlockedConsent,
                "Clearing locally would restore a default-ON consent or weaken privacy relative to this device; blocked fail-closed."
                    .to_owned(),
            ),
        },
        KeyCategory::ActiveWork => match active_work_transition(bare, Some(local), None) {
            ActiveWorkTransition::AlreadySame | ActiveWorkTransition::SafeDisable => (
                DiffOutcome::WouldDeleteLocally,
                "Removed on account since last synced base; clearing locally disables or keeps active work off."
                    .to_owned(),
            ),
            ActiveWorkTransition::NeedsApproval(note) => {
                (DiffOutcome::RequiresApproval, note.to_owned())
            }
        },
        KeyCategory::SafePreference => (
            DiffOutcome::WouldDeleteLocally,
            "Removed on account since last synced base and unchanged locally; would clear locally."
                .to_owned(),
        ),
        _ => (DiffOutcome::Refused, UNKNOWN_KEY_REFUSAL.to_owned()),
    }
}

#[must_use]
pub fn evaluate_inbound_safety(
    bare: &str,
    category: KeyCategory,
    local: Option<&str>,
    remote: &str,
) -> (DiffOutcome, String) {
    evaluate_inbound_safety_with_catalog(bare, category, local, remote, false, false, false)
}

fn evaluate_inbound_safety_with_catalog(
    bare: &str,
    category: KeyCategory,
    local: Option<&str>,
    remote: &str,
    catalog_translated: bool,
    untranslated_local: bool,
    untranslated_remote: bool,
) -> (DiffOutcome, String) {
    match category {
        KeyCategory::Consent => match consent_transition(bare, local, Some(remote)) {
            ConsentTransition::AlreadySame => (
                DiffOutcome::Unchanged,
                "Account value matches this device's effective default/value.".to_owned(),
            ),
            ConsentTransition::SafeTightening => (
                DiffOutcome::WouldApplyFromAccount,
                "Account value tightens/disables consent; safe to apply.".to_owned(),
            ),
            ConsentTransition::Blocked => (
                DiffOutcome::BlockedConsent,
                "Never auto-propagated toward enabled/weaker privacy; requires explicit opt-in on this device."
                    .to_owned(),
            ),
        },
        KeyCategory::ActiveWork => {
            if is_catalog_translated(bare) && untranslated_remote && !remote.trim().is_empty() {
                let note = if bare == "notes.embedding_model" {
                    EMBEDDING_APPROVAL_NOTE
                } else {
                    "Account references a drive or provider not present on this device; would remain unresolved until a matching local resource exists."
                };
                return (DiffOutcome::RequiresApproval, note.to_owned());
            }
            match active_work_transition(bare, local, Some(remote)) {
                ActiveWorkTransition::AlreadySame => (
                    DiffOutcome::Unchanged,
                    "Account value matches this device's effective default/value.".to_owned(),
                ),
                ActiveWorkTransition::SafeDisable => (
                    DiffOutcome::WouldApplyFromAccount,
                    "Account value disables active work; safe to apply.".to_owned(),
                ),
                ActiveWorkTransition::NeedsApproval(note) => {
                    (DiffOutcome::RequiresApproval, note.to_owned())
                }
            }
        }
        KeyCategory::SafePreference => {
            if is_catalog_translated(bare) {
                if untranslated_remote && !remote.trim().is_empty() {
                    (
                        DiffOutcome::RequiresApproval,
                        "Account references a drive or provider not present on this device; would remain unresolved until a matching local resource exists."
                            .to_owned(),
                    )
                } else if local.is_some() && (!catalog_translated || untranslated_local) {
                    (
                        DiffOutcome::RequiresApproval,
                        "Uses machine-local ID locally vs portable reference on account; verify with live catalog."
                            .to_owned(),
                    )
                } else {
                    (
                        DiffOutcome::WouldApplyFromAccount,
                        "Allowlisted preference; would apply from account.".to_owned(),
                    )
                }
            } else {
                (
                    DiffOutcome::WouldApplyFromAccount,
                    "Allowlisted preference; would apply from account.".to_owned(),
                )
            }
        }
        _ => (DiffOutcome::Refused, UNKNOWN_KEY_REFUSAL.to_owned()),
    }
}

fn scope_label(s: RecordScope) -> &'static str {
    match s {
        RecordScope::EveryDevice => "every_device",
        RecordScope::ThisDevice => "this_device",
        RecordScope::PersonPin => "person_pin",
        RecordScope::DevicePin => "device_pin",
        RecordScope::Offer => "offer",
        RecordScope::DriveRoles => "drive_roles",
        RecordScope::LocalOnly => "local_only",
    }
}

fn category_label(c: KeyCategory) -> &'static str {
    match c {
        KeyCategory::SafePreference => "safe_pref",
        KeyCategory::Consent => "consent",
        KeyCategory::ActiveWork => "active_work",
        KeyCategory::ManagedProtocol => "managed",
        KeyCategory::Offer => "offer",
        KeyCategory::DriveRoles => "drive_roles",
        KeyCategory::Protection => "protection",
        KeyCategory::LocalOnly => "local_only",
        KeyCategory::Unknown => "unknown",
    }
}

fn outcome_label(o: &DiffOutcome) -> &'static str {
    match o {
        DiffOutcome::Unchanged => "unchanged",
        DiffOutcome::WouldApplyFromAccount => "would_apply",
        DiffOutcome::WouldPushToAccount => "would_push",
        DiffOutcome::WouldDeleteOnAccount => "WOULD_DELETE_ACCOUNT",
        DiffOutcome::WouldDeleteLocally => "would_delete_local",
        DiffOutcome::LocalOnlyUnpublished => "stays_local",
        DiffOutcome::ConflictNeedsChoice => "CONFLICT_CHOICE",
        DiffOutcome::BlockedConsent => "BLOCKED_CONSENT",
        DiffOutcome::RequiresApproval => "NEEDS_APPROVAL",
        DiffOutcome::WouldSurfaceOffer => "surface_offer",
        DiffOutcome::ManagedElsewhere => "managed_elsewhere",
        DiffOutcome::Refused => "REFUSED",
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn person_record(key: &str, value: &str) -> AccountRecord {
        AccountRecord::inline(Device::Person, key, value, "desk.1", 1_000, 1)
    }

    fn device_record(dev: &str, key: &str, value: &str) -> AccountRecord {
        AccountRecord::inline(Device::Device(dev.to_owned()), key, value, "dev1", 1_000, 1)
    }

    /// I1: every single travelling key in `syncular/settings.travel.json` MUST
    /// be explicitly classified (zero silent fallback).
    #[test]
    fn every_travelling_key_in_contract_is_exhaustively_classified() {
        let travel = Travel::contract();
        for entry in &travel.keys {
            if entry.class == TravelClass::Never {
                continue;
            }
            let sample = if entry.family {
                format!("{}example", entry.key)
            } else {
                entry.key.clone()
            };
            assert!(
                classify_travelling_bare(&sample).is_some(),
                "unclassified travelling key in settings.travel.json: {}",
                entry.key
            );
        }
        for key in [
            "bots.provider_credential_source.openai",
            "sync.credential_source.drive1",
            "sync.git_path",
            "recording.destination_dir",
            "recording.destination_profile_id",
            "voice.target",
            "voice.wake_phrase",
            "hotkey.voice",
            "hotkey.recording",
        ] {
            assert_eq!(
                classify_travelling_bare(key),
                Some(KeyCategory::ActiveWork),
                "{key} must require explicit approval"
            );
        }
        for key in ["drives.retired", "drives.retired.ack"] {
            assert_eq!(
                classify_travelling_bare(key),
                Some(KeyCategory::ManagedProtocol),
                "{key} must be protocol-managed"
            );
        }
    }

    /// R1: Both `PersonPin` (`*/pin:...`) AND `DevicePin` (`<device>/pin:...`)
    /// MUST compare against this device's real local value (never `None`/default)
    /// across ALL 8 default-on / privacy-flip keys!
    #[test]
    fn pin_rows_compare_against_explicit_local_value_never_hiding_consent_enable() {
        let mut local = LocalSnapshot {
            device_id: Some("01JDEV".to_owned()),
            moved: true,
            ..LocalSnapshot::default()
        };
        for key in [
            "update.auto",
            "diagnostics.log_upload",
            "notify.previews_enabled",
            "recording.microphone",
            "recording.camera",
            "recording.system_audio",
            "transcription.after_recording",
        ] {
            local.keeper_settings.insert(key.to_owned(), "0".to_owned());
        }
        local
            .keeper_settings
            .insert("incognito.global".to_owned(), "1".to_owned());

        let remote = vec![
            person_record("pin:update.auto", "1"),
            person_record("pin:diagnostics.log_upload", "1"),
            person_record("pin:notify.previews_enabled", "1"),
            person_record("pin:recording.microphone", "1"),
            person_record("pin:recording.camera", "1"),
            person_record("pin:recording.system_audio", "1"),
            person_record("pin:transcription.after_recording", "1"),
            person_record("pin:incognito.global", "0"),
            device_record("01JDEV", "pin:update.auto", "1"),
            device_record("01JDEV", "pin:diagnostics.log_upload", "1"),
            device_record("01JDEV", "pin:notify.previews_enabled", "1"),
            device_record("01JDEV", "pin:recording.microphone", "1"),
            device_record("01JDEV", "pin:recording.camera", "1"),
            device_record("01JDEV", "pin:recording.system_audio", "1"),
            device_record("01JDEV", "pin:transcription.after_recording", "1"),
            device_record("01JDEV", "pin:incognito.global", "0"),
        ];

        let report = diff(
            &local,
            &remote,
            FirstSyncPolicy::AccountWinsAll,
            RedactionMode::Strict,
        );
        for scope in [RecordScope::PersonPin, RecordScope::DevicePin] {
            let pins: BTreeMap<_, _> = report
                .entries
                .iter()
                .filter(|e| e.scope == scope)
                .map(|e| (e.key.as_str(), e))
                .collect();

            for consent_pin in [
                "pin:update.auto",
                "pin:diagnostics.log_upload",
                "pin:notify.previews_enabled",
                "pin:incognito.global",
            ] {
                let entry = pins[consent_pin];
                assert_eq!(
                    entry.outcome,
                    DiffOutcome::BlockedConsent,
                    "R1 ({scope:?}): {consent_pin} MUST be BlockedConsent against explicit local value, got {:?}",
                    entry.outcome
                );
                assert_ne!(
                    entry.value_here, "absent",
                    "R1 ({scope:?}): {consent_pin} must show device's real value_here"
                );
            }
            for work_pin in [
                "pin:recording.microphone",
                "pin:recording.camera",
                "pin:recording.system_audio",
                "pin:transcription.after_recording",
            ] {
                let entry = pins[work_pin];
                assert_eq!(
                    entry.outcome,
                    DiffOutcome::RequiresApproval,
                    "R1 ({scope:?}): {work_pin} MUST be RequiresApproval against explicit local '0', got {:?}",
                    entry.outcome
                );
                assert_eq!(entry.value_here, "0");
            }
        }
    }

    /// B7: protection.*, unknown, and local-only values NEVER echo verbatim in
    /// ANY mode; offer/credential keys redact URLs/Matrix IDs/credentials;
    /// control characters are escaped.
    #[test]
    fn strict_and_owner_screen_never_leak_refused_values_secrets_or_control_chars() {
        let mut local = LocalSnapshot::default();
        local.keeper_settings.insert(
            "favorites_collapsed".to_owned(),
            "sk-ant-1234567890abcdefghijklmnop".to_owned(),
        );
        let remote = vec![
            person_record("protection.recovery_key", "super-secret-recovery-words"),
            person_record("pin:protection.hard_lock", "0"),
            person_record("unknown.custom_key", "leaked-unknown-val"),
            person_record("daemon.mode", "leaked-local-val"),
            person_record(
                "offer:drive:https://alice:topsecretpass@files.example.test/repo",
                r#"{"url":"https://files.example.test/repo"}"#,
            ),
            person_record(
                "offer:matrix:@alice:matrix.example.test",
                r#"{"homeserver":"https://matrix.example.test"}"#,
            ),
            person_record(
                "offer:sk-ant-9876543210abcdefghijklmnop:malformed-ref",
                r#"{"url":"https://malformed.example.test"}"#,
            ),
            person_record(
                "offer:ghp_123456789012345678901234567890123456:bar",
                r#"{"url":"https://malformed2.example.test"}"#,
            ),
            person_record(
                "offer:weirdkind:https://secretless.example.test/ref",
                r#"{"url":"https://secretless.example.test"}"#,
            ),
            person_record(
                "offer:/Users/alice/SingleColonVault",
                r#"{"url":"https://singlecolon.example.test"}"#,
            ),
            person_record(
                "offer:sk-ant-5555555555abcdefghijklmnop",
                r#"{"url":"https://singlecolonsecret.example.test"}"#,
            ),
            person_record(
                "drives.retired",
                r#"[{"drive":"private-vault","device":"01JDEV999","remote":"/Users/alice/PrivateVault"}]"#,
            ),
            person_record("favorites_collapsed", "true\r\nFAKE_LINE\x1b[31mRED"),
        ];

        for mode in [RedactionMode::Strict, RedactionMode::OwnerScreen] {
            assert_eq!(
                redact_key("offer:sk-ant-9876543210abcdefghijklmnop:foo", mode),
                "<redacted-secret-key>"
            );
            assert_eq!(
                redact_key("offer:sk-ant-5555555555abcdefghijklmnop", mode),
                "<redacted-secret-key>"
            );
            assert_eq!(
                redact_key("offer:ghp_123456789012345678901234567890123456:bar", mode),
                "<redacted-secret-key>"
            );
            let report = diff(&local, &remote, FirstSyncPolicy::AccountWinsAll, mode);
            let table = report.render_table(true);
            let json_out = serde_json::to_string(&report).expect("json");
            for forbidden in [
                "super-secret-recovery-words",
                "leaked-unknown-val",
                "leaked-local-val",
                "topsecretpass",
                "sk-ant-1234567890",
                "sk-ant-9876543210",
                "sk-ant-5555555555",
                "ghp_1234567890123456",
                "\x1b[31m",
            ] {
                assert!(
                    !table.contains(forbidden) && !json_out.contains(forbidden),
                    "forbidden text {forbidden:?} leaked under {mode:?}:\n{table}"
                );
            }
            if mode == RedactionMode::Strict {
                assert_eq!(
                    redact_key("offer:weirdkind:https://secretless.example.test/ref", mode),
                    "offer:<redacted>"
                );
                assert_eq!(
                    redact_key("offer:/Users/alice/SingleColonVault", mode),
                    "offer:<redacted>"
                );
                for strict_hidden in [
                    "@alice:matrix.example.test",
                    "files.example.test",
                    "matrix.example.test",
                    "secretless.example.test",
                    "SingleColonVault",
                    "weirdkind",
                    "private-vault",
                    "01JDEV999",
                    "/Users/alice/PrivateVault",
                ] {
                    assert!(
                        !table.contains(strict_hidden) && !json_out.contains(strict_hidden),
                        "strict mode leaked {strict_hidden:?}:\n{table}"
                    );
                }
            }
            for entry in &report.entries {
                if entry.category == KeyCategory::Protection {
                    assert_eq!(entry.outcome, DiffOutcome::Refused);
                    assert_eq!(entry.reason, PROTECTION_REFUSAL);
                }
            }
        }
    }

    /// B4: regression test for EVERY SINGLE row of the Opus fail-open table!
    #[test]
    fn consent_and_active_work_fail_closed_for_every_getter_edge_case() {
        let mut local = LocalSnapshot {
            device_id: Some("01JDEV".to_owned()),
            moved: true,
            ..LocalSnapshot::default()
        };
        local
            .keeper_settings
            .insert("update.auto".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("diagnostics.log_upload".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("notify.previews_enabled".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("recording.microphone".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("recording.camera".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("recording.system_audio".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("transcription.after_recording".to_owned(), "0".to_owned());
        local
            .keeper_settings
            .insert("incognito.global".to_owned(), "1".to_owned());
        local.keeper_settings.insert(
            "transcription.asr_model".to_owned(),
            "whisper-small".to_owned(),
        );
        local.keeper_settings.insert(
            "agents.server_url".to_owned(),
            "https://agents.example.test".to_owned(),
        );

        let remote = vec![
            person_record("update.auto", ""),
            person_record("diagnostics.log_upload", ""),
            person_record("notify.previews_enabled", "off"),
            person_record("recording.microphone", ""),
            person_record("recording.camera", "false"),
            person_record("recording.system_audio", ""),
            person_record("transcription.after_recording", "false"),
            person_record("incognito.global", "2"),
            AccountRecord::blob(Device::Person, "telemetry.diagnostics", "desk.1", 1_000, 1),
            person_record("transcription.asr_model", ""),
            person_record("agents.server_url", ""),
        ];

        let report = diff(
            &local,
            &remote,
            FirstSyncPolicy::AccountWinsAll,
            RedactionMode::Strict,
        );
        let by_key: BTreeMap<_, _> = report
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();

        for malformed in [
            "update.auto",
            "diagnostics.log_upload",
            "notify.previews_enabled",
            "recording.microphone",
            "recording.camera",
            "recording.system_audio",
            "transcription.after_recording",
            "incognito.global",
        ] {
            assert_eq!(
                by_key[malformed],
                &DiffOutcome::Refused,
                "malformed value for {malformed} MUST be refused fail-closed"
            );
        }
        assert_eq!(
            by_key["telemetry.diagnostics"],
            &DiffOutcome::BlockedConsent
        );
        assert_eq!(
            by_key["transcription.asr_model"],
            &DiffOutcome::RequiresApproval
        );
        assert_eq!(by_key["agents.server_url"], &DiffOutcome::RequiresApproval);
    }

    /// B2, R2 & B3: missing trusted base (even on `moved: true` with empty
    /// `pending_changed`!) flags `ConflictNeedsChoice`, and deletions are
    /// explicit.
    #[test]
    fn missing_base_on_moved_or_unmoved_and_deletions_are_explicit() {
        let remote = vec![person_record("sync.list_folded", "12")];

        // Case 1 (R2): `moved: true`, empty `synced_base`, empty `pending_changed`
        // -> STILL ConflictNeedsChoice (honest first-sync answer!).
        let mut moved_no_base = LocalSnapshot {
            moved: true,
            ..LocalSnapshot::default()
        };
        moved_no_base
            .keeper_settings
            .insert("sync.list_folded".to_owned(), "25".to_owned());
        let rep_moved = diff(
            &moved_no_base,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(
            rep_moved.entries[0].outcome,
            DiffOutcome::ConflictNeedsChoice,
            "R2: moved device with no per-key base must flag conflict"
        );

        // Case 2: With trusted base matching local ("25" == base "25") -> safe to apply "12"!
        let mut with_matching_base = moved_no_base.clone();
        with_matching_base
            .synced_base
            .insert("sync.list_folded".to_owned(), "25".to_owned());
        let rep_base = diff(
            &with_matching_base,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(
            rep_base.entries[0].outcome,
            DiffOutcome::WouldApplyFromAccount
        );

        // Case 3 (B2): `!moved` with differing local value -> ConflictNeedsChoice.
        let mut unmoved = LocalSnapshot {
            moved: false,
            ..LocalSnapshot::default()
        };
        unmoved
            .keeper_settings
            .insert("sync.list_folded".to_owned(), "25".to_owned());
        let rep_unmoved = diff(
            &unmoved,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(
            rep_unmoved.entries[0].outcome,
            DiffOutcome::ConflictNeedsChoice
        );

        // Case 4 (B3): pending local deletion vs account value.
        let mut del_local = LocalSnapshot {
            moved: true,
            ..LocalSnapshot::default()
        };
        del_local
            .pending_changed
            .insert("sync.list_folded".to_owned());
        del_local
            .pending_changed
            .insert("favorites_collapsed".to_owned());
        let rep_safe = diff(
            &del_local,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let by_key: BTreeMap<_, _> = rep_safe
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();
        assert_eq!(
            by_key["sync.list_folded"],
            &DiffOutcome::ConflictNeedsChoice
        );
        assert_eq!(by_key["favorites_collapsed"], &DiffOutcome::Unchanged);

        let rep_legacy = diff(
            &del_local,
            &remote,
            FirstSyncPolicy::LocalPendingWins,
            RedactionMode::Strict,
        );
        let by_key_leg: BTreeMap<_, _> = rep_legacy
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();
        assert_eq!(
            by_key_leg["sync.list_folded"],
            &DiffOutcome::WouldDeleteOnAccount
        );

        // Case 5 (B3): remote deletion with trusted base.
        let mut with_base = LocalSnapshot {
            moved: true,
            ..LocalSnapshot::default()
        };
        with_base
            .keeper_settings
            .insert("sync.list_folded".to_owned(), "12".to_owned());
        with_base
            .synced_base
            .insert("sync.list_folded".to_owned(), "12".to_owned());
        with_base
            .keeper_settings
            .insert("favorites_collapsed".to_owned(), "true".to_owned());
        with_base
            .synced_base
            .insert("favorites_collapsed".to_owned(), "false".to_owned());
        let rep_rem = diff(
            &with_base,
            &[],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let by_key_rem: BTreeMap<_, _> = rep_rem
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();
        assert_eq!(
            by_key_rem["sync.list_folded"],
            &DiffOutcome::WouldDeleteLocally
        );
        assert_eq!(
            by_key_rem["favorites_collapsed"],
            &DiffOutcome::ConflictNeedsChoice
        );
    }

    /// Remote deletion privacy & active-work gates: deleting a synced opt-out
    /// (`notify.previews_enabled = "0"`, `update.auto = "0"`,
    /// `diagnostics.log_upload = "0"`, `recording.* = "0"`,
    /// `transcription.after_recording = "0"`), deleting `incognito.global = "1"`
    /// or `sdk_encryption`, or deleting `agents.server_url` /
    /// `transcription.*_model` / routing/capture keys MUST NOT bypass safety
    /// gates, while deleting a default-OFF opt-in (`telemetry.diagnostics = "1"`,
    /// `notes.embedding_model`, `debug.mode = "1"`) or safe preference clears
    /// cleanly.
    #[test]
    fn remote_deletions_evaluate_post_deletion_default_through_safety_gates() {
        let mut local = LocalSnapshot {
            moved: true,
            ..LocalSnapshot::default()
        };
        let seed = [
            // Default-ON consents opted out locally -> deleting weakens!
            ("update.auto", "0"),
            ("diagnostics.log_upload", "0"),
            ("notify.previews_enabled", "0"),
            // Privacy-ON / encryption -> deleting weakens!
            ("incognito.global", "1"),
            ("sdk_encryption", "on"),
            // Default-ON active-work opted out locally -> deleting restores capture/work!
            ("recording.microphone", "0"),
            ("recording.camera", "0"),
            ("recording.system_audio", "0"),
            ("transcription.after_recording", "0"),
            // Model / server_url / routing -> deleting disconnects or falls back!
            ("agents.server_url", "https://agents.example.test"),
            ("transcription.asr_model", "whisper-small"),
            ("sync.git_path", "/usr/bin/git"),
            // Default-OFF consents / active-work -> deleting tightens/disables safely!
            ("telemetry.diagnostics", "1"),
            ("notes.embedding_model", "model-x"),
            ("debug.mode", "1"),
            // Ordinary safe preference -> deleting clears cleanly!
            ("sync.list_folded", "12"),
        ];
        for (k, v) in seed {
            local.keeper_settings.insert(k.to_owned(), v.to_owned());
            local.synced_base.insert(k.to_owned(), v.to_owned());
        }

        let report = diff(
            &local,
            &[],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let by_key: BTreeMap<_, _> = report
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();

        for blocked in [
            "update.auto",
            "diagnostics.log_upload",
            "notify.previews_enabled",
            "incognito.global",
            "sdk_encryption",
        ] {
            assert_eq!(
                by_key[blocked],
                &DiffOutcome::BlockedConsent,
                "remote deletion of {blocked} MUST be BlockedConsent"
            );
        }
        for approval in [
            "recording.microphone",
            "recording.camera",
            "recording.system_audio",
            "transcription.after_recording",
            "agents.server_url",
            "transcription.asr_model",
            "sync.git_path",
        ] {
            assert_eq!(
                by_key[approval],
                &DiffOutcome::RequiresApproval,
                "remote deletion of {approval} MUST require approval"
            );
        }
        for safe_delete in [
            "telemetry.diagnostics",
            "notes.embedding_model",
            "debug.mode",
            "sync.list_folded",
        ] {
            assert_eq!(
                by_key[safe_delete],
                &DiffOutcome::WouldDeleteLocally,
                "remote deletion of {safe_delete} should safely clear locally"
            );
        }
    }

    /// I2 & R5: record scope validation refuses wrongly-scoped records, keeps
    /// pins distinct, checks BOTH `device_id` and `client_id` against
    /// `settings_devices` (catching adoption by another client), and warns on
    /// uninspected file layers.
    #[test]
    fn record_scope_pins_and_r5_banners_work() {
        let local = LocalSnapshot {
            device_id: Some("01JDEV".to_owned()),
            client_id: Some("my-client.1".to_owned()),
            moved: true,
            file_layers_inspected: false,
            ..LocalSnapshot::default()
        };
        let replica = ReplicaSnapshot {
            account_state: AccountState::Synced,
            records: vec![
                person_record("sync.git_path", "/usr/bin/git"),
                person_record("pin:sync.list_folded", "10"),
                device_record("01JDEV", "pin:sync.list_folded", "20"),
                person_record("sync.list_folded", "5"),
            ],
            bound_devices: BTreeMap::from([("01JOTHER".to_owned(), "other.1".to_owned())]),
        };
        let report = diff_snapshot(
            &local,
            &replica,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(report.device_binding, DeviceBindingStatus::Unbound);
        assert!(!report.file_layers_inspected);
        let table = report.render_table(true);
        assert!(table.contains("local file layers"));
        assert!(table.contains("not bound in settings_devices"));

        // Adopted by another client -> BoundToDifferentClient warning!
        let adopted = ReplicaSnapshot {
            bound_devices: BTreeMap::from([("01JDEV".to_owned(), "adopted-by-other.2".to_owned())]),
            ..replica.clone()
        };
        let rep_adopted = diff_snapshot(
            &local,
            &adopted,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(
            rep_adopted.device_binding,
            DeviceBindingStatus::BoundToDifferentClient
        );
        assert!(rep_adopted
            .render_table(true)
            .contains("different client_id"));

        // Matching both device_id and client_id -> BoundVerified!
        let verified = ReplicaSnapshot {
            bound_devices: BTreeMap::from([("01JDEV".to_owned(), "my-client.1".to_owned())]),
            ..replica
        };
        let rep_verified = diff_snapshot(
            &local,
            &verified,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(
            rep_verified.device_binding,
            DeviceBindingStatus::BoundVerified
        );

        let git = report
            .entries
            .iter()
            .find(|e| e.key == "sync.git_path")
            .expect("wrong-scope entry");
        assert_eq!(git.outcome, DiffOutcome::Refused);
        assert_eq!(git.reason, WRONG_SCOPE_REFUSAL);
    }

    /// S1: `UnknownNotSynced` must NEVER produce actionable sync decisions
    /// (`WouldDeleteLocally`, `WouldApplyFromAccount`, `WouldPushToAccount`,
    /// `WouldDeleteOnAccount`), even when a matching `synced_base` or pending
    /// local edit exists.
    #[test]
    fn unknown_account_state_never_produces_actionable_decisions() {
        let mut local = LocalSnapshot {
            device_id: Some("01JDEV".to_owned()),
            moved: true,
            ..LocalSnapshot::default()
        };
        // Matching synced_base that would look like a remote deletion if synced:
        local
            .keeper_settings
            .insert("favorites_collapsed".to_owned(), "true".to_owned());
        local
            .synced_base
            .insert("favorites_collapsed".to_owned(), "true".to_owned());
        // Pending local edit that would look like WouldPushToAccount if synced:
        local
            .keeper_settings
            .insert("sync.list_folded".to_owned(), "20".to_owned());
        local.pending_changed.insert("sync.list_folded".to_owned());
        // Local-only key without base or pending:
        local
            .keeper_settings
            .insert("ui.start_view".to_owned(), "river".to_owned());

        let report = diff_with_context(
            &local,
            &[person_record("notify.dnd_global", "1")],
            AccountState::UnknownNotSynced("settings_owner not pulled".to_owned()),
            None,
            FirstSyncPolicy::AccountWinsAll,
            RedactionMode::Strict,
        );
        for entry in &report.entries {
            assert!(
                !matches!(
                    entry.outcome,
                    DiffOutcome::WouldDeleteLocally
                        | DiffOutcome::WouldApplyFromAccount
                        | DiffOutcome::WouldPushToAccount
                        | DiffOutcome::WouldDeleteOnAccount
                ),
                "UnknownNotSynced must not emit actionable outcome for {}: {:?}",
                entry.key,
                entry.outcome
            );
        }
        let by_key: BTreeMap<&str, &DiffOutcome> = report
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();
        assert_eq!(
            by_key["favorites_collapsed"],
            &DiffOutcome::ConflictNeedsChoice
        );
        assert_eq!(
            by_key["sync.list_folded"],
            &DiffOutcome::ConflictNeedsChoice
        );
        assert_eq!(
            by_key["notify.dnd_global"],
            &DiffOutcome::ConflictNeedsChoice
        );
        assert_eq!(by_key["ui.start_view"], &DiffOutcome::LocalOnlyUnpublished);
    }

    /// S1: pending local values that `Settings::write` (`check_value`) or
    /// fail-closed `Shape` validation would reject MUST return `Refused`,
    /// never `WouldPushToAccount`.
    #[test]
    fn outbound_pending_values_validate_with_check_value_and_shape() {
        let mut local = LocalSnapshot {
            device_id: Some("01JDEV".to_owned()),
            moved: true,
            ..LocalSnapshot::default()
        };
        // Credential-shaped string on a normal preference:
        local.keeper_settings.insert(
            "favorites_collapsed".to_owned(),
            "sk-ant-1234567890abcdefghijklmnop".to_owned(),
        );
        local
            .pending_changed
            .insert("favorites_collapsed".to_owned());
        // Invalid credential choice on `sync.credential_source.*`:
        local.keeper_settings.insert(
            "sync.credential_source.primary".to_owned(),
            "raw-token-value".to_owned(),
        );
        local
            .pending_changed
            .insert("sync.credential_source.primary".to_owned());
        // Malformed shape literal (`recording.fps` allows only 15/30/60):
        local
            .keeper_settings
            .insert("recording.fps".to_owned(), "45".to_owned());
        local.pending_changed.insert("recording.fps".to_owned());

        // 1. Absent on account (`AccountWinsDefault`): all three refused, and
        //    invalid credential-choice text (`raw-token-value`) NEVER leaks in
        //    either Strict or OwnerScreen output!
        for mode in [RedactionMode::Strict, RedactionMode::OwnerScreen] {
            let rep_absent = diff(&local, &[], FirstSyncPolicy::AccountWinsDefault, mode);
            let by_absent: BTreeMap<&str, &DiffOutcome> = rep_absent
                .entries
                .iter()
                .map(|e| (e.key.as_str(), &e.outcome))
                .collect();
            assert_eq!(by_absent["favorites_collapsed"], &DiffOutcome::Refused);
            assert_eq!(by_absent["recording.fps"], &DiffOutcome::Refused);
            assert!(
                rep_absent
                    .entries
                    .iter()
                    .all(|e| e.outcome != DiffOutcome::WouldPushToAccount),
                "no invalid pending value may predict WouldPushToAccount: {:?}",
                rep_absent.entries
            );
            let rendered = rep_absent.render_table(true);
            let json_out = serde_json::to_string(&rep_absent).expect("json");
            assert!(
                !rendered.contains("raw-token-value") && !json_out.contains("raw-token-value"),
                "refused invalid credential choice leaked under {mode:?}:\n{rendered}"
            );
        }

        // 2. Conflicting remote record (`LocalPendingWins`): still refused!
        let rep_conflict = diff(
            &local,
            &[
                person_record("favorites_collapsed", "false"),
                person_record("recording.fps", "30"),
            ],
            FirstSyncPolicy::LocalPendingWins,
            RedactionMode::Strict,
        );
        let by_conflict: BTreeMap<&str, &DiffOutcome> = rep_conflict
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.outcome))
            .collect();
        assert_eq!(by_conflict["favorites_collapsed"], &DiffOutcome::Refused);
        assert_eq!(by_conflict["recording.fps"], &DiffOutcome::Refused);
    }

    #[test]
    fn live_catalog_translation_distinguishes_matching_conflicting_and_unresolved_refs() {
        let dev = "01JDEV10000000000000000000";
        let mut local = LocalSnapshot {
            keeper_settings: BTreeMap::from([
                (
                    "notes.active_vault".to_owned(),
                    "files:https://hq.example/alpha/notes".to_owned(),
                ),
                (
                    "tasks.ledger_vault".to_owned(),
                    "files:https://hq.example/alpha/old-tasks".to_owned(),
                ),
            ]),
            synced_base: BTreeMap::from([(
                "tasks.ledger_vault".to_owned(),
                "files:https://hq.example/alpha/old-tasks".to_owned(),
            )]),
            catalog_translated: true,
            untranslated_remote_keys: BTreeSet::from(["notes.embedding_model".to_owned()]),
            moved: true,
            device_id: Some(dev.to_owned()),
            ..LocalSnapshot::default()
        };
        let remote = vec![
            device_record(
                dev,
                "notes.active_vault",
                "files:https://hq.example/alpha/notes",
            ),
            device_record(
                dev,
                "tasks.ledger_vault",
                "files:https://hq.example/alpha/new-tasks",
            ),
            person_record(
                "notes.embedding_model",
                r#"{"provider":"openai:https://api.example.test","model":"text-embedding-3-small"}"#,
            ),
            person_record("account.settings_preview_opt_in", "1"),
        ];

        let report = diff(
            &local,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let by_key: BTreeMap<&str, (&DiffOutcome, &str)> = report
            .entries
            .iter()
            .map(|e| (e.key.as_str(), (&e.outcome, e.reason.as_str())))
            .collect();

        assert_eq!(by_key["notes.active_vault"].0, &DiffOutcome::Unchanged);
        assert_eq!(
            by_key["tasks.ledger_vault"].0,
            &DiffOutcome::WouldApplyFromAccount
        );
        assert_eq!(
            by_key["notes.embedding_model"].0,
            &DiffOutcome::RequiresApproval
        );
        assert_eq!(by_key["notes.embedding_model"].1, EMBEDDING_APPROVAL_NOTE);
        assert_eq!(
            by_key["account.settings_preview_opt_in"].0,
            &DiffOutcome::Refused,
            "remote account must never opt a device into preview sync"
        );

        // If `tasks.ledger_vault`'s remote drive is missing locally, live
        // preview holds it for approval instead of predicting WouldApplyFromAccount.
        local
            .untranslated_remote_keys
            .insert("tasks.ledger_vault".to_owned());
        let unresolved = diff(
            &local,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let tasks_entry = unresolved
            .entries
            .iter()
            .find(|e| e.key == "tasks.ledger_vault")
            .expect("tasks.ledger_vault entry");
        assert_eq!(tasks_entry.outcome, DiffOutcome::RequiresApproval);

        // If local `notes.active_vault` failed local catalog translation, even
        // an accidental string match must not report Unchanged.
        local
            .untranslated_local_keys
            .insert("notes.active_vault".to_owned());
        let untranslated_local = diff(
            &local,
            &remote,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let notes_entry = untranslated_local
            .entries
            .iter()
            .find(|e| e.key == "notes.active_vault")
            .expect("notes.active_vault entry");
        assert_eq!(notes_entry.outcome, DiffOutcome::RequiresApproval);

        // Pending local-only catalog key whose local translation failed (no
        // remote record yet) must NOT predict WouldPushToAccount — records.rs
        // returns Written::StaysHere when translation fails.
        let mut pending_untranslated = LocalSnapshot {
            keeper_settings: BTreeMap::from([(
                "notes.active_vault".to_owned(),
                "files-deadbeef".to_owned(),
            )]),
            pending_changed: BTreeSet::from(["notes.active_vault".to_owned()]),
            catalog_translated: true,
            untranslated_local_keys: BTreeSet::from(["notes.active_vault".to_owned()]),
            device_id: Some("dev-1".to_owned()),
            ..LocalSnapshot::default()
        };
        let pending_report = diff(
            &pending_untranslated,
            &[],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let pending_entry = pending_report
            .entries
            .iter()
            .find(|e| e.key == "notes.active_vault")
            .expect("pending notes.active_vault entry");
        assert_eq!(pending_entry.outcome, DiffOutcome::RequiresApproval);
        assert!(
            pending_report
                .entries
                .iter()
                .all(|e| e.outcome != DiffOutcome::WouldPushToAccount),
            "untranslated local catalog key must never predict WouldPushToAccount"
        );
        // Same if catalog was not translated at all (offline preview).
        pending_untranslated.catalog_translated = false;
        pending_untranslated.untranslated_local_keys.clear();
        let offline_pending = diff(
            &pending_untranslated,
            &[],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert!(
            offline_pending
                .entries
                .iter()
                .all(|e| e.outcome != DiffOutcome::WouldPushToAccount),
            "untranslated offline pending catalog key must never predict WouldPushToAccount"
        );
    }
}
