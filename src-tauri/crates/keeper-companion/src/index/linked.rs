//! The conversations of the machines the person linked in the companion
//! (AA/AD-11, D-124), beside [`crate::Listing`], which stays this device's.
//!
//! They are asked for only while the person has the list of their other machines
//! switched on, which is to say while keeper holds the credential it needs
//! ([`keeper_ports::companion::ListAccess`]). The server of this device is asked,
//! never another machine, and it has no stream of them: they are polled, gently.
//! One question at a time goes to a machine, and several machines are asked side
//! by side ([`AT_ONCE`]), in a task of its own ([`run`]), so one that does not
//! answer delays neither the others nor this device's rows.
//!
//! - **The links** are read each [`LINKS_EVERY`]: which machines there are, and
//!   whether each answers.
//! - **What goes on** is read each [`LIVE_SEEN`] while a window waits for it,
//!   else each [`LIVE_UNSEEN`].
//! - **The whole list** is read when a machine is met or answers again, when
//!   something stopped going on, and each [`WHOLE_EVERY`].
//!
//! A machine that does not answer keeps the rows it gave, and the time they are
//! from. A row leaves only when a whole list that was not cut lacks it.
//!
//! **Only a list says that a machine answers.** Its link may be well while its
//! list never comes: so the links make a machine silent or expired, and never the
//! reverse. That a link answers again, or is another, is the reason to ask for the
//! list at once; else a machine that gave none is asked ever more rarely.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasher as _, Hasher as _, RandomState};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::stream::FuturesUnordered;
use futures_util::StreamExt as _;
use keeper_companion_api::{
    machine_sentence, others_sentence, LinkedMachineVm, MachineState, OtherMachinesAccess,
    OtherMachinesVm,
};
use keeper_ports::companion::{
    BoxFuture, CompanionError, CompanionServer, LinkState, LinkedThreads, ListAccess, Pending,
    ProjectRecord, ServerLink, ThreadRecord,
};
use tokio::sync::{mpsc, watch, Notify, Semaphore};
use tokio::time::Instant;

use super::run::changed_in;
use crate::{lock, Companion, Connection, Stop};

/// The most machines keeper lists.
pub const MACHINES_MAX: usize = 16;
/// The most rows kept of one.
pub const ROWS_MAX: usize = 400;
/// How many machines are asked at once.
pub const AT_ONCE: usize = 4;
/// How often the links are read.
pub const LINKS_EVERY: Duration = Duration::from_secs(60);
/// How often what goes on is read while a window waits for a change.
pub const LIVE_SEEN: Duration = Duration::from_secs(20);
/// And while none does.
pub const LIVE_UNSEEN: Duration = Duration::from_secs(60);
/// How often the whole list is read when nothing asks for it sooner.
pub const WHOLE_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often a machine that gives no list is asked for it all the same; its
/// link, read each minute, says sooner that it answers again.
pub const AGAIN: Duration = Duration::from_secs(5 * 60);
/// The pauses after a list that did not come though the link answers, one after
/// another; the last stays.
pub const PAUSES: [Duration; 3] = [Duration::from_secs(60), Duration::from_secs(2 * 60), AGAIN];
/// A row nobody confirmed for this long is told with its age, whatever kept
/// keeper from asking: its access, a computer that slept.
pub const STALE: Duration = Duration::from_secs(5 * 60);
/// How long after a window last waited it is taken to be there still: between
/// two waits it is not.
const SEEN_FOR: Duration = Duration::from_secs(30);
/// The pause after the companion itself did not answer.
const PAUSE: Duration = Duration::from_secs(30);
/// How often keeper's access is asked for again once that was refused: each time
/// may run the companion's command line.
pub const ASK_AGAIN: Duration = Duration::from_secs(10 * 60);

/// Whether the list of the other machines is shown, and why not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Access {
    /// The person did not ask for it.
    #[default]
    Off,
    On,
    /// They took keeper's access back in the companion.
    TakenBack,
    /// The companion answers in a way keeper does not read.
    Unreadable,
}

