//! The messages module (D-52): the drafts programs on this computer leave for
//! the person, kept on this device until the person sends, uses or discards
//! them. The contract, `keeper-messages-api`, says who reaches what.
//!
//! The module sends nothing and knows no room. [`Messages`] is its state: the
//! composition root makes one per data directory and hands it to every
//! composition, so whoever waits for a change outlives a new binding to this
//! device's domains. It lends it where drafts are kept, the time and keeper's
//! redactor ([`Lent`]).
//!
//! # Sent or taken once
//!
//! Whoever sends a draft, or takes its text into a message of the person's, begins
//! with [`MessagesStep::Sending`]: of two that begin one is refused, so nothing is
//! done with a draft before the module said yes. Who began gets a hold on it, new
//! each time, and only the hold that is live ends it: with `Sent` or `Taken`, and it
//! is gone, or with `Failed`, and it waits again. One that was begun and not ended
//! may have gone, after a start of keeper's or after [`SENDING_LASTS`]: the hold is
//! over, the draft asks the person, and is never lost. A word that comes later ends
//! nothing, and nothing is missed by that: should the message have gone after all,
//! the draft says already that it may have, and goes on saying so when whoever
//! begins next does not succeed.
//!
//! # What a program can learn
//!
//! Only what it said itself and that a limit is reached. Nothing here looks at a
//! room, so no answer and no time to answer depends on one. Two equal drafts are
//! two drafts: one id for both would say that the first still waits. That it may
//! leave another once [`MAX_WAITING`] waited does say that one of them is gone,
//! and not which, nor whether it was sent.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_messages_api::{
    MessagesDoor, MessagesDraftInput, MessagesDraftState, MessagesDraftVm, MessagesDraftedState,
    MessagesDraftedVm, MessagesDraftsVm, MessagesReason, MessagesSettleInput, MessagesSettledVm,
    MessagesStep, MAX_WAITING,
};
use tokio::sync::watch;

mod admit;
pub mod module;

/// A draft the person did not look at in this time goes, as every other
/// proposal of a program does.
pub const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long one that began to send or take a draft may be about it. A page that went
/// away meanwhile says nothing more.
pub const SENDING_LASTS: Duration = Duration::from_secs(30);
/// How long [`Messages::next`] waits before it answers the list as it is: less
/// than a call may take.
pub const NEXT_WAIT: Duration = Duration::from_secs(25);

/// Why a call was not answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// One of the contract's reasons, with its sentence.
    Said(MessagesReason),
    /// The program's own input: which field of it, and what one looks like.
    Input(&'static str, &'static str),
    /// The caller came through no door a draft is left by.
    NoDoor,
    /// What is kept could not be read or written.
    Store,
}

/// Why the store did not answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// This process keeps no drafts, or not yet.
    Closed,
    /// It could not be read or written: words with nothing of a draft in them.
    Failed(String),
}

/// Where the drafts are kept, across a start.
pub trait Store: Send + Sync {
    /// Every draft, oldest first.
    fn all(&self) -> Result<Vec<MessagesDraftVm>, StoreError>;
    fn add(&self, draft: &MessagesDraftVm) -> Result<(), StoreError>;
    fn stands(&self, id: &str, state: MessagesDraftState) -> Result<(), StoreError>;
    fn remove(&self, id: &str) -> Result<(), StoreError>;
}

/// The time, in milliseconds since the epoch.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// keeper's redactor, asked and not used: a text with a secret is refused whole.
pub trait Redactor: Send + Sync {
    fn finds_a_secret(&self, text: &str) -> bool;
}

/// What the composition root lends.
pub struct Lent {
    pub store: Arc<dyn Store>,
    pub clock: Arc<dyn Clock>,
    pub redactor: Arc<dyn Redactor>,
}

/// The drafts somebody holds now, to send or to take them, by their ids.
type Begun = HashMap<String, Beginning>;

struct Beginning {
    hold: String,
    at_ms: u64,
    /// It may have gone before this beginning already.
    doubted: bool,
}

