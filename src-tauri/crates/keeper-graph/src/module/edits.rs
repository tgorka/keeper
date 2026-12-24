//! Mutation verbs, edit planning, queue keeping and hand-in settlement.

use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_graph_api as api;
use keeper_graph_api::GraphEditAnswerVm as EditAnswer;
use keeper_ports::{LinkState, Source};
use keeper_runtime_api::{Decide, ErrorCode, OpError, Reply, Write};
use serde_json::{json, Value};

use super::sync::{lifecycle_error, send_all, signals, KEEPING};
use super::{
    applied, blocking, fail, now_ms, parse_change, reply, unknown_domain, GraphFacade, Opened,
    WAITING_HERE,
};
use crate::annotation::{annotate, AnnotateError};
use crate::client::GraphClient;
use crate::lifecycle::{Lifecycle, LifecycleError};
use crate::protocol::change::{Change, ChangeOp};
use crate::queue::{QueueError, State};
use crate::ui::source_edits::STANDS;
use crate::ui::ties::Tie;
use crate::written;

/// How long `graph.edit` waits for the server's word on the edit it kept,
/// then for the accepted rows to reach this device.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const ROWS_WITHIN: Duration = Duration::from_secs(5);

/// Why `graph.edit` and `graph.propose`'s edit form refuse
/// `create_entry_node`: neither knows what the entry is (a folder's node is
/// a `Collection`, any other file's a `Resource`), which only the file's
/// own side does.
pub(super) const ENTRY_NODE_ELSEWHERE: &str =
    "A file's or folder's node is made from the file itself, not here.";

/// Why a change that would mark a node as its person's own writing is refused
/// to everyone but keeper's own window (D-59).
pub const MARK_ELSEWHERE: &str = "Only keeper's own editor says that a note was written in it.";

/// Why a change that takes a version's name away is refused to everyone but the
/// person at keeper's own window (D-90).
pub const NAMES_STAY: &str = crate::ui::version_edits::NAMES_STAY;

/// Whether `edit` names an entry this module cannot place ([`ENTRY_NODE_ELSEWHERE`]).
pub(super) fn entry_node(edit: &api::GraphEditVm) -> bool {
    matches!(edit, api::GraphEditVm::CreateEntryNode { .. })
}

/// Whether `edit` says what a drive's file did: only the person who made that
/// change here asks for it, never a door.
pub(super) fn of_a_file(edit: &api::GraphEditVm) -> bool {
    matches!(
        edit,
        api::GraphEditVm::AddEntry { .. }
            | api::GraphEditVm::HoldEntry { .. }
            | api::GraphEditVm::FileEntry { .. }
            | api::GraphEditVm::UnfileEntry { .. }
            | api::GraphEditVm::SyncDocument { .. }
            | api::GraphEditVm::ArchiveTree { .. }
    )
}

/// What is planned and kept as one edit is.
#[derive(Clone)]
pub(crate) enum Asked {
    Edit(api::GraphEditVm),
    /// The calendar's (D-69).
    Tie(Tie),
    /// What an agent handed in and its person approved (D-80).
    HandIn(keeper_files_api::hand_in::HandIn),
    /// A version's name, or a variant's tie (D-90).
    Version(api::GraphVersionEditVm),
}

/// What one look at a hand-in the person approved came to (D-80).
enum HandedIn {
    /// Nothing is left to do of it.
    Ended,
    /// Its change is kept in the queue, by this id, and not answered yet.
    Sent(String),
    /// Something it needs is not here yet.
    Waits,
}

/// How long after its week is over a hand-in that is still undecided is looked
/// at: the decision may have been made while this device was away.
const UNDECIDED_FOR_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The entry an edit files or takes back; a tie does neither.
fn filing(asked: &Asked) -> Option<&str> {
    let Asked::Edit(edit) = asked else {
        return None;
    };
    match edit {
        api::GraphEditVm::FileEntry { entry_id, .. }
        | api::GraphEditVm::UnfileEntry { entry_id, .. } => Some(entry_id),
        _ => None,
    }
}

/// The node that has the address `edit` would give a new one, held by the
/// same place.
pub(super) fn standing(
    graph: &crate::ui::Graph<'_>,
    overlay: &crate::ui::Overlay,
    edit: &api::GraphEditVm,
) -> Option<String> {
    let api::GraphEditVm::Connect {
        node_id,
        target:
            api::GraphTargetVm::New {
                address: Some(address),
                ..
            },
        ..
    } = edit
    else {
        return None;
    };
    crate::ui::source_edits::standing(graph, overlay, node_id, address).ok()?
}