/// A subagent's conversation: it has no row, and speaks for the one it works for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Child {
    of: String,
    waits: bool,
}

/// What is known of one linked machine.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Machine {
    label: String,
    /// How it stands, as a page says it: it answers once it gave a list.
    state: LinkState,
    /// What its link says of it, which is not the same.
    link: LinkState,
    /// When its link runs out: another time is another link, or a renewed one.
    expires_at_ms: Option<u64>,
    /// Stable serial assigned when this machine entry was inserted; changes
    /// only on removal and reinsertion, not on ordinary expiry refreshes.
    inserted: u64,
    /// Rises whenever its link state or expiry changes so a late reply from
    /// before an expiry cannot overwrite the expired state (Core-S3).
    generation: u64,
    projects: BTreeMap<String, ProjectRecord>,
    /// Its rows as it gave them, no subagent's among them.
    threads: BTreeMap<String, ThreadRecord>,
    children: BTreeMap<String, Child>,
    /// The conversations in which something went on when it was last asked.
    went_on: BTreeSet<String>,
    /// Whether `threads` is all there is.
    complete: bool,
}

impl Machine {
    fn new(link: ServerLink, serial: u64) -> Self {
        Self {
            label: link.label,
            state: link.state,
            link: link.state,
            expires_at_ms: link.expires_at_ms,
            inserted: serial,
            generation: serial,
            projects: BTreeMap::new(),
            threads: BTreeMap::new(),
            children: BTreeMap::new(),
            went_on: BTreeSet::new(),
            complete: true,
        }
    }

    /// The conversation `child` works for in the end.
    fn root<'a>(&'a self, child: &'a Child) -> &'a str {
        let mut of = child.of.as_str();
        // A subagent of a subagent; one that leads back to itself ends too.
        for _ in 0..8 {
            match self.children.get(of) {
                Some(over) => of = &over.of,
                None => break,
            }
        }
        of
    }

    /// Take `list`; whether something stopped going on, which only a whole list
    /// tells the end of.
    fn take(&mut self, list: LinkedThreads, live: bool) -> bool {
        // A subagent's end changes no row, and a whole list names none of them.
        let ids: BTreeSet<String> = list
            .threads
            .iter()
            .filter(|row| row.active && row.subagent_of.is_none())
            .map(|row| row.id.clone())
            .collect();
        let mut rows = BTreeMap::new();
        let mut children = BTreeMap::new();
        for row in list.threads {
            match &row.subagent_of {
                Some(of) => {
                    let (of, waits) = (of.clone(), row.pending.is_some());
                    children.insert(row.id, Child { of, waits });
                }
                None => {
                    rows.insert(row.id.clone(), row);
                }
            }
        }
        let mut stopped = false;
        if live {
            // One not named in a list that was cut may still go on.
            stopped = list.complete && !self.went_on.is_subset(&ids);
            self.children = children;
            self.threads.extend(rows);
            if list.complete {
                // Whatever became of one it does not name, nothing goes on in it: a
                // whole list that is cut would never tell.
                for row in self
                    .threads
                    .values_mut()
                    .filter(|row| !ids.contains(&row.id))
                {
                    row.active = false;
                    row.pending = None;
                }
            }
        } else {
            if list.complete {
                self.threads = rows;
            } else {
                self.threads.extend(rows);
            }
            self.complete = list.complete;
            self.projects = list
                .projects
                .into_iter()
                .map(|project| (project.id.clone(), project))
                .collect();
        }
        self.went_on = ids;
        self.cut();
        self.state = LinkState::Answers;
        stopped
    }

