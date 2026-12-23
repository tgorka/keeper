//! One encoder, shared: every domain embeds through it, and the context
//! engine may hold it too (JS/AD-8). It works on threads of its own, one for
//! questions and one for passages, so nobody who gives it work stands still
//! with it: a question waits for its answer so long and no longer, and a
//! writer goes on with its drive and finds what was made in its [`Mail`].

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_graph_api::Until;
use tokio::sync::Notify;

use crate::drive::lock;
use crate::follow::behind_others;
use crate::vectors::quantised;
use crate::Embedder;

/// The longest a question waits for its vector.
pub const PATIENCE: Duration = Duration::from_millis(400);

/// How often a question that waits looks whether anybody still does.
const LOOK: Duration = Duration::from_millis(20);

/// The questions whose vectors are kept: a page further, or a word taken
/// back, asks nothing again.
const KEPT: usize = 64;

/// The questions that wait at most. A person who types on has no use for
/// the older ones.
const WAITING: usize = 4;

/// How long a question the encoder refused is not put to it again.
const REFUSED: Duration = Duration::from_secs(2);

/// Words any encoder takes, to tell one that cannot now from a passage it
/// cannot take.
const PLAIN: &str = "a few plain words";

pub struct Encoder {
    embedder: Arc<dyn Embedder>,
    questions: Mutex<Questions>,
    answered: Condvar,
    passages: Mutex<Passages>,
}

#[derive(Default)]
struct Passages {
    line: VecDeque<Passage>,
    /// A thread is embedding them.
    embedding: bool,
    /// Nobody is there any more to take what is made.
    closed: bool,
}

/// A passage to embed, and for whom.
pub struct Passage {
    pub digest: Vec<u8>,
    pub words: String,
    pub mail: Arc<Mail>,
}

/// What became of a passage.
#[derive(Debug)]
pub enum Embedded {
    Made(Vec<i8>),
    /// The encoder cannot now.
    Refused,
    /// The encoder takes other words and not these.
    Cannot,
}

/// Where a writer finds what was made for it, and what wakes it.
#[derive(Default)]
pub struct Mail {
    made: Mutex<Vec<(Vec<u8>, Embedded)>>,
    /// Something was made, a stop is asked for, or a question found the file
    /// damaged.
    pub wake: Notify,
}

impl Mail {
    fn put(&self, digest: Vec<u8>, embedded: Embedded) {
        lock(&self.made).push((digest, embedded));
        self.wake.notify_one();
    }

    pub fn take(&self) -> Vec<(Vec<u8>, Embedded)> {
        std::mem::take(&mut *lock(&self.made))
    }

    /// A refusal is in it that its writer has not taken out yet.
    fn refused(&self) -> bool {
        lock(&self.made)
            .iter()
            .any(|(_, embedded)| matches!(embedded, Embedded::Refused))
    }
}

#[derive(Default)]
struct Questions {
    /// Not begun yet, the newest last.
    waiting: Vec<String>,
    /// The one the encoder has.
    begun: Option<String>,
    /// A thread is answering them.
    answering: bool,
    /// The newest last.
    known: VecDeque<Known>,
}

struct Known {
    text: String,
    vector: Option<Arc<Vec<i8>>>,
    at: Instant,
}

impl Questions {
    fn known(&self, text: &str) -> Option<&Known> {
        self.known
            .iter()
            .find(|k| k.text == text && (k.vector.is_some() || k.at.elapsed() < REFUSED))
    }
}

impl Encoder {
    pub fn new(embedder: Arc<dyn Embedder>) -> Arc<Self> {
        Arc::new(Self {
            embedder,
            questions: Mutex::default(),
            answered: Condvar::new(),
            passages: Mutex::default(),
        })
    }

    pub fn is(&self, embedder: &Arc<dyn Embedder>) -> bool {
        Arc::ptr_eq(&self.embedder, embedder)
    }

    pub fn profile(&self) -> &str {
        self.embedder.profile()
    }

