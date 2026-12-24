//! Restoring this device from `device.<slug>.toml` (Epic 85, AD-328, AD-329):
//! files-drive roles, model providers and Matrix accounts.

use std::path::Path;
use std::sync::Arc;

use keeper_core::error::CoreError;
use keeper_core::org_account::device_state::{
    DeviceStateFile, ProviderState, RestorePending, RestorePlan,
};
use keeper_core::org_account::settings_sync::Catalog;
use keeper_core::platform::Platform;
use keeper_core::providers::{self, store, Provider, ProviderKind};
use keeper_core::registry;
use tauri::AppHandle;

use crate::account_settings;

/// This device's file as the next sync writes it: its current state, plus
/// everything still waiting to be restored — a drive table, a provider or a
/// Matrix account not yet here — so nothing waiting is ever dropped from
/// the file; with the fields the tip carries that this build does not know
/// kept at the file, provider and account level.
pub(crate) fn rendered(
    mine: &DeviceStateFile,
    pending: &RestorePending,
    tip: Option<&DeviceStateFile>,
) -> DeviceStateFile {
    let mut file = mine.clone();
    for provider in &pending.providers {
        if !file.providers.iter().any(|p| p.key() == provider.key()) {
            file.providers.push(provider.clone());
        }
    }
    for account in &pending.matrix {
        if !file
            .matrix
            .iter()
            .any(|m| m.user_id.trim() == account.user_id.trim())
        {
            file.matrix.push(account.clone());
        }
    }
    for entry in &pending.files_drives {
        if !file.files_drives.iter().any(|e| e.drive == entry.drive) {
            file.files_drives.push(entry.clone());
        }
    }
    if let Some(tip) = tip {
        file.extra = tip.extra.clone();
        for provider in &mut file.providers {
            let Some(old) = tip.providers.iter().find(|p| p.key() == provider.key()) else {
                continue;
            };
            provider.extra = old.extra.clone();
        }
        for account in &mut file.matrix {
            if let Some(old) = tip
                .matrix
                .iter()
                .find(|a| a.user_id.trim() == account.user_id.trim())
            {
                account.extra = old.extra.clone();
            }
        }
    }
    file
}

// ---------------------------------------------------------------------------
// Restoring this device (AD-329)
// ---------------------------------------------------------------------------

/// What one restore pass created.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub drives: usize,
    pub providers: usize,
}

/// Restore what `plan` names that this device lacks (the first restore;
/// `None` on every later sync), then retry what `pending` holds — each
/// idempotent against identity, so nothing already here is made twice.
/// Everything that could not be made yet, bar a table that can never be,
/// comes back in `pending`.
pub(crate) fn run(
    app: Option<&AppHandle>,
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    account_id: &str,
    plan: Option<RestorePlan>,
    pending: &mut RestorePending,
) -> Result<Outcome, CoreError> {
    let mut outcome = Outcome::default();
    let (plan_providers, plan_matrix, plan_files) = plan
        .map(|plan| (plan.providers, plan.matrix, plan.files_drives))
        .unwrap_or_default();
    // `keeper-files` drives (119.4-AC12): roles and default pins come back
    // where this device holds the drive; the Files pane asks for the folder.
    // One whose domain or drive is not here yet waits.
    let queued = std::mem::take(&mut pending.files_drives);
    let (waiting, restored) =
        crate::files_drives::restore_device_drives(queued.into_iter().chain(plan_files).collect());
    pending.files_drives = waiting;
    outcome.drives += restored;
    if outcome.drives > 0 {
        drives_added(app);
    }

    // Providers; one that could not be added waits.
    let catalog = catalog_of(platform.as_ref(), data_dir, account_id)?;
    let queued = std::mem::take(&mut pending.providers);
    for state in queued.into_iter().chain(plan_providers) {
        let key = state.key();
        if catalog.providers.iter().any(|(_, p)| *p == key)
            || pending.providers.iter().any(|p| p.key() == key)
        {
            continue;
        }
        match add_provider_state(data_dir, account_id, &state) {
            Ok(_) => outcome.providers += 1,
            Err(why) => {
                tracing::warn!(%why, "account: a model provider was not restored; it waits");
                pending.providers.push(state);
            }
        }
    }
    // Matrix accounts wait for their sign-in; their preferences go on when
    // each is added (`account_ipc::matrix_account_added`).
    for account in plan_matrix {
        if !pending
            .matrix
            .iter()
            .any(|m| m.user_id.trim() == account.user_id.trim())
        {
            pending.matrix.push(account);
        }
    }
    Ok(outcome)
}

fn catalog_of(
    platform: &dyn Platform,
    data_dir: &Path,
    account_id: &str,
) -> Result<Catalog, CoreError> {
    account_settings::catalog(platform, data_dir, account_id)
}

/// What a saved drive sets moving, as `sync_profile_save` does: the sessions
/// roots and the recordings archive follow the profile list.
fn drives_added(app: Option<&AppHandle>) {
    use tauri::Manager;

    let Some(app) = app else {
        return;
    };
    crate::sessions_root::refresh(app);
    crate::ipc::spawn_recordings_index_rebuild(
        app.state::<crate::ipc::AppState>().inner(),
        crate::ipc::RecordingsIndexTrigger::because("a drive was restored from the account"),
    );
}

