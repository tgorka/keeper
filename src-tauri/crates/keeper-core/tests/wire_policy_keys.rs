use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use keeper_core::config::{load_app_layers, parse_layer_file, LayerFaultKind, LayerTier};
use keeper_core::org_account::layout::{DeviceClass, RepoFiles};
use keeper_core::org_account::settings_sync::{
    self, from_portable, local_values, merge, seed_device, seed_shared, synced_file, Catalog,
    SyncedFile, Values,
};
use keeper_core::registry::{self, apply_synced_setting};
use keeper_settings_api::keys::{layer_may_set, spec, RefusalReason};

struct Case {
    key: &'static str,
    toml_value: &'static str,
    local_value: &'static str,
    why: &'static str,
    default: &'static str,
}

const CASES: [Case; 5] = [
    Case {
        key: "wire.domains",
        toml_value: r#"'[{"server":"https://hq.example","domain":"tgdrive"}]'"#,
        local_value: r#"[{"server":"https://hq.example","domain":"tgdrive"}]"#,
        why: "what keeper's local socket reaches is chosen on this device, by you; no file can widen it",
        default: "[]",
    },
    // D-52: the listed group domains never travel, as the person's own.
    Case {
        key: "wire.group_domains",
        toml_value: r#"'[{"server":"https://hq.example","domain":"neuradrive"}]'"#,
        local_value: r#"[{"server":"https://hq.example","domain":"neuradrive"}]"#,
        why: "which group domains keeper's local socket reads is chosen on this device, by you; no file can widen it",
        default: "[]",
    },
    Case {
        key: "wire.writes",
        toml_value: "\"apply\"",
        local_value: "apply",
        why: "how a change through keeper's local socket lands is chosen on this device, by you; no file can loosen it",
        default: "refuse",
    },
    // Story 123.8-AC7 (DR-1): the ticked vaults never travel.
    Case {
        key: "wire.vaults",
        toml_value: r#"'["notes-main"]'"#,
        local_value: r#"["notes-main"]"#,
        why: "which notes keeper's local socket reads is chosen on this device, by you; no file can widen it",
        default: "[]",
    },
    // E02-REQ-13, E02-REQ-14 (A2UI/AD-8): the surfaces switch never travels
    // and no file sets it.
    Case {
        key: "wire.surfaces",
        toml_value: "\"on\"",
        local_value: "on",
        why: "whether agents draw panels in keeper is chosen on this device, by you; no file can switch it on",
        default: "off",
    },
];

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "keeper-wire-policy-keys-{label}-{}-{id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct MemoryRepo(BTreeMap<String, Vec<u8>>);

impl MemoryRepo {
    fn from_entries(entries: &[(&str, &str)]) -> Self {
        Self(
            entries
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.as_bytes().to_vec()))
                .collect(),
        )
    }
}

impl RepoFiles for MemoryRepo {
    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        self.0.get(rel).cloned()
    }

    fn list_dir(&self, rel: &str) -> Vec<String> {
        let prefix = if rel.is_empty() {
            String::new()
        } else {
            format!("{}/", rel.trim_end_matches('/'))
        };
        let mut names = BTreeSet::new();
        for path in self.0.keys() {
            if let Some(rest) = path.strip_prefix(&prefix) {
                if let Some(head) = rest.split('/').next() {
                    if !head.is_empty() {
                        names.insert(head.to_owned());
                    }
                }
            }
        }
        names.into_iter().collect()
    }
}

#[test]
fn synced_file_is_none() {
    for case in CASES {
        assert_eq!(synced_file(case.key), None, "key {}", case.key);
    }
}

