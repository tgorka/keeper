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
    HostState, LedgerAnswer, LedgerEntry, NoInput, ProposalDecideInput, ProposalDecided,
    SettingsAnswer, SettingsChange, WirePair, WriteModeName, MODULE,
};
use keeper_graph::wire_host::{read_record, GRAPH};
use keeper_graph::wire_list::{decide_input, decide_operation};
use keeper_graph_api::{WireProposalStatus, WireProposalVm};
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{
    Bindings, Contributions, ErrorCode, Manifest, Module, OpError, WriteMode,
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

/// The `wire` module.
pub struct WireModule {
    state: StateSource,
    host: HostState,
    /// The composition's local dispatcher, set once it is built: a decision
    /// runs the proposal's module's own `decide`.
    local: Arc<OnceLock<LocalDispatcher>>,
}

impl WireModule {
    /// The module over `state`, answering `host` as the process hosting the
    /// core.
    #[must_use]
    pub fn new(state: StateSource, host: HostState, local: Arc<OnceLock<LocalDispatcher>>) -> Self {
        Self { state, host, local }
    }
}

fn internal(error: &StateError) -> OpError {
    OpError::new(ErrorCode::Internal, "state_store", error.to_string())
}

/// Whether agent panels stay on this device for now (KD/AD-11): daemon
/// mode, with a sync target set that `keeperd`, holding no replica, does not
/// link (E02-REQ-32).
fn panels_local(store: &StateStore, host: HostState) -> bool {
    host == HostState::Daemon
        && store
            .a2ui_sync()
            .0
            .is_some_and(|target| !target.trim().is_empty())
}

/// The switches as `wire/state.db` holds them; a value that does not parse
/// is its closed default.
fn settings(store: &StateStore, host: HostState) -> Result<SettingsAnswer, OpError> {
    let policy = store.policy();
    let enabled = store
        .get("wire.enabled")
        .map_err(|e| internal(&e))?
        .is_some_and(|value| value.trim() == "1");
    Ok(SettingsAnswer {
        enabled,
        domains: policy
            .domains
            .into_iter()
            .map(|d| WirePair {
                server: d.server,
                domain: d.domain,
            })
            .collect(),
        writes: match policy.writes {
            WriteMode::Refuse => WriteModeName::Refuse,
            WriteMode::Propose => WriteModeName::Propose,
            WriteMode::Apply => WriteModeName::Apply,
        },
        vaults: store.ticked_vaults(),
        surfaces: policy.surfaces,
        web: store.web(),
        daemon_mode: store.daemon_mode(),
        host,
        panels_local: panels_local(store, host),
    })
}

/// A text a field holds: never empty, never padded.
fn word(field: String, value: &str) -> Result<(), OpError> {
    if value.is_empty() || value.trim() != value {
        return Err(OpError::invalid_argument(field, "an empty or padded value"));
    }
    Ok(())
}

/// The change's form checked, then written in one transaction.
fn set(
    store: &StateStore,
    host: HostState,
    change: SettingsChange,
) -> Result<SettingsAnswer, OpError> {
    let mut values: Vec<(&str, String)> = Vec::new();
    if let Some(domains) = &change.domains {
        for (at, pair) in domains.iter().enumerate() {
            word(format!("domains.{at}.server"), &pair.server)?;
            word(format!("domains.{at}.domain"), &pair.domain)?;
        }
        let json = serde_json::to_string(domains)
            .map_err(|e| OpError::new(ErrorCode::Internal, "domains", e.to_string()))?;
        values.push(("wire.domains", json));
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
    if let Some(mode) = change.daemon_mode {
        values.push(("daemon.mode", mode.as_str().to_owned()));
    }
    if let Some(enabled) = change.enabled {
        values.push(("wire.enabled", if enabled { "1" } else { "0" }.to_owned()));
    }
    store.set_many(&values).map_err(|e| internal(&e))?;
    settings(store, host)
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
            })
            .collect(),
    }
}

/// Decide a proposal the ledger holds through its module's own `decide`,
/// in the shape Settings sends (`keeper_graph::wire_list::decide_input`),
/// naming the digest the person saw rendered.
async fn decide(
    data_dir: PathBuf,
    local: Arc<OnceLock<LocalDispatcher>>,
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
        approvable: true,
    };
    let sent = decide_input(&rendered, input.approve)
        .map_err(|why| OpError::new(ErrorCode::Refused, "not_decidable", why))?;
    let operation = decide_operation(&rendered);
    let local = local
        .get()
        .ok_or_else(|| OpError::new(ErrorCode::Unavailable, "starting", "keeper is starting"))?;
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
        let (state, host) = (self.state.clone(), self.host);
        bindings.secret("wire.settings", move |_, _: NoInput| {
            let answer = state.get().and_then(|store| settings(&store, host));
            async move { answer }
        });
        let (state, host) = (self.state.clone(), self.host);
        bindings.decide("wire.settings_set", move |_, change: SettingsChange| {
            let answer = state.get().and_then(|store| set(&store, host, change));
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