    /// Keep the newest [`ROWS_MAX`] rows, breaking timestamp ties by id so a
    /// newer conversation is never evicted ahead of a cutoff tie (Core-M4).
    fn cut(&mut self) {
        if self.threads.len() <= ROWS_MAX {
            return;
        }
        let mut order: Vec<(u64, String)> = self
            .threads
            .values()
            .map(|row| (row.updated_at_ms, row.id.clone()))
            .collect();
        order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let keep: BTreeSet<String> = order.into_iter().take(ROWS_MAX).map(|(_, id)| id).collect();
        self.threads.retain(|id, _| keep.contains(id));
        self.complete = false;
    }
}

/// One conversation of another machine, as a page takes it.
pub(super) struct LinkedRow {
    pub row: ThreadRecord,
    pub project: Option<ProjectRecord>,
    pub subagents: u32,
}

/// A machine as a page names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Named {
    pub label: String,
    /// When its rows are from, once it does not answer for them.
    pub old_ms: Option<u64>,
}

#[derive(Default)]
struct Machines {
    /// Rises whenever all is forgotten: an answer to an older question is dropped.
    epoch: u64,
    /// Monotonic serial allocated on every machine insertion and link standing
    /// change so removal and reinsertion within an epoch never reuse a serial.
    next_generation: u64,
    access: Access,
    /// How many machines the list leaves out while it is not [`Access::On`].
    left_out: u32,
    of: BTreeMap<String, Machine>,
    /// When each gave a list last.
    heard: BTreeMap<String, u64>,
}

impl Machines {
    fn fresh_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.next_generation
    }
}

/// Snapshot of a linked machine's current standing for its polling worker.
#[derive(Clone, Copy)]
struct Standing {
    state: LinkState,
    link: LinkState,
    expires_at_ms: Option<u64>,
    generation: u64,
    inserted: u64,
}

/// What the index knows of the linked machines.
pub struct Linked {
    machines: Mutex<Machines>,
    /// The person turned the list on or off.
    pressed: watch::Sender<()>,
    /// The links were read, and something of them is another.
    links: watch::Sender<()>,
    /// The links are to be read now.
    look: Notify,
    /// When a window last waited for a change of these rows.
    seen: watch::Sender<Option<Instant>>,
}

impl Default for Linked {
    fn default() -> Self {
        Self {
            machines: Mutex::default(),
            pressed: watch::Sender::new(()),
            links: watch::Sender::new(()),
            look: Notify::new(),
            seen: watch::Sender::new(None),
        }
    }
}

