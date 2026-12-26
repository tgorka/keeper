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
//! Only programs link this crate; everything else knows the port alone.
#![cfg(unix)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_ports::sealed::{
    plain_names, Closed, Content, Kept, Place, Purpose, Reading, Refused, SmallFiles, MOST_CONTENT,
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
        match Dir::open(path) {
            Ok(folder) => Ok(Some(folder)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn make(&self, path: &Path) -> io::Result<Dir> {
        std::fs::create_dir_all(path)?;
        Dir::open(path)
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
    /// [`Bounds`]: a key could not be made; the port stays as it was.
    pub fn unlock(&self, vault: &Vault) -> Result<(), Bounds> {
        self.0.unlock(vault)
    }

    /// Every call from now on is answered with [`Closed::Locked`]. Calls that
    /// are under way go on to their end, and with the last of them the keys
    /// are wiped. This waits for that, no longer than `within`; `false` says
    /// that one is still under way.
    #[must_use = "a call may still be under way"]
    pub fn lock(&self, within: Duration) -> bool {
        self.0.lock(within)
    }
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

/// One key for each purpose that goes through the port.
struct Keys {
    queue: SealingKey,
    plan: SealingKey,
    draft: SealingKey,
    settings: SealingKey,
    state: SealingKey,
}

impl Keys {
    fn of(vault: &Vault) -> Result<Self, Bounds> {
        Ok(Self {
            queue: vault.sealing_key(keeper_vault::Purpose::Queue)?,
            plan: vault.sealing_key(keeper_vault::Purpose::Plan)?,
            draft: vault.sealing_key(keeper_vault::Purpose::Draft)?,
            settings: vault.sealing_key(keeper_vault::Purpose::Settings)?,
            state: vault.sealing_key(keeper_vault::Purpose::State)?,
        })
    }

    fn for_place(&self, place: &Place<'_>) -> &SealingKey {
        match place.store().purpose() {
            Purpose::Queue => &self.queue,
            Purpose::Plan => &self.plan,
            Purpose::Draft => &self.draft,
            Purpose::Settings => &self.settings,
            Purpose::State => &self.state,
        }
    }
}

#[derive(Default)]
struct State {
    /// `None` while locked.
    keys: Option<Arc<Keys>>,
    /// The calls under way, each of which holds the keys.
    under_way: usize,
}

struct Side<F> {
    folders: F,
    /// One change at a time. It is taken before the keys: a change that waits
    /// for another holds none, and does not keep a lock waiting.
    changing: Mutex<()>,
    state: Mutex<State>,
    ended: Condvar,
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
        held(self.state).under_way -= 1;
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
        }
    }

    fn unlock(&self, vault: &Vault) -> Result<(), Bounds> {
        let keys = Keys::of(vault)?;
        held(&self.state).keys = Some(Arc::new(keys));
        Ok(())
    }

    fn lock(&self, within: Duration) -> bool {
        let mut state = held(&self.state);
        state.keys = None;
        let (state, _) = self
            .ended
            .wait_timeout_while(state, within, |state| state.under_way > 0)
            .unwrap_or_else(PoisonError::into_inner);
        state.under_way == 0
    }

    /// Nothing on the disk is looked at before this answers.
    fn begin(&self) -> Result<Call<'_>, Closed> {
        let mut state = held(&self.state);
        let keys = Arc::clone(state.keys.as_ref().ok_or(Closed::Locked)?);
        state.under_way += 1;
        Ok(Call {
            keys: Some(keys),
            state: &self.state,
            ended: &self.ended,
        })
    }

    fn read(&self, place: &Place<'_>) -> Reading {
        let read = self.begin().and_then(|call| {
            let sealing = Sealing::of(&call, place)?;
            match self.folders.open(place.folder()).map_err(unreadable)? {
                None => Ok(Reading::Absent),
                Some(folder) => sealing.read(folder),
            }
        });
        read.unwrap_or_else(Reading::Closed)
    }

    fn write(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
        let _alone = held(&self.changing);
        let call = self.begin()?;
        let sealing = Sealing::of(&call, place)?;
        if content.len() > MOST_CONTENT {
            return Err(Refused::TooLarge);
        }
        let folder = self.folders.make(place.folder()).map_err(failed)?;
        sealing
            .files(folder)?
            .write(sealing.file, sealing.key, sealing.name, content)
            .map_err(refused)?;
        Ok(Kept::Within)
    }

    fn list(&self, folder: &Path) -> Result<Vec<String>, Closed> {
        let _call = self.begin()?;
        match self.folders.open(folder).map_err(unreadable)? {
            None => Ok(Vec::new()),
            Some(folder) => folder.names().map(plain_names).map_err(unreadable),
        }
    }

    fn remove(&self, place: &Place<'_>) -> Result<bool, Refused> {
        let _alone = held(&self.changing);
        let call = self.begin()?;
        let sealing = Sealing::of(&call, place)?;
        let Some(folder) = self.folders.open(place.folder()).map_err(unreadable)? else {
            return Ok(false);
        };
        sealing
            .files(folder)?
            .remove(sealing.file, sealing.key, sealing.name)
            .map_err(refused)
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
        Ok(Self {
            file: FileName::new(place.file()).map_err(bad)?,
            name: Name::new(place.logical()).map_err(bad)?,
            key: call.keys.as_ref().ok_or(Closed::Locked)?.for_place(place),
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

    fn read<F: Folder>(&self, folder: F) -> Result<Reading, Closed> {
        match self.files(folder)?.read(self.file, self.key, self.name) {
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
    }
}

#[cfg(test)]
mod tests;
