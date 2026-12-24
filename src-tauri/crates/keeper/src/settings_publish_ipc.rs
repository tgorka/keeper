//! A settings file saved in keeper's editor, published to its domain (epic
//! makidrive-home): the two commands the stone's viewer and the Files viewer
//! ask, right after a person's Save and when they open a file. Whether the
//! file is a settings document, what is written and every sentence is
//! `keeper_hq_client::publish`'s; this finds the file's domain and calls it,
//! here or, in daemon mode, in `keeperd`.
//!
//! These commands and `keeperd`'s window calls of the same names, which only
//! keeper's own window reaches, are the one way in: no operation of the
//! catalogue publishes.

use keeper_core::vm::IpcError;
use keeper_hq_client::publish::DriveFile;
use keeper_settings::publish::SettingsPublicationVm;
use serde::Deserialize;

use crate::files_entry_ipc::open_failure;
use crate::hq_ipc::Relayed;

/// The file an editor holds: the stone's by its entry (and the name it was
/// given there since, if any), the Files viewer's by its drive on this device
/// and its path there.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum EditedFile {
    Entry {
        server: String,
        domain: String,
        entry_id: String,
        #[serde(default)]
        name: Option<String>,
    },
    Held {
        profile_id: String,
        subpath: String,
    },
}

/// An [`EditedFile`] found: its agents server, where the editor knows it, its
/// domain, and itself there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Located {
    server: Option<String>,
    domain: String,
    file: DriveFile,
}

impl EditedFile {
    /// Where it is; `None` for a drive this device does not hold.
    fn located(self) -> Option<Located> {
        match self {
            Self::Entry {
                server,
                domain,
                entry_id: entry,
                name,
            } => Some(Located {
                server: Some(server),
                domain,
                file: match name {
                    Some(name) => DriveFile::Renamed { entry, name },
                    None => DriveFile::Entry(entry),
                },
            }),
            Self::Held {
                profile_id,
                subpath,
            } => crate::files_drives::by_id(&profile_id).map(|held| Located {
                server: None,
                domain: held.domain,
                file: DriveFile::Path(subpath),
            }),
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
    let Some(located) = located else {
        return Ok(Relayed::Here(None));
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return pair::ask(command, &located, &text).await;
    }
    // With no agents server there is no domain to be in.
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(None));
    };
    let Located { domain, file, .. } = located;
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

/// Daemon mode: keeperd's answer, or, from a keeperd older than these calls
/// (it still attaches: they are no part of the catalogue both compare), what
/// the window can say itself.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod pair {
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use keeper_accounts::DomainsVm;
    use keeper_accounts_api::DomainKind;
    use keeper_core::vm::IpcError;
    use keeper_hq_client::publish::DriveFile;
    use keeper_settings::publish::{NotPublished, SettingsPublicationVm};
    use keeper_settings_api::publish::{document_at, renamed};
    use serde_json::{json, Value};

    use super::Located;
    use crate::core_ipc::{person_call, CoreError};
    use crate::hq_ipc::Relayed;
    use crate::relay;

    /// How long the person's domains are waited for.
    const DOMAINS_WITHIN: Duration = Duration::from_secs(5);

    pub(super) async fn ask(
        command: &str,
        located: &Located,
        text: &str,
    ) -> Result<Relayed<Option<SettingsPublicationVm>>, IpcError> {
        let args = json!({"domain": located.domain, "file": located.file, "text": text});
        match person_call("window.call", json!({"command": command, "args": args})).await {
            Ok(answer) => relay::called(answer)?
                .map(Relayed::Pair)
                .map_err(|error| relay::from_window(&error)),
            Err(error) if is_older(&error) => Ok(Relayed::Here(
                // Asked of a file nobody saved, it has nothing to say.
                if command == "settings_publish" && is_document(located).await {
                    Some(NotPublished::OlderService.into())
                } else {
                    None
                },
            )),
            Err(error) => Err(relay::from_core(&error)),
        }
    }

    /// Whether keeperd does not know the call, or not all it was given.
    pub(super) fn is_older(error: &CoreError) -> bool {
        matches!(error.code.as_str(), "NOT_FOUND" | "INVALID_ARGUMENT")
    }

    /// Whether the file is a settings document of a personal domain, from
    /// what an older keeperd answers.
    pub(super) async fn is_document(located: &Located) -> bool {
        let path = match &located.file {
            DriveFile::Path(path) => Some(path.clone()),
            DriveFile::Entry(entry) => settings_path(located, entry).await,
            DriveFile::Renamed { entry, name } => settings_path(located, entry)
                .await
                .map(|path| renamed(&path, name)),
        };
        path.is_some_and(|path| document_at(&path).is_some()) && is_personal(&located.domain).await
    }

