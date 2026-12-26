//! One domain's index as its writer and its questions share it.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};
use std::time::Duration;

use keeper_graph_api::{GraphSearchIndexVm, GraphSearchState, SearchQuestion, SearchRanking};
use keeper_ports::{LinkState, Replica, Source};
use rusqlite::{Connection, InterruptHandle};

use crate::encoder::{Encoder, Mail};
use crate::fold::each_word_of;
use crate::meaning::Meaning;
use crate::room::Room;
use crate::store::{self, IndexFile, Readers, Trouble, Unreadable};
use crate::vectors::Vectors;
use crate::write::{self, State};
use crate::{rank, Clock, Domain, Lease, Texts};

pub struct Drive {
    pub server: String,
    pub source: Source,
    /// The general domain's, for what the drive leaves out ([`crate::left`]).
    pub default: Option<Arc<dyn Replica>>,
    pub file: IndexFile,
    pub texts: Arc<dyn Texts>,
    pub encoder: Option<Arc<Encoder>>,
    /// The longest one file's text is worked on ([`write::TOO_LONG`]).
    pub too_long: Duration,
    /// The room there is for source code, and this drive's place in it.
    pub room: Arc<Room>,
    pub at: usize,
    /// How long a lease has been over.
    pub clock: Clock,
    /// This process writes the index.
    pub keep: bool,
    pub readers: Readers,
    pub mail: Arc<Mail>,
    /// What a question met that the writer is to see to.
    pub met: Mutex<Option<Trouble>>,
    /// Somebody said that the index is to be made anew.
    pub anew: AtomicBool,
    /// Why the search cannot go on, for the person who asks.
    problem: Mutex<Option<String>>,
    /// The server refused this device, whatever became of the replica since.
    refused: AtomicBool,
    /// Stops what the writer's connection is doing.
    pub interrupt: Mutex<Option<InterruptHandle>>,
    /// The writer's connection, until its thread takes it.
    pub writer: Mutex<Option<Connection>>,
    pub following: AtomicBool,
    /// There is a file to ask, and `memory` is of it.
    ready: AtomicBool,
    memory: RwLock<Memory>,
    progress: Mutex<Progress>,
}

/// What a question needs of every thing at once, beside the file. It may be
/// a commit ahead of what a question reads there; numbers are never given
/// again, so what does not match is only missing.
#[derive(Default)]
pub struct Memory {
    /// By their numbers.
    things: Vec<Known>,
    /// There with an encoder alone.
    pub vectors: Option<Vectors>,
}

/// What is known of a thing without reading its row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Known {
    /// Its folder, and the node it is a file of; 0 for none.
    folder: u32,
    home: u32,
    /// Its row's `changed`.
    pub changed: i64,
    pub node: bool,
    /// Its text is lent.
    pub lent: bool,
    /// It is source code, and the drive does not leave its words out.
    pub code: bool,
    pub name: Name,
}

impl Known {
    pub fn new(folder: i64, home: i64, changed: i64, node: bool, title: &str) -> Self {
        Self {
            // Folders and nodes are counted in the thousands.
            folder: u32::try_from(folder).unwrap_or_default(),
            home: u32::try_from(home).unwrap_or_default(),
            changed,
            node,
            lent: false,
            code: false,
            name: Name::of(title),
        }
    }

    pub fn of_code(self, code: bool) -> Self {
        Self { code, ..self }
    }
}

/// How many words a title has, and what each begins with: enough to say how
/// much of it a question can be, and most often exactly how much.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Name {
    words: u8,
    /// The first two bytes of each word as it is folded, of the first ones.
    begins: [[u8; 2]; 8],
}

impl Name {
    pub fn of(title: &str) -> Self {
        let mut name = Self::default();
        let words = each_word_of(title, &[true; 256], |at, _, word| {
            if let Some(begins) = name.begins.get_mut(at) {
                *begins = beginning(word);
            }
        });
        name.words = u8::try_from(words).unwrap_or(u8::MAX);
        name
    }

