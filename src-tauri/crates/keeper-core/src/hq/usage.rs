//! What the agents of one domain used (graph-modules E05 S4, D-87): the tokens their answers recorded, by
//! agent and model, for today and for the days before it. A day begins at midnight on this device.
//!
//! It reads the domain's replica alone, asks no server and stores nothing. A replica holds only the
//! months of the conversations it follows ([`sessions::plan`]), so beside each sum stands what is not in
//! it: the answers that recorded no tokens, and the conversations that are not wholly here. No sum is a
//! zero in the place of something this device does not know.
//!
//! An answer's `usage` is the sum over its turn's calls of a model, as the agents' runtime writes it. How
//! full a conversation is, is another figure ([`super::context`]).

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use keeper_accounts::DomainsVm;
use keeper_accounts_api::DomainKind;
use keeper_ports::{LinkState, ReplicaError, Source};
use serde_json::{Map, Value};

use super::sessions::{
    directory, int, json, month, opt_text, page_key, previous_month, text, truthy,
};
use super::{live, lock, sessions, Hq};

/// The most days one sum is made of, today among them.
pub const MAX_DAYS: u32 = 31;
/// The largest number a reader of JSON counts exactly.
const MAX_SAFE: u64 = 9_007_199_254_740_991;

/// The person's conversations, each with its row where that is here, and up to when they read it.
const CONVERSATIONS: &str = "SELECT m.session_id AS id, m.read_until AS read_until, \
     s.id AS row_id, s.archived AS archived, s.created_at_ms AS created_at_ms, \
     s.last_activity_ms AS last_activity_ms \
     FROM session_members m LEFT JOIN sessions s ON s.id = m.session_id WHERE m.actor_id = ?1";
/// What agents wrote in them since a time.
const ANSWERS: &str = "SELECT a.session_id AS session_id, a.turn_id AS turn_id, \
     a.metadata AS metadata, a.created_at_ms AS created_at_ms, s.agent_actor AS agent_actor \
     FROM messages a JOIN sessions s ON s.id = a.session_id \
     JOIN session_members m ON m.session_id = a.session_id AND m.actor_id = ?1 \
     WHERE a.role = 'agent' AND a.created_at_ms >= ?2";

/// Tokens a model was given and wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub prompt: u64,
    pub completion: u64,
}

impl Tokens {
    #[must_use]
    pub fn total(self) -> u64 {
        self.prompt.saturating_add(self.completion).min(MAX_SAFE)
    }

    fn add(&mut self, more: Tokens) {
        let sum = |a: u64, b: u64| a.saturating_add(b).min(MAX_SAFE);
        self.prompt = sum(self.prompt, more.prompt);
        self.completion = sum(self.completion, more.completion);
    }
}

/// Some days together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub tokens: Tokens,
    /// Answers that recorded no tokens. They are in no sum.
    pub unrecorded: usize,
    /// Conversations of these days that are not wholly on this device, as an archived one: what was
    /// answered in them may be in no sum.
    pub missing: usize,
}

/// What one agent used of one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sum {
    /// The agent's actor id.
    pub agent: String,
    pub agent_name: String,
    /// As the answers name it; `None` where they name none.
    pub model: Option<String>,
    pub today: Tokens,
    pub days: Tokens,
    /// An answer of this agent's today recorded no tokens, and may have been this model's.
    pub unrecorded_today: bool,
}

/// What a domain's agents used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    /// Today on this device, and the first of the days asked for: `2026-12-23`.
    pub date: String,
    pub from: String,
    pub today: Span,
    pub days: Span,
    /// Whose sum of the days is the largest comes first.
    pub sums: Vec<Sum>,
    /// The oldest month (`YYYY-MM`) of the conversations this device follows.
    pub held_from: Option<String>,
    /// Whether this device is in step with the server; where it is not, newer answers may be missing.
    pub connected: bool,
}

/// Tokens as a person reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    /// `12.3k in, 4.5k out`.
    pub said: String,
    /// The two as one: `16.8k`.
    pub total: String,
}

impl Words {
    fn of(tokens: Tokens, nothing: &str) -> Self {
        match tokens.total() {
            0 => Self {
                said: nothing.to_owned(),
                total: nothing.to_owned(),
            },
            total => Self {
                said: format!(
                    "{} in, {} out",
                    compact(tokens.prompt),
                    compact(tokens.completion)
                ),
                total: compact(total),
            },
        }
    }
}

impl Usage {
    /// What `span` used. Where nothing is counted that is `none` only if nothing may be missing.
    #[must_use]
    pub fn words(&self, span: &Span) -> Words {
        self.words_of(span.tokens, span, span.unrecorded > 0)
    }

    /// What `sum` has of today, by the same rule, and what of the days.
    #[must_use]
    pub fn words_of_sum(&self, sum: &Sum) -> (Words, Words) {
        (
            self.words_of(sum.today, &self.today, sum.unrecorded_today),
            self.words_of(sum.days, &self.days, false),
        )
    }

