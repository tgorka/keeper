//! The pair of data directory and closed folder (paragraphs 23, 57 to 63, 66
//! and 72): each half carries a number, and halves of different sessions are
//! refused. A machine that only crashed is never refused.
//!
//! Pure but for the reading: [`PairKey`] finds the two halves, the functions
//! take what was found and answer with the steps. The caller carries these out
//! one by one, in this order, each write whole: beside, sync, rename, sync the
//! directory. The directory's half is a sealed file with [`Purpose::Pair`] and
//! [`Name::PAIR`].
//!
//! [`Purpose::Pair`]: crate::Purpose::Pair

use crate::bytes::{counted, raised, Take};
use crate::crypto;
use crate::envelope::{Header, RootId};
use crate::error::{Bounds, FormatError};
use crate::folder::Folder;
use crate::keys::FolderId;
use crate::random::Random;
use crate::sealed::{Closed, FileName, Name, Reading, SealedFiles, SealingKey};
use crate::secret::Secret;

const MAGIC: &[u8; 4] = b"KPAR";
const VERSION: u8 = 1;
/// The length of the closed folder's half.
pub const MARKER_LEN: usize = 4 + 1 + Header::LEN + 16 + 8 + 32;
/// The length of the directory's half before it is sealed.
pub const DIRECTORY_LEN: usize = 16 + 1 + 8 + 8;

/// Where the directory's half stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// After a clean stop, and never otherwise but at the beginning.
    Sealed { day: u64 },
    /// Between two numbers, `from` and the one after it.
    Advancing { from: u64 },
    /// In use.
    Open { day: u64 },
}

impl Phase {
    /// `from | to`. Refuses numbers that would be refused when read.
    fn days(self) -> Result<(u64, u64), Bounds> {
        match self {
            Self::Sealed { day } | Self::Open { day } => Ok((counted(day)?, day)),
            Self::Advancing { from } => Ok((from, raised(from)?)),
        }
    }
}

/// `D`: the half in the data directory. It comes out of a reading or of
/// [`begin`], [`start`] and [`stop`], and nowhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Directory {
    /// The root whose key opened it. It is bound by the seal, not in the bytes.
    pub(crate) header: Header,
    pub(crate) folder: FolderId,
    pub(crate) phase: Phase,
}

impl Directory {
    pub fn folder(&self) -> FolderId {
        self.folder
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// What is sealed.
    pub fn bytes(&self) -> Result<[u8; DIRECTORY_LEN], Bounds> {
        let (from, to) = self.phase.days()?;
        let mut out = [0; DIRECTORY_LEN];
        out[..16].copy_from_slice(&self.folder.0);
        out[16] = match self.phase {
            Phase::Sealed { .. } => 0,
            Phase::Advancing { .. } => 1,
            Phase::Open { .. } => 2,
        };
        out[17..25].copy_from_slice(&from.to_be_bytes());
        out[25..].copy_from_slice(&to.to_be_bytes());
        Ok(out)
    }

    /// Reads what opened under the key of `header`.
    pub(crate) fn read(header: Header, bytes: &[u8]) -> Result<Self, FormatError> {
        let mut take = Take::new(bytes);
        let folder = FolderId(take.array()?);
        let phase = take.u8()?;
        let (from, to) = (take.counter()?, take.counter()?);
        take.end()?;
        let phase = match phase {
            0 if from == to => Phase::Sealed { day: from },
            1 if raised(from) == Ok(to) => Phase::Advancing { from },
            2 if from == to => Phase::Open { day: from },
            0..=2 => return Err(FormatError::Malformed),
            _ => return Err(FormatError::Unknown),
        };
        Ok(Self {
            header,
            folder,
            phase,
        })
    }
}

/// `F`: the half in the closed folder, whose MAC was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
    pub(crate) header: Header,
    pub(crate) folder: FolderId,
    pub(crate) day: u64,
}

impl Marker {
    pub fn folder(&self) -> FolderId {
        self.folder
    }

    pub fn day(&self) -> u64 {
        self.day
    }
}

/// Which pair a half belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairOf {
    pub root: RootId,
    pub folder: FolderId,
}

/// What a [`PairKey`] found in the place of one half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found<T>(State<T>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State<T> {
    Missing,
    Opens(T),
    /// Something stands there that did not open or could not be read.
    Closed(PairRefused),
}

impl<T> Found<T> {
    pub(crate) fn missing() -> Self {
        Self(State::Missing)
    }

    pub(crate) fn opens(half: T) -> Self {
        Self(State::Opens(half))
    }

    pub(crate) fn closed(why: PairRefused) -> Self {
        Self(State::Closed(why))
    }

    /// The half, if there is one that opened.
    pub fn half(&self) -> Option<&T> {
        self.opened().ok()
    }

    pub fn is_missing(&self) -> bool {
        matches!(self.0, State::Missing)
    }

    /// What the key of the root before found, if this one found something that
    /// it cannot open. Only a half that opens takes the place of a closed one:
    /// what stands there never turns into "missing".
    pub fn or(self, before: Self) -> Self {
        match (&self.0, &before.0) {
            (State::Closed(_), State::Opens(_)) => before,
            _ => self,
        }
    }

