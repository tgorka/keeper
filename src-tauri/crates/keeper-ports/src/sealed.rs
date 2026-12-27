//! The one port through which keeper's small state files go: queues, plans,
//! drafts, waiting settings, states.
//!
//! On a protected device they are sealed, everywhere else they lie as they
//! always did. A caller does not know which: it names a [`Place`] and gets one
//! of three answers. Only [`Reading::Absent`] says that nothing is there. A
//! caller that takes [`Reading::Closed`] for "nothing yet" and starts anew
//! would lose what a person has, so nothing is ever written over such a file.
//!
//! The program says once, at its start, which side holds: [`install_plain`]
//! where nothing was ever protected, [`install_side`] with the vault's side
//! everywhere else, also while it is locked and also where the state could not
//! be read. [`files`] before that is a mistake of the program: it panics where
//! debug assertions are on, and is closed where they are not. It is never
//! plain. Which programs may say it is pinned by the test
//! `only_named_programs_install_a_side`.
//!
//! The plain side writes what a caller wrote before there was this port, byte
//! by byte and under the same name. It is stricter in five cases, each of which
//! is closed where a rename used to go over it:
//!
//! - a file that may not be read;
//! - a file that is a symbolic link, wherever it leads;
//! - a folder reached through a link that leads nowhere, or one whose names may
//!   not be listed;
//! - a file beside which a sealed one stands, or a sealed one alone;
//! - a pipe or anything else that is no regular file.
//!
//! And a mode that a person gave a file stays. The folder may be a link: a
//! person may keep keeper's state on another disk.
//!
//! Four files are no [`Store`] and stay plain, because they are read before
//! anything is unlocked, by programs that hold no key among them:
//! `last-server.json`, `domains.json`, `authorization.json` and
//! `settings-device-id`.
//!
//! What a side answers the disk has, too: see [`Settled`].
//!
//! One process holds the folders. Two threads may write at once; a caller that
//! reads, changes and writes needs a lock of its own around the three.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use keeper_paths::names::same_entry_folded;

#[cfg(unix)]
mod folder;
#[cfg(unix)]
mod plain;
mod settled;

#[cfg(unix)]
pub use folder::{make_folder, open_folder, settle_folder, LinkedFolder};
pub use settled::{Change, Settled};

/// What a sealed file is called: the plain name with this after it.
pub const SEALED_ENDING: &str = ".kseal";
/// The most a sealed file holds. The plain side keeps more, and says so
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
    /// One unsaved text kept beside the app until saved or discarded.
    UnsavedText,
    /// Who worked in this app last, as a hashed author mark.
    LastAuthor,
    /// A settings document that waits for the link.
    SettingsWaiting,
    /// The decisions on agents' requests the server has not answered.
    AgentDecisions,
    /// The database last chosen for each agent.
    AgentChoices,
    /// The messages sent again without their note.
    FocusWithheld,
    /// The drives' ticks whose warning the person has seen.
    DriveTicksSeen,
    /// The last good copy of the settings that lie in the person's drive.
    DriveSettings,
    /// What is known of a drive's recordings.
    RecordingsKnown,
    /// How the last runs of a recorder that is plugged in went.
    DeviceRuns,
    /// Which recordings were transcribed by themselves.
    TranscriptionArrivals,
}

impl Store {
    #[must_use]
    pub fn purpose(self) -> Purpose {
        match self {
            Self::FilesQueue | Self::JobsQueue => Purpose::Queue,
            Self::UploadPlan | Self::UploadHandoff => Purpose::Plan,
            Self::LiveDraft | Self::UnsavedText => Purpose::Draft,
            Self::SettingsWaiting | Self::DriveSettings => Purpose::Settings,
            Self::AgentDecisions
            | Self::AgentChoices
            | Self::FocusWithheld
            | Self::DriveTicksSeen
            | Self::RecordingsKnown
            | Self::DeviceRuns
            | Self::TranscriptionArrivals
            | Self::LastAuthor => Purpose::State,
        }
    }

