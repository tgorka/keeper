//! The one port through which keeper's small state files go: queues, plans,
//! drafts, waiting settings, states.
//!
//! On a protected device they are sealed, everywhere else they lie as they
//! always did. A caller does not know which: it names a [`Place`] and gets one
//! of three answers. Only [`Reading::Absent`] says that nothing is there. A
//! caller that takes [`Reading::Closed`] for "nothing yet" and starts anew
//! would lose what a person has, so nothing is ever written over such a file.
//!
//! The program says once, at its start, which side holds ([`install`]):
//! [`Plain`] where nothing was ever protected, the vault's side everywhere
//! else, also while it is locked and also where the state could not be read.
//! [`files`] before that is a mistake of the program: it panics where debug
//! assertions are on, and is closed where they are not. It is never plain.
//!
//! One process holds the folders. Two threads may write at once; a caller that
//! reads, changes and writes needs a lock of its own around the three.

use std::ffi::OsString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// What a sealed file is called: the plain name with this after it.
pub const SEALED_ENDING: &str = ".kseal";
/// The most a sealed file holds. [`Plain`] keeps more, and says so
/// ([`Kept::Beyond`]).
pub const MOST_CONTENT: usize = 64 * 1024 * 1024;

/// The endings of a file on its way, plain or sealed ([`Store::unfinished`]).
/// One that is found is an interrupted write: never read and never listed.
const UNFINISHED: [&str; 3] = [".tmp", ".new", ".part"];
/// What the longest ending takes: `.kseal.new`.
const MOST_ENDING: usize = 10;
/// The longest file name of the usual file systems.
const MOST_FILE_NAME: usize = 255;
const MOST_LOGICAL_NAME: usize = 4_096;

/// What a small file is for. On a protected device each has a key of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    Queue,
    Plan,
    Draft,
    Settings,
    State,
}

/// Which small file it is. The purpose stands here and nowhere else, so a
/// caller cannot name a wrong one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Store {
    /// The puts that wait for their commit.
    FilesQueue,
    /// The jobs commands the server has not resolved.
    JobsQueue,
    /// An upload in parts, by the bytes and the target.
    UploadPlan,
    /// The staged bytes of one queued put.
    UploadHandoff,
    /// What a live page still owes its server.
    LiveDraft,
    /// A settings document that waits for the link.
    SettingsWaiting,
    /// The decisions on agents' requests the server has not answered.
    AgentDecisions,
    /// The database last chosen for each agent.
    AgentChoices,
    /// The messages sent again without their note.
    FocusWithheld,
    /// The server this device last synced with.
    LastServer,
    /// The person's domains as last shown.
    Domains,
    /// What the server last said about this device.
    Authorization,
    /// What is known of a drive's recordings.
    RecordingsKnown,
    /// How the last runs of a recorder that is plugged in went.
    DeviceRuns,
}

impl Store {
    #[must_use]
    pub fn purpose(self) -> Purpose {
        match self {
            Self::FilesQueue | Self::JobsQueue => Purpose::Queue,
            Self::UploadPlan | Self::UploadHandoff => Purpose::Plan,
            Self::LiveDraft => Purpose::Draft,
            Self::SettingsWaiting => Purpose::Settings,
            Self::AgentDecisions
            | Self::AgentChoices
            | Self::FocusWithheld
            | Self::LastServer
            | Self::Domains
            | Self::Authorization
            | Self::RecordingsKnown
            | Self::DeviceRuns => Purpose::State,
        }
    }

    /// Whether the plain file is for its owner alone (0600), whatever the
    /// process' mask says.
    fn is_owners_alone(self) -> bool {
        matches!(self, Self::SettingsWaiting)
    }

