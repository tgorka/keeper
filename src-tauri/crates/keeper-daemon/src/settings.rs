//! The `wire` module (KD/AD-18, stories E02 S2, S3; E02-REQ-30,
//! E02-REQ-16, E02-REQ-32): the local socket's switches over
//! `wire/state.db`, and the wire's proposal ledger (`wire/proposals.jsonl`).
//! Its operations are `secret` and `decide`, so only `Caller::Local` reaches
//! them: every wire door answers `NOT_FOUND`, byte-identical to an unknown
//! id. Both hosts of the core list it: `keeperd` over its open store, the
//! embedded app over the slot it fills once it holds `keeper.lock` (until
//! then every operation answers `UNAVAILABLE`). Settings reaches it as the
//! person: in process when embedded, over the shell's socket pair when
//! attached.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use keeper_daemon_api::catalogue::OPERATIONS;
use keeper_daemon_api::{
    HeldDomain, HostState, LedgerAnswer, LedgerEntry, NoInput, ProposalDecideInput,
    ProposalDecided, SettingsAnswer, SettingsChange, WirePair, WriteModeName, MODULE,
};
use keeper_graph::hand_in::note_approval;
use keeper_graph::wire_host::{read_record, GRAPH};
use keeper_graph::wire_list::{decide_input, decide_operation};
use keeper_graph_api::{WireProposalStatus, WireProposalVm};
use keeper_runtime::WeakLocalDispatcher;
use keeper_runtime_api::{
    Bindings, Contributions, DomainRef, ErrorCode, Manifest, Module, OpError, WriteMode,
};

use crate::state::{StateError, StateStore};
use crate::store;

/// The ledger's path under the data directory.
pub const LEDGER: &str = "wire/proposals.jsonl";

/// Where the `wire` module finds `wire/state.db`.
#[derive(Clone)]
pub enum StateSource {
    /// Open: `keeperd`'s.
    Open(Arc<StateStore>),
    /// The slot the embedded app fills once it holds `keeper.lock`.
    Later(&'static OnceLock<Arc<StateStore>>),
}

impl StateSource {
    fn get(&self) -> Result<Arc<StateStore>, OpError> {
        match self {
            Self::Open(store) => Ok(Arc::clone(store)),
            Self::Later(slot) => slot.get().cloned().ok_or_else(|| {
                OpError::new(
                    ErrorCode::Unavailable,
                    "state_unavailable",
                    "keeper does not hold this data directory yet",
                )
            }),
        }
    }
}

/// Where the browser door's user-level host manifests go when `wire.web`
/// changes (KD/AD-6, E04-REQ-16): the host beside this executable, the
/// platform's configuration directory, and whether Nix installed keeper
/// (then its module writes them and keeper writes none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifests {
    pub host_exe: PathBuf,
    pub config_dir: PathBuf,
    pub nix: bool,
}

impl Manifests {
    /// This install's: `keeper-web-host` beside the running executable,
    /// `dirs::config_dir()`. `None` where either cannot be named.
    #[must_use]
    pub fn this_install() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let host_exe = exe.parent()?.join("keeper-web-host");
        Some(Self {
            host_exe,
            config_dir: dirs::config_dir()?,
            nix: keeper_core::platform::desktop::installed_by_nix(&exe),
        })
    }

    /// Write (`on`) or remove the manifests
    /// (`keeper_wire_api::browser::sync_user_manifests`): the files written
    /// or removed, none on a Nix install.
    pub fn sync(&self, on: bool) -> std::io::Result<Vec<PathBuf>> {
        keeper_wire_api::browser::sync_user_manifests(
            on,
            &self.host_exe,
            &self.config_dir,
            self.nix,
        )
    }

    /// [`Self::sync`] on, at a start with `wire.web` on: a failure is
    /// logged and fails nothing.
    pub fn refresh(&self) {
        if let Err(error) = self.sync(true) {
            tracing::warn!(
                target: "keeper::daemon",
                %error,
                "the browser door's host manifests could not be refreshed"
            );
        }
    }

    /// [`Self::sync`], a failure logged: it leaves the setting as it was
    /// set.
    fn sync_logged(&self, on: bool) {
        match self.sync(on) {
            Ok(paths) => tracing::info!(
                target: "keeper::daemon",
                on,
                files = paths.len(),
                "the browser door's host manifests were synced"
            ),
            Err(error) => tracing::warn!(
                target: "keeper::daemon",
                on,
                %error,
                "the browser door's host manifests could not be synced"
            ),
        }
    }
}

