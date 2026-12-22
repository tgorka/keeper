//! A settings file saved in keeper's editor, published to its domain (epic
//! makidrive-home): the two commands the stone's viewer and the Files viewer
//! ask, right after a person's Save and when they open a file. Whether the
//! file is a settings document, what is written and every sentence is
//! `keeper_core::hq::publish`'s; this finds the file's domain and calls it,
//! here or, in daemon mode, in `keeperd`.
//!
//! These commands and `keeperd`'s window calls of the same names, which only
//! keeper's own window reaches, are the one way in: no operation of the
//! catalogue publishes.

use keeper_core::hq::publish::DriveFile;
use keeper_core::vm::IpcError;
use keeper_settings::publish::SettingsPublicationVm;
use serde::Deserialize;

use crate::files_entry_ipc::open_failure;
use crate::hq_ipc::Relayed;

/// The file an editor holds: the stone's by its entry, the Files viewer's by
/// its drive on this device and its path there.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum EditedFile {
    Entry { domain: String, entry_id: String },
    Held { profile_id: String, subpath: String },
}

impl EditedFile {
    /// Its domain, and itself there; `None` for a drive this device does not
    /// hold.
    fn located(self) -> Option<(String, DriveFile)> {
        match self {
            Self::Entry { domain, entry_id } => Some((domain, DriveFile::Entry(entry_id))),
            Self::Held {
                profile_id,
                subpath,
            } => crate::files_drives::by_id(&profile_id)
                .map(|held| (held.domain, DriveFile::Path(subpath))),
        }
    }
}

/// The person saved `text` in `file`: publish it if it is a settings file of
/// their own drive, and say how it stands; `null` for any other file.
#[tauri::command]
pub async fn settings_publish(
    file: EditedFile,
    text: String,
) -> Result<Relayed<Option<SettingsPublicationVm>>, IpcError> {
    ask("settings_publish", file, text).await
}

/// How `file`, holding `text`, stands with the domain it is a document of;
/// `null` for any other file. It publishes nothing.
#[tauri::command]
pub async fn settings_publication(
    file: EditedFile,
    text: String,
) -> Result<Relayed<Option<SettingsPublicationVm>>, IpcError> {
    ask("settings_publication", file, text).await
}

async fn ask(
    command: &'static str,
    file: EditedFile,
    text: String,
) -> Result<Relayed<Option<SettingsPublicationVm>>, IpcError> {
    let located = tauri::async_runtime::spawn_blocking(move || file.located())
        .await
        .map_err(|error| open_failure(error.to_string()))?;
    let Some((domain, file)) = located else {
        return Ok(Relayed::Here(None));
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "file": file, "text": text});
        return crate::relay::call(command, args).await.map(Relayed::Pair);
    }
    // With no agents server there is no domain to be in.
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(None));
    };
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(if command == "settings_publish" {
            hq.publish_settings(&domain, &file, &text)
        } else {
            hq.settings_publication(&domain, &file, &text)
        })
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two shapes the webview sends (`EditedFile` in `ipc/client.ts`).
    #[test]
    fn a_file_is_named_by_its_entry_or_by_its_held_drive() {
        let entry = serde_json::json!({"domain": "own", "entryId": "e1"});
        let entry: EditedFile = serde_json::from_value(entry).expect("the stone's");
        assert_eq!(
            entry.located(),
            Some(("own".to_owned(), DriveFile::Entry("e1".to_owned())))
        );
        let held = serde_json::json!({"profileId": "files-none", "subpath": "settings/a.toml"});
        let held: EditedFile = serde_json::from_value(held).expect("the Files viewer's");
        assert_eq!(held.located(), None, "no such drive here");
    }
}
