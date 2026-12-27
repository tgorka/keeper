//! The run that keeps [`crate::Listing`] the server's: a snapshot, then the
//! server's changes, again after every gap; it says what history waits for
//! and raises the revision once per change applied.
//!
//! It follows only while the person has keeper connected
//! ([`crate::Notices::connection`]). Whatever the run waits for, a change of
//! that ends it, and [`Follow::list`] reads the newest value before it asks
//! the server anything.
//!
//! What only the person can mend is not asked for again and again: a server
//! that is not theirs or not of keeper's version, or one whose command line is
//! not there, is looked at once in [`LOOK_AGAIN`], for nobody tells keeper that
//! it was put right. A `companion.status` that finds everything well ends any
//! such wait ([`crate::Notices`]).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use keeper_companion_api::{CompanionReason, ThreadState};
use keeper_ports::companion::{Change, CompanionError, GrantState, ThreadRecord, WatchEvent};
use tokio::sync::watch;
use tokio::time::Instant;

use super::shelf::read_archive;
use super::state::state;
use crate::status::reason_of;
use crate::{Companion, Connection, Fault, Notice, Stop, Subscriber};

/// The first pause before the list is read again after a failure; it doubles
/// up to [`LAST_PAUSE`] and starts again once the server is followed live.
const FIRST_PAUSE: Duration = Duration::from_millis(250);
const LAST_PAUSE: Duration = Duration::from_secs(30);
/// How often a server is looked at again that only the person can put right.
const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// How often keeper's credential is asked for again once it was refused: one
/// may be issued and given back each time.
const ASK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// The longest sleep towards a snooze's end before the clock is read again: a
/// sleep stands still while the device does, and the clock does not.
const READ_CLOCK: Duration = Duration::from_secs(30);

/// What the run does next.
enum Then {
    /// Read the whole list and follow it, as the connection says.
    List,
    /// Read it again after a pause.
    Pause,
    /// Read it again after this long, or once the companion is found well.
    Look(Duration),
    /// Wait until the person connects or disconnects, or the companion is
    /// found well.
    Park,
    /// The switch went off: wait for the stop.
    Off,
    Stop,
}

struct Follow {
    companion: Arc<Companion>,
    connection: watch::Receiver<Connection>,
    notices: Subscriber,
    stop: Stop,
    pause: Duration,
    /// Whether the server refused keeper's credential since it was last known
    /// to hold.
    doubted: bool,
    /// The time up to which the revision was raised for snoozes that ended.
    snoozes_ms: u64,
}

/// Follow the server until `stop`, while the person has keeper connected
/// ([`crate::Notices::connection`]): take its list, apply each change, say what
/// history waits for and raise the revision ([`crate::Notices`]).
pub async fn run(companion: Arc<Companion>, notices: Subscriber, stop: Stop) {
    let mut follow = Follow {
        connection: companion.notices().connection(),
        snoozes_ms: companion.now_ms(),
        companion,
        notices,
        stop,
        pause: FIRST_PAUSE,
        doubted: false,
    };
    let mut then = Then::List;
    loop {
        then = match then {
            Then::List => {
                let then = follow.list().await;
                // Its stream is gone, whatever ended it.
                not_live(&follow.companion, None);
                then
            }
            Then::Pause => {
                let wait = follow.pause;
                follow.pause = (wait * 2).min(LAST_PAUSE);
                follow.idle(Some(Instant::now() + wait)).await
            }
            Then::Look(wait) => follow.idle(Some(Instant::now() + wait)).await,
            Then::Park => follow.idle(None).await,
            Then::Off => follow.off().await,
            Then::Stop => return,
        };
    }
}

