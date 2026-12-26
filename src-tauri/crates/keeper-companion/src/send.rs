//! `companion.send` and `companion.stop` (`decide`, CV/AD-3, C2-REQ-09,
//! C2-REQ-10, C2-REQ-12): sending one user message with a caller-chosen
//! idempotency `commandId`, and stopping an active turn.
//!
//! Both operations are `Effect::Decide`, so they are `NOT_FOUND` through the
//! CLI, MCP and Web doors; only keeper's own windows may dispatch them.

use std::sync::atomic::{AtomicU64, Ordering};

use keeper_companion_api::{SendInput, SentVm, StopInput, StoppedVm};
use keeper_ports::companion::THREAD_ID_MAX;

use crate::{Companion, Fault};

/// Maximum UTF-8 byte length of a single user message sent through keeper.
pub const SEND_TEXT_MAX: usize = 65_536;

/// Maximum length of a command or message identifier.
const ID_MAX: usize = 128;

static STOP_SEQ: AtomicU64 = AtomicU64::new(1);

fn invalid(field: &'static str, detail: &str) -> Fault {
    Fault::Invalid {
        field,
        detail: detail.to_owned(),
    }
}

fn check_thread_id(thread_id: &str) -> Result<&str, Fault> {
    if thread_id.trim().is_empty() || thread_id.chars().count() > THREAD_ID_MAX {
        return Err(invalid("threadId", "not a conversation's id"));
    }
    Ok(thread_id)
}

fn check_id<'a>(field: &'static str, value: &'a str) -> Result<&'a str, Fault> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > ID_MAX
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid(field, "must be a non-empty identifier"));
    }
    Ok(trimmed)
}

/// `companion.send` (`decide`): dispatch one user message carrying `commandId`.
pub async fn send(companion: &Companion, input: SendInput) -> Result<SentVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let thread_id = check_thread_id(&input.thread_id)?;
    let command_id = check_id("commandId", &input.command_id)?;
    let message_id = match input.message_id.as_deref() {
        Some(id) => check_id("messageId", id)?,
        None => command_id,
    };
    if input.text.trim().is_empty() {
        return Err(invalid("text", "must not be empty"));
    }
    if input.text.len() > SEND_TEXT_MAX {
        return Err(invalid("text", "exceeds the maximum message size"));
    }
    companion.only_here(input.environment_id.as_deref()).await?;
    let text = input.text.as_str();
    let sequence = companion
        .ask(|server| server.send_message(thread_id, command_id, message_id, text))
        .await?;
    Ok(SentVm {
        command_id: command_id.to_owned(),
        message_id: message_id.to_owned(),
        sequence,
    })
}

/// `companion.stop` (`decide`): stop an active run on `threadId`.
pub async fn stop(companion: &Companion, input: StopInput) -> Result<StoppedVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let thread_id = check_thread_id(&input.thread_id)?;
    companion.only_here(input.environment_id.as_deref()).await?;
    let command_id = match input.command_id.as_deref() {
        Some(id) => check_id("commandId", id)?.to_owned(),
        None => {
            let n = STOP_SEQ.fetch_add(1, Ordering::Relaxed);
            format!("keeper-stop-{}-{n}", companion.now_ms())
        }
    };
    let sequence = companion
        .ask(|server| server.stop_thread(thread_id, &command_id))
        .await?;
    Ok(StoppedVm { sequence })
}
