//! The Agents window's service on [`Hq`]: the list, opened sessions, their
//! windows, writing, archiving and deciding — every read from the replicas,
//! every write into a session's own database (AD-433). The shell streams
//! what this answers and decides nothing.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::watch;

use crate::approvals::{
    self, card, AgentApprovalVm, AgentDecisionOutcomeVm, Decisions, ShownApprovalVm,
};
use crate::attachments::{self, OpenedBlob};
use crate::drives;
use crate::live::{self, AgentViewPrefsPatch, AgentViewPrefsVm};
use crate::send;
use crate::session_label;
use crate::sessions::{
    self, AgentChoiceVm, AgentDefaultSessionVm, AgentSessionRef, AgentSessionRowVm,
};
use crate::timeline::{self, AgentSessionViewVm, Opened};
use crate::vm::{phase_sentence, HqPhase};
#[cfg(any(test, feature = "test-support"))]
use crate::Inner;
use crate::{lock, sentence, Hq, HqError, LocalOpen};
use keeper_ports::Source;

/// How often the grants units the server revoked are asked for again.
pub const GRANTS_REASK_EVERY: Duration = Duration::from_secs(3600);

/// The shortest wait between two asks [`Hq::recheck_grants`] causes.
pub const GRANTS_RECHECK_AFTER: Duration = Duration::from_secs(60);

/// Every archive fetch's token, so an answer for a view that has moved on
/// is told apart from the one it waits for.
static FETCHES: AtomicU64 = AtomicU64::new(0);

/// The read points being written, so one slow write is not queued twice.
static MARKING: LazyLock<Mutex<HashSet<(String, String)>>> = LazyLock::new(Mutex::default);

/// The view of an opened session from the replica, then — on its own
/// thread, so the view never waits behind the replica's owner and a round
/// it may be in — the person's read point moved up to its newest message.
pub(crate) fn view_now(
    source: &Source,
    session_id: &str,
    opened: &Opened,
    refusals: &HashMap<(String, String), String>,
    now_ms: i64,
) -> Result<AgentSessionViewVm, String> {
    let (view, newest) = timeline::view(source, session_id, opened, refusals, now_ms)?;
    if let (Some(newest), false) = (newest, view.archived) {
        let key = (source.database.clone(), session_id.to_owned());
        if lock(&MARKING).insert(key.clone()) {
            let (writer, marked) = (source.clone(), key.clone());
            let spawned = std::thread::Builder::new()
                .name("hq-read-mark".to_owned())
                .spawn(move || {
                    if let Err(error) = sessions::mark_read(&writer, &marked.1, newest) {
                        tracing::debug!(%error, "an agents session's read point could not be written");
                    }
                    lock(&MARKING).remove(&marked);
                });
            if let Err(error) = spawned {
                tracing::debug!(%error, "an agents session's read point was not written");
                lock(&MARKING).remove(&key);
            }
        }
    }
    Ok(view)
}

/// Opaque guard holding [`Hq`]'s internal mutex during tests simulating slow
/// background discovery on disk.
#[cfg(any(test, feature = "test-support"))]
pub struct HqInnerLockGuard<'a>(#[allow(dead_code)] std::sync::MutexGuard<'a, Inner>);

impl Hq {
    /// Every database this device holds, and who it is in each. Empty until
    /// the device is paired.
    pub fn sources(&self) -> Vec<Source> {
        let inner = lock(&self.inner);
        let Some(pairing) = &inner.pairing else {
            return Vec::new();
        };
        inner
            .dbs
            .iter()
            .map(|db| Source {
                database: db.name.clone(),
                replica: Arc::clone(&db.replica),
                actor: pairing.actor_id.clone(),
                client: pairing.client_id.clone(),
            })
            .collect()
    }

    /// Consistent snapshot of `(server, sources)` under [`Hq`]'s internal lock.
    pub fn server_and_sources(&self) -> (String, Vec<Source>) {
        let inner = lock(&self.inner);
        let server = inner
            .server
            .as_ref()
            .map(|s| s.as_str().to_owned())
            .unwrap_or_default();
        let sources = match &inner.pairing {
            None => Vec::new(),
            Some(pairing) => inner
                .dbs
                .iter()
                .map(|db| Source {
                    database: db.name.clone(),
                    replica: Arc::clone(&db.replica),
                    actor: pairing.actor_id.clone(),
                    client: pairing.client_id.clone(),
                })
                .collect(),
        };
        (server, sources)
    }

    /// Strictly non-blocking snapshot of `(server, sources)` for synchronous
    /// freshness checks. Returns `None` immediately when [`Hq`]'s internal lock
    /// is contended (for example during background discovery scanning disk
    /// directories), without blocking the caller or borrowing watch channels.
    #[must_use]
    pub fn try_server_and_sources(&self) -> Option<(String, Vec<Source>)> {
        let inner = match self.inner.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let server = inner
            .server
            .as_ref()
            .map(|s| s.as_str().to_owned())
            .unwrap_or_default();
        let sources = match &inner.pairing {
            None => Vec::new(),
            Some(pairing) => inner
                .dbs
                .iter()
                .map(|db| Source {
                    database: db.name.clone(),
                    replica: Arc::clone(&db.replica),
                    actor: pairing.actor_id.clone(),
                    client: pairing.client_id.clone(),
                })
                .collect(),
        };
        Some((server, sources))
    }

