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
pub(crate) mod desktop_tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    use keeper_core::error::CoreError;
    use keeper_core::hq::Hq;
    use keeper_core::notes::index::IndexSnapshot;
    use keeper_core::platform::Platform;
    use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
    use keeper_files::Files;
    use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
    use keeper_runtime_api::{Door, ErrorCode};
    use keeper_wire_api::client::{CallOptions, Client};
    use serde_json::{json, Value};

    use super::{committed, ids, module_ids};
    use crate::state::StateStore;
    use crate::{A2uiSlot, Core, HostState, Shell, Start, StateSlot};

    /// The list a switch-on composes with an `Hq`, as `app.modules` sorts it:
    /// one list, the `wire` module included (story E02 S3).
    pub(crate) const BOUND: [&str; 11] = [
        "a2ui", "accounts", "agents", "app", "files", "graph", "hq", "jobs", "notes", "sessions",
        "wire",
    ];

    /// A `wire/state.db` slot of its own, empty.
    fn state_slot() -> StateSlot {
        StateSlot {
            store: Box::leak(Box::new(OnceLock::new())),
            host: HostState::Embedded,
        }
    }

    /// Fill `slot` with `dir`'s `wire/state.db`, under `dir`'s lock (kept
    /// for the test), as the app does once it holds it.
    fn fill(slot: StateSlot, dir: &Path) -> Arc<StateStore> {
        let lock = match keeper_wire_api::DataLock::acquire(dir, "keeper-daemon test") {
            Ok(lock) => Box::leak(Box::new(lock)),
            Err(error) => panic!("the lock: {error}"),
        };
        fill_under(slot, lock)
    }

    fn fill_under(slot: StateSlot, lock: &keeper_wire_api::DataLock) -> Arc<StateStore> {
        let store = Arc::new(StateStore::open(lock).expect("wire/state.db opens"));
        assert!(slot.store.set(Arc::clone(&store)).is_ok());
        store
    }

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

    /// A slot of its own: a store `OnceLock` and a failure flag, both
    /// `'static`, per expansion.
    macro_rules! slot {
        () => {{
            static STORE: OnceLock<Arc<keeper_a2ui::Store>> = OnceLock::new();
            static FAILED: AtomicBool = AtomicBool::new(false);
            A2uiSlot {
                store: &STORE,
                failed: &FAILED,
            }
        }};
    }

    fn start(slot: A2uiSlot) -> Core {
        start_with(slot, state_slot())
    }

    fn start_with(slot: A2uiSlot, state: StateSlot) -> Core {
        Core::start(Start {
            build: "test-build".to_owned(),
            reserved_actions: vec!["fixture-reserved".to_owned()],
            a2ui: Some(slot),
            state: Some(state),
        })
        .expect("the list starts")
    }

    /// E01-REQ-01: the start composes one runtime, which answers the
    /// committed registry snapshot (the desktop's, with the `a2ui` kind) and
    /// lists `app`, `files` and `a2ui`.
    #[tokio::test]
    async fn the_start_list_answers_the_committed_registry() {
        let slot = slot!();
        let core = start(slot);
        assert_eq!(core.compositions(), 1);
        assert_eq!(core.runtime().shell_registry(), committed());
        assert_eq!(
            module_ids(&core.local()).await,
            ["a2ui", "app", "files", "wire"]
        );
    }

    /// E01-REQ-01, E01-REQ-02: a switch-on recomposes the one list with the
    /// domains' modules (with an `Hq`: sessions, agents and hq join) and
    /// makes it live; the shell's `local()` and the socket's dispatcher
    /// answer the same list, and the registry is unchanged.
    #[tokio::test]
    async fn a_switch_on_makes_the_bound_list_live_for_the_shell_and_the_socket() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let core = start(slot);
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
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);
    }

    /// E01-REQ-01: the `a2ui` module reaches the one store through its slot:
    /// `UNAVAILABLE` before the store opens, served once it does, through
    /// the start runtime and every recomposition alike.
    #[tokio::test]
    async fn a2ui_answers_unavailable_until_the_store_opens_then_serves_it() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let core = start(slot);
        let refused = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("not open yet");
        assert_eq!(refused.code, ErrorCode::Unavailable);
        assert_eq!(refused.reason, keeper_a2ui::NOT_OPEN_REASON);

        let store = keeper_a2ui::Store::open_local(dir.path(), Arc::new(keeper_a2ui::SystemClock))
            .expect("the store opens");
        assert!(slot.store.set(Arc::new(store)).is_ok());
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

    /// The bound list without an `Hq`, as `app.modules` sorts it.
    const BOUND_NO_HQ: [&str; 8] = [
        "a2ui", "accounts", "app", "files", "graph", "jobs", "notes", "wire",
    ];

    /// Poll `done` every 50 ms for up to `within`.
    async fn until(within: Duration, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        done()
    }

    /// The first accepted C3 vector's upsert (`syncular/a2ui.vectors.json`),
    /// under `surface_id`.
    fn upsert(surface_id: &str) -> Value {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../syncular/a2ui.vectors.json"))
                .expect("the vectors file");
        let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
        input["surface_id"] = Value::from(surface_id);
        input
    }

    /// Review (Neon) 2: while the store's opening runs, `a2ui.*` answers
    /// retryable `UNAVAILABLE` "not open yet"; once the opening has ended
    /// without a store, non-retryable `UNAVAILABLE` `a2ui_store_failed`,
    /// through the shell and the socket alike.
    #[tokio::test]
    async fn a2ui_answers_not_retryable_once_the_store_failed_to_open() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let state = state_slot();
        fill(state, dir.path())
            .set("wire.surfaces", "on")
            .expect("surfaces on");
        let core = start_with(slot, state);
        let shell: Arc<dyn Shell> = Arc::new(Ports(None));
        let wire = core.recompose(dir.path(), &shell).expect("recomposes");
        let input = json!({"surface_id": "s1_surface", "owner_token": "0".repeat(64)});

        let waiting = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("not open yet");
        assert_eq!(waiting.code, ErrorCode::Unavailable);
        assert_eq!(waiting.reason, keeper_a2ui::NOT_OPEN_REASON);
        assert!(waiting.retryable);
        let waiting = wire
            .call(Door::Mcp, "c1", "a2ui.state_get", input.clone())
            .await
            .expect_err("not open yet");
        assert_eq!(waiting.code, ErrorCode::Unavailable);
        assert_eq!(waiting.reason, keeper_a2ui::NOT_OPEN_REASON);
        assert!(waiting.retryable);

        slot.failed.store(true, Ordering::Release);
        let failed = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("failed");
        assert_eq!(failed.code, ErrorCode::Unavailable);
        assert_eq!(failed.reason, keeper_a2ui::FAILED_REASON);
        assert!(!failed.retryable);
        let failed = wire
            .call(Door::Mcp, "c2", "a2ui.state_get", input)
            .await
            .expect_err("failed");
        assert_eq!(failed.code, ErrorCode::Unavailable);
        assert_eq!(failed.reason, keeper_a2ui::FAILED_REASON);
        assert!(!failed.retryable);
    }

    /// Review (Neon) 3a, A2UI/AD-12: one store behind both doors. A surface
    /// an agent draws and patches over the socket is read by the person
    /// through the shell's `local()`; the person's patch is read back over
    /// the socket; the person's delete ends it for the agent.
    #[tokio::test]
    async fn one_store_serves_the_shell_and_the_socket() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let state = state_slot();
        fill(state, dir.path())
            .set("wire.surfaces", "on")
            .expect("surfaces on");
        let store = keeper_a2ui::Store::open_local(dir.path(), Arc::new(keeper_a2ui::SystemClock))
            .expect("the store opens");
        assert!(slot.store.set(Arc::new(store)).is_ok());
        let core = start_with(slot, state);
        let shell: Arc<dyn Shell> = Arc::new(Ports(None));
        let wire = core.recompose(dir.path(), &shell).expect("recomposes");
        let local = core.local();

        let created = wire
            .call(Door::Mcp, "c1", "a2ui.surface_upsert", upsert("both_1"))
            .await
            .expect("drawn over the socket");
        let token = created["owner_token"]
            .as_str()
            .unwrap_or_else(|| panic!("an owner token: {created}"))
            .to_owned();
        wire.call(
            Door::Mcp,
            "c2",
            "a2ui.state_patch",
            json!({"surface_id": "both_1", "owner_token": token,
                   "patches": [{"path": "/state/title", "value": "from the socket"}]}),
        )
        .await
        .expect("patched over the socket");
        let read = local
            .call(
                "a2ui.state_get",
                json!({"surface_id": "both_1", "path": "/state/title"}),
            )
            .await
            .expect("read in the shell");
        assert_eq!(read["value"], "from the socket", "{read}");

        local
            .call(
                "a2ui.state_patch",
                json!({"surface_id": "both_1",
                       "patches": [{"path": "/state/title", "value": "from the shell"}]}),
            )
            .await
            .expect("patched in the shell");
        let read = wire
            .call(
                Door::Mcp,
                "c3",
                "a2ui.state_get",
                json!({"surface_id": "both_1", "owner_token": token, "path": "/state/title"}),
            )
            .await
            .expect("read over the socket");
        assert_eq!(read["value"], "from the shell", "{read}");

        local
            .call("a2ui.surface_delete", json!({"surface_id": "both_1"}))
            .await
            .expect("deleted in the shell");
        let gone = wire
            .call(
                Door::Mcp,
                "c4",
                "a2ui.state_get",
                json!({"surface_id": "both_1", "owner_token": token, "path": "/state/title"}),
            )
            .await
            .expect_err("gone for the agent");
        assert_eq!(gone.code, ErrorCode::NotFound);
    }

    /// `app.modules` through a client of `<data>/wire/wire.sock`.
    async fn modules_over_the_socket(data: &Path) -> Vec<String> {
        let client = Client::connect(data, "keeper-daemon-test")
            .await
            .expect("the socket answers");
        let answer = client
            .call("app.modules", json!({}), CallOptions::default())
            .await
            .expect("app.modules over the socket");
        client.close().await;
        ids(&answer)
    }

    /// Review (Neon) 3b: `Core::follow_switch` serves nothing until the
    /// switch is on; a switch-on makes the bound list live for the shell
    /// and the socket alike; a switch-off stops the socket and leaves the
    /// shell its list; the next switch-on recomposes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn follow_switch_recomposes_at_each_switch_on() {
        use std::os::unix::fs::PermissionsExt as _;

        let slot = slot!();
        let t = tempfile::tempdir().expect("dir");
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700))
            .expect("private");
        let data = t.path().join("dev.tgorka.keeper");
        let keeper_wire_api::Admission::Held(lock) =
            keeper_wire_api::admit(&data, "keeper-daemon test", Duration::ZERO)
        else {
            panic!("the test takes the lock");
        };
        let state = state_slot();
        let switches = fill_under(state, &lock);
        let core = Arc::new(start_with(slot, state));
        let (quit, watching) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(Arc::clone(&core).follow_switch(
            data.clone(),
            Arc::new(lock),
            Arc::new(Ports(None)),
            watching,
        ));
        let socket = data.join("wire").join("wire.sock");

        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!socket.exists(), "off until switched on");
        assert_eq!(core.compositions(), 1);

        switches.set("wire.enabled", "1").expect("switch on");
        assert!(
            until(Duration::from_secs(15), || socket.exists()
                && core.compositions() == 2)
            .await,
            "the switch-on serves the recomposed runtime"
        );
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);
        assert_eq!(modules_over_the_socket(&data).await, BOUND_NO_HQ);

        switches.set("wire.enabled", "0").expect("switch off");
        let mut stopped = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if Client::connect(&data, "keeper-daemon-test").await.is_err() {
                stopped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(stopped, "the switch-off stops the socket");
        assert_eq!(core.compositions(), 2, "a switch-off composes nothing");
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);

        switches.set("wire.enabled", "1").expect("switch on");
        assert!(
            until(Duration::from_secs(15), || core.compositions() == 3).await,
            "the next switch-on recomposes"
        );
        let mut served = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(&data, "keeper-daemon-test").await {
                client.close().await;
                served = modules_over_the_socket(&data).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(served, BOUND_NO_HQ);
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);

        quit.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the switch's task ends on quit")
            .expect("no panic");
    }

    /// DR-13 (story 123.8): a wire caller reaches the ticked vaults this
    /// device holds, in the tick's order; a ticked vault no longer held, and
    /// a held one not ticked, are out of reach. Read from `wire/state.db`
    /// (story E02 S3), and nothing while the slot is empty.
    #[test]
    fn reached_vaults_are_the_ticked_ones_held_in_tick_order() {
        let dir = tempfile::tempdir().expect("dir");
        let held = HeldVaults(vec!["a".to_owned(), "c".to_owned()]);
        let slot = state_slot();
        assert!(crate::desktop::reached_vaults(Some(slot), &held).is_empty());
        let store = fill(slot, dir.path());
        assert!(
            crate::desktop::reached_vaults(Some(slot), &held).is_empty(),
            "none ticked"
        );
        store.set("wire.vaults", r#"["c","b","a"]"#).expect("tick");
        assert_eq!(
            crate::desktop::reached_vaults(Some(slot), &held),
            ["c", "a"]
        );
    }

    /// E02-REQ-03, E02-REQ-13: the policy reads `wire.surfaces` as the
    /// Settings switch writes it (`on` / `off`); absent, `off` and any other
    /// spelling are off. Story E02 S3: from `wire/state.db`, never
    /// `keeper.db`, and closed while the slot is empty.
    #[test]
    fn the_policy_reads_surfaces_as_the_switch_writes_it() {
        use crate::desktop::{policy, switched_on};
        let dir = tempfile::tempdir().expect("dir");
        let slot = state_slot();
        assert!(!policy(Some(slot)).surfaces, "empty slot");
        let store = fill(slot, dir.path());
        // keeper.db is read once, by the migration, never after.
        keeper_core::registry::set_setting(dir.path(), "wire.surfaces", "on").expect("keeper.db");
        keeper_core::registry::set_setting(dir.path(), "wire.enabled", "1").expect("keeper.db");
        assert!(!policy(Some(slot)).surfaces, "absent from state.db");
        assert!(!switched_on(Some(slot)) || keeper_wire::debug_override());
        for (value, on) in [("on", true), ("off", false), ("ON", false), (" on", false)] {
            store.set("wire.surfaces", value).expect("set the setting");
            assert_eq!(policy(Some(slot)).surfaces, on, "{value:?}");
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