    pub fn words(self) -> usize {
        self.words.into()
    }

    /// The words told that begin as `word` does, by their places.
    fn like(&self, word: &str) -> impl Iterator<Item = usize> + '_ {
        let ([first, second], long) = (beginning(word), word.len() > 1);
        let told = self.begins.iter().take(self.words()).enumerate();
        told.filter(move |(_, held)| held[0] == first && (!long || held[1] == second))
            .map(|(at, _)| at)
    }

    /// How many of its words may be `word`, or begin with it.
    pub fn most_of(&self, word: &str) -> usize {
        self.like(word).count() + self.words().saturating_sub(self.begins.len())
    }

    /// The place of `word`, which is one of them, when no other could be it.
    pub fn place_of(&self, word: &str) -> Option<usize> {
        let mut like = self.like(word);
        let at = like.next()?;
        (like.next().is_none() && self.words() <= self.begins.len()).then_some(at)
    }
}

/// The first two bytes of a folded word, 0 for none.
fn beginning(word: &str) -> [u8; 2] {
    let mut bytes = word.bytes();
    [(); 2].map(|()| bytes.next().unwrap_or_default())
}

/// A change to [`Memory`], made once the commit it is of is.
pub enum Change {
    Thing {
        thing: i64,
        known: Known,
    },
    Home {
        thing: i64,
        home: i64,
    },
    /// Whether the text the thing has now is lent.
    Lent {
        thing: i64,
        lent: bool,
    },
    /// The thing's vectors go: of its description, or of its text.
    Unsaid {
        thing: i64,
        description: bool,
    },
    /// The vector the row has from now on.
    Said {
        row: i64,
        vector: Vec<i8>,
    },
}

impl Memory {
    /// The things counted, numbers given up included.
    pub fn things(&self) -> usize {
        self.things.len()
    }

    /// The homes of the things in `folders`.
    pub fn homes_in<'a>(&'a self, folders: &'a HashSet<i64>) -> impl Iterator<Item = i64> + 'a {
        let things = (0_i64..).zip(&self.things);
        things
            .filter(|(_, known)| folders.contains(&i64::from(known.folder)))
            .map(|(thing, _)| self.home(thing))
    }

    /// Nothing of a number given up.
    pub fn known(&self, thing: i64) -> Known {
        let index = usize::try_from(thing).ok();
        index
            .and_then(|index| self.things.get(index))
            .copied()
            .unwrap_or_default()
    }

    pub fn folder(&self, thing: i64) -> i64 {
        self.known(thing).folder.into()
    }

    /// The thing a hit on `thing` is a hit of: a file's node, or itself.
    pub fn home(&self, thing: i64) -> i64 {
        match self.known(thing).home {
            0 => thing,
            home => home.into(),
        }
    }

    fn place(&mut self, thing: i64, known: Known) {
        let Ok(index) = usize::try_from(thing) else {
            return;
        };
        if self.things.len() <= index {
            self.things.resize(index + 1, Known::default());
        }
        self.things[index] = known;
    }

    fn apply(&mut self, changes: Vec<Change>) {
        // Vectors go in one sweep before any comes: a text taken again drops
        // its old ones and brings its new, and a new one takes the place of
        // the one its row had, which answered until now.
        let mut unsaid: HashSet<(i64, bool)> = HashSet::new();
        let mut said: HashSet<i64> = HashSet::new();
        for change in &changes {
            match change {
                Change::Unsaid { thing, description } => {
                    unsaid.insert((*thing, *description));
                }
                Change::Said { row, .. } => {
                    said.insert(*row);
                }
                _ => {}
            }
        }
        if let Some(vectors) = &mut self.vectors {
            if !(unsaid.is_empty() && said.is_empty()) {
                vectors.drop_where(|row| {
                    said.contains(&row)
                        || unsaid.contains(&(store::thing_of(row), store::names_row(row)))
                });
            }
        }
        for change in changes {
            match change {
                // Its row is told anew, not its text.
                Change::Thing { thing, known } => {
                    let lent = self.known(thing).lent;
                    self.place(thing, Known { lent, ..known });
                }
                Change::Lent { thing, lent } => {
                    let known = self.known(thing);
                    self.place(thing, Known { lent, ..known });
                }
                Change::Home { thing, home } => {
                    let home = u32::try_from(home).unwrap_or_default();
                    let known = self.known(thing);
                    self.place(thing, Known { home, ..known });
                }
                Change::Unsaid { .. } => {}
                Change::Said { row, vector } => {
                    if let Some(vectors) = &mut self.vectors {
                        vectors.add(row, &vector);
                    }
                }
            }
        }
    }
}

