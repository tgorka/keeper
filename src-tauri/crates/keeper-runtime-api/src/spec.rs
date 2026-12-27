//! An operation, declared once as data (FR-E123-1; MA/AD-1, DR-6).

use serde_json::Value;

use crate::OpError;

/// How an operation answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// One answer, nothing changed.
    Query,
    /// One answer, something may change.
    Command,
    /// A stream of answers.
    Stream,
}

/// What an operation may do (the architecture's *effect class*). There is
/// no default: every operation names its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Effect {
    /// Changes nothing outside keeper's own local caches.
    Read,
    /// Changes only what an agent-authored surface shows on this device
    /// (A2UI/AD-8). Only module `a2ui` may declare it (the start check), and
    /// only `keeper-a2ui`'s store facade takes its witness. A door reaches
    /// it only while the person lets agents draw surfaces (`wire.surfaces`
    /// on keeper's own listener): it runs at once, never as a proposal,
    /// ignores `wire.writes` and counts against its own per-device rate
    /// (`a2uiPresentMaxPerMinute`), never the write burst. Ranked between
    /// `read` and `write`, so a `write` that becomes `present` is a less
    /// strict effect (`check:catalogue`).
    Present,
    /// Changes the person's data in a way the person could make, review or reverse.
    Write,
    /// A person's judgement on a change or a request. Never reachable from the wire.
    Decide,
    /// Reveals or handles a secret. Never reachable from the wire.
    Secret,
}

/// Whose data an operation addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// keeper itself: no domain.
    App,
    /// One domain: the JSON pointer, in the input, of the object holding the
    /// `server` and `domain` pair (e.g. `/target`).
    Domain(&'static str),
    /// One notes vault: the JSON pointer, in the input, of the vault's id
    /// (story 123.8, DR-13). The dispatcher reaches only a vault the person
    /// ticked (`wire.vaults`) that this device holds; a folder's own files
    /// never decide it.
    Vault(&'static str),
}

/// What an operation does, for whoever calls over the wire, about what its owner
/// marked private. Every operation names its own; one that does not is refused
/// to every such caller, and the registry's test fails for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Private {
    /// Nothing was said yet.
    Undeclared,
    /// Neither what it is asked nor what it answers is of a note, a file or a
    /// node of the map.
    CarriesNone,
    /// Its answer is without them. Asked for one of them by its path or id, it
    /// refuses with one sentence.
    LeavesOut,
    /// A change that touches one of them becomes a proposal for the person,
    /// whatever the write mode, and is refused where it has no such form.
    Proposes,
    /// Refused whole: what it reads cannot be told apart.
    Refuses,
    /// No such caller reaches it: a `decide` or a `secret`.
    NotReached,
}

impl Private {
    /// What an operation of class `effect` does unless it says otherwise. A read
    /// has to say.
    #[must_use]
    pub const fn of(effect: Effect) -> Self {
        match effect {
            Effect::Write => Self::Proposes,
            Effect::Decide | Effect::Secret => Self::NotReached,
            Effect::Read | Effect::Present => Self::Undeclared,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Undeclared => "undeclared",
            Self::CarriesNone => "carries_none",
            Self::LeavesOut => "leaves_out",
            Self::Proposes => "proposes",
            Self::Refuses => "refuses",
            Self::NotReached => "not_reached",
        }
    }
}

/// How a `write` the wire may not make directly becomes a proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalForm {
    /// The operation is itself the proposal.
    Itself,
    /// Through the named `write` command of the same module, by `to_proposal`.
    Via(&'static str),
    /// It has none: a gate's `ProposeOnly` refuses.
    None,
}

/// A value the dispatcher writes into a wire caller's input, whatever the
/// caller sent (`wire_fix`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    /// The device's own actor id, as a one-element list.
    DeviceActor,
    /// JSON `null`.
    Null,
    /// A fresh ULID.
    FreshUlid,
    /// Now plus this many milliseconds.
    ExpiresIn(u64),
}

/// A wire gate's answer over an input and the replica's [`Facts`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    Pass,
    Refuse(String),
    ProposeOnly(String),
}

/// An edge as the replica knows it (CR-4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeFacts {
    pub edge_type: String,
    /// The kind of each end, when the replica knows that node.
    pub from_kind: Option<String>,
    pub to_kind: Option<String>,
}

/// A file as a caller names it: by its entry, or by a path of a drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileAt<'a> {
    Entry(&'a str),
    Path { drive: &'a str, path: &'a str },
}

