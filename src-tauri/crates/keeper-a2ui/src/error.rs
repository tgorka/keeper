//! What the store answers when it refuses or fails: a code the runtime
//! spells, the `a2ui_` reason of a refusal and a message.

use keeper_a2ui_api::{reason, PortError};

/// The code an operation is refused or failed with, as
/// `keeper_runtime_api::ErrorCode` spells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Code {
    NotFound,
    InvalidArgument,
    ResourceExhausted,
    /// What the caller knew of the surface is no longer so.
    Conflict,
    /// Not now: what it takes is not known yet. The same call may succeed later.
    Unavailable,
    /// The store's storage or codec failed; nothing changed.
    Internal,
}

impl Code {
    /// The runtime's spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => reason::NOT_FOUND,
            Self::InvalidArgument => reason::INVALID_ARGUMENT,
            Self::ResourceExhausted => reason::RESOURCE_EXHAUSTED,
            Self::Conflict => reason::CONFLICT,
            Self::Unavailable => reason::UNAVAILABLE,
            Self::Internal => "INTERNAL",
        }
    }

    /// The code a module reason is refused with.
    fn of(reason: &str) -> Self {
        match reason::code_of(reason) {
            Some(reason::NOT_FOUND) => Self::NotFound,
            Some(reason::RESOURCE_EXHAUSTED) => Self::ResourceExhausted,
            Some(reason::CONFLICT) => Self::Conflict,
            Some(reason::UNAVAILABLE) => Self::Unavailable,
            _ => Self::InvalidArgument,
        }
    }
}

/// A refusal or a failure. A refusal carries one of `keeper_a2ui_api::reason`'s
/// constants; a failure of storage or codec is [`Code::Internal`] with none.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct A2uiError {
    code: Code,
    reason: Option<&'static str>,
    message: String,
}

/// The one message of an unknown surface, which names no surface so a
/// missing or wrong token answers exactly the same (A2UI/AD-9).
const UNKNOWN_SURFACE_MESSAGE: &str = "no such surface";

impl A2uiError {
    /// A refusal with `reason`, refused with that reason's code.
    pub(crate) fn refuse(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            code: Code::of(reason),
            reason: Some(reason),
            message: message.into(),
        }
    }

    /// The surface does not exist, or the caller did not present its owner
    /// token: one answer for all three.
    pub(crate) fn unknown_surface() -> Self {
        Self::refuse(reason::UNKNOWN_SURFACE, UNKNOWN_SURFACE_MESSAGE)
    }

    /// The store's storage or codec failed.
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self {
            code: Code::Internal,
            reason: None,
            message: message.into(),
        }
    }

    /// The code.
    #[must_use]
    pub fn code(&self) -> Code {
        self.code
    }

    /// The `a2ui_` reason of a refusal; `None` for a failure.
    #[must_use]
    pub fn reason(&self) -> Option<&'static str> {
        self.reason
    }

    /// What went wrong, for the caller; never logged with a payload.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<PortError> for A2uiError {
    /// A port's failure: logged without payloads, answered `INTERNAL`, except
    /// [`PortError::UnknownKept`] (`NOT_FOUND`) and
    /// [`PortError::OtherOwnerTyped`] (`CONFLICT`).
    fn from(error: PortError) -> Self {
        match error {
            PortError::UnknownKept => Self::refuse(reason::UNKNOWN_KEPT, "no such kept state"),
            PortError::OtherOwnerTyped => Self::refuse(
                reason::TYPED_OWNER_CHANGED,
                "this kept state holds unsent typed text for another account",
            ),
            PortError::OwnerChanged => Self::refuse(
                reason::TYPED_OWNER_CHANGED,
                "the signed-in account or panel changed; read typed text again before writing",
            ),
            other => {
                tracing::warn!(error = %other, "a2ui store port failed");
                Self::internal(other.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_takes_its_reasons_code() {
        for (name, code) in reason::ALL {
            let error = A2uiError::refuse(name, "x");
            assert_eq!(error.code().as_str(), *code);
            assert_eq!(error.reason(), Some(*name));
        }
        assert_eq!(
            A2uiError::unknown_surface(),
            A2uiError::refuse(reason::UNKNOWN_SURFACE, "no such surface")
        );
        assert_eq!(A2uiError::internal("x").code().as_str(), "INTERNAL");
        assert_eq!(A2uiError::internal("x").reason(), None);
    }
}