    pub fn width(&self) -> usize {
        self.embedder.dimensions()
    }

    fn questions(&self) -> MutexGuard<'_, Questions> {
        self.questions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Has `text` embedded, on a thread of its own: the caller does the rest
    /// of its work and then [`Self::answer`]s.
    pub fn ask(self: &Arc<Self>, text: &str) {
        let mut questions = self.questions();
        if questions.known(text).is_some() || questions.begun.as_deref() == Some(text) {
            return;
        }
        questions.waiting.retain(|waiting| waiting != text);
        questions.waiting.push(text.to_owned());
        if questions.waiting.len() > WAITING {
            questions.waiting.remove(0);
        }
        if questions.answering {
            return;
        }
        let encoder = Arc::clone(self);
        let thread = std::thread::Builder::new().name("keeper-search-ask".to_owned());
        match thread.spawn(move || encoder.answer_all()) {
            Ok(_) => questions.answering = true,
            Err(error) => tracing::warn!(%error, "search: a question's meaning is not looked for"),
        }
    }

    fn answer_all(&self) {
        loop {
            let text = {
                let mut questions = self.questions();
                questions.begun = questions.waiting.pop();
                match questions.begun.clone() {
                    Some(text) => text,
                    None => {
                        questions.answering = false;
                        self.answered.notify_all();
                        return;
                    }
                }
            };
            let vector = self
                .embedded(|embedder| embedder.query(&text))
                .map(Arc::new);
            let mut questions = self.questions();
            questions.known.retain(|known| known.text != text);
            if questions.known.len() == KEPT {
                questions.known.pop_front();
            }
            questions.known.push_back(Known {
                text,
                vector,
                at: Instant::now(),
            });
            self.answered.notify_all();
        }
    }

