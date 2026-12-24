//! What the drives of this device follow outside keeper, and how the runs of it
//! go (D-88): the one source both modes ask, the embedded app's `connections_*`
//! commands and `keeperd`'s window stream and calls of the same names.
//!
//! It finds the domains, who the person is in them and their jobs; what is
//! shown, what is written and every sentence is [`keeper_settings::connections`]'s.
//! As with a home document, only keeper's own window reaches it: no operation of
//! the catalogue changes a connection or starts a run of one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_jobs::queue::EntryState;
use keeper_jobs::{Jobs, Outcome, SubmitRequest, PAGE_VARIABLE};
use keeper_jobs_api::command::JobInput;
use keeper_jobs_api::model::RunsOn;
use keeper_ports::{LinkState, Unit};
use keeper_settings::connections::{
    ask_refusal, asked_params, change, is_saving, read, refused_of, Ask, ConnectionChange,
    ConnectionRefusedVm, ConnectionsVm, Known, Run,
};
use keeper_settings_api::connections::{CAPABILITY, JOB_KIND, MAX_ATTEMPTS};

use crate::hq::left_out::Held;
use crate::hq::{lock, sessions, Hq};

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

/// A domain's runs as this device knows them.
struct Seen {
    runs: Option<Vec<Run>>,
    asks: Vec<Ask>,
}

impl Seen {
    fn known(&self) -> Known<'_> {
        Known {
            runs: self.runs.as_deref(),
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
        let made = {
            let _one = lock(&self.publishing);
            held.with(|target| change(target, one, sessions::now_ms()))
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
        held.with(|target| refused_of(target, one.name()))
            .ok()
            .flatten()
            .map(|sentence| ConnectionRefusedVm::of(&sentence))
    }

    /// The person asks for a run of the connection `name` of `domain` now: why
    /// there is none, or `None` once it is asked for, or waits to be. Blocking.
    #[must_use]
    pub fn sync_connection(&self, domain: &str, name: &str) -> Option<String> {
        // Two presses are one run: the second sees what the first asked for.
        static ASKING: Mutex<()> = Mutex::new(());
        let _one = lock(&ASKING);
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
        if let Some(off) = connection.runs.and_then(|runs| runs.ask_off) {
            return Some(off);
        }
        let Some(document) = connection.document else {
            return no("This keeper cannot read this connection.");
        };
        let request = SubmitRequest {
            kind: JOB_KIND.to_owned(),
            input: Some(JobInput {
                refs: Vec::new(),
                params: asked_params(name, &document.runner),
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
            asks: Vec::new(),
        };
        let domain = &held.source.database;
        let Some(jobs) = self.jobs_of(held) else {
            return seen;
        };
        let replica = &held.source.replica;
        let link = replica.state().link;
        let pages = Jobs::pages(domain, now);
        if link != LinkState::Local {
            for page in &pages {
                if let Err(error) = replica.subscribe(Unit::of(PAGE_VARIABLE, page)) {
                    tracing::info!(%domain, %error, "a domain's runs are not subscribed");
                }
            }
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
        let granted = replica.granted("jobs", PAGE_VARIABLE).unwrap_or_default();
        if needed.iter().all(|page| granted.contains(page)) {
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
