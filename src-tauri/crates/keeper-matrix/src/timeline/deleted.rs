//! Deletions the SDK does not bring to a thread, or to its count (D-53).
//!
//! With more than one thread of a room in memory, matrix-sdk 0.20 gives a deletion
//! to whichever it finds first (`event_cache/caches/aggregator.rs`): the thread it
//! was in goes on showing the message, and the room goes on counting it. The room's
//! own copy of the event is right. So a thread's view asks the room for it
//! ([`Deletions`]), and the room's view takes from a thread's count each answer it
//! saw deleted, until the SDK counts anew ([`Uncounted`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use matrix_sdk::event_cache::{
    EventCacheDropHandles, RoomEventCache, RoomEventCacheUpdate, Subscriber, TimelineVectorDiffs,
};
use matrix_sdk::ruma::events::{AnySyncMessageLikeEvent, AnySyncTimelineEvent};
use matrix_sdk::ruma::{EventId, OwnedEventId};
use matrix_sdk::Room;
use matrix_sdk_ui::eyeball_im::{Vector, VectorDiff};
use matrix_sdk_ui::timeline::TimelineItem;
use tokio::sync::broadcast::error::RecvError;

use keeper_core::vm::{ThreadLastVm, ThreadVm, TimelineItemVm, TimelineOp};

/// What a view draws of deletions beside what the SDK says.
pub(super) struct Seen {
    /// Of a thread's view; `None` for the room's own.
    deletions: Option<Deletions>,
    uncounted: Uncounted,
}

impl Seen {
    pub(super) fn new(deletions: Option<Deletions>) -> Self {
        Self {
            deletions,
            uncounted: Uncounted::default(),
        }
    }

    /// Wait until the room took a deletion in; never for the room's own view.
    pub(super) async fn deletion(&mut self) {
        match &mut self.deletions {
            Some(deletions) => deletions.next().await,
            None => std::future::pending().await,
        }
    }

    /// Ask the room which of `items` are deleted; answers those not known before.
    pub(super) async fn ask<'i>(
        &mut self,
        items: impl Iterator<Item = &'i Arc<TimelineItem>>,
    ) -> Vec<OwnedEventId> {
        match &mut self.deletions {
            Some(deletions) => deletions.ask(items).await,
            None => Vec::new(),
        }
    }

    /// The item at `at` of `items` becomes `new`: the root of the thread whose count
    /// that changes, if it does.
    pub(super) fn changed(
        &mut self,
        items: &Vector<Arc<TimelineItem>>,
        at: usize,
        new: &TimelineItem,
    ) -> Option<OwnedEventId> {
        self.uncounted.changed(items, items.get(at)?, new)
    }

    /// Whether `item` is a message of a thread that the room knows to be deleted.
    pub(super) fn is_deleted(&self, item: &TimelineItem) -> bool {
        let event = item.as_event().and_then(|event| event.event_id());
        let deletions = self.deletions.as_ref();
        deletions.is_some_and(|deletions| event.is_some_and(|event| deletions.gone.contains(event)))
    }

    pub(super) fn correct(&self, item: &TimelineItem, vm: TimelineItemVm) -> TimelineItemVm {
        let vm = self.uncounted.correct(item, vm);
        match &self.deletions {
            Some(deletions) => deletions.correct(item, vm),
            None => vm,
        }
    }
}

/// An op that draws anew each of `items` that shows one of `events`. Without any, as
/// after nearly every change of a timeline, nothing is looked through.
pub(super) fn drawn_anew<'i>(
    items: impl IntoIterator<Item = &'i Arc<TimelineItem>>,
    events: &[OwnedEventId],
    draw: impl Fn(&Arc<TimelineItem>) -> TimelineItemVm,
) -> Vec<TimelineOp> {
    if events.is_empty() {
        return Vec::new();
    }
    let touched = items.into_iter().enumerate().filter(|(_, item)| {
        let event = item.as_event().and_then(|event| event.event_id());
        event.is_some_and(|event| events.iter().any(|one| one == event))
    });
    touched
        .map(|(at, item)| TimelineOp::Set {
            index: at as u32,
            item: draw(item),
        })
        .collect()
}

/// The messages of a thread the room knows to be deleted.
pub(super) struct Deletions {
    cache: RoomEventCache,
    _handles: Arc<EventCacheDropHandles>,
    updates: Subscriber<RoomEventCacheUpdate>,
    gone: HashSet<OwnedEventId>,
}

