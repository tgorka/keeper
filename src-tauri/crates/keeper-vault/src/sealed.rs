//! Sealed small files (paragraphs 25 to 29, 50, 54 and 55): one file, closed
//! under a key for its purpose and bound to the name its caller knows it by.
//!
//! Reading has three answers. The third, closed or damaged, never leads to a
//! save over the file: [`SealedFiles::write`] looks first and refuses.

use std::io;

use zeroize::{Zeroize, Zeroizing};

use crate::bytes::{joined, raised, Take};
use crate::crypto;
use crate::envelope::Header;
use crate::error::{Bounds, FormatError, RandomFailed};
use crate::folder::{settle, write_beside, Folder, UNFINISHED};
use crate::random::{self, Random, SystemRandom};
use crate::secret::Secret;

const MAGIC: &[u8; 4] = b"KSEA";
const VERSION: u8 = 1;
const HEAD_LEN: usize = 73;
const TAG_LEN: usize = 16;
/// The most a sealed file may hold.
pub const MOST_CONTENT: usize = 64 * 1024 * 1024;
const MOST_FILE: usize = HEAD_LEN + MOST_CONTENT + TAG_LEN;
const ENDING: &str = ".kseal";
/// The longest file name of the usual file systems.
const MOST_FILE_NAME: usize = 255;
const MOST_NAME: usize = 4_096;

/// What a sealed file is for. Each has a key of its own. The words are
/// registered in the format; a new one is added there first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    Queue,
    Plan,
    Draft,
    Settings,
    State,
    Pair,
    CutDrives,
}

impl Purpose {
    pub fn word(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Plan => "plan",
            Self::Draft => "draft",
            Self::Settings => "settings",
            Self::State => "state",
            Self::Pair => "pair",
            Self::CutDrives => "cut-drives",
        }
    }
}

/// The caller's own name for a thing: UTF-8, 1 to 4,096 bytes, no NUL. Names
/// are compared byte by byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Name<'a>(&'a str);

impl Name<'static> {
    /// The name of the pair's half in the data directory (paragraph 57).
    pub const PAIR: Self = Name("pair");
}

impl<'a> Name<'a> {
    pub fn new(name: &'a str) -> Result<Self, Bounds> {
        let fits = (1..=MOST_NAME).contains(&name.len()) && !name.contains('\0');
        fits.then_some(Self(name)).ok_or(Bounds)
    }

    pub(crate) fn bytes(self) -> &'a [u8] {
        self.0.as_bytes()
    }
}

/// Where a thing lies in its folder: one segment, without the ending
/// `.kseal`, which is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileName<'a>(&'a str);

impl<'a> FileName<'a> {
    pub fn new(name: &'a str) -> Result<Self, Bounds> {
        let fits = !name.is_empty()
            && name.len() <= MOST_FILE_NAME - ENDING.len() - UNFINISHED.len()
            && !name.starts_with('.')
            && !name.contains(['/', '\\', '\0']);
        fits.then_some(Self(name)).ok_or(Bounds)
    }

    fn sealed(self) -> String {
        format!("{}{ENDING}", self.0)
    }
}

/// The key of one purpose. It seals and opens files and nothing else.
pub struct SealingKey {
    pub(crate) key: Secret,
    pub(crate) header: Header,
    pub(crate) purpose: Purpose,
}

/// The keys of one purpose under a root and under the one that follows it, for
/// [`SealedFiles::write_over`].
pub struct Reseal<'k> {
    /// Of the root before.
    pub from: &'k SealingKey,
    /// Of the root that replaces it.
    pub to: &'k SealingKey,
}

impl Reseal<'_> {
    fn follows(&self) -> bool {
        let (from, to) = (&self.from.header, &self.to.header);
        self.from.purpose == self.to.purpose
            && from.installation == to.installation
            && raised(from.generation) == Ok(to.generation)
    }
}

/// Why a file is closed or damaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Closed {
    #[error("the file could not be read ({0})")]
    Unreadable(io::ErrorKind),
    #[error("the file was sealed by another version of keeper")]
    Unknown,
    #[error("the file is not a whole sealed file")]
    Malformed,
    #[error("the file belongs to another installation or root")]
    OtherRoot,
    #[error("the file does not open: it is damaged, or was sealed for something else")]
    Refused,
}

/// The three answers of a reading.
pub enum Reading {
    /// Nothing stands there.
    Absent,
    /// The content, which may be empty.
    Open(Zeroizing<Vec<u8>>),
    /// Closed or damaged. There is something, and it must not be overwritten.
    Closed(Closed),
}