    fn opened(&self) -> Result<&T, PairRefused> {
        match &self.0 {
            State::Missing => Err(PairRefused::Missing),
            State::Opens(half) => Ok(half),
            State::Closed(why) => Err(*why),
        }
    }
}

/// The keys of one pair, for both its halves.
pub struct PairKey {
    pub(crate) key: Secret,
    pub(crate) directory: SealingKey,
    pub(crate) folder: FolderId,
}

impl PairKey {
    /// The pair this key belongs to.
    pub fn pair(&self) -> PairOf {
        PairOf {
            root: self.header().root(),
            folder: self.folder,
        }
    }

    /// The bytes of the marker for `day`.
    pub fn marker(&self, day: u64) -> Result<Vec<u8>, Bounds> {
        let mut out = Vec::with_capacity(MARKER_LEN);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&self.header().bytes());
        out.extend_from_slice(&self.folder.0);
        out.extend_from_slice(&counted(day)?.to_be_bytes());
        let mac = crypto::mac(&self.key, &out)?;
        out.extend_from_slice(&mac);
        Ok(out)
    }

    /// Looks for the directory's half, which may be of another folder id.
    pub fn find_directory<F: Folder, R: Random>(
        &self,
        files: &SealedFiles<F, R>,
        file: FileName,
    ) -> Found<Directory> {
        match files.read(file, &self.directory, Name::PAIR) {
            Reading::Absent => Found::missing(),
            Reading::Open(content) => Directory::read(*self.header(), &content)
                .map_or(Found::closed(PairRefused::Damaged), Found::opens),
            Reading::Closed(Closed::OtherRoot) => Found::closed(PairRefused::OtherPair),
            Reading::Closed(Closed::Unreadable(_)) => Found::closed(PairRefused::Unreadable),
            Reading::Closed(_) => Found::closed(PairRefused::Damaged),
        }
    }

    /// Looks for the marker in the closed folder. A reading that fails is not
    /// a marker that is missing.
    pub fn find_marker<F: Folder>(&self, closed: &F, file: &str) -> Found<Marker> {
        match closed.read(file, MARKER_LEN + 1) {
            Ok(None) => Found::missing(),
            Ok(Some(bytes)) => self
                .read_marker(&bytes)
                .map_or_else(Found::closed, Found::opens),
            Err(_) => Found::closed(PairRefused::Unreadable),
        }
    }

    /// Reads a marker that this root made for this folder.
    pub(crate) fn read_marker(&self, bytes: &[u8]) -> Result<Marker, PairRefused> {
        let marker = parse(bytes).map_err(|_| PairRefused::Damaged)?;
        if marker.header != *self.header() || marker.folder != self.folder {
            return Err(PairRefused::OtherPair);
        }
        let (body, mac) = bytes.split_last_chunk::<32>().ok_or(PairRefused::Damaged)?;
        if crypto::mac_fits(&self.key, body, mac) {
            Ok(marker)
        } else {
            Err(PairRefused::Damaged)
        }
    }

    pub(crate) fn header(&self) -> &Header {
        &self.directory.header
    }
}

fn parse(bytes: &[u8]) -> Result<Marker, FormatError> {
    let mut take = Take::new(bytes);
    take.magic(MAGIC)?;
    take.version(VERSION)?;
    let marker = Marker {
        header: Header::take(&mut take)?,
        folder: FolderId(take.array()?),
        day: take.counter()?,
    };
    let _mac: [u8; 32] = take.array()?;
    take.end()?;
    Ok(marker)
}

/// The halves do not belong together. Nothing is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PairRefused {
    #[error("a half of the pair is not there")]
    Missing,
    #[error("a half of the pair cannot be read")]
    Unreadable,
    #[error("a half of the pair does not open")]
    Damaged,
    #[error("a half belongs to another installation, root or folder")]
    OtherPair,
    #[error("the data directory is older than the closed folder")]
    DirectoryOlder,
    #[error("the closed folder is older than the data directory")]
    FolderOlder,
    #[error("the data directory and the closed folder are not in use together")]
    NotOpen,
    #[error("another pair stands here already")]
    Stands,
    #[error("the number of the pair is at its limit")]
    Limit,
}

impl From<Bounds> for PairRefused {
    fn from(_: Bounds) -> Self {
        Self::Limit
    }
}

/// One step. Each is on the disk before the next begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairWrite {
    /// Both halves as they were found, with [`SealedFiles::settle`] and
    /// [`crate::settle`]. An earlier process may have ended before their
    /// folders were synced; a number built on such a half would stand alone
    /// after a power cut, and a machine that only crashed would be refused.
    Settle,
    /// The half in the data directory.
    Directory(Directory),
    /// The closed folder's marker with this number.
    Marker(u64),
}

/// What a start finds, and what it writes before any store opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairStart {
    /// Whether the last session was stopped cleanly.
    pub clean: bool,
    pub writes: Vec<PairWrite>,
}

