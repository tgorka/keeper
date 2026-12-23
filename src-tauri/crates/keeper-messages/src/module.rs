//! The messages module of keeper's runtime: each of `keeper-messages-api`'s
//! operations bound with the class the contract gives it. A door reaches
//! `messages.draft` alone: the runtime keeps every `secret` and `decide`
//! operation from the wire, and the browser's door from this module.

use std::sync::Arc;

use keeper_messages_api::{
    MessagesDoor, MessagesDraftInput, MessagesNextInput, MessagesNoInput, MessagesReason,
    MessagesSettleInput, DRAFT, DRAFTS, MODULE, NEXT, OPERATIONS, SETTLE,
};
use keeper_runtime_api::{
    Bindings, CallContext, Caller, Contributions, Decide, Door, ErrorCode, Manifest, Module,
    OpError, Secret, Write,
};

use crate::{Fault, Messages};

/// The messages module over the one state its composition root keeps.
pub struct MessagesModule {
    messages: Arc<Messages>,
}

impl MessagesModule {
    #[must_use]
    pub fn new(messages: Arc<Messages>) -> Self {
        Self { messages }
    }
}

/// A fault as the runtime answers it: a reason's own spelling and sentence, or the
/// field of the input that is not as it should be. None holds a word of a draft's.
#[must_use]
pub fn op_error(fault: Fault) -> OpError {
    let reason = match fault {
        Fault::Said(reason) => reason,
        Fault::Input(field, detail) => return OpError::invalid_argument(field, detail),
        Fault::NoDoor => {
            return OpError::new(
                ErrorCode::NotFound,
                "unknown_operation",
                "a draft is left through the command line or MCP",
            )
        }
        Fault::Store => {
            return OpError::new(
                ErrorCode::Internal,
                "drafts_store",
                "keeper could not read or write the drafts that wait.",
            )
        }
    };
    let code = match reason {
        MessagesReason::DraftsUnavailable => ErrorCode::Unavailable,
        MessagesReason::DraftsWaiting => ErrorCode::ResourceExhausted,
        MessagesReason::DraftTooLong | MessagesReason::DraftSecret => ErrorCode::Refused,
        MessagesReason::UnknownDraft => ErrorCode::NotFound,
    };
    OpError::new(code, reason.as_str(), reason.sentence())
}

/// The door `caller` leaves a draft by. The person writes messages of their own,
/// and a web page leaves none, whatever else in keeper let it through.
fn door(caller: &Caller) -> Result<MessagesDoor, Fault> {
    match caller {
        Caller::Wire { door: Door::Cli } => Ok(MessagesDoor::Cli),
        Caller::Wire { door: Door::Mcp } => Ok(MessagesDoor::Mcp),
        Caller::Wire { door: Door::Web } | Caller::Local(_) => Err(Fault::NoDoor),
    }
}

impl Module for MessagesModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let messages = Arc::clone(&self.messages);
        bindings.write(
            DRAFT,
            move |ctx: CallContext<Write>, input: MessagesDraftInput| {
                let answer = door(ctx.caller())
                    .and_then(|door| messages.draft(door, input))
                    .map_err(op_error);
                async move { answer }
            },
        );

        let messages = Arc::clone(&self.messages);
        bindings.secret(DRAFTS, move |_: CallContext<Secret>, _: MessagesNoInput| {
            let answer = messages.drafts().map_err(op_error);
            async move { answer }
        });

        let messages = Arc::clone(&self.messages);
        bindings.secret(
            NEXT,
            move |_: CallContext<Secret>, input: MessagesNextInput| {
                let messages = Arc::clone(&messages);
                async move { messages.next(input.revision).await.map_err(op_error) }
            },
        );

        let messages = Arc::clone(&self.messages);
        bindings.decide(
            SETTLE,
            move |_: CallContext<Decide>, input: MessagesSettleInput| {
                let answer = messages.settle(&input).map_err(op_error);
                async move { answer }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every reason keeps its spelling and sentence, and a program that reads
    /// only the code learns whether to try again.
    #[test]
    fn a_fault_is_its_reasons_words() {
        for reason in MessagesReason::ALL {
            let error = op_error(Fault::Said(reason));
            assert_eq!(error.reason, reason.as_str());
            assert_eq!(error.detail, reason.sentence());
        }
        let input = op_error(Fault::Input("/room", "what one looks like"));
        assert_eq!(input.code, ErrorCode::InvalidArgument);
        assert_eq!(input.reason, "/room");
        assert_eq!(op_error(Fault::NoDoor).code, ErrorCode::NotFound);
        assert_eq!(op_error(Fault::Store).code, ErrorCode::Internal);
    }
}