    /// The first word of the logical names. It is part of what a sealed file is
    /// bound to: a changed word closes every file sealed before.
    fn word(self) -> &'static str {
        match self {
            Self::FilesQueue => "files-queue",
            Self::JobsQueue => "jobs-queue",
            Self::UploadPlan => "upload-plan",
            Self::UploadHandoff => "upload-handoff",
            Self::LiveDraft => "live-draft",
            Self::SettingsWaiting => "settings-waiting",
            Self::AgentDecisions => "agent-decisions",
            Self::AgentChoices => "agent-choices",
            Self::FocusWithheld => "focus-withheld",
            Self::LastServer => "last-server",
            Self::Domains => "domains",
            Self::Authorization => "authorization",
            Self::RecordingsKnown => "recordings-known",
            Self::DeviceRuns => "device-runs",
        }
    }

    /// Whether files of this store belong to `of`.
    fn belongs_to(self, of: Of<'_>) -> bool {
        match self {
            Self::FilesQueue
            | Self::JobsQueue
            | Self::UploadPlan
            | Self::UploadHandoff
            | Self::LiveDraft
            | Self::SettingsWaiting
            | Self::RecordingsKnown => matches!(of, Of::Domain { .. }),
            Self::Domains | Self::Authorization => matches!(of, Of::Server(_)),
            Self::AgentDecisions
            | Self::AgentChoices
            | Self::FocusWithheld
            | Self::LastServer
            | Self::DeviceRuns => matches!(of, Of::Device),
        }
    }

    /// What the plain file is called while it is written: the name it had
    /// before there was this port, so that the next write clears what an older
    /// keeper left, and an older one what this one left.
    fn unfinished(self, file: &str) -> String {
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        match self {
            Self::LiveDraft | Self::RecordingsKnown => format!("{stem}.tmp"),
            Self::UploadHandoff => format!("{stem}.json.tmp"),
            Self::LastServer | Self::Domains | Self::Authorization => format!("{stem}.json.new"),
            Self::DeviceRuns => format!("{stem}.part"),
            // The last four had none or a random one.
            Self::FilesQueue
            | Self::JobsQueue
            | Self::UploadPlan
            | Self::SettingsWaiting
            | Self::AgentDecisions
            | Self::AgentChoices
            | Self::FocusWithheld => format!("{file}.tmp"),
        }
    }

    /// The file `file` of this store in `folder`, which belongs to `of`.
    ///
    /// # Errors
    ///
    /// [`BadName`]: `file` is not one plain segment, or `of` is not whom the
    /// files of this store belong to.
    pub fn at<'a>(self, folder: &'a Path, file: &'a str, of: Of<'_>) -> Result<Place<'a>, BadName> {
        if !is_file_name(file) || !self.belongs_to(of) {
            return Err(BadName);
        }
        // No part holds a separator, so no two places have one name.
        let mut logical = self.word().to_owned();
        for part in of.parts() {
            if part.is_empty() || part.contains(['/', '\0']) {
                return Err(BadName);
            }
            logical.push('/');
            logical.push_str(part);
        }
        logical.push('/');
        logical.push_str(file);
        if logical.len() > MOST_LOGICAL_NAME {
            return Err(BadName);
        }
        Ok(Place {
            store: self,
            folder,
            file,
            logical,
        })
    }
}

/// Whom a small file belongs to. The store says which of these it takes, and
/// the logical name is made from it: a folder may move, this does not.
#[derive(Clone, Copy)]
pub enum Of<'a> {
    /// This device.
    Device,
    /// One server, by the name of its directory
    /// ([`crate::server::ServerUrl::dir_name`]).
    Server(&'a str),
    /// One person's copy of one database of a server.
    Domain {
        /// As in [`Of::Server`].
        server: &'a str,
        database: &'a str,
        actor: &'a str,
    },
}

impl<'a> Of<'a> {
    fn parts(self) -> impl Iterator<Item = &'a str> {
        let parts = match self {
            Self::Device => [None; 3],
            Self::Server(server) => [Some(server), None, None],
            Self::Domain {
                server,
                database,
                actor,
            } => [Some(server), Some(database), Some(actor)],
        };
        parts.into_iter().flatten()
    }
}

/// One segment that leaves room for every ending, and has none of them.
fn is_file_name(name: &str) -> bool {
    let most = MOST_FILE_NAME - MOST_ENDING;
    (1..=most).contains(&name.len())
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && !name.ends_with(SEALED_ENDING)
        && !UNFINISHED.iter().any(|ending| name.ends_with(ending))
}

/// A name that no small file can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("this cannot be the name of a small file")]
pub struct BadName;