impl Follow {
    /// Take the server's list and follow its changes until the stream ends,
    /// or the person connects or disconnects.
    async fn list(&mut self) -> Then {
        let companion = Arc::clone(&self.companion);
        let companion: &Companion = &companion;
        let Ok(server) = companion.server().map(Arc::clone) else {
            return Then::Off;
        };
        let said = *self.connection.borrow_and_update();
        let asks = match said {
            Connection::Disconnected => {
                not_live(companion, Some(CompanionReason::NotConnected));
                return Then::Park;
            }
            // Nobody said, or the server says otherwise: whether keeper holds
            // a credential is the server's to say, and it renews one that ended.
            Connection::Unsaid => true,
            Connection::Connected => self.doubted,
        };
        let refusal_seq_before = companion.neighbours().refusal_seq();
        if asks {
            let held = match self.unless_told(server.check()).await {
                Ok(held) => held,
                Err(then) => return then,
            };
            match held {
                Ok(GrantState::Valid { .. }) => self.doubted = false,
                Ok(GrantState::Revoked) => {
                    not_live(companion, Some(CompanionReason::Revoked));
                    return Then::Park;
                }
                Ok(GrantState::Expired | GrantState::None) => {
                    not_live(companion, Some(CompanionReason::NotConnected));
                    return Then::Park;
                }
                Err(error) => {
                    let reason = reason_of(&error);
                    tracing::info!(
                        ?reason,
                        "companion: keeper's credential could not be checked"
                    );
                    not_live(companion, Some(reason));
                    // One refused may have been issued and given back, or the
                    // secret store did not answer yet.
                    if matches!(error, CompanionError::Refused(_)) {
                        return Then::Look(ASK_AGAIN);
                    }
                    return self.after(Some(&error));
                }
            }
        }
        let snapshot = match self.unless_told(server.snapshot()).await {
            Ok(Ok(snapshot)) => snapshot,
            Ok(Err(error)) => {
                let reason = reason_of(&error);
                tracing::info!(?reason, "companion: the server's list could not be read");
                not_live(companion, Some(reason));
                return self.after(Some(&error));
            }
            Err(then) => return then,
        };
        let now_ms = companion.now_ms();
        let (switched_env, listed_env, live_freshness) = companion.listing(|listing| {
            let switched = !listing.environment().is_empty()
                && listing.environment() != snapshot.environment_id;
            listing.replace(snapshot, now_ms);
            companion.index().renew();
            let env = listing.environment().to_owned();
            let freshness = if switched {
                std::collections::HashMap::new()
            } else {
                listing
                    .threads()
                    .filter(|row| row.subagent_of.is_none())
                    .map(|row| {
                        (
                            row.id.clone(),
                            crate::neighbours::SubjectThreadFreshness::from_record(row, false),
                        )
                    })
                    .collect()
            };
            (switched, env, freshness)
        });
        if switched_env {
            companion.bump_connection_generation();
        } else {
            companion
                .neighbours()
                .reconcile_listing(&listed_env, &live_freshness);
        }
        if !self.stop.told() && companion.switched_on() {
            if asks {
                companion
                    .neighbours()
                    .unfence_if_unchanged(refusal_seq_before);
            } else {
                companion.neighbours().unfence_transient();
            }
        }
        self.snoozes_ms = now_ms;
        companion.notices().say(Notice::Listed);
        companion.notices().moved();

        // Nothing is asked once the switch is off, a watch neither.
        if !companion.switched_on() {
            return Then::Off;
        }
        let mut stream = server.watch(companion.listing(|listing| listing.sequence()));
        let mut lost: Option<CompanionError> = None;
        let mut well = companion.notices().well();
        loop {
            let wake = snooze_ends(companion, &mut self.snoozes_ms);
            tokio::select! {
                biased;
                () = self.stop.wait() => return Then::Stop,
                () = changed_in(&mut self.connection) => return Then::List,
                notice = self.notices.next() => heard(companion, &notice),
                // It is back before the stream's next try.
                () = changed_in(&mut well), if lost.is_some() => return Then::List,
                event = companion.until_off(stream.next()) => match event {
                    Err(_) => return Then::Off,
                    Ok(None) => return self.after(lost.as_ref()),
                    Ok(Some(event)) => match event {
                        WatchEvent::Live { .. } => {
                            lost = None;
                            self.pause = FIRST_PAUSE;
                            companion.index().set_reason(None);
                            let now_ms = companion.now_ms();
                            companion.listing(|listing| listing.set_live(true, now_ms));
                            if !self.stop.told() && companion.switched_on() {
                                companion.neighbours().unfence_transient();
                            }
                            companion.notices().moved();
                        }
                        WatchEvent::Lost(error) => {
                            well.mark_unchanged();
                            let reason = reason_of(&error);
                            tracing::info!(?reason, "companion: the server's changes stopped coming");
                            not_live(companion, Some(reason));
                            lost = Some(error);
                        }
                        // The stream ends next.
                        WatchEvent::Resync => {
                            not_live(companion, None);
                        }
                        // What a change reads of the archive waits on them too.
                        WatchEvent::Changed { sequence, change } => {
                            let applied = changed(companion, sequence, change);
                            if let Err(then) = self.unless_told(applied).await {
                                return then;
                            }
                        }
                    },
                },
                now_ms = wake => {
                    self.snoozes_ms = now_ms;
                    companion.notices().moved();
                }
            }
        }
    }