impl Linked {
    fn machines(&self) -> MutexGuard<'_, Machines> {
        lock(&self.machines)
    }

    /// The person turned the list on or off: the run looks at what holds now.
    pub(crate) fn pressed(&self) {
        self.pressed.send_replace(());
    }

    /// A window waits for a change of these rows, or did until now.
    pub(super) fn seen(&self) {
        self.seen.send_replace(Some(Instant::now()));
    }

    /// Forget every machine; whether there was anything.
    pub(crate) fn forget(&self) -> bool {
        let mut machines = self.machines();
        let had = machines.access != Access::Off || !machines.of.is_empty();
        *machines = Machines {
            epoch: machines.epoch + 1,
            next_generation: machines.next_generation,
            ..Machines::default()
        };
        had
    }

    fn epoch(&self) -> u64 {
        self.machines().epoch
    }

    /// Say why there is no list, and how many machines are left out; whether it
    /// is news.
    fn no_list(&self, access: Access, left_out: u32) -> bool {
        let mut machines = self.machines();
        let news =
            machines.access != access || machines.left_out != left_out || !machines.of.is_empty();
        *machines = Machines {
            epoch: machines.epoch,
            next_generation: machines.next_generation,
            access,
            left_out,
            ..Machines::default()
        };
        news
    }

    /// Take the links as the companion names them; whether a page shows another
    /// thing for it.
    fn take_links(&self, epoch: u64, links: Vec<ServerLink>) -> bool {
        let mut machines = self.machines();
        if machines.epoch != epoch {
            return false;
        }
        let mut news = machines.access != Access::On;
        machines.access = Access::On;
        machines.left_out = 0;
        let links = links.into_iter().take(MACHINES_MAX);
        let mut of = BTreeMap::new();
        for link in links {
            let id = link.environment_id.clone();
            let existing = machines.of.remove(&id);
            let machine = match existing {
                None => {
                    news = true;
                    let generation = machines.fresh_generation();
                    Machine::new(link, generation)
                }
                Some(mut had) => {
                    // One that gave no list is not well again by its link alone.
                    let state = match link.state {
                        LinkState::Answers => had.state,
                        other => other,
                    };
                    if had.link != link.state || had.expires_at_ms != link.expires_at_ms {
                        had.generation = machines.fresh_generation();
                    }
                    news |= had.state != state || had.label != link.label;
                    had.state = state;
                    had.link = link.state;
                    had.label = link.label;
                    had.expires_at_ms = link.expires_at_ms;
                    had
                }
            };
            of.insert(id, machine);
        }
        news |= !machines.of.is_empty();
        machines.of = of;
        let Machines { of, heard, .. } = &mut *machines;
        heard.retain(|id, _| of.contains_key(id));
        news
    }

    /// How a machine stands: as shown, by its link, which link that is, its
    /// link generation, and its insertion identity.
    fn standing(&self, id: &str) -> Option<Standing> {
        let machines = self.machines();
        let machine = machines.of.get(id)?;
        Some(Standing {
            state: machine.state,
            link: machine.link,
            expires_at_ms: machine.expires_at_ms,
            generation: machine.generation,
            inserted: machine.inserted,
        })
    }

    fn ids(&self) -> Vec<String> {
        self.machines().of.keys().cloned().collect()
    }

    /// Whether a poll for `(epoch, generation, id)` still matches the current
    /// non-expired link entry.
    fn still_current(&self, epoch: u64, generation: u64, id: &str) -> bool {
        let machines = self.machines();
        machines.epoch == epoch
            && machines
                .of
                .get(id)
                .is_some_and(|m| m.generation == generation && m.link != LinkState::Expired)
    }

    /// A machine gave no list; `Some(news)` when applied, `None` when ignored as
    /// stale from an earlier link generation or an expired link.
    fn set_state(&self, epoch: u64, generation: u64, id: &str, state: LinkState) -> Option<bool> {
        let mut machines = self.machines();
        if machines.epoch != epoch {
            return None;
        }
        let machine = machines.of.get_mut(id)?;
        if machine.generation != generation || machine.link == LinkState::Expired {
            return None;
        }
        Some(std::mem::replace(&mut machine.state, state) != state)
    }

    /// Take a machine's list: `Some((news, stopped))` when applied, `None` when
    /// ignored as stale from an earlier link generation or an expired link.
    fn take(
        &self,
        epoch: u64,
        generation: u64,
        id: &str,
        list: LinkedThreads,
        live: bool,
        now_ms: u64,
    ) -> Option<(bool, bool)> {
        let mut machines = self.machines();
        if machines.epoch != epoch {
            return None;
        }
        let machine = machines.of.get_mut(id)?;
        if machine.generation != generation || machine.link == LinkState::Expired {
            return None;
        }
        let before = machine.clone();
        let stopped = machine.take(list, live);
        let news = *machine != before;
        machines.heard.insert(id.to_owned(), now_ms);
        Some((news, stopped))
    }

    /// Every row of every machine: `f` is given the environment, what the machine
    /// is called, and the row.
    pub(super) fn rows(&self, now_ms: u64) -> Vec<(String, Named, Vec<LinkedRow>)> {
        let machines = self.machines();
        let stale_ms = u64::try_from(STALE.as_millis()).unwrap_or(u64::MAX);
        machines
            .of
            .iter()
            .map(|(id, machine)| {
                let mut subagents: HashMap<&str, u32> = HashMap::new();
                let mut waiting: BTreeSet<&str> = BTreeSet::new();
                for child in machine.children.values() {
                    let root = machine.root(child);
                    let count = subagents.entry(root).or_default();
                    *count = count.saturating_add(1);
                    if child.waits {
                        waiting.insert(root);
                    }
                }
                let rows = machine
                    .threads
                    .values()
                    .map(|row| {
                        let mut row = row.clone();
                        // What a subagent waits for is asked of the person in the
                        // conversation it works for.
                        if waiting.contains(row.id.as_str()) {
                            row.pending.get_or_insert(Pending::Unsaid);
                        }
                        LinkedRow {
                            project: machine.projects.get(&row.project_id).cloned(),
                            subagents: subagents.get(row.id.as_str()).copied().unwrap_or(0),
                            row,
                        }
                    })
                    .collect();
                let heard_ms = machines.heard.get(id).copied().unwrap_or_default();
                let old = machine.state != LinkState::Answers
                    || now_ms.saturating_sub(heard_ms) > stale_ms;
                let named = Named {
                    label: machine.label.clone(),
                    old_ms: old.then_some(heard_ms),
                };
                (id.clone(), named, rows)
            })
            .collect()
    }

    /// The machines as a page names them, and whether they are shown at all.
    pub(super) fn vm(&self, companion: &Companion) -> (OtherMachinesVm, Vec<LinkedMachineVm>) {
        let machines = self.machines();
        let (access, unreadable) = match machines.access {
            Access::Off => (OtherMachinesAccess::Off, false),
            Access::TakenBack => (OtherMachinesAccess::TakenBack, false),
            Access::On => (OtherMachinesAccess::On, false),
            Access::Unreadable => (OtherMachinesAccess::On, true),
        };
        let others = OtherMachinesVm {
            access,
            sentence: others_sentence(access, unreadable, machines.left_out),
        };
        let mut listed: Vec<LinkedMachineVm> = machines
            .of
            .iter()
            .map(|(id, machine)| {
                let state = state_vm(machine.state);
                let label = companion.clean(&machine.label);
                LinkedMachineVm {
                    environment_id: id.clone(),
                    state,
                    heard_at_ms: machines.heard.get(id).copied(),
                    complete: machine.complete,
                    sentence: machine_sentence(state, &label),
                    label,
                }
            })
            .collect();
        listed.sort_by(|a, b| (&a.label, &a.environment_id).cmp(&(&b.label, &b.environment_id)));
        (others, listed)
    }
}

