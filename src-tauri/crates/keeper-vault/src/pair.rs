//! The pair of data directory and closed folder (paragraphs 23, 57 to 63 and
//! 66): each half carries a number, and halves of different sessions are
//! refused. A machine that only crashed is never refused.
//!
//! Pure: the two states go in, the answer and the writes come out. The caller
//! carries them out one by one, in this order, each whole: beside, sync,
//! rename, sync the directory. The directory's half is a sealed file with
//! [`Purpose::Pair`] and the name [`PAIR_NAME`].
//!
//! [`Purpose::Pair`]: crate::Purpose::Pair

use crate::bytes::{raised, Take};
use crate::crypto;
use crate::envelope::{Header, RootId};
use crate::error::{Bounds, FormatError};
use crate::keys::FolderId;
use crate::sealed::{Reading, SealingKey};
use crate::secret::Secret;

/// The logical name of the directory's half.
pub const PAIR_NAME: &str = "pair";

const MAGIC: &[u8; 4] = b"KPAR";
const VERSION: u8 = 1;
/// The length of the closed folder's half.
pub const MARKER_LEN: usize = 4 + 1 + Header::LEN + 16 + 8 + 32;
/// The length of the directory's half before it is sealed.
pub const DIRECTORY_LEN: usize = 16 + 1 + 8 + 8;

/// Where the directory's half stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// After a clean stop.
    Sealed { day: u64 },
    /// Between two numbers, `from` and the one after it.
    Advancing { from: u64 },
    /// In use.
    Open { day: u64 },
}

/// `D`: the half in the data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Directory {
    pub folder: FolderId,
    pub phase: Phase,
}

impl Directory {
    pub fn bytes(&self) -> Result<[u8; DIRECTORY_LEN], Bounds> {
        let (phase, from, to) = match self.phase {
            Phase::Sealed { day } => (0, day, day),
            Phase::Advancing { from } => (1, from, raised(from)?),
            Phase::Open { day } => (2, day, day),
        };
        let mut out = [0; DIRECTORY_LEN];
        out[..16].copy_from_slice(&self.folder.0);
        out[16] = phase;
        out[17..25].copy_from_slice(&from.to_be_bytes());
        out[25..].copy_from_slice(&to.to_be_bytes());
        Ok(out)
    }

    pub fn read(bytes: &[u8]) -> Result<Self, FormatError> {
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
        Ok(Self { folder, phase })
    }
}

/// `F`: the half in the closed folder, whose MAC was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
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

/// What stands in the place of one half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found<T> {
    Missing,
    /// A half that opened under the keys of `root`.
    Opens {
        root: RootId,
        half: T,
    },
    /// Something that opens under no key it was tried with.
    Closed,
}

impl<T> Found<T> {
    /// What was found under the keys of another root, if these opened nothing.
    pub fn or(self, other: Self) -> Self {
        match self {
            Self::Closed => other,
            found => found,
        }
    }
}

impl Directory {
    /// What a reading of the sealed half with `key` found.
    pub fn found(reading: &Reading, key: &SealingKey) -> Found<Self> {
        match reading {
            Reading::Absent => Found::Missing,
            Reading::Open(content) => Self::read(content).map_or(Found::Closed, |half| {
                let root = key.header.root();
                Found::Opens { root, half }
            }),
            Reading::Closed(_) => Found::Closed,
        }
    }
}

/// The key of one closed folder's half.
pub struct PairKey {
    pub(crate) key: Secret,
    pub(crate) header: Header,
    pub(crate) folder: FolderId,
}

impl PairKey {
    /// The bytes of the marker for `day`.
    pub fn marker(&self, day: u64) -> Result<Vec<u8>, Bounds> {
        if day == 0 || day == u64::MAX {
            return Err(Bounds);
        }
        let mut out = Vec::with_capacity(MARKER_LEN);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&self.header.bytes());
        out.extend_from_slice(&self.folder.0);
        out.extend_from_slice(&day.to_be_bytes());
        let mac = crypto::mac(&self.key, &out)?;
        out.extend_from_slice(&mac);
        Ok(out)
    }

    /// The pair this key belongs to.
    pub fn pair(&self) -> PairOf {
        PairOf {
            root: self.header.root(),
            folder: self.folder,
        }
    }

    /// What stands in the marker's place; `None` where there is no file.
    pub fn found(&self, bytes: Option<&[u8]>) -> Found<Marker> {
        let Some(bytes) = bytes else {
            return Found::Missing;
        };
        self.read(bytes).map_or(Found::Closed, |half| Found::Opens {
            root: self.header.root(),
            half,
        })
    }

    /// Reads a marker that this root made for this folder.
    pub fn read(&self, bytes: &[u8]) -> Result<Marker, PairRefused> {
        let (named, marker) = parse(bytes).map_err(|_| PairRefused::Damaged)?;
        if named != self.header || marker.folder != self.folder {
            return Err(PairRefused::OtherFolder);
        }
        let (body, mac) = bytes.split_last_chunk::<32>().ok_or(PairRefused::Damaged)?;
        if crypto::mac_fits(&self.key, body, mac) {
            Ok(marker)
        } else {
            Err(PairRefused::Damaged)
        }
    }
}