    /// The vector of `text`, asked for `since`; `None` when the encoder
    /// refused it, or has not answered [`PATIENCE`] after that. It is kept
    /// when it comes, so asking the same again finds it. Nobody waits past
    /// `until`.
    pub fn answer(
        &self,
        text: &str,
        since: Instant,
        until: Option<&Until>,
    ) -> Option<Arc<Vec<i8>>> {
        let mut questions = self.questions();
        loop {
            if let Some(known) = questions.known(text) {
                return known.vector.clone();
            }
            let mut left = PATIENCE.checked_sub(since.elapsed())?;
            if let Some(until) = until {
                if until.over() {
                    return None;
                }
                left = left.min(LOOK);
            }
            questions = self
                .answered
                .wait_timeout(questions, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Has `passage` embedded when its turn comes. What becomes of it is put
    /// in its mail.
    pub fn give(self: &Arc<Self>, passage: Passage) {
        let mut passages = lock(&self.passages);
        if passages.closed {
            return;
        }
        // Its writer goes on giving until it looks in its mail, and would have
        // an encoder that has just refused asked again at once.
        if passage.mail.refused() {
            refuse(std::iter::once(passage));
            return;
        }
        passages.line.push_back(passage);
        if passages.embedding {
            return;
        }
        let encoder = Arc::clone(self);
        let thread = std::thread::Builder::new().name("keeper-search-embed".to_owned());
        let started = thread.spawn(move || {
            behind_others();
            encoder.embed_all();
        });
        match started {
            Ok(_) => passages.embedding = true,
            Err(error) => {
                tracing::warn!(%error, "search: nothing is embedded now");
                refuse(passages.line.drain(..));
            }
        }
    }

    /// No passage is begun any more. One the encoder has is let go of.
    pub fn close(&self) {
        let mut passages = lock(&self.passages);
        passages.closed = true;
        passages.line.clear();
    }

    fn embed_all(&self) {
        loop {
            let Passage {
                digest,
                words,
                mail,
            } = {
                let mut passages = lock(&self.passages);
                match passages.line.pop_front() {
                    Some(passage) => passage,
                    None => {
                        passages.embedding = false;
                        return;
                    }
                }
            };
            let embedded = self.embed(&words);
            if matches!(embedded, Embedded::Refused) {
                // It would refuse the rest as well: they are asked for again
                // when their writers have waited a while. All in one hold of
                // the line, so [`Self::give`] finds it in the mail.
                let mut passages = lock(&self.passages);
                mail.put(digest, embedded);
                refuse(passages.line.drain(..));
                continue;
            }
            mail.put(digest, embedded);
        }
    }

    fn embed(&self, words: &str) -> Embedded {
        let ask = |words: &str| {
            // Questions first. Bounded: one that is never answered is no
            // reason to stand still.
            let waited =
                self.answered
                    .wait_timeout_while(self.questions(), PATIENCE, |questions| {
                        questions.answering
                    });
            drop(waited);
            self.embedded(|embedder| embedder.passage(words))
        };
        if let Some(vector) = ask(words) {
            return Embedded::Made(vector);
        }
        // It, or the encoder? Only one that takes other words before and
        // after has nothing against us.
        if ask(PLAIN).is_none() {
            return Embedded::Refused;
        }
        match ask(words) {
            Some(vector) => Embedded::Made(vector),
            None if ask(PLAIN).is_none() => Embedded::Refused,
            None => Embedded::Cannot,
        }
    }

    /// What `embed` answers, when it is a vector. An embedder that panics has
    /// refused: neither who waits for it nor the index ends with it.
    fn embedded(&self, embed: impl Fn(&dyn Embedder) -> Option<Vec<f32>>) -> Option<Vec<i8>> {
        catch_unwind(AssertUnwindSafe(|| embed(self.embedder.as_ref())))
            .ok()
            .flatten()
            .and_then(|vector| self.kept(&vector))
    }

    /// `vector` as it is kept, when it is one of this encoder's.
    pub fn kept(&self, vector: &[f32]) -> Option<Vec<i8>> {
        (vector.len() == self.width())
            .then(|| quantised(vector))
            .flatten()
    }
}

fn refuse(passages: impl Iterator<Item = Passage>) {
    for passage in passages {
        passage.mail.put(passage.digest, Embedded::Refused);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Refuses everything, and counts what it was asked for.
    struct Refusing(AtomicUsize);

    impl Embedder for Refusing {
        fn profile(&self) -> &str {
            "refusing"
        }
        fn dimensions(&self) -> usize {
            1
        }
        fn query(&self, _: &str) -> Option<Vec<f32>> {
            None
        }
        fn passage(&self, _: &str) -> Option<Vec<f32>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            None
        }
    }

    /// A writer that gives one passage after another is refused them all by
    /// one refusal, those too that it gives after it, until it has looked in
    /// its mail.
    #[test]
    fn what_is_given_after_a_refusal_is_refused_unasked() {
        let refusing = Arc::new(Refusing(AtomicUsize::new(0)));
        let encoder = Encoder::new(Arc::clone(&refusing) as Arc<dyn Embedder>);
        let mail = Arc::new(Mail::default());
        let give = |n: u8| {
            encoder.give(Passage {
                digest: vec![n],
                words: format!("passage {n}"),
                mail: Arc::clone(&mail),
            });
        };
        let refused = |count: usize| {
            let until = Instant::now() + Duration::from_secs(10);
            while lock(&mail.made).len() < count {
                assert!(Instant::now() < until, "nothing came of it");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let asked = || refusing.0.load(Ordering::SeqCst);

        give(1);
        refused(1);
        assert_eq!(asked(), 2, "with its words, and with plain ones");
        give(2);
        give(3);
        refused(3);
        assert_eq!(asked(), 2, "not asked again");
        let made = mail.take();
        assert!(made.iter().all(|(_, e)| matches!(e, Embedded::Refused)));
        assert_eq!(
            made.into_iter()
                .map(|(digest, _)| digest)
                .collect::<Vec<_>>(),
            [[1], [2], [3]]
        );

        // Its writer knows now, and says itself when it asks again.
        give(4);
        refused(1);
        assert_eq!(asked(), 4);
    }
}