    /// Whether the plain file is for its owner alone (0600), whatever the
    /// process' mask says.
    fn is_owners_alone(self) -> bool {
        matches!(
            self,
            Self::SettingsWaiting | Self::DriveSettings | Self::UnsavedText | Self::LastAuthor
        )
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
            Self::UnsavedText => "unsaved-text",
            Self::LastAuthor => "unsaved-last-here",
            Self::SettingsWaiting => "settings-waiting",
            Self::AgentDecisions => "agent-decisions",
            Self::AgentChoices => "agent-choices",
            Self::FocusWithheld => "focus-withheld",
            Self::DriveTicksSeen => "drive-ticks-seen",
            Self::DriveSettings => "drive-settings",
            Self::RecordingsKnown => "recordings-known",
            Self::DeviceRuns => "device-runs",
            Self::TranscriptionArrivals => "transcription-arrivals",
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
            Self::AgentDecisions
            | Self::AgentChoices
            | Self::FocusWithheld
            | Self::DriveTicksSeen
            | Self::DriveSettings
            | Self::DeviceRuns
            | Self::TranscriptionArrivals
            | Self::UnsavedText
            | Self::LastAuthor => matches!(of, Of::Device),
        }
    }

    /// What the plain file is called while it is written: the name it had
    /// before there was this port, so that the next write clears what an older
    /// keeper left, and an older one what this one left.
    fn unfinished(self, file: &str) -> String {
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        match self {
            Self::LiveDraft | Self::UnsavedText | Self::RecordingsKnown => format!("{stem}.tmp"),
            Self::UploadHandoff => format!("{stem}.json.tmp"),
            Self::DriveTicksSeen | Self::DriveSettings => format!("{stem}.json.new"),
            Self::DeviceRuns => format!("{stem}.part"),
            // The rest had none or a random one.
            Self::FilesQueue
            | Self::JobsQueue
            | Self::UploadPlan
            | Self::SettingsWaiting
            | Self::AgentDecisions
            | Self::AgentChoices
            | Self::FocusWithheld
            | Self::TranscriptionArrivals
            | Self::LastAuthor => format!("{file}.tmp"),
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
    /// One person's copy of one database of a server.
    Domain {
        /// The name of its directory ([`crate::server::ServerUrl::dir_name`]).
        server: &'a str,
        database: &'a str,
        actor: &'a str,
    },
}

impl<'a> Of<'a> {
    fn parts(self) -> impl Iterator<Item = &'a str> {
        let parts = match self {
            Self::Device => [None; 3],
            Self::Domain {
                server,
                database,
                actor,
            } => [Some(server), Some(database), Some(actor)],
        };
        parts.into_iter().flatten()
    }
}

/// One segment that leaves room for every ending, and has none of them, in any
/// case: on a Mac's disk `a.KSEAL` is the sealed file of `a`, and `a.TMP` is
/// what a write of `a` clears.
fn is_file_name(name: &str) -> bool {
    let most = MOST_FILE_NAME - MOST_ENDING;
    (1..=most).contains(&name.len())
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && without_ending(name, SEALED_ENDING).is_none()
        && UNFINISHED
            .iter()
            .all(|ending| without_ending(name, ending).is_none())
}

/// `name` without `ending`, if a disk that tells no case apart takes its end
/// for one.
fn without_ending<'a>(name: &'a str, ending: &str) -> Option<&'a str> {
    let (at, _) = name.rmatch_indices('.').next()?;
    let (stem, end) = name.split_at(at);
    same_entry_folded(end, ending).then_some(stem)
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

    #[cfg(unix)]
    fn sealed(&self) -> String {
        format!("{}{SEALED_ENDING}", self.file)
    }

    #[cfg(unix)]
    fn unfinished(&self) -> String {
        self.store.unfinished(self.file)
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

/// Say which side holds for this process, before the first use. A program
/// calls it from its start, before it opens anything.
///
/// # Panics
///
/// A side was named already. The program must not go on: part of it would use
/// one side and believe in the other.
pub fn install_side(side: Arc<dyn SmallFiles>) {
    let is_first = INSTALLED.set(side).is_ok();
    assert!(is_first, "the side of the small files is chosen twice");
}

/// Say that this device was never protected: its small files lie plain. This
/// is the only way to the plain side.
///
/// # Panics
///
/// As [`install_side`].
#[cfg(unix)]
pub fn install_plain() {
    install_side(Arc::new(plain::Plain::new()));
}

/// The side that was installed.
///
/// # Panics
///
/// Before [`install_side`], where debug assertions are on. Without them every call
/// is then answered with [`Closed::NotInstalled`].
#[must_use]
pub fn files() -> &'static dyn SmallFiles {
    match INSTALLED.get() {
        Some(side) => side.as_ref(),
        None => {
            debug_assert!(
                false,
                "a small file was asked for before a side was installed"
            );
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
        .map(|name| match without_ending(&name, SEALED_ENDING) {
            Some(plain) => plain.to_owned(),
            None => name,
        })
        .filter(|name| is_file_name(name))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests;