/// The module's state, one per data directory.
pub struct Messages {
    lent: Lent,
    /// One change at a time: a limit counts what stands, a step looks at where
    /// its draft stands.
    turn: Mutex<Begun>,
    /// Begins at the time of the start, so that no number an earlier start gave
    /// is taken for this one's.
    revision: watch::Sender<u64>,
}

impl Messages {
    #[must_use]
    pub fn new(lent: Lent) -> Arc<Self> {
        let begins = lent.clock.now_ms();
        Arc::new(Self {
            lent,
            turn: Mutex::default(),
            revision: watch::Sender::new(begins),
        })
    }

    /// Keep a program's draft. The answer says that it waits, and nothing else.
    pub fn draft(
        &self,
        door: MessagesDoor,
        input: MessagesDraftInput,
    ) -> Result<MessagesDraftedVm, Fault> {
        let admitted = admit::admit(input)?;
        let words = [
            Some(&admitted.text),
            admitted.from.as_ref(),
            admitted.session.as_ref(),
        ];
        // The text made plain, so that no character a person does not see cuts a
        // secret in two.
        if words
            .into_iter()
            .flatten()
            .any(|words| self.lent.redactor.finds_a_secret(words))
        {
            return Err(Fault::Said(MessagesReason::DraftSecret));
        }
        let mut begun = self.turn();
        let waiting = self.standing(&mut begun)?.len();
        if waiting >= MAX_WAITING {
            return Err(Fault::Said(MessagesReason::DraftsWaiting));
        }
        let draft = MessagesDraftVm {
            id: ulid::Ulid::new().to_string(),
            room: admitted.room,
            text: admitted.text,
            session: admitted.session,
            from: admitted.from,
            door,
            at_ms: self.lent.clock.now_ms(),
            state: MessagesDraftState::Waiting,
        };
        self.lent.store.add(&draft).map_err(said)?;
        self.moved();
        tracing::info!(door = ?door, waiting = waiting + 1, "a program left a draft of a message");
        Ok(MessagesDraftedVm {
            draft: draft.id,
            state: MessagesDraftedState::Waiting,
        })
    }

    /// Every draft that stands, oldest first, and the list's revision.
    pub fn drafts(&self) -> Result<MessagesDraftsVm, Fault> {
        let mut begun = self.turn();
        let drafts = self.standing(&mut begun)?;
        Ok(MessagesDraftsVm {
            revision: *self.revision.borrow(),
            drafts,
        })
    }

    /// [`Self::drafts`] once its revision is another than `seen`, or after
    /// [`NEXT_WAIT`], or when one that was begun is no longer thought to go on.
    pub async fn next(&self, seen: u64) -> Result<MessagesDraftsVm, Fault> {
        let mut revision = self.revision.subscribe();
        // What ended by itself since is news, and moves the revision.
        self.drafts()?;
        let wait = self
            .ends_within()
            .map_or(NEXT_WAIT, |ends| ends.min(NEXT_WAIT));
        let passes = revision.wait_for(|now| *now != seen);
        // Late is an answer too; the sender lives as long as `self`.
        let _ = tokio::time::timeout(wait, passes).await;
        self.drafts()
    }

