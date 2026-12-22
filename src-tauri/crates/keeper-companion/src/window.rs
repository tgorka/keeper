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
use keeper_ports::companion::{GrantState, WindowSession, WindowTarget};

use crate::{Companion, Fault};

/// The most bytes of a new conversation's text: it travels in an address.
pub const PROMPT_MAX: usize = 8_000;
/// The most bytes of a conversation's id.
const ID_MAX: usize = 256;

fn target(input: WindowInput) -> Result<WindowTarget, Fault> {
    let invalid = |field, detail: &str| {
        Err(Fault::Invalid {
            field,
            detail: detail.to_owned(),
        })
    };
    match (input.thread_id, input.prompt) {
        (Some(_), Some(_)) => invalid(
            "threadId",
            "open the companion at a conversation or with a new one's text, not both",
        ),
        (Some(id), None) if id.trim().is_empty() || id.len() > ID_MAX => {
            invalid("threadId", "not a conversation's id")
        }
        (Some(id), None) => Ok(WindowTarget::Thread(id)),
        (None, Some(prompt)) if prompt.len() > PROMPT_MAX => invalid(
            "prompt",
            "longer than a new conversation's text may be here",
        ),
        (None, Some(prompt)) => Ok(WindowTarget::New {
            project_id: None,
            prompt: (!prompt.trim().is_empty()).then_some(prompt),
        }),
        (None, None) => Ok(WindowTarget::Home),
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
