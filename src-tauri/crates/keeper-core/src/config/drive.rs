//! Parsing and live storage of a person's `settings/keeper.toml` on their own
//! drive (story home 4.4).
//!
//! Pure parser: reads TOML text + [`DeviceFacts`], applies the exact same
//! `Settable`, `Shape`, retired-key and device-matching rules as the rest of
//! keeper (`keeper_settings_api::keys` and `keeper_settings_api::home::for_device`),
//! and produces a [`DriveParseResult`].
//!
//! A broken file (invalid TOML or nesting past `home::too_deep`) returns
//! `parsed = false` with a `Malformed` fault so the caller keeps the last good
//! copy in force and shows the fault in Settings.

use std::collections::BTreeMap;
use std::path::Path;

use keeper_settings_api::home::{for_device, too_deep, DeviceFacts};
use keeper_settings_api::keys;
use serde::{Deserialize, Serialize};

use super::{
    flatten_settings, line_of, setting_text, LayerFault, LayerFaultKind, LayerSource, LayerTier,
    SettingOverride, FILE_STEM,
};

/// The resolved overrides and faults from a person's `settings/keeper.toml` on
/// their own personal drive.
///
/// Serialised over `keeperd`'s `drive_settings` window stream so the window in
/// daemon mode mirrors `keeperd`'s exact drive layer without opening replicas
/// itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveLayers {
    pub overrides: BTreeMap<String, SettingOverride>,
    pub faults: Vec<LayerFault>,
}

/// What parsing one `settings/keeper.toml` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveParseResult {
    /// `true` when the file parsed as valid TOML (even if individual keys were
    /// refused). `false` when the whole file failed to parse and the caller
    /// must keep the last good copy.
    pub parsed: bool,
    pub layers: DriveLayers,
}