#[test]
fn merge_applies_and_writes_back_neither() {
    for case in CASES {
        let data_dir = temp_dir(&format!("merge-{}", case.key.replace('.', "-")));
        registry::set_setting(&data_dir, case.key, case.local_value).expect("set local policy key");
        let catalog = Catalog::default();
        let resolve = |k: &str, v: &str| from_portable(k, v, &catalog);

        // Local side for both synced files must never pick up this device's policy key.
        let local_device = local_values(&data_dir, SyncedFile::Device, &catalog, None)
            .expect("read local device values");
        let local_shared = local_values(&data_dir, SyncedFile::Shared, &catalog, None)
            .expect("read local shared values");
        assert!(!local_device.values.contains_key(case.key));
        assert!(!local_shared.values.contains_key(case.key));

        // Writing back with no remote file carries none of this device's value for the key.
        for (label, local) in [("device", &local_device), ("shared", &local_shared)] {
            let outbound = merge(None, None, local, None, &resolve);
            assert!(
                !outbound.file.values.contains_key(case.key),
                "{} ({label}): outbound file values must not carry {}",
                case.key,
                case.key
            );
            let rendered = outbound.file.render().expect("render outbound file");
            assert!(
                !rendered.contains(case.key),
                "{} ({label}): rendered outbound file must not mention {}:\n{rendered}",
                case.key,
                case.key
            );
        }

        let expected_line = format!("\"{}\" = {}", case.key, case.toml_value);
        let remote_text = format!("[settings]\n{expected_line}\n");
        let device_path = settings_sync::device_path("alice", "workstation");
        let shared_path = settings_sync::shared_path("alice");
        let repo = MemoryRepo::from_entries(&[
            (&device_path, &remote_text),
            (&shared_path, &remote_text),
            ("_template/settings/desktop.toml", &remote_text),
            ("_template/settings.toml", &remote_text),
        ]);

        // 1. Remote <login>/settings.<device>.toml and <login>/settings.toml.
        let device_remote = Values::parse(
            &repo.read(&device_path).expect("device file"),
            SyncedFile::Device,
        )
        .expect("parse device file");
        let shared_remote = Values::parse(
            &repo.read(&shared_path).expect("shared file"),
            SyncedFile::Shared,
        )
        .expect("parse shared file");

        for (label, remote, local) in [
            ("settings.<device>.toml", &device_remote, &local_device),
            ("settings.toml", &shared_remote, &local_shared),
        ] {
            let merged = merge(Some(remote), None, local, None, &resolve);
            assert!(
                !merged.apply.iter().any(|(k, _)| k == case.key),
                "{} ({label}): merge must apply nothing, got {:?}",
                case.key,
                merged.apply
            );
            assert!(
                !merged.file.values.contains_key(case.key),
                "{} ({label}): merged file values must not hold key",
                case.key
            );
            let rendered = merged.file.render().expect("render merged file");
            assert!(
                rendered.contains(&expected_line),
                "{} ({label}): unapplied remote line must stay in written text:\n{rendered}",
                case.key
            );
        }

        // 2. Seeds: _template/settings/<class>.toml and _template/settings.toml.
        let device_seed = seed_device(&repo, "alice", DeviceClass::Desktop, "workstation", &|_| {
            None
        })
        .expect("device class template seed");
        let shared_seed = seed_shared(&repo).expect("shared template seed");

        for (label, seed, local) in [
            (
                "_template/settings/desktop.toml",
                device_seed,
                &local_device,
            ),
            ("_template/settings.toml", shared_seed, &local_shared),
        ] {
            let merged = merge(None, Some(seed), local, None, &resolve);
            assert!(
                !merged.apply.iter().any(|(k, _)| k == case.key),
                "{} ({label}): seeded merge must apply nothing, got {:?}",
                case.key,
                merged.apply
            );
            assert!(
                !merged.file.values.contains_key(case.key),
                "{} ({label}): seeded file values must not hold key",
                case.key
            );
            let rendered = merged.file.render().expect("render seeded file");
            assert!(
                rendered.contains(&expected_line),
                "{} ({label}): unapplied template line must stay in written text:\n{rendered}",
                case.key
            );
        }

        // Sanity check that real bytes match parse behavior.
        let parsed =
            Values::parse(remote_text.as_bytes(), SyncedFile::Device).expect("parse raw bytes");
        assert!(!parsed.values.contains_key(case.key));
        assert!(parsed.preserved.contains_key(case.key));

        let _ = std::fs::remove_dir_all(&data_dir);
    }
}

