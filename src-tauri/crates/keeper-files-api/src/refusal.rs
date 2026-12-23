//! The closed set of refusal codes a `files.*` command answers (decision 14:
//! every refusal the README describes has one, and the vectors pin each).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The `reason` a [`Code::ContentAbsent`] carries when the content was a version
/// that was removed (D-76); without it the content was never there.
pub const VERSION_REMOVED: &str = "version_removed";

/// A stable refusal code, on the wire in snake case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    UnsupportedVersion,
    IdempotencyMismatch,
    InvalidChange,
    InvalidName,
    ReservedName,
    ReservedField,
    Forbidden,
    OutsideRoots,
    ProposeRequired,
    /// An agent's change or reversal whose strictest covering mode is `ask`
    /// names no approval (story 120.2).
    ApprovalRequired,
    UnknownMode,
    Conflict,
    ParentInvalid,
    MoveIntoSelf,
    NotEmpty,
    ContentAbsent,
    ChangeLimit,
    /// A proposal revision that is no longer open, current, unexpired or
    /// applicable (story 116.6): terminal, never rebased.
    ProposalStale,
}

impl Code {
    /// Every code, in the README's order.
    pub const ALL: [Self; 18] = [
        Self::UnsupportedVersion,
        Self::IdempotencyMismatch,
        Self::InvalidChange,
        Self::InvalidName,
        Self::ReservedName,
        Self::ReservedField,
        Self::Forbidden,
        Self::OutsideRoots,
        Self::ProposeRequired,
        Self::ApprovalRequired,
        Self::UnknownMode,
        Self::Conflict,
        Self::ParentInvalid,
        Self::MoveIntoSelf,
        Self::NotEmpty,
        Self::ContentAbsent,
        Self::ChangeLimit,
        Self::ProposalStale,
    ];
}

/// One refusal: its code and, for a `conflict`, the precondition that
/// failed (`{entity_id, precondition, current_revision?}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: Code,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl Refusal {
    #[must_use]
    pub const fn new(code: Code) -> Self {
        Self { code, detail: None }
    }

    #[must_use]
    pub fn with_detail(code: Code, detail: Value) -> Self {
        Self {
            code,
            detail: Some(detail),
        }
    }

    /// The refusal of a change or a reversal that names a removed version's
    /// content.
    #[must_use]
    pub fn version_removed(removed_at_ms: i64) -> Self {
        Self::with_detail(
            Code::ContentAbsent,
            json!({ "reason": VERSION_REMOVED, "removed_at_ms": removed_at_ms }),
        )
    }

    /// When the content this refusal names was removed; `None` when it is
    /// refused for another reason.
    #[must_use]
    pub fn removed_at_ms(&self) -> Option<i64> {
        let detail = self.detail.as_ref()?;
        (self.code == Code::ContentAbsent && detail.get("reason")? == VERSION_REMOVED)
            .then(|| detail.get("removed_at_ms")?.as_i64())
            .flatten()
    }
}
