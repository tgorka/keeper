//! `companion.needs` (`secret`, AA A4-REQ-01), for the notices keeper's own
//! native code shows: which conversations of this device wait for the person.
//!
//! A request is known by the environment, the conversation and the request's
//! own id, so a second one in the same conversation is another. What leaves is
//! a digest of the three ([`key`]): no answer could be sent with it, and what
//! was told can be remembered without saying which conversation it was.
//!
//! Only this device's conversations are here. A linked machine's come with
//! their own environment id, and nothing else of this changes.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt as _;
use keeper_companion_api::{
    CompanionNeedVm, CompanionNeedsVm, CompanionReason, NeedsInput, ThreadNeeds, ThreadState,
};
use keeper_ports::companion::{Pending, ThreadWatchEvent};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

use super::state::state;
use super::NEXT_WAIT;
use crate::{lock, Companion, Fault};

/// How long one conversation's requests may take to read.
const READ_WITHIN: Duration = Duration::from_secs(10);

/// The requests known to wait, by conversation. A row names one of them, and
/// another as soon as one comes that the server ranks before it: that the row
/// names another says nothing of the one before.
#[derive(Default)]
pub(super) struct Asks {
    environment: String,
    threads: HashMap<String, Asked>,
}

struct Asked {
    /// The one the row named last.
    named: String,
    /// The oldest known first.
    requests: Vec<(String, Pending)>,
}

/// A conversation whose row says that it waits.
struct Row {
    thread_id: String,
    title: String,
    request: String,
    pending: Pending,
}

/// `companion.needs`: what waits for the person once that is not what `seen`
/// names, or after [`NEXT_WAIT`].
pub async fn needs(companion: &Companion, input: NeedsInput) -> Result<CompanionNeedsVm, Fault> {
    let until = Instant::now() + NEXT_WAIT;
    loop {
        companion.server().map_err(Fault::Unavailable)?;
        // Before the listing is read: a change after it is waited for.
        let revision = companion.notices().revision();
        let now = waiting(companion).await;
        companion.server().map_err(Fault::Unavailable)?;
        if input.seen.as_ref() != Some(&now.seen) {
            return Ok(now);
        }
        // The list changes with every step of an agent's; most change nothing here.
        let changed = tokio::time::timeout_at(until, companion.notices().passes(revision));
        let changed = companion.until_off(changed).await;
        if changed.map_err(Fault::Unavailable)?.is_err() {
            return Ok(now);
        }
    }
}

async fn waiting(companion: &Companion) -> CompanionNeedsVm {
    // With no credential, or one taken back, nobody waits as far as keeper may
    // know; that is so now, not what was heard last.
    let shut = matches!(
        companion.index().reason(),
        Some(CompanionReason::NotConnected | CompanionReason::Revoked)
    );
    let now_ms = companion.now_ms();
    let (live, environment, rows) = companion.listing(|listing| {
        let rows: Vec<Row> = listing
            .threads()
            .filter(|_| !shut)
            // The server shows a subagent's request on its conversation.
            .filter(|row| row.subagent_of.is_none())
            .filter(|row| state(row, now_ms, false) == ThreadState::NeedsYou)
            .filter_map(|row| {
                Some(Row {
                    thread_id: row.id.clone(),
                    title: row.title.clone(),
                    request: row.request_id.clone()?,
                    pending: row.pending?,
                })
            })
            .collect();
        (listing.live(), listing.environment().to_owned(), rows)
    });
    let renamed = known(companion, &environment, &rows);
    let read = renamed.iter().map(|row| still_waiting(companion, row));
    let read = futures_util::future::join_all(read).await;

    let mut asks = lock(&companion.index().asks);
    for (row, waits) in renamed.iter().zip(read) {
        if let Some(asked) = asks.threads.get_mut(&row.thread_id) {
            asked.names(row, waits.as_deref());
        }
    }
    let mut needs = Vec::new();
    for row in &rows {
        let asked = asks.threads.get(&row.thread_id);
        let title = companion.clean(&row.title);
        for (request, pending) in asked.into_iter().flat_map(|asked| &asked.requests) {
            needs.push(CompanionNeedVm {
                key: key(&environment, &row.thread_id, request),
                environment_id: environment.clone(),
                thread_id: row.thread_id.clone(),
                title: title.clone(),
                needs: match pending {
                    Pending::Question => ThreadNeeds::Question,
                    Pending::Approval => ThreadNeeds::Approval,
                },
            });
        }
    }
    drop(asks);
    let live = shut || live;
    CompanionNeedsVm {
        seen: seen(live, &needs),
        live,
        needs,
    }
}

