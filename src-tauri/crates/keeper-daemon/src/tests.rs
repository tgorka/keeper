//! The one runtime (E01-REQ-01, E01-REQ-02): the start list answers the
//! committed registry restricted to its own modules (no `graph`, so no River
//! view); a binding composes the same list with the domains' modules, switch
//! on or off, makes it live for the shell and the socket alike and the
//! registry the whole committed snapshot (the bound `graph` adds its River
//! view, E02-REQ-48); the switch only starts and stops the socket; the `a2ui`
//! module reaches the one store through its slot.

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

/// The committed snapshot as a composition of only `modules` answers it:
/// the snapshot is keeper-cli's list with `a2ui`, so a list without `graph`
/// lacks its River view (E02-REQ-48), and one without `a2ui` its kind.
fn committed_for(modules: &[&str]) -> ShellRegistryVm {
    let mut registry = committed();
    let listed = |module: &String| modules.contains(&module.as_str());
    registry.views.retain(|view| listed(&view.module));
    registry.panel_kinds.retain(|kind| listed(&kind.module));
    registry.slots.retain(|slot| listed(&slot.module));
    for slot in &mut registry.slots {
        slot.fills.retain(|fill| listed(&fill.module));
    }
    for category in &mut registry.categories {
        category.sections.retain(|section| listed(&section.module));
    }
    registry
        .categories
        .retain(|category| listed(&category.module));
    registry
        .commands
        .retain(|command| listed(&command.declared_by));
    registry
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod desktop_tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use keeper_core::error::CoreError;
    use keeper_core::platform::Platform;
    use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
    use keeper_files::Files;
    use keeper_hq_client::Hq;
    use keeper_notes::index::IndexSnapshot;
    use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
    use keeper_runtime_api::{Door, ErrorCode};
    use keeper_wire_api::client::{CallOptions, Client};
    use serde_json::{json, Value};

    use super::{committed, committed_for, ids, module_ids};
    use crate::state::StateStore;
    use crate::{A2uiSlot, Core, HostState, Shell, Start, StateSlot};

    /// The list a switch-on composes with an `Hq`, as `app.modules` sorts it:
    /// one list, the `wire` and `window` modules included (E02 S3, CV/AD-7).
    pub(crate) const BOUND: [&str; 17] = [
        "a2ui",
        "accounts",
        "agents",
        "app",
        "calendar",
        "companion",
        "files",
        "graph",
        "hq",
        "jobs",
        "link",
        "messages",
        "notes",
        "rooms",
        "sessions",
        "window",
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
        fn open_files_here(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_to_fetch(&self, _: &Hq, domain: &str) -> Result<Files, String> {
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
            Arc::new(keeper_hq_client::routes::HttpRoutes::new()),
            Arc::new(keeper_hq_client::signin::NoAccount),
            "keeper on test".to_owned(),
            || keeper_hq_client::DeviceHosts::same("test"),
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
            companion: None,
        })
        .expect("the list starts")
    }

    /// E01-REQ-01: the start composes one runtime, which answers the
    /// committed registry snapshot restricted to `app`, `link`, `files` and
    /// `a2ui` (with the `a2ui` kind; no `graph`, so no River view) and lists
    /// them.
    #[tokio::test]
    async fn the_start_list_answers_the_committed_registry() {
        let slot = slot!();
        let core = start(slot);
        assert_eq!(core.compositions(), 1);
        assert_eq!(
            core.runtime().shell_registry(),
            committed_for(&["a2ui", "app", "files", "link"])
        );
        assert_eq!(
            module_ids(&core.local()).await,
            [
                "a2ui",
                "app",
                "companion",
                "files",
                "link",
                "messages",
                "window",
                "wire"
            ]
        );
    }

    /// E02-REQ-48: the registry a page read at the start lacks the bound
    /// `graph`'s River view, so each binding moves the registry's
    /// generation, and the first settle does too (once); a binding to the
    /// same domains composes nothing and moves nothing.
    #[tokio::test]
    async fn a_binding_and_the_first_settle_move_the_registry_generation() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let core = start(slot);
        let mut changes = core.registry_changes();
        assert!(!changes.has_changed().expect("open"));
        let shell: Arc<dyn Shell> = Arc::new(Ports(Some(hq(dir.path()))));
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        assert!(changes.has_changed().expect("open"));
        let bound = *changes.borrow_and_update();
        assert!(bound >= 1);
        assert_eq!(core.runtime().shell_registry(), committed());
        assert!(!core.bind_if_changed(dir.path(), &shell).expect("unchanged"));
        assert!(!changes.has_changed().expect("open"));
        core.no_binding();
        let settled = *changes.borrow_and_update();
        // The binding settled already, or this is the first settle: never two moves.
        assert!(settled <= bound + 1);
        core.no_binding();
        assert!(!changes.has_changed().expect("open"));
    }

    /// E01-REQ-01, E01-REQ-02: a binding composes the one list with the
    /// domains' modules (with an `Hq`: sessions, agents and hq join) and
    /// makes it live; the shell's `local()` and the socket's dispatcher
    /// answer the same list, and the registry becomes the whole committed
    /// snapshot: the bound `graph` adds its River view (E02-REQ-48).
    #[tokio::test]
    async fn a_binding_makes_the_bound_list_live_for_the_shell_and_the_socket() {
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
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        let wire = core.wire();
        assert_eq!(core.compositions(), 2);
        assert_eq!(module_ids(&core.local()).await, BOUND);
        // The same domains again: nothing is composed.
        assert!(!core.bind_if_changed(dir.path(), &shell).expect("unchanged"));
        assert_eq!(core.compositions(), 2);
        let answer = wire
            .call(Door::Cli, "c1", "app.modules", json!({}))
            .await
            .expect("app.modules over the wire");
        assert_eq!(ids(&answer), BOUND);
        assert_eq!(core.runtime().shell_registry(), committed());
        // The app's navigation actions are present from start; binding the
        // graph module adds its `open-river` action (E01-REQ-10).
        let mut expected_actions = actions_at_start;
        expected_actions.push("open-river");
        assert_eq!(actions(&core), expected_actions);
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
        assert!(core
            .bind_if_changed(dir.path(), &none)
            .expect("binds again"));
        assert_eq!(core.compositions(), 3);
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);
    }

    /// E01-REQ-01: the `a2ui` module reaches the one store through its slot:
    /// `UNAVAILABLE` before the store opens, served once it does, through
    /// the start runtime and every binding alike.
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
        core.bind_if_changed(dir.path(), &shell).expect("binds");
        let again = core
            .local()
            .call("a2ui.state_get", json!({"surface_id": "s1_surface"}))
            .await
            .expect_err("no such surface");
        assert_eq!(again.code, ErrorCode::NotFound);
    }

    /// The bound list without an `Hq`, as `app.modules` sorts it.
    const BOUND_NO_HQ: [&str; 14] = [
        "a2ui",
        "accounts",
        "app",
        "calendar",
        "companion",
        "files",
        "graph",
        "jobs",
        "link",
        "messages",
        "notes",
        "rooms",
        "window",
        "wire",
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
        core.bind_if_changed(dir.path(), &shell).expect("binds");
        let wire = core.wire();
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

    /// A2UI/AD-19 in the embedded app: its listener's dispatcher hands the
    /// conversation a connection says on to the live runtime, and keeper adds the
    /// environment of the T3 it is connected to.
    #[tokio::test]
    async fn a_conversation_comes_through_the_apps_own_listener() {
        use keeper_testkit::companion::{FakeCompanionServer, Script};
        use keeper_wire::Dispatch as _;

        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let state = state_slot();
        let settings = fill(state, dir.path());
        settings.set("wire.surfaces", "on").expect("surfaces on");
        settings
            .set(crate::state::COMPANION_ENABLED, "1")
            .expect("the companion on");
        let store = keeper_a2ui::Store::open_local(dir.path(), Arc::new(keeper_a2ui::SystemClock))
            .expect("the store opens");
        let store = Arc::new(store);
        assert!(slot.store.set(Arc::clone(&store)).is_ok());
        let core = Core::start(Start {
            build: "test-build".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: Some(slot),
            state: Some(state),
            companion: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
        })
        .expect("the list starts");
        let shell: Arc<dyn Shell> = Arc::new(Ports(None));
        core.bind_if_changed(dir.path(), &shell).expect("binds");
        let status = core
            .local()
            .call(keeper_companion_api::STATUS, json!({}))
            .await
            .expect("a status");
        assert_eq!(status["connected"], true);

        let listener = crate::LiveDispatch(Arc::new(core));
        for (id, t3_thread) in [("in_t3", Some("thread-1")), ("not_told", None)] {
            listener
                .call_from(
                    Door::Mcp,
                    t3_thread.map(Arc::from),
                    id,
                    "a2ui.surface_upsert",
                    upsert(id),
                )
                .await
                .expect("drawn");
        }
        let mut shown = store
            .watch(keeper_a2ui::Caller::Person, Default::default())
            .expect("the person's window");
        let mut origins = std::collections::BTreeMap::new();
        for _ in 0..2 {
            let batch = shown.recv().await.expect("a panel");
            origins.insert(batch.surface_id, json!(batch.origin));
        }
        assert_eq!(
            json!(origins),
            json!({
                "in_t3": {"told_by": "t3", "t3_environment": "env-fake", "t3_thread": "thread-1"},
                "not_told": null,
            })
        );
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
        core.bind_if_changed(dir.path(), &shell).expect("binds");
        let wire = core.wire();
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

    /// The socket answers at `data`, within `within`.
    async fn serving(data: &Path, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(data, "keeper-daemon-test").await {
                client.close().await;
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    /// Review (Neon, c2199e03) HIGH 1, Review (Neon) 3b: `Core::follow_switch`
    /// serves nothing until the switch is on; a switch-on serves the live
    /// runtime and swaps nothing the shell reaches; a binding made while the
    /// socket serves is what it serves next; a switch-off stops the socket
    /// and leaves the shell its list; the next switch-on composes nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_switch_serves_the_live_runtime_and_swaps_nothing() {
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
        // One shell for the binding and the switch, as the app has; its `Hq`
        // arrives later.
        let later = Arc::new(Later(Mutex::new(None)));
        let shell: Arc<dyn Shell> = Arc::clone(&later) as Arc<dyn Shell>;
        // The lock holder binds at the start, switch off.
        assert!(core.bind_if_changed(&data, &shell).expect("binds"));
        assert_eq!(core.compositions(), 2);
        let (quit, watching) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(Arc::clone(&core).follow_switch(
            data.clone(),
            Arc::new(lock),
            Arc::clone(&shell),
            watching,
        ));
        let socket = data.join("wire").join("wire.sock");

        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!socket.exists(), "off until switched on");

        switches.set("wire.enabled", "1").expect("switch on");
        assert!(
            serving(&data, Duration::from_secs(15)).await,
            "the switch-on serves"
        );
        assert_eq!(core.compositions(), 2, "a switch-on composes nothing");
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);
        assert_eq!(modules_over_the_socket(&data).await, BOUND_NO_HQ);

        // The domains change while the socket serves: one binding, live for
        // both, with no switch-off and on.
        *later.0.lock().expect("hq") = Some(hq(&data));
        assert!(core.bind_if_changed(&data, &shell).expect("binds again"));
        assert_eq!(core.compositions(), 3);
        assert_eq!(module_ids(&core.local()).await, BOUND);
        assert_eq!(modules_over_the_socket(&data).await, BOUND);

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
        assert_eq!(core.compositions(), 3, "a switch-off composes nothing");
        assert_eq!(
            module_ids(&core.local()).await,
            BOUND,
            "the shell keeps its list"
        );

        switches.set("wire.enabled", "1").expect("switch on");
        assert!(
            serving(&data, Duration::from_secs(15)).await,
            "the next switch-on serves"
        );
        assert_eq!(modules_over_the_socket(&data).await, BOUND);
        assert_eq!(
            core.compositions(),
            3,
            "the next switch-on composes nothing"
        );
        assert_eq!(module_ids(&core.local()).await, BOUND);

        quit.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the switch's task ends on quit")
            .expect("no panic");
    }

    /// A switch-on before any binding binds first, then serves that list.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_switch_on_before_any_binding_binds_first() {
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
        fill_under(state, &lock)
            .set("wire.enabled", "1")
            .expect("switch on");
        let core = Arc::new(start_with(slot, state));
        let (quit, watching) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(Arc::clone(&core).follow_switch(
            data.clone(),
            Arc::new(lock),
            Arc::new(Ports(None)),
            watching,
        ));
        assert!(serving(&data, Duration::from_secs(15)).await);
        assert_eq!(core.compositions(), 2);
        assert_eq!(modules_over_the_socket(&data).await, BOUND_NO_HQ);
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);
        quit.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the switch's task ends on quit")
            .expect("no panic");
    }

    /// A shell with a window of its own, which records what it was asked.
    #[derive(Default)]
    struct Windowed(Arc<Mutex<Vec<Option<String>>>>);

    impl keeper_wire::Launcher for Windowed {
        fn app_version(&self) -> String {
            "0.0.0-window".to_owned()
        }
        fn open_window(
            &self,
            link: Option<String>,
        ) -> keeper_runtime_api::BoxFuture<'static, keeper_runtime_api::Reply> {
            self.0.lock().expect("asked").push(link);
            Box::pin(std::future::ready(Ok(json!({"window": "focused"}))))
        }
    }

    impl Shell for Windowed {
        fn close_facts(&self) -> crate::shell::WindowFacts {
            crate::shell::WindowFacts {
                unsaved_files: u32::try_from(self.0.lock().expect("asked").len()).ok(),
                transcription: Some(true),
                uploads: Some(3),
                ..Default::default()
            }
        }
        fn hq(&self) -> Option<Arc<Hq>> {
            None
        }
        fn open_files(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_here(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_to_fetch(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn vaults(&self) -> Arc<dyn NotesVaults> {
            Arc::new(HeldVaults(Vec::new()))
        }
        fn window(&self) -> Option<Arc<dyn keeper_wire::Launcher>> {
            Some(Arc::new(Self(Arc::clone(&self.0))))
        }
    }

    /// Companion E04 S4, E04-REQ-05: where the app hosts the core itself, the
    /// socket the switch serves opens the window the shell lends, beside the
    /// catalogue, and not once the switch is off; a shell with none refuses the
    /// frame as unknown.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_shells_window_answers_on_the_socket_it_serves() {
        use std::os::unix::fs::PermissionsExt as _;

        let windowed = Windowed::default();
        let asked = Arc::clone(&windowed.0);
        let shells: [(Arc<dyn Shell>, bool); 2] =
            [(Arc::new(windowed), true), (Arc::new(Ports(None)), false)];
        for (shell, has_window) in shells {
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
            switches.set("wire.enabled", "1").expect("switch on");
            let core = Arc::new(start_with(slot, state));
            let (quit, watching) = tokio::sync::watch::channel(false);
            let task =
                tokio::spawn(core.follow_switch(data.clone(), Arc::new(lock), shell, watching));
            assert!(serving(&data, Duration::from_secs(15)).await);

            let client = Client::connect(&data, "keeper-daemon-test")
                .await
                .expect("connects");
            let link = "keeper://view/journey".to_owned();
            let check = || client.call("app.safe_to_close", json!({}), CallOptions::default());
            if has_window {
                assert_eq!(
                    check().await.expect("embedded")["blocks"]["unsaved_files"],
                    0
                );
            }
            let answer = client.open_window(Some(link.clone())).await;
            if has_window {
                let facts = check().await.expect("embedded");
                assert_eq!(facts["blocks"]["unsaved_files"], 1);
                assert_eq!(facts["status"], "blocked");
                assert_eq!(facts["blocks"]["uploads"], 3);
            }
            let was_asked = std::mem::take(&mut *asked.lock().expect("asked"));
            if has_window {
                assert_eq!(answer.expect("opens"), json!({"window": "focused"}));
                assert_eq!(was_asked, [Some(link.clone())]);
            } else {
                let refused = answer.expect_err("no window");
                assert_eq!(refused.field.as_deref(), Some("/type"));
                assert_eq!(was_asked, []);
            }
            // Off and on again, before the poll that would see either: what
            // this connection read was read under the switch before.
            for value in ["0", "1"] {
                switches.set("wire.enabled", value).expect("the switch");
            }
            assert!(client.open_window(Some(link.clone())).await.is_err());
            assert_eq!(*asked.lock().expect("asked"), []);
            // Off, on a connection since, before the poll that stops the
            // socket or after it: nothing opens.
            let client = Client::connect(&data, "keeper-daemon-test")
                .await
                .expect("connects again");
            switches.set("wire.enabled", "0").expect("switch off");
            assert!(client.open_window(Some(link)).await.is_err());
            assert_eq!(*asked.lock().expect("asked"), []);
            client.close().await;
            quit.send_replace(true);
            tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .expect("the switch's task ends on quit")
                .expect("no panic");
        }
    }

    /// Review (Neon, c2199e03) HIGH 1: with the switch off (INV-6's default)
    /// a binding lists the domains' operations for the person: `graph.river`
    /// is in the live catalogue and answers for itself, not as an unknown
    /// operation; `app.domains` and the catalogue come from the bound list.
    #[tokio::test]
    async fn with_the_switch_off_a_binding_reaches_the_domains_operations() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let state = state_slot();
        fill(state, dir.path());
        assert!(
            !crate::desktop::switched_on(Some(state)) || keeper_wire::debug_override(),
            "off by default"
        );
        let core = start_with(slot, state);
        let unknown = core
            .local()
            .call("graph.river", json!({}))
            .await
            .expect_err("not in the start's list");
        assert_eq!(unknown.reason, "unknown_operation");

        let shell: Arc<dyn Shell> = Arc::new(Ports(Some(hq(dir.path()))));
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        let catalogue: Vec<&str> = core.runtime().catalogue().iter().map(|s| s.id).collect();
        for id in [
            "graph.river",
            "graph.view_node",
            "sessions.list",
            "notes.list",
            "app.domains",
        ] {
            assert!(catalogue.contains(&id), "{id} in {catalogue:?}");
        }
        let answered = core
            .local()
            .call("graph.river", json!({}))
            .await
            .expect_err("no such domain here");
        assert_ne!(answered.reason, "unknown_operation", "{answered:?}");
        assert!(
            core.bound(Duration::ZERO).await,
            "the binding settled the wait"
        );
    }

    /// An `Hq` paired as `ana` on an agents server nothing answers, holding
    /// `tgdrive` (its replica already on disk), started.
    pub(crate) async fn holding_tgdrive(data_dir: &Path) -> Arc<Hq> {
        holding_tgdrive_seeded(data_dir, |_| {}).await
    }

    /// [`holding_tgdrive`], with `seed` run on the replica's file once it
    /// exists and before the `Hq` opens it.
    pub(crate) async fn holding_tgdrive_seeded(
        data_dir: &Path,
        seed: impl FnOnce(&Path),
    ) -> Arc<Hq> {
        crate::test_support::holding_tgdrive_routed(
            data_dir,
            seed,
            Arc::new(keeper_hq_client::routes::HttpRoutes::new()),
        )
        .await
    }

    /// Story D1.3, review item 10 a (KD/AD-8): with the switch off, after
    /// the first binding, the person's dispatcher resolves a `d/` link and a
    /// view's focus to the bound pair; before it, the start's list binds no
    /// domain.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_the_switch_off_a_link_resolves_to_the_bound_pair() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let hq = holding_tgdrive(dir.path()).await;
        let state = state_slot();
        fill(state, dir.path());
        assert!(
            !crate::desktop::switched_on(Some(state)) || keeper_wire::debug_override(),
            "off by default"
        );
        let core = start_with(slot, state);
        let link = json!({"link": "keeper://d/tgdrive/node/01JF0000000000000000000001"});
        let before = core
            .local()
            .call("link.resolve", link.clone())
            .await
            .expect_err("nothing bound yet");
        assert_eq!(before.reason, "unknown_domain");

        let shell: Arc<dyn Shell> = Arc::new(Ports(Some(hq)));
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        let domains = core
            .local()
            .call("app.domains", json!({}))
            .await
            .expect("app.domains");
        let server = domains["domains"][0]["server"].clone();
        assert_eq!(domains["domains"][0]["domain"], "tgdrive", "{domains}");
        assert!(server
            .as_str()
            .is_some_and(|s| s.starts_with("http://127.0.0.1:9")));
        let node = core
            .local()
            .call("link.resolve", link)
            .await
            .expect("resolves");
        assert_eq!(
            node,
            json!({"kind": "node", "server": server, "domain": "tgdrive",
                   "node": "01JF0000000000000000000001"})
        );
        let view = core
            .local()
            .call(
                "link.resolve",
                json!({"link": "keeper://view/journey?focus=keeper%3A%2F%2Fd%2Ftgdrive%2Fpath%2Fnotes"}),
            )
            .await
            .expect("resolves");
        assert_eq!(
            view,
            json!({"kind": "view", "view": "journey",
                   "focus": {"kind": "path", "server": server, "domain": "tgdrive", "path": "notes"}})
        );
    }

    /// A shell whose `Hq` the test hands over later.
    struct Later(Mutex<Option<Arc<Hq>>>);

    impl Shell for Later {
        fn hq(&self) -> Option<Arc<Hq>> {
            self.0.lock().expect("hq").clone()
        }
        fn open_files(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_here(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_to_fetch(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn vaults(&self) -> Arc<dyn NotesVaults> {
            Arc::new(HeldVaults(Vec::new()))
        }
    }

    /// Review (Neon, c2199e03) HIGH 1: `Core::follow_domains` binds at once,
    /// switch off, settling the start's wait; when what it is bound to
    /// changes after the start (here the agents server arrives, with the
    /// shell's nudge) it binds again, and the new modules are reachable;
    /// unchanged, it composes nothing more.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn follow_domains_binds_at_once_and_again_when_the_domains_change() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let core = Arc::new(start(slot));
        assert!(
            !core.bound(Duration::from_millis(100)).await,
            "nothing bound yet"
        );
        let later = Arc::new(Later(Mutex::new(None)));
        let shell: Arc<dyn Shell> = Arc::clone(&later) as Arc<dyn Shell>;
        let (quit, watching) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(Arc::clone(&core).follow_domains(
            dir.path().to_path_buf(),
            shell,
            watching,
        ));
        assert!(
            core.bound(Duration::from_secs(10)).await,
            "the first binding"
        );
        assert_eq!(core.compositions(), 2);
        assert_eq!(module_ids(&core.local()).await, BOUND_NO_HQ);

        // The agents server arrives outside any `Hq` tick: the shell nudges,
        // as `hq_ipc` does when the server's start finishes.
        *later.0.lock().expect("hq") = Some(hq(dir.path()));
        core.nudge();
        assert!(
            until(Duration::from_secs(10), || core.compositions() == 3).await,
            "a change binds again"
        );
        assert_eq!(module_ids(&core.local()).await, BOUND);
        core.local()
            .call("sessions.list", json!({}))
            .await
            .map(|_| ())
            .or_else(|error| {
                (error.reason != "unknown_operation")
                    .then_some(())
                    .ok_or(error)
            })
            .expect("sessions.list is reachable");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(
            core.compositions(),
            3,
            "unchanged, nothing more is composed"
        );

        quit.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the domains' task ends on quit")
            .expect("no panic");
    }

    /// A replica opened on this device alone at `path`.
    fn replica(path: &Path) -> Arc<dyn keeper_ports::Replica> {
        use keeper_ports::Opener as _;
        keeper_replica::SyncularOpener
            .open(keeper_ports::ReplicaSpec {
                database: "tgdrive".to_owned(),
                path: path.to_path_buf(),
                client_id: None,
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("the replica opens")
    }

    /// Review (Neon, 5b0a91cc) HIGH 1: a binding is keyed on the replicas
    /// it holds, not on their names. A paired device's start opens a local
    /// replica, then retires it for a linked one under the same database,
    /// actor and client: the second is a new binding; the same replica is
    /// not; another server is.
    #[test]
    fn a_replica_replaced_under_the_same_names_is_a_new_binding() {
        let dir = tempfile::tempdir().expect("dir");
        let local = replica(&dir.path().join("local.sqlite"));
        let linked = replica(&dir.path().join("linked.sqlite"));
        let held = |replica: &Arc<dyn keeper_ports::Replica>| keeper_ports::Source {
            database: "tgdrive".to_owned(),
            replica: Arc::clone(replica),
            actor: "actor-1".to_owned(),
            client: "client-1".to_owned(),
        };
        let key = |server: &str, replica: &Arc<dyn keeper_ports::Replica>| {
            crate::held::DomainsKey::of(Some(server.to_owned()), None, vec![held(replica)])
        };
        let before = key("https://hq.example", &local);
        assert!(
            before == key("https://hq.example", &local),
            "the same replica"
        );
        assert!(
            before != key("https://hq.example", &linked),
            "the linked replica"
        );
        assert!(
            before != key("https://other.example", &local),
            "another server"
        );
        let none = crate::held::DomainsKey::of(None, None, Vec::new());
        assert!(before != none);
    }

    /// A shell whose agents server's start the test finishes.
    struct Starting(std::sync::atomic::AtomicBool);

    impl Shell for Starting {
        fn hq(&self) -> Option<Arc<Hq>> {
            None
        }
        fn hq_ready(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
        fn open_files(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_here(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_to_fetch(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn vaults(&self) -> Arc<dyn NotesVaults> {
            Arc::new(HeldVaults(Vec::new()))
        }
    }

    /// Review (Neon, 5b0a91cc) MED 2: a binding made before the agents
    /// server finished its start binds (the shell reaches the list) but
    /// does not settle the first-binding wait; the shell's nudge after the
    /// start settles it at once, long before the fallback.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_wait_settles_only_once_the_agents_server_started() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let core = Arc::new(start(slot));
        let starting = Arc::new(Starting(AtomicBool::new(false)));
        let shell: Arc<dyn Shell> = Arc::clone(&starting) as Arc<dyn Shell>;
        let (quit, watching) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(Arc::clone(&core).follow_domains(
            dir.path().to_path_buf(),
            shell,
            watching,
        ));
        assert!(
            until(Duration::from_secs(10), || core.compositions() == 2).await,
            "it binds before the start finished"
        );
        assert!(
            !core.bound(Duration::from_millis(300)).await,
            "but does not settle the wait"
        );
        starting.0.store(true, Ordering::Release);
        core.nudge();
        assert!(
            core.bound(Duration::from_secs(5)).await,
            "the nudge after the start settles it"
        );
        assert_eq!(core.compositions(), 2, "nothing more is composed");
        quit.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the domains' task ends on quit")
            .expect("no panic");
    }

    /// The next event of `stream`, within five seconds.
    async fn next(
        stream: &mut keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply>,
    ) -> Value {
        tokio::time::timeout(
            Duration::from_secs(5),
            std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)),
        )
        .await
        .expect("an event in time")
        .expect("the stream goes on")
        .expect("an event")
    }

    /// Review (Neon, 5b0a91cc) MED 3: a binding keeps the socket's
    /// dispatcher's tables and host. A create replayed with its `call_id`
    /// after a binding answers the first token (it ran once); a stream the
    /// socket opened before the binding keeps carrying changes made after
    /// it; and a dispatcher taken before the binding asks the new binding's
    /// host.
    #[tokio::test]
    async fn a_binding_keeps_the_sockets_tables_streams_and_host() {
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
        let later = Arc::new(Later(Mutex::new(None)));
        let shell: Arc<dyn Shell> = Arc::clone(&later) as Arc<dyn Shell>;
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        let before = core.wire();
        let created = before
            .call(Door::Mcp, "kept", "a2ui.surface_upsert", upsert("kept_1"))
            .await
            .expect("drawn");
        let token = created["owner_token"].as_str().expect("a token").to_owned();
        let mut stream = before.watch(
            Door::Cli,
            "a2ui.state_watch",
            json!({"surface_id": "kept_1", "owner_token": token}),
        );
        assert_eq!(
            next(&mut stream).await["surfaceId"],
            "kept_1",
            "the opening"
        );
        assert!(
            keeper_runtime_api::opening_count(&next(&mut stream).await).is_some(),
            "the boundary"
        );

        *later.0.lock().expect("hq") = Some(hq(dir.path()));
        assert!(core
            .bind_if_changed(dir.path(), &shell)
            .expect("binds again"));
        let after = core.wire();
        let replayed = after
            .call(Door::Mcp, "kept", "a2ui.surface_upsert", upsert("kept_1"))
            .await
            .expect("replayed from the table");
        assert_eq!(replayed["owner_token"], created["owner_token"]);
        assert_eq!(after.remembered_commands(), before.remembered_commands());

        after
            .call(
                Door::Mcp,
                "patch",
                "a2ui.state_patch",
                json!({"surface_id": "kept_1", "owner_token": token,
                       "patches": [{"path": "/state/title", "value": "after"}]}),
            )
            .await
            .expect("patched after the binding");
        assert_eq!(
            next(&mut stream).await["surfaceId"],
            "kept_1",
            "the stream opened before carries it"
        );
        assert!(Arc::ptr_eq(before.host(), after.host()), "one live host");
    }

    /// A shell holding the notes vaults it names, whose `Hq` arrives later.
    struct Holding(Mutex<Option<Arc<Hq>>>, Vec<String>);

    impl Shell for Holding {
        fn hq(&self) -> Option<Arc<Hq>> {
            self.0.lock().expect("hq").clone()
        }
        fn open_files(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_here(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn open_files_to_fetch(&self, _: &Hq, domain: &str) -> Result<Files, String> {
            Err(format!("{domain} is not held here"))
        }
        fn vaults(&self) -> Arc<dyn NotesVaults> {
            Arc::new(HeldVaults(self.1.clone()))
        }
    }

    /// Review (Neon, 01712b30) HIGH: the socket's host answers every
    /// question of the live binding's, its defaulted `vaults` included: a
    /// ticked vault this device holds is reached over the socket after a
    /// binding (the vault's own answer, not `unknown_domain`), through the
    /// streams' dispatcher and a call's alike; an unticked one is not.
    #[tokio::test]
    async fn a_ticked_vault_is_reached_over_the_socket_after_a_binding() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let state = state_slot();
        fill(state, dir.path())
            .set("wire.vaults", r#"["v1"]"#)
            .expect("tick");
        let core = start_with(slot, state);
        let shell: Arc<dyn Shell> = Arc::new(Holding(
            Mutex::new(None),
            vec!["v1".to_owned(), "v2".to_owned()],
        ));
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        assert_eq!(core.wire().host().vaults(), ["v1"]);
        // The handler is reached only past the dispatcher's reach step (the
        // fake vault then answers its own `NOT_FOUND`): count the reaches.
        let runtime = core.runtime();
        for (n, wire) in [core.wire(), core.call_dispatcher()]
            .into_iter()
            .enumerate()
        {
            let before = runtime.wire_handler_calls();
            let _ = wire
                .call(
                    Door::Cli,
                    &format!("r{n}"),
                    "notes.list",
                    json!({"vault": "v1"}),
                )
                .await;
            assert_eq!(
                runtime.wire_handler_calls(),
                before + 1,
                "v1 reaches the handler"
            );
            let unticked = wire
                .call(
                    Door::Cli,
                    &format!("u{n}"),
                    "notes.list",
                    json!({"vault": "v2"}),
                )
                .await
                .expect_err("not ticked");
            assert_eq!(unticked.code, ErrorCode::NotFound);
            assert_eq!(unticked.reason, "unknown_domain");
            assert_eq!(runtime.wire_handler_calls(), before + 1, "v2 never does");
        }
    }

    /// Review (Neon, 01712b30) MED: a call reads one binding's runtime and
    /// host together. A call dispatcher taken before a binding keeps the
    /// host of its own binding; one taken after, and the streams'
    /// dispatcher, ask the new binding's.
    #[tokio::test]
    async fn a_call_runs_on_one_binding() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let state = state_slot();
        fill(state, dir.path())
            .set("wire.vaults", r#"["v1"]"#)
            .expect("tick");
        let core = start_with(slot, state);
        let none: Arc<dyn Shell> = Arc::new(Holding(Mutex::new(None), Vec::new()));
        assert!(core.bind_if_changed(dir.path(), &none).expect("binds"));
        let before = core.call_dispatcher();
        let holding = Arc::new(Holding(
            Mutex::new(Some(hq(dir.path()))),
            vec!["v1".to_owned()],
        ));
        let shell: Arc<dyn Shell> = Arc::clone(&holding) as Arc<dyn Shell>;
        assert!(core
            .bind_if_changed(dir.path(), &shell)
            .expect("binds again"));
        assert!(
            before.host().vaults().is_empty(),
            "the first binding's host"
        );
        assert_eq!(core.call_dispatcher().host().vaults(), ["v1"]);
        assert_eq!(core.wire().host().vaults(), ["v1"]);
        assert_eq!(module_ids(&core.local()).await, BOUND);
    }

    /// A process that will bind nothing (it does not hold the data
    /// directory) settles the wait at once.
    #[tokio::test]
    async fn no_binding_settles_the_wait() {
        let slot = slot!();
        let core = start(slot);
        assert!(!core.bound(Duration::from_millis(50)).await);
        core.no_binding();
        assert!(core.bound(Duration::ZERO).await);
        assert_eq!(core.compositions(), 1);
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
        let relayed = std::sync::RwLock::new(vec!["a".to_owned()]);
        let reached = |slot| crate::desktop::reached_vaults(slot, &relayed, &held);
        assert!(reached(Some(slot)).is_empty(), "an empty slot ticks none");
        let store = fill(slot, dir.path());
        assert!(reached(Some(slot)).is_empty(), "none ticked");
        store.set("wire.vaults", r#"["c","b","a"]"#).expect("tick");
        assert_eq!(reached(Some(slot)), ["c", "a"]);
    }

    /// Story E02 S3: keeper's window attached to keeperd holds no state
    /// slot; the notes it relays reach keeperd's ticked vaults (read over its
    /// pair) that this window holds, in the tick's order, through the live
    /// binding's host and the notes module alike.
    #[tokio::test]
    async fn a_window_reaches_keeperds_ticked_vaults_it_holds() {
        let slot = slot!();
        let dir = tempfile::tempdir().expect("dir");
        let core = Core::start(Start {
            build: "test-build".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: Some(slot),
            state: None,
            companion: None,
        })
        .expect("the window's list starts");
        let shell: Arc<dyn Shell> = Arc::new(Holding(
            Mutex::new(None),
            vec!["v1".to_owned(), "v2".to_owned()],
        ));
        assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
        assert!(core.live_host().vaults().is_empty(), "nothing ticked yet");
        core.set_ticked_vaults(vec!["v3".to_owned(), "v2".to_owned()]);
        assert_eq!(core.live_host().vaults(), ["v2"]);
        assert_eq!(core.wire().host().vaults(), ["v2"]);
        core.set_ticked_vaults(Vec::new());
        assert!(core.live_host().vaults().is_empty());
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

/// E01-REQ-06: `info()` embeds every committed `catalogue/modules/*.json`
/// SHA-256 digest and folds `snapshot_digest` deterministically in memory.
#[test]
fn info_embeds_per_module_digests_and_folds_snapshot_digest() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../catalogue/modules");
    let mut on_disk = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).expect("catalogue/modules") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let module = path
                .file_stem()
                .and_then(|s| s.to_str())
                .expect("utf8 module name")
                .to_owned();
            let bytes = std::fs::read(&path).expect("module snapshot");
            on_disk.insert(module, format!("{:x}", Sha256::digest(&bytes)));
        }
    }
    assert!(!on_disk.is_empty());
    let app = info("test".to_owned(), Vec::new(), Vec::new());
    assert_eq!(app.module_digests, on_disk);
    assert_eq!(app.snapshot_digest, fold_module_digests(&on_disk));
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
    assert_eq!(
        core.runtime().shell_registry(),
        committed_for(&["app", "files", "link"])
    );
    assert_eq!(module_ids(&core.local()).await, ["app", "files", "link"]);
}

/// The workspace denies unsafe code, and this crate may lift that ten times: on the eight helpers
/// by which a Mac is asked what is open (`macos_open_probe.rs`, D-42) and on the two helpers by
/// which Linux takes and releases a transient write lease (`linux_open_probe.rs`, Story 0.5),
/// each listed in `docs/constraints-and-limitations.md`. Another, or one anywhere else, needs a
/// decision first.
#[test]
fn only_audited_open_probe_helpers_may_be_unsafe() {
    const LINT: &str = concat!("unsafe", "_code");
    const MACOS_HELPERS: [&str; 8] = [
        "clear_errno",
        "last_errno",
        "current_euid",
        "proc_list_all_pids",
        "proc_short_bsd_uid",
        "proc_list_fds_size",
        "proc_list_fds_fill",
        "proc_fd_vnode_info",
    ];
    const LINUX_HELPERS: [&str; 2] = ["ignore_sigio", "probe_write_lease_fd"];
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut left = vec![here.to_owned()];
    let mut lifted: Vec<(String, String)> = Vec::new();
    while let Some(dir) = left.pop() {
        for entry in std::fs::read_dir(&dir).expect("the crate's folder") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "target") {
                    continue;
                }
                left.push(path);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let is_code = name.ends_with(".rs") || name == "Cargo.toml";
            let Some(text) = is_code.then(|| std::fs::read_to_string(&path).unwrap()) else {
                continue;
            };
            let is_comment = |line: &str| {
                if name == "Cargo.toml" {
                    line.starts_with('#')
                } else {
                    line.starts_with("//")
                }
            };
            let mut lines = text.lines().map(str::trim).peekable();
            while let Some(line) = lines.next() {
                let attribute = line.starts_with("#[") || line.starts_with("#![");
                if line.contains(LINT) && (attribute || !is_comment(line)) {
                    let next = lines.peek().copied().unwrap_or_default();
                    let function = next.strip_prefix("fn ").and_then(|f| f.split('(').next());
                    let is_plain = line == format!("#[allow({LINT})]");
                    let what = function.filter(|_| is_plain).unwrap_or(line);
                    lifted.push((name.clone(), what.to_owned()));
                }
            }
        }
    }
    lifted.sort();
    let mut audited: Vec<(String, String)> = MACOS_HELPERS
        .into_iter()
        .map(|f| ("macos_open_probe.rs".to_owned(), f.to_owned()))
        .chain(
            LINUX_HELPERS
                .into_iter()
                .map(|f| ("linux_open_probe.rs".to_owned(), f.to_owned())),
        )
        .collect();
    audited.sort();
    assert_eq!(lifted, audited);
    let library = include_str!("lib.rs");
    assert!(library.contains("\n#[cfg(target_os = \"macos\")]\nmod macos_open_probe;\n"));
    assert!(library.contains("\n#[cfg(target_os = \"linux\")]\nmod linux_open_probe;\n"));
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("\n[lints]\nworkspace = true\n"));
}
