//! keeper's background service contract (KD/AD-18, story E02 S2): the
//! `wire` module's operations — Settings › Agents › Local socket and the
//! wire's proposal list — which reach `keeperd`'s own session-state store
//! (`wire/state.db`) and its proposal ledger (`wire/proposals.jsonl`).
//!
//! Every one is `Caller::Local`-only: a read is `secret` and a change is
//! `decide`, the two classes the wire dispatcher answers `NOT_FOUND` on
//! every door (byte-identical to an unknown id), so no socket caller can read
//! or change a switch, or decide a proposal (INV-3, E02-REQ-30).
//!
//! Story E05 S2 adds the `window` module ([`window`]): keeper's window
//! reaching `keeperd`'s agents server over its socket pair, `decide` and
//! `secret` alike, so no door reaches it either.
//!
//! A contract (MA-G1): no `tokio`, no storage, no transport.

pub mod catalogue;
pub mod manifest;
pub mod window;

/// The module's id.
pub const MODULE: &str = "wire";

pub use catalogue::{
    DaemonMode, HeldDomain, HostState, LedgerAnswer, LedgerEntry, NoInput, ProposalDecideInput,
    ProposalDecided, SettingsAnswer, SettingsChange, WirePair, WriteModeName,
};
pub use window::{
    refuse_show_input, validate_show_input, WindowCall, WindowCalled, WindowDone, WindowEnd,
    WindowError, WindowItem, WindowItems, WindowNext, WindowShowBy, WindowShowEvent,
    WindowShowInput, WindowShowKind, WindowShowOutput, WindowShowStatus, WindowSubscribe,
    WindowSubscribed, WindowUnsubscribe, SHOW_MAX_CYPHER_BYTES, SHOW_MAX_NODE_BYTES,
    SHOW_MAX_PATH_BYTES, SHOW_MAX_SEARCH_CHARS, WINDOW_MODULE, WINDOW_OPERATIONS, WINDOW_SHOW,
};
