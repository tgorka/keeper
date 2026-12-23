#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use keeper_messages_api::MAX_TEXT_BYTES;

use super::*;

/// The drafts in memory, and a store that fails when told to.
#[derive(Default)]
struct Memory {
    rows: Mutex<Vec<MessagesDraftVm>>,
    fails: Mutex<Option<StoreError>>,
}

impl Memory {
    fn rows(&self) -> Result<std::sync::MutexGuard<'_, Vec<MessagesDraftVm>>, StoreError> {
        match &*self.fails.lock().expect("fails") {
            Some(error) => Err(error.clone()),
            None => Ok(self.rows.lock().expect("rows")),
        }
    }
}

impl Store for Memory {
    fn all(&self) -> Result<Vec<MessagesDraftVm>, StoreError> {
        Ok(self.rows()?.clone())
    }
    fn add(&self, draft: &MessagesDraftVm) -> Result<(), StoreError> {
        self.rows()?.push(draft.clone());
        Ok(())
    }
    fn stands(&self, id: &str, state: MessagesDraftState) -> Result<(), StoreError> {
        for row in self.rows()?.iter_mut().filter(|row| row.id == id) {
            row.state = state;
        }
        Ok(())
    }
    fn remove(&self, id: &str) -> Result<(), StoreError> {
        self.rows()?.retain(|row| row.id != id);
        Ok(())
    }
}

const NOW: u64 = 1_766_400_000_000;

struct Time(AtomicU64);

impl Clock for Time {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Finds the one word `hunter2`.
struct Finds;

impl Redactor for Finds {
    fn finds_a_secret(&self, text: &str) -> bool {
        text.contains("hunter2")
    }
}

struct Bench {
    messages: Arc<Messages>,
    store: Arc<Memory>,
    time: Arc<Time>,
}

impl Bench {
    fn new() -> Self {
        let store = Arc::new(Memory::default());
        let time = Arc::new(Time(AtomicU64::new(NOW)));
        let messages = Messages::new(Lent {
            store: Arc::clone(&store) as Arc<dyn Store>,
            clock: Arc::clone(&time) as Arc<dyn Clock>,
            redactor: Arc::new(Finds),
        });
        Self {
            messages,
            store,
            time,
        }
    }

    fn draft(&self, text: &str) -> Result<MessagesDraftedVm, Fault> {
        self.messages.draft(MessagesDoor::Mcp, input(text))
    }

    fn left(&self, text: &str) -> String {
        self.draft(text).expect("kept").draft
    }

    fn settle(&self, id: &str, step: MessagesStep) -> Result<MessagesSettledVm, Fault> {
        self.messages.settle(&MessagesSettleInput {
            draft: id.to_owned(),
            step,
        })
    }

    fn drafts(&self) -> Vec<MessagesDraftVm> {
        self.messages.drafts().expect("read").drafts
    }

    fn state(&self, id: &str) -> Option<MessagesDraftState> {
        let mut drafts = self.drafts().into_iter();
        drafts.find(|draft| draft.id == id).map(|draft| draft.state)
    }

