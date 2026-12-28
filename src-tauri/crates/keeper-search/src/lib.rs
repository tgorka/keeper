//! The search index of the drives this device holds (JS/AD-2, JS/AD-3):
//! words in FTS5 and meaning in vectors, over every node of a domain's
//! graph and every live file of its drive, one SQLite file per domain
//! beside its replica (`<replica>.search`).
//!
//! It reads the replica through [`keeper_ports::Source`]; what reads a
//! file's text ([`Texts`]) and what embeds a passage ([`Embedder`]) are
//! handed in by the composition. It ranks for `graph.search` through
//! [`keeper_graph_api::SearchIndex`]. Nothing here opens a network
//! connection. A composition may fetch what [`Texts`] lacks, by its own means
//! and of the files it chooses, one at a time and out of the way ([`fetch`]),
//! and tells of it as of any file that came ([`News`]).
//!
//! ```text
//! let indexes = Arc::new(Indexes::open(domains)); // reads the files, on a blocking thread
//! Arc::clone(&indexes).follow();                  // builds, then follows the replicas
//! // hand it to the graph module: it answers from what is there, at once
//! indexes.stop();                                 // before the replicas close
//! ```
//!
//! One process keeps an index: the one that owns the domain's replica. A
//! process that only asks opens it with [`Indexes::open_existing`].

mod cut;
mod drive;
mod encoder;
mod excerpt;
pub mod fetch;
mod fold;
mod follow;
mod html;
mod kind;
mod later;
mod lead;
mod left;
mod lists;
mod meaning;
mod question;
mod rank;
mod room;
mod store;
#[cfg(test)]
mod tests;
mod vectors;
mod write;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use keeper_graph_api::{SearchIndex, SearchQuestion, SearchRanking};
use keeper_ports::{Replica, Source};

use drive::Drive;
use encoder::Encoder;
use follow::Work;
use kind::Kind;
use room::Room;
pub use store::Unreadable;

/// A domain to index.
pub struct Domain {
    /// The agents server's address, as [`SearchIndex::rank`] is asked by it.
    pub server: String,
    pub source: Source,
    /// The general domain's replica: what it leaves out of the search is left
    /// out here too, unless this domain has a document of its own. `None` for
    /// the general domain itself, and where it is not on this device. No other
    /// row of it is read.
    pub default: Option<Arc<dyn Replica>>,
    /// There is a general domain beside this one and it cannot be read here, so
    /// what it leaves out is not known.
    pub is_default_away: bool,
    /// The index's file: `<replica>.search`. Its directory exists.
    pub file: PathBuf,
    pub texts: Arc<dyn Texts>,
    /// `None` where no model is installed: words alone. Domains given one
    /// embedder share it, a passage at a time.
    pub embedder: Option<Arc<dyn Embedder>>,
}

/// A live file whose text belongs in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its `files_entries` id.
    pub id: String,
    /// `sha256:<hex>` of the bytes the text is wanted of. Any others are
    /// [`Read::NotHere`].
    pub content_id: String,
    pub size: u64,
    pub media_type: Option<String>,
    pub name: String,
}

impl Entry {
    fn kind(&self) -> Option<Kind> {
        Kind::of(&self.name, self.media_type.as_deref(), self.size)
    }

    /// Whether it is a note or a plain text, as its name says or, where that
    /// does not, its type: Markdown, Org, reStructuredText or plain text. The
    /// index wants more than these, but who fills it may fetch these alone.
    #[must_use]
    pub fn is_note(&self) -> bool {
        self.kind().is_some_and(Kind::is_note)
    }

    /// Whether it is source code of at most 1 MiB, by its name alone and none
    /// that a tool wrote (D-68). A computer has these fetched after the notes.
    #[must_use]
    pub fn is_code(&self) -> bool {
        self.kind() == Some(Kind::Code)
    }

    /// The text `bytes` of it hold, as [`Read::of`]; but source code is UTF-8 or
    /// no text.
    #[must_use]
    pub fn read(&self, bytes: Vec<u8>) -> Read {
        match self.is_code() && std::str::from_utf8(&bytes).is_err() {
            true => Read::NotText,
            false => Read::of(bytes),
        }
    }
}

