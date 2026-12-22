//! One encoder, shared: every domain embeds through it, and the context
//! engine may hold it too (JS/AD-8). A question goes before the passages
//! and waits for it so long and no longer; passages are embedded one at a
//! time, whichever domain they are of.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::store::Trouble;
use crate::vectors::quantised;
use crate::write::Stopping;
use crate::Embedder;

/// The longest a question waits for its vector.
pub const PATIENCE: Duration = Duration::from_millis(400);

/// The questions whose vectors are kept: a page further, or a word taken
/// back, asks nothing again.
const KEPT: usize = 64;

/// The questions that wait at most. A person who types on has no use for
/// the older ones.
const WAITING: usize = 4;

/// How often a passage that waits looks for a stop.
const LOOK: Duration = Duration::from_millis(20);

/// How long a question the encoder refused is not put to it again.
const REFUSED: Duration = Duration::from_secs(2);

pub struct Encoder {
    embedder: Arc<dyn Embedder>,
    questions: Mutex<Questions>,
    answered: Condvar,
}

#[derive(Default)]
struct Questions {
    /// Not begun yet, the newest last.
    waiting: Vec<String>,
    /// The one the encoder has.
    begun: Option<String>,
    /// A thread is answering them.
    answering: bool,
    /// The encoder has a passage.
    embedding: bool,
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
    /// when it comes, so asking the same again finds it.
    pub fn answer(&self, text: &str, since: Instant) -> Option<Arc<Vec<i8>>> {
        let mut questions = self.questions();
        loop {
            if let Some(known) = questions.known(text) {
                return known.vector.clone();
            }
            let left = PATIENCE.checked_sub(since.elapsed())?;
            questions = self
                .answered
                .wait_timeout(questions, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The vector of a passage. One passage at a time, whichever domain it is
    /// of, and none while a question waits.
    pub fn passage(&self, text: &str, stopping: Stopping<'_>) -> Result<Option<Vec<i8>>, Trouble> {
        let began = Instant::now();
        let mut questions = self.questions();
        // Bounded: an encoder that never answers is no reason to stand still.
        while questions.embedding || questions.answering && began.elapsed() < PATIENCE {
            stopping()?;
            questions = self
                .answered
                .wait_timeout(questions, LOOK)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        stopping()?;
        questions.embedding = true;
        drop(questions);
        let vector = self.embedded(|embedder| embedder.passage(text));
        self.questions().embedding = false;
        self.answered.notify_all();
        Ok(vector)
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
