//! The small state files of a protected device: the side of
//! [`keeper_ports::sealed`] that seals them with the keys of
//! [`keeper_vault`].
//!
//! A program that finds that this device was ever protected installs a
//! [`SealedPort`] at its start, and also where it cannot tell: the port is
//! locked until [`SealedPort::unlock`], and then no file is read, made or
//! listed. What must never happen is that a protected device is taken for one
//! that was never protected and starts anew with plain files.
//!
//! Every folder of this side is the folder itself, never a symbolic link to
//! one, where the plain side follows it: what is sealed lies where the state
//! of this installation lies, and a link would let whoever may write beside it
//! choose another place, an older copy of it perhaps. Such a folder is closed,
//! and says so. What leads to it may hold links.
//!
//! Only programs link this crate; everything else knows the port alone.
#![cfg(unix)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_ports::sealed::{
    make_folder, open_folder, plain_names, settle_folder, Closed, Content, Kept, LinkedFolder,
    Place, Purpose, Reading, Refused, Settled, SmallFiles, MOST_CONTENT,
};
use keeper_vault::{
    Bounds, Dir, FileName, Folder, Name, SealError, SealedFiles, SealingKey, Vault,
};
use zeroize::Zeroizing;

/// How a folder is opened, so that a test can end the process between the
/// steps taken in it.
trait Folders: Send + Sync {
    type Folder: Folder;

    /// `None` says that there is no such folder.
    fn open(&self, path: &Path) -> io::Result<Option<Self::Folder>>;

    /// The folder, made where there is none.
    fn make(&self, path: &Path) -> io::Result<Self::Folder>;
}

/// The folders of the disk.
struct Dirs;

impl Folders for Dirs {
    type Folder = Dir;

    fn open(&self, path: &Path) -> io::Result<Option<Dir>> {
        Ok(open_folder(path, LinkedFolder::Refused)?.map(Dir::from))
    }

    fn make(&self, path: &Path) -> io::Result<Dir> {
        make_folder(path, LinkedFolder::Refused).map(Dir::from)
    }
}

/// The sealed side of the port, locked until a vault opens it.
pub struct SealedPort(Side<Dirs>);

impl SealedPort {
    #[must_use]
    pub fn locked() -> Self {
        Self(Side::over(Dirs))
    }

    /// Take the keys of `vault`, which may be locked again afterwards.
    ///
    /// # Errors
    ///
    /// [`NotUnlocked`]: the port stays as it was.
    pub fn unlock(&self, vault: &Vault) -> Result<(), NotUnlocked> {
        self.0.unlock(vault)
    }

    /// Take the five purpose sealing keys directly (for processes like
    /// `keeperd` and `keeper`'s window that receive derived keys from
    /// `keeper-key` and never hold `Vault` / `K`).
    ///
    /// Rejects with [`NotUnlocked::Keys`] unless all five port purposes
    /// (`Queue`, `Plan`, `Draft`, `Settings`, `State`) are present once each
    /// and share one identical root header.
    ///
    /// # Errors
    ///
    /// [`NotUnlocked`]: the port stays as it was.
    pub fn unlock_keys(&self, keys: [SealingKey; 5]) -> Result<(), NotUnlocked> {
        self.0.unlock_keys(keys)
    }

    /// Every call from now on is answered with [`Closed::Locked`], and so is a
    /// change that waits for its turn. Calls that are under way go on to their
    /// end, and with the last of them the keys are wiped. This waits for that,
    /// no longer than `within`; `false` says that one is still under way.
    ///
    /// Until the last one ended and everybody who waits here was answered, the
    /// port takes no keys: `true` is never said of a port that is open.
    #[must_use = "a call may still be under way"]
    pub fn lock(&self, within: Duration) -> bool {
        self.0.lock(within)
    }
}

/// Why the port took no keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotUnlocked {
    #[error("it is open; lock it first")]
    Open,
    #[error("it is being locked, and a call is still under way")]
    Draining,
    #[error("a key could not be made")]
    Keys,
}

impl SmallFiles for SealedPort {
    fn read(&self, place: &Place<'_>) -> Reading {
        self.0.read(place)
    }

    fn write(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
        self.0.write(place, content)
    }

