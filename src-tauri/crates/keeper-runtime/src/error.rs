//! Errors returned when a binary's module composition fails the start check.

use std::fmt;

use keeper_runtime_api::{Effect, OpError};

/// Why [`crate::Runtime::build`] refused to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    DuplicateModule {
        module: String,
    },
    DuplicateOperation {
        module: String,
        id: String,
    },
    BadOperationId {
        module: String,
        id: String,
    },
    ForeignOperation {
        module: String,
        id: String,
    },
    UnboundOperation {
        module: String,
        id: String,
    },
    UnknownBinding {
        module: String,
        id: String,
    },
    DuplicateBinding {
        module: String,
        id: String,
    },
    ClassMismatch {
        module: String,
        id: String,
        declared: Effect,
        bound: Effect,
    },
    /// A module other than `a2ui` declares a `present` operation
    /// (A2UI/AD-8): checked before its handlers are bound.
    PresentOutsideA2ui {
        module: String,
        id: String,
    },
    /// A stream operation without a stream handler, or the reverse (123.8).
    StreamMismatch {
        module: String,
        id: String,
    },
    /// A stream whose events name the opening boundary's reserved key
    /// (KD/AD-9).
    ReservedOutput {
        module: String,
        id: String,
    },
    BadProposalForm {
        module: String,
        id: String,
        reason: String,
    },
    BadWireRule {
        module: String,
        id: String,
        pointer: String,
    },
    /// A `Scope::App` operation declared `Private::LeavesOut` or `Private::Proposes`
    /// without an explicit multi-place settlement handler in `WireDispatcher`.
    UnresolvedAppScope {
        module: String,
        id: String,
    },
    MissingRequired {
        module: String,
        lacks: String,
    },
    RequirementCycle {
        path: Vec<String>,
    },
    StartFailed {
        module: String,
        error: OpError,
    },
    /// Two contributions of one kind share an id (`kind`: "view",
    /// "settings category", "settings section", "action", "panel kind",
    /// "slot", "fill"); `module` is the second to declare it.
    DuplicateContribution {
        module: String,
        kind: &'static str,
        id: String,
    },
    /// A contributed action takes one of the binary's own action ids.
    ReservedAction {
        module: String,
        id: String,
    },
    /// A host order list (`list`: "views", "settings categories",
    /// "settings category <id>", "slot <id>") names one id twice.
    DuplicateOrderEntry {
        module: String,
        list: String,
        id: String,
    },
    /// A module other than `app` declares the host list of views or of
    /// settings categories.
    ForeignHostList {
        module: String,
        list: &'static str,
    },
    /// A settings section names a category no present module declares.
    UnknownCategory {
        module: String,
        section: String,
        category: String,
    },
    /// A slot id is not `<declaring module>/<place>/v<n>`.
    BadSlotId {
        module: String,
        id: String,
    },
    /// A fill names a slot of a module its contributor does not list.
    UnlistedSlotHost {
        module: String,
        fill: String,
        slot: String,
    },
    /// A fill names a slot its present host does not declare.
    UndeclaredSlot {
        module: String,
        fill: String,
        slot: String,
    },
    /// A command declaration is ill-formed (C3-REQ-01).
    BadCommand {
        module: String,
        command: String,
        reason: String,
    },
    /// A command names a module that is unknown or not owned by the declarer (C3-REQ-01).
    UnknownCommandModule {
        module: String,
        target: String,
        action: String,
    },
}