    /// What `work` answers, dropped unfinished once something else is to be
    /// done: the stop, the person connecting or disconnecting, the switch off.
    async fn unless_told<T>(&mut self, work: impl Future<Output = T>) -> Result<T, Then> {
        tokio::select! {
            biased;
            () = self.stop.wait() => Err(Then::Stop),
            () = changed_in(&mut self.connection) => Err(Then::List),
            done = self.companion.until_off(work) => done.map_err(|_| Then::Off),
        }
    }

    /// What follows a list or a stream that ended for `error`.
    fn after(&mut self, error: Option<&CompanionError>) -> Then {
        match error {
            // Ended, or gone: `check` says which, and renews one that ended.
            Some(CompanionError::NotConnected) => {
                self.doubted = true;
                Then::Pause
            }
            Some(CompanionError::Revoked) => Then::Park,
            Some(error) if error.ends_watch() => Then::Look(LOOK_AGAIN),
            _ => Then::Pause,
        }
    }

    /// Wait without a stream: until `until` or the companion is found well
    /// (then list again), the stop, or the person connecting or
    /// disconnecting. A snooze that ends meanwhile still moves the revision.
    async fn idle(&mut self, until: Option<Instant>) -> Then {
        let companion: &Companion = &self.companion;
        let mut well = companion.notices().well();
        let over = async move {
            match until {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(over);
        loop {
            let wake = snooze_ends(companion, &mut self.snoozes_ms);
            tokio::select! {
                biased;
                () = self.stop.wait() => return Then::Stop,
                () = changed_in(&mut self.connection) => return Then::List,
                notice = self.notices.next() => heard(companion, &notice),
                () = &mut over => return Then::List,
                () = changed_in(&mut well) => return Then::List,
                now_ms = wake => {
                    self.snoozes_ms = now_ms;
                    companion.notices().moved();
                }
            }
        }
    }

    /// The switch went off: the stop follows. Should it come on again first,
    /// list again.
    async fn off(&mut self) -> Then {
        let companion: &Companion = &self.companion;
        loop {
            // Asked for before the switch is read: no write falls between.
            let changed = companion.lent.switch.changed();
            if companion.switched_on() {
                return Then::List;
            }
            tokio::select! {
                biased;
                () = self.stop.wait() => return Then::Stop,
                () = changed => {}
            }
        }
    }
}

/// Resolves once `said` was said again since it was last read: that the person
/// connected or disconnected, or that the companion was found well. It stays
/// there until it is read, however far behind the notices are.
pub(super) async fn changed_in<T>(said: &mut watch::Receiver<T>) {
    if said.changed().await.is_err() {
        // The module's state is gone, and the run with it.
        std::future::pending::<()>().await;
    }
}

/// A row's link changed; or so many notices came that one may have been missed.
fn heard(companion: &Companion, notice: &Notice) {
    if matches!(notice, Notice::Saved { .. } | Notice::Listed) {
        companion.notices().moved();
    }
}

/// The listing is not the server's live state, for `reason` when one is known:
/// pages hear of it once.
fn not_live(companion: &Companion, reason: Option<CompanionReason>) {
    let now_ms = companion.now_ms();
    let was = companion.listing(|listing| {
        let was = listing.live();
        listing.set_live(false, now_ms);
        was
    });
    let news = reason.is_some() && companion.index().set_reason(reason);
    let terminal = reason.filter(|r| {
        matches!(
            r,
            CompanionReason::NotConnected
                | CompanionReason::Revoked
                | CompanionReason::NotYours
                | CompanionReason::WrongVersion
                | CompanionReason::NoCli
                | CompanionReason::Off
                | CompanionReason::Unavailable
        )
    });
    if let Some(reason) = terminal {
        companion.neighbours().fence_and_clear(reason);
        companion.bump_connection_generation();
    } else if was || news || reason.is_some() {
        companion.bump_connection_generation();
        companion.neighbours().invalidate_and_clear();
    }
    if was || news {
        companion.notices().moved();
    }
}

/// Resolves, with the time then, once a snooze that ends after `since_ms` has
/// ended for a conversation that shows it; never while none will. By the
/// clock, not by how long it slept.
fn snooze_ends<'a>(
    companion: &'a Companion,
    since_ms: &mut u64,
) -> impl Future<Output = u64> + use<'a> {
    // A clock set back brings the snoozes after it back too.
    *since_ms = companion.now_ms().min(*since_ms);
    let since_ms = *since_ms;
    let next = companion.listing(|listing| {
        listing
            .threads()
            .filter(|row| row.subagent_of.is_none())
            .filter(|row| state(row, since_ms, false) == ThreadState::Snoozed)
            .filter_map(|row| row.snoozed_until_ms)
            .min()
    });
    async move {
        let Some(until_ms) = next else {
            return std::future::pending().await;
        };
        loop {
            let now_ms = companion.now_ms();
            if now_ms >= until_ms {
                return now_ms;
            }
            let left = Duration::from_millis(until_ms - now_ms);
            tokio::time::sleep(left.min(READ_CLOCK)).await;
        }
    }
}

