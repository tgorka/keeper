//! What the account's settings sync needs from this device, and how a pulled
//! value lands here (Epic 84, AD-320–AD-325).
//!
//! `keeper-core` decides everything about the person's files — which keys
//! travel, how two devices merge, what a drive or a provider looks like in
//! `drives.toml` — but it cannot see `sync.db` (AD-40), the keychain's
//! contents or the live state beside a setting. This module is those three
//! facts: the drives, providers and Matrix accounts this device has, as
//! portable records with the *choice* of credential and never a credential;
//! and the one table that says which pulled key has in-memory state that a
//! plain registry write would leave stale.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use keeper_core::error::CoreError;
use keeper_core::org_account::device_state::{DeviceStateFile, MatrixState, ProviderState};
use keeper_core::org_account::manifest::{DriveRecord, MatrixRecord, ProviderRecord};
use keeper_core::org_account::settings_sync::{self, Catalog};
use keeper_core::platform::Platform;
use keeper_core::providers::store;
use keeper_core::registry;

/// This device's drives, model providers and Matrix accounts as the person's
/// manifests describe them, plus the catalog that translates the settings
/// that name one of them.
pub(crate) struct Mine {
    pub catalog: Catalog,
    /// `None` when the drive list could not be read: `drives.toml` is then
    /// left as it is, rather than this device leaving every drive in it.
    pub drives: Option<Vec<DriveRecord>>,
    pub providers: Vec<ProviderRecord>,
    pub matrix: Vec<MatrixRecord>,
    /// This device as its `device.<slug>.toml` describes it (AD-328), or
    /// `None` when its drives or their schedules could not be read — then
    /// the file is left as it is rather than written without them.
    pub device: Option<DeviceStateFile>,
}

/// Read [`Mine`] for the configured account `account_id`.
pub(crate) fn gather(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    account_id: &str,
) -> Result<Mine, CoreError> {
    let catalog = catalog(platform.as_ref(), data_dir, account_id)?;

    let listing = store::list_providers(data_dir)?;
    let mut providers = Vec::with_capacity(listing.rows.len());
    let mut provider_states = Vec::with_capacity(listing.rows.len());
    for row in &listing.rows {
        let provider = &row.provider;
        let bound = registry::get_bots_provider_credential_source(
            data_dir,
            &provider.id,
            Some(account_id),
        )?
        .is_some();
        let credential = if bound { "account" } else { "own" };
        let read_timeout_ms = row.read_timeout_ms.and_then(|ms| u64::try_from(ms).ok());
        provider_states.push(ProviderState {
            kind: provider.kind.as_registry_str().to_owned(),
            name: provider.name.clone(),
            base_url: provider.base_url.clone(),
            read_timeout_ms,
            credential: credential.to_owned(),
            extra: BTreeMap::new(),
        });
        providers.push(ProviderRecord {
            kind: provider.kind.as_registry_str().to_owned(),
            name: provider.name.clone(),
            base_url: provider.base_url.clone(),
            credential: credential.to_owned(),
            read_timeout_ms,
            devices: Vec::new(),
            extra: BTreeMap::new(),
        });
    }

    let accounts = registry::list_accounts(data_dir)?;
    // Muted networks are this install's, not one account's: every account
    // carries the list, and a restore puts back their union.
    let muted = registry::get_muted_networks(data_dir)?;
    let mut matrix = Vec::with_capacity(accounts.len());
    let mut matrix_states = Vec::with_capacity(accounts.len());
    for row in accounts {
        let kind = matrix_kind(row.provider.as_deref()).to_owned();
        matrix_states.push(MatrixState {
            user_id: row.user_id.clone(),
            homeserver_url: row.homeserver_url.clone(),
            kind: kind.clone(),
            hue_index: row.hue_index.map(i64::from),
            muted_networks: muted.clone(),
            extra: BTreeMap::new(),
        });
        matrix.push(MatrixRecord {
            user_id: row.user_id,
            homeserver_url: row.homeserver_url,
            kind,
            devices: Vec::new(),
            extra: BTreeMap::new(),
        });
    }

    // `keeper-files` drives with roles (119.4-AC12); a held domain that does
    // not read leaves the file unwritten, like an unread drive list.
    let files_drives = crate::files_drives::device_drives();
    let device = files_drives.map(|files_drives| DeviceStateFile {
        drives: Vec::new(),
        providers: provider_states,
        matrix: matrix_states,
        files_drives,
        // This device's fingerprint is set by the caller, who knows the
        // sign-in it is keyed to.
        machine: None,
        extra: BTreeMap::new(),
    });
    Ok(Mine {
        catalog,
        drives: Some(Vec::new()),
        providers,
        matrix,
        device,
    })
}