    /// Record what the person did with a draft. A step that does not follow from
    /// where the draft stands meets no such draft.
    pub fn settle(&self, input: &MessagesSettleInput) -> Result<MessagesSettledVm, Fault> {
        use MessagesDraftState::{MaybeSent, Sending, Waiting};

        let unknown = Fault::Said(MessagesReason::UnknownDraft);
        let mut begun = self.turn();
        let drafts = self.standing(&mut begun)?;
        let id = &input.draft;
        let draft = drafts.iter().find(|draft| draft.id == *id).ok_or(unknown)?;
        let store = &self.lent.store;
        let live = |begun: &Begun| {
            let held = begun.get(id).map(|beginning| &beginning.hold);
            held.is_some() && held == input.hold.as_ref()
        };
        let mut hold = None;
        match input.step {
            MessagesStep::Sending if draft.state != Sending => {
                store.stands(id, Sending).map_err(said)?;
                let beginning = Beginning {
                    hold: ulid::Ulid::new().to_string(),
                    at_ms: self.lent.clock.now_ms(),
                    doubted: draft.state == MaybeSent,
                };
                hold = Some(beginning.hold.clone());
                begun.insert(id.clone(), beginning);
            }
            MessagesStep::Sent | MessagesStep::Taken if live(&begun) => {
                store.remove(id).map_err(said)?;
                begun.remove(id);
            }
            MessagesStep::Failed if live(&begun) => {
                let doubted = begun.get(id).is_some_and(|beginning| beginning.doubted);
                // One the person was sending is never lost to its age: where it is too
                // old to wait, it goes on asking.
                let asks = doubted || self.is_old(draft);
                let state = if asks { MaybeSent } else { Waiting };
                store.stands(id, state).map_err(said)?;
                begun.remove(id);
            }
            MessagesStep::Discarded if draft.state != Sending => {
                store.remove(id).map_err(said)?;
            }
            MessagesStep::Sending
            | MessagesStep::Sent
            | MessagesStep::Taken
            | MessagesStep::Failed
            | MessagesStep::Discarded => {
                // A late word that it went needs no note: nobody begins anew but with a
                // draft that may have gone, and that doubt outlives what they do.
                return Err(unknown);
            }
        }
        Ok(MessagesSettledVm {
            revision: self.moved(),
            hold,
        })
    }

    fn turn(&self) -> MutexGuard<'_, Begun> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is kept now. One nobody decided in [`KEPT_FOR`] goes first; one that
    /// was begun and not ended in time asks whether it went, and stays until the
    /// person says so.
    fn standing(&self, begun: &mut Begun) -> Result<Vec<MessagesDraftVm>, Fault> {
        let store = &self.lent.store;
        let mut stand = Vec::new();
        let (mut old, mut lost) = (0, 0);
        for mut draft in store.all().map_err(said)? {
            if draft.state == MessagesDraftState::Waiting && self.is_old(&draft) {
                store.remove(&draft.id).map_err(said)?;
                old += 1;
                continue;
            }
            if draft.state == MessagesDraftState::Sending
                && self.goes_on(begun, &draft.id).is_none()
            {
                draft.state = MessagesDraftState::MaybeSent;
                store.stands(&draft.id, draft.state).map_err(said)?;
                begun.remove(&draft.id);
                lost += 1;
            }
            stand.push(draft);
        }
        if old + lost > 0 {
            self.moved();
            tracing::info!(
                old,
                lost,
                "drafts nobody decided on went, or were not ended"
            );
        }
        Ok(stand)
    }

    /// How long who began with `id` may still be about it.
    fn goes_on(&self, begun: &Begun, id: &str) -> Option<Duration> {
        let age = self
            .lent
            .clock
            .now_ms()
            .saturating_sub(begun.get(id)?.at_ms);
        let left = SENDING_LASTS.checked_sub(Duration::from_millis(age))?;
        (!left.is_zero()).then_some(left)
    }

    /// When the first of what was begun is no longer thought to go on.
    fn ends_within(&self) -> Option<Duration> {
        let begun = self.turn();
        let ends = begun.keys().filter_map(|id| self.goes_on(&begun, id));
        ends.min()
    }

    fn is_old(&self, draft: &MessagesDraftVm) -> bool {
        let age = self.lent.clock.now_ms().saturating_sub(draft.at_ms);
        Duration::from_millis(age) >= KEPT_FOR
    }

    /// The list changed: whoever waits for it is told.
    fn moved(&self) -> u64 {
        let mut now = 0;
        self.revision.send_modify(|revision| {
            *revision += 1;
            now = *revision;
        });
        now
    }
}

/// The store's failure as a caller hears it: its words are for the log.
fn said(error: StoreError) -> Fault {
    match error {
        StoreError::Closed => Fault::Said(MessagesReason::DraftsUnavailable),
        StoreError::Failed(error) => {
            tracing::warn!(%error, "the drafts of messages could not be read or written");
            Fault::Store
        }
    }
}

#[cfg(test)]
mod tests;
