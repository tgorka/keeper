//! The listener the A2UI socket tests share between their files (`a2ui.rs`,
//! and `a2ui_log.rs`, which captures the process's logs and so runs in a
//! process of its own): a real `keeper-wire` server over the real runtime
//! composing the real `a2ui` module over one real store.

#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use keeper_a2ui::{A2uiModule, Store, SystemClock};
use keeper_runtime::{app_module, AppInfo, LocalDispatcher, Runtime};
use keeper_runtime_api::{
    DomainRef, EdgeFacts, Facts, Listener, Module, OpError, OpenProposals, ProposalMade, WireHost,
    WirePolicy, WriteMode,
};
use keeper_wire::{Dispatch, Hooks, Limits, Server};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{DataLock, Door, WireError};
use serde_json::{json, Value};

struct NoFacts;

impl Facts for NoFacts {
    fn node_kind(&self, _: &str) -> Option<String> {
        None
    }
    fn edge(&self, _: &str) -> Option<EdgeFacts> {
        None
    }
}

/// keeper's own listener: nothing listed, writes refused, the surfaces
/// switch as a test sets it.
#[derive(Default)]
pub struct SwitchHost {
    surfaces: AtomicBool,
}

impl WireHost for SwitchHost {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            listener: Listener::App,
            domains: Vec::new(),
            group_domains: Vec::new(),
            writes: WriteMode::Refuse,
            surfaces: self.surfaces.load(Ordering::SeqCst),
            web: false,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        Vec::new()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Err("this device holds no domain".into())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(NoFacts)
    }
    // Nothing here is marked private.
    fn names_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: &serde_json::Value,
        _: bool,
    ) -> Result<bool, keeper_runtime_api::Unsettled> {
        Ok(false)
    }
    fn settled(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: Option<&keeper_runtime_api::Settled>,
        _: std::time::Duration,
    ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
        Ok(keeper_runtime_api::Settled::nothing())
    }
    fn without_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, keeper_runtime_api::Unsettled> {
        Ok(Some(answer))
    }
    fn actor(&self, _: &DomainRef) -> Option<String> {
        None
    }
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        panic!("a present call never becomes a proposal")
    }
}

pub fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        dir.path().join(".keeper-cli"),
        "keeper-cli state directory\n",
    )
    .unwrap();
    dir
}

pub fn open_store(dir: &Path) -> Arc<Store> {
    Arc::new(Store::open_local(dir, Arc::new(SystemClock)).expect("the store opens"))
}

/// The app's wire over `store`, as the shell composes it: the `app` and
/// `a2ui` modules, on `dir`'s socket.
pub struct Listening {
    server: Option<Server>,
    host: Arc<SwitchHost>,
    pub store: Arc<Store>,
    /// The person's dispatcher of the same runtime: what keeper's own
    /// window calls, `a2ui.action_emit` included.
    pub local: LocalDispatcher,
}

impl Listening {
    pub fn start(dir: &Path, store: &Arc<Store>, surfaces: bool) -> Self {
        Self::start_with(dir, store, surfaces, Vec::new())
    }

    /// [`Listening::start`] with `extra` modules composed beside `app` and
    /// `a2ui` (the graph module, whose contributions declare the journey's
    /// agent slots).
    pub fn start_with(
        dir: &Path,
        store: &Arc<Store>,
        surfaces: bool,
        extra: Vec<Arc<dyn Module>>,
    ) -> Self {
        let info = AppInfo {
            version: "0.0.0-a2ui".into(),
            build: "test".into(),
            snapshot_digest: "a2ui".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let module: Arc<dyn Module> = Arc::new(A2uiModule::new(Arc::clone(store)));
        let mut modules = vec![app_module(), module];
        modules.extend(extra);
        let (runtime, local) = Runtime::build(info, modules).expect("the composition starts");
        let host = Arc::new(SwitchHost::default());
        host.surfaces.store(surfaces, Ordering::SeqCst);
        let host_dyn: Arc<dyn WireHost> = host.clone();
        let dispatch: Arc<dyn Dispatch> = Arc::new(runtime.wire_dispatcher(host_dyn));
        let lock = Arc::new(DataLock::acquire(dir, "a2ui test").expect("lock"));
        let server =
            Server::start(lock, dispatch, Limits::default(), Hooks::default()).expect("serve");
        Self {
            server: Some(server),
            host,
            store: Arc::clone(store),
            local,
        }
    }

    pub fn switch(&self, on: bool) {
        self.host.surfaces.store(on, Ordering::SeqCst);
    }

    pub async fn stop(mut self) {
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }
}

/// The first accepted C3 vector's upsert (`syncular/a2ui.vectors.json`),
/// under `surface_id`.
pub fn upsert(surface_id: &str) -> Value {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../../../syncular/a2ui.vectors.json"))
            .expect("the vectors file");
    let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
    input["surface_id"] = Value::from(surface_id);
    input
}

pub fn patch(surface_id: &str, token: &str, title: &str) -> Value {
    json!({
        "surface_id": surface_id,
        "owner_token": token,
        "patches": [{"path": "/state/title", "value": title}],
    })
}

pub async fn client(dir: &Path) -> Client {
    Client::connect(dir, "a2ui test").await.expect("connect")
}

/// A call id (a ULID's spelling) named by `label`: one label, one id.
pub fn call_id(label: &str) -> String {
    use sha2::Digest as _;
    const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let digest = sha2::Sha256::digest(label.as_bytes());
    let tail: String = digest
        .iter()
        .take(21)
        .map(|b| char::from(CROCKFORD[usize::from(*b) % 32]))
        .collect();
    format!("01JFZ{tail}")
}

pub fn through(door: Door, label: &str) -> CallOptions {
    CallOptions {
        call_id: Some(call_id(label)),
        door: Some(door),
        ..CallOptions::default()
    }
}

/// An error's bytes, but the id of the call it answered.
pub fn bytes(mut error: WireError) -> String {
    error.request_id = None;
    serde_json::to_string(&error).unwrap()
}

/// Create `surface_id` through the CLI door; its owner token.
pub async fn create(client: &Client, surface_id: &str) -> String {
    let created = client
        .call(
            "a2ui.surface_upsert",
            upsert(surface_id),
            through(Door::Cli, &format!("create-{surface_id}")),
        )
        .await
        .expect("created");
    created["owner_token"].as_str().expect("a token").to_owned()
}