    fn list(&self, folder: &Path) -> Result<Vec<String>, Closed> {
        self.0.list(folder)
    }

    fn remove(&self, place: &Place<'_>) -> Result<bool, Refused> {
        self.0.remove(place)
    }
}

/// The keys of the purposes that go through the port. Each says what it is for,
/// and is found by that alone.
struct Keys([SealingKey; 5]);

impl Keys {
    fn of(vault: &Vault) -> Result<Self, Bounds> {
        let key = |purpose| vault.sealing_key(in_the_vault(purpose));
        Ok(Self([
            key(Purpose::Queue)?,
            key(Purpose::Plan)?,
            key(Purpose::Draft)?,
            key(Purpose::Settings)?,
            key(Purpose::State)?,
        ]))
    }

    fn from_parts(keys: [SealingKey; 5]) -> Result<Self, NotUnlocked> {
        const EXPECTED: [keeper_vault::Purpose; 5] = [
            keeper_vault::Purpose::Queue,
            keeper_vault::Purpose::Plan,
            keeper_vault::Purpose::Draft,
            keeper_vault::Purpose::Settings,
            keeper_vault::Purpose::State,
        ];
        let header = *keys[0].header();
        let mut seen = [false; 5];
        for key in &keys {
            if *key.header() != header {
                return Err(NotUnlocked::Keys);
            }
            let Some(slot) = EXPECTED
                .iter()
                .position(|purpose| *purpose == key.purpose())
            else {
                return Err(NotUnlocked::Keys);
            };
            if seen[slot] {
                return Err(NotUnlocked::Keys);
            }
            seen[slot] = true;
        }
        if !seen.into_iter().all(|present| present) {
            return Err(NotUnlocked::Keys);
        }
        Ok(Self(keys))
    }

    fn for_place(&self, place: &Place<'_>) -> Option<&SealingKey> {
        let purpose = in_the_vault(place.store().purpose());
        self.0.iter().find(|key| key.purpose() == purpose)
    }
}

fn in_the_vault(purpose: Purpose) -> keeper_vault::Purpose {
    match purpose {
        Purpose::Queue => keeper_vault::Purpose::Queue,
        Purpose::Plan => keeper_vault::Purpose::Plan,
        Purpose::Draft => keeper_vault::Purpose::Draft,
        Purpose::Settings => keeper_vault::Purpose::Settings,
        Purpose::State => keeper_vault::Purpose::State,
    }
}

/// The port goes through these in one order: locked, open, draining, locked.
#[derive(Default)]
enum Stage {
    #[default]
    Locked,
    Open(Arc<Keys>),
    /// No call begins, and those under way hold the last of the keys.
    Draining,
}

#[derive(Default)]
struct State {
    stage: Stage,
    /// Which opening this is: raised by every locking. A call that waited over
    /// one belongs to another opening, whoever unlocked meanwhile.
    opening: u64,
    /// The calls under way, each of which holds the keys.
    under_way: usize,
    /// Who waits in [`Side::lock`].
    locking: usize,
}

impl State {
    fn drained(&mut self) {
        if self.under_way == 0 && matches!(self.stage, Stage::Draining) {
            self.stage = Stage::Locked;
        }
    }
}

struct Side<F> {
    folders: F,
    /// One change at a time. It is taken before the keys: a change that waits
    /// for another holds none, and does not keep a lock waiting.
    changing: Mutex<()>,
    state: Mutex<State>,
    ended: Condvar,
    settled: Settled,
    /// How many changes came as far as to wait for their turn.
    #[cfg(test)]
    came: std::sync::atomic::AtomicUsize,
}

/// One call, with the keys it began with.
struct Call<'a> {
    keys: Option<Arc<Keys>>,
    state: &'a Mutex<State>,
    ended: &'a Condvar,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        // The keys first: whoever is told that the last call ended may rely on
        // it that they are gone.
        self.keys = None;
        let mut state = held(self.state);
        state.under_way -= 1;
        state.drained();
        self.ended.notify_all();
    }
}

