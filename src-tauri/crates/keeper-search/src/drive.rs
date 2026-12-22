//! One domain's index as its writer and its questions share it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};

use keeper_graph_api::{GraphSearchIndexVm, GraphSearchState, SearchQuestion, SearchRanking};
use keeper_ports::{LinkState, Source};
use rusqlite::{Connection, InterruptHandle};

use crate::encoder::{Encoder, Mail};
use crate::store::{self, Readers, Trouble};
use crate::vectors::Vectors;
use crate::write::State;
use crate::{rank, Domain, Texts};

pub struct Drive {
    pub server: String,
    pub source: Source,
    pub file: PathBuf,
    pub texts: Arc<dyn Texts>,
    pub encoder: Option<Arc<Encoder>>,
    /// This process writes the index.
    pub keep: bool,
    pub readers: Readers,
    pub mail: Arc<Mail>,
    pub damaged: AtomicBool,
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
    /// Each thing's folder, by its number; 0 for none.
    folders: Vec<u32>,
    /// The node each file is of, by the file's number; 0 for none.
    homes: Vec<u32>,
    /// There with an encoder alone.
    pub vectors: Option<Vectors>,
}

/// A change to [`Memory`], made once the commit it is of is.
pub enum Change {
    Thing {
        thing: i64,
        folder: i64,
        home: i64,
    },
    Home {
        thing: i64,
        home: i64,
    },
    /// The thing's vectors go: of its description, or of its text.
    Unsaid {
        thing: i64,
        description: bool,
    },
    Said {
        row: i64,
        vector: Vec<i8>,
    },
}

impl Memory {
    /// The things counted, numbers given up included.
    pub fn things(&self) -> usize {
        self.folders.len()
    }

    /// The homes of the things in `folders`.
    pub fn homes_in<'a>(&'a self, folders: &'a HashSet<i64>) -> impl Iterator<Item = i64> + 'a {
        let things = (0_i64..).zip(&self.folders);
        things
            .filter(|(_, folder)| folders.contains(&i64::from(**folder)))
            .map(|(thing, _)| self.home(thing))
    }

    pub fn folder(&self, thing: i64) -> i64 {
        at(&self.folders, thing)
    }

    /// The thing a hit on `thing` is a hit of: a file's node, or itself.
    pub fn home(&self, thing: i64) -> i64 {
        match at(&self.homes, thing) {
            0 => thing,
            home => home,
        }
    }

    fn place(&mut self, thing: i64, folder: i64, home: i64) {
        let Ok(index) = usize::try_from(thing) else {
            return;
        };
        if self.folders.len() <= index {
            self.folders.resize(index + 1, 0);
            self.homes.resize(index + 1, 0);
        }
        // Folders and nodes are counted in the thousands.
        self.folders[index] = u32::try_from(folder).unwrap_or_default();
        self.homes[index] = u32::try_from(home).unwrap_or_default();
    }

    fn apply(&mut self, changes: Vec<Change>) {
        // Vectors go in one sweep before any comes: a text taken again drops
        // its old ones and brings its new.
        let mut unsaid: HashSet<(i64, bool)> = HashSet::new();
        for change in &changes {
            if let Change::Unsaid { thing, description } = change {
                unsaid.insert((*thing, *description));
            }
        }
        if let Some(vectors) = self.vectors.as_mut().filter(|_| !unsaid.is_empty()) {
            vectors
                .drop_where(|row| unsaid.contains(&(store::thing_of(row), store::names_row(row))));
        }
        for change in changes {
            match change {
                Change::Thing {
                    thing,
                    folder,
                    home,
                } => self.place(thing, folder, home),
                Change::Home { thing, home } => {
                    let folder = self.folder(thing);
                    self.place(thing, folder, home);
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

fn at(held: &[u32], thing: i64) -> i64 {
    usize::try_from(thing)
        .ok()
        .and_then(|index| held.get(index))
        .map_or(0, |held| i64::from(*held))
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
                State::Missing => progress.missing = count,
                State::NotText => {}
            }
        }
        // Asked for its vectors alone: its words are here all the while.
        let again: u32 = db
            .prepare_cached("SELECT count(*) FROM texts WHERE state = ?1 AND held = content")?
            .query_row([State::Due as i64], |row| row.get(0))?;
        progress.due -= again.min(progress.due);
        progress.held += again;
        progress.unsaid = db
            .prepare_cached("SELECT count(*) FROM meanings WHERE due > 0")?
            .query_row([], |row| row.get(0))?;
        Ok(progress)
    }
}

impl Drive {
    pub fn open(domain: Domain, encoder: Option<Arc<Encoder>>, keep: bool) -> Self {
        let drive = Self {
            server: domain.server,
            source: domain.source,
            readers: Readers::new(domain.file.clone()),
            file: domain.file,
            texts: domain.texts,
            encoder,
            keep,
            mail: Arc::default(),
            refused: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
            interrupt: Mutex::default(),
            writer: Mutex::default(),
            following: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            memory: RwLock::default(),
            progress: Mutex::default(),
        };
        let opened = if keep {
            store::open(&drive.file).and_then(|db| {
                let db = match drive.load(&db) {
                    // Damaged past its first pages.
                    Err(Trouble::Damaged(_)) => {
                        drop(db);
                        let db = store::make(&drive.file)?;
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
            match drive.file.exists() {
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
        }
        drive
    }

    /// Reads what questions need beside the file, and says they may be asked.
    pub fn load(&self, db: &Connection) -> Result<(), Trouble> {
        let mut memory = Memory::default();
        let mut things = db.prepare("SELECT id, folder, home FROM things ORDER BY id")?;
        let mut rows = things.query([])?;
        while let Some(row) = rows.next()? {
            memory.place(row.get(0)?, row.get(1)?, row.get(2)?);
        }
        // Another profile's vectors, until the writer replaces them, are of no
        // use to anyone.
        let profile = self.encoder.as_ref().map(|encoder| encoder.profile());
        let current = store::get(db, "profile")?.as_deref() == profile;
        if let Some(encoder) = &self.encoder {
            let mut vectors = Vectors::new(encoder.width());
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

    /// How far the index is, for the person who asks.
    pub fn index(&self) -> GraphSearchIndexVm {
        let progress = self.progress();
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

    pub fn rank(&self, question: &SearchQuestion) -> Option<SearchRanking> {
        if self.refused() {
            return Some(SearchRanking::default());
        }
        if !self.ready.load(Ordering::Acquire) {
            return None;
        }
        match rank::rank(self, question) {
            Ok(ranking) => Some(ranking),
            Err(error) => {
                // The words asked for are the person's: never in a log.
                tracing::warn!(
                    domain = %self.source.database, %error,
                    "search: a question could not be answered from the index"
                );
                // Taken away or shut under us is as good as damaged.
                if matches!(error, Trouble::Damaged(_)) || self.keep && store::denied(&self.file) {
                    self.damaged.store(true, Ordering::Release);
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
