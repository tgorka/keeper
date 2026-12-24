//! What the person's agents used, at the graph's levels (D-78, D-87): the sums the stone `tokens` shows,
//! from the same reading as `sessions.usage`, and beside them what is not in them.
//!
//! It is said of the person's own domain alone: a sum of what they used is not for the other members of a
//! drive of several people, so there no level names it.

use std::sync::Arc;

use keeper_graph_api::live::{counted, LivePart, LiveReads, LiveSaid};
use keeper_hq_client::usage::{self, Unread, Usage};
use keeper_hq_client::Hq;

use crate::sessions::NOT_HERE;

/// The days summed beside today, as on the stone.
const DAYS: u32 = 7;
/// The most sums told one by one.
const MOST: usize = 50;

struct Live<T> {
    hq: Arc<Hq>,
    server: String,
    t3_is_on: T,
}

/// What the agents of the person's own domain on `server` used. `t3_is_on` says whether keeper stands beside
/// T3 Code on this device, whose tokens it does not read.
#[must_use]
pub fn part(
    hq: Arc<Hq>,
    server: String,
    t3_is_on: impl Fn() -> bool + Send + Sync + 'static,
) -> LivePart {
    LivePart {
        module: "tokens",
        title: "Tokens",
        reads: Arc::new(Live {
            hq,
            server,
            t3_is_on,
        }),
    }
}

impl<T: Fn() -> bool + Send + Sync> LiveReads for Live<T> {
    fn stands_in(&self, server: &str, domain: &str) -> bool {
        self.server == server && self.hq.is_own_domain(domain)
    }

    fn now(&self, _: &str, domain: &str) -> Result<LiveSaid, String> {
        let sources = self.hq.sources();
        let source = sources
            .iter()
            .find(|source| source.database == domain)
            .ok_or(NOT_HERE)?;
        let read = usage::read(source, DAYS).map_err(|why| match why {
            Unread::NotHere => NOT_HERE,
            Unread::Replica(_) => "this device could not read them",
        })?;
        Ok(said(&read, (self.t3_is_on)()))
    }
}

/// In the words of the stone, but that a day is named: a text may be read later.
fn said(read: &Usage, t3_is_on: bool) -> LiveSaid {
    let Usage {
        date, from, days, ..
    } = read;
    let mut lines: Vec<String> = read
        .sums
        .iter()
        .take(MOST)
        .map(|sum| {
            let model = sum.model.as_deref().unwrap_or("a model not named");
            let (today, days) = read.words_of_sum(sum);
            let (today, days) = (today.said, days.said);
            format!(
                "{}, {model}: {today} on {date}; {days} in {DAYS} days",
                sum.agent_name
            )
        })
        .collect();
    if read.sums.len() > MOST {
        let more = counted(read.sums.len() - MOST, "more sum");
        lines.push(format!("{more}: sessions.usage lists them all"));
    }
    if !read.sums.is_empty() || days.unrecorded > 0 {
        let answers = counted(days.unrecorded, "answer");
        lines.push(format!("{answers} recorded no tokens"));
    }
    if days.missing > 0 {
        let talks = counted(days.missing, "conversation");
        lines.push(format!(
            "{talks} not wholly on this device: answers may be missing"
        ));
    }
    if let Some(month) = &read.held_from {
        lines.push(format!("this device follows conversations from {month} on"));
    }
    if !read.connected {
        lines.push("not connected to the server: newer answers may be missing".to_owned());
    }
    if t3_is_on {
        lines.push("T3 Code's tokens are not read".to_owned());
    }
    LiveSaid {
        brief: read.brief(),
        sentence: format!(
            "Tokens recorded with the agents' answers: {} on {date}; {} in the {DAYS} days from {from}.",
            read.words(&read.today).said,
            read.words(days).said
        ),
        lines,
    }
}

#[cfg(test)]
#[path = "tokens_tests.rs"]
mod tests;