/// What `keeperd`'s own `Hq` adds to the settings it answers (story E05
/// S1): the domains it holds, each with its eligibility, and whether the
/// A2UI store's sync backend runs.
#[derive(Clone)]
pub struct HostView {
    /// The held domains now.
    pub held: Arc<dyn Fn() -> Vec<HeldDomain> + Send + Sync>,
    /// Whether agent panels sync through a domain now.
    pub synced: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// The `wire` module.
pub struct WireModule {
    state: StateSource,
    host: HostState,
    /// The composition's local dispatcher (weak to avoid a strong cycle with
    /// `RuntimeInner`), set once it is built: a decision runs the proposal's
    /// module's own `decide`.
    local: Arc<OnceLock<WeakLocalDispatcher>>,
    /// Where `wire.web`'s manifests go; `None` touches none (a test's
    /// composition).
    manifests: Option<Manifests>,
    /// `keeperd`'s view of its own domains; `None` for the embedded host,
    /// whose window reads its own.
    view: Option<HostView>,
}

impl WireModule {
    /// The module over `state`, answering `host` as the process hosting the
    /// core.
    #[must_use]
    pub fn new(
        state: StateSource,
        host: HostState,
        local: Arc<OnceLock<WeakLocalDispatcher>>,
        manifests: Option<Manifests>,
    ) -> Self {
        Self {
            state,
            host,
            local,
            manifests,
            view: None,
        }
    }

