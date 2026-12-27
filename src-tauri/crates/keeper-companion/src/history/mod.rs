//! History (CO/AD-13): `companion.keep`, `companion.save` and the task that
//! writes a conversation into its project's session folder when one of its
//! runs ends, when it is settled or archived, and after a start or a gap for
//! what ended meanwhile.
//!
//! One conversation is written at a time (the gate of [`Slot`]), and one at
//! most once in [`PAUSE`]. A write is consent first ([`consent`]), then the
//! transcript's pages through [`Companion::ask`], then the markdown
//! ([`render`]), then the disk off the runtime's workers ([`place`] over
//! [`file`]). What it wrote is remembered per conversation
//! ([`Companion::remembered`]): a file whose bytes are not those is someone's
//! edit, and keeper goes on in a next part instead. A write and what is
//! remembered of it are one piece of work, which holds the gate: once begun
//! it ends, whatever becomes of who waits for it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, SecondsFormat};
use keeper_companion_api::{CompanionReason, CompanionStatusVm, KeepInput, SaveInput, SavedVm};
use keeper_link_api::{Link, Resource};
use keeper_ports::companion::{
    about_subject_is_unredacted, is_forbidden_subject_escape, is_valid_subject_node_id,
    parse_about_subject_line, Consent, Cursor, DriveFacts, Message, ProjectRecord, Role,
    StoreError, ThreadRecord, Written, ABOUT_SUBJECT_MAX_BYTES,
};
use tokio::sync::OwnedMutexGuard;
use tokio::time::Instant;

use crate::health::Stopped;
use crate::status::PROTOCOL;
use crate::{lock, Companion, Fault, Notice, Stop, Subscriber};

pub mod consent;
pub mod file;
pub mod place;
pub mod render;

/// How long after a run ends its conversation is written, and the least time
/// between two writes of one conversation.
pub const PAUSE: Duration = Duration::from_secs(5);

/// The most pages of one listing or transcript read, and the most bytes of
/// one transcript: what the server sends at once, whole. A transcript past
/// either is refused, never cut.
const PAGES_MAX: usize = 10_000;
const TRANSCRIPT_MAX: usize = 64 * 1024 * 1024;
/// The settled conversations asked for in one page, the most it gives.
const OLDER_PAGE: u32 = 50;
/// How often a text is looked at again for a secret before it is withheld.
const LOOKS: usize = 8;

/// A conversation waiting to be written.
struct Due {
    when: Instant,
    /// Older first among those due together.
    updated_ms: u64,
    thread: ThreadRecord,
}

/// History's own state: it outlives a new composition of the module. What it
/// remembers across restarts is [`Companion::remembered`]'s.
#[derive(Default)]
pub struct Slot {
    /// One conversation at a time: held until its write and its record are
    /// both done, by a write that outlives its run too.
    gate: Arc<tokio::sync::Mutex<()>>,
    /// When each conversation was last written, in this run.
    last: Mutex<HashMap<String, Instant>>,
    /// Each conversation's [`State`] as of its last write, or of a write that
    /// found nothing to do, in this run: a catch-up passes it by while the
    /// server's row says the same.
    seen: Mutex<HashMap<String, State>>,
    /// The server's sequence at which a catch-up read what its list leaves
    /// out, in this run: until that moves, or a write fails, it is not read
    /// again.
    swept: Mutex<Option<u64>>,
    due: Mutex<Vec<Due>>,
    #[cfg(test)]
    hooks: Mutex<file::Hooks>,
}

/// What of a conversation's row a write depends on: when it last changed, and
/// whether it is settled and archived.
type State = (u64, bool, bool);

fn state(thread: &ThreadRecord) -> State {
    let archived = thread.archived_at_ms.is_some();
    (thread.updated_at_ms, thread.settled, archived)
}

impl Slot {
    /// Write `thread` at `when`, or sooner when it is due sooner already.
    fn schedule(&self, thread: ThreadRecord, when: Instant) {
        if thread.subagent_of.is_some() {
            return;
        }
        let mut due = lock(&self.due);
        match due.iter_mut().find(|due| due.thread.id == thread.id) {
            Some(waiting) => {
                waiting.when = waiting.when.min(when);
                waiting.updated_ms = thread.updated_at_ms;
                waiting.thread = thread;
            }
            None => due.push(Due {
                when,
                updated_ms: thread.updated_at_ms,
                thread,
            }),
        }
    }

