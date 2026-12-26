//! A disk that can end the process between any two steps, and then says what
//! could stand on it: after a kill everything done so far, after a power cut
//! any part of what was not synced yet.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::rc::Rc;

use crate::Folder;

/// The two folders by name and bytes: what a new process would find.
pub(super) type Snapshot = [BTreeMap<String, Vec<u8>>; 2];

/// What goes wrong at one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trouble {
    /// The process ends: this step and all after it do not happen, but a write
    /// may have got half way.
    Kill,
    /// This step alone fails, and what is written gets half way.
    NoSpace,
}

#[derive(Default)]
struct Disk {
    files: Vec<File>,
    folders: [Names; 2],
    steps: usize,
    trouble: Option<(usize, Trouble)>,
    dead: bool,
    unreadable: Option<(usize, String)>,
}

impl Disk {
    fn is_unreadable(&self, at: usize, name: &str) -> bool {
        let unreadable = self.unreadable.as_ref();
        unreadable.is_some_and(|(folder, file)| *folder == at && file == name)
    }
}

#[derive(Default)]
struct File {
    bytes: Vec<u8>,
    synced: bool,
}

#[derive(Default)]
struct Names {
    now: BTreeMap<String, usize>,
    synced: BTreeMap<String, usize>,
    since: Vec<Change>,
}

#[derive(Clone)]
enum Change {
    Made(String, usize),
    Moved(String, String, usize),
    Gone(String),
}