/// Where a file's text comes from, on this device alone.
///
/// Asked on a background thread, one file at a time, for files whose name or
/// type says they are text and that are at most 2 MiB. It may read a disk, and
/// never waits for a network: a file that is being fetched is
/// [`Read::NotHere`] until it came. A text that takes the index over ten
/// seconds to cut and write is put aside, so the others have their turn, and
/// tried twice more.
pub trait Texts: Send + Sync {
    fn read(&self, entry: &Entry) -> Read;

    /// How the lease stands under which [`Read::Lent`] texts are here. Asked at
    /// every question once there are any, so it is quick.
    fn lease(&self) -> Lease {
        Lease::Over
    }

    /// What became of the texts since the last call: those it names are asked
    /// for again. A future's poll: `cx` is woken when there is more.
    fn poll_news(&self, cx: &mut Context<'_>) -> Poll<News> {
        let _ = cx;
        Poll::Pending
    }

    /// The files `entries` names are wanted no more, though they are where they
    /// were: the drive leaves them out now, or there is no room for more source
    /// code. One that is wanted again is asked for again.
    fn let_go(&self, entries: &[String]) {
        let _ = entries;
    }

    /// Lets go of what was brought for the index and is no file's any more, as
    /// long as `goes_on` says so. Asked every quarter of an hour, when nothing
    /// else is to be done.
    fn tidy(&self, goes_on: &dyn Fn() -> bool) {
        let _ = goes_on;
    }
}

/// What a [`Texts`] tells of by itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// The files whose bytes came to this device, by their `files_entries` ids.
    pub came: Vec<String>,
    /// All that is lent now, once that changed: each file with the `content_id`
    /// it is lent of. Whatever else was lent is no more. `None` when it did not
    /// change, or only [`Texts::lease`] can tell.
    pub lent: Option<HashMap<String, String>>,
}

/// The time, for what waits for minutes. A test moves it.
#[derive(Debug, Default)]
pub struct Clock(Mutex<Duration>);

impl Clock {
    pub fn now(&self) -> Instant {
        Instant::now() + *drive::lock(&self.0)
    }

    /// For tests: as if so much time had passed.
    #[doc(hidden)]
    pub fn skip(&self, time: Duration) {
        *drive::lock(&self.0) += time;
    }
}

/// How a lease stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lease {
    /// For so much longer, unless it ends before.
    Runs(Duration),
    /// Nothing under it is shown now. In a moment it likely may be again, so
    /// the texts are kept.
    Renewing,
    /// Nothing under it is shown, nor kept once it has been so for ten minutes:
    /// a renewal that broke off is made up for soon.
    Over,
}

/// What a file's text is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    Text(String),
    /// A text whose bytes are on this device only as long as somebody lends
    /// them ([`Texts::lease`]). It answers, and stays in the index, no longer
    /// than that; the file's name does.
    Lent(String),
    /// Its bytes are not on this device. It is asked for again when they came
    /// ([`Texts::poll_news`]) or its own row changes, a few times in the minute
    /// after either; else once an hour.
    NotHere,
    /// As [`Read::NotHere`], but it may well be in a moment, so it is asked for
    /// a few times in the next minute.
    NotYet,
    /// Its bytes are no text: asked for again when they change.
    NotText,
}

impl Read {
    /// The text `bytes` hold. A NUL in the first 8 KiB, or much that is no
    /// UTF-8, is no text; a few letters of an older encoding are, with those
    /// letters lost.
    pub fn of(bytes: Vec<u8>) -> Self {
        write::decoded(bytes).map_or(Self::NotText, Self::Text)
    }
}

/// What turns words into vectors, on this device alone.
///
/// Both calls may take as long as they need, on threads of the index's own:
/// a question waits at most 400 ms for its vector and is then answered by
/// words. Calls may overlap: at most one [`Embedder::query`] and one
/// [`Embedder::passage`] at a time.
pub trait Embedder: Send + Sync {
    /// Names the model and how it is used. Vectors of another profile are
    /// replaced.
    fn profile(&self) -> &str;
    fn dimensions(&self) -> usize;
    /// `None` when it cannot now.
    fn query(&self, text: &str) -> Option<Vec<f32>>;
    /// `None` when it cannot now: asked again shortly, then less and less
    /// often. To tell that from a passage it can never take, a few plain
    /// words are asked for as well; one it refuses five times while it takes
    /// those is given up, until another profile comes. At most some 5 100
    /// characters, headings and what stands before them (where the file is, its
    /// tags, title and description) included, and under 20 KiB.
    fn passage(&self, text: &str) -> Option<Vec<f32>>;
}