    /// When the next conversation is due.
    fn next_due(&self) -> Option<Instant> {
        lock(&self.due).iter().map(|due| due.when).min()
    }

    /// The conversation due first by `now`, the oldest among equals.
    fn take_due(&self, now: Instant) -> Option<ThreadRecord> {
        let mut due = lock(&self.due);
        let first = due
            .iter()
            .enumerate()
            .filter(|(_, due)| due.when <= now)
            .min_by_key(|(_, due)| (due.when, due.updated_ms))
            .map(|(at, _)| at)?;
        Some(due.swap_remove(first).thread)
    }

    /// How long until `thread_id` may be written again; `None` when it may now.
    fn wait_for(&self, thread_id: &str) -> Option<Duration> {
        let last = *lock(&self.last).get(thread_id)?;
        let free = last + PAUSE;
        let now = Instant::now();
        (free > now).then(|| free - now)
    }

    fn wrote(&self, thread_id: &str) {
        lock(&self.last).insert(thread_id.to_owned(), Instant::now());
    }

    fn seen(&self, thread: &ThreadRecord) {
        lock(&self.seen).insert(thread.id.clone(), state(thread));
    }

    /// Whether `thread` is as it was when keeper last wrote or looked.
    fn unchanged(&self, thread: &ThreadRecord) -> bool {
        lock(&self.seen).get(&thread.id) == Some(&state(thread))
    }

    fn hooks(&self) -> file::Hooks {
        #[cfg(test)]
        return lock(&self.hooks).clone();
        #[cfg(not(test))]
        file::Hooks::default()
    }

    /// What the disk does in a test from now on.
    #[cfg(test)]
    pub(crate) fn set_hooks(&self, hooks: file::Hooks) {
        *lock(&self.hooks) = hooks;
    }
}

/// Write what the notices name until `stop`, and at each
/// [`crate::Notice::Listed`] what ended unseen; say what stops it
/// ([`crate::Health`]).
pub async fn run(companion: Arc<Companion>, mut notices: Subscriber, mut stop: Stop) {
    let slot = companion.history();
    loop {
        let next = slot.next_due();
        let wake = async move {
            match next {
                Some(when) => tokio::time::sleep_until(when).await,
                None => std::future::pending().await,
            }
        };
        let work = tokio::select! {
            biased;
            () = stop.wait() => break,
            notice = notices.next() => Work::Heard(notice),
            () = wake => Work::Due,
        };
        let done = async {
            match work {
                Work::Heard(notice) => hear(&companion, notice).await,
                Work::Due => {
                    if let Some(thread) = slot.take_due(Instant::now()) {
                        write_due(&companion, thread).await;
                    }
                }
            }
        };
        tokio::select! {
            biased;
            () = stop.wait() => break,
            () = done => {}
        }
    }
    // A write at the disk ends with its record, and the run with it.
    drop(slot.gate.lock().await);
}

enum Work {
    Heard(Notice),
    Due,
}

async fn hear(companion: &Companion, notice: Notice) {
    let slot = companion.history();
    match notice {
        Notice::RunEnded { thread, .. } => slot.schedule(*thread, Instant::now() + PAUSE),
        Notice::Settled(thread) | Notice::Archived(thread) => {
            slot.schedule(*thread, Instant::now())
        }
        Notice::Listed => {
            consent::name_choices(companion).await;
            sweep(companion).await;
        }
        Notice::ProjectChanged => consent::name_choices(companion).await,
        Notice::DrivesChanged => sweep(companion).await,
        Notice::Saved { .. } | Notice::HistoryChanged => {}
    }
}