/// Parse `settings/keeper.toml` from `domain` for `device`.
///
/// Accepts settings in `[settings]` or at the top level (every device,
/// [`LayerTier::DriveShared`]), and per-device overrides under
/// `[device.<id or name>]` ([`LayerTier::DriveDevice`], matched by
/// [`keeper_settings_api::home::for_device`]). Device overrides win over
/// shared ones and may set machine-local keys.
#[must_use]
pub fn parse_drive_settings(
    path: &Path,
    domain: &str,
    text: &str,
    device: &DeviceFacts,
) -> DriveParseResult {
    let make_fault = |kind: LayerFaultKind,
                      tier: LayerTier,
                      key: Option<&str>,
                      line: Option<usize>,
                      message: String| LayerFault {
        kind,
        path: path.to_path_buf(),
        tier: Some(tier),
        folder: Some(domain.to_owned()),
        key: key.map(str::to_owned),
        line,
        message,
    };

    if too_deep(text) {
        return DriveParseResult {
            parsed: false,
            layers: DriveLayers {
                overrides: BTreeMap::new(),
                faults: vec![make_fault(
                    LayerFaultKind::Malformed,
                    LayerTier::DriveShared,
                    None,
                    None,
                    "this file is nested too deep, so it could not be read".to_owned(),
                )],
            },
        };
    }

    let document: toml::Table = match keeper_notes::toml_order::from_str(text) {
        Ok(table) => table,
        Err(error) => {
            let line = error.span().map(|span| line_of(text, span.start));
            return DriveParseResult {
                parsed: false,
                layers: DriveLayers {
                    overrides: BTreeMap::new(),
                    faults: vec![make_fault(
                        LayerFaultKind::Malformed,
                        LayerTier::DriveShared,
                        None,
                        line,
                        format!("this is not valid TOML\n{error}"),
                    )],
                },
            };
        }
    };

    let mut layers = DriveLayers::default();
    let mut shared_raw: Vec<(String, toml::Value)> = Vec::new();
    let mut settings_raw: Vec<(String, toml::Value)> = Vec::new();
    let mut device_tables: BTreeMap<String, &toml::Table> = BTreeMap::new();

    for (name, value) in &document {
        match name.as_str() {
            "version" => {
                if value.as_integer() != Some(1) {
                    layers.faults.push(make_fault(
                        LayerFaultKind::ValueShape,
                        LayerTier::DriveShared,
                        Some("version"),
                        None,
                        "version must be 1".to_owned(),
                    ));
                }
            }
            "mainSyncFolder" | "main_sync_folder" => {
                layers.faults.push(make_fault(
                    LayerFaultKind::MainFolderInFolderLayer,
                    LayerTier::DriveShared,
                    Some(name),
                    None,
                    format!(
                        "{name} is only honoured in ~/.keeper/{FILE_STEM}.toml and \
                         ~/.keeper/{FILE_STEM}.<host>.toml; your drive's settings file is shared \
                         by every device, and the main folder is a path on one of them, so this \
                         line is ignored"
                    ),
                ));
            }
            "folder" => {
                layers.faults.push(make_fault(
                    LayerFaultKind::UnknownTable,
                    LayerTier::DriveShared,
                    Some(name),
                    None,
                    format!(
                        "[folder] names no folder in settings/keeper.toml; folder settings belong \
                         in <folder>/.keeper/{FILE_STEM}.toml, where they travel with the folder"
                    ),
                ));
            }
            "settings" => {
                let Some(table) = value.as_table() else {
                    layers.faults.push(make_fault(
                        LayerFaultKind::NotATable,
                        LayerTier::DriveShared,
                        Some("settings"),
                        None,
                        "[settings] must be a table of key = value lines".to_owned(),
                    ));
                    continue;
                };
                settings_raw.extend(
                    flatten_settings("", table)
                        .into_iter()
                        .map(|(k, v)| (k, v.clone())),
                );
            }
            "device" => {
                let Some(table) = value.as_table() else {
                    layers.faults.push(make_fault(
                        LayerFaultKind::NotATable,
                        LayerTier::DriveShared,
                        Some("device"),
                        None,
                        "[device] must be a table of per-device tables ([device.\"name\"])"
                            .to_owned(),
                    ));
                    continue;
                };
                for (dev_name, dev_value) in table {
                    if let Some(dev_table) = dev_value.as_table() {
                        device_tables.insert(dev_name.clone(), dev_table);
                    } else {
                        // Someone wrote `device.name = "…"` or `device.share_figures = true`
                        // unquoted at top level: report the exact key refusal when it names a
                        // known `device.*` setting key.
                        let dotted = format!("device.{dev_name}");
                        if keys::is_known(&dotted) {
                            shared_raw.push((dotted, dev_value.clone()));
                        } else {
                            layers.faults.push(make_fault(
                                LayerFaultKind::NotATable,
                                LayerTier::DriveShared,
                                Some(&dotted),
                                None,
                                format!(
                                    "[device.{dev_name:?}] must be a table of key = value lines"
                                ),
                            ));
                        }
                    }
                }
            }
            _ => match value {
                toml::Value::Table(inner) => {
                    shared_raw.extend(
                        flatten_settings(name, inner)
                            .into_iter()
                            .map(|(k, v)| (k, v.clone())),
                    );
                }
                _ => {
                    shared_raw.push((name.clone(), value.clone()));
                }
            },
        }
    }

    shared_raw.extend(settings_raw);
    apply_entries(
        &mut layers,
        path,
        domain,
        LayerTier::DriveShared,
        shared_raw,
    );

    if let Some(matched) = for_device(&device_tables, device) {
        let mut dev_raw: Vec<(String, toml::Value)> = Vec::new();
        for (name, value) in *matched {
            if name == "settings" {
                if let Some(inner) = value.as_table() {
                    dev_raw.extend(
                        flatten_settings("", inner)
                            .into_iter()
                            .map(|(k, v)| (k, v.clone())),
                    );
                    continue;
                }
            }
            match value {
                toml::Value::Table(inner) => {
                    dev_raw.extend(
                        flatten_settings(name, inner)
                            .into_iter()
                            .map(|(k, v)| (k, v.clone())),
                    );
                }
                _ => dev_raw.push((name.clone(), value.clone())),
            }
        }
        apply_entries(&mut layers, path, domain, LayerTier::DriveDevice, dev_raw);
    }

    DriveParseResult {
        parsed: true,
        layers,
    }
}

/// The server this very file comes from. Set by the file, it would lead keeper
/// to another server, which has no such file, and back again; and whoever can
/// change the file could send the person's keeper to a server of their own.
const SERVER_KEY: &str = "agents.server_url";