/// What a wire gate may ask of the replica: a node's kind, an edge's type
/// and the kinds of its ends. `None`: not known here.
pub trait Facts {
    fn node_kind(&self, id: &str) -> Option<String>;
    fn edge(&self, id: &str) -> Option<EdgeFacts>;
    /// Whether a live file stands there and lies in its drive's `inbox`. A
    /// host that wraps another's facts passes this on: unknown is no `false`.
    fn waits_in_inbox(&self, _file: FileAt<'_>) -> Option<bool> {
        None
    }
}

/// `to_proposal`: a pure function from a `Via` operation's input to its
/// proposal operation's input, before the dispatcher's fixed fields.
pub type ToProposalFn = fn(&Value) -> Result<Value, OpError>;
/// `wire_gate`: a pure gate over the input and the replica's facts.
pub type GateFn = fn(&Value, &dyn Facts) -> Gate;
/// `wire_refuse`: a pure check of a wire caller's input, run with
/// `wire_forbid` before the write mode; an input it refuses is refused in
/// every mode.
pub type WireRefuseFn = fn(&Value) -> Result<(), OpError>;

/// How a listing pages: JSON pointers into the input and the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageSpec {
    /// The input's cursor.
    pub cursor: &'static str,
    /// The input's page size.
    pub limit: &'static str,
    /// The output's next cursor: the value to give `cursor` for the next
    /// page. The listing has no further page when it is absent, `null` or
    /// the cursor the page was asked with.
    pub next: &'static str,
}

/// How the command line spells an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CliHint {
    /// The words after `keeper-cli`, e.g. `["graph", "preview-reversal"]`.
    pub words: &'static [&'static str],
    /// The input pointers given as positional arguments, in order.
    pub positional: &'static [&'static str],
}

/// One operation (FR-E123-1).
#[derive(Clone, Copy, Debug)]
pub struct OperationSpec {
    /// `<module>.<verb>`.
    pub id: &'static str,
    pub kind: Kind,
    pub effect: Effect,
    pub summary: &'static str,
    pub scope: Scope,
    /// What it does about what is marked private.
    pub private: Private,
    pub proposal: ProposalForm,
    /// The input's JSON Schema (2020-12).
    pub input: fn() -> schemars::Schema,
    /// The output's JSON Schema (2020-12).
    pub output: fn() -> schemars::Schema,
    /// Output pointers a concise rendering keeps.
    pub concise: &'static [&'static str],
    pub page: Option<PageSpec>,
    pub cli: CliHint,
    /// Input pointers a wire caller may not set.
    pub wire_forbid: &'static [&'static str],
    /// Input pointers the dispatcher sets for a wire caller.
    pub wire_fix: &'static [(&'static str, Fixed)],
    /// What a wire caller may not ask for, whatever the write mode: checked
    /// beside `wire_forbid`, before the mode is read.
    pub wire_refuse: Option<WireRefuseFn>,
    pub to_proposal: Option<ToProposalFn>,
    pub wire_gate: Option<GateFn>,
    /// Repository-root paths of the vectors files `to_proposal` and
    /// `wire_gate` are run over (CR-5); the snapshot carries their digests.
    pub vectors: &'static [&'static str],
}

impl OperationSpec {
    /// The module part of the id (before the first `.`).
    #[must_use]
    pub fn module(&self) -> &'static str {
        self.id
            .split_once('.')
            .map_or(self.id, |(module, _)| module)
    }

    /// The same operation, saying what it does about what is marked private.
    #[must_use]
    pub const fn treats(mut self, private: Private) -> Self {
        self.private = private;
        self
    }
}

impl Kind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Command => "command",
            Self::Stream => "stream",
        }
    }
}

impl Effect {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Present => "present",
            Self::Write => "write",
            Self::Decide => "decide",
            Self::Secret => "secret",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Effect;

    /// E01-REQ-04: `present` is its own class, serialized `present`, ranked
    /// between `read` and `write` as `check:catalogue`'s `EFFECT_RANK` is.
    #[test]
    fn present_is_a_class_between_read_and_write() {
        assert_eq!(Effect::Present.as_str(), "present");
        let mut all = [
            Effect::Secret,
            Effect::Write,
            Effect::Decide,
            Effect::Present,
            Effect::Read,
        ];
        all.sort();
        let names: Vec<&str> = all.iter().map(|e| e.as_str()).collect();
        assert_eq!(names, ["read", "present", "write", "decide", "secret"]);
    }
}