    /// The path of `entry` when it lies in the `settings` folder of one of its
    /// domain's drives.
    async fn settings_path(located: &Located, entry: &str) -> Option<String> {
        let target = json!({"server": located.server, "domain": located.domain});
        let drives = person_call("files.drives", json!({"target": target}))
            .await
            .ok()?;
        for drive in drives["drives"].as_array()? {
            let asked = json!({"target": target, "drive": drive["name"], "path": "settings"});
            // A drive with no such folder.
            let Ok(listed) = person_call("files.ls", asked).await else {
                continue;
            };
            let entries = listed["entries"].as_array().into_iter().flatten();
            let found = entries.into_iter().find(|listed| listed["id"] == entry);
            if let Some(path) = found.and_then(|found| found["path"].as_str()) {
                return Some(path.to_owned());
            }
        }
        None
    }

    async fn is_personal(domain: &str) -> bool {
        let first: Arc<Mutex<Option<Value>>> = Arc::default();
        let kept = Arc::clone(&first);
        let asked = relay::run("hq_domains", json!({}), move |item| {
            *kept.lock().unwrap_or_else(PoisonError::into_inner) = Some(item);
            false
        });
        let _ = tokio::time::timeout(DOMAINS_WITHIN, asked).await;
        let first = first.lock().unwrap_or_else(PoisonError::into_inner).take();
        first
            .and_then(|item| serde_json::from_value::<DomainsVm>(item).ok())
            .is_some_and(|domains| domains.kind_of(domain) == Some(DomainKind::Personal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two shapes the webview sends (`EditedFile` in `ipc/client.ts`).
    #[test]
    fn a_file_is_named_by_its_entry_or_by_its_held_drive() {
        let located = |file| Located {
            server: Some("https://hq.example.org".to_owned()),
            domain: "own".to_owned(),
            file,
        };
        let mut entry = serde_json::json!({
            "server": "https://hq.example.org", "domain": "own", "entryId": "e1",
        });
        let edited: EditedFile = serde_json::from_value(entry.clone()).expect("the stone's");
        let found = located(DriveFile::Entry("e1".to_owned()));
        assert_eq!(edited.located(), Some(found));
        entry["name"] = "b.toml".into();
        let edited: EditedFile = serde_json::from_value(entry).expect("renamed there");
        let (entry, name) = ("e1".to_owned(), "b.toml".to_owned());
        let found = located(DriveFile::Renamed { entry, name });
        assert_eq!(edited.located(), Some(found));
        let held = serde_json::json!({"profileId": "files-none", "subpath": "settings/a.toml"});
        let held: EditedFile = serde_json::from_value(held).expect("the Files viewer's");
        assert_eq!(held.located(), None, "no such drive here");
    }

    /// From a keeperd that does not know the calls, the window still tells a
    /// settings document from any other file, by its entry or its path.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn beside_an_older_keeperd_only_a_settings_document_is_named() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let owner_only = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(dir.path(), owner_only).expect("0700");
        let headless = keeper_daemon::test_support::keeperd_holding_linked(
            dir.path(),
            keeper_daemon::test_support::seed_a_settings_file,
            keeper_daemon::test_support::Discovers::open(),
        )
        .await;
        crate::files_drives::daemon_tests::attach(&headless).await;

        // What an older keeperd answers to a call it does not know.
        let unknown = serde_json::json!({"command": "settings_nope", "args": {}});
        let unknown = crate::core_ipc::person_call("window.call", unknown)
            .await
            .expect_err("no such command");
        assert!(pair::is_older(&unknown), "{unknown:?}");

        let server = keeper_core::registry::get_agents_server_url(dir.path())
            .expect("reads")
            .expect("a server");
        let entry = |entry: &str| DriveFile::Entry(entry.to_owned());
        let renamed = |entry: &str, name: &str| DriveFile::Renamed {
            entry: entry.to_owned(),
            name: name.to_owned(),
        };
        let path = |path: &str| DriveFile::Path(path.to_owned());
        for (domain, file, is) in [
            ("tgdrive", entry("card1"), true),
            ("tgdrive", entry("file1"), false),
            ("tgdrive", renamed("card1", "Cargo.toml"), false),
            ("tgdrive", renamed("card1", "tgdrive-features.toml"), true),
            ("tgdrive", path("settings/tgdrive-card.toml"), true),
            ("tgdrive", path("Cargo.toml"), false),
            // A domain that is not a personal one of the person's.
            ("crew", path("settings/crew-card.toml"), false),
        ] {
            let located = Located {
                server: Some(server.clone()),
                domain: domain.to_owned(),
                file,
            };
            assert_eq!(pair::is_document(&located).await, is, "{located:?}");
        }
        drop(headless.stop().await);
    }
}