/// Everything that may have ended unseen and is kept by itself, due now, the
/// oldest first: of the server's list, of the archive, and of the settled
/// conversations older than those listed.
async fn sweep(companion: &Companion) {
    let Ok(environment) = environment(companion).await else {
        return;
    };
    let remembered = companion.remembered();
    let read = blocking(move || {
        let written = remembered.all_written(&environment)?;
        Ok((remembered.consents(&environment)?, written))
    });
    let Ok((choices, written)) = read.await else {
        return;
    };
    let Some(since_ms) = choices.iter().map(|choice| choice.since_ms).min() else {
        return;
    };
    let written: HashMap<String, Written> = written.into_iter().collect();
    let kept = |thread: &ThreadRecord| {
        consent::covering(&choices, &thread.project_id)
            .is_some_and(|choice| consent::by_itself(choice, written.get(&thread.id), thread))
    };
    let slot = companion.history();
    let sequence = companion.listing(|listing| listing.sequence());
    let mut unlisted = Vec::new();
    if *lock(&slot.swept) != Some(sequence) {
        match left_out(companion, since_ms, &mut unlisted).await {
            Ok(()) => *lock(&slot.swept) = Some(sequence),
            // What was read of it is written; the rest is read next time.
            Err(fault) => {
                tracing::debug!(
                    fault = fault.word(),
                    "companion: the archive was not read whole"
                );
            }
        }
    }
    // A conversation going on is written when its run ends; one that never
    // ran has nothing to write.
    let threads: Vec<ThreadRecord> = companion.listing(|listing| {
        unlisted.retain(|thread: &ThreadRecord| listing.thread(&thread.id).is_none());
        let ended = |thread: &&ThreadRecord| !thread.active && thread.finished.is_some();
        listing.threads().filter(ended).cloned().collect()
    });
    let now = Instant::now();
    for thread in threads.into_iter().chain(unlisted) {
        if kept(&thread) && !slot.unchanged(&thread) {
            slot.schedule(thread, now);
        }
    }
}

/// The conversations the server's list leaves out, into `rows`: the archived
/// ones, and those settled since `since_ms`, the first yes. One settled before
/// it did not begin after it.
async fn left_out(
    companion: &Companion,
    since_ms: u64,
    rows: &mut Vec<ThreadRecord>,
) -> Result<(), Fault> {
    let archived = companion.ask(|server| server.archived()).await?;
    know(companion, archived.projects);
    rows.extend(archived.threads);
    older_settled(companion, |page| {
        let last = page.last().and_then(|last| last.settled_at_ms);
        rows.extend(page);
        last.is_none_or(|last| last >= since_ms)
    })
    .await
}

/// Each page of the settled conversations older than those the server lists,
/// newest first, to `each` while it says to go on.
async fn older_settled(
    companion: &Companion,
    mut each: impl FnMut(Vec<ThreadRecord>) -> bool,
) -> Result<(), Fault> {
    if companion.listing(|listing| listing.older_settled()) == 0 {
        return Ok(());
    }
    let (mut from, mut given) = (None, HashSet::new());
    for _ in 0..PAGES_MAX {
        let page = companion
            .ask(|server| server.older_settled(from.take(), OLDER_PAGE))
            .await?;
        know(companion, page.projects);
        let more = each(page.threads);
        match goes_on(page.next, &mut given) {
            Some(next) if more => from = Some(next),
            _ => break,
        }
    }
    Ok(())
}

/// The conversation `id` as the server holds it: of its list, of the archive,
/// or settled before those it lists.
async fn found(companion: &Companion, id: &str) -> Result<ThreadRecord, Fault> {
    if let Some(thread) = companion.listing(|listing| listing.thread(id).cloned()) {
        return Ok(thread);
    }
    let its = |thread: &ThreadRecord| thread.id == id;
    let archived = companion.ask(|server| server.archived()).await?;
    know(companion, archived.projects);
    if let Some(thread) = archived.threads.into_iter().find(its) {
        return Ok(thread);
    }
    let mut thread = None;
    older_settled(companion, |page| {
        thread = page.into_iter().find(its);
        thread.is_none()
    })
    .await?;
    thread.ok_or(Fault::UnknownThread)
}

/// The cursor to read on from: one given before would only give the same
/// again, and is the end.
fn goes_on(next: Option<Cursor>, given: &mut HashSet<Cursor>) -> Option<Cursor> {
    next.filter(|next| given.insert(next.clone()))
}

/// Know the projects of `projects` the server's list does not name: of those
/// it does, it has the newer.
fn know(companion: &Companion, mut projects: Vec<ProjectRecord>) {
    companion.listing(|listing| {
        projects.retain(|project| listing.project(&project.id).is_none());
        listing.add_projects(projects);
    });
}

