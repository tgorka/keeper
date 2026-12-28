//! The companion module of keeper's runtime (CO/AD-3, CO/AD-4): each of
//! `keeper-companion-api`'s operations bound to one function of this crate,
//! with the class CO/AD-4 gives it. A door reaches only `companion.status`:
//! the runtime keeps every `secret` and `decide` operation from the wire.

use std::future::Future;
use std::sync::Arc;

use keeper_companion_api::{
    AboutNodeInput, CompanionNoInput, KeepInput, NeedsInput, NeighboursInput, NextInput,
    OrganizeInput, OtherMachinesInput, SaveInput, SendInput, StopInput, ThreadsInput,
    TranscribeInput, TranscriptInput, WindowInput, WindowSignInInput, WorkflowAnswerInput,
    WorkflowCancelInput, WorkflowStartInput, WorkflowsInput, ABOUT_NODE, ABOUT_NODE_UNAVAILABLE,
    ABOUT_TIMEOUT, ASK_FIRST, CONNECT, DISCONNECT, KEEP, LINK_EXPIRED, LINK_NOT_PAIRED,
    LINK_REFUSED, LINK_TOO_OLD, MODULE, NEEDS, NEIGHBOURS, NEIGHBOURS_BUSY, NEXT, OPERATIONS,
    ORGANIZE, OTHER_MACHINE, OTHER_MACHINES, PEER_UNREACHABLE, SAVE, SEND, SERVER_REFUSED,
    SETTINGS, SPEECH_STATUS, STATUS, STOP, THREADS, TRANSCRIBE, TRANSCRIPT, UNKNOWN_THREAD, WINDOW,
    WINDOW_SIGN_IN, WORKFLOWS, WORKFLOW_ANSWER, WORKFLOW_CANCEL, WORKFLOW_START,
};
use keeper_runtime_api::{
    Bindings, CallContext, Contributions, Decide, ErrorCode, Manifest, Module, OpError, Read,
    Secret,
};
use serde::Serialize;

use crate::{
    about_node, connect, history, index, machines, neighbours, organize, send, settings, speech,
    status, transcript, window, workflows, Companion, Fault,
};

/// The companion module over the one state its composition root keeps: each
/// composition makes another module, over the same [`Companion`].
pub struct CompanionModule {
    companion: Arc<Companion>,
}

impl CompanionModule {
    #[must_use]
    pub fn new(companion: Arc<Companion>) -> Self {
        Self { companion }
    }
}

/// What a sign-in the person was not asked about answers.
const ASK_FIRST_SENTENCE: &str =
    "The companion asks to be signed in again; keeper signs it in once you say so.";