    /// The module answering `held` and `panels_local` from `view`
    /// (`keeperd`'s).
    #[must_use]
    pub fn with_view(mut self, view: HostView) -> Self {
        self.view = Some(view);
        self
    }
}

fn internal(error: &StateError) -> OpError {
    OpError::new(ErrorCode::Internal, "state_store", error.to_string())
}

/// Whether agent panels stay on this device for now (KD/AD-11): daemon
/// mode, with a sync target set that `keeperd` has not linked (no replica
/// of the target's domain, or not in time: E02-REQ-32, E05-REQ-11).
fn panels_local(store: &StateStore, host: HostState, view: Option<&HostView>) -> bool {
    host == HostState::Daemon
        && store
            .a2ui_sync()
            .0
            .is_some_and(|target| !target.trim().is_empty())
        && !view.is_some_and(|view| (view.synced)())
}

/// The switches as `wire/state.db` holds them; a value that does not parse
/// is its closed default.
fn settings(
    store: &StateStore,
    host: HostState,
    view: Option<&HostView>,
) -> Result<SettingsAnswer, OpError> {
    let policy = store.policy();
    let enabled = store
        .get("wire.enabled")
        .map_err(|e| internal(&e))?
        .is_some_and(|value| value.trim() == "1");
    let pairs = |listed: Vec<DomainRef>| -> Vec<WirePair> {
        listed
            .into_iter()
            .map(|d| WirePair {
                server: d.server,
                domain: d.domain,
            })
            .collect()
    };
    Ok(SettingsAnswer {
        enabled,
        domains: pairs(policy.domains),
        group_domains: pairs(policy.group_domains),
        writes: match policy.writes {
            WriteMode::Refuse => WriteModeName::Refuse,
            WriteMode::Propose => WriteModeName::Propose,
            WriteMode::Apply => WriteModeName::Apply,
        },
        vaults: store.ticked_vaults(),
        surfaces: policy.surfaces,
        web: store.web(),
        companion: store.companion_on(),
        share_figures: store.shares_figures(),
        daemon_mode: store.daemon_mode(),
        host,
        panels_local: panels_local(store, host, view),
        held: view.map(|view| (view.held)()).unwrap_or_default(),
    })
}

/// A text a field holds: never empty, never padded.
fn word(field: String, value: &str) -> Result<(), OpError> {
    if value.is_empty() || value.trim() != value {
        return Err(OpError::invalid_argument(field, "an empty or padded value"));
    }
    Ok(())
}

/// The change's form checked, then written in one transaction; a change of
/// `wire.web` then writes or removes the browser door's host manifests
/// (E04-REQ-16), whose failure is logged and fails nothing.
fn set(
    store: &StateStore,
    host: HostState,
    view: Option<&HostView>,
    manifests: Option<&Manifests>,
    change: SettingsChange,
) -> Result<SettingsAnswer, OpError> {
    let web = change.web;
    let mut values: Vec<(&str, String)> = Vec::new();
    for (field, key, pairs) in [
        ("domains", "wire.domains", &change.domains),
        ("group_domains", "wire.group_domains", &change.group_domains),
    ] {
        let Some(pairs) = pairs else { continue };
        for (at, pair) in pairs.iter().enumerate() {
            word(format!("{field}.{at}.server"), &pair.server)?;
            word(format!("{field}.{at}.domain"), &pair.domain)?;
        }
        let json = serde_json::to_string(pairs)
            .map_err(|e| OpError::new(ErrorCode::Internal, field, e.to_string()))?;
        values.push((key, json));
    }
    if let Some(vaults) = &change.vaults {
        for (at, id) in vaults.iter().enumerate() {
            word(format!("vaults.{at}"), id)?;
        }
        let json = serde_json::to_string(vaults)
            .map_err(|e| OpError::new(ErrorCode::Internal, "vaults", e.to_string()))?;
        values.push(("wire.vaults", json));
    }
    if let Some(writes) = change.writes {
        values.push(("wire.writes", writes.as_str().to_owned()));
    }
    let on_off = |on: bool| if on { "on" } else { "off" }.to_owned();
    if let Some(surfaces) = change.surfaces {
        values.push(("wire.surfaces", on_off(surfaces)));
    }
    if let Some(web) = change.web {
        values.push(("wire.web", on_off(web)));
    }
    for (key, on) in [
        (crate::state::COMPANION_ENABLED, change.companion),
        (crate::state::SHARE_FIGURES, change.share_figures),
    ] {
        let value = on.map(|on| if on { "1" } else { "0" }.to_owned());
        values.extend(value.map(|value| (key, value)));
    }
    if let Some(mode) = change.daemon_mode {
        values.push(("daemon.mode", mode.as_str().to_owned()));
    }
    if let Some(enabled) = change.enabled {
        values.push(("wire.enabled", if enabled { "1" } else { "0" }.to_owned()));
    }
    store.set_many(&values).map_err(|e| internal(&e))?;
    if let (Some(on), Some(manifests)) = (web, manifests) {
        manifests.sync_logged(on);
    }
    settings(store, host, view)
}

fn ledger(data_dir: &Path) -> LedgerAnswer {
    store::opened(LEDGER);
    LedgerAnswer {
        entries: read_record(data_dir)
            .into_iter()
            .map(|record| LedgerEntry {
                module: record.module.unwrap_or_else(|| GRAPH.to_owned()),
                proposal_id: record.proposal_id,
                revision: record.revision,
                digest: record.digest,
                server: record.server,
                domain: record.domain,
                made_at_ms: record.at_ms,
                expires_at_ms: record.expires_at_ms,
                door: record.door,
                bytes: record.bytes,
                gated: record.gated,
                hand_in: record.hand_in.map(|hand_in| serde_json::json!(hand_in)),
            })
            .collect(),
    }
}

/// Decide a proposal the ledger holds through its module's own `decide`,
/// in the shape Settings sends (`keeper_graph::wire_list::decide_input`),
/// naming the digest the person saw rendered.
async fn decide(
    data_dir: PathBuf,
    local: Arc<OnceLock<WeakLocalDispatcher>>,
    input: ProposalDecideInput,
) -> Result<ProposalDecided, OpError> {
    let Some(entry) = ledger(&data_dir)
        .entries
        .into_iter()
        .find(|e| e.proposal_id == input.proposal_id && e.revision == input.revision)
    else {
        return Err(OpError::new(
            ErrorCode::NotFound,
            "unknown_proposal",
            "the ledger holds no such proposal",
        ));
    };
    let rendered = WireProposalVm {
        module: entry.module,
        proposal_id: entry.proposal_id,
        revision: entry.revision,
        server: entry.server,
        domain: entry.domain,
        made_at_ms: entry.made_at_ms,
        expires_at_ms: entry.expires_at_ms,
        door: entry.door,
        status: WireProposalStatus::Open,
        gated: entry.gated,
        event_time_ms: None,
        operations: Vec::new(),
        counts: Vec::new(),
        digest: input.digest,
        hand_in: None,
        approvable: true,
        gated_by: None,
        left_out: None,
    };
    let sent = decide_input(&rendered, input.approve)
        .map_err(|why| OpError::new(ErrorCode::Refused, "not_decidable", why))?;
    let operation = decide_operation(&rendered);
    let local = local
        .get()
        .and_then(WeakLocalDispatcher::upgrade)
        .ok_or_else(|| OpError::new(ErrorCode::Unavailable, "starting", "keeper is starting"))?;
    // Noted first, so that a stop of keeper after the decision does not lose
    // what the person approved with the file (D-80). The graph's sender ties it.
    if input.approve && entry.hand_in.is_some() {
        note_approval(&data_dir, &rendered.proposal_id, &rendered.revision)
            .map_err(|e| OpError::new(ErrorCode::Internal, "record", e.to_string()))?;
    }
    let answer = local.call(operation, sent).await?;
    Ok(ProposalDecided {
        operation: operation.to_owned(),
        answer,
    })
}

impl Module for WireModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let (state, host, view) = (self.state.clone(), self.host, self.view.clone());
        bindings.secret("wire.settings", move |_, _: NoInput| {
            let answer = state
                .get()
                .and_then(|store| settings(&store, host, view.as_ref()));
            async move { answer }
        });
        let (state, host, view) = (self.state.clone(), self.host, self.view.clone());
        let manifests = self.manifests.clone();
        bindings.decide("wire.settings_set", move |_, change: SettingsChange| {
            let answer = state
                .get()
                .and_then(|store| set(&store, host, view.as_ref(), manifests.as_ref(), change));
            async move { answer }
        });
        let state = self.state.clone();
        bindings.secret("wire.proposals", move |_, _: NoInput| {
            let answer = state.get().map(|store| ledger(store.data_dir()));
            async move { answer }
        });
        let state = self.state.clone();
        let local = Arc::clone(&self.local);
        bindings.decide(
            "wire.proposal_decide",
            move |_, input: ProposalDecideInput| {
                let data_dir = state.get().map(|store| store.data_dir().to_path_buf());
                let local = Arc::clone(&local);
                async move { decide(data_dir?, local, input).await }
            },
        );
    }
}