/// Note `rows`, and forget the conversations that wait no longer. Those whose
/// row names another request than it did.
fn known<'a>(companion: &Companion, environment: &str, rows: &'a [Row]) -> Vec<&'a Row> {
    let mut asks = lock(&companion.index().asks);
    if asks.environment != environment {
        *asks = Asks {
            environment: environment.to_owned(),
            ..Asks::default()
        };
    }
    let waits = |id: &String| rows.iter().any(|row| row.thread_id == *id);
    asks.threads.retain(|id, _| waits(id));
    let mut renamed = Vec::new();
    for row in rows {
        let asked = asks
            .threads
            .entry(row.thread_id.clone())
            .or_insert_with(|| Asked {
                named: row.request.clone(),
                requests: vec![(row.request.clone(), row.pending)],
            });
        if asked.named != row.request {
            renamed.push(row);
        }
    }
    renamed
}

impl Asked {
    /// The row names another request now, and `waits` are those that wait:
    /// `None` when the server did not say. Then each is taken to wait until the
    /// row says that none does: a notice too long rather than none.
    fn names(&mut self, row: &Row, waits: Option<&[String]>) {
        self.requests
            .retain(|(id, _)| *id != row.request && waits.is_none_or(|waits| waits.contains(id)));
        self.requests.push((row.request.clone(), row.pending));
        self.named.clone_from(&row.request);
    }
}

/// Which requests of the conversation wait, by the server's word now.
async fn still_waiting(companion: &Companion, row: &Row) -> Option<Vec<String>> {
    let mut thread = companion.server().ok()?.watch_thread(&row.thread_id);
    let first = async {
        loop {
            match thread.next().await? {
                ThreadWatchEvent::Snapshot(snapshot) => return Some(snapshot.waiting),
                ThreadWatchEvent::Lost(_) => return None,
                ThreadWatchEvent::Delta { .. } | ThreadWatchEvent::Live { .. } => {}
            }
        }
    };
    let read = companion.until_off(tokio::time::timeout(READ_WITHIN, first));
    let waits = read.await.ok()?.ok()?;
    if waits.is_none() {
        tracing::debug!("companion: which requests of a conversation wait was not read");
    }
    waits
}

/// The digest `parts` have, each with its length: no two lists have the same.
fn digest<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hex::encode(&hash.finalize()[..16])
}

/// What a request of an agent's is remembered by.
fn key(environment: &str, thread: &str, request: &str) -> String {
    digest([environment, thread, request])
}

fn seen(live: bool, needs: &[CompanionNeedVm]) -> String {
    let live = if live { "live" } else { "not live" };
    let needs = needs
        .iter()
        .flat_map(|need| [need.key.as_str(), need.title.as_str()]);
    digest(std::iter::once(live).chain(needs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_of_one_request_in_one_conversation_of_one_environment() {
        let one = key("env", "t1", "r1");
        assert_eq!(one, key("env", "t1", "r1"), "across restarts too");
        assert_eq!(one.len(), 32);
        for other in [
            key("env2", "t1", "r1"),
            key("env", "t2", "r1"),
            key("env", "t1", "r2"),
            key("envt", "1", "r1"),
        ] {
            assert_ne!(one, other);
        }
    }
}
