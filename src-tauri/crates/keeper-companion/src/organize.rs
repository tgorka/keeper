//! `companion.organize` (`decide`): settle, unsettle, archive, unarchive,
//! pin, unpin, snooze or unsnooze one conversation.
//!
//! One [`keeper_ports::companion::CompanionServer::organize`] through
//! [`Companion::ask`], whose [`Fault::Refused`] is the server's own sentence;
//! then it waits until the index shows the change, so the revision it answers
//! holds the row on its new shelf. A refusal moves nothing in the index.

use std::time::Duration;

use keeper_companion_api::{OrganizeChange, OrganizeInput, OrganizedVm};
use keeper_ports::companion::Organize;

use crate::{Companion, Fault};

/// How long an answer waits for the index to show the change. The server
/// confirmed it already, so a wait that runs out still answers.
pub const SHOWN_WITHIN: Duration = Duration::from_secs(2);

/// `companion.organize`.
pub async fn organize(companion: &Companion, input: OrganizeInput) -> Result<OrganizedVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let change = change(companion, &input)?;
    companion.only_here(input.environment_id.as_deref()).await?;
    let thread_id = input.thread_id.as_str();
    companion
        .ask(|server| server.organize(thread_id, change))
        .await?;
    let until = tokio::time::Instant::now() + SHOWN_WITHIN;
    let notices = companion.notices();
    loop {
        let seen = notices.revision();
        if shows(companion, thread_id, change) {
            break;
        }
        let moved = tokio::time::timeout_at(until, notices.passes(seen));
        match companion.until_off(moved).await {
            Err(reason) => return Err(Fault::Unavailable(reason)),
            Ok(Err(_)) => break,
            Ok(Ok(_)) => {}
        }
    }
    Ok(OrganizedVm {
        revision: notices.revision(),
    })
}

fn invalid(field: &'static str, detail: &str) -> Fault {
    Fault::Invalid {
        field,
        detail: detail.to_owned(),
    }
}

/// The port's change for `input`; a snooze takes a time in the future, and
/// nothing else takes one.
fn change(companion: &Companion, input: &OrganizeInput) -> Result<Organize, Fault> {
    if input.thread_id.trim().is_empty() {
        return Err(invalid("threadId", "names no conversation"));
    }
    let until = input.snoozed_until_ms;
    if input.change != OrganizeChange::Snooze && until.is_some() {
        return Err(invalid("snoozedUntilMs", "only a snooze takes a time"));
    }
    Ok(match input.change {
        OrganizeChange::Settle => Organize::Settle,
        OrganizeChange::Unsettle => Organize::Unsettle,
        OrganizeChange::Archive => Organize::Archive,
        OrganizeChange::Unarchive => Organize::Unarchive,
        OrganizeChange::Pin => Organize::Pin,
        OrganizeChange::Unpin => Organize::Unpin,
        OrganizeChange::Unsnooze => Organize::Unsnooze,
        OrganizeChange::Snooze => match until {
            None => return Err(invalid("snoozedUntilMs", "a snooze needs its end")),
            Some(until_ms) if until_ms <= companion.now_ms() => {
                return Err(invalid("snoozedUntilMs", "is not in the future"));
            }
            Some(until_ms) => Organize::Snooze { until_ms },
        },
    })
}

/// Whether the index shows `change` done to `thread_id`.
fn shows(companion: &Companion, thread_id: &str, change: Organize) -> bool {
    let listed = companion.listing(|listing| {
        let row = listing.thread(thread_id);
        match change {
            Organize::Settle => row.is_some_and(|row| row.settled),
            Organize::Unsettle => row.is_some_and(|row| !row.settled),
            Organize::Pin => row.is_some_and(|row| row.pinned_at_ms.is_some()),
            Organize::Unpin => row.is_some_and(|row| row.pinned_at_ms.is_none()),
            Organize::Snooze { until_ms } => {
                row.is_some_and(|row| row.snoozed_until_ms == Some(until_ms))
            }
            Organize::Unsnooze => row.is_some_and(|row| row.snoozed_until_ms.is_none()),
            Organize::Archive => row.is_none(),
            Organize::Unarchive => row.is_some(),
        }
    });
    // An archived row shows once the archive was read again.
    listed && (change != Organize::Archive || companion.index().archived(thread_id).is_some())
}