/// Where one small file lies, and what it is ([`Store::at`]). It has no
/// `Debug`: a folder or a name may say something about its person.
pub struct Place<'a> {
    store: Store,
    folder: &'a Path,
    file: &'a str,
    logical: String,
}

impl<'a> Place<'a> {
    #[must_use]
    pub fn store(&self) -> Store {
        self.store
    }

    #[must_use]
    pub fn folder(&self) -> &'a Path {
        self.folder
    }

    /// The plain name, without [`SEALED_ENDING`].
    #[must_use]
    pub fn file(&self) -> &'a str {
        self.file
    }

    /// What a sealed file is bound to: the store, whom it belongs to and its
    /// name. A sealed file opens under the same one alone, byte by byte.
    #[must_use]
    pub fn logical(&self) -> &str {
        &self.logical
    }

    fn plain(&self) -> PathBuf {
        self.folder.join(self.file)
    }

    fn sealed(&self) -> PathBuf {
        self.folder.join(format!("{}{SEALED_ENDING}", self.file))
    }

    fn unfinished(&self) -> PathBuf {
        self.folder.join(self.store.unfinished(self.file))
    }
}

/// The bytes of a file that opened. They stay in the buffer the side read them
/// into, which the vault's side wipes when this goes; whoever copies them out
/// has a copy that nobody wipes.
pub struct Content(Box<dyn AsRef<[u8]> + Send>);

impl Content {
    pub fn new(bytes: impl AsRef<[u8]> + Send + 'static) -> Self {
        Self(Box::new(bytes))
    }
}

impl Deref for Content {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        (*self.0).as_ref()
    }
}

/// Why a file is closed or damaged. It names no content and no path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Closed {
    #[error("the program has not said yet whether this device is protected")]
    NotInstalled,
    #[error("keeper is locked")]
    Locked,
    #[error("the file could not be read ({0})")]
    Unreadable(ErrorKind),
    #[error("the file was sealed by another version of keeper")]
    OtherVersion,
    #[error("the file belongs to another installation or root")]
    OtherRoot,
    #[error("the file does not open: it is damaged, or was sealed for something else")]
    Damaged,
    #[error("this device is protected and the file is not sealed yet")]
    StillPlain,
    #[error("the file is sealed and this device is not protected")]
    StillSealed,
    #[error("the file is there twice, sealed and not")]
    Both,
}

/// The three answers of a reading.
pub enum Reading {
    /// Nothing stands there.
    Absent,
    /// The content, which may be empty.
    Open(Content),
    /// There is something, or nobody can tell. Nothing may be written over it.
    Closed(Closed),
}

/// How a file was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a file beyond what a sealed one holds could not be kept on a protected device"]
pub enum Kept {
    Within,
    /// It is kept, and is larger than [`MOST_CONTENT`]: a protected device
    /// would have refused it.
    Beyond,
}

/// Why nothing was written, or nothing removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("what stands there is closed or damaged: {0}")]
    Closed(#[from] Closed),
    #[error("this is more than a sealed file holds")]
    TooLarge,
    #[error("the system gave no random bytes")]
    NoRandom,
    #[error("the file could not be written ({0})")]
    Failed(ErrorKind),
}