    fn later(&self, by: Duration) {
        let by = u64::try_from(by.as_millis()).expect("a time");
        self.time.0.fetch_add(by, Ordering::SeqCst);
    }
}

fn input(text: &str) -> MessagesDraftInput {
    MessagesDraftInput {
        room: "matrix:roomid/team:example.org".to_owned(),
        text: text.to_owned(),
        session: None,
        from: None,
    }
}

/// E05-REQ-03: what a program left stands as it was left, with its door, until
/// the person decides.
#[test]
fn a_draft_waits_as_it_was_left() {
    let bench = Bench::new();
    let answer = bench
        .messages
        .draft(
            MessagesDoor::Cli,
            MessagesDraftInput {
                session: Some("keeper://d/work/path/s/README.md".to_owned()),
                from: Some("release-bot".to_owned()),
                ..input("The build is green.\u{202e}")
            },
        )
        .expect("kept");
    assert_eq!(answer.state, MessagesDraftedState::Waiting);
    let [draft] = &bench.drafts()[..] else {
        panic!("one draft");
    };
    assert_eq!(draft.id, answer.draft);
    assert_eq!(draft.text, "The build is green.");
    assert_eq!(draft.room, "matrix:roomid/team:example.org");
    assert_eq!(draft.from.as_deref(), Some("release-bot"));
    assert_eq!(
        draft.session.as_deref(),
        Some("keeper://d/work/path/s/README.md")
    );
    assert_eq!(draft.door, MessagesDoor::Cli);
    assert_eq!(draft.at_ms, NOW);
    assert_eq!(draft.state, MessagesDraftState::Waiting);
}

/// E05-REQ-08: the answer is one shape, whatever became of what was left before,
/// and an equal draft gets another id: the first's fate is nobody's to read.
#[test]
fn an_answer_says_nothing_of_a_drafts_fate() {
    let bench = Bench::new();
    let first = bench.draft("same").expect("kept");
    let second = bench.draft("same").expect("kept");
    bench
        .settle(&first.draft, MessagesStep::Sending)
        .expect("sending");
    bench
        .settle(&first.draft, MessagesStep::Sent)
        .expect("sent");
    let third = bench.draft("same").expect("kept");
    let ids: BTreeSet<_> = [&first, &second, &third].map(|a| &a.draft).into();
    assert_eq!(ids.len(), 3);
    for answer in [first, second, third] {
        assert_eq!(answer.state, MessagesDraftedState::Waiting);
        assert_eq!(answer.draft.len(), 26, "an id, and no more");
    }
}

/// E05-REQ-03, limits: the 21st waits for one of the others to go.
#[test]
fn twenty_wait_and_no_more() {
    let bench = Bench::new();
    let ids: Vec<String> = (0..MAX_WAITING)
        .map(|n| bench.left(&format!("draft {n}")))
        .collect();
    let full = Err(Fault::Said(MessagesReason::DraftsWaiting));
    assert_eq!(bench.draft("one more"), full);
    // One that is being sent, or may have gone, still stands.
    bench
        .settle(&ids[0], MessagesStep::Sending)
        .expect("sending");
    assert_eq!(bench.draft("one more"), full);
    assert_eq!(bench.drafts().len(), MAX_WAITING);
    bench
        .settle(&ids[1], MessagesStep::Discarded)
        .expect("gone");
    assert!(bench.draft("one more").is_ok());
    assert_eq!(bench.draft("and another"), full);
}

/// INV-4: a secret is refused wherever it stands, and also when a character
/// nobody sees cuts it in two.
#[test]
fn a_secret_is_refused_and_nothing_is_kept() {
    let bench = Bench::new();
    let secret = Err(Fault::Said(MessagesReason::DraftSecret));
    for text in [
        "it is hunter2",
        "it is hun\u{200b}ter2",
        "hun\u{2060}\u{ad}ter2",
    ] {
        assert_eq!(bench.draft(text), secret, "{text:?}");
    }
    let named = MessagesDraftInput {
        from: Some("hunter2".to_owned()),
        ..input("hi")
    };
    let linked = MessagesDraftInput {
        session: Some("keeper://d/hunter2".to_owned()),
        ..input("hi")
    };
    for input in [named, linked] {
        assert_eq!(bench.messages.draft(MessagesDoor::Mcp, input), secret);
    }
    let long = "x".repeat(MAX_TEXT_BYTES + 1);
    assert!(bench.draft(&long).is_err());
    assert!(bench.drafts().is_empty());
}

/// E05-REQ-11: a draft is sent once. Of two that begin one is refused, whether it
/// would be sent or taken, and a step that does not follow changes nothing.
#[test]
fn a_draft_is_sent_once() {
    let bench = Bench::new();
    let unknown = Err(Fault::Said(MessagesReason::UnknownDraft));
    let id = bench.left("go");
    for early in [
        MessagesStep::Sent,
        MessagesStep::Taken,
        MessagesStep::Failed,
    ] {
        assert_eq!(bench.settle(&id, early), unknown, "{early:?}");
        assert_eq!(bench.state(&id), Some(MessagesDraftState::Waiting));
    }
    bench.settle(&id, MessagesStep::Sending).expect("sending");
    for late in [MessagesStep::Sending, MessagesStep::Discarded] {
        assert_eq!(bench.settle(&id, late), unknown, "{late:?}");
        assert_eq!(bench.state(&id), Some(MessagesDraftState::Sending));
    }
    // It did not go: it waits again, and can be sent again.
    bench.settle(&id, MessagesStep::Failed).expect("failed");
    assert_eq!(bench.state(&id), Some(MessagesDraftState::Waiting));
    bench.settle(&id, MessagesStep::Sending).expect("sending");
    bench.settle(&id, MessagesStep::Sent).expect("sent");
    assert_eq!(bench.state(&id), None);
    assert_eq!(bench.settle(&id, MessagesStep::Sending), unknown);
}

/// One the person takes is held first and gone only once they have it; one they
/// discard goes at once.
#[test]
fn a_draft_the_person_took_or_discarded_is_gone() {
    let bench = Bench::new();
    for (begins, step) in [
        (true, MessagesStep::Taken),
        (false, MessagesStep::Discarded),
    ] {
        let id = bench.left("mine now");
        if begins {
            bench.settle(&id, MessagesStep::Sending).expect("held");
        }
        let before = bench.messages.drafts().expect("read").revision;
        let after = bench.settle(&id, step).expect("gone").revision;
        assert!(after > before);
        assert!(bench.drafts().is_empty(), "{step:?}");
    }
}

/// A page that went away in the middle leaves a draft that may have gone, with no
/// new start of keeper's: everybody is told so, and it is not lost.
#[tokio::test]
async fn what_was_begun_and_not_ended_may_have_gone() {
    let bench = Bench::new();
    let id = bench.left("go");
    bench.settle(&id, MessagesStep::Sending).expect("sending");
    bench.later(SENDING_LASTS - Duration::from_millis(1));
    let held = bench.messages.drafts().expect("read");
    assert_eq!(held.drafts[0].state, MessagesDraftState::Sending);
    bench.later(Duration::from_millis(1));
    // Whoever waits for the list is woken by it, and long before the wait ends.
    let told = tokio::time::timeout(Duration::from_secs(5), bench.messages.next(held.revision));
    let told = told.await.expect("in time").expect("read");
    assert!(told.revision > held.revision);
    assert_eq!(told.drafts[0].state, MessagesDraftState::MaybeSent);
    // The page was only slow: its word is still heard.
    bench
        .settle(&id, MessagesStep::Sent)
        .expect("sent after all");
    assert!(bench.drafts().is_empty());
}

/// One that may have gone once says so again when the next try does not go.
#[test]
fn a_doubt_outlives_a_try_that_failed() {
    let bench = Bench::new();
    let id = bench.left("go");
    bench.settle(&id, MessagesStep::Sending).expect("sending");
    bench.later(SENDING_LASTS);
    assert_eq!(bench.state(&id), Some(MessagesDraftState::MaybeSent));
    bench.settle(&id, MessagesStep::Sending).expect("again");
    bench.settle(&id, MessagesStep::Failed).expect("failed");
    assert_eq!(bench.state(&id), Some(MessagesDraftState::MaybeSent));
}

/// E05-REQ-03: a draft nobody decided on goes after a week; one that may have been
/// sent asks until the person answers, however old it is.
#[test]
fn a_draft_does_not_wait_for_ever() {
    let bench = Bench::new();
    let old = bench.left("old");
    let asks = bench.left("may have gone");
    bench
        .store
        .stands(&asks, MessagesDraftState::MaybeSent)
        .expect("stopped");
    bench.later(KEPT_FOR - Duration::from_millis(1));
    assert_eq!(bench.drafts().len(), 2);
    let before = bench.messages.drafts().expect("read").revision;
    bench.later(Duration::from_millis(1));
    let after = bench.messages.drafts().expect("read");
    assert!(after.revision > before, "whoever waits is told");
    assert_eq!(bench.state(&old), None);
    assert_eq!(bench.state(&asks), Some(MessagesDraftState::MaybeSent));
    // Sent again and refused, it is still there.
    bench.settle(&asks, MessagesStep::Sending).expect("again");
    bench.settle(&asks, MessagesStep::Failed).expect("failed");
    assert_eq!(bench.state(&asks), Some(MessagesDraftState::MaybeSent));
    bench
        .settle(&asks, MessagesStep::Discarded)
        .expect("cleared");
    assert!(bench.drafts().is_empty());
}

/// Whoever waits hears of a draft when it comes, and is answered at once where
/// the list is another already.
#[tokio::test]
async fn whoever_waits_hears_of_a_draft() {
    let bench = Bench::new();
    let held = bench.messages.drafts().expect("read").revision;
    let messages = Arc::clone(&bench.messages);
    let waits = tokio::spawn(async move { messages.next(held).await });
    tokio::task::yield_now().await;
    assert!(!waits.is_finished());
    let id = bench.left("hello");
    let told = tokio::time::timeout(Duration::from_secs(5), waits);
    let told = told.await.expect("in time").expect("ran").expect("read");
    assert_eq!(told.drafts[0].id, id);
    assert!(told.revision > held);
    let at_once = tokio::time::timeout(Duration::from_secs(5), bench.messages.next(held));
    assert_eq!(at_once.await.expect("at once").expect("read"), told);
}

/// A store that is not open says that no draft is kept; one that fails says that,
/// and nothing of what it held.
#[test]
fn a_store_that_does_not_answer_is_said() {
    let bench = Bench::new();
    for (fails, fault) in [
        (
            StoreError::Closed,
            Fault::Said(MessagesReason::DraftsUnavailable),
        ),
        (StoreError::Failed("disk full".to_owned()), Fault::Store),
    ] {
        *bench.store.fails.lock().expect("fails") = Some(fails);
        assert_eq!(bench.draft("hi"), Err(fault));
        assert_eq!(bench.messages.drafts(), Err(fault));
        assert_eq!(bench.settle("x", MessagesStep::Sent), Err(fault));
    }
    *bench.store.fails.lock().expect("fails") = None;
    assert!(bench.drafts().is_empty());
}