/// Add a provider from this device's file, with its read timeout and — when
/// it used the account — its account credential; `own` is left
/// for the person, whom the provider's health then asks for its key.
fn add_provider_state(
    data_dir: &Path,
    account_id: &str,
    state: &ProviderState,
) -> Result<String, String> {
    let kind = ProviderKind::from_registry_str(&state.kind)
        .ok_or_else(|| format!("this keeper cannot talk to a {} provider", state.kind))?;
    let base_url = providers::parse_base_url(&state.base_url)
        .map_err(|error| format!("{}: {error}", state.base_url))?
        .normalized;
    let provider = Provider {
        id: keeper_agent::sessions::new_id(),
        kind,
        name: state.name.clone(),
        base_url,
        created_ms: chrono::Utc::now().timestamp_millis(),
    };
    let account = (state.credential == "account").then_some(account_id);
    add_provider(data_dir, &provider, account, state.read_timeout_ms)
        .map_err(|error| error.to_string())?;
    Ok(provider.id)
}

/// Write a provider the account describes: the row, its read timeout and
/// its account credential when `account` is set. All or nothing: a failed
/// write removes what was written.
pub(crate) fn add_provider(
    data_dir: &Path,
    provider: &Provider,
    account: Option<&str>,
    read_timeout_ms: Option<u64>,
) -> Result<(), CoreError> {
    let written = (|| -> Result<(), CoreError> {
        store::insert_provider(data_dir, provider)?;
        if let Some(ms) = read_timeout_ms {
            store::set_provider_read_timeout(
                data_dir,
                &provider.id,
                Some(i64::try_from(ms).unwrap_or(i64::MAX)),
            )?;
        }
        if let Some(account_id) = account {
            registry::set_bots_provider_credential_source(
                data_dir,
                &provider.id,
                Some("account"),
                Some(account_id),
            )?;
        }
        Ok(())
    })();
    if let Err(error) = written {
        let undone = store::delete_provider(data_dir, &provider.id).and_then(|()| {
            registry::set_bots_provider_credential_source(data_dir, &provider.id, None, None)
        });
        if let Err(undo) = undone {
            tracing::warn!(%undo, "account: a half-added provider could not be removed");
        }
        return Err(error);
    }
    crate::notes_vault::embedding_provider_changed();
    Ok(())
}

/// The record path's restore (story 121.1, D-27): this device's settings,
/// its offers and its drives' roles from the person's records, once per
/// install (the device-local `account.<id>.restored` marker), never a pin or
/// a folder path, and never listening switched on.
pub(crate) fn restore_records(
    settings: &keeper_settings::Settings,
    data_dir: &Path,
    catalog: &Catalog,
    account_id: &str,
) -> Result<keeper_settings::restore::Restored, keeper_settings::SettingsError> {
    keeper_settings::restore::restore(
        settings,
        &account_settings::RecordTable { data_dir },
        &account_settings::RecordCatalog(catalog),
        account_id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `openai` provider travels in the device file as the word it is
    /// stored as — the file holds the kind as an opaque string — and comes
    /// back as an `openai` provider; a word this build does not
    /// speak is still refused rather than read as another kind.
    #[test]
    fn an_openai_device_record_is_restored_as_an_openai_provider() {
        let file = DeviceStateFile {
            providers: vec![ProviderState {
                kind: "openai".to_owned(),
                name: "CLIProxyAPI".to_owned(),
                base_url: "https://cliproxy.acme.dev:8452/".to_owned(),
                credential: "own".to_owned(),
                ..ProviderState::default()
            }],
            ..DeviceStateFile::default()
        };
        let text = file.render().expect("renders");
        let back = DeviceStateFile::parse(text.as_bytes()).expect("parses");
        let state = back.providers.first().expect("the provider travelled");
        assert_eq!(state.kind, "openai");

        let dir = tempfile::tempdir().expect("data directory");
        let id = add_provider_state(dir.path(), "acct", state).expect("restored");
        let row = store::get_provider(dir.path(), &id)
            .expect("reads")
            .expect("present");
        assert_eq!(row.provider.kind, ProviderKind::OpenAi);
        assert_eq!(row.provider.base_url, "https://cliproxy.acme.dev:8452");

        let omp = ProviderState {
            kind: "omp".to_owned(),
            ..state.clone()
        };
        assert_eq!(
            add_provider_state(dir.path(), "acct", &omp),
            Err("this keeper cannot talk to a omp provider".to_owned())
        );
    }

    /// F8/m11: what waits is written back into the file, never dropped, and
    /// unknown fields a newer keeper wrote at the file or provider level survive.
    #[test]
    fn the_rendered_file_keeps_what_waits_and_unknown_fields() {
        let mine_provider = ProviderState {
            kind: "openai".to_owned(),
            name: "CLIProxyAPI".to_owned(),
            base_url: "https://cliproxy.acme.dev:8452".to_owned(),
            credential: "own".to_owned(),
            ..ProviderState::default()
        };
        let mine = DeviceStateFile {
            providers: vec![mine_provider.clone()],
            ..DeviceStateFile::default()
        };
        let waiting = ProviderState {
            name: "Other".to_owned(),
            base_url: "https://other.acme.dev".to_owned(),
            ..mine_provider.clone()
        };
        let pending = RestorePending {
            providers: vec![waiting],
            ..RestorePending::default()
        };
        let mut old = mine_provider;
        old.extra.insert("future_knob".to_owned(), 7.into());
        let tip = DeviceStateFile {
            providers: vec![old],
            ..DeviceStateFile::default()
        };
        let file = rendered(&mine, &pending, Some(&tip));
        assert_eq!(
            file.providers.len(),
            2,
            "the waiting provider stays in the file"
        );
        let kept = file
            .providers
            .iter()
            .find(|p| p.name == "CLIProxyAPI")
            .expect("this device's provider");
        assert_eq!(kept.extra["future_knob"].as_integer(), Some(7));
    }
}