/// Nothing is left half changed under these locks, so one that a panic
/// poisoned is as good as any.
fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<F: Folders> Side<F> {
    fn over(folders: F) -> Self {
        Self {
            folders,
            changing: Mutex::default(),
            state: Mutex::default(),
            ended: Condvar::new(),
            settled: Settled::default(),
            #[cfg(test)]
            came: std::sync::atomic::AtomicUsize::default(),
        }
    }

    fn unlock(&self, vault: &Vault) -> Result<(), NotUnlocked> {
        let keys = Keys::of(vault).map_err(|_| NotUnlocked::Keys)?;
        self.install_keys(keys)
    }

    fn unlock_keys(&self, keys: [SealingKey; 5]) -> Result<(), NotUnlocked> {
        let keys = Keys::from_parts(keys)?;
        self.install_keys(keys)
    }

    fn install_keys(&self, keys: Keys) -> Result<(), NotUnlocked> {
        let mut state = held(&self.state);
        match state.stage {
            Stage::Open(_) => Err(NotUnlocked::Open),
            Stage::Locked if state.locking == 0 => {
                state.stage = Stage::Open(Arc::new(keys));
                Ok(())
            }
            Stage::Locked | Stage::Draining => Err(NotUnlocked::Draining),
        }
    }

    fn lock(&self, within: Duration) -> bool {
        let mut state = held(&self.state);
        state.opening += 1;
        state.stage = Stage::Draining;
        state.drained();
        state.locking += 1;
        let (mut state, _) = self
            .ended
            .wait_timeout_while(state, within, |state| state.under_way > 0)
            .unwrap_or_else(PoisonError::into_inner);
        state.locking -= 1;
        state.under_way == 0
    }

    /// The opening that a call finds; locked, there is none.
    fn opening(&self) -> Result<u64, Closed> {
        let state = held(&self.state);
        match state.stage {
            Stage::Open(_) => Ok(state.opening),
            Stage::Locked | Stage::Draining => Err(Closed::Locked),
        }
    }

    /// Nothing on the disk is looked at before this answers.
    fn begin(&self, opening: u64) -> Result<Call<'_>, Closed> {
        let mut state = held(&self.state);
        let keys = match &state.stage {
            Stage::Open(keys) if state.opening == opening => Arc::clone(keys),
            _ => return Err(Closed::Locked),
        };
        state.under_way += 1;
        Ok(Call {
            keys: Some(keys),
            state: &self.state,
            ended: &self.ended,
        })
    }

    /// A change's turn, and its call. It holds no key while it waits.
    fn begin_change(&self) -> Result<(Call<'_>, MutexGuard<'_, ()>), Closed> {
        let opening = self.opening()?;
        #[cfg(test)]
        self.came.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let alone = held(&self.changing);
        Ok((self.begin(opening)?, alone))
    }

    fn read(&self, place: &Place<'_>) -> Reading {
        self.answer(place).unwrap_or_else(Reading::Closed)
    }

    fn answer(&self, place: &Place<'_>) -> Result<Reading, Closed> {
        let call = self.begin(self.opening()?)?;
        let sealing = Sealing::of(&call, place)?;
        let Some(folder) = self.folders.open(place.folder()).map_err(unreadable)? else {
            return Ok(Reading::Absent);
        };
        let reading = sealing.read(&sealing.files(&folder)?)?;
        self.settle(place.folder(), &folder).map_err(unreadable)?;
        Ok(reading)
    }

    /// Before anything is built on what was seen in the folder, or on that
    /// something is not there. The folder alone: the vault syncs a file before
    /// it gets its name, so what stands there is whole ([`Settled`]). That is
    /// why this is not the vault's `read_settled`, which syncs both each time.
    fn settle(&self, path: &Path, folder: &F::Folder) -> io::Result<()> {
        self.settled
            .once(&Settled::listing_of(path), || folder.sync_folder())?;
        self.settled.once(path, || settle_folder(path))
    }

    fn write(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
        let (call, _alone) = self.begin_change()?;
        let sealing = Sealing::of(&call, place)?;
        if content.len() > MOST_CONTENT {
            return Err(Refused::TooLarge);
        }
        let folder = match self.folders.open(place.folder()).map_err(unreadable)? {
            Some(folder) => folder,
            None => self.folders.make(place.folder()).map_err(failed)?,
        };
        let mut files = sealing.files(folder)?;
        self.settled
            .once(place.folder(), || settle_folder(place.folder()))
            .map_err(failed)?;
        let change = self.settled.change(place.folder());
        files
            .write(sealing.file, sealing.key, sealing.name, content)
            .map_err(refused)?;
        change.kept();
        Ok(Kept::Within)
    }

    fn list(&self, path: &Path) -> Result<Vec<String>, Closed> {
        let _call = self.begin(self.opening()?)?;
        let Some(folder) = self.folders.open(path).map_err(unreadable)? else {
            return Ok(Vec::new());
        };
        let names = folder.names().map(plain_names).map_err(unreadable)?;
        self.settle(path, &folder).map_err(unreadable)?;
        Ok(names)
    }

    fn remove(&self, place: &Place<'_>) -> Result<bool, Refused> {
        let (call, _alone) = self.begin_change()?;
        let sealing = Sealing::of(&call, place)?;
        let Some(folder) = self.folders.open(place.folder()).map_err(unreadable)? else {
            return Ok(false);
        };
        let mut files = sealing.files(folder)?;
        let change = self.settled.change(place.folder());
        let removed = files
            .remove(sealing.file, sealing.key, sealing.name)
            .map_err(refused)?;
        change.kept();
        Ok(removed)
    }
}