fn state_vm(state: LinkState) -> MachineState {
    match state {
        LinkState::Answers => MachineState::Answers,
        LinkState::Silent => MachineState::Silent,
        LinkState::Expired => MachineState::Expired,
        LinkState::Refused => MachineState::Refused,
        LinkState::TooOld => MachineState::TooOld,
    }
}

/// `period`, and up to a tenth of it more: machines and keepers that began
/// together do not ask together for ever.
fn about(period: Duration) -> Duration {
    let more = RandomState::new().build_hasher().finish() % 100;
    period + period / 1000 * u32::try_from(more).unwrap_or(0)
}

/// Ask the server one thing; `None` once the switch is off.
async fn asked<'a, T>(
    companion: &'a Companion,
    call: impl FnOnce(&'a dyn CompanionServer) -> BoxFuture<'a, Result<T, CompanionError>>,
) -> Option<Result<T, CompanionError>> {
    let server = companion.server().ok()?;
    companion.until_off(call(server.as_ref())).await.ok()
}

fn slot(companion: &Companion) -> &Linked {
    &companion.index().linked
}

fn moved(companion: &Companion, news: bool) {
    if news {
        companion.notices().moved();
    }
}

/// Keep the linked machines' rows until `stop`, while keeper is connected and
/// the person has their list switched on.
pub async fn run(companion: Arc<Companion>, mut stop: Stop) {
    let companion: &Companion = &companion;
    let mut connection = companion.notices().connection();
    let mut pressed = slot(companion).pressed.subscribe();
    loop {
        let connected = *connection.borrow_and_update() != Connection::Disconnected;
        pressed.mark_unchanged();
        let work = async {
            if connected {
                follow(companion).await;
            } else {
                moved(companion, slot(companion).forget());
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            () = stop.wait() => return,
            () = changed_in(&mut connection) => {}
            () = changed_in(&mut pressed) => {}
            () = work => {}
        }
    }
}

/// One look at whether the list is shown, and while it is the machines' rows.
/// It never ends without having waited for something.
async fn follow(companion: &Companion) {
    loop {
        // Asked for before the switch is read: no write falls between.
        let changed = companion.lent.switch.changed();
        if companion.switched_on() {
            break;
        }
        changed.await;
    }
    let linked = slot(companion);
    let (access, expires_at_ms) = match asked(companion, |server| server.list_access()).await {
        None => return,
        Some(Ok(ListAccess::Holds { expires_at_ms })) => (Access::On, expires_at_ms),
        Some(Ok(ListAccess::None)) => (Access::Off, 0),
        Some(Ok(ListAccess::Revoked)) => (Access::TakenBack, 0),
        // Nothing is known of it now: what was read stands, with its age.
        Some(Err(CompanionError::Refused(_))) => {
            return tokio::time::sleep(about(ASK_AGAIN)).await;
        }
        Some(Err(_)) => return tokio::time::sleep(PAUSE).await,
    };
    if access != Access::On {
        // How many there are keeper may know without it.
        let names = asked(companion, |server| server.other_machines()).await;
        let left_out = names.and_then(Result::ok).unwrap_or(0);
        moved(companion, linked.no_list(access, left_out));
        return tokio::time::sleep(about(AGAIN)).await;
    }
    let epoch = linked.epoch();
    let at_once = Semaphore::new(AT_ONCE);
    let (met, mut to_follow) = mpsc::unbounded_channel();
    let mut looking = pin!(look(companion, epoch, met, expires_at_ms));
    let mut followed = BTreeSet::new();
    let mut each = FuturesUnordered::new();
    loop {
        tokio::select! {
            () = &mut looking => return,
            Some(id) = to_follow.recv() => {
                if followed.insert(String::clone(&id)) {
                    each.push(one(companion, epoch, id, &at_once));
                }
            }
            Some(id) = each.next(), if !each.is_empty() => {
                followed.remove(&id);
            }
        }
    }
}

/// How early before expiry healthy polling revisits `list_access` to renew
/// the list credential without waiting for a restart or Settings visit (Core-S2).
const RENEW_WITHIN_MS: u64 = 3 * 24 * 60 * 60 * 1000;

/// Read the links again and again, and say which machines are `met`. It ends
/// once keeper has no access to the list any more.
async fn look(
    companion: &Companion,
    epoch: u64,
    met: mpsc::UnboundedSender<String>,
    mut expires_at_ms: u64,
) {
    let linked = slot(companion);
    loop {
        if expires_at_ms <= companion.now_ms().saturating_add(RENEW_WITHIN_MS) {
            match asked(companion, |server| server.list_access()).await {
                None | Some(Ok(ListAccess::None | ListAccess::Revoked)) => return,
                Some(Ok(ListAccess::Holds {
                    expires_at_ms: next,
                })) => {
                    expires_at_ms = next;
                }
                Some(Err(_)) => {}
            }
        }
        let pause = match asked(companion, |server| server.links()).await {
            None => return,
            Some(Ok(links)) => {
                let news = linked.take_links(epoch, links);
                linked.links.send_replace(());
                moved(companion, news);
                for id in linked.ids() {
                    // The one who hears it lives as long as this.
                    let _ = met.send(id);
                }
                LINKS_EVERY
            }
            Some(Err(CompanionError::Revoked | CompanionError::NotConnected)) => {
                let held = asked(companion, |server| server.list_access()).await;
                if matches!(
                    held,
                    Some(Ok(ListAccess::None | ListAccess::Revoked)) | None
                ) {
                    return;
                }
                LINKS_EVERY
            }
            Some(Err(CompanionError::Protocol | CompanionError::Refused(_))) => {
                tracing::info!("companion: the list of the linked machines could not be read");
                moved(companion, linked.no_list(Access::Unreadable, 0));
                AGAIN
            }
            // The companion of this device does not answer.
            Some(Err(_)) => PAUSE,
        };
        tokio::select! {
            () = tokio::time::sleep(about(pause)) => {}
            () = linked.look.notified() => {}
        }
    }
}

/// Keep the rows of the machine `id` for as long as it is linked; its id then.
async fn one(companion: &Companion, epoch: u64, id: String, at_once: &Semaphore) -> String {
    let linked = slot(companion);
    let mut links = linked.links.subscribe();
    let mut seen = linked.seen.subscribe();
    let begun = Instant::now();
    // When it was last asked, when its whole list is due, and before when it is not
    // asked at all.
    let mut tried: Option<Instant> = None;
    let (mut whole_at, mut not_before) = (begun, begun);
    // How many lists in a row did not come.
    let mut failures = 0_usize;
    let mut was: Option<(LinkState, Option<u64>)> = None;
    let mut seen_inserted: Option<u64> = None;
    loop {
        links.mark_unchanged();
        let window = *seen.borrow_and_update();
        let Some(Standing {
            state,
            link,
            expires_at_ms,
            generation,
            inserted,
        }) = linked.standing(&id)
        else {
            return id;
        };
        let now = Instant::now();
        // A reinserted machine starts with empty threads and projects: reset the
        // local schedule so it never inherits live-only polling from before removal.
        if seen_inserted.is_some_and(|prev| prev != inserted) {
            tried = None;
            failures = 0;
            (whole_at, not_before) = (now, now);
            was = None;
        }
        seen_inserted = Some(inserted);
        // It answers again, or was linked anew: the list says whether it is well.
        let again = link == LinkState::Answers
            && was.is_some_and(|(was, link_was)| {
                was != link || (state != LinkState::Answers && link_was != expires_at_ms)
            });
        was = Some((link, expires_at_ms));
        if again {
            failures = 0;
            (whole_at, not_before) = (now, now);
        }
        let well = state == LinkState::Answers && failures == 0;
        let due = match link {
            // Only the person mends it, and the links say when they did.
            LinkState::Expired => None,
            LinkState::Answers if well => {
                let watched = window.is_some_and(|at| now.duration_since(at) < SEEN_FOR);
                let live = if watched { LIVE_SEEN } else { LIVE_UNSEEN };
                let due = tried.map_or(now, |tried| whole_at.min(tried + live));
                Some(due.max(not_before))
            }
            LinkState::Answers => Some(not_before),
            _ => Some(*tried.get_or_insert(now) + AGAIN),
        };
        let wait = async {
            match due {
                Some(due) => tokio::time::sleep_until(due).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = changed_in(&mut links) => continue,
            () = changed_in(&mut seen), if well => continue,
            () = wait => {}
        }
        // An error is a semaphore that was closed, which nobody does.
        let Ok(_turn) = at_once.acquire().await else {
            return id;
        };
        // Recheck standing after waiting for a permit: the link may have expired
        // or rotated while queued (Core-S3).
        let Some(after_permit) = linked.standing(&id) else {
            return id;
        };
        if after_permit.link == LinkState::Expired
            || after_permit.generation != generation
            || after_permit.inserted != inserted
        {
            continue;
        }
        let live = well && tried.is_some() && Instant::now() < whole_at;
        let environment = id.as_str();
        let answer = asked(companion, |server| server.linked_threads(environment, live)).await;
        let now = Instant::now();
        let error = match answer {
            None => return id,
            Some(Ok(list)) => {
                match linked.take(epoch, generation, &id, list, live, companion.now_ms()) {
                    Some((news, stopped)) => {
                        tried = Some(now);
                        failures = 0;
                        if !live {
                            whole_at = now + about(WHOLE_EVERY);
                        } else if stopped {
                            whole_at = now;
                        }
                        moved(companion, news);
                    }
                    None => {
                        // Discarded stale reply: leave `tried` and `failures`
                        // untouched, and force a fresh full list if a full poll
                        // was discarded (Core-S3).
                        if !live {
                            whole_at = now;
                        }
                    }
                }
                continue;
            }
            Some(Err(error)) => error,
        };
        if !linked.still_current(epoch, generation, &id) {
            continue;
        }
        if matches!(
            error,
            CompanionError::Revoked | CompanionError::NotConnected
        ) {
            linked.look.notify_one();
        }
        // While this device's companion is followed a list that does not end is the
        // machine's; else it says nothing of it.
        let here = companion.listing(|listing| listing.live());
        let Some(state) = state_of(&error, here) else {
            tried = Some(now);
            not_before = now + LINKS_EVERY;
            continue;
        };
        // One call that was refused may be a passing thing, and is no advice.
        if state == LinkState::TooOld && failures == 0 {
            if !linked.still_current(epoch, generation, &id) {
                continue;
            }
            tried = Some(now);
            failures = 1;
            not_before = now + about(PAUSES[0]);
            continue;
        }
        tracing::info!(?state, "companion: a linked machine gave no list");
        let Some(news) = linked.set_state(epoch, generation, &id, state) else {
            continue;
        };
        tried = Some(now);
        failures += 1;
        let pause = match state {
            LinkState::Silent | LinkState::TooOld => PAUSES[(failures - 1).min(PAUSES.len() - 1)],
            _ => AGAIN,
        };
        not_before = now + about(pause);
        moved(companion, news);
    }
}

/// What a list that did not come says of the machine; `None` where it says
/// something of this device's companion alone, which is well when `here`.
fn state_of(error: &CompanionError, here: bool) -> Option<LinkState> {
    match error {
        CompanionError::PeerUnreachable => Some(LinkState::Silent),
        // It took longer than keeper waits.
        CompanionError::Unreachable if here => Some(LinkState::Silent),
        CompanionError::LinkExpired => Some(LinkState::Expired),
        CompanionError::LinkRefused | CompanionError::LinkNotPaired => Some(LinkState::Refused),
        CompanionError::LinkTooOld | CompanionError::Protocol | CompanionError::Refused(_) => {
            Some(LinkState::TooOld)
        }
        _ => None,
    }
}

#[cfg(test)]
mod cut_tests {
    use super::*;

    /// Core-M4: a timestamp tie at the 400-row cutoff must never evict a newer
    /// row whose id sorts last.
    #[test]
    fn cutoff_tie_never_evicts_a_newer_conversation() {
        let make_row = |id: String, updated_at_ms: u64| ThreadRecord {
            id,
            updated_at_ms,
            ..ThreadRecord::default()
        };
        let mut rows = Vec::with_capacity(ROWS_MAX + 1);
        for i in 0..(ROWS_MAX - 1) {
            rows.push(make_row(format!("z-{i:04}"), 200));
        }
        rows.push(make_row("a-tie-1".to_owned(), 100));
        rows.push(make_row("a-tie-2".to_owned(), 100));
        let mut machine = Machine::new(
            ServerLink {
                environment_id: "birch".to_owned(),
                label: "birch".to_owned(),
                state: LinkState::Answers,
                expires_at_ms: None,
            },
            1,
        );
        machine.take(
            LinkedThreads {
                threads: rows,
                projects: Vec::new(),
                complete: true,
            },
            false,
        );
        assert_eq!(machine.threads.len(), ROWS_MAX);
        for i in 0..(ROWS_MAX - 1) {
            assert!(
                machine.threads.contains_key(&format!("z-{i:04}")),
                "newer row z-{i:04} was evicted"
            );
        }
    }
}