/// The catalog a pulled setting is translated against, bound to the
/// configured account and trusting only its own origins (F5): a pulled
/// "use my account" for a drive or provider elsewhere is not applied.
/// Git drives ended with 121.4, so the drive list is known and empty: a
/// setting naming one resolves to nothing, and a files drive resolves
/// through `files_drives`.
pub(crate) fn catalog(
    platform: &dyn Platform,
    data_dir: &Path,
    account_id: &str,
) -> Result<Catalog, CoreError> {
    let mut catalog = Catalog::with_providers(data_dir, Some(Vec::new()))?;
    catalog.account_id = Some(account_id.to_owned());
    catalog.files_drives = crate::files_drives::held_references();
    let descriptor = crate::account_ipc::descriptor().filter(|d| d.id == account_id);
    if let Some(d) = &descriptor {
        catalog.trusted_origins = d.trusted_origins();
    }
    // A pulled `forge:<id>` applies only to a drive at that source's origin,
    // and only for a source this device can get a token for.
    catalog.forge_origins = keeper_core::forges::token_origins(
        platform,
        descriptor.as_ref(),
        keeper_core::forges::BUILTIN_GITHUB_CLIENT_ID,
    );
    Ok(catalog)
}

/// A Matrix account's login mechanism as the manifest names it; a legacy row
/// that never recorded one signed in with a password.
fn matrix_kind(provider: Option<&str>) -> &str {
    provider.unwrap_or("password")
}

// The record path (story 121.1): this device's `settings` table and its
// catalog as keeper-settings' ports.

/// Prefix for sync drive credential source keys in the settings table.
const SYNC_CREDENTIAL: &str = "sync.credential_source.";

/// Prefix for bot provider credential source keys in the settings table.
const BOTS_CREDENTIAL: &str = "bots.provider_credential_source.";

/// Device `settings` table adapter for `keeper_settings`.
pub(crate) struct RecordTable<'a> {
    /// Directory containing the device registry database.
    pub data_dir: &'a Path,
}

impl keeper_settings::Table for RecordTable<'_> {
    /// The table's own row, never a layer file's override: a value pinned by
    /// `keeper.<host>.toml` or a folder must not become the person's record.
    fn get(&self, key: &str) -> Option<String> {
        registry::stored_settings(self.data_dir, &[key])
            .ok()
            .and_then(|mut rows| rows.remove(key))
    }

    /// A synced key is written as a sync writes it; the only other keys the
    /// record path writes are device-local: the restore, move and seed markers
    /// and a moved device's noted changes.
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let written = if settings_sync::synced_file(key).is_some() {
            registry::apply_synced_setting(self.data_dir, key, Some(value))
        } else if key.starts_with("account.")
            && (key.ends_with(".restored")
                || key.ends_with(".moved")
                || key.ends_with(".changed")
                || key.ends_with(".seeded"))
        {
            registry::set_setting(self.data_dir, key, value)
        } else {
            return Err(format!(
                "{key} is neither a synced setting nor a device-local record-path key"
            ));
        };
        written.map_err(|err| err.to_string())
    }

    /// A value a record applies: never heard by the settings observer, so
    /// it is never noted as this device's change (story 121.2).
    fn set_applied(&self, key: &str, value: &str) -> Result<(), String> {
        registry::with_observer_suppressed(|| self.set(key, value))
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        if settings_sync::synced_file(key).is_some() {
            registry::apply_synced_setting(self.data_dir, key, None).map_err(|err| err.to_string())
        } else {
            Err(format!("key `{key}` is not a synced setting"))
        }
    }

    fn rows(&self) -> BTreeMap<String, String> {
        settings_sync::stored_rows(self.data_dir).unwrap_or_default()
    }
}