/// One place in the vault's terms.
struct Sealing<'a> {
    file: FileName<'a>,
    name: Name<'a>,
    key: &'a SealingKey,
    plain: &'a str,
}

impl<'a> Sealing<'a> {
    fn of(call: &'a Call<'_>, place: &'a Place<'_>) -> Result<Self, Closed> {
        // The port refuses every name that the vault would.
        let bad = |_: Bounds| Closed::Unreadable(ErrorKind::InvalidInput);
        let keys = call.keys.as_ref().ok_or(Closed::Locked)?;
        Ok(Self {
            file: FileName::new(place.file()).map_err(bad)?,
            name: Name::new(place.logical()).map_err(bad)?,
            key: keys.for_place(place).ok_or_else(|| bad(Bounds))?,
            plain: place.file(),
        })
    }

    /// The files of the folder, where nothing stands under the plain name. A
    /// file that is not sealed yet is neither absent nor open.
    fn files<F: Folder>(&self, folder: F) -> Result<SealedFiles<F>, Closed> {
        // Only whether it is there: no byte of it is asked for.
        let is_plain = folder.read(self.plain, 0).map_err(unreadable)?.is_some();
        let files = SealedFiles::new(folder);
        if !is_plain {
            return Ok(files);
        }
        Err(match files.read(self.file, self.key, self.name) {
            keeper_vault::Reading::Absent => Closed::StillPlain,
            _ => Closed::Both,
        })
    }

    fn read<F: Folder>(&self, files: &SealedFiles<F>) -> Result<Reading, Closed> {
        match files.read(self.file, self.key, self.name) {
            keeper_vault::Reading::Absent => Ok(Reading::Absent),
            keeper_vault::Reading::Open(bytes) => Ok(Reading::Open(wiped_when_dropped(bytes))),
            keeper_vault::Reading::Closed(why) => Err(closed(why)),
        }
    }
}

/// The type is the promise: nothing but a buffer that wipes itself leaves here.
fn wiped_when_dropped(bytes: Zeroizing<Vec<u8>>) -> Content {
    Content::new(bytes)
}

fn unreadable(error: io::Error) -> Closed {
    Closed::Unreadable(error.kind())
}

fn failed(error: io::Error) -> Refused {
    Refused::Failed(error.kind())
}

fn closed(why: keeper_vault::Closed) -> Closed {
    match why {
        keeper_vault::Closed::Unreadable(kind) => Closed::Unreadable(kind),
        keeper_vault::Closed::Unknown => Closed::OtherVersion,
        keeper_vault::Closed::OtherRoot => Closed::OtherRoot,
        keeper_vault::Closed::Malformed | keeper_vault::Closed::Refused => Closed::Damaged,
    }
}

fn refused(error: SealError) -> Refused {
    match error {
        SealError::Closed(why) => closed(why).into(),
        SealError::Random(_) => Refused::NoRandom,
        SealError::Bounds(_) => Refused::TooLarge,
        SealError::Io(error) => failed(error),
        // Said of a change of the root alone, which does not go this way.
        SealError::Keys => Refused::Failed(ErrorKind::InvalidInput),
    }
}

#[cfg(test)]
mod tests;