/// Said of a filing kept while the server is not reached: its file lies there
/// already.
const MAP_FOLLOWS: &str = "The map follows as soon as keeper reaches the server.";
/// Said where a filing is refused with an edit it had joined.
const WENT_WITH_IT: &str =
    "An earlier change of this item that had not been sent yet was refused with it.";
/// The largest text read for what it says of itself.
pub(super) const MOST_WORDS: u64 = 2 * 1024 * 1024;
/// How often a filing is planned again over an edit that came before it: its
/// file has been moved, so it is not left for the person to press again.
const FILING_ATTEMPTS: usize = 4;

/// How long the edit that was first is given to arrive.
const OVERTAKEN_FOR: Duration = Duration::from_millis(500);

/// What one planned change of an edit came to.
enum Edited {
    Refused {
        sentence: String,
        /// The server said so, not this device.
        by_server: bool,
        /// Another edit was first: planned over that one, it may be taken.
        overtaken: bool,
    },
    Kept {
        answer: Box<EditAnswer>,
        /// Nothing of the edit is left to plan.
        last: bool,
        /// The server took it (it waits in the queue otherwise).
        settled: bool,
    },
}

fn edit_answer(answer: EditAnswer) -> Reply {
    serde_json::to_value(answer)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// An edit refused before anything was kept, for the reason `sentence` says.
fn refused_edit(sentence: String) -> EditAnswer {
    EditAnswer {
        ok: false,
        kept: false,
        request_id: None,
        sentence,
        created_node: None,
        note: None,
        unread: None,
        filed: None,
    }
}

impl GraphFacade {
    pub async fn apply(&self, _: &Write, input: api::Targeted) -> Reply {
        reply(self.apply_or_enqueue(input, false, false).await)
    }

    pub async fn enqueue(&self, _: &Write, local: bool, input: api::Targeted) -> Reply {
        reply(self.apply_or_enqueue(input, true, local).await)
    }

    /// Whether `change` would lay the mark of a person's own writing on a node
    /// (D-59), other than a marked note keeper's window has on its way already
    /// (`again`), which one of its later edits joins.
    pub(super) async fn marks(
        source: &Source,
        lifecycle: &Lifecycle,
        change: &Change,
        again: bool,
    ) -> bool {
        let (looking, ops) = (source.clone(), change.ops().to_vec());
        let Ok(marked) =
            tokio::task::spawn_blocking(move || written::would_mark(&looking, &ops)).await
        else {
            return true;
        };
        if marked.is_empty() {
            return false;
        }
        let kept = if again {
            lifecycle.with_queue(|q| q.written()).unwrap_or_default()
        } else {
            Vec::new()
        };
        !marked
            .iter()
            .all(|node| kept.iter().any(|written| written.node_id == *node))
    }

    /// away or may ([`written::would_take_a_name`]).
    pub(super) async fn takes_a_name(source: &Source, ops: &[ChangeOp]) -> Option<&'static str> {
        let (looking, ops) = (source.clone(), ops.to_vec());
        tokio::task::spawn_blocking(move || written::would_take_a_name(&looking, &ops))
            .await
            .unwrap_or(Some(NAMES_STAY))
    }

    async fn apply_or_enqueue(&self, input: api::Targeted, queue: bool, local: bool) -> Value {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return error,
        };
        let change = match parse_change(input.payload) {
            Ok(change) => change,
            Err(error) => return error,
        };
        let window = self.at_the_window(local);
        if Self::marks(&source, &lifecycle, &change, window).await {
            return fail("forbidden", MARK_ELSEWHERE);
        }
        if !window {
            if let Some(why) = Self::takes_a_name(&source, change.ops()).await {
                return fail("forbidden", why);
            }
        }
        if !queue {
            return blocking(&source, &lifecycle, move |client, lifecycle| {
                applied(lifecycle, client.apply(&change))
            })
            .await;
        }
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return error;
        }
        let client = GraphClient::new(source.clone());
        let prepared = match client.mint(&change) {
            Ok(prepared) => prepared,
            Err(refusal) => return fail(refusal.code(), "payload"),
        };
        match lifecycle.with_queue(|q| q.enqueue(&prepared, now_ms())) {
            Ok(()) => json!({"ok": true, "request_id": prepared.request().request_id,
                                 "state": State::Queued.as_str()}),
            Err(e) => lifecycle_error(&e),
        }
    }

    pub async fn annotate(&self, _: &Write, input: api::Annotate) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let api::Annotate {
            entry_id,
            note,
            tags,
            ..
        } = input;
        reply(
            blocking(
                &source,
                &lifecycle,
                move |client, lifecycle| match annotate(&client, &entry_id, note, tags) {
                    Ok(a) => {
                        let mut v = applied(lifecycle, Ok(a.applied));
                        v["node_id"] = json!(a.node_id);
                        v["created"] = json!(a.created);
                        v["retried"] = json!(a.retried);
                        v
                    }
                    Err(AnnotateError::Refused(r)) => fail(r.code(), "annotation"),
                    Err(AnnotateError::Missing(id)) => fail("not_found", &format!("entry {id}")),
                    Err(AnnotateError::Written(_)) => fail("forbidden", MARK_ELSEWHERE),
                    Err(AnnotateError::Client(e)) => applied(lifecycle, Err(e)),
                },
            )
            .await,
        )
    }

    /// Tie what programs handed in and the person approved here (D-80), as the
    /// person's own edit: they saw place and sources when they approved. It waits
    /// for the link, so that it is planned over what the server has, for the
    /// decision and for the file, and is looked at again until one of them ends it.
    pub(super) async fn tie_hand_ins(&self) {
        let Some(data_dir) = self.inner.hand_ins.get() else {
            return;
        };
        for approved in crate::hand_in::approved(data_dir) {
            let record = &approved.record;
            let target = api::Target {
                server: record.server.clone(),
                domain: record.domain.clone(),
            };
            let Ok((_, source)) = self.bound(&target) else {
                continue;
            };
            if source.replica.state().link != LinkState::Connected {
                continue;
            }
            let noted = match self.look_at_hand_in(&target, &source, &approved).await {
                HandedIn::Ended => crate::hand_in::note_done(data_dir, record),
                HandedIn::Sent(request_id) => {
                    crate::hand_in::note_sent(data_dir, record, &request_id)
                }
                HandedIn::Waits => Ok(()),
            };
            if let Err(error) = noted {
                tracing::warn!(%error, "what became of a result handed in was not noted");
            }
        }
    }

    /// One look at the hand-in `approved`, and its tie where it can be made now.
    async fn look_at_hand_in(
        &self,
        target: &api::Target,
        source: &Source,
        approved: &crate::hand_in::Approved,
    ) -> HandedIn {
        let record = approved.record.clone();
        let Some(asked) = record.hand_in.clone() else {
            return HandedIn::Ended;
        };
        if let Some(request_id) = &approved.sent {
            match self.sent_hand_in(target, request_id) {
                None => {}
                Some(ended) => return ended,
            }
        }
        let (looking, entry) = (source.clone(), asked.entry_id.clone());
        let given_up = record
            .expires_at_ms
            .and_then(|at| i64::try_from(at.saturating_add(UNDECIDED_FOR_MS)).ok())
            .is_some_and(|at| now_ms() > at);
        let looked = tokio::task::spawn_blocking(move || {
            let status = crate::wire_host::record_status(&looking, &record);
            let graph = crate::ui::Graph::new(looking.replica.as_ref(), &looking.database);
            (status, graph.is_live(&entry))
        });
        match looked.await {
            Ok((Some(status), live)) if status == "approved" => match live {
                Some(true) => {}
                // Deleted since.
                Some(false) => return HandedIn::Ended,
                None => return HandedIn::Waits,
            },
            // The approval never reached the server, and does so no more.
            Ok((Some(status), _)) if status != "open" || given_up => return HandedIn::Ended,
            _ => return HandedIn::Waits,
        }
        let asked = Asked::HandIn(asked);
        let once = self.edit_once(true, target, &asked, false, None);
        match once.await {
            Ok(Edited::Kept {
                answer, settled, ..
            }) => match answer.request_id {
                // Nobody has answered yet, and it may be refused still.
                Some(request_id) if answer.kept && !settled => HandedIn::Sent(request_id),
                _ => HandedIn::Ended,
            },
            Ok(Edited::Refused {
                sentence,
                by_server: true,
                overtaken: false,
            }) => {
                // What the server refuses for good it refuses again: the file
                // stays in review as one without a place.
                tracing::info!(domain = %target.domain, %sentence, "a result handed in was not tied");
                HandedIn::Ended
            }
            Ok(Edited::Refused { .. }) => HandedIn::Waits,
            Err(error) => {
                tracing::debug!(domain = %target.domain, reason = %error.reason,
                    "a result handed in is not tied yet");
                HandedIn::Waits
            }
        }
    }

    /// What became of the change `request_id` kept for a hand-in before; `None` when
    /// it is planned again. One that was overtaken is let go of: nobody but keeper made
    /// it, so nobody is asked to make it again.
    fn sent_hand_in(&self, target: &api::Target, request_id: &str) -> Option<HandedIn> {
        let Ok(Opened { lifecycle, .. }) = self.open(target) else {
            return Some(HandedIn::Waits);
        };
        let Ok(intents) = lifecycle.with_queue(|q| q.intents()) else {
            return Some(HandedIn::Waits);
        };
        let state = intents
            .into_iter()
            .find(|intent| intent.request_id == request_id)?
            .state;
        match state {
            // Its rows are on their way; it is let go of once they are here.
            State::Accepted => Some(HandedIn::Waits),
            State::Withdrawn => None,
            state if !state.is_terminal() => Some(HandedIn::Waits),
            state => {
                let _ = lifecycle.with_queue(|q| q.acknowledge(request_id));
                (state != State::Conflict).then_some(HandedIn::Ended)
            }
        }
    }

    /// The edit `request_id` just kept, sent while the domain's link is up:
    /// what became of it, once `moves`' rows reached this device when it was
    /// accepted; `None` while it still waits (offline, or no word in
    /// [`ANSWER_WITHIN`]) — the [`Sender`] goes on with it.
    async fn settle(
        &self,
        target: &api::Target,
        source: &Source,
        request_id: &str,
        moves: &crate::ui::Moves,
    ) -> Option<(State, String)> {
        if source.replica.state().link != LinkState::Connected {
            return None;
        }
        let Opened { lifecycle, .. } = self.open(target).ok()?;
        // Its own task: a caller that stops waiting ends no send.
        let sending = {
            let (lifecycle, source) = (Arc::clone(&lifecycle), source.clone());
            tokio::spawn(async move { send_all(&lifecycle, &source).await })
        };
        let _ = tokio::time::timeout(ANSWER_WITHIN, sending).await.ok()?;
        let intent = lifecycle
            .with_queue(|q| q.intents())
            .ok()?
            .into_iter()
            .find(|intent| intent.request_id == request_id);
        match intent {
            Some(intent) if !intent.state.is_terminal() => None,
            // Another edit of this node took it along: that one says what
            // became of both.
            Some(intent) if intent.state == State::Withdrawn => None,
            Some(intent) if intent.state != State::Accepted => {
                // Its caller is told here and now: nothing is left to show.
                let _ = lifecycle.with_queue(|q| q.acknowledge(request_id));
                let (_, sentence) =
                    crate::ui::intent_sentence(intent.state, intent.outcome_code.as_deref());
                Some((intent.state, sentence))
            }
            // Accepted; or let go of already, which only an accepted edit is
            // (or one taken along) before its caller reads it.
            _ => {
                source.replica.sync_now();
                let started = Instant::now();
                let here = || {
                    crate::ui::Graph::new(source.replica.as_ref(), &source.database).holds(moves)
                };
                while !here() && started.elapsed() < ROWS_WITHIN {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                (intent.is_some() || here()).then(|| {
                    let (_, sentence) = crate::ui::intent_sentence(State::Accepted, None);
                    (State::Accepted, sentence)
                })
            }
        }
    }

    /// `graph.edit` (RJ/AD-3): plan a person's edit over the domain's
    /// replica and this device's waiting edits, and keep it in the queue in
    /// one step with the withdrawal of the never-sent edits it joins (their
    /// operations are in it), offline too. A wire caller (`local` false)
    /// joins none: its edit of a node with one waiting is refused
    /// ([`WAITING_HERE`]). A plan refused, or an edit not kept, answers
    /// `ok: false` with the sentence of why.
    ///
    /// While the domain's link is up the edit is sent at once and its outcome
    /// is the answer: accepted, its rows are on this device when this
    /// answers; refused by the server, `ok: false` with the reason. Offline
    /// it waits in the queue, which [`Sender::run`] empties later.
    ///
    /// `archive_tree` may be more than one change: each is kept and sent like
    /// one edit, until the node itself is archived.
    pub async fn edit(&self, _: &Write, local: bool, input: api::Edit) -> Reply {
        if entry_node(&input.edit) || (!local && of_a_file(&input.edit)) {
            return edit_answer(refused_edit(ENTRY_NODE_ELSEWHERE.to_owned()));
        }
        let whole = matches!(input.edit, api::GraphEditVm::ArchiveTree { .. });
        // The drive took it a moment ago; its rows may still be on their way.
        let (_, source) = self.bound(&input.target)?;
        let asked = Asked::Edit(input.edit.clone());
        if filing(&asked).is_some() {
            self.send_first(&input.target, &source).await;
        }
        let arrived = |source: &Source| {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            match &input.edit {
                api::GraphEditVm::AddEntry { entry_id, .. } => graph.has_entry(entry_id),
                api::GraphEditVm::HoldEntry { node_id } => !graph.is_held_where_it_lies(node_id),
                api::GraphEditVm::FileEntry {
                    entry_id,
                    folder: Some(folder),
                    ..
                } => graph.lies_in(entry_id, folder),
                api::GraphEditVm::UnfileEntry {
                    entry_id,
                    folder,
                    filed,
                } => {
                    graph.lies_in(entry_id, folder)
                        && filed.as_ref().is_none_or(|filed| graph.knows(&filed.made))
                }
                api::GraphEditVm::ArchiveTree { node_id } => !graph.folder_is_live(node_id),
                _ => true,
            }
        };
        let started = Instant::now();
        while source.replica.state().link == LinkState::Connected
            && !arrived(&source)
            && started.elapsed() < ROWS_WITHIN
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // A server that takes no write of a node whose folder is gone, its
        // archive included, refuses the first change: the folders are let go
        // of then, once, and the archive is asked for again.
        let mut freed = false;
        // What the drive holds of an item being filed, read before anything is
        // kept: it may come from the server, and no edit waits for that.
        let item = match filing(&asked) {
            None => None,
            Some(entry) => Some(self.item(&input.target, &source, entry).await?),
        };
        let mut attempts = 0;
        loop {
            let once = self.edit_once(local, &input.target, &asked, false, item.clone());
            let answer = match once.await? {
                Edited::Kept { last: false, .. } if whole => continue,
                Edited::Kept {
                    mut answer,
                    settled,
                    ..
                } => {
                    if item.is_some() && answer.kept && !settled {
                        answer.note = Some(match answer.note {
                            Some(note) => format!("{MAP_FOLLOWS} {note}"),
                            None => MAP_FOLLOWS.to_owned(),
                        });
                    }
                    *answer
                }
                Edited::Refused {
                    overtaken: true, ..
                } if item.is_some() && attempts + 1 < FILING_ATTEMPTS => {
                    attempts += 1;
                    source.replica.sync_now();
                    tokio::time::sleep(OVERTAKEN_FOR).await;
                    continue;
                }
                Edited::Refused {
                    sentence,
                    by_server,
                    ..
                } => {
                    if whole && by_server && !freed {
                        freed = true;
                        if self.free_folders(local, &input.target, &asked).await? {
                            continue;
                        }
                    }
                    refused_edit(sentence)
                }
            };
            return edit_answer(answer);
        }
    }

    /// `graph.edit_version` (D-90): what a person says of a version of a file or
    /// of a file made from another, planned, kept and sent as
    /// [`GraphFacade::edit`] does an edit. Where another device was first a name is
    /// refused and asked for again by the person: they see what stands there now,
    /// and no name of the other is lost. A variant's tie is planned again.
    pub async fn edit_version(&self, _: &Write, local: bool, input: api::EditVersion) -> Reply {
        let variant = matches!(input.edit, api::GraphVersionEditVm::Variant { .. });
        if variant && !local {
            return edit_answer(refused_edit(ENTRY_NODE_ELSEWHERE.to_owned()));
        }
        let (_, source) = self.bound(&input.target)?;
        // The drive took it a moment ago; its rows may still be on their way.
        let arrived = || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            match &input.edit {
                api::GraphVersionEditVm::Name {
                    entry_id, revision, ..
                } => graph.entry_reached(entry_id, revision),
                api::GraphVersionEditVm::Variant { entry_id, .. } => graph.has_entry(entry_id),
            }
        };
        let started = Instant::now();
        while source.replica.state().link == LinkState::Connected
            && !arrived()
            && started.elapsed() < ROWS_WITHIN
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let asked = Asked::Version(input.edit);
        let mut attempts = 0;
        loop {
            let once = self.edit_once(local, &input.target, &asked, false, None);
            return edit_answer(match once.await? {
                Edited::Kept { answer, .. } => *answer,
                Edited::Refused {
                    overtaken: true,
                    by_server,
                    sentence,
                } => {
                    // What stands there now, before anything is asked again.
                    source.replica.sync_now();
                    tokio::time::sleep(OVERTAKEN_FOR).await;
                    attempts += 1;
                    // The file is copied already, and the drive's import may have made its
                    // node a moment before: that node is tied, as a filing goes on.
                    if variant && attempts < FILING_ATTEMPTS {
                        continue;
                    }
                    refused_edit(match by_server && !variant {
                        true => crate::ui::version_edits::NAMES_MOVED.to_owned(),
                        false => sentence,
                    })
                }
                Edited::Refused { sentence, .. } => refused_edit(sentence),
            });
        }
    }

    /// Send what waits for the domain, while its link is up, and give it time
    /// to arrive: a filing planned over an edit not sent yet would hold it, and
    /// where another device was first both would be refused together, the
    /// person's earlier word with them.
    async fn send_first(&self, target: &api::Target, source: &Source) {
        let state = self.inner.config.state.clone();
        if source.replica.state().link != LinkState::Connected
            || !crate::ui::queue_file(&state, &source.database).exists()
        {
            return;
        }
        let Ok(Opened { lifecycle, .. }) = self.open(target) else {
            return;
        };
        let (looking, server) = (source.clone(), target.server.clone());
        let waiting = tokio::task::spawn_blocking(move || {
            let graph = crate::ui::Graph::new(looking.replica.as_ref(), &looking.database);
            crate::river::overlay(&graph, &looking, &state, &server).learned()
        })
        .await
        .unwrap_or_default();
        if waiting.is_empty() {
            return;
        }
        let sending = {
            let (lifecycle, source) = (Arc::clone(&lifecycle), source.clone());
            tokio::spawn(async move { send_all(&lifecycle, &source).await })
        };
        let _ = tokio::time::timeout(ANSWER_WITHIN, sending).await;
        source.replica.sync_now();
        let accepted: Vec<String> = lifecycle
            .with_queue(|q| q.intents())
            .unwrap_or_default()
            .into_iter()
            .filter(|intent| intent.state == State::Accepted)
            .map(|intent| intent.request_id)
            .collect();
        let started = Instant::now();
        let arrived = || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            waiting
                .iter()
                .filter(|(request, _)| accepted.contains(request))
                .all(|(_, remembered)| graph.holds(&remembered.moves))
        };
        while !arrived() && started.elapsed() < ROWS_WITHIN {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// What the drive holds of `entry`, through the files module's rules.
    async fn item(
        &self,
        target: &api::Target,
        source: &Source,
        entry: &str,
    ) -> Result<crate::ui::Item, OpError> {
        let (texts, source) = (self.inner.texts.clone(), source.clone());
        let (server, entry) = (target.server.clone(), entry.to_owned());
        tokio::task::spawn_blocking(move || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            let read = |entry: &str| match &texts {
                Some(texts) => texts.text(&server, &source.database, entry, MOST_WORDS),
                None => api::EntryText::Unreadable("no reader here".to_owned()),
            };
            graph.item(&entry, &read)
        })
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))
    }

    /// Let the collections of an `archive_tree` go of the folders the drive no
    /// longer has: whether any did, all of them accepted.
    async fn free_folders(
        &self,
        local: bool,
        target: &api::Target,
        asked: &Asked,
    ) -> Result<bool, OpError> {
        let mut any = false;
        loop {
            match self.edit_once(local, target, asked, true, None).await? {
                Edited::Kept { answer, .. } if !answer.kept => return Ok(any),
                Edited::Kept { settled: true, .. } => any = true,
                _ => return Ok(false),
            }
        }
    }

    async fn edit_once(
        &self,
        local: bool,
        target: &api::Target,
        asked: &Asked,
        freeing: bool,
        item: Option<crate::ui::Item>,
    ) -> Result<Edited, OpError> {
        let (binding, source) = self.bound(target)?;
        let keeping = KEEPING.lock().await;
        let state = self.inner.config.state.clone();
        let server = binding.server.clone();
        let edit = asked.clone();
        let refused = |sentence: &str| {
            Ok(Edited::Refused {
                sentence: sentence.to_owned(),
                by_server: false,
                overtaken: sentence == crate::ui::SENDING,
            })
        };
        let planning = source.clone();
        let documents = self.inner.documents;
        // Who sits at keeper's own window, and no other caller, may have the
        // note they begin there marked as theirs.
        let window = self.inner.editor.get().filter(|_| local).cloned();
        let programs = self.programs(&server);
        let editing = window.is_some();
        if editing {
            self.saved_again(target, asked);
        }
        let (planned, stands, link) = tokio::task::spawn_blocking(move || {
            let person = window
                .and_then(|kinds| written::person(&planning, kinds(&server, &planning.database)));
            let graph = crate::ui::Graph::new(planning.replica.as_ref(), &planning.database)
                .reading(documents)
                .by(person)
                .with_item(item)
                .taking_programs(programs(&planning.database))
                .freeing(freeing);
            let overlay = crate::river::overlay(&graph, &planning, &state, &server);
            let mut mint = || ulid::Ulid::new().to_string();
            let planned = match &edit {
                Asked::Edit(edit) => crate::ui::plan(&graph, &overlay, edit, &|_| None, &mut mint),
                Asked::Tie(tie) => crate::ui::plan_tie(&graph, &overlay, tie, &mut mint),
                Asked::HandIn(asked) => crate::ui::plan_hand_in(&graph, &overlay, asked, &mut mint),
                Asked::Version(edit) => crate::ui::plan_version(&graph, &overlay, edit, &mut mint),
            };
            let stands = match (&planned, &edit) {
                (Err(sentence), Asked::Edit(edit)) if sentence == STANDS => {
                    standing(&graph, &overlay, edit)
                }
                _ => None,
            };
            (planned, stands, planning.replica.state().link)
        })
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))?;
        let planned = match planned {
            Ok(planned) => planned,
            // The graph is right already: nothing to keep, and no refusal.
            Err(sentence)
                if sentence == crate::ui::UNCHANGED
                    || sentence == crate::ui::rules::AS_THEY_ARE
                    || stands.is_some() =>
            {
                let answer = EditAnswer {
                    ok: true,
                    sentence,
                    created_node: stands,
                    ..refused_edit(String::new())
                };
                return Ok(Edited::Kept {
                    answer: Box::new(answer),
                    last: true,
                    settled: false,
                });
            }
            Err(sentence) => return refused(&sentence),
        };
        if !local && !planned.replaces.is_empty() {
            return refused(WAITING_HERE);
        }
        // The tie of a hand-in takes no edit of the person's along: refused, it
        // would be gone with it, and nobody is there to be told.
        if matches!(asked, Asked::HandIn(_)) && !planned.replaces.is_empty() {
            return refused(crate::ui::SENDING);
        }
        if !editing {
            let (looking, ops) = (source.clone(), planned.change.ops().to_vec());
            let marked =
                tokio::task::spawn_blocking(move || written::would_mark(&looking, &ops)).await;
            if !marked.is_ok_and(|nodes| nodes.is_empty()) {
                return refused(MARK_ELSEWHERE);
            }
            if let Some(why) = Self::takes_a_name(&source, planned.change.ops()).await {
                return refused(why);
            }
        }
        // Filing and its undo have no word in the mark, whoever asks: only a note
        // begun here, still on its way with it, may be in their change.
        if filing(asked).is_some() {
            let Opened { lifecycle, .. } = match self.open(target) {
                Ok(opened) => opened,
                Err(error) => return Err(reply(error).err().unwrap_or_else(unknown_domain)),
            };
            if Self::marks(&source, &lifecycle, &planned.change, true).await {
                return refused(MARK_ELSEWHERE);
            }
        }
        // Keeping it would lock every edit waiting here (a credential fence).
        if link == LinkState::Refused {
            return refused(crate::ui::REFUSED_DEVICE);
        }
        let kept = self.keep(target, &source, &planned).await;
        drop(keeping);
        if let Err(OpError { reason, .. }) = &kept {
            if reason == "moved" {
                return refused(crate::ui::SENDING);
            }
        }
        if planned.takes_back && kept.is_ok() {
            let answer = EditAnswer {
                ok: true,
                sentence: crate::ui::TAKEN_BACK.to_owned(),
                note: planned.note,
                unread: planned.unread.then_some(true),
                filed: planned.filed,
                ..refused_edit(String::new())
            };
            return Ok(Edited::Kept {
                answer: Box::new(answer),
                last: true,
                settled: false,
            });
        }
        let vm = crate::ui::kept(&kept, &planned);
        let mut answer = EditAnswer {
            ok: vm.kept,
            kept: vm.kept,
            request_id: vm.request_id,
            sentence: vm.sentence,
            created_node: vm.created_node,
            note: planned.note.clone(),
            unread: planned.unread.then_some(true),
            filed: planned.filed.clone().filter(|_| vm.kept),
        };
        let mut settled = false;
        if let (true, Some(request_id)) = (answer.kept, &answer.request_id) {
            match self
                .settle(target, &source, request_id, &planned.moves)
                .await
            {
                Some((State::Accepted | State::Proposed, sentence)) => {
                    settled = true;
                    answer.sentence = sentence;
                }
                Some((state, sentence)) => {
                    // An edit it had joined is gone with it: never without a word.
                    let alone = planned.replaces.is_empty();
                    let sentence = if alone || filing(asked).is_none() {
                        sentence
                    } else {
                        format!("{sentence} {WENT_WITH_IT}")
                    };
                    return Ok(Edited::Refused {
                        sentence,
                        by_server: true,
                        overtaken: alone && state == State::Conflict,
                    });
                }
                None => {}
            }
        }
        let last = match asked {
            Asked::Edit(api::GraphEditVm::ArchiveTree { node_id }) => planned
                .change
                .ops()
                .iter()
                .any(|op| matches!(op, ChangeOp::ArchiveNode { id, .. } if id == node_id)),
            _ => true,
        };
        if !answer.ok {
            return refused(&answer.sentence);
        }
        Ok(Edited::Kept {
            answer: Box::new(answer),
            last,
            settled,
        })
    }

    /// Tie two things (D-69), kept and sent as [`GraphFacade::edit`] keeps an edit, and
    /// whether it was the server that refused: then the same asked again is refused
    /// again. What is tied already is no refusal.
    ///
    /// # Errors
    /// The domain is not bound here, or its queue cannot be used.
    pub async fn tie(
        &self,
        _: &Decide,
        target: &api::Target,
        tie: Tie,
    ) -> Result<(EditAnswer, bool), OpError> {
        self.tied(target, tie).await
    }

    pub(crate) async fn tied(
        &self,
        target: &api::Target,
        tie: Tie,
    ) -> Result<(EditAnswer, bool), OpError> {
        let tied = Asked::Tie(tie);
        let once = self.edit_once(true, target, &tied, false, None);
        Ok(match once.await? {
            Edited::Kept { answer, .. } => (*answer, false),
            Edited::Refused {
                sentence,
                by_server,
                ..
            } => (refused_edit(sentence), by_server),
        })
    }

    /// Take the relation `edge` away.
    ///
    /// # Errors
    /// As [`GraphFacade::tie`].
    pub async fn untie(
        &self,
        _: &Decide,
        target: &api::Target,
        edge: String,
    ) -> Result<EditAnswer, OpError> {
        let edit = api::GraphEditVm::ArchiveConnection { edge_id: edge };
        self.decided(target, Asked::Edit(edit)).await
    }

    /// Place the file `entry` a person had made on the map, with what `text` says of it.
    ///
    /// # Errors
    /// As [`GraphFacade::tie`].
    pub async fn place(
        &self,
        _: &Decide,
        target: &api::Target,
        entry: &str,
        text: String,
    ) -> Result<EditAnswer, OpError> {
        let (_, source) = self.bound(target)?;
        let started = Instant::now();
        // The drive took it a moment ago; its rows may still be on their way.
        while source.replica.state().link == LinkState::Connected
            && !crate::ui::Graph::new(source.replica.as_ref(), &source.database).has_entry(entry)
            && started.elapsed() < ROWS_WITHIN
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Its text is a template's and no person's words yet: it takes no mark (D-59).
        let edit = api::GraphEditVm::AddEntry {
            entry_id: entry.to_owned(),
            text: Some(text),
            target: None,
            written: None,
            said: None,
        };
        self.decided(target, Asked::Edit(edit)).await
    }

    pub(crate) async fn decided(
        &self,
        target: &api::Target,
        asked: Asked,
    ) -> Result<EditAnswer, OpError> {
        let once = self.edit_once(true, target, &asked, false, None);
        Ok(match once.await? {
            Edited::Kept { answer, .. } => *answer,
            Edited::Refused { sentence, .. } => refused_edit(sentence),
        })
    }

    /// Keeper's editor saved a document whose marked node may still be on its
    /// way: what it wrote last is what the file is held to
    /// ([`written`](crate::written)).
    fn saved_again(&self, target: &api::Target, asked: &Asked) {
        let Asked::Edit(api::GraphEditVm::SyncDocument {
            node_id,
            before,
            text,
        }) = asked
        else {
            return;
        };
        if !crate::ui::queue_file(&self.inner.config.state, &target.domain).exists() {
            return;
        }
        let (from, to) = (crate::ui::content_of(before), crate::ui::content_of(text));
        if let Ok(Opened { lifecycle, .. }) = self.open(target) {
            let _ = lifecycle.with_queue(|q| q.written_again(node_id, &from, &to));
        }
    }

    /// Keep `planned` in `target`'s queue in one step with the withdrawal
    /// of the edits it replaces: `graph.enqueue`'s answer, or why not (a
    /// replaced edit the send driver took meanwhile is reason `moved`).
    /// One that takes them back only withdraws them.
    async fn keep(
        &self,
        target: &api::Target,
        source: &Source,
        planned: &crate::ui::Planned,
    ) -> Reply {
        let Opened { lifecycle, .. } = match self.open(target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        if let Some(error) = signals(&lifecycle, source, None).await {
            return reply(error);
        }
        let prepared = match GraphClient::new(source.clone()).mint(&planned.change) {
            Ok(prepared) => prepared,
            Err(refusal) => return reply(fail(refusal.code(), "payload")),
        };
        let replaces: Vec<&str> = planned
            .replaces
            .iter()
            .map(|joined| joined.request_id.as_str())
            .collect();
        let written = planned.written.as_slice();
        match lifecycle.with_queue(|q| {
            if planned.takes_back {
                // A marked node among them was never sent: the next look at what was written finds no
                // such node and forgets it.
                q.withdraw(&replaces, now_ms())
            } else {
                q.enqueue_written(&prepared, &replaces, written, now_ms())
            }
        }) {
            Ok(()) if planned.takes_back => Ok(json!({"ok": true})),
            Ok(()) => Ok(
                json!({"ok": true, "request_id": prepared.request().request_id,
                                "state": State::Queued.as_str()}),
            ),
            Err(LifecycleError::Queue(QueueError::Moved { .. })) => Err(OpError::new(
                ErrorCode::Conflict,
                "moved",
                crate::ui::SENDING,
            )),
            Err(error) => reply(lifecycle_error(&error)),
        }
    }
}
