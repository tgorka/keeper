//! What the drives of this device follow outside keeper, and how the runs of it
//! go (D-88): the one source both modes ask, the embedded app's `connections_*`
//! commands and `keeperd`'s window stream and calls of the same names.
//!
//! It finds the domains, who the person is in them and their jobs; what is
//! shown, what is written and every sentence is [`keeper_settings::connections`]'s.
//! As with a home document, only keeper's own windows reach it: no operation of
//! the catalogue changes a connection, starts a run of one or chooses for one.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike as _, Months};
use keeper_jobs::queue::EntryState;
use keeper_jobs::{Jobs, Outcome, SubmitRequest, PAGE_VARIABLE};
use keeper_jobs_api::command::JobInput;
use keeper_jobs_api::model::RunsOn;
use keeper_ports::{LinkState, Replica, Unit};
use keeper_settings::connections::{
    ask_refusal, asked_params, change, is_saving, origin, read, refused_before, refused_since, Ask,
    ConnectionChange, ConnectionOriginVm, ConnectionRefusedVm, ConnectionVm, ConnectionsVm, Known,
    Run,
};
use keeper_settings_api::connections::{choices, Choice, Keep, CAPABILITY, JOB_KIND, MAX_ATTEMPTS};

use crate::left_out::Held;
use crate::{lock, sessions, Hq};
use keeper_notes::frontmatter::{FieldValue, Frontmatter};

const NOT_HERE: &str =
    "This drive's settings are not on this device yet. They come with its next sync.";
const NOT_WRITTEN: &str = "Not saved. keeper could not write it on this device.";

/// How long a change waits for the server's word on it, and how often it looks.
const ANSWER: Duration = Duration::from_secs(3);
const LOOK: Duration = Duration::from_millis(100);

/// How long [`follow`] waits after a change before it reads, as for the home.
const SETTLE: Duration = Duration::from_millis(500);
/// The longest it goes without reading, whatever the clock of a run says.
const LONGEST: Duration = Duration::from_secs(3_600);

fn now_ms() -> u64 {
    u64::try_from(sessions::now_ms()).unwrap_or(0)
}

/// When the pages of jobs [`Jobs::pages`] names at `now` begin: with the month
/// before this one, of UTC.
fn pages_begin_ms(now: u64) -> Option<u64> {
    let at = DateTime::from_timestamp_millis(i64::try_from(now).ok()?)?;
    let first = at.date_naive().with_day(1)?;
    let before = first.checked_sub_months(Months::new(1))?;
    u64::try_from(before.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis()).ok()
}

/// Ask `replica` for a page of jobs, once for as long as it is open: asking is a
/// round of the network, and a page the server does not give would be asked for
/// again by the very change its refusal makes. What was granted once stays asked
/// for in the replica's own file.
fn ask_for_page(replica: &Arc<dyn Replica>, page: &str) {
    static ASKED: Mutex<Vec<(Weak<dyn Replica>, String)>> = Mutex::new(Vec::new());
    let mut asked = lock(&ASKED);
    asked.retain(|(open, _)| open.strong_count() > 0);
    let mine = Arc::as_ptr(replica).cast::<()>();
    if asked
        .iter()
        .any(|(open, asked)| open.as_ptr().cast::<()>() == mine && asked == page)
    {
        return;
    }
    asked.push((Arc::downgrade(replica), page.to_owned()));
    // The replica's own thread answers, which may be in a round.
    drop(asked);
    if let Err(error) = replica.subscribe(Unit::of(PAGE_VARIABLE, page)) {
        tracing::info!(page, %error, "a domain's runs are not subscribed");
        lock(&ASKED).retain(|(open, asked)| open.as_ptr().cast::<()>() != mine || asked != page);
    }
}

/// Held while a run of a drive of `domain` is asked for.
fn asking(domain: &str) -> Arc<Mutex<()>> {
    static ASKING: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    Arc::clone(lock(&ASKING).entry(domain.to_owned()).or_default())
}

/// A domain's runs as this device knows them.
struct Seen {
    runs: Option<Vec<Run>>,
    since_ms: Option<u64>,
    asks: Vec<Ask>,
}

impl Seen {
    fn known(&self) -> Known<'_> {
        Known {
            runs: self.runs.as_deref(),
            since_ms: self.since_ms,
            asks: &self.asks,
        }
    }
}