/// How far the index is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// It has listed the whole drive at least once.
    pub whole: bool,
    /// The files whose text belongs, by what became of it.
    pub due: u32,
    pub held: u32,
    pub missing: u32,
    /// The texts here that are lent, and those of them that count as held.
    pub lent: u32,
    lent_held: u32,
    /// Passages not embedded yet.
    pub unsaid: u32,
}

impl Progress {
    pub fn read(db: &Connection) -> Result<Self, Trouble> {
        let mut progress = Self {
            whole: store::get(db, "whole")?.is_some(),
            ..Self::default()
        };
        let mut states = db.prepare_cached("SELECT state, count(*) FROM texts GROUP BY state")?;
        let mut rows = states.query([])?;
        while let Some(row) = rows.next()? {
            let count = row.get(1)?;
            match State::of(row.get(0)?) {
                State::Due => progress.due = count,
                State::Held => progress.held = count,
                State::Missing | State::Slow | State::Full => progress.missing += count,
                State::NotText => {}
            }
        }
        // Asked for only to know whether it is lent still: its words are here
        // all the while.
        let again: u32 = db
            .prepare_cached("SELECT count(*) FROM texts WHERE state = ?1 AND held = content")?
            .query_row([State::Due as i64], |row| row.get(0))?;
        progress.due -= again.min(progress.due);
        progress.held += again;
        (progress.lent, progress.lent_held) = db
            .prepare_cached(
                "SELECT count(*), coalesce(sum(held = content), 0) FROM texts WHERE lent <> 0",
            )?
            .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        progress.unsaid = db
            .prepare_cached("SELECT count(*) FROM meanings WHERE due > 0")?
            .query_row([], |row| row.get(0))?;
        Ok(progress)
    }
}

impl Drive {
    pub fn open(
        domain: Domain,
        encoder: Option<Arc<Encoder>>,
        keep: bool,
        (room, at): (Arc<Room>, usize),
        unreadable: Unreadable,
    ) -> Self {
        let file = IndexFile::new(domain.file, unreadable);
        let drive = Self {
            server: domain.server,
            source: domain.source,
            default: domain.default,
            readers: Readers::new(file.clone()),
            file,
            texts: domain.texts,
            encoder,
            too_long: write::TOO_LONG,
            room,
            at,
            clock: Clock::default(),
            keep,
            mail: Arc::default(),
            refused: AtomicBool::new(false),
            met: Mutex::default(),
            anew: AtomicBool::new(false),
            problem: Mutex::default(),
            interrupt: Mutex::default(),
            writer: Mutex::default(),
            following: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            memory: RwLock::default(),
            progress: Mutex::default(),
        };
        let opened = if keep && drive.closed() {
            // Its domain is let go, and its file may be gone with it: none is
            // made anew.
            Ok(())
        } else if keep {
            drive.file.open().and_then(|db| {
                let db = match drive.load(&db) {
                    // Damaged past its first pages.
                    Err(trouble @ (Trouble::Damaged(_) | Trouble::Refused(_))) => {
                        drop(db);
                        let db = drive.file.instead_of(trouble)?;
                        drive.load(&db)?;
                        db
                    }
                    loaded => {
                        loaded?;
                        db
                    }
                };
                *lock(&drive.writer) = Some(db);
                Ok(())
            })
        } else {
            match drive.file.path().exists() {
                true => drive.readers.with(|db, _| match store::current(db)? {
                    true => drive.load(db),
                    false => Ok(()),
                }),
                false => Ok(()),
            }
        };
        if let Err(error) = opened {
            tracing::warn!(
                domain = %drive.source.database, %error,
                "search: this domain's index could not be opened"
            );
            // The writer tries again, and says what it still meets then.
            if !keep || error.is_of_the_file() {
                drive.tell(&error);
            }
        }
        drive
    }