    fn words_of(&self, tokens: Tokens, span: &Span, unrecorded: bool) -> Words {
        let nothing = if span.missing > 0 || !self.connected {
            "not known"
        } else if unrecorded {
            "not recorded"
        } else {
            "none"
        };
        Words::of(tokens, nothing)
    }

    /// Today in a few words: `16.8k tokens today`.
    #[must_use]
    pub fn brief(&self) -> String {
        let total = self.words(&self.today).total;
        match self.today.tokens.total() {
            0 => format!("{total} today"),
            1 => "1 token today".to_owned(),
            _ => format!("{total} tokens today"),
        }
    }
}

/// Why there is no sum.
#[derive(Debug)]
pub enum Unread {
    /// Which conversations the person has is not on this device yet.
    NotHere,
    Replica(ReplicaError),
}

impl From<ReplicaError> for Unread {
    fn from(error: ReplicaError) -> Self {
        Self::Replica(error)
    }
}

impl Hq {
    /// Whether `domain` is the person's own, by what its server said of it last.
    #[must_use]
    pub fn is_own_domain(&self, domain: &str) -> bool {
        is_own(&lock(&self.inner).domains, domain)
    }
}

fn is_own(view: &DomainsVm, domain: &str) -> bool {
    view.kind_of(domain) == Some(DomainKind::Personal)
}

/// What the agents of `source`'s domain used today and in the `days` that end with it, at most
/// [`MAX_DAYS`]. Blocking: it reads a replica's file.
///
/// # Errors
/// [`Unread`]: it is not known, which is no sum of nothing.
pub fn read(source: &Source, days: u32) -> Result<Usage, Unread> {
    read_at(source, days, &Local::now())
}

fn read_at<Z: TimeZone>(source: &Source, days: u32, now: &DateTime<Z>) -> Result<Usage, Unread> {
    let replica = &source.replica;
    let followed = replica.granted("session_members", "member")?;
    if !followed.contains(&source.actor) {
        return Err(Unread::NotHere);
    }
    let (zone, now_ms) = (now.timezone(), now.timestamp_millis());
    let date = now.date_naive();
    let from = date - TimeDelta::days(i64::from(days.clamp(1, MAX_DAYS)) - 1);
    let (today_ms, from_ms) = (begins(date, &zone), begins(from, &zone));

    let me = Value::from(source.actor.as_str());
    let rows = replica.query(CONVERSATIONS, std::slice::from_ref(&me))?;
    let held: Vec<Conversation> = rows
        .iter()
        .map(|row| Conversation::of(row, from_ms, now_ms))
        .filter(|one| one.last_ms.is_none_or(|last| last >= from_ms))
        .collect();
    let pages: Vec<String> = held.iter().flat_map(|one| one.pages("")).collect();
    let window = sessions::window("messages");
    let (answers, absent) =
        replica.query_covered(ANSWERS, &[me, Value::from(from_ms)], &window, &pages)?;

    let absent: HashSet<String> = absent.into_iter().collect();
    let missing = |since: i64| {
        let first = month(since);
        held.iter()
            .filter(|one| one.last_ms.is_none_or(|last| last >= since))
            .filter(|one| {
                one.months.is_empty() || one.pages(&first).any(|page| absent.contains(&page))
            })
            .count()
    };
    let (mut today, mut all) = (Span::default(), Span::default());
    (today.missing, all.missing) = (missing(today_ms), missing(from_ms));
    let mut sums: BTreeMap<(String, Option<String>), (Tokens, Tokens)> = BTreeMap::new();
    let mut unrecorded_today = HashSet::new();
    for (row, metadata) in closed(&answers) {
        // A clock that runs ahead of this one's writes today too.
        let is_today = int(row, "created_at_ms").is_some_and(|at| at >= today_ms);
        let agent = text(row, "agent_actor").to_owned();
        let Some(tokens) = recorded(&metadata) else {
            all.unrecorded += 1;
            if is_today {
                today.unrecorded += 1;
                unrecorded_today.insert(agent);
            }
            continue;
        };
        let model = metadata.get("model").and_then(Value::as_str);
        let model = model.map(str::trim).filter(|model| !model.is_empty());
        let sum = sums.entry((agent, model.map(str::to_owned))).or_default();
        all.tokens.add(tokens);
        sum.1.add(tokens);
        if is_today {
            today.tokens.add(tokens);
            sum.0.add(tokens);
        }
    }

    let names = directory(source);
    let mut sums: Vec<Sum> = sums
        .into_iter()
        .map(|((agent, model), (today, days))| Sum {
            agent_name: names.get(&agent).unwrap_or(&agent).clone(),
            unrecorded_today: unrecorded_today.contains(&agent),
            agent,
            model,
            today,
            days,
        })
        .collect();
    sums.sort_by_key(|sum| std::cmp::Reverse(sum.days.total()));
    let months = replica.granted("messages", &window.variable)?;
    Ok(Usage {
        date: date.to_string(),
        from: from.to_string(),
        today,
        days: all,
        sums,
        held_from: months
            .iter()
            .filter_map(|page| page.rsplit_once('/').map(|(_, month)| month.to_owned()))
            .min(),
        connected: replica.state().link == LinkState::Connected,
    })
}

