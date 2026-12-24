//! Refusals a room's timeline missed, drawn as failed all the same.
//!
//! matrix-sdk 0.19 (as 0.20 and upstream `main`) wakes a room's sending task
//! before it broadcasts what it queued: a new request's local echo
//! (`RoomSendQueue::send_raw`, `RoomSendQueue::redact`) or a retry
//! (`SendHandle::unwedge`). A server that refuses the request inside that gap
//! gets its `SendError` broadcast first. The timeline cannot place a refusal
//! of an echo it does not have yet ("Timeline item not found, can't update
//! send state") and then draws the echo as not sent yet; a refused retry it
//! draws as failed and then, on the late `RetryEvent`, as not sent yet again.
//! Either way the item says it is sending for good while the refused request
//! holds the room's later sends, with no Retry or Cancel offered. A request
//! the server takes inside the gap is lost the same way: its `SentEvent`
//! comes first and the echo, or the retried item, stays "sending".
//!
//! The producer listens to the room's send queue itself, notes what it says
//! here, and draws an item the timeline still draws as not sent yet as failed
//! while its request stands refused, and as sent once the queue sent it.

use std::collections::{HashMap, HashSet};

use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedTransactionId, TransactionId};
use matrix_sdk::send_queue::{LocalEcho, LocalEchoContent, RoomSendQueue, RoomSendQueueUpdate};
use matrix_sdk_ui::timeline::{EventSendState, TimelineItem};
use tokio::sync::broadcast::{self, error::RecvError};

use keeper_core::vm::{SendState, TimelineItemVm};

/// What one send-queue update says about a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Note {
    /// The server refused the request for good: the queue holds it, and the
    /// room's later sends behind it, until it is retried or cancelled. A
    /// recoverable error is not one: the queue tries it again on its own,
    /// and keeper draws it as sending.
    Refused(OwnedTransactionId),
    /// The request was retried. It may have been refused again before this
    /// was said; only the queue knows ([`Missed::note`]'s `still_refused`).
    Retried(OwnedTransactionId),
    /// The request is gone from the queue, cancelled.
    Settled(OwnedTransactionId),
    /// The server took the request.
    Sent(OwnedTransactionId),
    /// The request deletes `redacts`.
    Deletes {
        txn: OwnedTransactionId,
        redacts: OwnedEventId,
    },
}

impl Note {
    /// What `update` says, if it is anything the drawing depends on.
    pub(super) fn of(update: &RoomSendQueueUpdate) -> Option<Note> {
        match update {
            RoomSendQueueUpdate::SendError {
                transaction_id,
                is_recoverable: false,
                ..
            } => Some(Note::Refused(transaction_id.clone())),
            RoomSendQueueUpdate::RetryEvent { transaction_id } => {
                Some(Note::Retried(transaction_id.clone()))
            }
            RoomSendQueueUpdate::CancelledLocalEvent { transaction_id } => {
                Some(Note::Settled(transaction_id.clone()))
            }
            RoomSendQueueUpdate::SentEvent { transaction_id, .. } => {
                Some(Note::Sent(transaction_id.clone()))
            }
            RoomSendQueueUpdate::NewLocalEvent(echo) => Note::deletes(echo),
            _ => None,
        }
    }

    /// What a queued request's local echo says: which event a deletion
    /// deletes, and whether the request stands refused.
    pub(super) fn of_echo(echo: &LocalEcho) -> Vec<Note> {
        let refused = match &echo.content {
            LocalEchoContent::Event { send_error, .. }
            | LocalEchoContent::Redaction { send_error, .. } => send_error.is_some(),
            LocalEchoContent::React { .. } => false,
        };
        let mut notes: Vec<Note> = Note::deletes(echo).into_iter().collect();
        if refused {
            notes.push(Note::Refused(echo.transaction_id.clone()));
        }
        notes
    }

    fn deletes(echo: &LocalEcho) -> Option<Note> {
        match &echo.content {
            LocalEchoContent::Redaction { redacts, .. } => Some(Note::Deletes {
                txn: echo.transaction_id.clone(),
                redacts: redacts.clone(),
            }),
            _ => None,
        }
    }
}

/// The request a note changed the drawing of: its own local echo, or the
/// event it deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Touched {
    txn: OwnedTransactionId,
    redacts: Option<OwnedEventId>,
}

/// What the drawing needs after the queue said something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    /// One request's items are drawn anew.
    One(Touched),
    /// The watch missed updates and read the queue again: every item is
    /// drawn anew.
    All,
}