fn parse(bytes: &[u8]) -> Result<(Header, Marker), FormatError> {
    let mut take = Take::new(bytes);
    take.magic(MAGIC)?;
    take.version(VERSION)?;
    let header = Header::take(&mut take)?;
    let marker = Marker {
        folder: FolderId(take.array()?),
        day: take.counter()?,
    };
    let _mac: [u8; 32] = take.array()?;
    take.end()?;
    Ok((header, marker))
}

/// The halves do not belong together. Nothing is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PairRefused {
    #[error("a half of the pair does not open")]
    Damaged,
    #[error("the closed folder belongs to another installation, root or folder")]
    OtherFolder,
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

/// One write. Each is on the disk before the next begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairWrite {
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

/// The first writes of the pair `new`: at the migration, for a new root and for
/// a new folder id (paragraphs 59 and 72).
///
/// It repeats itself after a crash: nothing may stand, or what the first of
/// these writes, or both, left. Over anything else it refuses, unless
/// `replaces` names the root and folder id of the pair that stands there. Only
/// the journalled migration names one.
///
/// A half that opens under neither root is refused in any case: what it is
/// cannot be told, so nobody can say that it is the one to be replaced.
pub fn begin(
    new: PairOf,
    directory: &Found<Directory>,
    marker: &Found<Marker>,
    replaces: Option<PairOf>,
) -> Result<[PairWrite; 2], PairRefused> {
    let first = Directory {
        folder: new.folder,
        phase: Phase::Sealed { day: 1 },
    };
    let replaced = |root, folder| {
        let stands = PairOf { root, folder };
        stands != new && replaces == Some(stands)
    };
    let mut begun = false;
    let directory_fits = match *directory {
        Found::Missing => true,
        Found::Opens { root, half } => {
            begun = root == new.root && half == first;
            begun || replaced(root, half.folder)
        }
        Found::Closed => return Err(PairRefused::Damaged),
    };
    let marker_fits = match *marker {
        Found::Missing => true,
        Found::Opens { root, half } => {
            let folder = half.folder;
            let ours = PairOf { root, folder } == new && half.day == 1;
            (begun && ours) || replaced(root, folder)
        }
        Found::Closed => return Err(PairRefused::Damaged),
    };
    if !(directory_fits && marker_fits) {
        return Err(PairRefused::Stands);
    }
    Ok([PairWrite::Directory(first), PairWrite::Marker(1)])
}

/// Whether the halves belong together at a start, and what to write then.
pub fn start(directory: &Directory, marker: &Marker) -> Result<PairStart, PairRefused> {
    if directory.folder != marker.folder {
        return Err(PairRefused::OtherFolder);
    }
    let folder = directory.folder;
    let half = |phase| PairWrite::Directory(Directory { folder, phase });
    let mut writes = Vec::new();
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
            writes.push(half(Phase::Sealed { day: to }));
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
pub fn stop(directory: &Directory, marker: &Marker) -> Result<[PairWrite; 3], PairRefused> {
    let from = in_use(directory, marker)?;
    let to = raised(from)?;
    let folder = directory.folder;
    Ok([
        PairWrite::Directory(Directory {
            folder,
            phase: Phase::Advancing { from },
        }),
        PairWrite::Marker(to),
        PairWrite::Directory(Directory {
            folder,
            phase: Phase::Sealed { day: to },
        }),
    ])
}

/// The number both halves are in use with. Without it no store opens for
/// writing, and nothing is synced or uploaded.
pub fn in_use(directory: &Directory, marker: &Marker) -> Result<u64, PairRefused> {
    if directory.folder != marker.folder {
        return Err(PairRefused::OtherFolder);
    }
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