#[test]
fn apply_synced_setting_refuses_both() {
    let data_dir = temp_dir("apply-synced");

    for case in CASES {
        let err = apply_synced_setting(&data_dir, case.key, Some(case.local_value))
            .expect_err("apply_synced_setting must refuse setting policy key");
        assert!(
            err.to_string().contains(case.key),
            "{}: unexpected refusal error: {err}",
            case.key
        );

        let delete_err = apply_synced_setting(&data_dir, case.key, None)
            .expect_err("apply_synced_setting must refuse deleting policy key");
        assert!(
            delete_err.to_string().contains(case.key),
            "{}: unexpected delete refusal error: {delete_err}",
            case.key
        );

        let stored = registry::stored_settings(&data_dir, &[case.key]).expect("read settings");
        assert!(
            !stored.contains_key(case.key),
            "{}: refused apply_synced_setting must not write key",
            case.key
        );
    }

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn layer_files_refuse_both_at_every_tier() {
    for case in CASES {
        // Direct layer_may_set check for both shared and machine-scoped tiers.
        for tier in LayerTier::ORDER {
            assert_eq!(
                layer_may_set(case.key, tier.machine_scoped()),
                Err(RefusalReason::NotAPreference {
                    key: case.key.to_owned(),
                    why: case.why,
                }),
                "layer_may_set must refuse {} at {tier:?}",
                case.key
            );
        }

        // parse_layer_file across every LayerTier.
        let toml_body = format!("[settings]\n\"{}\" = {}\n", case.key, case.toml_value);
        for tier in LayerTier::ORDER {
            let folder = match tier {
                LayerTier::MainShared
                | LayerTier::MainMachine
                | LayerTier::FolderShared
                | LayerTier::FolderMachine => Some("/sync/folder"),
                _ => None,
            };
            let parsed = parse_layer_file(Path::new("/tmp/keeper.toml"), tier, folder, &toml_body);
            assert!(
                !parsed.settings.contains_key(case.key),
                "{} at {tier:?}: key must not be accepted into layer settings",
                case.key
            );
            match tier {
                LayerTier::FolderShared | LayerTier::FolderMachine => {
                    assert!(
                        parsed
                            .faults
                            .iter()
                            .any(|f| f.kind == LayerFaultKind::SettingsInNonMainFolder),
                        "{} at {tier:?}: expected SettingsInNonMainFolder fault, got {:?}",
                        case.key,
                        parsed.faults
                    );
                }
                _ => {
                    let fault = parsed
                        .faults
                        .iter()
                        .find(|f| {
                            f.kind == LayerFaultKind::KeyRefused
                                && f.key.as_deref() == Some(case.key)
                        })
                        .unwrap_or_else(|| {
                            panic!(
                                "{} at {tier:?}: expected KeyRefused, got {:?}",
                                case.key, parsed.faults
                            )
                        });
                    assert!(
                        fault.message.contains(case.why),
                        "{} at {tier:?}: refusal message must carry the Never sentence, got: {}",
                        case.key,
                        fault.message
                    );
                }
            }
        }

        // End-to-end load_app_layers: ~/.keeper/keeper.toml, ~/.keeper/keeper.<host>.toml,
        // and the synced main folder's keeper.toml + keeper.<host>.toml.
        let root = temp_dir(&format!("layers-{}", case.key.replace('.', "-")));
        let home = root.join("home");
        let main_folder = root.join("main-sync");
        std::fs::create_dir_all(home.join(".keeper")).expect("create ~/.keeper");
        std::fs::create_dir_all(main_folder.join(".keeper")).expect("create main/.keeper");

        let host = "workstation";
        let user_global_body = format!(
            "mainSyncFolder = {:?}\n{toml_body}",
            main_folder.display().to_string()
        );
        std::fs::write(home.join(".keeper/keeper.toml"), user_global_body)
            .expect("write user global");
        std::fs::write(home.join(format!(".keeper/keeper.{host}.toml")), &toml_body)
            .expect("write user machine");
        std::fs::write(main_folder.join(".keeper/keeper.toml"), &toml_body)
            .expect("write main shared");
        std::fs::write(
            main_folder.join(format!(".keeper/keeper.{host}.toml")),
            &toml_body,
        )
        .expect("write main machine");

        let layers = load_app_layers(&home, host);
        assert!(
            !layers.overrides.contains_key(case.key),
            "load_app_layers must not override {}",
            case.key
        );

        for expected_tier in [
            LayerTier::UserGlobal,
            LayerTier::UserGlobalMachine,
            LayerTier::MainShared,
            LayerTier::MainMachine,
        ] {
            let fault = layers
                .faults
                .iter()
                .find(|f| {
                    f.tier == Some(expected_tier)
                        && f.kind == LayerFaultKind::KeyRefused
                        && f.key.as_deref() == Some(case.key)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{} at {expected_tier:?}: expected KeyRefused in load_app_layers, got {:?}",
                        case.key, layers.faults
                    )
                });
            assert!(
                fault.message.contains(case.why),
                "{} at {expected_tier:?}: refusal message must carry the Never sentence, got: {}",
                case.key,
                fault.message
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn defaults_and_the_generated_docs() {
    let docs_path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/settings-keys.md"
    ));
    let docs = std::fs::read_to_string(docs_path).expect("read docs/settings-keys.md");

    for case in CASES {
        let key_spec =
            spec(case.key).unwrap_or_else(|| panic!("expected key spec for {}", case.key));
        assert_eq!(
            key_spec.default, case.default,
            "unexpected default for {}",
            case.key
        );

        let backticked = format!("`{}`", case.key);
        assert!(
            docs.lines().any(|line| {
                line.starts_with("- **Never leaves this device**") && line.contains(&backticked)
            }),
            "docs/settings-keys.md must list {} on a '- **Never leaves this device**' line",
            case.key
        );
    }
}