/// Why nothing was written, or nothing removed.
#[derive(Debug, thiserror::Error)]
pub enum SealError {
    #[error("what stands there is closed or damaged: {0}")]
    Closed(#[from] Closed),
    #[error("these keys do not belong together, or not to this")]
    Keys,
    #[error(transparent)]
    Random(#[from] RandomFailed),
    #[error(transparent)]
    Bounds(#[from] Bounds),
    #[error("reading or writing failed: {0}")]
    Io(#[from] io::Error),
}

impl SealingKey {
    /// What the files under this key are for.
    pub fn purpose(&self) -> Purpose {
        self.purpose
    }

    /// The installation and root this sealing key belongs to.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The bytes of a sealed file, with a nonce from `random`.
    pub fn seal(
        &self,
        name: Name,
        content: &[u8],
        random: &mut dyn Random,
    ) -> Result<Vec<u8>, SealError> {
        if content.len() > MOST_CONTENT {
            return Err(Bounds.into());
        }
        let nonce: [u8; 24] = random::array(random)?;
        // The exact size at once: a buffer that grows leaves plain bytes behind.
        let mut file = Vec::with_capacity(HEAD_LEN + content.len() + TAG_LEN);
        file.extend_from_slice(MAGIC);
        file.push(VERSION);
        file.extend_from_slice(&self.header.installation);
        file.extend_from_slice(&self.header.root);
        file.extend_from_slice(&self.header.generation.to_be_bytes());
        file.extend_from_slice(&nonce);
        let length = u32::try_from(content.len()).map_err(|_| Bounds)?;
        file.extend_from_slice(&length.to_be_bytes());
        let associated = joined(&[&file, name.bytes()])?;
        file.extend_from_slice(content);
        match crypto::seal(&self.key, &nonce, &associated, &mut file[HEAD_LEN..]) {
            Ok(tag) => {
                file.extend_from_slice(&tag);
                Ok(file)
            }
            Err(error) => {
                file.zeroize();
                Err(error.into())
            }
        }
    }

    /// The content of a sealed file.
    pub fn open(&self, name: Name, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, Closed> {
        let (head, nonce, sealed, tag) = self.parse(file)?;
        let associated = joined(&[head, name.bytes()]).map_err(|_| Closed::Malformed)?;
        let mut content = Zeroizing::new(sealed.to_vec());
        if crypto::open(&self.key, &nonce, &associated, &mut content, &tag) {
            Ok(content)
        } else {
            Err(Closed::Refused)
        }
    }

    #[allow(clippy::type_complexity)]
    fn parse<'f>(
        &self,
        file: &'f [u8],
    ) -> Result<(&'f [u8], [u8; 24], &'f [u8], [u8; 16]), Closed> {
        let malformed = |error| match error {
            FormatError::Unknown => Closed::Unknown,
            FormatError::Malformed | FormatError::OtherPlatform => Closed::Malformed,
        };
        let mut take = Take::new(file);
        take.magic(MAGIC).map_err(malformed)?;
        take.version(VERSION).map_err(malformed)?;
        let header = Header {
            installation: take.array().map_err(malformed)?,
            root: take.array().map_err(malformed)?,
            generation: take.counter().map_err(malformed)?,
        };
        let nonce = take.array().map_err(malformed)?;
        let length = usize::try_from(take.u32().map_err(malformed)?)
            .ok()
            .filter(|length| *length <= MOST_CONTENT)
            .ok_or(Closed::Malformed)?;
        // The bytes that are really there: the length alone reserves nothing.
        let sealed = take.bytes(length).map_err(malformed)?;
        let tag = take.array().map_err(malformed)?;
        take.end().map_err(malformed)?;
        if header != self.header {
            return Err(Closed::OtherRoot);
        }
        Ok((&file[..HEAD_LEN], nonce, sealed, tag))
    }
}

/// The sealed files of one folder. One writer at a time: whoever shares it
/// between threads puts it behind a lock, and one process holds the folder.
pub struct SealedFiles<F, R = SystemRandom> {
    folder: F,
    random: R,
}

impl<F: Folder> SealedFiles<F> {
    pub fn new(folder: F) -> Self {
        Self::with_random(folder, SystemRandom)
    }
}

impl<F: Folder, R: Random> SealedFiles<F, R> {
    pub fn with_random(folder: F, random: R) -> Self {
        Self { folder, random }
    }

    /// What stands there now. Whoever does something durable because of it
    /// takes [`Self::read_settled`].
    pub fn read(&self, file: FileName, key: &SealingKey, name: Name) -> Reading {
        // One byte more than the longest, so that a longer file is seen.
        match self.folder.read(&file.sealed(), MOST_FILE + 1) {
            Ok(None) => Reading::Absent,
            Ok(Some(bytes)) => match key.open(name, &bytes) {
                Ok(content) => Reading::Open(content),
                Err(closed) => Reading::Closed(closed),
            },
            Err(error) => Reading::Closed(Closed::Unreadable(error.kind())),
        }
    }

    /// The same for whoever does something durable because of the answer, and
    /// also because nothing is there.
    ///
    /// A process that ended between a rename and the sync of the folder leaves
    /// a state that the next process sees and that a power cut still takes
    /// back. So this syncs the file and its folder first, and what it answers
    /// lasts (paragraph 80). Where that fails, the file is closed.
    pub fn read_settled(&self, file: FileName, key: &SealingKey, name: Name) -> Reading {
        match self.settle(file) {
            Ok(()) => self.read(file, key, name),
            Err(error) => Reading::Closed(Closed::Unreadable(error.kind())),
        }
    }

    /// Saves `content`, whole or not at all. What stands there must be absent
    /// or open under the same key and name.
    pub fn write(
        &mut self,
        file: FileName,
        key: &SealingKey,
        name: Name,
        content: &[u8],
    ) -> Result<(), SealError> {
        self.look(file, name, key, None)?;
        self.put(file, key, name, content)
    }

    /// The same for the journalled change of a root: what stands there may also
    /// be open under the key of the root before, for the same name. Only from
    /// one root to the next, never back, and never to another purpose.
    pub fn write_over(
        &mut self,
        file: FileName,
        keys: Reseal,
        name: Name,
        content: &[u8],
    ) -> Result<(), SealError> {
        if !keys.follows() {
            return Err(SealError::Keys);
        }
        self.look(file, name, keys.to, Some(keys.from))?;
        self.put(file, keys.to, name, content)
    }

    /// Looks, with one reading, whether what stands there may be written over.
    fn look(
        &self,
        file: FileName,
        name: Name,
        key: &SealingKey,
        before: Option<&SealingKey>,
    ) -> Result<(), Closed> {
        let bytes = match self.folder.read(&file.sealed(), MOST_FILE + 1) {
            Ok(None) => return Ok(()),
            Ok(Some(bytes)) => bytes,
            Err(error) => return Err(Closed::Unreadable(error.kind())),
        };
        key.open(name, &bytes).map(drop).or_else(|closed| {
            let opens = before.is_some_and(|before| before.open(name, &bytes).is_ok());
            opens.then_some(()).ok_or(closed)
        })
    }

    fn put(
        &mut self,
        file: FileName,
        key: &SealingKey,
        name: Name,
        content: &[u8],
    ) -> Result<(), SealError> {
        let sealed = key.seal(name, content, &mut self.random)?;
        let place = file.sealed();
        let beside = format!("{place}{UNFINISHED}");
        write_beside(&self.folder, &beside, &sealed)
            .and_then(|()| self.folder.rename(&beside, &place))
            .inspect_err(|_| {
                // Best effort: the next write removes it too.
                let _ = self.folder.remove(&beside);
            })?;
        Ok(self.folder.sync_folder()?)
    }

    pub(crate) fn settle(&self, file: FileName) -> io::Result<()> {
        settle(&self.folder, &file.sealed())
    }

    /// The files of this folder, by the names [`FileName`] takes, in order. A
    /// name that keeper never writes, hidden or not UTF-8, is not one of them.
    pub fn list(&self) -> io::Result<Vec<String>> {
        let names = self.folder.names()?;
        let mut files: Vec<_> = names
            .iter()
            .filter_map(|name| name.to_str()?.strip_suffix(ENDING))
            .filter(|name| FileName::new(name).is_ok())
            .map(str::to_owned)
            .collect();
        files.sort_unstable();
        Ok(files)
    }

    /// Removes a file that opens; `false` says that there was none. Either way
    /// it is gone from the disk after this, also when an earlier try had failed
    /// half way. A closed or damaged one stays, or a save after it would be the
    /// overwriting that is forbidden.
    pub fn remove(
        &mut self,
        file: FileName,
        key: &SealingKey,
        name: Name,
    ) -> Result<bool, SealError> {
        match self.read(file, key, name) {
            Reading::Absent => {
                self.folder.sync_folder()?;
                Ok(false)
            }
            Reading::Closed(closed) => Err(closed.into()),
            Reading::Open(_) => {
                let removed = self.folder.remove(&file.sealed())?;
                self.folder.sync_folder()?;
                Ok(removed)
            }
        }
    }
}