impl Deletions {
    pub(super) async fn watch(
        room: &Room,
    ) -> Result<Self, matrix_sdk::event_cache::EventCacheError> {
        let (cache, handles) = super::room_cache(room).await?;
        let (_events, updates) = cache.subscribe().await?;
        Ok(Self {
            cache,
            _handles: handles,
            updates,
            gone: HashSet::new(),
        })
    }

    /// Wait until the room took a deletion in, or may have.
    pub(super) async fn next(&mut self) {
        loop {
            match self.updates.recv().await {
                Ok(RoomEventCacheUpdate::UpdateTimelineEvents(TimelineVectorDiffs {
                    diffs,
                    ..
                })) if diffs.iter().any(deletes) => return,
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => return,
                // The client goes, and the thread's stream ends with it.
                Err(RecvError::Closed) => std::future::pending().await,
            }
        }
    }

    /// Ask the room about `items`: those not known deleted before and deleted.
    pub(super) async fn ask<'i>(
        &mut self,
        items: impl Iterator<Item = &'i Arc<TimelineItem>>,
    ) -> Vec<OwnedEventId> {
        let mut found = Vec::new();
        for item in items {
            let Some(event) = item.as_event().and_then(|event| event.event_id()) else {
                continue;
            };
            if self.gone.contains(event) {
                continue;
            }
            if let Ok(Some(copy)) = self.cache.find_event(event).await {
                if copy
                    .raw()
                    .deserialize()
                    .is_ok_and(|event| is_deleted(&event))
                {
                    self.gone.insert(event.to_owned());
                    found.push(event.to_owned());
                }
            }
        }
        found
    }

    /// `vm`, or that `item` was deleted, where the room says so and the thread not yet.
    pub(super) fn correct(&self, item: &TimelineItem, vm: TimelineItemVm) -> TimelineItemVm {
        let event = item.as_event().and_then(|event| event.event_id());
        if !event.is_some_and(|event| self.gone.contains(event)) {
            return vm;
        }
        match vm {
            TimelineItemVm::Message {
                key,
                sender,
                sender_display_name,
                timestamp,
                ..
            }
            | TimelineItemVm::Utd {
                key,
                sender,
                sender_display_name,
                timestamp,
            } => TimelineItemVm::Redacted {
                key,
                sender,
                sender_display_name,
                timestamp,
                send_state: None,
            },
            other => other,
        }
    }
}

fn is_deleted(event: &AnySyncTimelineEvent) -> bool {
    matches!(event, AnySyncTimelineEvent::MessageLike(message) if message.is_redacted())
}

/// Whether `diff` carries a deletion, or a message deleted.
fn deletes(diff: &VectorDiff<matrix_sdk::deserialized_responses::TimelineEvent>) -> bool {
    values(diff).any(|event| {
        event.raw().deserialize().is_ok_and(|event| {
            is_deleted(&event)
                || matches!(
                    event,
                    AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomRedaction(_))
                )
        })
    })
}

/// The one item of `items` that `diff` takes out.
pub(super) fn taken_out<'i>(
    diff: &VectorDiff<Arc<TimelineItem>>,
    items: &'i Vector<Arc<TimelineItem>>,
) -> Option<&'i Arc<TimelineItem>> {
    match diff {
        VectorDiff::Remove { index } => items.get(*index),
        VectorDiff::PopBack => items.last(),
        _ => None,
    }
}

/// What `diff` brings.
pub(super) fn values<T: Clone>(diff: &VectorDiff<T>) -> impl Iterator<Item = &T> {
    let (many, one) = match diff {
        VectorDiff::Append { values } | VectorDiff::Reset { values } => (Some(values), None),
        VectorDiff::PushFront { value }
        | VectorDiff::PushBack { value }
        | VectorDiff::Insert { value, .. }
        | VectorDiff::Set { value, .. } => (None, Some(value)),
        _ => (None, None),
    };
    many.into_iter().flat_map(Vector::iter).chain(one)
}

/// The answers a room's view saw deleted and the SDK still counts, by the root of
/// their thread.
#[derive(Default)]
struct Uncounted(HashMap<OwnedEventId, Lost>);