/// A room's send queue, watched by its timeline's producer.
pub(super) struct Watch {
    queue: RoomSendQueue,
    /// `None` once the queue is gone: nothing more is said.
    updates: Option<broadcast::Receiver<RoomSendQueueUpdate>>,
    /// A retry said, its standing not yet read from the queue. Kept across
    /// a cancelled [`Watch::next`] so nothing said is lost.
    retried: Option<OwnedTransactionId>,
    /// Updates were missed, the queue not yet read again.
    lagged: bool,
    /// What the queue said so far.
    pub(super) missed: Missed,
}

impl Watch {
    /// Watch `queue` from now on, with what it holds now. A queue that is
    /// already gone says nothing.
    pub(super) async fn open(queue: RoomSendQueue) -> Watch {
        let mut watch = Watch {
            queue,
            updates: None,
            retried: None,
            lagged: false,
            missed: Missed::default(),
        };
        watch.read_again().await;
        watch
    }

    /// Subscribe to the queue anew and note what it holds.
    async fn read_again(&mut self) {
        match self.queue.subscribe().await {
            Ok((echoes, updates)) => {
                // What was sent is gone from the queue, so it is kept, with
                // the events its deletions delete; the rest is what the
                // queue holds now.
                let sent = std::mem::take(&mut self.missed.sent);
                let mut deletes = std::mem::take(&mut self.missed.deletes);
                deletes.retain(|txn, _| sent.contains(txn));
                self.missed = Missed {
                    sent,
                    deletes,
                    ..Missed::default()
                };
                for note in echoes.iter().flat_map(Note::of_echo) {
                    self.missed.note(note, false);
                }
                self.updates = Some(updates);
            }
            Err(error) => {
                tracing::warn!(%error, "timeline: the room's send queue cannot be watched");
                self.updates = None;
            }
        }
    }

    /// Whether the queue holds `txn` refused now.
    async fn refused_now(&self, txn: &TransactionId) -> bool {
        let Ok((echoes, _updates)) = self.queue.subscribe().await else {
            return false;
        };
        echoes
            .iter()
            .filter(|echo| *echo.transaction_id == *txn)
            .flat_map(Note::of_echo)
            .any(|note| matches!(note, Note::Refused(_)))
    }

    /// The next change of the drawing the queue says; never, once the queue
    /// is gone. Cancel-safe: a `select!` may drop it at any await.
    pub(super) async fn next(&mut self) -> Change {
        loop {
            if self.lagged {
                self.read_again().await;
                self.lagged = false;
                return Change::All;
            }
            if let Some(txn) = self.retried.clone() {
                let still_refused = self.refused_now(&txn).await;
                self.retried = None;
                if let Some(touched) = self.missed.note(Note::Retried(txn), still_refused) {
                    return Change::One(touched);
                }
                continue;
            }
            let Some(updates) = self.updates.as_mut() else {
                return std::future::pending().await;
            };
            let note = match updates.recv().await {
                Ok(update) => Note::of(&update),
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!(
                        missed,
                        "timeline: send-queue updates missed, reading the queue again"
                    );
                    self.lagged = true;
                    continue;
                }
                Err(RecvError::Closed) => {
                    self.updates = None;
                    continue;
                }
            };
            match note {
                Some(Note::Retried(txn)) => self.retried = Some(txn),
                Some(note) => {
                    if let Some(touched) = self.missed.note(note, false) {
                        return Change::One(touched);
                    }
                }
                None => {}
            }
        }
    }
}

/// The room's refused and sent requests as its send queue said them,
/// whatever the timeline made of them.
#[derive(Debug, Default)]
pub(super) struct Missed {
    refused: HashSet<OwnedTransactionId>,
    /// Requests the server took. Kept for the producer's life: the timeline
    /// may draw an echo of one as not sent yet at any later point.
    sent: HashSet<OwnedTransactionId>,
    deletes: HashMap<OwnedTransactionId, OwnedEventId>,
}

impl Missed {
    /// Take `note` in; for [`Note::Retried`], `still_refused` is whether
    /// the queue holds the request refused now. Returns the request whose
    /// drawing may have changed.
    pub(super) fn note(&mut self, note: Note, still_refused: bool) -> Option<Touched> {
        match note {
            Note::Refused(txn) => {
                if !self.refused.insert(txn.clone()) {
                    return None;
                }
                let redacts = self.deletes.get(&txn).cloned();
                Some(Touched { txn, redacts })
            }
            Note::Retried(txn) if still_refused => {
                // Refused again before the retry was said: the timeline now
                // draws it as not sent yet, this keeps it failed.
                self.refused.insert(txn.clone());
                let redacts = self.deletes.get(&txn).cloned();
                Some(Touched { txn, redacts })
            }
            Note::Retried(txn) => {
                // A retry the server already took was said after the
                // `SentEvent`: the timeline now draws it as not sent yet.
                let redacts = self.deletes.get(&txn).cloned();
                (self.refused.remove(&txn) || self.sent.contains(&txn))
                    .then_some(Touched { txn, redacts })
            }
            Note::Settled(txn) => {
                let redacts = self.deletes.remove(&txn);
                self.refused
                    .remove(&txn)
                    .then_some(Touched { txn, redacts })
            }
            Note::Sent(txn) => {
                self.refused.remove(&txn);
                let redacts = self.deletes.get(&txn).cloned();
                self.sent.insert(txn.clone());
                Some(Touched { txn, redacts })
            }
            Note::Deletes { txn, redacts } => {
                self.deletes.insert(txn.clone(), redacts.clone());
                let touched = self.refused.contains(&txn) || self.sent.contains(&txn);
                touched.then_some(Touched {
                    txn,
                    redacts: Some(redacts),
                })
            }
        }
    }