/// Write `thread`, now or once its pause has passed.
async fn write_due(companion: &Companion, thread: ThreadRecord) {
    let slot = companion.history();
    // The gate first: a `save` holding it may have just written this one.
    let gate = Arc::clone(&slot.gate).lock_owned().await;
    if let Some(wait) = slot.wait_for(&thread.id) {
        slot.schedule(thread, Instant::now() + wait);
        return;
    }
    // The row as the server lists it now, when it still does.
    let thread = companion
        .listing(|listing| listing.thread(&thread.id).cloned())
        .unwrap_or(thread);
    if let Err(fault) = save_thread(companion, thread, false, gate).await {
        tracing::debug!(
            fault = fault.word(),
            "companion: a conversation was not written"
        );
        *lock(&slot.swept) = None;
    }
}

/// The server's home, found when it was not yet, and speaking keeper's
/// protocol.
pub(crate) async fn environment(companion: &Companion) -> Result<String, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    if let Some(environment) = companion.environment() {
        return Ok(environment);
    }
    let facts = companion.probe().await?;
    if facts.protocol != PROTOCOL {
        return Err(Fault::Unavailable(CompanionReason::WrongVersion));
    }
    Ok(facts.environment_id)
}

/// What history remembers, read or written off the runtime's workers.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, Fault> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => {
            tracing::warn!(%error, "companion: what history remembers did not answer");
            Err(Fault::Unavailable(CompanionReason::Disk))
        }
        Err(_) => Err(Fault::Unavailable(CompanionReason::Disk)),
    }
}

/// The run ended: empty [`Slot`] of what was read of the server.
pub fn stopped(companion: &Companion) {
    let slot = companion.history();
    lock(&slot.due).clear();
    lock(&slot.last).clear();
    lock(&slot.seen).clear();
    *lock(&slot.swept) = None;
}

/// `companion.keep` (`decide`): which projects' conversations are kept, and
/// in which drive.
pub async fn keep(companion: &Companion, input: KeepInput) -> Result<CompanionStatusVm, Fault> {
    consent::keep(companion, input).await
}

/// `companion.save` (`decide`): write one conversation to its session now,
/// one begun before the person's yes included.
pub async fn save(companion: &Companion, input: SaveInput) -> Result<SavedVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let id = input.thread_id;
    if id.trim().is_empty() {
        return Err(Fault::Invalid {
            field: "threadId",
            detail: "names no conversation".to_owned(),
        });
    }
    companion.only_here(input.environment_id.as_deref())?;
    environment(companion).await?;
    let thread = found(companion, &id).await?;
    if thread.subagent_of.is_some() {
        return Err(Fault::Invalid {
            field: "threadId",
            detail: "a subagent's conversation is kept with the one it works for".to_owned(),
        });
    }
    let slot = companion.history();
    let gate = loop {
        let gate = Arc::clone(&slot.gate).lock_owned().await;
        match slot.wait_for(&id) {
            None => break gate,
            Some(wait) => {
                drop(gate);
                tokio::time::sleep(wait).await;
            }
        }
    };
    save_thread(companion, thread, true, gate).await?;
    companion
        .saved(&id)
        .map(|saved| SavedVm { saved })
        .ok_or(Fault::Unavailable(CompanionReason::Disk))
}