impl StartError {
    /// Stable snake_case error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::DuplicateModule { .. } => "duplicate_module",
            Self::DuplicateOperation { .. } => "duplicate_operation",
            Self::BadOperationId { .. } => "bad_operation_id",
            Self::ForeignOperation { .. } => "foreign_operation",
            Self::UnboundOperation { .. } => "unbound_operation",
            Self::UnknownBinding { .. } => "unknown_binding",
            Self::DuplicateBinding { .. } => "duplicate_binding",
            Self::ClassMismatch { .. } => "class_mismatch",
            Self::PresentOutsideA2ui { .. } => "present_outside_a2ui",
            Self::StreamMismatch { .. } => "stream_mismatch",
            Self::ReservedOutput { .. } => "reserved_output",
            Self::BadProposalForm { .. } => "bad_proposal_form",
            Self::BadWireRule { .. } => "bad_wire_rule",
            Self::UnresolvedAppScope { .. } => "unresolved_app_scope",
            Self::MissingRequired { .. } => "missing_required",
            Self::RequirementCycle { .. } => "requirement_cycle",
            Self::StartFailed { .. } => "start_failed",
            Self::DuplicateContribution { .. } => "duplicate_contribution",
            Self::ReservedAction { .. } => "reserved_action",
            Self::DuplicateOrderEntry { .. } => "duplicate_order_entry",
            Self::ForeignHostList { .. } => "foreign_host_list",
            Self::UnknownCategory { .. } => "unknown_category",
            Self::BadSlotId { .. } => "bad_slot_id",
            Self::UnlistedSlotHost { .. } => "unlisted_slot_host",
            Self::UndeclaredSlot { .. } => "undeclared_slot",
            Self::BadCommand { .. } => "bad_command",
            Self::UnknownCommandModule { .. } => "unknown_command_module",
        }
    }
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateModule { module } => write!(f, "duplicate module '{module}'"),
            Self::DuplicateOperation { module, id } => {
                write!(f, "module '{module}' declares duplicate operation '{id}'")
            }
            Self::BadOperationId { module, id } => write!(
                f,
                "module '{module}' declares invalid operation id '{id}' (expected '<module>.<verb>')"
            ),
            Self::ForeignOperation { module, id } => {
                write!(f, "module '{module}' declares foreign operation '{id}'")
            }
            Self::UnboundOperation { module, id } => {
                write!(f, "module '{module}' has no handler for operation '{id}'")
            }
            Self::UnknownBinding { module, id } => {
                write!(f, "module '{module}' bound handler for unknown operation '{id}'")
            }
            Self::DuplicateBinding { module, id } => {
                write!(f, "module '{module}' bound duplicate handler for operation '{id}'")
            }
            Self::ClassMismatch {
                module,
                id,
                declared,
                bound,
            } => write!(
                f,
                "module '{module}' operation '{id}' declares effect '{}' but bound handler is '{}'",
                declared.as_str(),
                bound.as_str()
            ),
            Self::PresentOutsideA2ui { module, id } => write!(
                f,
                "module '{module}' declares present operation '{id}'; only module '{}' may",
                crate::PRESENT_MODULE
            ),
            Self::StreamMismatch { module, id } => write!(
                f,
                "module '{module}' operation '{id}': a stream takes a stream handler, and only it does"
            ),
            Self::ReservedOutput { module, id } => write!(
                f,
                "module '{module}' operation '{id}': a stream's events may not name 'opening_complete', its opening boundary's key"
            ),
            Self::BadProposalForm { module, id, reason } => {
                write!(f, "module '{module}' operation '{id}' has invalid proposal form: {reason}")
            }
            Self::UnresolvedAppScope { module, id } => write!(
                f,
                "module '{module}' operation '{id}' is Scope::App with private filtering but has no multi-place settlement handler"
            ),
            Self::BadWireRule {
                module,
                id,
                pointer,
            } => write!(
                f,
                "module '{module}' operation '{id}' has wire rule pointer '{pointer}' not in input schema"
            ),
            Self::MissingRequired { module, lacks } => {
                write!(f, "{module} needs {lacks}, which this build does not include")
            }
            Self::RequirementCycle { path } => {
                write!(f, "requirement cycle: {}", path.join(" -> "))
            }
            Self::StartFailed { module, error } => {
                write!(f, "module '{module}' failed to start: {error}")
            }
            Self::DuplicateContribution { module, kind, id } => {
                write!(f, "module '{module}' declares {kind} '{id}', which is already declared")
            }
            Self::ReservedAction { module, id } => write!(
                f,
                "module '{module}' contributes action '{id}', an id of keeper's own palette"
            ),
            Self::DuplicateOrderEntry { module, list, id } => {
                write!(f, "module '{module}' names '{id}' twice in its order of {list}")
            }
            Self::ForeignHostList { module, list } => write!(
                f,
                "module '{module}' declares the order of {list}, which only 'app' hosts"
            ),
            Self::UnknownCategory {
                module,
                section,
                category,
            } => write!(
                f,
                "module '{module}' places settings section '{section}' in undeclared category '{category}'"
            ),
            Self::BadSlotId { module, id } => write!(
                f,
                "module '{module}' declares slot '{id}' (expected '{module}/<place>/v<n>')"
            ),
            Self::UnlistedSlotHost { module, fill, slot } => write!(
                f,
                "module '{module}' fills slot '{slot}' with '{fill}', but does not list the slot's module"
            ),
            Self::UndeclaredSlot { module, fill, slot } => write!(
                f,
                "module '{module}' fills slot '{slot}' with '{fill}', which its host does not declare"
            ),
            Self::BadCommand {
                module,
                command,
                reason,
            } => write!(
                f,
                "module '{module}' declares invalid command '{command}': {reason}"
            ),
            Self::UnknownCommandModule {
                module,
                target,
                action,
            } => write!(
                f,
                "module '{module}' declares command '{target}::{action}' for unknown module '{target}'"
            ),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::StartFailed { error, .. } => Some(error),
            _ => None,
        }
    }
}