    /// Tests only (`test-support` feature): hold [`Hq`]'s internal mutex to
    /// simulate slow discovery scanning directories on disk.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn hold_inner_lock_for_test(&self) -> HqInnerLockGuard<'_> {
        HqInnerLockGuard(lock(&self.inner))
    }

    /// Whether the agents server no longer knows this device. Every replica is
    /// then unlinked and stays readable, and its link alone does not tell it
    /// from one of a device that started offline ([`LinkState::Local`]).
    ///
    /// [`LinkState::Local`]: keeper_ports::LinkState::Local
    #[must_use]
    pub fn removed(&self) -> bool {
        lock(&self.inner).authorization.removed
    }

    /// Whether it stays so whatever keeper does: a sign-in that merely lapsed is
    /// refused in the same words and signs in again by itself, and here that was
    /// refused too.
    #[must_use]
    pub fn removed_for_good(&self) -> bool {
        let inner = lock(&self.inner);
        let refused = matches!(
            inner.sign_in.outcome,
            Some(super::signin::Outcome::Refused(_))
        );
        inner.authorization.removed && refused
    }

    /// Why this device has nothing of `database` to read: its copy does not open,
    /// or there is none.
    #[must_use]
    pub fn no_copy(&self, database: &str) -> String {
        self.unopened(database).map_or_else(
            || format!("This device holds no copy of {database}."),
            str::to_owned,
        )
    }

    pub(crate) fn source(&self, database: &str) -> Result<Source, HqError> {
        self.sources()
            .into_iter()
            .find(|source| source.database == database)
            .ok_or_else(|| HqError::Sentence(self.no_copy(database)))
    }

    /// Ticks whenever a replica's rows, a replica or an opened session
    /// change: what every view of this module reads again on.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Ticks whenever only a presence document moved (a tail of an answer
    /// being written), or a `claims`-only renewal landed while at least one
    /// session view is open: what an open session reads again on beside
    /// [`Hq::changes`]. Neither reaches [`Hq::changes`] or the status (except
    /// `claims` while a Tier-4 approval is pending), so anything else that
    /// reads presence (who is online, by `dir:`) must follow this too; the
    /// sessions list does not re-read on it.
    pub fn live_changes(&self) -> watch::Receiver<u64> {
        self.live.subscribe()
    }

    /// Something these views go by changed beside the replicas, as who is signed in to
    /// the account: whoever follows [`Hq::changes`] reads again.
    pub fn look_again(&self) {
        self.touch();
    }

    pub(crate) fn touch(&self) {
        self.changes
            .send_modify(|tick| *tick = tick.wrapping_add(1));
    }

    /// Whether at least one session view is currently open: only open sessions
    /// observe `claims` heartbeats.
    pub(crate) fn has_open_views(&self) -> bool {
        !lock(&self.views).is_empty()
    }

    /// Whether any held database currently holds an unexpired pending Tier-4
    /// approval. Maintained solely by [`Self::follow_windows`] so concurrent
    /// tasks can never overwrite a fresher snapshot out of order.
    pub(crate) fn has_pending_t4(&self) -> bool {
        self.pending_t4.load(Ordering::Acquire)
    }

    /// The Agents window's rows, every held database merged.
    pub fn sessions(&self) -> Vec<AgentSessionRowVm> {
        sessions::list(&self.sources(), sessions::now_ms())
    }

    /// Keep every replica's windows on what its rows and the opened sessions
    /// ask for. Blocking: a window change waits for the replica's owner.
    pub fn reconcile_windows(&self) {
        let now = sessions::now_ms();
        for source in self.sources() {
            let widen: HashMap<String, u32> = lock(&self.views)
                .iter()
                .filter(|(key, _)| key.database == source.database)
                .map(|(key, opened)| (key.session_id.clone(), opened.widen))
                .collect();
            let plan = sessions::plan(
                &sessions::held(&source),
                &widen,
                self.view_prefs().view_mode.shows_thinking(),
                now,
            )
            .into_iter()
            .chain(std::iter::once((
                crate::grants::TABLE,
                crate::grants::units(&source),
            )))
            .collect();
            for (base, units) in sessions::windows(plan) {
                let key = (source.database.clone(), base.variable.clone());
                if lock(&self.windows).get(&key) == Some(&units) {
                    continue;
                }
                match source.replica.set_window(&base, &units) {
                    Ok(()) => {
                        lock(&self.windows).insert(key, units);
                    }
                    Err(error) => {
                        tracing::debug!(database = %source.database, variable = %base.variable, %error, "an agents window could not be set");
                    }
                }
            }
            self.reask_grants_if_due(&source);
        }
    }

    /// Ask the server again for `source`'s revoked grants units
    /// ([`crate::grants::reask_revoked`]) once after the replicas
    /// (re)start, then at most every [`GRANTS_REASK_EVERY`], or sooner when
    /// [`Hq::recheck_grants`] asks: whether an agent serves the person is the
    /// server's registry, which no synced row reflects, so only the server's
    /// own answer can turn it true again.
    fn reask_grants_if_due(&self, source: &Source) {
        let due = {
            let mut asked = lock(&self.grants_asked);
            let due = asked
                .get(&source.database)
                .is_none_or(|at| at.elapsed() >= GRANTS_REASK_EVERY);
            if due {
                asked.insert(source.database.clone(), std::time::Instant::now());
            }
            due
        };
        if !due {
            return;
        }
        if let Err(error) = crate::grants::reask_revoked(source) {
            tracing::debug!(database = %source.database, %error, "the revoked grants units could not be asked for again");
        }
    }

    /// Ask the server again soon for the grants units it revoked, as the
    /// person looks at what grants decide: Settings › Always allowed, an
    /// opened session. Not more than once a [`GRANTS_RECHECK_AFTER`] per
    /// database.
    pub fn recheck_grants(&self) {
        lock(&self.grants_asked).retain(|_, at| at.elapsed() < GRANTS_RECHECK_AFTER);
        self.touch();
    }

    /// Start following the replicas with their windows, once; and wake
    /// every view when the next pending approval or grant expires, since
    /// nothing in the replica changes then.
    pub(crate) fn follow_windows(&self) {
        let mut task = lock(&self.window_task);
        if task.is_some() {
            return;
        }
        let mut changes = self.changes();
        let me = self.me.clone();
        *task = Some(tokio::spawn(async move {
            loop {
                let Some(hq) = me.upgrade() else { return };
                // Mark the current changes generation seen before reading the
                // replicas so any update arriving during the blocking pass
                // triggers a follow-up pass.
                changes.borrow_and_update();
                let done = tokio::task::spawn_blocking(move || {
                    hq.reconcile_windows();
                    let (sources, now) = (hq.sources(), sessions::now_ms());
                    let has_t4 = approvals::has_pending_t4(&sources, now);
                    let had_t4 = hq.pending_t4.swap(has_t4, Ordering::AcqRel);
                    if has_t4 && !had_t4 {
                        hq.touch();
                    }
                    // A request or a grant expiring changes what is shown
                    // with no row changing.
                    [
                        approvals::next_expiry(&sources, now),
                        crate::grants::next_expiry(&sources, now),
                    ]
                    .into_iter()
                    .flatten()
                    .min()
                })
                .await;
                let next = match done {
                    Ok(next) => next,
                    Err(error) => {
                        tracing::warn!(%error, "the agents windows could not be reconciled");
                        None
                    }
                };
                let changed = match next {
                    Some(at) => {
                        let wait = u64::try_from(at - sessions::now_ms()).unwrap_or(0) + 1;
                        tokio::time::timeout(Duration::from_millis(wait), changes.changed()).await
                    }
                    None => Ok(changes.changed().await),
                };
                match changed {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return,
                    Err(_expired) => {
                        if let Some(hq) = me.upgrade() {
                            hq.touch();
                        }
                    }
                }
            }
        }));
    }

    /// An opened session as it stands. Its read point is written after,
    /// never before: the view is the replica's and waits on nothing. The
    /// tails present now are kept first, so one that leaves later is still
    /// shown until its chunk arrives. They are read and kept under the
    /// views' lock: two streams of one session (a remount opens the next
    /// before the last has closed) each add to the one kept set, so neither
    /// writes back a set missing the other's tail. What a view settles
    /// after is only what its own snapshot held: an older view never
    /// forgets a turn a newer stream observed meanwhile.
    pub fn session_view(&self, key: &AgentSessionRef) -> Result<AgentSessionViewVm, HqError> {
        let source = self.source(&key.database)?;
        let prefs = self.view_prefs();
        let now_ms = sessions::now_ms();
        let session = timeline::session_row(&source, &key.session_id);
        // Read once for this pass: a member who does not read the trace now
        // reads no trace presence, and the reasoning tails kept from before
        // the flag was withdrawn (or the member removed) are dropped.
        let reads_trace = sessions::reads_trace(&source, &key.session_id);
        let observe = |live: &mut live::Live| {
            let Some(session) = &session else { return };
            let presence = |scope: &str| {
                source.replica.presence(scope).unwrap_or_else(|error| {
                    tracing::debug!(database = %source.database, %error, "an agents presence could not be read");
                    Vec::new()
                })
            };
            let on_session = presence(&format!("session:{}", key.session_id));
            let on_trace: Vec<_> = if reads_trace {
                sessions::newest_months(session.created_ms, session.last_activity_ms, now_ms)
                    .iter()
                    .flat_map(|m| {
                        presence(&format!("trace:{}", sessions::page_key(&key.session_id, m)))
                    })
                    .collect()
            } else {
                live.forget_trace();
                Vec::new()
            };
            live.observe(
                &on_session,
                &on_trace,
                live::claim(&source, &key.session_id),
                std::time::Instant::now(),
                now_ms,
            );
        };
        let opened = {
            let mut views = lock(&self.views);
            match views.get_mut(key) {
                Some(held) => {
                    held.prefs = prefs;
                    observe(&mut held.live);
                    held.clone()
                }
                None => {
                    let mut opened = Opened {
                        prefs,
                        ..Opened::default()
                    };
                    observe(&mut opened.live);
                    opened
                }
            }
        };
        let refusals = self.refusals();
        let mut view = view_now(&source, &key.session_id, &opened, &refusals, now_ms)
            .map_err(HqError::Sentence)?;
        // Said under a message sent again without the note (§ 9.1a); never
        // overwrite a refused message's refusal sentence if the resend itself
        // was also refused.
        if let Ok(data_dir) = self.data_dir() {
            let withheld = send::withheld(&crate::databases::root(&data_dir), &key.database);
            for message in &mut view.messages {
                if message.state != Some(timeline::AgentMessageStateVm::Refused) {
                    if let Some(sentence) = withheld.get(&message.id) {
                        message.note = Some(sentence.clone());
                    }
                }
            }
        }
        let session = timeline::session_row(&source, &key.session_id);
        if let Some(session) = &session {
            view.drives = drives::view(&source, &key.session_id, session, &self.sources());
        }
        let stale = self.cards.draw(&source, &mut view.approvals_mut());
        self.look_at_cards(stale);
        if session.is_some() {
            view.label = self.session_label(&source, &key.session_id);
        }
        // Ticked drives this person has not been shown the warning for on
        // this device, read beside the chips from the same selection.
        if let Some(drives) = view.drives.as_mut() {
            let ticked: Vec<String> = drives
                .drives
                .iter()
                .filter(|drive| drive.ticked)
                .map(|drive| drive.name.clone())
                .collect();
            drives.unseen = self.unseen_ticks(key, &ticked);
        }
        if let Some(held) = lock(&self.views).get_mut(key) {
            held.live.settle(&opened.live, &view.live);
        }
        Ok(view)
    }

    /// When an open session's stream reads it again with nothing changing:
    /// soon while an answer is still arriving (one whose instance stopped
    /// says so), and just after its claim's lease would lapse, so a header
    /// naming a holder that stopped renewing says so with no new row
    /// (R1065-05). `None`: only a change wakes it.
    pub fn session_recheck(
        &self,
        key: &AgentSessionRef,
        view: Option<&AgentSessionViewVm>,
    ) -> Option<Duration> {
        if view.is_some_and(|view| view.live.iter().any(|turn| !turn.stopped)) {
            return Some(live::RECHECK);
        }
        let views = lock(&self.views);
        let lapse = views
            .get(key)?
            .live
            .lapses_in(std::time::Instant::now(), sessions::now_ms())?;
        Some(lapse + Duration::from_millis(50))
    }

    /// What this viewer sees, as the settings resolve it (a settings file
    /// wins), read once and kept until it is written here or
    /// [`Hq::reconcile`] finds it moved.
    pub fn view_prefs(&self) -> AgentViewPrefsVm {
        let mut held = lock(&self.prefs);
        if let Some(prefs) = *held {
            return prefs;
        }
        match self.read_view_prefs() {
            Ok(prefs) => *held.insert(prefs),
            Err(error) => {
                tracing::debug!(%error, "the agents view preferences could not be read");
                AgentViewPrefsVm::default()
            }
        }
    }

    fn read_view_prefs(&self) -> Result<AgentViewPrefsVm, HqError> {
        let data_dir = self.data_dir()?;
        Ok(AgentViewPrefsVm {
            view_mode: keeper_core::registry::get_agents_view_mode(&data_dir)?,
        })
    }

    /// The settings may have moved under this process (a settings file, or
    /// a change synced from another device): read them again, and when
    /// they differ from what is kept, the windows and open views follow.
    /// Read and kept under the one lock a write holds, so a read from
    /// before a write is never kept after it.
    pub(crate) fn reread_view_prefs(&self) {
        let mut held = lock(&self.prefs);
        let Ok(read) = self.read_view_prefs() else {
            return;
        };
        let moved = held.replace(read) != Some(read);
        drop(held);
        if moved {
            self.touch();
        }
    }

    /// Write what is present in `patch` and answer what holds after — the
    /// settings read again, so a settings file that sets a preference keeps
    /// it, and the answer says so. Written, read and kept under one lock,
    /// so a re-read racing it never keeps an older value. The windows and
    /// open views follow when it moved: the thinking is subscribed only
    /// while it is shown.
    pub fn set_view_prefs(&self, patch: AgentViewPrefsPatch) -> Result<AgentViewPrefsVm, HqError> {
        let data_dir = self.data_dir()?;
        let mut held = lock(&self.prefs);
        if let Some(mode) = patch.view_mode {
            keeper_core::registry::set_agents_view_mode(&data_dir, mode)?;
        }
        let prefs = self.read_view_prefs()?;
        let moved = held.replace(prefs) != Some(prefs);
        drop(held);
        if moved {
            self.touch();
        }
        Ok(prefs)
    }

    /// Switch an offered tool off or back on for one session.
    pub fn set_session_tool(
        &self,
        key: &AgentSessionRef,
        name: &str,
        on: bool,
    ) -> Result<(), HqError> {
        let source = self.source(&key.database)?;
        let session = timeline::session_row(&source, &key.session_id).ok_or_else(|| {
            HqError::Sentence("This conversation is not on this device.".to_owned())
        })?;
        live::set_tool(
            &source,
            &key.session_id,
            &session.agent_actor,
            name,
            on,
            sessions::now_ms(),
        )
        .map_err(sentence)?;
        self.touch();
        Ok(())
    }

    /// A stream begins showing `key`: its window holds it (an archived one
    /// starts reading through the server). A session this device does not
    /// hold is [`HqError::Arriving`] while a round may still bring it — the
    /// replicas are opening, or its database syncs — and a sentence once
    /// nothing will: no server, a removed device, a database not open to it.
    pub fn open_session(&self, key: &AgentSessionRef) -> Result<(), HqError> {
        // Its cards may offer a grant: whether the agent serves the person
        // now is asked of the server again (R10911-10).
        self.recheck_grants();
        let Ok(source) = self.source(&key.database) else {
            return Err(self.not_here(&key.database));
        };
        let held = timeline::session_row(&source, &key.session_id);
        if held.is_none()
            && sessions::refused_session(&source, &key.session_id, sessions::now_ms()).is_none()
        {
            return Err(self.not_here(&key.database));
        }
        let fetch = {
            let mut views = lock(&self.views);
            let opened = views.entry(key.clone()).or_default();
            opened.streams += 1;
            held.as_ref().is_some_and(|session| {
                session.archived && !opened.remote.fetched && !opened.remote.loading
            })
        };
        if let Some(session) = held.filter(|_| fetch) {
            self.fetch_remote(key.clone(), source, session);
        }
        self.touch();
        Ok(())
    }

    /// Why a session of `database` this device does not hold cannot open:
    /// still arriving — the replicas on disk are still opening, or a round
    /// may bring it — or not coming. Reads the configuration only.
    fn not_here(&self, database: &str) -> HqError {
        if let Some(refusal) = self.not_open() {
            return refusal;
        }
        let inner = lock(&self.inner);
        let (Some(server), Some(_)) = (&inner.server, &inner.pairing) else {
            // Nothing syncs, so what is not here does not come.
            return HqError::Sentence("This conversation is not on this device.".to_owned());
        };
        if let Some(copy) = inner.unopened.get(database) {
            return HqError::Sentence(copy.said.to_owned());
        }
        if inner.authorization.removed {
            return HqError::Sentence(phase_sentence(HqPhase::Removed, Some(server.host()), 0));
        }
        // Once this configuration's discovery answered, the next one is only
        // the periodic rediscovery (114.5): a database it did not list waits
        // for no round.
        let pending = inner.discovering && !inner.answered;
        if pending || inner.authorization.open.iter().any(|open| open == database) {
            return HqError::Arriving(format!(
                "This conversation has not reached this device yet; it opens here when {database} \
                 brings it."
            ));
        }
        HqError::Sentence(format!(
            "{database} is not open to this device, so this conversation cannot come here."
        ))
    }

    /// Why nothing held can be read yet, while the replicas on disk are not
    /// open: still opening is [`HqError::Arriving`] — not open yet is not
    /// absent, whatever the configuration says — and a failed reopen its
    /// sentence. `None` once they are open.
    pub(crate) fn not_open(&self) -> Option<HqError> {
        match &lock(&self.inner).local_open {
            LocalOpen::Opening => Some(HqError::Arriving(
                "keeper is still opening the conversations on this device.".to_owned(),
            )),
            LocalOpen::Failed(why) => Some(HqError::Sentence(format!(
                "keeper could not open the conversations on this device: {why}"
            ))),
            LocalOpen::Open => None,
        }
    }

    /// A stream stops showing `key`; with none left its widened months go,
    /// and so does every file its composer staged and did not send.
    pub fn close_session(&self, key: &AgentSessionRef) {
        let gone = {
            let mut views = lock(&self.views);
            let gone = views.get_mut(key).is_some_and(|opened| {
                opened.streams = opened.streams.saturating_sub(1);
                opened.streams == 0
            });
            if gone {
                views.remove(key);
            }
            gone
        };
        if gone {
            self.staging.release_session(key);
        }
        self.touch();
    }

    /// Read the next page of an archived session through the server, off
    /// the async workers.
    fn fetch_remote(&self, key: AgentSessionRef, source: Source, session: timeline::SessionRow) {
        let token = FETCHES.fetch_add(1, Ordering::Relaxed) + 1;
        let pages = {
            let mut views = lock(&self.views);
            let Some(opened) = views.get_mut(&key) else {
                return;
            };
            if opened.remote.loading || opened.remote.exhausted {
                return;
            }
            opened.remote.begin(token)
        };
        let me = self.me.clone();
        tokio::task::spawn_blocking(move || {
            let fetched = timeline::fetch_page(&source, &key.session_id, &session, &pages)
                .map_err(|error| {
                    tracing::info!(database = %source.database, %error, "an archived agents session could not be fetched");
                    timeline::fetch_sentence(&source.database, &error)
                });
            let Some(hq) = me.upgrade() else { return };
            // A view closed and opened again, or archived again, waits for
            // another fetch: this answer is dropped.
            let landed = lock(&hq.views)
                .get_mut(&key)
                .is_some_and(|opened| opened.remote.land(token, fetched));
            if landed {
                hq.touch();
            }
        });
    }

    /// Scrolled back to the top: widen an active session by a month, or
    /// read an archived one's next page.
    pub fn page_back(&self, key: &AgentSessionRef) -> Result<(), HqError> {
        let source = self.source(&key.database)?;
        let session = timeline::session_row(&source, &key.session_id).ok_or_else(|| {
            HqError::Sentence("This conversation is not on this device.".to_owned())
        })?;
        if session.archived {
            self.fetch_remote(key.clone(), source, session);
            return Ok(());
        }
        if let Some(opened) = lock(&self.views).get_mut(key) {
            opened.widen = opened.widen.saturating_add(1);
        }
        self.touch();
        Ok(())
    }

    /// The messages of `database` the server refused for their focus's
    /// audience, written again without it (contract § 9.1a,
    /// [`send::resend_without_focus`]).
    pub(crate) fn resend_withheld(&self, database: &str) {
        let (Ok(source), Ok(data_dir)) = (self.source(database), self.data_dir()) else {
            return;
        };
        match send::resend_without_focus(&source, &crate::databases::root(&data_dir)) {
            Ok(0) => {}
            Ok(_) => self.touch(),
            Err(error) => {
                tracing::warn!(%database, %error, "a message refused for its note could not be sent again")
            }
        }
    }

    /// Write a person's message into a session; it declines the requests its
    /// banner showed (`shown`) that still wait for them (Q109-12 a). `focus`
    /// is the note open in front of them in the Notes Assistant (109.28).
    pub fn send(
        &self,
        key: &AgentSessionRef,
        body: &str,
        shown: &[ShownApprovalVm],
        focus: Option<&send::AgentFocus>,
    ) -> Result<(), HqError> {
        let source = self.source(&key.database)?;
        let focus = send::AgentFocus::for_destination(focus, &source, &self.sources());
        let sent = send::send(
            &source,
            self.decisions()?,
            &key.session_id,
            body,
            shown,
            focus,
        );
        self.touch();
        sent.map_err(sentence)
    }

    /// Stage the files at `paths` for a message of a session: every file
    /// read and checked, so one over the bound or unreadable refuses them
    /// all, with its sentence, and none is staged. A handle for each, in
    /// order. Nothing reaches the replica until [`Hq::commit_attachments`].
    pub fn stage_paths(
        &self,
        key: &AgentSessionRef,
        paths: &[std::path::PathBuf],
    ) -> Result<Vec<String>, HqError> {
        self.source(&key.database)?;
        let files = paths
            .iter()
            .map(|path| attachments::stage_path(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(sentence)?;
        Ok(files
            .into_iter()
            .map(|file| self.staging.stage(key, file))
            .collect())
    }

    /// Stage pasted `bytes` named `name` for a message of a session; its
    /// handle.
    pub fn stage_bytes(
        &self,
        key: &AgentSessionRef,
        name: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<String, HqError> {
        self.source(&key.database)?;
        let file = attachments::stage_bytes(name, mime, bytes).map_err(sentence)?;
        Ok(self.staging.stage(key, file))
    }

    /// The composer's one Send: every file `handles` name, with `caption`
    /// as its text, committed as one new message of the session — or
    /// nothing, with the sentence. The handles are spent either way.
    /// `focus` is the note open in front of the person (109.28).
    pub fn commit_attachments(
        &self,
        key: &AgentSessionRef,
        handles: &[String],
        caption: &str,
        shown: &[ShownApprovalVm],
        focus: Option<&send::AgentFocus>,
    ) -> Result<(), HqError> {
        let files = self.staging.take(key, handles).map_err(sentence)?;
        // 109.24: a mention starts its own thread and carries no files; the
        // caption is never sent to this session's agent in its place.
        if crate::mention::parse(caption).is_some() {
            return Err(HqError::Sentence(crate::mention::WITH_FILES.to_owned()));
        }
        let source = self.source(&key.database)?;
        let focus = send::AgentFocus::for_destination(focus, &source, &self.sources());
        let attached = attachments::attach(
            &source,
            self.decisions()?,
            &key.session_id,
            caption,
            files,
            shown,
            focus,
        );
        self.touch();
        attached.map_err(sentence)?;
        self.touch();
        Ok(())
    }

    /// The composer let go of `handles` without sending them.
    pub fn release_attachments(&self, key: &AgentSessionRef, handles: &[String]) {
        self.staging.release(key, handles);
    }

    /// A chip opened: `blob_id` of `database`, from this device's cache or
    /// downloaded now. Blocking: a download waits for the replica's owner.
    pub fn open_blob(&self, database: &str, blob_id: &str) -> Result<OpenedBlob, HqError> {
        let source = self.source(database)?;
        attachments::open_blob(&source, blob_id).map_err(sentence)
    }

    /// Resolve a device-only thumbnail request; no network fetch is reachable.
    pub fn attachment_thumbnail(&self, uri: &str) -> Result<Vec<u8>, HqError> {
        if let Some((database, blob)) = attachments::parse_blob_url(uri) {
            super::thumbnails::blob(&self.source(&database)?, &blob).map_err(sentence)
        } else {
            super::thumbnails::staged(&self.staging, uri).map_err(sentence)
        }
    }

    /// The bytes of blobs `database`'s replica caches on this device.
    pub fn blob_cache_bytes(&self, database: &str) -> Result<u64, HqError> {
        self.source(database)?
            .replica
            .blob_cache_bytes()
            .map_err(sentence)
    }

    /// Open a session with `agent` in `database` and write its first
    /// message; the database is remembered as the person's choice. `pick`
    /// is this device's last model and effort for `agent`: what it still
    /// offers starts the session's settings (Q109-16 b). `focus` is the note
    /// in front of the person when the Notes Assistant starts the session
    /// (109.28), carried by the first message where its audience allows.
    pub fn new_session(
        &self,
        database: &str,
        agent: &str,
        body: &str,
        pick: Option<&crate::settings::AgentSettingsPick>,
        focus: Option<&send::AgentFocus>,
    ) -> Result<AgentSessionRef, HqError> {
        if body.trim().is_empty() {
            return Err(HqError::Sentence("Write something first.".to_owned()));
        }
        let sources = self.sources();
        let offered = sessions::choices(&sources, &HashMap::new())
            .into_iter()
            .any(|choice| {
                choice.agent_actor == agent && choice.databases.iter().any(|d| d == database)
            });
        if !offered {
            return Err(HqError::Sentence(format!(
                "{database}'s directory does not name {agent}; a session goes to a database the agent shares."
            )));
        }
        let source = self.source(database)?;
        let focus = send::AgentFocus::for_destination(focus, &source, &sources);
        let session_id = sessions::create(&source, agent, body, pick, focus).map_err(sentence)?;
        sessions::remember_choice(&self.data_dir()?, agent, database);
        self.touch();
        Ok(AgentSessionRef {
            database: database.to_owned(),
            session_id,
        })
    }

    pub fn rename_session(&self, key: &AgentSessionRef, title: &str) -> Result<(), HqError> {
        let source = self.source(&key.database)?;
        sessions::rename(&source, &key.session_id, title).map_err(sentence)?;
        self.touch();
        Ok(())
    }

    /// Archive or unarchive a session; its window follows.
    pub fn set_archived(&self, key: &AgentSessionRef, archived: bool) -> Result<(), HqError> {
        let source = self.source(&key.database)?;
        sessions::set_archived(&source, &key.session_id, archived).map_err(sentence)?;
        if let Some(opened) = lock(&self.views).get_mut(key) {
            opened.remote = timeline::RemotePages::default();
        }
        if archived {
            // An archived session opened now reads through the server.
            if let Some(session) = timeline::session_row(&source, &key.session_id) {
                if lock(&self.views).contains_key(key) {
                    self.fetch_remote(key.clone(), source, session);
                }
            }
        }
        self.touch();
        Ok(())
    }

    /// The agents a new session can be opened with, and where it would go.
    pub fn choices(&self) -> Result<Vec<AgentChoiceVm>, HqError> {
        Ok(sessions::choices(
            &self.sources(),
            &sessions::last_choices(&self.data_dir()?),
        ))
    }

    /// The default agent's main conversation, for launch and the docks.
    pub fn default_session(&self) -> Result<Option<AgentDefaultSessionVm>, HqError> {
        let data_dir = self.data_dir()?;
        let chosen = keeper_core::registry::get_agents_default(&data_dir)?;
        Ok(sessions::default_session(
            &self.sources(),
            chosen.as_deref(),
            &sessions::last_choices(&data_dir),
            sessions::now_ms(),
        ))
    }

    /// The decisions written here whose outcome is still owed, kept with
    /// the replicas so a refusal that arrives after a relaunch is still
    /// shown.
    pub(crate) fn decisions(&self) -> Result<&Decisions, HqError> {
        if let Some(decisions) = self.decisions.get() {
            return Ok(decisions);
        }
        let path = crate::databases::root(&self.data_dir()?).join("decisions.json");
        Ok(self.decisions.get_or_init(|| Decisions::load(path)))
    }

    /// The server's refusals of decisions written here, by database and
    /// approval; settled decisions are forgotten as they are read.
    fn refusals(&self) -> HashMap<(String, String), String> {
        match self.decisions() {
            Ok(decisions) => decisions.refusals(&self.sources()),
            Err(error) => {
                tracing::debug!(%error, "the agents decisions could not be read");
                HashMap::new()
            }
        }
    }

    /// Every approval this person may decide now.
    pub fn approvals_waiting(&self) -> Vec<AgentApprovalVm> {
        let sources = self.sources();
        let mut waiting = approvals::waiting(&sources, &self.refusals(), sessions::now_ms());
        let mut stale = Vec::new();
        for source in &sources {
            let mut here: Vec<&mut AgentApprovalVm> = waiting
                .iter_mut()
                .filter(|approval| approval.database == source.database)
                .collect();
            stale.extend(self.cards.draw(source, &mut here));
        }
        self.look_at_cards(stale);
        waiting
    }

    /// Set how a drive-write card opens the drive's domain to read its file
    /// (120.2): the shell's, which builds the download grant's transfer.
    /// Until it is, a card says it cannot read the file and withholds Allow.
    pub fn set_card_files(&self, files: Arc<dyn card::DriveFiles>) {
        self.cards.set_files(files);
        self.touch();
    }

    /// Look at the cards of `keys`, on a thread of its own, then draw again.
    /// One run at a time: keys asked for while one runs are asked for again
    /// by the draw its end wakes.
    fn look_at_cards(&self, keys: Vec<card::Key>) {
        if keys.is_empty() || self.looking.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.me.clone();
        let looking = Arc::clone(&self.looking);
        let spawned = std::thread::Builder::new()
            .name("hq-approval-cards".to_owned())
            .spawn(move || {
                if let Some(hq) = me.upgrade() {
                    for (database, approval) in &keys {
                        if let Ok(source) = hq.source(database) {
                            hq.cards.look(&CardReader::new(&hq), &source, approval);
                        }
                    }
                    looking.store(false, Ordering::SeqCst);
                    hq.touch();
                } else {
                    looking.store(false, Ordering::SeqCst);
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the approval cards could not be looked at");
            self.looking.store(false, Ordering::SeqCst);
        }
    }

    /// `session`'s label as last read; read again, on a thread of its own,
    /// when none was or it is older than [`session_label::LABEL_FOR`].
    fn session_label(
        &self,
        source: &Source,
        session: &str,
    ) -> Option<session_label::AgentSessionLabelVm> {
        let key = (source.database.clone(), session.to_owned());
        let (label, stale) = self.labels.shown(&key);
        if stale && self.labels.take(&key) {
            let me = self.me.clone();
            let source = source.clone();
            let held = key.clone();
            let spawned = std::thread::Builder::new()
                .name("hq-session-label".to_owned())
                .spawn(move || {
                    let Some(hq) = me.upgrade() else { return };
                    let read = session_label::read(&source, &key.1);
                    let changed = read.as_ref().ok().map(session_label::label_of)
                        != Some(hq.labels.shown(&key).0);
                    hq.labels.keep(&key, read);
                    if changed {
                        hq.touch();
                    }
                });
            if let Err(error) = spawned {
                tracing::warn!(%error, "a session's label could not be read");
                self.labels.keep(&held, Err(error.to_string()));
            }
        }
        label
    }

    /// Decide an approval. Blocking: it waits briefly for the server.
    pub fn decide(
        &self,
        key: &AgentSessionRef,
        approval_id: &str,
        binding_digest: &str,
        approve: bool,
    ) -> Result<AgentDecisionOutcomeVm, HqError> {
        let source = self.source(&key.database)?;
        let decisions = self.decisions()?;
        let outcome = approvals::decide(
            &source,
            decisions,
            &key.session_id,
            approval_id,
            binding_digest,
            approve,
            sessions::now_ms(),
        )
        .map_err(sentence);
        self.touch();
        outcome
    }
}

/// What a card reads beyond its session's replica, through this device's
/// hold on the drive's domain: one domain opened once per look.
struct CardReader<'a> {
    hq: &'a Hq,
    opened: std::cell::RefCell<Option<(String, keeper_files::Files)>>,
}

impl<'a> CardReader<'a> {
    fn new(hq: &'a Hq) -> Self {
        CardReader {
            hq,
            opened: std::cell::RefCell::new(None),
        }
    }

    /// `f` over `domain`'s files, opened with the transfer on first use.
    fn with_files<T>(
        &self,
        domain: &str,
        f: impl FnOnce(&keeper_files::Files) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut opened = self.opened.borrow_mut();
        if opened.as_ref().is_none_or(|(at, _)| at != domain) {
            let opener = self
                .hq
                .cards
                .files()
                .ok_or_else(|| "this build reads no drive files".to_owned())?;
            *opened = Some((domain.to_owned(), opener.open(domain)?));
        }
        match opened.as_ref() {
            Some((_, files)) => f(files),
            None => Err(format!("{domain} could not be opened")),
        }
    }
}

impl card::CardReads for CardReader<'_> {
    fn entry(&self, domain: &str, id: &str) -> Result<Option<card::DriveFile>, String> {
        self.with_files(domain, |files| card::drive_entry(files, id))
    }

    fn body(
        &self,
        domain: &str,
        approval: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Vec<u8>, String> {
        self.with_files(domain, |files| {
            card::approved_body(files, approval, content_id, size)
        })
    }

    fn authority(
        &self,
        domain: &str,
        approval: &str,
    ) -> Result<keeper_files_api::agent_write::Authority, String> {
        let source = self.hq.source(domain).map_err(|error| error.to_string())?;
        let params = serde_json::json!({"version": 1, "context_id": null, "approval": approval});
        let row = source
            .replica
            .remote_query("files.authority", params)
            .map_err(|error| error.to_string())?
            .into_iter()
            .next()
            .ok_or_else(|| "files.authority answered nothing".to_owned())?;
        serde_json::from_value(serde_json::Value::Object(row)).map_err(|error| error.to_string())
    }

    fn names(&self, domain: &str, actors: &[String]) -> Vec<String> {
        let directory = self
            .hq
            .source(domain)
            .map(|source| sessions::directory(&source))
            .unwrap_or_default();
        actors
            .iter()
            .map(|id| directory.get(id).cloned().unwrap_or_else(|| id.clone()))
            .collect()
    }
}