impl Hq {
    /// Every drive's connections, the person's own drive first and the general
    /// one last, and when that changes by the clock alone. Blocking: it reads
    /// replica files, and sends a run that was asked for and still waits.
    #[must_use]
    pub fn connections(&self) -> (ConnectionsVm, Option<u64>) {
        let now = now_ms();
        let mut turn: Option<u64> = None;
        let mut drives = Vec::new();
        for held in self.domains_held(None) {
            let seen = self.runs_seen(&held, now);
            let read = held.with(|target| read(target, &held.display_name, seen.known(), now));
            match read {
                Ok((mut vm, next)) => {
                    if vm.fixed.is_none() && !held.is_here() {
                        vm.fixed = Some(NOT_HERE.to_owned());
                    }
                    turn = turn.into_iter().chain(next).min();
                    drives.push(vm);
                }
                Err(error) => {
                    let domain = &held.source.database;
                    tracing::warn!(%domain, %error, "a drive's connections could not be read");
                }
            }
        }
        (ConnectionsVm::of(drives), turn)
    }

    /// The person makes `one` in `domain`: why it was not made, or `None` where
    /// it was or waits for the link. Blocking: it waits a moment for the server.
    #[must_use]
    pub fn change_connection(
        &self,
        domain: &str,
        one: &ConnectionChange,
    ) -> Option<ConnectionRefusedVm> {
        let Some(held) = self.domains_held(Some(domain)).pop() else {
            return Some(ConnectionRefusedVm::of(
                "This drive is no longer on this device.",
            ));
        };
        if !held.is_here() && !held.removed {
            return Some(ConnectionRefusedVm::of(NOT_HERE));
        }
        let (before, made) = {
            let _one = lock(&self.publishing);
            if !self.waiting_write_allowed(
                &held.source.database,
                &held.source.actor,
                &held.source.replica,
            ) {
                return Some(ConnectionRefusedVm::of(
                    "This drive is no longer on this device.",
                ));
            }
            held.with(|target| {
                let before = refused_before(target);
                (before, change(target, one, sessions::now_ms()))
            })
        };
        // What waits for the link is in no row that would say so.
        self.tell_connections();
        match made {
            Ok(None) => {}
            Ok(refused) => return refused,
            Err(error) => {
                tracing::warn!(domain, %error, "a connection was not written");
                return Some(ConnectionRefusedVm::of(NOT_WRITTEN));
            }
        }
        let began = Instant::now();
        while held.with(|target| is_saving(target, one.name())) && began.elapsed() < ANSWER {
            std::thread::sleep(LOOK);
        }
        // What stood refused before is no word on this one, which may only wait.
        let refused = before
            .and_then(|before| held.with(|target| refused_since(target, one.name(), &before)));
        refused
            .ok()
            .flatten()
            .map(|sentence| ConnectionRefusedVm::of(&sentence))
    }

    /// The person asks for a run of the connection `name` of `domain` now: why
    /// there is none, or `None` once it is asked for, or waits to be. Blocking.
    #[must_use]
    pub fn sync_connection(&self, domain: &str, name: &str) -> Option<String> {
        self.ask_for_run(domain, name, None, |connection| {
            connection.runs.as_ref()?.ask_off.clone()
        })
    }

    /// The person keeps one text of the conflict of the file `entry_id`, which the
    /// connection `name` of `domain` is in: why nothing was sent, or `None` once a
    /// run that names it was asked for, or waits to be. No file is written here:
    /// the runner does it (D-95). A run under way is no reason to wait with it, for
    /// it began without knowing. Blocking.
    #[must_use]
    pub fn keep_side(
        &self,
        domain: &str,
        name: &str,
        entry_id: &str,
        keep: Keep,
    ) -> Option<String> {
        let choice = Choice {
            entry_id: entry_id.to_owned(),
            keep,
        };
        self.ask_for_run(domain, name, Some(&choice), |connection| {
            // Without the drive's runs nobody here knows of a conflict.
            let found = connection
                .runs
                .as_ref()
                .and_then(|runs| runs.found.as_ref());
            let mut conflicts = found.into_iter().flat_map(|found| &found.conflicts);
            let conflict = conflicts.find(|one| one.entry_id.as_deref() == Some(entry_id));
            let settle = conflict.and_then(|one| one.settle.as_ref());
            match settle {
                None => Some("This conflict is over: no run names it any more.".to_owned()),
                Some(settle) if settle.chosen.is_some() => {
                    Some("One of the two was chosen already.".to_owned())
                }
                Some(settle) if !settle.keeps.contains(&keep) => {
                    Some("The runner takes no choice for this file.".to_owned())
                }
                Some(_) => None,
            }
        })
    }