/// Apply one change: the revision rises once when it was applied, and
/// history hears what it waits for of a conversation (not of a subagent).
async fn changed(companion: &Companion, sequence: u64, change: Change) {
    let id = match &change {
        Change::Row(row) => Some(row.id.clone()),
        Change::RowGone(id) => Some(id.clone()),
        Change::Project(_) | Change::ProjectGone(_) => None,
    };
    let now_ms = companion.now_ms();
    let slot = companion.index();
    let (old, applied) = companion.listing(|listing| {
        // A replay repeats the last change applied too: each sequence once.
        if sequence <= listing.sequence() {
            return (None, false);
        }
        let old = id.as_deref().and_then(|id| listing.thread(id).cloned());
        let past = match &change {
            Change::Row(row) => slot.listed(&row.id),
            Change::RowGone(id) => slot.gone(id, sequence),
            Change::Project(_) | Change::ProjectGone(_) => None,
        };
        let applied = listing.apply(sequence, change.clone(), now_ms);
        (old.or(past), applied)
    });
    if !applied {
        return;
    }
    let root = |row: &ThreadRecord| row.subagent_of.is_none();
    match change {
        Change::Row(row) => {
            let snapshot_changed = old.as_ref().is_none_or(|prev| {
                prev.project_id != row.project_id
                    || prev.updated_at_ms != row.updated_at_ms
                    || prev.active != row.active
                    || prev.finished.as_ref().map(|run| run.id.as_str())
                        != row.finished.as_ref().map(|run| run.id.as_str())
            });
            if snapshot_changed {
                companion
                    .neighbours()
                    .invalidate_thread_changed(&row, now_ms);
            }
            companion.notices().moved();
            if root(&row) {
                said(companion, old.as_ref(), row);
            }
        }
        Change::RowGone(id) => {
            companion.neighbours().invalidate_thread(&id, now_ms);
            // Archived or deleted, or gone from the archive itself: only the
            // archive tells. It may be of no row known here, one settled long
            // ago and not read yet.
            let subagent = old.as_ref().is_some_and(|row| !root(row));
            let archived = if subagent {
                None
            } else {
                archived_now(companion, &id).await
            };
            companion.notices().moved();
            if let Some(row) = archived.filter(root) {
                companion.notices().say(Notice::Archived(Box::new(row)));
            }
        }
        Change::Project(_) => {
            companion.neighbours().prune_starts(now_ms);
            companion.neighbours().invalidate_and_clear();
            companion.notices().moved();
            companion.notices().say(Notice::ProjectChanged);
        }
        Change::ProjectGone(_) => {
            companion.neighbours().prune_starts(now_ms);
            companion.neighbours().invalidate_and_clear();
            companion.notices().moved();
        }
    }
}

/// The row `id` of the archive read now; `None` when it is not there, or the
/// archive could not be read, which a page then does first.
async fn archived_now(companion: &Companion, id: &str) -> Option<ThreadRecord> {
    match read_archive(companion).await {
        Ok(()) => companion.index().archived(id),
        Err(fault) => {
            let reason = match fault {
                Fault::Unavailable(reason) => Some(reason),
                _ => None,
            };
            tracing::info!(?reason, "companion: the archive could not be read");
            companion.index().archive_behind();
            companion.neighbours().invalidate_archived();
            None
        }
    }
}

/// What history waits for in a conversation's new row.
fn said(companion: &Companion, old: Option<&ThreadRecord>, row: Box<ThreadRecord>) {
    let before = old.and_then(|old| old.finished.as_ref()).map(|run| &run.id);
    if let Some(run) = row.finished.as_ref().filter(|run| before != Some(&run.id)) {
        companion.notices().say(Notice::RunEnded {
            thread: row.clone(),
            run: run.clone(),
        });
    }
    if row.settled && !old.is_some_and(|old| old.settled) {
        companion.notices().say(Notice::Settled(row));
    }
}