/// A fault as the runtime answers it: the reason's own spelling and sentence.
#[must_use]
pub fn op_error(fault: Fault) -> OpError {
    match fault {
        Fault::Unavailable(reason) => {
            OpError::new(ErrorCode::Unavailable, reason.as_str(), reason.sentence())
        }
        Fault::Refused(sentence) => OpError::new(ErrorCode::Refused, SERVER_REFUSED, sentence),
        Fault::AskFirst => OpError::new(ErrorCode::Refused, ASK_FIRST, ASK_FIRST_SENTENCE),
        Fault::UnknownThread => OpError::new(
            ErrorCode::NotFound,
            UNKNOWN_THREAD,
            "The companion server holds no such conversation.",
        ),
        Fault::LinkNotPaired => OpError::new(
            ErrorCode::Unavailable,
            LINK_NOT_PAIRED,
            "Your local T3 Code has not paired with that linked environment yet; pair it in T3 Code's Settings → Connections and try again.",
        ),
        Fault::PeerUnreachable => OpError::new(
            ErrorCode::Unavailable,
            PEER_UNREACHABLE,
            "The other machine did not answer — it may be asleep or offline. Wake it up and try again.",
        ),
        Fault::LinkExpired => OpError::new(
            ErrorCode::Unavailable,
            LINK_EXPIRED,
            "The link to that machine has expired. Link it again in T3 Code's Settings → Connections.",
        ),
        Fault::LinkRefused => OpError::new(
            ErrorCode::Unavailable,
            LINK_REFUSED,
            "That machine does not accept the link any more. Link it again in T3 Code's Settings → Connections.",
        ),
        Fault::LinkTooOld => OpError::new(
            ErrorCode::Unavailable,
            LINK_TOO_OLD,
            "The T3 Code of that machine does not give this over a link. Update it there.",
        ),
        Fault::OtherMachine => OpError::new(
            ErrorCode::Refused,
            OTHER_MACHINE,
            "This conversation is on another machine, so keeper changes nothing in it. Open it and do that there.",
        ),
        Fault::Busy => OpError::new(
            ErrorCode::Refused,
            NEIGHBOURS_BUSY,
            "The companion is busy checking links; try again in a moment.",
        ),
        Fault::AboutNodeUnavailable => OpError::new(
            ErrorCode::NotFound,
            ABOUT_NODE_UNAVAILABLE,
            "This node is not available to check for linked conversations.",
        ),
        Fault::AboutTimeout => OpError::new(
            ErrorCode::Unavailable,
            ABOUT_TIMEOUT,
            "Checking linked conversations timed out; try again in a moment.",
        ),
        Fault::Speech { kind, sentence } => {
            let code = match kind {
                speech::SpeechRefusal::Busy
                | speech::SpeechRefusal::NoModel
                | speech::SpeechRefusal::Unavailable => ErrorCode::Unavailable,
                speech::SpeechRefusal::UnsupportedLanguage
                | speech::SpeechRefusal::NothingHeard => ErrorCode::Refused,
                speech::SpeechRefusal::TooLong => ErrorCode::InvalidArgument,
            };
            OpError::new(code, kind.as_str(), sentence)
        }
        Fault::Invalid { field, detail } => OpError::invalid_argument(field, detail),
    }
}

/// `f` over the module's state, its fault answered as an [`OpError`].
fn run<I, O, F, Fut>(
    companion: &Arc<Companion>,
    f: F,
) -> impl Fn(I) -> std::pin::Pin<Box<dyn Future<Output = Result<O, OpError>> + Send>>
       + Send
       + Sync
       + 'static