/// The first writes of the pair of `new`: at the migration, for a new root and
/// for a new folder id (paragraphs 59 and 72).
///
/// It repeats itself after a crash: nothing may stand, or what the first of
/// these writes, or both, left. Over anything else it refuses, unless
/// `replaces` names the root and folder id of the pair that stands there, and
/// that pair is of the same root or of the one before. Only the journalled
/// migration names one.
///
/// A half that opens under neither root is refused in any case: what it is
/// cannot be told, so nobody can say that it is the one to be replaced.
pub fn begin(
    new: &PairKey,
    directory: &Found<Directory>,
    marker: &Found<Marker>,
    replaces: Option<PairOf>,
) -> Result<[PairWrite; 3], PairRefused> {
    let header = *new.header();
    let first = Directory {
        header,
        folder: new.folder,
        phase: Phase::Sealed { day: 1 },
    };
    let replaced = |of: &Header, folder| {
        let stands = PairOf {
            root: of.root(),
            folder,
        };
        let goes_before = *of == header
            || (of.installation == header.installation
                && raised(of.generation) == Ok(header.generation));
        stands != new.pair() && replaces == Some(stands) && goes_before
    };
    let mut begun = false;
    let directory_fits = match &directory.0 {
        State::Missing => true,
        State::Opens(half) => {
            begun = *half == first;
            begun || replaced(&half.header, half.folder)
        }
        State::Closed(why) => return Err(*why),
    };
    let marker_fits = match &marker.0 {
        State::Missing => true,
        State::Opens(half) => {
            let ours = half.header == header && half.folder == new.folder && half.day == 1;
            (begun && ours) || replaced(&half.header, half.folder)
        }
        State::Closed(why) => return Err(*why),
    };
    if !(directory_fits && marker_fits) {
        return Err(PairRefused::Stands);
    }
    Ok([
        PairWrite::Settle,
        PairWrite::Directory(first),
        PairWrite::Marker(1),
    ])
}

/// Paragraph 58: both open, and are of one root and one folder.
fn of_one_pair<'h>(
    directory: &'h Found<Directory>,
    marker: &'h Found<Marker>,
) -> Result<(&'h Directory, &'h Marker), PairRefused> {
    let (directory, marker) = (directory.opened()?, marker.opened()?);
    if directory.header != marker.header || directory.folder != marker.folder {
        return Err(PairRefused::OtherPair);
    }
    directory.phase.days()?;
    counted(marker.day)?;
    Ok((directory, marker))
}

/// Whether the halves belong together at a start, and what to write then.
pub fn start(
    directory: &Found<Directory>,
    marker: &Found<Marker>,
) -> Result<PairStart, PairRefused> {
    let (directory, marker) = of_one_pair(directory, marker)?;
    let half = |phase| {
        PairWrite::Directory(Directory {
            phase,
            ..*directory
        })
    };
    let mut writes = vec![PairWrite::Settle];
    let (clean, day) = match directory.phase {
        Phase::Sealed { day } if marker.day == day => (true, day),
        Phase::Open { day } if marker.day == day => (false, day),
        Phase::Advancing { from } => {
            let to = raised(from)?;
            if marker.day == from {
                writes.push(PairWrite::Marker(to));
            } else if marker.day != to {
                return Err(older(marker.day, from));
            }
            // Not through `Sealed`: a second crash there would make the next
            // start call the stop clean (paragraph 77).
            (false, to)
        }
        Phase::Sealed { day } | Phase::Open { day } => return Err(older(marker.day, day)),
    };
    let next = raised(day)?;
    // The number after `next` has to exist, or the next stop could not be
    // written: refuse at the start instead.
    raised(next)?;
    writes.extend([
        half(Phase::Advancing { from: day }),
        PairWrite::Marker(next),
        half(Phase::Open { day: next }),
    ]);
    Ok(PairStart { clean, writes })
}

/// The writes of a clean stop, after every store is closed and before the
/// folder is unmounted.
pub fn stop(
    directory: &Found<Directory>,
    marker: &Found<Marker>,
) -> Result<[PairWrite; 4], PairRefused> {
    let from = in_use(directory, marker)?;
    let to = raised(from)?;
    let directory = directory.opened()?;
    let half = |phase| {
        PairWrite::Directory(Directory {
            phase,
            ..*directory
        })
    };
    Ok([
        PairWrite::Settle,
        half(Phase::Advancing { from }),
        PairWrite::Marker(to),
        half(Phase::Sealed { day: to }),
    ])
}

/// The number both halves are in use with. Without it no store opens for
/// writing, and nothing is synced or uploaded.
pub fn in_use(directory: &Found<Directory>, marker: &Found<Marker>) -> Result<u64, PairRefused> {
    let (directory, marker) = of_one_pair(directory, marker)?;
    match directory.phase {
        Phase::Open { day } if day == marker.day => Ok(day),
        Phase::Open { day } => Err(older(marker.day, day)),
        Phase::Sealed { .. } | Phase::Advancing { .. } => Err(PairRefused::NotOpen),
    }
}

fn older(marker: u64, directory: u64) -> PairRefused {
    if marker < directory {
        PairRefused::FolderOlder
    } else {
        PairRefused::DirectoryOlder
    }
}