    /// Reads what questions need beside the file, and says they may be asked.
    pub fn load(&self, db: &Connection) -> Result<(), Trouble> {
        let mut memory = Memory::default();
        let mut things = db.prepare(
            "SELECT id, folder, home, changed, node IS NOT NULL, title FROM things ORDER BY id",
        )?;
        let mut rows = things.query([])?;
        while let Some(row) = rows.next()? {
            let title = row.get_ref(5)?.as_str().unwrap_or_default();
            let known = Known::new(row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, title);
            memory.place(row.get(0)?, known);
        }
        let mut texts =
            db.prepare("SELECT thing, lent, code FROM texts WHERE lent <> 0 OR code <> 0")?;
        let mut rows = texts.query([])?;
        while let Some(row) = rows.next()? {
            let thing = row.get(0)?;
            let (lent, code) = (row.get(1)?, row.get(2)?);
            let known = memory.known(thing);
            memory.place(
                thing,
                Known {
                    lent,
                    code,
                    ..known
                },
            );
        }
        if self.keep {
            self.room.share(self.at, |_| write::held_code(db))?;
        }
        // Another profile's vectors, until the writer replaces them, are of no
        // use to anyone.
        let profile = self.encoder.as_ref().map(|encoder| encoder.profile());
        let current = store::get(db, "profile")?.as_deref() == profile;
        if let Some(encoder) = &self.encoder {
            let mut vectors = Vectors::new(encoder.width(), Meaning::of(encoder.profile()));
            if current {
                let mut said = db.prepare(
                    "SELECT m.id, v.vector FROM meanings m JOIN vectors v ON v.digest = m.digest \
                     WHERE m.due = 0",
                )?;
                let mut rows = said.query([])?;
                while let Some(row) = rows.next()? {
                    vectors.add(
                        row.get(0)?,
                        &signed(row.get_ref(1)?.as_blob().unwrap_or(&[])),
                    );
                }
            }
            tracing::debug!(
                domain = %self.source.database, vectors = vectors.len(), bytes = vectors.bytes(),
                "search: vectors in memory"
            );
            memory.vectors = Some(vectors);
        }
        let mut progress = Progress::read(db)?;
        if self.encoder.is_some() && !current {
            // Every one of them is to be embedded, though none is marked yet.
            progress.unsaid =
                db.query_row("SELECT count(*) FROM meanings", [], |row| row.get(0))?;
        }
        *self.memory.write().unwrap_or_else(PoisonError::into_inner) = memory;
        self.set_progress(progress);
        self.ready.store(true, Ordering::Release);
        Ok(())
    }

    /// Says that the search cannot go on, and why: one sentence.
    pub fn tell(&self, trouble: &Trouble) {
        let domain = &self.source.database;
        let names = "so only names are searched";
        let said = match trouble {
            Trouble::Refused(_) => {
                format!("The search index of {domain} cannot be opened on this device, {names}.")
            }
            Trouble::Damaged(_) => format!("The search index of {domain} is damaged, {names}."),
            _ if !self.keep || !self.ready.load(Ordering::Acquire) => {
                format!("The search index of {domain} cannot be read, {names}.")
            }
            _ => format!(
                "The search index of {domain} cannot be kept up to date, \
                 so what changed lately may not be found."
            ),
        };
        *lock(&self.problem) = Some(said);
    }

    /// The search goes on.
    pub fn well(&self) {
        *lock(&self.problem) = None;
    }