/// The indexes of the domains a composition holds.
pub struct Indexes {
    drives: Vec<Arc<Drive>>,
    work: Arc<Work>,
}

impl Indexes {
    /// Opens the index of every domain, making those that are missing,
    /// damaged or of another version. It reads each file's vectors, some
    /// tenths of a second for a large drive. One that cannot be opened is
    /// told in the log and tried again by [`Self::follow`].
    pub fn open(domains: Vec<Domain>) -> Self {
        Self::open_as(domains, Unreadable::default())
    }

    /// As [`Self::open`], and what cannot be read becomes what `unreadable`
    /// says.
    pub fn open_as(domains: Vec<Domain>, unreadable: Unreadable) -> Self {
        Self::with(domains, true, room::MOST, unreadable)
    }

    /// Opens the indexes that are there, as they are now, to ask and never to
    /// write: for a process that asks once beside the one that keeps them.
    /// [`Self::follow`] does nothing.
    pub fn open_existing(domains: Vec<Domain>) -> Self {
        Self::with(domains, false, room::MOST, Unreadable::Stays)
    }

    /// With room for so many bytes of source code, all domains together.
    fn with(domains: Vec<Domain>, keep: bool, most: u64, unreadable: Unreadable) -> Self {
        let mut encoders: Vec<Arc<Encoder>> = Vec::new();
        let room = Arc::new(Room::new(most, domains.len()));
        let drives = domains
            .into_iter()
            .enumerate()
            .map(|(at, domain)| {
                let encoder = domain.embedder.as_ref().map(|embedder| {
                    match encoders.iter().find(|encoder| encoder.is(embedder)) {
                        Some(encoder) => Arc::clone(encoder),
                        None => {
                            let encoder = Encoder::new(Arc::clone(embedder));
                            encoders.push(Arc::clone(&encoder));
                            encoder
                        }
                    }
                });
                let room = (Arc::clone(&room), at);
                Arc::new(Drive::open(domain, encoder, keep, room, unreadable))
            })
            .collect();
        Self {
            drives,
            work: Arc::default(),
        }
    }

    /// Builds the indexes and follows the replicas, each domain on a thread
    /// of its own at low priority, until [`Self::stop`], the last handle is
    /// dropped or the replica closes. It needs no runtime. A second call
    /// does nothing.
    pub fn follow(self: Arc<Self>) {
        for drive in &self.drives {
            follow::start(drive, &self.work);
        }
    }

    /// Has the index of `domain` made anew though it cannot be read, because a
    /// person said so. What was there goes once the new one stands. The
    /// background work does it, so [`Self::follow`] comes first. Whether there
    /// is such a domain.
    pub fn make_anew(&self, server: &str, domain: &str) -> bool {
        let Some(drive) = self.drive(server, domain).filter(|drive| drive.keep) else {
            return false;
        };
        drive.anew.store(true, Ordering::Release);
        drive.mail.wake.notify_one();
        true
    }

    fn drive(&self, server: &str, domain: &str) -> Option<&Arc<Drive>> {
        self.drives
            .iter()
            .find(|drive| drive.source.database == domain && drive.server == server)
    }

    /// Ends the background work, for good, and waits for it at most 200 ms.
    /// What was read is kept, and the next start goes on from there. A call
    /// the embedder is in is not waited for, and what comes of it is let go. A
    /// question is still answered.
    pub fn stop(&self) {
        self.work.stop(&self.drives);
    }
}

impl Drop for Indexes {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SearchIndex for Indexes {
    /// Blocking: up to 400 ms where a question's meaning is looked for.
    /// `None` also while the index cannot be read, so its names still answer
    /// from the replica. Nothing, and no index, where the server refused this
    /// device.
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        self.drive(server, domain)?.rank(question)
    }

    fn problem(&self, server: &str, domain: &str) -> Option<String> {
        self.drive(server, domain)?.problem()
    }
}