    /// Where the file `entry_id` of `domain` is from, and the conflict it is in;
    /// `None` where it is of its drive alone, and while that cannot be read. `text`
    /// is the file's own, whose head may say it. Blocking.
    #[must_use]
    pub fn connection_origin(
        &self,
        domain: &str,
        entry_id: &str,
        text: Option<&str>,
    ) -> Option<ConnectionOriginVm> {
        let held = self.domains_held(Some(domain)).pop()?;
        let now = now_ms();
        let seen = self.runs_seen(&held, now);
        let head = text.and_then(googles_address);
        let found =
            held.with(|target| origin(target, seen.known(), now, entry_id, head.as_deref()));
        found.unwrap_or_else(|error| {
            tracing::warn!(domain, %error, "where a file is from was not read");
            None
        })
    }

    /// Ask for a run of the connection `name` of `domain`, to do `choice` where
    /// there is one, unless `off` says why not.
    fn ask_for_run(
        &self,
        domain: &str,
        name: &str,
        choice: Option<&Choice>,
        off: impl FnOnce(&ConnectionVm) -> Option<String>,
    ) -> Option<String> {
        // Two presses are one run: the second sees what the first asked for.
        let one = asking(domain);
        let _one = lock(&one);
        let no = |sentence: &str| Some(sentence.to_owned());
        let Some(held) = self.domains_held(Some(domain)).pop() else {
            return no("This drive is no longer on this device.");
        };
        let now = now_ms();
        let seen = self.runs_seen(&held, now);
        let read = held.with(|target| read(target, &held.display_name, seen.known(), now));
        let vm = match read {
            Ok((vm, _)) => vm,
            Err(error) => {
                tracing::warn!(domain, %error, "a connection was not read; no run is asked for");
                return no("keeper could not read this connection on this device.");
            }
        };
        let Some(connection) = vm.connections.into_iter().find(|one| one.name == name) else {
            return no("This connection is not there any more.");
        };
        if let Some(off) = off(&connection) {
            return Some(off);
        }
        let Some(document) = connection.document else {
            return no("This keeper cannot read this connection.");
        };
        let request = SubmitRequest {
            kind: JOB_KIND.to_owned(),
            input: Some(JobInput {
                refs: Vec::new(),
                params: asked_params(name, &document.runner, choice),
            }),
            runs_on: RunsOn::Node(CAPABILITY.to_owned()),
            max_attempts: MAX_ATTEMPTS,
        };
        const NOT_ASKED: &str = "keeper could not ask for a run on this device.";
        let Some(jobs) = self.jobs_of(&held) else {
            return no(NOT_ASKED);
        };
        let sent = jobs.submit(request, now);
        // A run that waits to be sent, and one that was refused, has no row either.
        self.tell_connections();
        match sent {
            Ok(sent) if sent.outcome == Outcome::Refused => {
                Some(ask_refusal(sent.code.as_deref(), &sent.sentence))
            }
            Ok(_) => {
                held.source.replica.sync_now();
                None
            }
            Err(error) => {
                tracing::warn!(domain, %error, "a connection's run was not asked for");
                no(NOT_ASKED)
            }
        }
    }

    /// Have every window that follows the connections read them again.
    fn tell_connections(&self) {
        self.changes
            .send_modify(|tick| *tick = tick.wrapping_add(1));
    }

    /// Send the runs that were asked for while `database` was out of reach, now
    /// that something of it was heard: also with no window that follows them.
    pub(super) fn send_asked_runs(&self, database: &str) {
        let Some(held) = self.domains_held(Some(database)).pop() else {
            return;
        };
        if held.source.replica.state().link != LinkState::Connected {
            return;
        }
        let Some(jobs) = self.jobs_of(&held) else {
            return;
        };
        let waits = jobs
            .submits(JOB_KIND)
            .is_ok_and(|submits| submits.iter().any(|entry| entry.is_pending()));
        if !waits {
            return;
        }
        if let Err(error) = jobs.flush(now_ms()) {
            tracing::info!(database, %error, "a run asked for here was not sent");
        }
        self.tell_connections();
    }

