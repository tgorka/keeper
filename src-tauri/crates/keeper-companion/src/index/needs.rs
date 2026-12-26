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

use keeper_companion_api::{
    CompanionNeedVm, CompanionNeedsVm, CompanionReason, NeedsInput, ThreadNeeds, ThreadState,
};
use keeper_ports::companion::Pending;
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

use super::state::state;
use super::NEXT_WAIT;
use crate::{Companion, Fault};

/// `companion.needs`: what waits for the person once that is not what `seen`
/// names, or after [`NEXT_WAIT`].
pub async fn needs(companion: &Companion, input: NeedsInput) -> Result<CompanionNeedsVm, Fault> {
    let until = Instant::now() + NEXT_WAIT;
    loop {
        companion.server().map_err(Fault::Unavailable)?;
        // Before the listing is read: a change after it is waited for.
        let revision = companion.notices().revision();
        let now = waiting(companion);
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

fn waiting(companion: &Companion) -> CompanionNeedsVm {
    // With no credential, or one taken back, nobody waits as far as keeper may
    // know; that is so now, not what was heard last.
    let shut = matches!(
        companion.index().reason(),
        Some(CompanionReason::NotConnected | CompanionReason::Revoked)
    );
    let now_ms = companion.now_ms();
    let (live, mut needs) = companion.listing(|listing| {
        let environment = listing.environment();
        let needs: Vec<CompanionNeedVm> = listing
            .threads()
            .filter(|_| !shut)
            // The server shows a subagent's request on its conversation.
            .filter(|row| row.subagent_of.is_none())
            .filter(|row| state(row, now_ms, false) == ThreadState::NeedsYou)
            .filter_map(|row| {
                let (pending, request) = (row.pending?, row.request_id.as_deref()?);
                Some(CompanionNeedVm {
                    key: key(environment, &row.id, request),
                    environment_id: environment.to_owned(),
                    thread_id: row.id.clone(),
                    title: row.title.clone(),
                    needs: match pending {
                        Pending::Question => ThreadNeeds::Question,
                        Pending::Approval => ThreadNeeds::Approval,
                    },
                })
            })
            .collect();
        (shut || listing.live(), needs)
    });
    for need in &mut needs {
        need.title = companion.clean(&need.title);
    }
    CompanionNeedsVm {
        seen: seen(live, &needs),
        live,
        needs,
    }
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
