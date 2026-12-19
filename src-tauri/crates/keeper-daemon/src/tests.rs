//! The one runtime (E01-REQ-01, E01-REQ-02): the start list answers the
//! committed registry; a switch-on recomposes the same list with the
//! domains' modules and makes it live for the shell and the socket alike;
//! the `a2ui` module reaches the one store through its slot.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use keeper_runtime_api::ShellRegistryVm;
use serde_json::{json, Value};

use super::*;

/// What `app.modules` answers through `local`: the module ids.
async fn module_ids(local: &LocalDispatcher) -> Vec<String> {
    let answer = local
        .call("app.modules", json!({}))
        .await
        .expect("app.modules");
    ids(&answer)
}

fn ids(answer: &Value) -> Vec<String> {
    answer["modules"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|module| module["id"].as_str().expect("an id").to_owned())
        .collect()
}

fn committed() -> ShellRegistryVm {
    serde_json::from_str(include_str!("../../../../catalogue/shell-registry.json"))
        .expect("catalogue/shell-registry.json")
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod desktop_tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, OnceLock};

    use keeper_core::error::CoreError;
    use keeper_core::hq::Hq;
    use keeper_core::notes::index::IndexSnapshot;
    use keeper_core::platform::Platform;
    use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
    use keeper_files::Files;
    use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
    use keeper_runtime_api::{Door, ErrorCode};
    use serde_json::json;

    use super::{committed, ids, module_ids};
    use crate::{policy, Core, Shell, Start};

    /// The list a switch-on composes with an `Hq`, as `app.modules` sorts it.
    const BOUND: [&str; 10] = [
        "a2ui", "accounts", "agents", "app", "files", "graph", "hq", "jobs", "notes", "sessions",
    ];

    /// A device with no keychain item and no sidecar.
    struct Device(PathBuf);

    impl Platform for Device {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(self.0.clone())
        }
        fn keychain_set(&self, _: &str, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn keychain_get(&self, _: &str) -> Result<Option<String>, CoreError> {
            Ok(None)
        }
        fn keychain_delete(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn open_url(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn notify(
            &self,
            _: &str,
            _: &str,
            _: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
            Err(CoreError::Unsupported("no sidecars".to_owned()))
        }
        fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    /// The vaults it names, holding no note.
    struct HeldVaults(Vec<String>);

    impl NotesVaults for HeldVaults {
        fn vaults(&self) -> Vec<String> {
            self.0.clone()
        }
        fn search(&self, _: &str, _: &str, _: usize) -> Result<Vec<NoteHit>, VaultError> {
            Err(VaultError::NotFound)
        }
        fn read(&self, _: &str, _: &str) -> Result<NoteBody, VaultError> {
            Err(VaultError::NotFound)
        }
        fn name(&self, _: &str) -> Option<String> {
            None
        }
        fn index(&self, _: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
            Err(VaultError::NotFound)
        }
        fn source(&self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn history(&self, _: &str, _: &str, _: u32) -> Result<Vec<Revision>, VaultError> {
            Err(VaultError::NotFound)
        }
        fn siblings(&self, _: &str, _: &str) -> Result<Vec<String>, VaultError> {
            Err(VaultError::NotFound)
        }
        fn today(&self) -> String {
            "2026-12-19".to_owned()
        }
        fn now_ms(&self) -> i64 {
            0
        }
        fn create(&self, _: &str, _: &CreateInput) -> Result<CreateAnswer, VaultError> {
            Err(VaultError::NotFound)
        }
        fn trash(&self, _: &str, _: &str) -> Result<(), VaultError> {
            Err(VaultError::NotFound)
        }
        fn rename(&self, _: &str, _: &str, _: &str) -> Result<(), VaultError> {
            Err(VaultError::NotFound)
        }
    }

    /// The shell's ports over a real `Hq`, never started (no domain held),
    /// or none.
    struct Ports(Option<Arc<Hq>>);

    impl Shell for Ports {
        fn hq(&self) -> Option<Arc<Hq>> {
            self.0.clone()
        }
        fn open_files(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn vaults(&self) -> Arc<dyn NotesVaults> {
            Arc::new(HeldVaults(Vec::new()))
        }
    }

    fn hq(data_dir: &Path) -> Arc<Hq> {
        Hq::new(
            Arc::new(Device(data_dir.to_path_buf())),
            Arc::new(keeper_replica::SyncularOpener),
            Arc::new(keeper_core::hq::routes::HttpRoutes::new()),
            Arc::new(keeper_core::hq::signin::NoAccount),
            "keeper on test".to_owned(),
            || keeper_core::hq::DeviceHosts::same("test"),
        )
    }

    fn start(slot: &'static OnceLock<Arc<keeper_a2ui::Store>>) -> Core {
        Core::start(Start {
            build: "test-build".to_owned(),
            reserved_actions: vec!["fixture-reserved".to_owned()],
            a2ui: Some(slot),
        })
        .expect("the list starts")
    }

    /// E01-REQ-01: the start composes one runtime, which answers the
    /// committed registry snapshot (the desktop's, with the `a2ui` kind) and
    /// lists `app`, `files` and `a2ui`.
    #[tokio::test]
    async fn the_start_list_answers_the_committed_registry() {
        static SLOT: OnceLock<Arc<keeper_a2ui::Store>> = OnceLock::new();
        let core = start(&SLOT);
        assert_eq!(core.compositions(), 1);
        assert_eq!(core.runtime().shell_registry(), committed());
        assert_eq!(module_ids(&core.local()).await, ["a2ui", "app", "files"]);
    }

    /// E01-REQ-01, E01-REQ-02: a switch-on recomposes the one list with the
    /// domains' modules (with an `Hq`: sessions, agents and hq join) and
    /// makes it live; the shell's `local()` and the socket's dispatcher
    /// answer the same list, and the registry is unchanged.
    #[tokio::test]
    async fn a_switch_on_makes_the_bound_list_live_for_the_shell_and_the_socket() {
        static SLOT: OnceLock<Arc<keeper_a2ui::Store>> = OnceLock::new();
        let dir = tempfile::tempdir().expect("dir");
        let core = start(&SLOT);
        let shell: Arc<dyn Shell> = Arc::new(Ports(Some(hq(dir.path()))));
        let actions = |core: &Core| -> Vec<&str> {
            core.runtime()
                .actions()
                .iter()
                .map(|action| action.id)
                .collect()
        };
        let actions_at_start = actions(&core);
        let wire = core.recompose(dir.path(), &shell).expect("recomposes");
        assert_eq!(core.compositions(), 2);
        assert_eq!(module_ids(&core.local()).await, BOUND);
        let answer = wire
            .call(Door::Cli, "c1", "app.modules", json!({}))
            .await
            .expect("app.modules over the wire");
        assert_eq!(ids(&answer), BOUND);
        assert_eq!(core.runtime().shell_registry(), committed());
        // The palette's extras are the start's: the bound modules contribute
        // no action.
        assert_eq!(actions(&core), actions_at_start);
        // The build id the shell stamped, through the shell and the socket.
        let version = core
            .local()
            .call("app.version", json!({}))
            .await
            .expect("app.version");
        assert_eq!(version["build"], "test-build");
        let version = wire
            .call(Door::Cli, "c2", "app.version", json!({}))
            .await
            .expect("app.version over the wire");
        assert_eq!(version["build"], "test-build");

        // Settings' composition is transient: the live runtime stays.
        let composed = core.compose(dir.path(), &shell).expect("composes");
        assert_eq!(module_ids(&composed.local).await, BOUND);
        assert_eq!(core.compositions(), 2);

        // No `Hq` yet: the bound list without its modules.
        let none: Arc<dyn Shell> = Arc::new(Ports(None));
        core.recompose(dir.path(), &none).expect("recomposes");
        assert_eq!(core.compositions(), 3);
        assert_eq!(
            module_ids(&core.local()).await,
            ["a2ui", "accounts", "app", "files", "graph", "jobs", "notes"]
        );
    }

    /// E01-REQ-01: the `a2ui` module reaches the one store through its slot:
    /// `UNAVAILABLE` before the store opens, served once it does, through
    /// the start runtime and every recomposition alike.
    #[tokio::test]
    async fn a2ui_answers_unavailable_until_the_store_opens_then_serves_it() {
        static SLOT: OnceLock<Arc<keeper_a2ui::Store>> = OnceLock::new();
        let dir = tempfile::tempdir().expect("dir");
        let core = start(&SLOT);
        let refused = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("not open yet");
        assert_eq!(refused.code, ErrorCode::Unavailable);
        assert_eq!(refused.reason, keeper_a2ui::NOT_OPEN_REASON);

        let store = keeper_a2ui::Store::open_local(dir.path(), Arc::new(keeper_a2ui::SystemClock))
            .expect("the store opens");
        assert!(SLOT.set(Arc::new(store)).is_ok());
        let missing = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("no such surface");
        assert_eq!(missing.code, ErrorCode::NotFound);

        let shell: Arc<dyn Shell> = Arc::new(Ports(None));
        core.recompose(dir.path(), &shell).expect("recomposes");
        let again = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("no such surface");
        assert_eq!(again.code, ErrorCode::NotFound);
    }

    /// DR-13 (story 123.8): a wire caller reaches the ticked vaults this
    /// device holds, in the tick's order; a ticked vault no longer held, and
    /// a held one not ticked, are out of reach.
    #[test]
    fn reached_vaults_are_the_ticked_ones_held_in_tick_order() {
        let dir = tempfile::tempdir().expect("dir");
        let held = HeldVaults(vec!["a".to_owned(), "c".to_owned()]);
        assert!(
            crate::reached_vaults(dir.path(), &held).is_empty(),
            "none ticked"
        );
        keeper_core::registry::set_setting(dir.path(), "wire.vaults", r#"["c","b","a"]"#)
            .expect("tick");
        assert_eq!(crate::reached_vaults(dir.path(), &held), ["c", "a"]);
    }

    /// E02-REQ-03, E02-REQ-13: the policy reads `wire.surfaces` as the
    /// Settings switch writes it (`on` / `off`); absent, `off` and any other
    /// spelling are off.
    #[test]
    fn the_policy_reads_surfaces_as_the_switch_writes_it() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(!policy(dir.path()).surfaces, "absent");
        for (value, on) in [("on", true), ("off", false), ("ON", false), (" on", false)] {
            keeper_core::registry::set_setting(dir.path(), "wire.surfaces", value)
                .expect("set the setting");
            assert_eq!(policy(dir.path()).surfaces, on, "{value:?}");
        }
    }
}

/// A target other than macOS and Linux (iOS, Android): the start list is the
/// desktop's without `a2ui`. Compiled only there; CI's iOS and Android jobs
/// check the library, not this test.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[tokio::test]
async fn a_phone_lists_app_and_files() {
    let core = Core::start(Start {
        build: "test-build".to_owned(),
        reserved_actions: Vec::new(),
    })
    .expect("the list starts");
    let mut committed = committed();
    committed.panel_kinds.retain(|kind| kind.module != "a2ui");
    assert_eq!(core.runtime().shell_registry(), committed);
    assert_eq!(module_ids(&core.local()).await, ["app", "files"]);
}