where
    I: Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(Arc<Companion>, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<O, Fault>> + Send + 'static,
{
    let companion = Arc::clone(companion);
    move |input| {
        let answer = f(Arc::clone(&companion), input);
        Box::pin(async move { answer.await.map_err(op_error) })
    }
}

impl Module for CompanionModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let companion = Arc::clone(&self.companion);
        bindings.read(STATUS, move |_: CallContext<Read>, _: CompanionNoInput| {
            let companion = Arc::clone(&companion);
            async move { Ok::<_, OpError>(status::status(&companion).await) }
        });

        let threads = run(&self.companion, |c, input: ThreadsInput| async move {
            index::threads(&c, input).await
        });
        bindings.secret(THREADS, move |_: CallContext<Secret>, input| threads(input));

        let next = run(&self.companion, |c, input: NextInput| async move {
            index::next(&c, input).await
        });
        bindings.secret(NEXT, move |_: CallContext<Secret>, input| next(input));

        let change = run(&self.companion, |c, input: OrganizeInput| async move {
            organize::organize(&c, input).await
        });
        bindings.decide(ORGANIZE, move |_: CallContext<Decide>, input| change(input));

        let take = run(&self.companion, |c, _: CompanionNoInput| async move {
            connect::connect(&c).await
        });
        bindings.decide(CONNECT, move |_: CallContext<Decide>, input| take(input));

        let give = run(&self.companion, |c, _: CompanionNoInput| async move {
            connect::disconnect(&c).await
        });
        bindings.decide(DISCONNECT, move |_: CallContext<Decide>, input| give(input));

        let keep = run(&self.companion, |c, input: KeepInput| async move {
            history::keep(&c, input).await
        });
        bindings.decide(KEEP, move |_: CallContext<Decide>, input| keep(input));

        let save = run(&self.companion, |c, input: SaveInput| async move {
            history::save(&c, input).await
        });
        bindings.decide(SAVE, move |_: CallContext<Decide>, input| save(input));

        let read_transcript = run(&self.companion, |c, input: TranscriptInput| async move {
            transcript::transcript(&c, input).await
        });
        bindings.secret(TRANSCRIPT, move |_: CallContext<Secret>, input| {
            read_transcript(input)
        });

        let dispatch = run(&self.companion, |c, input: SendInput| async move {
            send::send(&c, input).await
        });
        bindings.decide(SEND, move |_: CallContext<Decide>, input| dispatch(input));

        let stop_run = run(&self.companion, |c, input: StopInput| async move {
            send::stop(&c, input).await
        });
        bindings.decide(STOP, move |_: CallContext<Decide>, input| stop_run(input));

        let speech_ready = run(&self.companion, |c, _: CompanionNoInput| async move {
            speech::speech_status(&c).await
        });
        bindings.secret(SPEECH_STATUS, move |_: CallContext<Secret>, input| {
            speech_ready(input)
        });

        let dictate = run(&self.companion, |c, input: TranscribeInput| async move {
            speech::transcribe(&c, input).await
        });
        bindings.decide(TRANSCRIBE, move |_: CallContext<Decide>, input| {
            dictate(input)
        });

        let read_workflows = run(&self.companion, |c, input: WorkflowsInput| async move {
            workflows::workflows(&c, input).await
        });
        bindings.secret(WORKFLOWS, move |_: CallContext<Secret>, input| {
            read_workflows(input)
        });

        let answer_wf = run(
            &self.companion,
            |c, input: WorkflowAnswerInput| async move { workflows::answer(&c, input).await },
        );
        bindings.decide(WORKFLOW_ANSWER, move |_: CallContext<Decide>, input| {
            answer_wf(input)
        });

        let cancel_wf = run(
            &self.companion,
            |c, input: WorkflowCancelInput| async move { workflows::cancel(&c, input).await },
        );
        bindings.decide(WORKFLOW_CANCEL, move |_: CallContext<Decide>, input| {
            cancel_wf(input)
        });

        let start_wf = run(&self.companion, |c, input: WorkflowStartInput| async move {
            workflows::start(&c, input).await
        });
        bindings.decide(WORKFLOW_START, move |_: CallContext<Decide>, input| {
            start_wf(input)
        });

        let others = run(&self.companion, |c, input: OtherMachinesInput| async move {
            machines::other_machines(&c, input).await
        });
        bindings.decide(OTHER_MACHINES, move |_: CallContext<Decide>, input| {
            others(input)
        });

        let shown = run(&self.companion, |c, _: CompanionNoInput| async move {
            settings::settings(&c).await
        });
        bindings.secret(SETTINGS, move |_: CallContext<Secret>, input| shown(input));

        let open = run(&self.companion, |c, input: WindowInput| async move {
            window::window(&c, input).await
        });
        bindings.secret(WINDOW, move |_: CallContext<Secret>, input| open(input));

        let sign_in = run(&self.companion, |c, input: WindowSignInInput| async move {
            window::sign_in(&c, input).await
        });
        bindings.secret(WINDOW_SIGN_IN, move |_: CallContext<Secret>, input| {
            sign_in(input)
        });

        let waiting = run(&self.companion, |c, input: NeedsInput| async move {
            index::needs(&c, input).await
        });
        bindings.secret(NEEDS, move |_: CallContext<Secret>, input| waiting(input));

        let linked_neighbours = run(&self.companion, |c, input: NeighboursInput| async move {
            neighbours::neighbours(&c, input).await
        });
        bindings.secret(NEIGHBOURS, move |_: CallContext<Secret>, input| {
            linked_neighbours(input)
        });

        let node_about = run(&self.companion, |c, input: AboutNodeInput| async move {
            about_node::about_node(&c, input).await
        });
        bindings.secret(ABOUT_NODE, move |_: CallContext<Secret>, input| {
            node_about(input)
        });
    }
}