/// Local time of `ms`.
pub(crate) fn local(ms: u64) -> DateTime<Local> {
    let utc = i64::try_from(ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or_default();
    utc.with_timezone(&Local)
}

fn rfc3339(ms: u64) -> String {
    local(ms).to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// `text` in the `shape` it is written in, with every secret the redactor
/// knows taken out, and how many. The redactor reads it with what is not drawn
/// gone, as it stands and without its escapes, and reads what was shaped
/// again, since that may put a secret together: until nothing is found and
/// the shape is the text. One that never comes to that is withheld.
fn clean(companion: &Companion, text: &str, shape: impl Fn(&str) -> String) -> (String, u32) {
    let mut text = render::normal(text);
    let mut found = 0_u32;
    for _ in 0..LOOKS {
        let standing = companion.redact(&text);
        let drawn = companion.redact(&render::unescaped(&standing.text));
        let count = standing.count.saturating_add(drawn.count);
        let shaped = shape(if drawn.count > 0 {
            &drawn.text
        } else {
            &standing.text
        });
        if count == 0 && shaped == text {
            return (text, found);
        }
        found = found.saturating_add(count);
        text = shaped;
    }
    tracing::warn!("companion: a text was withheld from a conversation's file");
    (shape("(withheld by keeper)"), found)
}

/// Every message of the conversation `thread_id`, in order.
async fn transcript(companion: &Companion, thread_id: &str) -> Result<Vec<Message>, Fault> {
    let mut messages: Vec<Message> = Vec::new();
    let (mut from, mut given) = (None, HashSet::new());
    let mut size = 0_usize;
    for _ in 0..PAGES_MAX {
        let page = companion
            .ask(|server| server.transcript(thread_id, from.take()))
            .await?;
        // Another's words would be kept under this one's name and yes.
        if page.thread_id != thread_id {
            return Err(Fault::Refused(
                "The companion server answered with another conversation.".to_owned(),
            ));
        }
        size += page
            .messages
            .iter()
            .map(|message| message.text.len() + size_of::<Message>())
            .sum::<usize>();
        if size > TRANSCRIPT_MAX {
            break;
        }
        messages.extend(page.messages);
        match goes_on(page.next, &mut given) {
            Some(next) => from = Some(next),
            None => return Ok(messages),
        }
    }
    Err(Fault::Refused(
        "The conversation is too long to keep.".to_owned(),
    ))
}

/// A drive that is not open yet: nobody has looked whether its sessions folder is
/// kept here, so nothing is said against it. What was to be written is due again
/// once this device's drives change ([`Notice::DrivesChanged`]).
fn not_open() -> Fault {
    Fault::Refused(
        "keeper is still opening the drive this is kept in. Try again in a moment.".to_owned(),
    )
}

/// Why a write that had begun wrote nothing.
enum Unwritten {
    Stopped(Stopped),
    /// The drive was closed meanwhile, and is being opened again.
    Opening,
    /// The person's choice is another one by now.
    Unchosen,
}

/// Write `thread` to its session, when a choice covers it: `explicit` is the
/// person asking for this one, begun before their yes or not. It says what
/// it did ([`Notice::Saved`], [`Notice::HistoryChanged`]) and what stops it
/// ([`crate::Health`]). `gate` is held until the disk is done.
async fn save_thread(
    companion: &Companion,
    thread: ThreadRecord,
    explicit: bool,
    gate: OwnedMutexGuard<()>,
) -> Result<(), Fault> {
    if thread.subagent_of.is_some() {
        return Ok(());
    }
    let environment = environment(companion).await?;
    let remembered = companion.remembered();
    let (env, id) = (environment.clone(), thread.id.clone());
    let (choices, written) =
        blocking(move || Ok((remembered.consents(&env)?, remembered.written(&env, &id)?))).await?;
    let Some(choice) = consent::covering(&choices, &thread.project_id).cloned() else {
        // Not kept, and nobody asked: that is no failure.
        return if explicit {
            Err(Fault::Unavailable(CompanionReason::NoConsent))
        } else {
            Ok(())
        };
    };
    if !explicit && !consent::by_itself(&choice, written.as_ref(), &thread) {
        return Ok(());
    }
    // A file in another drive than the one chosen now is not gone on from.
    let written = written.filter(|written| written.drive == choice.drive);
    let stop = |why: Stopped| {
        if companion.health().stopped(&choice.drive, why) {
            companion.notices().say(Notice::HistoryChanged);
        }
        Fault::Unavailable(why.reason())
    };
    let drives = companion.drives();
    let wanted = choice.drive.clone();
    let looked = tokio::task::spawn_blocking(move || {
        let drive = drives.drive(&wanted);
        let opening = drive.is_none() && drives.opening(&wanted);
        (drive, opening)
    });
    let drive = match looked.await {
        Ok((Some(drive), _)) => drive,
        Ok((None, true)) => return Err(not_open()),
        _ => return Err(stop(Stopped::ZoneNotKept)),
    };
    if !consent::same_readers(&drive, &choice.readers) {
        return Err(stop(Stopped::ReadersChanged));
    }
    if drive.root.is_none() || drive.sessions.is_none() {
        return Err(stop(Stopped::ZoneNotKept));
    }

    let messages = transcript(companion, &thread.id).await?;
    if messages.iter().all(|message| message.inherited) {
        // Nothing was said yet: no file, and no session made for it.
        companion.history().seen(&thread);
        return if explicit {
            Err(Fault::Refused(
                "The conversation has no messages to keep yet.".to_owned(),
            ))
        } else {
            Ok(())
        };
    }
    let stale = consent::stale(&choices, &drive);
    let job = place::Job {
        hooks: companion.history().hooks(),
        asked: explicit,
        yes_ms: choice.since_ms,
        ..job(companion, &environment, &thread, drive, written, &messages)
    };
    let remembered = companion.remembered();
    let (id, project, chosen) = (thread.id.clone(), thread.project_id.clone(), choice.clone());
    let outcome = tokio::task::spawn_blocking(move || {
        let _gate = gate;
        let outcome = write(&*remembered, &environment, &project, &chosen, &job)?;
        let kept = match &outcome {
            place::Outcome::Wrote(written) => Some(written.clone()),
            // Asked for under this yes, it is kept from now on.
            place::Outcome::Unchanged => job.written.clone().map(|written| Written {
                yes_ms: job.yes_ms,
                ..written
            }),
        };
        if let Some(kept) = kept.filter(|kept| job.written.as_ref() != Some(kept)) {
            remembered
                .put_written(&environment, &id, &kept)
                .map_err(|error| {
                    tracing::warn!(%error, "companion: what was written could not be remembered");
                    Unwritten::Stopped(Stopped::Disk)
                })?;
        }
        Ok(outcome)
    })
    .await
    .unwrap_or(Err(Unwritten::Stopped(Stopped::Disk)));
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(Unwritten::Stopped(why)) => return Err(stop(why)),
        Err(Unwritten::Opening) => return Err(not_open()),
        Err(Unwritten::Unchosen) => return Err(Fault::Unavailable(CompanionReason::NoConsent)),
    };
    companion.history().seen(&thread);
    if matches!(outcome, place::Outcome::Wrote(_)) {
        companion.history().wrote(&thread.id);
        companion.notices().say(Notice::Saved {
            thread_id: thread.id.clone(),
        });
    }
    // The drive is written into; whether another choice for it waits for the
    // person is not this one's to say.
    let news = if stale {
        companion
            .health()
            .stopped(&choice.drive, Stopped::ReadersChanged)
    } else {
        companion.health().well(&choice.drive)
    };
    if news {
        companion.notices().say(Notice::HistoryChanged);
    }
    Ok(())
}

/// [`place::write`], once what the person chose and saw is looked at again: a
/// long conversation takes a while to read.
fn write(
    remembered: &dyn keeper_ports::companion::History,
    environment: &str,
    project: &str,
    chosen: &Consent,
    job: &place::Job,
) -> Result<place::Outcome, Unwritten> {
    let choices = remembered.consents(environment).map_err(|error| {
        tracing::warn!(%error, "companion: what the person chose to keep could not be read");
        Unwritten::Stopped(Stopped::Disk)
    })?;
    if !consent::covering(&choices, project).is_some_and(|now| now.is(chosen)) {
        return Err(Unwritten::Unchosen);
    }
    match job.drives.drive(&chosen.drive) {
        None if job.drives.opening(&chosen.drive) => Err(Unwritten::Opening),
        None => Err(Unwritten::Stopped(Stopped::ZoneNotKept)),
        Some(drive) if !consent::same_readers(&drive, &chosen.readers) => {
            Err(Unwritten::Stopped(Stopped::ReadersChanged))
        }
        Some(_) => place::write(job).map_err(Unwritten::Stopped),
    }
}

/// Verify that a non-inherited direct-person message's explicit subject URI
/// belongs to `drive_domain`, passes canonical link and redaction invariants,
/// and still matches line 1 of the shaped, redacted `shaped_text` (Story 3.4).
fn verified_entry_subject(
    companion: &Companion,
    drive_domain: &str,
    message: &Message,
    shaped_text: &str,
) -> Option<String> {
    if message.inherited || message.role != Role::Person {
        return None;
    }
    let subject = message.about_subject.as_ref()?;
    if subject.domain != drive_domain {
        return None;
    }
    if subject.uri.len() > ABOUT_SUBJECT_MAX_BYTES
        || is_forbidden_subject_escape(&subject.uri)
        || !is_valid_subject_node_id(&subject.node_id)
    {
        return None;
    }
    let Link::Resource(Resource::Node { domain, node }) =
        keeper_link_api::parse(&subject.uri).ok()?
    else {
        return None;
    };
    if domain != subject.domain
        || node != subject.node_id
        || keeper_link_api::node_link(&domain, &node) != subject.uri
    {
        return None;
    }
    if !about_subject_is_unredacted(subject, companion.lent.redactor.as_ref()) {
        return None;
    }
    // Check BOTH raw unnormalized message text (so `\r`, single `\n`, `\r\n`,
    // or mixed separators cannot be laundered by `render::body` normalization)
    // AND the shaped/redacted text (so redaction cannot mutate the subject line).
    let parsed_raw = parse_about_subject_line(&message.text)?;
    if parsed_raw.raw_uri != subject.uri {
        return None;
    }
    let parsed = parse_about_subject_line(shaped_text)?;
    if parsed.raw_uri != subject.uri {
        return None;
    }
    Some(subject.uri.clone())
}

/// What one write of `thread` needs, every text through the redactor.
fn job(
    companion: &Companion,
    environment: &str,
    thread: &ThreadRecord,
    drive: DriveFacts,
    written: Option<Written>,
    messages: &[Message],
) -> place::Job {
    let mut redacted = 0_u32;
    let mut cleaned = |text: &str, shape: &dyn Fn(&str) -> String| {
        let (text, found) = clean(companion, text, shape);
        redacted = redacted.saturating_add(found);
        text
    };
    let or = |text: String, other: &str| {
        if text.is_empty() {
            other.to_owned()
        } else {
            text
        }
    };
    let title = or(
        cleaned(&thread.title, &render::plain),
        "Untitled conversation",
    );
    let project_name = companion
        .listing(|listing| listing.project(&thread.project_id).map(|p| p.title.clone()))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| thread.project_id.clone());
    let project_title = cleaned(&project_name, &render::plain);
    let project_slug = cleaned(&project_title, &|text| place::slug(text, "project"));
    let title_slug = cleaned(&title, &|text| place::slug(text, "conversation"));
    let model = or(
        cleaned(thread.model.as_deref().unwrap_or_default(), &render::name),
        "Model",
    );
    let inherited = messages.iter().filter(|message| message.inherited).count();
    let entries = messages
        .iter()
        .filter(|message| !message.inherited)
        .map(|message| {
            let (text, mut redacted) = clean(companion, &message.text, render::body);
            let about_subject = verified_entry_subject(companion, &drive.domain, message, &text);
            let attachments = message
                .attachments
                .iter()
                .map(|name| {
                    let (name, found) = clean(companion, name, render::name);
                    redacted = redacted.saturating_add(found);
                    name
                })
                .collect();
            render::Entry {
                id: render::plain(&message.id),
                at: local(message.at_ms).format("%Y-%m-%d %H:%M").to_string(),
                who: match message.role {
                    Role::Person => "You".to_owned(),
                    Role::Model => model.clone(),
                },
                text,
                attachments,
                tool_calls: message.tool_calls,
                redacted,
                about_subject,
            }
        })
        .collect();
    let created = local(thread.created_at_ms);
    let now = local(companion.now_ms());
    let base = |id: String| format!("{}-{title_slug}-{id}", created.format("%Y-%m-%d-%H%M"));
    let state = if thread.archived_at_ms.is_some() {
        "archived"
    } else if thread.settled {
        "settled"
    } else {
        "active"
    };
    place::Job {
        drives: companion.drives(),
        redactor: Arc::clone(&companion.lent.redactor),
        asked: false,
        yes_ms: 0,
        key: crate::settings::project_key(environment, &thread.project_id),
        base: base(place::short_id(&thread.id)),
        base_whole: base(place::whole_id(&thread.id)),
        date: now.format("%Y-%m-%d").to_string(),
        stamp: now.format("%Y-%m-%d-%H%M").to_string(),
        written,
        meta: render::Meta {
            title,
            created: rfc3339(thread.created_at_ms),
            updated: rfc3339(thread.updated_at_ms),
            project_slug: project_slug.clone(),
            environment: environment.to_owned(),
            project: thread.project_id.clone(),
            thread: thread.id.clone(),
            state,
            generated_at: now.to_rfc3339_opts(SecondsFormat::Secs, false),
            inherited,
            redacted,
        },
        entries,
        project_title,
        project_slug,
        drive,
        hooks: file::Hooks::default(),
    }
}

#[cfg(test)]
mod tests;
