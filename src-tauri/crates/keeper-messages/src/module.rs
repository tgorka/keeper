//! The messages module of keeper's runtime: each of `keeper-messages-api`'s
//! operations bound with the class the contract gives it. A door reaches
//! `messages.draft` alone: the runtime keeps every `secret` and `decide`
//! operation from the wire, and the browser's door from this module.

use std::sync::Arc;

use keeper_messages_api::{
    MessagesDraftInput, MessagesDraftedVm, MessagesDraftsVm, MessagesNextInput, MessagesNoInput,
    MessagesReason, MessagesSettleInput, MessagesSettledVm, DRAFT, DRAFTS, MODULE, NEXT,
    OPERATIONS, SETTLE,
};
use keeper_runtime_api::{
    Bindings, CallContext, Contributions, Decide, ErrorCode, Manifest, Module, OpError, Secret,
    Write,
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

/// A fault as the runtime answers it: the reason's own spelling and sentence.
#[must_use]
pub fn op_error(fault: Fault) -> OpError {
    let Fault::Said(reason) = fault;
    let code = match reason {
        MessagesReason::DraftsUnavailable => ErrorCode::Unavailable,
        MessagesReason::DraftsWaiting => ErrorCode::ResourceExhausted,
        MessagesReason::DraftTooLong | MessagesReason::DraftSecret => ErrorCode::Refused,
        MessagesReason::UnknownDraft => ErrorCode::NotFound,
    };
    OpError::new(code, reason.as_str(), reason.sentence())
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
            move |_: CallContext<Write>, _: MessagesDraftInput| {
                let answer = messages.unbuilt::<MessagesDraftedVm>().map_err(op_error);
                async move { answer }
            },
        );

        let messages = Arc::clone(&self.messages);
        bindings.secret(DRAFTS, move |_: CallContext<Secret>, _: MessagesNoInput| {
            let answer = messages.unbuilt::<MessagesDraftsVm>().map_err(op_error);
            async move { answer }
        });

        let messages = Arc::clone(&self.messages);
        bindings.secret(NEXT, move |_: CallContext<Secret>, _: MessagesNextInput| {
            let answer = messages.unbuilt::<MessagesDraftsVm>().map_err(op_error);
            async move { answer }
        });

        let messages = Arc::clone(&self.messages);
        bindings.decide(
            SETTLE,
            move |_: CallContext<Decide>, _: MessagesSettleInput| {
                let answer = messages.unbuilt::<MessagesSettledVm>().map_err(op_error);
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
        let unbuilt = Messages::new().unbuilt::<()>().map_err(op_error);
        assert_eq!(unbuilt.map_err(|e| e.code), Err(ErrorCode::Unavailable));
    }
}