    pub fn problem(&self) -> Option<String> {
        match self.refused() || self.closed() {
            true => None,
            false => lock(&self.problem).clone(),
        }
    }

    /// Nothing is answered until the next [`Self::load`].
    pub fn unload(&self) {
        self.ready.store(false, Ordering::Release);
        self.readers.renew();
    }

    pub fn memory(&self) -> RwLockReadGuard<'_, Memory> {
        self.memory.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn change(&self, changes: Vec<Change>) {
        if !changes.is_empty() {
            self.memory
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .apply(changes);
        }
    }

    pub fn progress(&self) -> Progress {
        *lock(&self.progress)
    }

    pub fn set_progress(&self, progress: Progress) {
        *lock(&self.progress) = progress;
    }

    /// The texts of the files `entries` names are wanted no more.
    pub fn let_go(&self, entries: &[String]) {
        if !entries.is_empty() {
            self.texts.let_go(entries);
        }
    }

    /// Whether the texts that are lent keep silent now.
    pub fn silent(&self) -> bool {
        self.progress().lent > 0 && !matches!(self.texts.lease(), Lease::Runs(_))
    }

    /// How far the index is, for the person who asks. `silent` texts count as
    /// those not read yet.
    pub fn index(&self, silent: bool) -> GraphSearchIndexVm {
        let mut progress = self.progress();
        if silent {
            progress.held -= progress.lent_held.min(progress.held);
            progress.due += progress.lent_held;
        }
        let state = |built: bool| match built {
            true => GraphSearchState::Ready,
            false => GraphSearchState::Building,
        };
        let words = progress.whole && progress.due == 0;
        GraphSearchIndexVm {
            words: state(words),
            meaning: match self.encoder {
                Some(_) => state(words && progress.unsaid == 0),
                None => GraphSearchState::Absent,
            },
            indexed: progress.held,
            total: progress.held + progress.due + progress.missing,
            problem: self.problem(),
        }
    }

    /// Whether the server refused this device. Its owner closes a refused
    /// replica, which then no longer says so: it is remembered.
    pub fn refused(&self) -> bool {
        if self.source.replica.state().link == LinkState::Refused {
            self.refused.store(true, Ordering::Release);
        }
        self.refused.load(Ordering::Acquire)
    }

    fn closed(&self) -> bool {
        self.source.replica.state().link == LinkState::Closed
    }

    pub fn rank(&self, question: &SearchQuestion) -> Option<SearchRanking> {
        if self.refused() {
            return Some(SearchRanking::default());
        }
        // Let go by its owner: whose it is now, its own index says.
        if self.closed() || !self.ready.load(Ordering::Acquire) {
            return None;
        }
        match rank::rank(self, question) {
            Ok(ranking) => {
                if !self.keep {
                    self.well();
                }
                Some(ranking)
            }
            Err(Trouble::TimeUp) => None,
            Err(error) => {
                // The words asked for are the person's: never in a log.
                tracing::warn!(
                    domain = %self.source.database, %error,
                    "search: a question could not be answered from the index"
                );
                // Said with this answer: who only asks has no writer to say it,
                // and one that is about to be made anew is not worth a word.
                if !self.keep || error.is_of_the_file() && !self.file.gives_way(&error) {
                    self.tell(&error);
                }
                // Taken away or shut under us is as good as damaged.
                let met = match error.is_of_the_file() {
                    true => Some(error),
                    false if self.keep && store::denied(self.file.path()) => {
                        Some(Trouble::Damaged(rusqlite::Error::InvalidQuery))
                    }
                    false => None,
                };
                if met.is_some() {
                    *lock(&self.met) = met;
                    self.mail.wake.notify_one();
                }
                None
            }
        }
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A vector as the file keeps it.
pub fn unsigned(vector: &[i8]) -> Vec<u8> {
    vector.iter().map(|v| *v as u8).collect()
}

pub fn signed(vector: &[u8]) -> Vec<i8> {
    vector.iter().map(|v| *v as i8).collect()
}