/// The small files of this device, plain or sealed.
pub trait SmallFiles: Send + Sync {
    fn read(&self, place: &Place<'_>) -> Reading;

    /// Put `content` there, whole or not at all, and on the disk when this
    /// returns. The folder is made where there is none.
    ///
    /// # Errors
    ///
    /// [`Refused::Closed`]: what stands there does not open, and stays as it
    /// is. After any other one the old content stands, or, where only the last
    /// step failed, the new.
    fn write(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused>;

    /// The plain names of what stands in `folder`, in order; none where there
    /// is no folder. A caller picks its own among them, by the ending it gives
    /// them. That a name is here does not say that it opens.
    ///
    /// # Errors
    ///
    /// [`Closed`]: nobody can tell what is there.
    fn list(&self, folder: &Path) -> Result<Vec<String>, Closed>;

    /// Remove a file that opens; `false` says that there was none.
    ///
    /// # Errors
    ///
    /// [`Refused::Closed`]: it does not open, and stays, or a write after this
    /// would be the overwriting that is forbidden.
    fn remove(&self, place: &Place<'_>) -> Result<bool, Refused>;
}

static INSTALLED: OnceLock<Arc<dyn SmallFiles>> = OnceLock::new();

/// The program has said already which side holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the side of the small files is chosen once, at the start")]
pub struct AlreadyInstalled;

/// Say which side holds for this process, before the first use.
///
/// # Errors
///
/// [`AlreadyInstalled`]: the side that was named first stays.
pub fn install(side: Arc<dyn SmallFiles>) -> Result<(), AlreadyInstalled> {
    INSTALLED.set(side).map_err(|_| AlreadyInstalled)
}

/// The side that was installed.
///
/// # Panics
///
/// Before [`install`], where debug assertions are on. Without them every call
/// is then answered with [`Closed::NotInstalled`].
#[must_use]
pub fn files() -> &'static dyn SmallFiles {
    match INSTALLED.get() {
        Some(side) => side.as_ref(),
        None => {
            debug_assert!(false, "a small file was asked for before sealed::install");
            &NotInstalled
        }
    }
}

struct NotInstalled;

impl SmallFiles for NotInstalled {
    fn read(&self, _: &Place<'_>) -> Reading {
        Reading::Closed(Closed::NotInstalled)
    }

    fn write(&self, _: &Place<'_>, _: &[u8]) -> Result<Kept, Refused> {
        Err(Closed::NotInstalled.into())
    }

    fn list(&self, _: &Path) -> Result<Vec<String>, Closed> {
        Err(Closed::NotInstalled)
    }

    fn remove(&self, _: &Place<'_>) -> Result<bool, Refused> {
        Err(Closed::NotInstalled.into())
    }
}

/// What a listing of either side says of a folder's `entries`: each file once
/// by its plain name, sealed or not, and no unfinished one.
pub fn plain_names(entries: impl IntoIterator<Item = OsString>) -> Vec<String> {
    let mut names: Vec<String> = entries
        .into_iter()
        // A name that is not UTF-8 is none of ours.
        .filter_map(|name| name.into_string().ok())
        .map(|name| match name.strip_suffix(SEALED_ENDING) {
            Some(plain) => plain.to_owned(),
            None => name,
        })
        .filter(|name| is_file_name(name))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The side of a device that is not protected: the plain name and the caller's
/// bytes, nothing else.
///
/// It does look whether a sealed file stands under the name. Only a device
/// that was protected has one, and there "nothing yet" would be a lie.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plain;

impl SmallFiles for Plain {
    fn read(&self, place: &Place<'_>) -> Reading {
        let read = open(place).and_then(|found| match found {
            None => Ok(Reading::Absent),
            Some((mut file, _)) => {
                let mut bytes = Vec::new();
                io::Read::read_to_end(&mut file, &mut bytes).map_err(unreadable)?;
                Ok(Reading::Open(Content::new(bytes)))
            }
        });
        read.unwrap_or_else(Reading::Closed)
    }

    fn write(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
        write(&Real, place, content)
    }

    fn list(&self, folder: &Path) -> Result<Vec<String>, Closed> {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(unreadable(error)),
        };
        let names: io::Result<Vec<OsString>> = entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect();
        names.map(plain_names).map_err(unreadable)
    }

    fn remove(&self, place: &Place<'_>) -> Result<bool, Refused> {
        remove(&Real, place)
    }
}

fn unreadable(error: io::Error) -> Closed {
    Closed::Unreadable(error.kind())
}

/// The plain file at `place`; `None` says that nothing at all stands there.
fn open(place: &Place<'_>) -> Result<Option<(File, Metadata)>, Closed> {
    let path = place.plain();
    let sealed = stands(&place.sealed())?;
    let found = match fs::metadata(&path) {
        Ok(found) => found,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // A link to what is away just now is not "nothing there".
            return match (sealed, is_link(&path)) {
                (true, true) => Err(Closed::Both),
                (true, false) => Err(Closed::StillSealed),
                (false, true) => Err(unreadable(error)),
                (false, false) => Ok(None),
            };
        }
        Err(error) => return Err(unreadable(error)),
    };
    if sealed {
        return Err(Closed::Both);
    }
    // Before it is opened: a pipe under this name must not hold keeper up.
    if !found.is_file() {
        return Err(Closed::Unreadable(ErrorKind::InvalidData));
    }
    match File::open(&path) {
        Ok(file) => Ok(Some((file, found))),
        // Another thread removed it just now.
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(error)),
    }
}