    /// Whether `item` is drawn from the request `touched` names.
    pub(super) fn touches(touched: &Touched, item: &TimelineItem) -> bool {
        let Some(ev) = item.as_event() else {
            return false;
        };
        ev.transaction_id() == Some(&*touched.txn)
            || touched
                .redacts
                .as_deref()
                .is_some_and(|redacts| ev.event_id() == Some(redacts))
    }

    /// `vm` as drawn from `item`, with a refusal or a send the timeline
    /// missed drawn as failed or sent.
    pub(super) fn correct(&self, item: &TimelineItem, mut vm: TimelineItemVm) -> TimelineItemVm {
        let Some(ev) = item.as_event() else {
            return vm;
        };
        match &mut vm {
            TimelineItemVm::Message { send_state, .. } => {
                if let Some(state) = self.message_state(ev.transaction_id(), ev.send_state()) {
                    *send_state = Some(state);
                }
            }
            TimelineItemVm::Redacted { send_state, .. } => {
                if let Some(state) = self.deletion_state(ev.event_id(), ev.redaction_send_state()) {
                    *send_state = Some(state);
                }
            }
            _ => {}
        }
        vm
    }

    /// What the queue says of `txn`, if anything.
    fn said(&self, txn: &TransactionId) -> Option<SendState> {
        if self.refused.contains(txn) {
            Some(SendState::Failed)
        } else if self.sent.contains(txn) {
            Some(SendState::Sent)
        } else {
            None
        }
    }

    /// The state of a local echo the timeline draws as not sent yet, where
    /// the queue says otherwise.
    fn message_state(
        &self,
        txn: Option<&TransactionId>,
        state: Option<&EventSendState>,
    ) -> Option<SendState> {
        if !matches!(state, Some(EventSendState::NotSentYet { .. })) {
            return None;
        }
        txn.and_then(|txn| self.said(txn))
    }

    /// The state of this account's deletion of `event_id`, which the
    /// timeline draws as not sent yet, where the queue says otherwise.
    fn deletion_state(
        &self,
        event_id: Option<&EventId>,
        state: Option<&EventSendState>,
    ) -> Option<SendState> {
        if !matches!(state, Some(EventSendState::NotSentYet { .. })) {
            return None;
        }
        let event_id = event_id?;
        self.deletes
            .iter()
            .filter(|(_, redacts)| **redacts == *event_id)
            .find_map(|(txn, _)| self.said(txn))
    }
}

#[cfg(test)]
mod tests {
    use super::{Missed, Note, Touched};
    use keeper_core::vm::SendState;
    use matrix_sdk::ruma::{owned_event_id, OwnedTransactionId};
    use matrix_sdk::send_queue::RoomSendQueueUpdate;
    use matrix_sdk_ui::timeline::EventSendState;

    fn txn(id: &str) -> OwnedTransactionId {
        id.into()
    }

    fn sending() -> EventSendState {
        EventSendState::NotSentYet { progress: None }
    }

    /// The race: the refusal is said before the deletion's local echo. The
    /// deletion reads as refused once its echo is known, whichever came
    /// first, and the second note redraws the stub.
    #[test]
    fn a_deletion_refused_before_its_echo_reads_as_refused() {
        let event = owned_event_id!("$mine:h");
        for refusal_first in [true, false] {
            let mut missed = Missed::default();
            let refused = Note::Refused(txn("d1"));
            let deletes = Note::Deletes {
                txn: txn("d1"),
                redacts: event.clone(),
            };
            let (first, second) = if refusal_first {
                (refused, deletes)
            } else {
                (deletes, refused)
            };
            missed.note(first, false);
            assert_eq!(
                missed.note(second, false),
                Some(Touched {
                    txn: txn("d1"),
                    redacts: Some(event.clone()),
                }),
                "refusal first: {refusal_first}"
            );
            let failed = Some(SendState::Failed);
            assert_eq!(
                missed.deletion_state(Some(&event), Some(&sending())),
                failed
            );
            // Another event's deletion, or one the timeline does not draw as
            // sending, is drawn as the timeline says.
            let other = owned_event_id!("$other:h");
            assert_eq!(missed.deletion_state(Some(&other), Some(&sending())), None);
            assert_eq!(missed.deletion_state(Some(&event), None), None);
        }
    }