    /// The jobs of a domain, with the queue every reader of them here has.
    fn jobs_of(&self, held: &Held) -> Option<Jobs> {
        let (_, state_dir) = self.files_state(&held.source.database)?;
        // Beside the files state (`<replica>.files`): `<replica>.jobs`.
        let state_dir = state_dir.with_extension("jobs");
        Some(Jobs::new(held.source.clone(), &state_dir))
    }

    fn runs_seen(&self, held: &Held, now: u64) -> Seen {
        let mut seen = Seen {
            runs: None,
            since_ms: None,
            asks: Vec::new(),
        };
        let domain = &held.source.database;
        let Some(jobs) = self.jobs_of(held) else {
            return seen;
        };
        let replica = &held.source.replica;
        let link = replica.state().link;
        let pages = Jobs::pages(domain, now);
        let granted = replica.granted("jobs", PAGE_VARIABLE).unwrap_or_default();
        let missing = pages.iter().filter(|page| !granted.contains(page));
        for page in missing.filter(|_| link != LinkState::Local) {
            ask_for_page(replica, page);
        }
        let asked = |jobs: &Jobs| {
            jobs.submits(JOB_KIND).unwrap_or_else(|error| {
                tracing::info!(%domain, %error, "the runs asked for here could not be read");
                Vec::new()
            })
        };
        let mut submits = asked(&jobs);
        if link == LinkState::Connected && submits.iter().any(|entry| entry.is_pending()) {
            if let Err(error) = jobs.flush(now) {
                tracing::info!(%domain, %error, "a run asked for here was not sent");
            }
            submits = asked(&jobs);
        }
        seen.asks = submits
            .into_iter()
            .filter_map(|entry| {
                let params = entry.params.pointer("/payload/input/params")?;
                let word = |key: &str| Some(params.get(key)?.as_str()?.to_owned());
                Some(Ask {
                    connection: word("connection")?,
                    runner: word("runner")?,
                    at_ms: entry.queued_at_ms,
                    choices: choices(params),
                    refused: (entry.state == EntryState::Refused)
                        .then(|| (entry.code, entry.sentence.unwrap_or_default())),
                })
            })
            .collect();
        // Out of reach, what was heard last is all there is, and is said as that.
        let needed = match link {
            LinkState::Connected => pages.as_slice(),
            _ => &pages[..1],
        };
        if needed.iter().all(|page| granted.contains(page)) {
            let all = pages.iter().all(|page| granted.contains(page));
            seen.since_ms = pages_begin_ms(now).filter(|_| all);
            seen.runs = match jobs.jobs_of(JOB_KIND) {
                Ok(rows) => Some(
                    rows.into_iter()
                        .filter_map(|(job, claim)| Run::of(job, claim))
                        .collect(),
                ),
                Err(error) => {
                    tracing::warn!(%domain, %error, "a domain's runs could not be read");
                    None
                }
            };
        }
        seen
    }
}

/// The address a file's own head names as its original at Google.
fn googles_address(text: &str) -> Option<String> {
    let (head, _) = Frontmatter::parse(text);
    let Some(FieldValue::Map(google)) = head.get("google") else {
        return None;
    };
    google.iter().find_map(|(key, value)| match value {
        FieldValue::Str(url) if key == "url" => Some(url.clone()),
        _ => None,
    })
}

/// Send what `hq`'s drives follow at once, then again whenever it differs from
/// what was sent last, until `send` answers `false`: when a row changes, and when
/// a run becomes due or late with no row that says so.
pub async fn follow(hq: Arc<Hq>, mut send: impl FnMut(&ConnectionsVm) -> bool) {
    let mut changes = hq.changes();
    let mut shown: Option<ConnectionsVm> = None;
    loop {
        // Before the read: a change landing during it is read again.
        changes.borrow_and_update();
        let reading = Arc::clone(&hq);
        let read = tokio::task::spawn_blocking(move || reading.connections()).await;
        let mut wait = LONGEST;
        match read {
            Ok((vm, turn)) => {
                if shown.as_ref() != Some(&vm) {
                    if !send(&vm) {
                        return;
                    }
                    shown = Some(vm);
                }
                if let Some(turn) = turn {
                    // A little after it, whichever way the clocks were rounded.
                    let left = Duration::from_millis(turn.saturating_sub(now_ms()) + 1_000);
                    wait = left.min(LONGEST);
                }
            }
            Err(error) => tracing::warn!(%error, "the drives' connections could not be read"),
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return },
            () = tokio::time::sleep(wait) => {}
        }
        tokio::time::sleep(SETTLE).await;
    }
}