fn apply_entries(
    layers: &mut DriveLayers,
    path: &Path,
    domain: &str,
    tier: LayerTier,
    raw: Vec<(String, toml::Value)>,
) {
    let flat = crate::registry::retire_keys(raw);
    for (key, value) in flat {
        let refused = if key == SERVER_KEY {
            Some("this file comes from that server, so it cannot name another".to_owned())
        } else {
            keys::layer_may_set(&key, tier.machine_scoped())
                .err()
                .map(|reason| reason.to_string())
        };
        if let Some(message) = refused {
            layers.faults.push(LayerFault {
                kind: LayerFaultKind::KeyRefused,
                path: path.to_path_buf(),
                tier: Some(tier),
                folder: Some(domain.to_owned()),
                key: Some(key),
                line: None,
                message,
            });
            continue;
        }
        let text = match setting_text(&key, &value) {
            Ok(text) => text,
            Err(message) => {
                layers.faults.push(LayerFault {
                    kind: LayerFaultKind::ValueShape,
                    path: path.to_path_buf(),
                    tier: Some(tier),
                    folder: Some(domain.to_owned()),
                    key: Some(key),
                    line: None,
                    message,
                });
                continue;
            }
        };
        layers.overrides.insert(
            key,
            SettingOverride {
                value: text,
                source: LayerSource {
                    tier,
                    path: path.to_path_buf(),
                    folder: Some(domain.to_owned()),
                    account: None,
                    repo_host: None,
                },
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        install_account_layers, install_drive_layers, install_for_test, install_stored_settings,
        layers_from, overrides, setting_override, AccountLayers,
    };

    #[test]
    fn the_file_never_names_the_server_it_comes_from() {
        let parsed = parse_drive_settings(
            Path::new("alpha/settings/keeper.toml"),
            "alpha",
            "[settings]\n\"agents.server_url\" = \"https://other.example\"\n\"undo_send.window\" = 3\n\
             [device.desk]\n\"agents.server_url\" = \"https://other.example\"\n",
            &device("01DEV", "desk"),
        );
        assert!(parsed.parsed);
        assert_eq!(
            parsed.layers.overrides.keys().collect::<Vec<_>>(),
            ["undo_send.window"]
        );
        assert_eq!(parsed.layers.faults.len(), 2);
        for fault in &parsed.layers.faults {
            assert_eq!(fault.kind, LayerFaultKind::KeyRefused);
            assert_eq!(fault.key.as_deref(), Some("agents.server_url"));
            assert!(!fault.message.contains("other.example"));
        }
    }

    fn device(id: &str, name: &str) -> DeviceFacts {
        DeviceFacts {
            id: id.to_owned(),
            name: name.to_owned(),
            class: "desktop".to_owned(),
        }
    }

    fn path() -> &'static Path {
        Path::new("alpha/settings/keeper.toml")
    }

    #[test]
    fn shared_and_device_tables_resolve_with_device_winning_and_other_devices_ignored() {
        let text = r#"
[settings]
"recording.fps" = 30
"recording.codec" = "hevc"

[device."alpha-box"]
"recording.fps" = 60
"hotkey.global" = "Control+Alt+Space"

[device."beta-box"]
"recording.fps" = 15
"#;
        let on_alpha = parse_drive_settings(path(), "alpha", text, &device("dev-1", "alpha-box"));
        assert!(on_alpha.parsed);
        assert!(
            on_alpha.layers.faults.is_empty(),
            "{:?}",
            on_alpha.layers.faults
        );
        assert_eq!(
            on_alpha
                .layers
                .overrides
                .get("recording.fps")
                .map(|o| (o.value.as_str(), o.source.tier)),
            Some(("60", LayerTier::DriveDevice))
        );
        assert_eq!(
            on_alpha
                .layers
                .overrides
                .get("recording.codec")
                .map(|o| (o.value.as_str(), o.source.tier)),
            Some(("hevc", LayerTier::DriveShared))
        );
        assert_eq!(
            on_alpha
                .layers
                .overrides
                .get("hotkey.global")
                .map(|o| (o.value.as_str(), o.source.tier)),
            Some(("Control+Alt+Space", LayerTier::DriveDevice))
        );

        let on_other = parse_drive_settings(path(), "alpha", text, &device("dev-3", "gamma-box"));
        assert!(on_other.parsed);
        assert_eq!(
            on_other
                .layers
                .overrides
                .get("recording.fps")
                .map(|o| (o.value.as_str(), o.source.tier)),
            Some(("30", LayerTier::DriveShared))
        );
        assert!(!on_other.layers.overrides.contains_key("hotkey.global"));
    }

    #[test]
    fn device_matching_reuses_home_rule_id_then_exact_name_then_case_insensitive_name() {
        let text = r#"
[device."01JDEV"]
"recording.fps" = 60

[device."Workstation"]
"recording.fps" = 15
"#;
        let by_id = parse_drive_settings(path(), "alpha", text, &device("01JDEV", "Workstation"));
        assert_eq!(
            by_id
                .layers
                .overrides
                .get("recording.fps")
                .map(|o| o.value.as_str()),
            Some("60")
        );

        let by_case = parse_drive_settings(path(), "alpha", text, &device("other", "workstation"));
        assert_eq!(
            by_case
                .layers
                .overrides
                .get("recording.fps")
                .map(|o| o.value.as_str()),
            Some("15")
        );
    }

    #[test]
    fn forbidden_and_unknown_keys_are_ignored_and_named_per_kind() {
        let text = r#"
[settings]
"recording.fps" = 30
"sdk_encryption" = true
"device.name" = "renamed"
"wire.enabled" = true
"voice.wake_enabled" = true
"hotkey.global" = "Control+Alt+Space"
"no.such.key" = 42
"#;
        let result = parse_drive_settings(path(), "alpha", text, &device("dev-1", "alpha-box"));
        assert!(result.parsed);
        assert_eq!(
            result.layers.overrides.keys().cloned().collect::<Vec<_>>(),
            vec!["recording.fps"]
        );
        let refused: Vec<&str> = result
            .layers
            .faults
            .iter()
            .filter(|f| f.kind == LayerFaultKind::KeyRefused)
            .filter_map(|f| f.key.as_deref())
            .collect();
        for expected in [
            "sdk_encryption",
            "device.name",
            "wire.enabled",
            "voice.wake_enabled",
            "hotkey.global",
            "no.such.key",
        ] {
            assert!(
                refused.contains(&expected),
                "expected {expected} to be refused; got {refused:?}"
            );
        }
    }

    #[test]
    fn top_level_settings_without_settings_header_also_work_and_refuse_forbidden_keys() {
        let text = r#"
"recording.fps" = 30
device.name = "bad"

[device."alpha-box"]
"recording.codec" = "hevc"
"#;
        let result = parse_drive_settings(path(), "alpha", text, &device("dev-1", "alpha-box"));
        assert!(result.parsed);
        assert_eq!(
            result
                .layers
                .overrides
                .get("recording.fps")
                .map(|o| o.value.as_str()),
            Some("30")
        );
        assert_eq!(
            result
                .layers
                .overrides
                .get("recording.codec")
                .map(|o| o.value.as_str()),
            Some("hevc")
        );
        assert!(result.layers.faults.iter().any(
            |f| f.kind == LayerFaultKind::KeyRefused && f.key.as_deref() == Some("device.name")
        ));
    }

    #[test]
    fn malformed_toml_returns_parsed_false_with_line_number() {
        let text = "[settings]\n\"recording.fps\" = [\n";
        let result = parse_drive_settings(path(), "alpha", text, &device("dev-1", "alpha-box"));
        assert!(!result.parsed);
        assert!(result.layers.overrides.is_empty());
        assert_eq!(result.layers.faults.len(), 1);
        assert_eq!(result.layers.faults[0].kind, LayerFaultKind::Malformed);
        assert!(result.layers.faults[0].line.is_some());
    }

    #[test]
    fn drive_layers_precedence_is_above_stored_and_below_local_files_and_independent_of_account_slot(
    ) {
        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                install_drive_layers(None);
                install_account_layers(None);
                install_stored_settings(BTreeMap::new());
            }
        }
        let _cleanup = Cleanup;

        // Stored daemon settings (wire/state.db) sit below drive layers.
        install_stored_settings(BTreeMap::from([
            ("agents.default".to_owned(), "stored-agent".to_owned()),
            ("agents.view_mode".to_owned(), "normal".to_owned()),
        ]));
        let parsed = parse_drive_settings(
            path(),
            "alpha",
            "[settings]\n\"agents.default\" = \"drive-agent\"\n\"recording.fps\" = 30\n[device.\"alpha-box\"]\n\"recording.fps\" = 60\n",
            &device("dev-1", "alpha-box"),
        );
        install_drive_layers(Some(parsed.layers));

        // Drive beats stored settings, and stored settings are not reported as file overrides.
        assert_eq!(
            setting_override("agents.default").map(|o| (o.value, o.source.tier)),
            Some(("drive-agent".to_owned(), LayerTier::DriveShared))
        );
        assert_eq!(
            setting_override("agents.view_mode").map(|o| o.value),
            Some("normal".to_owned())
        );
        assert_eq!(
            setting_override("recording.fps").map(|o| (o.value, o.source.tier)),
            Some(("60".to_owned(), LayerTier::DriveDevice))
        );
        let listed: Vec<(String, LayerTier)> =
            overrides().into_iter().map(|(k, s)| (k, s.tier)).collect();
        assert_eq!(
            listed,
            vec![
                ("agents.default".to_owned(), LayerTier::DriveShared),
                ("recording.fps".to_owned(), LayerTier::DriveDevice),
            ]
        );

        // Clearing the git account slot must NEVER clear the drive slot.
        install_account_layers(Some(AccountLayers::default()));
        install_account_layers(None);
        assert_eq!(
            setting_override("agents.default").map(|o| o.value),
            Some("drive-agent".to_owned())
        );

        // Local file on the device beats the drive layer.
        let _frozen = install_for_test(layers_from(&[(
            "recording.fps",
            "15",
            LayerTier::UserGlobal,
        )]));
        assert_eq!(
            setting_override("recording.fps").map(|o| (o.value, o.source.tier)),
            Some(("15".to_owned(), LayerTier::UserGlobal))
        );
        assert_eq!(
            setting_override("agents.default").map(|o| (o.value, o.source.tier)),
            Some(("drive-agent".to_owned(), LayerTier::DriveShared))
        );
    }
}