impl Change {
    fn apply(&self, names: &mut BTreeMap<String, usize>) {
        match self {
            Self::Made(name, file) => {
                names.insert(name.clone(), *file);
            }
            Self::Moved(from, to, file) => {
                names.remove(from);
                names.insert(to.clone(), *file);
            }
            Self::Gone(name) => {
                names.remove(name);
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct World(Rc<RefCell<Disk>>);

/// One folder of the [`World`].
pub(super) struct Sim {
    world: World,
    at: usize,
}

impl World {
    pub(super) fn of(snapshot: &Snapshot) -> Self {
        let world = Self::default();
        for (at, files) in snapshot.iter().enumerate() {
            for (name, bytes) in files {
                world.put(at, name, bytes);
            }
        }
        world
    }

    pub(super) fn folders(&self) -> [Sim; 2] {
        [0, 1].map(|at| Sim {
            world: self.clone(),
            at,
        })
    }

    /// Puts a file there from outside, synced.
    pub(super) fn put(&self, at: usize, name: &str, bytes: &[u8]) {
        let mut disk = self.0.borrow_mut();
        disk.files.push(File {
            bytes: bytes.to_vec(),
            synced: true,
        });
        let file = disk.files.len() - 1;
        let names = &mut disk.folders[at];
        names.now.insert(name.to_owned(), file);
        names.synced.insert(name.to_owned(), file);
    }

    pub(super) fn take_away(&self, at: usize, name: &str) {
        let names = &mut self.0.borrow_mut().folders[at];
        names.now.remove(name).unwrap();
        names.synced.remove(name);
    }

    /// One file is there and cannot be read, as with a bad sector.
    pub(super) fn cannot_read(&self, at: usize, name: &str) {
        self.0.borrow_mut().unreadable = Some((at, name.to_owned()));
    }

    /// How many steps were taken since the last trouble was set.
    pub(super) fn steps(&self) -> usize {
        self.0.borrow().steps
    }

    pub(super) fn trouble(&self, step: usize, trouble: Trouble) {
        let mut disk = self.0.borrow_mut();
        disk.steps = 0;
        disk.trouble = Some((step, trouble));
    }

    pub(super) fn no_trouble(&self) {
        let mut disk = self.0.borrow_mut();
        disk.steps = 0;
        disk.trouble = None;
    }

    /// Another process on the same machine, which stayed up: it sees what the
    /// last one left, and a power cut may still take back what was not synced.
    pub(super) fn restart(&self) {
        self.no_trouble();
        self.0.borrow_mut().dead = false;
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        let disk = self.0.borrow();
        [0, 1].map(|at| {
            read(&disk.files, &disk.folders[at].now, |file| {
                file.bytes.clone()
            })
        })
    }

    /// What was reported as done is on the disk: a power cut now takes nothing
    /// back.
    pub(super) fn is_kept(&self) -> bool {
        self.endings() == BTreeSet::from([self.snapshot()])
    }

    /// Everything a new process could find after this one ended here: what was
    /// done (a kill), and whatever a power cut leaves. Each change of a name
    /// since the last sync of its folder may have arrived or not, and a file
    /// that was not synced may be empty, half there, full of zeros or whole.
    pub(super) fn endings(&self) -> BTreeSet<Snapshot> {
        let disk = self.0.borrow();
        let states = [0, 1].map(|at| {
            let names = &disk.folders[at];
            // Change by change, each arrived or not. States that are the same
            // fall together, so many changes do not make many states.
            let mut left = BTreeSet::from([names.synced.clone()]);
            for change in &names.since {
                let arrived: Vec<_> = left
                    .iter()
                    .map(|names| {
                        let mut names = names.clone();
                        change.apply(&mut names);
                        names
                    })
                    .collect();
                left.extend(arrived);
            }
            let states: BTreeSet<_> = left
                .iter()
                .flat_map(|names| LOSSES.map(|lost| read(&disk.files, names, lost)))
                .collect();
            states
        });
        let mut endings = BTreeSet::from([[0, 1].map(|at| {
            read(&disk.files, &disk.folders[at].now, |file| {
                file.bytes.clone()
            })
        })]);
        for one in &states[0] {
            for other in &states[1] {
                endings.insert([one.clone(), other.clone()]);
            }
        }
        endings
    }
}

/// What a power cut may leave of a file that was not synced.
const LOSSES: [fn(&File) -> Vec<u8>; 4] = [
    |file| file.bytes.clone(),
    |file| match file.synced {
        true => file.bytes.clone(),
        false => Vec::new(),
    },
    |file| match file.synced {
        true => file.bytes.clone(),
        false => file.bytes[..file.bytes.len() / 2].to_vec(),
    },
    |file| match file.synced {
        true => file.bytes.clone(),
        false => vec![0; file.bytes.len()],
    },
];

fn read(
    files: &[File],
    names: &BTreeMap<String, usize>,
    left: impl Fn(&File) -> Vec<u8>,
) -> BTreeMap<String, Vec<u8>> {
    names
        .iter()
        .map(|(name, file)| (name.clone(), left(&files[*file])))
        .collect()
}

impl Sim {
    /// Counts one step, which may be the one that goes wrong.
    fn step(&self) -> Result<(), Trouble> {
        let mut disk = self.world.0.borrow_mut();
        if disk.dead {
            return Err(Trouble::Kill);
        }
        let now = disk.steps;
        disk.steps += 1;
        match disk.trouble {
            Some((at, trouble)) if at == now => {
                disk.dead = trouble == Trouble::Kill;
                Err(trouble)
            }
            _ => Ok(()),
        }
    }

    fn whole_step(&self) -> io::Result<()> {
        self.step().map_err(error)
    }

    fn alive(&self) -> io::Result<()> {
        match self.world.0.borrow().dead {
            true => Err(error(Trouble::Kill)),
            false => Ok(()),
        }
    }
}

fn error(trouble: Trouble) -> io::Error {
    match trouble {
        Trouble::Kill => io::ErrorKind::BrokenPipe.into(),
        Trouble::NoSpace => io::ErrorKind::StorageFull.into(),
    }
}

impl Folder for Sim {
    type New = usize;

    fn names(&self) -> io::Result<Vec<OsString>> {
        self.alive()?;
        let disk = self.world.0.borrow();
        Ok(disk.folders[self.at].now.keys().map(Into::into).collect())
    }

    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        self.alive()?;
        let disk = self.world.0.borrow();
        if disk.is_unreadable(self.at, name) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(disk.folders[self.at].now.get(name).map(|file| {
            let bytes = &disk.files[*file].bytes;
            bytes[..most.min(bytes.len())].to_vec()
        }))
    }

    fn create(&self, name: &str) -> io::Result<usize> {
        self.whole_step()?;
        let mut disk = self.world.0.borrow_mut();
        let disk = &mut *disk;
        let names = &mut disk.folders[self.at];
        if names.now.contains_key(name) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        disk.files.push(File::default());
        let file = disk.files.len() - 1;
        let change = Change::Made(name.to_owned(), file);
        change.apply(&mut names.now);
        names.since.push(change);
        Ok(file)
    }

    fn write(&self, new: &mut usize, bytes: &[u8]) -> io::Result<()> {
        self.alive()?;
        let went = self.step();
        let arrived = match went {
            Ok(()) => bytes,
            Err(_) => &bytes[..bytes.len() / 2],
        };
        let mut disk = self.world.0.borrow_mut();
        disk.files[*new].bytes.extend_from_slice(arrived);
        went.map_err(error)
    }

    fn sync(&self, new: usize) -> io::Result<()> {
        self.whole_step()?;
        self.world.0.borrow_mut().files[new].synced = true;
        Ok(())
    }

    fn sync_file(&self, name: &str) -> io::Result<bool> {
        self.whole_step()?;
        let mut disk = self.world.0.borrow_mut();
        if disk.is_unreadable(self.at, name) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let Some(file) = disk.folders[self.at].now.get(name).copied() else {
            return Ok(false);
        };
        disk.files[file].synced = true;
        Ok(true)
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.whole_step()?;
        let mut disk = self.world.0.borrow_mut();
        let names = &mut disk.folders[self.at];
        let file = *names.now.get(from).ok_or(io::ErrorKind::NotFound)?;
        let change = Change::Moved(from.to_owned(), to.to_owned(), file);
        change.apply(&mut names.now);
        names.since.push(change);
        Ok(())
    }

    fn remove(&self, name: &str) -> io::Result<bool> {
        self.whole_step()?;
        let mut disk = self.world.0.borrow_mut();
        let names = &mut disk.folders[self.at];
        if !names.now.contains_key(name) {
            return Ok(false);
        }
        let change = Change::Gone(name.to_owned());
        change.apply(&mut names.now);
        names.since.push(change);
        Ok(true)
    }

    fn sync_folder(&self) -> io::Result<()> {
        self.whole_step()?;
        let mut disk = self.world.0.borrow_mut();
        let names = &mut disk.folders[self.at];
        names.synced = names.now.clone();
        names.since.clear();
        Ok(())
    }
}