/// What a thread lost since the SDK counted `at` answers.
struct Lost {
    at: u32,
    gone: HashSet<OwnedEventId>,
    /// The newest answer left that the view shows; `None` when it shows none.
    last: Option<ThreadLastVm>,
}

/// How many answers the SDK counts under `item`, when a thread begins with it.
fn counted(item: &TimelineItem) -> Option<u32> {
    Some(item.as_event()?.content().thread_summary()?.num_replies)
}

fn begins<'i>(
    items: &'i Vector<Arc<TimelineItem>>,
    root: &EventId,
) -> Option<&'i Arc<TimelineItem>> {
    items.iter().find(|item| {
        let event = item.as_event().and_then(|event| event.event_id());
        event == Some(root)
    })
}

/// The newest answer in the thread at `root` that `items` show, without `gone`.
fn newest_left(
    items: &Vector<Arc<TimelineItem>>,
    root: &EventId,
    gone: &HashSet<OwnedEventId>,
) -> Option<ThreadLastVm> {
    let shown = items.iter().rev().filter_map(|item| item.as_event());
    let mut answers = shown.filter(|shown| {
        let of = shown.content().thread_root();
        let deleted = shown.event_id().is_some_and(|event| gone.contains(event));
        of.as_deref() == Some(root) && !deleted && !shown.content().is_redacted()
    });
    let left = answers.next()?;
    let (sender, profile) = (left.sender(), left.sender_profile());
    Some(super::last_answer(sender, profile, left.timestamp()))
}

impl Uncounted {
    /// `old` became `new` among `items`: the root whose count that changes, if it does.
    fn changed(
        &mut self,
        items: &Vector<Arc<TimelineItem>>,
        old: &TimelineItem,
        new: &TimelineItem,
    ) -> Option<OwnedEventId> {
        let (old, new) = (old.as_event()?, new.as_event()?);
        let event = new.event_id()?;
        match (old.content().is_redacted(), new.content().is_redacted()) {
            (false, true) => {
                let root = old.content().thread_root()?;
                let now = counted(begins(items, &root)?)?;
                let entry = self.0.entry(root.clone());
                let lost = entry.or_insert_with(|| Lost {
                    at: now,
                    gone: HashSet::new(),
                    last: None,
                });
                if lost.at != now {
                    lost.at = now;
                    lost.gone.clear();
                }
                lost.gone.insert(event.to_owned());
                lost.last = newest_left(items, &root, &lost.gone);
                Some(root)
            }
            // A deletion taken back. `items` do not hold the message as it is again.
            (true, false) => {
                let root = new.content().thread_root()?;
                let lost = self.0.get_mut(&root)?;
                if !lost.gone.remove(event) {
                    return None;
                }
                let back = super::last_answer(new.sender(), new.sender_profile(), new.timestamp());
                let left = newest_left(items, &root, &lost.gone);
                lost.last = left
                    .filter(|left| left.timestamp > back.timestamp)
                    .or(Some(back));
                Some(root)
            }
            _ => None,
        }
    }

    /// `vm` of `item`, its count without the answers seen deleted since the SDK
    /// counted. Once it counts again, its number is the right one.
    fn correct(&self, item: &TimelineItem, mut vm: TimelineItemVm) -> TimelineItemVm {
        let TimelineItemVm::Message { thread, .. } = &mut vm else {
            return vm;
        };
        let Some(ThreadVm::Begins { answers, last, .. }) = thread.as_deref_mut() else {
            return vm;
        };
        let event = item.as_event();
        let known = event.and_then(|event| self.0.get(event.event_id()?));
        let Some(lost) = known.filter(|lost| Some(lost.at) == counted(item)) else {
            return vm;
        };
        let gone = u32::try_from(lost.gone.len()).unwrap_or(u32::MAX);
        *answers = lost.at.saturating_sub(gone);
        if gone > 0 {
            last.clone_from(&lost.last);
        }
        if *answers == 0 {
            *thread = None;
        }
        vm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change that deletes nothing, which is nearly every one, does not look through
    /// the loaded history.
    #[test]
    fn nothing_to_draw_anew_looks_at_no_item() {
        let history = std::iter::from_fn(|| -> Option<&'static Arc<TimelineItem>> {
            panic!("the history was looked through")
        });
        let ops = drawn_anew(history, &[], |_| unreachable!("nothing is drawn"));
        assert!(ops.is_empty());
    }
}