/// Device catalog adapter translating between stored settings and portable records.
pub(crate) struct RecordCatalog<'a>(pub &'a Catalog);

impl keeper_settings::Translate for RecordCatalog<'_> {
    fn record_value(&self, key: &str, stored: &str) -> Option<String> {
        if key.starts_with(SYNC_CREDENTIAL) || key.starts_with(BOTS_CREDENTIAL) {
            if stored.starts_with("account") {
                Some(String::from("account"))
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

    /// Coerce a template or layer TOML value using the settings key's own
    /// shape (`FlagOnOff`, `FlagTrueFalse`, `Flag01`, `Int` bounds, `Choice`)
    /// so malformed template values are rejected and every boolean lands in
    /// the spelling its getter reads. Non-preference records (`offer:*`,
    /// `roles:*`) fall back to plain scalar coercion.
    fn coerce(&self, key: &str, value: &toml::Value) -> Option<String> {
        if let Some(spec) = keeper_settings_api::keys::spec(key) {
            spec.shape.coerce(key, value).ok()
        } else {
            match value {
                toml::Value::String(text) => Some(text.clone()),
                toml::Value::Boolean(on) => Some(if *on { "1" } else { "0" }.to_owned()),
                toml::Value::Integer(number) => Some(number.to_string()),
                toml::Value::Float(number) => Some(number.to_string()),
                _ => None,
            }
        }
    }
}

/// Drive in-memory state in the running window for synced or seeded keys that
/// a plain registry write would otherwise leave stale until a restart.
///
/// Blocking: called from the account blocking pool after `Settings::apply` or
/// `seed::seed_once`. Any facade setter that also writes the resolved value
/// back to SQLite is wrapped under `with_observer_suppressed` and restores the
/// raw stored row so a file layer override never leaks into the table.
pub(crate) fn apply_live_effects(
    app: Option<&tauri::AppHandle>,
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    keys: &[String],
) {
    use tauri::Manager;

    // With the service, no record of the person's settings syncs in this window,
    // and what these effects reach (the notes, the tray's notes) is not its own.
    if crate::hq_ipc::in_daemon_mode() {
        return;
    }
    if keys.is_empty() {
        return;
    }

    let mut voice = false;
    let mut turn_picks = false;
    let mut embedding = false;
    let mut telemetry = false;
    let mut default_agent = false;
    let mut agents_hq = false;

    for key in keys {
        match key.as_str() {
            "notify.previews_enabled" => {
                if let Some(app) = app {
                    let raw = registry::stored_settings(data_dir, &[key.as_str()])
                        .ok()
                        .and_then(|mut rows| rows.remove(key));
                    let _ = registry::with_observer_suppressed(|| -> Result<(), CoreError> {
                        let enabled = registry::get_notify_previews(data_dir)?;
                        app.state::<crate::ipc::AppState>()
                            .accounts
                            .notify_previews_set(platform, enabled)?;
                        registry::apply_synced_setting(data_dir, key, raw.as_deref())
                    });
                }
            }
            "notify.dnd_global" => {
                if let Some(app) = app {
                    let raw = registry::stored_settings(data_dir, &[key.as_str()])
                        .ok()
                        .and_then(|mut rows| rows.remove(key));
                    let _ = registry::with_observer_suppressed(|| -> Result<(), CoreError> {
                        let enabled = registry::get_dnd_global(data_dir)?;
                        app.state::<crate::ipc::AppState>()
                            .accounts
                            .dnd_set(platform, enabled)?;
                        registry::apply_synced_setting(data_dir, key, raw.as_deref())
                    });
                }
            }
            "notify.dock_badge_mode" => {
                if let Some(app) = app {
                    let raw = registry::stored_settings(data_dir, &[key.as_str()])
                        .ok()
                        .and_then(|mut rows| rows.remove(key));
                    let _ = registry::with_observer_suppressed(|| -> Result<(), CoreError> {
                        let mode = registry::get_dock_badge_mode(data_dir)?;
                        let state = app.state::<crate::ipc::AppState>();
                        tauri::async_runtime::handle()
                            .block_on(state.accounts.dock_badge_mode_set(platform, mode))?;
                        registry::apply_synced_setting(data_dir, key, raw.as_deref())
                    });
                }
            }
            "system.menu_bar_presence" => {
                #[cfg(desktop)]
                if let (Some(app), Ok(enabled)) = (app, registry::get_menu_bar_presence(data_dir)) {
                    let handle = app.clone();
                    if let Err(error) = app.run_on_main_thread(move || {
                        crate::tray::set_tray_presence(&handle, enabled);
                    }) {
                        tracing::warn!(%error, "account: the menu-bar icon did not follow the synced setting");
                    }
                }
            }
            "debug.mode" => {
                if let Ok(enabled) = registry::get_debug_mode(data_dir) {
                    crate::debug_log::set_enabled(enabled);
                }
            }
            "telemetry.diagnostics" | "telemetry.product_analytics" => {
                telemetry = true;
            }
            "notes.embedding_model" => {
                embedding = true;
            }
            "voice.wake_enabled" | "voice.wake_phrase" | "voice.stop_phrase" | "voice.locale"
            | "voice.target" => {
                voice = true;
            }
            "transcription.vad_model" | "transcription.smart_turn_model" => {
                turn_picks = true;
            }
            "agents.default" => {
                default_agent = true;
            }
            "agents.server_url" | "agents.view_mode" => {
                agents_hq = true;
            }
            _ => {}
        }
    }

    if telemetry {
        if let Some(app) = app {
            crate::telemetry_ipc::consent_changed(app, "synced settings applied");
        }
    }
    if voice {
        crate::voice_ipc::settings_applied();
    } else if turn_picks {
        crate::voice_ipc::announce_wake();
    }
    if embedding {
        crate::notes_ipc::embedding_model_applied();
    }
    if default_agent {
        if let Some(app) = app {
            crate::hq_ipc::default_agent_applied(app);
        }
    }
    if agents_hq {
        crate::hq_ipc::reconcile();
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    crate::wire::agent_settings_maybe_changed();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use keeper_settings::{Table, Translate};

    #[test]
    fn a_matrix_row_with_no_recorded_mechanism_is_a_password_login() {
        assert_eq!(matrix_kind(None), "password");
        assert_eq!(matrix_kind(Some("beeper")), "beeper");
    }

    #[test]
    fn record_table_allows_seeded_marker_and_rejects_unknown_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let table = RecordTable {
            data_dir: dir.path(),
        };
        table
            .set("account.acct.seeded", "pending")
            .expect("pending mark writes");
        assert_eq!(table.get("account.acct.seeded").as_deref(), Some("pending"));
        table
            .set("account.acct.seeded", "1")
            .expect("done mark writes");
        assert_eq!(table.get("account.acct.seeded").as_deref(), Some("1"));
        assert!(table.set("not.a.known.key", "1").is_err());
    }

    #[test]
    fn record_catalog_coerces_by_key_shape_and_rejects_malformed_values() {
        let catalog = Catalog::default();
        let tr = RecordCatalog(&catalog);
        assert_eq!(
            tr.coerce("honor_remote_deletions", &toml::Value::Boolean(true))
                .as_deref(),
            Some("on")
        );
        assert_eq!(
            tr.coerce("favorites_collapsed", &toml::Value::Boolean(true))
                .as_deref(),
            Some("true")
        );
        assert_eq!(
            tr.coerce("notify.dnd_global", &toml::Value::Boolean(true))
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            tr.coerce("recording.fps", &toml::Value::Integer(30))
                .as_deref(),
            Some("30")
        );
        assert_eq!(
            tr.coerce("recording.fps", &toml::Value::String("bogus".to_owned())),
            None
        );
        assert_eq!(
            tr.coerce("undo_send.window", &toml::Value::Integer(999)),
            None
        );
    }
}
