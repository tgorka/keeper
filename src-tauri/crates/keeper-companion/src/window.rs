//! `companion.window` and `companion.window_sign_in` (`secret`, CO/AD-8), for
//! keeper's own native opener alone: no webview ever reaches either
//! (`keeper_companion_api::NATIVE_ONLY`).
//!
//! Where the window goes issues nothing. The one-time code is asked for apart,
//! when the page stands on the server's sign-in page: without the person the
//! first time since keeper connected and once the window's 30 days have
//! passed, and only after their yes at any other time.

use keeper_companion_api::{
    CompanionReason, WindowInput, WindowPlaceVm, WindowSignInInput, WindowSignInVm,
};
use keeper_ports::companion::{GrantState, WindowSession, WindowTarget, THREAD_ID_MAX};

use crate::{Companion, Fault};

/// The most bytes of a new conversation's text: it travels in an address.
pub const PROMPT_MAX: usize = 8_000;

/// The most characters of an environment's id.
const ENVIRONMENT_ID_MAX: usize = 128;

fn valid_environment_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.len() <= ENVIRONMENT_ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn target(input: WindowInput) -> Result<WindowTarget, Fault> {
    let invalid = |field, detail: &str| {
        Err(Fault::Invalid {
            field,
            detail: detail.to_owned(),
        })
    };
    if let Some(run_id) = input.workflow_run_id {
        if input.thread_id.is_some() || input.prompt.is_some() {
            return invalid(
                "workflowRunId",
                "a workflow run target cannot also name a conversation or prompt",
            );
        }
        if !valid_environment_id(&run_id) {
            return invalid("workflowRunId", "not a workflow run id");
        }
        let question_id = match input.workflow_question_id {
            Some(q) if !q.trim().is_empty() => {
                if q.len() > ENVIRONMENT_ID_MAX || q.chars().any(|c| c.is_control()) {
                    return invalid("workflowQuestionId", "not a question id");
                }
                Some(q.trim().to_owned())
            }
            _ => None,
        };
        return match input.environment_id {
            Some(env) => {
                if !valid_environment_id(&env) {
                    return invalid("environmentId", "not an environment's id");
                }
                Ok(WindowTarget::LinkedWorkflow {
                    environment_id: env,
                    run_id,
                    question_id,
                })
            }
            None => Ok(WindowTarget::Workflow {
                run_id,
                question_id,
            }),
        };
    }
    if input.workflow_question_id.is_some() {
        return invalid(
            "workflowQuestionId",
            "a question id needs a workflow run id",
        );
    }
    if let Some(id) = input.thread_id.as_deref() {
        if id.trim().is_empty() || id.chars().count() > THREAD_ID_MAX {
            return invalid("threadId", "not a conversation's id");
        }
    }
    let environment_id = match input.environment_id {
        Some(env) => {
            if !valid_environment_id(&env) {
                return invalid("environmentId", "not an environment's id");
            }
            if input.thread_id.is_none() {
                return invalid("environmentId", "an environment needs a conversation's id");
            }
            Some(env)
        }
        None => None,
    };
    if let Some(prompt) = input.prompt.as_deref() {
        if prompt.len() > PROMPT_MAX {
            return invalid("prompt", "longer than a conversation's text may be here");
        }
    }
    match (input.thread_id, environment_id, input.prompt) {
        (Some(id), Some(environment_id), prompt) => Ok(WindowTarget::LinkedThread {
            environment_id,
            id,
            prompt: prompt.filter(|text| !text.trim().is_empty()),
        }),
        (Some(id), None, prompt) => Ok(WindowTarget::Thread {
            id,
            prompt: prompt.filter(|text| !text.trim().is_empty()),
        }),
        (None, None, Some(prompt)) => Ok(WindowTarget::New {
            project_id: None,
            prompt: (!prompt.trim().is_empty()).then_some(prompt),
        }),
        (None, None, None) => Ok(WindowTarget::Home),
        (None, Some(_), _) => invalid("environmentId", "an environment needs a conversation's id"),
    }
}

/// `companion.window`: the address of `input`'s place, and whether a window
/// was signed in since keeper connected. It signs nobody in.
pub async fn window(companion: &Companion, input: WindowInput) -> Result<WindowPlaceVm, Fault> {
    let target = target(input)?;
    let place = companion.ask(|server| server.window_place(target)).await?;
    let session = companion.ask(|server| server.window_session()).await?;
    Ok(WindowPlaceVm {
        url: place.url,
        origin: place.origin,
        fresh: session == WindowSession::Never,
    })
}

/// `companion.window_sign_in`: a one-time code, while keeper is connected and
/// the sign-in is expected or the person said yes.
pub async fn sign_in(
    companion: &Companion,
    input: WindowSignInInput,
) -> Result<WindowSignInVm, Fault> {
    match companion.ask(|server| server.check()).await? {
        GrantState::Valid { .. } => {}
        GrantState::Revoked => return Err(Fault::Unavailable(CompanionReason::Revoked)),
        GrantState::Expired | GrantState::None => {
            return Err(Fault::Unavailable(CompanionReason::NotConnected))
        }
    }
    let expected = match companion.ask(|server| server.window_session()).await? {
        WindowSession::Never | WindowSession::Expired => true,
        WindowSession::Holds { expires_at_ms } => expires_at_ms <= companion.now_ms(),
    };
    if !expected && !input.confirmed {
        return Err(Fault::AskFirst);
    }
    let code = companion.ask(|server| server.window_code()).await?;
    Ok(WindowSignInVm {
        url: code.url,
        origin: code.origin,
    })
}