    /// Cancel settles a refusal and a sent request reads as sent; a retry
    /// settles it unless the queue holds it refused again (the retry's own
    /// race).
    #[test]
    fn a_settled_or_retried_request_is_no_longer_refused_unless_refused_again() {
        let event = owned_event_id!("$mine:h");
        let refused_deletion = || {
            let mut missed = Missed::default();
            missed.note(Note::Refused(txn("d1")), false);
            missed.note(
                Note::Deletes {
                    txn: txn("d1"),
                    redacts: event.clone(),
                },
                false,
            );
            missed
        };
        let touched = Some(Touched {
            txn: txn("d1"),
            redacts: Some(event.clone()),
        });
        for (update, drawn) in [
            (
                RoomSendQueueUpdate::RetryEvent {
                    transaction_id: txn("d1"),
                },
                None,
            ),
            (
                RoomSendQueueUpdate::CancelledLocalEvent {
                    transaction_id: txn("d1"),
                },
                None,
            ),
            (
                RoomSendQueueUpdate::SentEvent {
                    transaction_id: txn("d1"),
                    event_id: owned_event_id!("$redaction:h"),
                },
                Some(SendState::Sent),
            ),
        ] {
            let mut missed = refused_deletion();
            let note = Note::of(&update).expect("a note");
            assert_eq!(missed.note(note, false), touched);
            assert_eq!(missed.deletion_state(Some(&event), Some(&sending())), drawn);
        }
        let mut missed = refused_deletion();
        assert_eq!(missed.note(Note::Retried(txn("d1")), true), touched);
        assert_eq!(
            missed.deletion_state(Some(&event), Some(&sending())),
            Some(SendState::Failed)
        );
    }

    /// The other side of the race: the server took a request before its
    /// echo was said, or before its retry was said. The item the timeline
    /// draws as not sent yet reads as sent, whichever came first.
    #[test]
    fn a_request_sent_before_its_echo_or_its_retry_reads_as_sent() {
        let mut missed = Missed::default();
        assert_eq!(
            missed.note(Note::Sent(txn("m1")), false),
            Some(Touched {
                txn: txn("m1"),
                redacts: None,
            })
        );
        let sent = Some(SendState::Sent);
        assert_eq!(
            missed.message_state(Some(&txn("m1")), Some(&sending())),
            sent
        );
        // The late `RetryEvent` redraws it, still as sent.
        assert!(missed.note(Note::Retried(txn("m1")), false).is_some());
        assert_eq!(
            missed.message_state(Some(&txn("m1")), Some(&sending())),
            sent
        );
        assert_eq!(
            missed.message_state(Some(&txn("m2")), Some(&sending())),
            None
        );

        let event = owned_event_id!("$mine:h");
        missed.note(Note::Sent(txn("d1")), false);
        let deletes = Note::Deletes {
            txn: txn("d1"),
            redacts: event.clone(),
        };
        assert!(missed.note(deletes, false).is_some(), "the stub is redrawn");
        assert_eq!(missed.deletion_state(Some(&event), Some(&sending())), sent);
    }

    /// A refused message reads as refused; a recoverable error is the
    /// queue's to retry and is not noted.
    #[test]
    fn a_refused_message_reads_as_refused_and_a_recoverable_error_does_not() {
        let mut missed = Missed::default();
        assert_eq!(
            missed.note(Note::Refused(txn("m1")), false),
            Some(Touched {
                txn: txn("m1"),
                redacts: None,
            })
        );
        assert_eq!(
            missed.note(Note::Refused(txn("m1")), false),
            None,
            "said once"
        );
        let failed = Some(SendState::Failed);
        assert_eq!(
            missed.message_state(Some(&txn("m1")), Some(&sending())),
            failed
        );
        assert_eq!(
            missed.message_state(Some(&txn("m2")), Some(&sending())),
            None
        );
        assert_eq!(missed.message_state(None, Some(&sending())), None);
        assert_eq!(
            missed.note(Note::Settled(txn("m2")), false),
            None,
            "never refused"
        );

        let error = |is_recoverable| RoomSendQueueUpdate::SendError {
            transaction_id: txn("m3"),
            error: std::sync::Arc::new(matrix_sdk::Error::InsufficientData),
            is_recoverable,
        };
        assert_eq!(Note::of(&error(true)), None);
        assert_eq!(Note::of(&error(false)), Some(Note::Refused(txn("m3"))));
    }
}