fn stands(path: &Path) -> Result<bool, Closed> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(unreadable(error)),
    }
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_symlink())
}

/// What stands at `place`, read to its end: a file that breaks off half way is
/// not one to write over.
fn look(place: &Place<'_>) -> Result<Option<Metadata>, Closed> {
    let Some((mut file, found)) = open(place)? else {
        return Ok(None);
    };
    io::copy(&mut file, &mut io::sink()).map_err(unreadable)?;
    Ok(Some(found))
}

/// The steps that change the disk, in the order a write takes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    MakeFolder,
    Clear,
    Create,
    Write,
    Sync,
    Rename,
    Remove,
    SyncFolder,
}

/// Takes each step, so that a test can end the process between any two.
trait Steps {
    fn take<T>(&self, step: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T>;

    fn write(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        self.take(Step::Write, || file.write_all(bytes))
    }
}

struct Real;

impl Steps for Real {
    fn take<T>(&self, _: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        act()
    }
}

/// One change at a time in this process, however a folder is spelled. These
/// files are few and small.
static CHANGING: Mutex<()> = Mutex::new(());

fn write(steps: &impl Steps, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
    let _alone = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let before = look(place)?;
    let beside = place.unfinished();
    let written = steps
        .take(Step::MakeFolder, || fs::create_dir_all(place.folder))
        .and_then(|()| clear(steps, &beside))
        .and_then(|()| {
            let put = write_beside(steps, place, before.as_ref(), &beside, content)
                .and_then(|()| steps.take(Step::Rename, || fs::rename(&beside, place.plain())));
            if put.is_err() {
                // Best effort: the next write clears it too.
                let _ = clear(steps, &beside);
            }
            put
        })
        .and_then(|()| steps.take(Step::SyncFolder, || sync_folder(place.folder)));
    match written {
        Ok(()) if content.len() > MOST_CONTENT => Ok(Kept::Beyond),
        Ok(()) => Ok(Kept::Within),
        Err(error) => Err(Refused::Failed(error.kind())),
    }
}

/// Removes what an interrupted write left. It may be a link or another's file:
/// it is never written into.
fn clear(steps: &impl Steps, beside: &Path) -> io::Result<()> {
    steps.take(Step::Clear, || match fs::remove_file(beside) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    })
}

fn write_beside(
    steps: &impl Steps,
    place: &Place<'_>,
    before: Option<&Metadata>,
    beside: &Path,
    content: &[u8],
) -> io::Result<()> {
    let mut file = steps.take(Step::Create, || create(place.store, before, beside))?;
    steps.write(&mut file, content)?;
    steps.take(Step::Sync, || file.sync_all())
}

/// An empty file with the mode it is to have: the one that stands there, or
/// for a new file what the process' mask leaves.
#[cfg(unix)]
fn create(store: Store, before: Option<&Metadata>, path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let kept = match before {
        _ if store.is_owners_alone() => Some(0o600),
        Some(before) => Some(before.permissions().mode() & 0o777),
        None => None,
    };
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(kept.map_or(0o666, |_| 0o600))
        .open(path)?;
    if let Some(mode) = kept {
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    Ok(file)
}

#[cfg(not(unix))]
fn create(_: Store, _: Option<&Metadata>, path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn remove(steps: &impl Steps, place: &Place<'_>) -> Result<bool, Refused> {
    let _alone = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    if look(place)?.is_none() {
        return Ok(false);
    }
    steps
        .take(Step::Remove, || fs::remove_file(place.plain()))
        .and_then(|()| steps.take(Step::SyncFolder, || sync_folder(place.folder)))
        .map(|()| true)
        .map_err(|error| Refused::Failed(error.kind()))
}

/// Returns when names made, changed and removed before are on the disk.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    let folder = match folder.as_os_str().is_empty() {
        true => Path::new("."),
        false => folder,
    };
    File::open(folder)?.sync_all()
}

#[cfg(not(unix))]
fn sync_folder(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "sealed_tests.rs"]
mod tests;