/// A conversation of the person's, and what of it the days asked for need.
struct Conversation {
    id: String,
    /// The last that is known to have happened in it; `None` while its row is not here.
    last_ms: Option<i64>,
    /// The months of these days it can have answers of; none where this device follows none of them, as
    /// of an archived one.
    months: Vec<String>,
}

impl Conversation {
    fn of(row: &Map<String, Value>, from_ms: i64, now_ms: i64) -> Self {
        let id = text(row, "id").to_owned();
        if opt_text(row, "row_id").is_none() {
            return Self {
                id,
                last_ms: None,
                months: Vec::new(),
            };
        }
        let created_ms = int(row, "created_at_ms").unwrap_or(0);
        // Only a person's message is an activity of the row's. Up to when they read it tells of an answer.
        let last_ms = ["last_activity_ms", "read_until"]
            .into_iter()
            .filter_map(|column| int(row, column))
            .fold(created_ms, i64::max);
        let (created, last, current) = (month(created_ms), month(last_ms), month(now_ms));
        let mut months = months(from_ms, now_ms);
        months.retain(|month| *month >= created && (*month <= last || *month == current));
        if truthy(row, "archived") {
            months.clear();
        }
        Self {
            id,
            last_ms: Some(last_ms),
            months,
        }
    }

    /// The keys of its pages since the month `first`.
    fn pages<'a>(&'a self, first: &'a str) -> impl Iterator<Item = String> + 'a {
        let months = self
            .months
            .iter()
            .filter(move |month| month.as_str() >= first);
        months.map(|month| page_key(&self.id, month))
    }
}

/// The months from that of `from_ms` to that of `now_ms`.
fn months(from_ms: i64, now_ms: i64) -> Vec<String> {
    let first = month(from_ms);
    let mut months = vec![month(now_ms.max(from_ms))];
    while let Some(before) = months
        .last()
        .filter(|at| **at > first)
        .and_then(|at| previous_month(at))
    {
        months.push(before);
    }
    months
}

/// The answers among what agents wrote, each with its metadata: neither a question to the person, nor what
/// an answer that has since ended began with.
fn closed(rows: &[Map<String, Value>]) -> Vec<(&Map<String, Value>, Value)> {
    let of = |row| (text(row, "session_id"), text(row, "turn_id"));
    let read: Vec<_> = rows
        .iter()
        .map(|row| (row, json(row, "metadata")))
        .collect();
    let ended: HashSet<(&str, &str)> = read
        .iter()
        .filter(|(_, metadata)| live::is_terminal(metadata))
        .map(|(row, _)| of(row))
        .collect();
    read.into_iter()
        .filter(|(_, metadata)| metadata.get("kind").is_none_or(Value::is_null))
        .filter(|(row, metadata)| {
            let turn = of(row);
            live::is_terminal(metadata) || turn.1.is_empty() || !ended.contains(&turn)
        })
        .collect()
}

/// What an answer recorded. Half a figure is none: the sum would say the other half is zero.
fn recorded(metadata: &Value) -> Option<Tokens> {
    let usage = metadata.get("usage")?;
    let number = |key| {
        usage
            .get(key)
            .and_then(Value::as_u64)
            .filter(|n| *n <= MAX_SAFE)
    };
    Some(Tokens {
        prompt: number("prompt_tokens")?,
        completion: number("completion_tokens")?,
    })
}

/// The first moment of `day` in `zone`: midnight, or what comes first where the clocks leave it out.
fn begins<Z: TimeZone>(day: NaiveDate, zone: &Z) -> i64 {
    let midnight = day.and_time(NaiveTime::MIN);
    (0..=96)
        .map(|quarters| midnight + TimeDelta::minutes(15 * quarters))
        .find_map(|at| zone.from_local_datetime(&at).earliest())
        .map_or_else(|| midnight.and_utc(), |at| at.with_timezone(&Utc))
        .timestamp_millis()
}

/// A count of tokens as a person reads it, as in the bar of a conversation: `950`, `5.3k`, `48k`, `1.5M`.
fn compact(n: u64) -> String {
    let wide = u128::from(n);
    // What rounds to a thousand of a unit is one of the next.
    let (unit, suffix) = match wide {
        0..1_000 => return n.to_string(),
        1_000..999_500 => (1_000, "k"),
        999_500..999_500_000 => (1_000_000, "M"),
        _ => (1_000_000_000, "B"),
    };
    let tenths = (wide * 10 + unit / 2) / unit;
    match (tenths / 10, tenths % 10) {
        (whole, tenth) if whole < 100 && tenth > 0 => format!("{whole}.{tenth}{suffix}"),
        (100.., _) => format!("{}{suffix}", (wide + unit / 2) / unit),
        (whole, _) => format!("{whole}{suffix}"),
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
