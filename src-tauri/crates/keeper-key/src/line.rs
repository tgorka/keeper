//! What is said on the private line, and how it is written.
//!
//! A frame is four bytes of length, one byte that says what it is, and its
//! body; numbers are big-endian. Both sides begin with `hello`, whose form never
//! changes: the lines each can speak and what it was built from. Both then speak
//! the highest line that both know. If there is none, that is told, and nothing
//! happens to the key.
//!
//! keeperd and the program that asks a person for the key only ask, and each
//! question has one answer, in its order. What stands is told to keeperd
//! unasked, at the beginning and at every change.
//!
//! Whatever may hold a key is read into and written from memory that is wiped.
//! Between the two it lies in the kernel's buffer of the socket, which is freed
//! and not wiped. That is accepted, as what the HMAC leaves on the stack is
//! (vault format 81): no program of the user can read the kernel's memory.

use std::io;
use std::ops::RangeInclusive;

use keeper_vault::{BootNs, Header, KeyName, Purpose, RootInHand, SingleKey};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use zeroize::Zeroizing;

use crate::holder::{Reason, Refusal, State};

/// The lines this build speaks. A new one comes beside the old ones: a holder
/// with the key that shares no line with a new keeperd is replaced only at the
/// next full lock, and until then nobody could open keeper.
pub(crate) const LINES: RangeInclusive<u16> = 1..=1;
const MAGIC: &[u8; 4] = b"KKEY";
/// The longest body: a store's name is at most 4,096 bytes.
const MOST: usize = 8 * 1024;
const MOST_BUILD: usize = 64;

/// One frame, as it is written.
pub(crate) type Frame = Zeroizing<Vec<u8>>;

/// Who is at the other end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Keeperd,
    /// The program that asks a person for the key.
    Handing,
    Holder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hello {
    pub lines: RangeInclusive<u16>,
    pub role: Role,
    /// What the program was built from, for the log.
    pub build: String,
}

/// What the holder is asked.
pub(crate) enum Ask {
    /// keeperd: one key below the root.
    Key(KeyName),
    /// keeperd: a person answered the system's question.
    Answered,
    /// keeperd: lock everything.
    Lock(Reason),
    /// keeperd: it is still saving or ending something.
    AtWork,
    /// keeperd: nothing typed or under way is left.
    Settled,
    /// keeperd: every store is closed.
    Closed,
    /// keeperd: flush ciphertext metadata (`diriv`, `.name`, dirs) for a
    /// relative path inside the closed folder (`Q-9`).
    FlushCiphertext(String),
    /// keeperd: query drive prefixes held because of `AD-5` longname orphans
    /// detected after an unclean stop.
    UncleanOrphans,
    /// The program that asked a person: the root of the vault it opened.
    Open(RootInHand),
}

/// What the holder says.
pub(crate) enum Tell {
    /// Unasked.
    State(State),
    Key(SingleKey),
    Done,
    Refused(Refusal),
    Orphans(Vec<String>),
}

/// What came in cannot be what it should be: the line ends.
pub(crate) fn garbled() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the key's line said what nobody says",
    )
}

/// The next frame's kind and body. `None` at the end of the line.
pub(crate) async fn read(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<(u8, Frame)>> {
    let mut head = [0; 5];
    match from.read_exact(&mut head[..1]).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    from.read_exact(&mut head[1..]).await?;
    let [a, b, c, d, kind] = head;
    let length = usize::try_from(u32::from_be_bytes([a, b, c, d])).map_err(|_| garbled())?;
    if length > MOST {
        return Err(garbled());
    }
    let mut body = Zeroizing::new(vec![0; length]);
    from.read_exact(&mut body).await?;
    Ok(Some((kind, body)))
}

/// A frame, written in one piece of memory that never grows, so that no part of
/// it stays behind.
fn frame(kind: u8, parts: &[&[u8]]) -> Frame {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    let mut out = Zeroizing::new(Vec::with_capacity(5 + length));
    // Longer than `MOST` is refused where it is read.
    let said = u32::try_from(length).unwrap_or(u32::MAX);
    out.extend_from_slice(&said.to_be_bytes());
    out.push(kind);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// Takes a body apart from the front.
struct Take<'a>(&'a [u8]);

impl Take<'_> {
    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk::<N>().ok_or_else(garbled)?;
        self.0 = rest;
        Ok(*taken)
    }

    fn end(self) -> io::Result<()> {
        self.0.is_empty().then_some(()).ok_or_else(garbled)
    }

    fn text(self) -> io::Result<String> {
        String::from_utf8(self.0.to_vec()).map_err(|_| garbled())
    }
}

// ---- hello: the same for every line there will ever be ----

const HELLO: u8 = 0;

impl Hello {
    pub fn new(role: Role, build: &str) -> Self {
        let mut build = build.to_owned();
        while build.len() > MOST_BUILD {
            build.pop();
        }
        Self {
            lines: LINES,
            role,
            build,
        }
    }

    pub fn frame(&self) -> Frame {
        let role = match self.role {
            Role::Keeperd => 1,
            Role::Handing => 2,
            Role::Holder => 3,
        };
        frame(
            HELLO,
            &[
                MAGIC,
                &self.lines.start().to_be_bytes(),
                &self.lines.end().to_be_bytes(),
                &[role],
                self.build.as_bytes(),
            ],
        )
    }

    /// The first frame of the other side.
    pub async fn read(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        let (kind, body) = read(from).await?.ok_or(io::ErrorKind::UnexpectedEof)?;
        let mut take = Take(&body);
        if kind != HELLO || take.array::<4>()? != *MAGIC {
            return Err(garbled());
        }
        let lines = u16::from_be_bytes(take.array()?)..=u16::from_be_bytes(take.array()?);
        let role = match take.array()? {
            [1] => Role::Keeperd,
            [2] => Role::Handing,
            [3] => Role::Holder,
            _ => return Err(garbled()),
        };
        let build = take.text()?;
        if build.len() > MOST_BUILD || build.contains(char::is_control) {
            return Err(garbled());
        }
        Ok(Self { lines, role, build })
    }

    /// The highest line that both speak.
    pub fn common(&self, other: &Self) -> Option<u16> {
        let highest = *self.lines.end().min(other.lines.end());
        let both = self.lines.contains(&highest) && other.lines.contains(&highest);
        both.then_some(highest)
    }
}

// ---- line 1 ----

const KEY: u8 = 1;
const ANSWERED: u8 = 2;
const LOCK: u8 = 3;
const SETTLED: u8 = 4;
const CLOSED: u8 = 5;
const OPEN: u8 = 6;
const AT_WORK: u8 = 7;
const FLUSH_CIPHERTEXT: u8 = 8;
const UNCLEAN_ORPHANS: u8 = 9;

const STATE: u8 = 16;
const KEY_IS: u8 = 17;
const DONE: u8 = 18;
const REFUSED: u8 = 19;
const ORPHANS: u8 = 20;

/// The purposes keeperd may ask a sealing key for. The pair's is not among
/// them: who runs the closed folder keeps it (story 2.2).
const PURPOSES: [Purpose; 6] = [
    Purpose::Queue,
    Purpose::Plan,
    Purpose::Draft,
    Purpose::Settings,
    Purpose::State,
    Purpose::CutDrives,
];

fn name_frame(name: &KeyName) -> Frame {
    let (tag, rest) = match name {
        KeyName::Database => (1, ""),
        KeyName::Sealing(purpose) => (2, purpose.word()),
        KeyName::Journal => (3, ""),
        KeyName::SqlcipherSalt(store) => (4, store.as_str()),
    };
    frame(KEY, &[&[tag], rest.as_bytes()])
}

fn read_name(body: &[u8]) -> io::Result<KeyName> {
    let mut take = Take(body);
    let [tag] = take.array()?;
    match tag {
        1 => take.end().map(|()| KeyName::Database),
        2 => {
            let word = take.text()?;
            let known = PURPOSES.into_iter().find(|one| one.word() == word);
            known.map(KeyName::Sealing).ok_or_else(garbled)
        }
        3 => take.end().map(|()| KeyName::Journal),
        4 => take.text().map(KeyName::SqlcipherSalt),
        _ => Err(garbled()),
    }
}

fn reason_byte(reason: Reason) -> u8 {
    match reason {
        Reason::Deadline => 1,
        Reason::ByHand => 2,
        Reason::CutOff => 3,
        Reason::Logout => 4,
        Reason::Stopped => 5,
        Reason::FolderLost => 6,
    }
}

fn read_reason(byte: u8) -> io::Result<Reason> {
    match byte {
        1 => Ok(Reason::Deadline),
        2 => Ok(Reason::ByHand),
        3 => Ok(Reason::CutOff),
        4 => Ok(Reason::Logout),
        5 => Ok(Reason::Stopped),
        6 => Ok(Reason::FolderLost),
        _ => Err(garbled()),
    }
}

impl Ask {
    pub fn frame(&self) -> Frame {
        match self {
            Self::Key(name) => name_frame(name),
            Self::Answered => frame(ANSWERED, &[]),
            Self::Lock(reason) => frame(LOCK, &[&[reason_byte(*reason)]]),
            Self::AtWork => frame(AT_WORK, &[]),
            Self::Settled => frame(SETTLED, &[]),
            Self::Closed => frame(CLOSED, &[]),
            Self::FlushCiphertext(path) => frame(FLUSH_CIPHERTEXT, &[path.as_bytes()]),
            Self::UncleanOrphans => frame(UNCLEAN_ORPHANS, &[]),
            Self::Open(root) => frame(OPEN, &[root.expose()]),
        }
    }

    /// `None` for what this build does not know: it is refused, and the line
    /// goes on.
    pub fn read(kind: u8, mut body: Frame) -> Option<Self> {
        match (kind, body.as_mut_slice()) {
            (KEY, name) => read_name(name).ok().map(Self::Key),
            (ANSWERED, []) => Some(Self::Answered),
            // The other reasons are the holder's own to find.
            (LOCK, [reason]) => match read_reason(*reason) {
                Ok(reason @ (Reason::ByHand | Reason::CutOff)) => Some(Self::Lock(reason)),
                _ => None,
            },
            (AT_WORK, []) => Some(Self::AtWork),
            (SETTLED, []) => Some(Self::Settled),
            (CLOSED, []) => Some(Self::Closed),
            (FLUSH_CIPHERTEXT, bytes) => {
                let path = std::str::from_utf8(bytes).ok()?;
                (!path.is_empty() && !path.contains('\0'))
                    .then(|| Self::FlushCiphertext(path.to_owned()))
            }
            (UNCLEAN_ORPHANS, []) => Some(Self::UncleanOrphans),
            (OPEN, root) => {
                let root = <&mut [u8; 32]>::try_from(root).ok()?;
                Some(Self::Open(RootInHand::take(root)))
            }
            _ => None,
        }
    }
}

/// What the holder said, as the other end reads it: a key becomes one again
/// with the name it was asked for.
pub(crate) enum Told {
    State(State),
    Answer(Answer),
}

pub(crate) enum Answer {
    /// The root it belongs to, and its bytes.
    Key(Frame),
    Done,
    Refused(Refusal),
    Orphans(Vec<String>),
}

impl Answer {
    pub fn key(self, name: KeyName) -> io::Result<SingleKey> {
        let Self::Key(mut body) = self else {
            return Err(garbled());
        };
        let (header, key) = body.split_at_mut_checked(Header::LEN).ok_or_else(garbled)?;
        let header = Header::read(header).map_err(|_| garbled())?;
        let key = <&mut [u8; 32]>::try_from(key).map_err(|_| garbled())?;
        Ok(SingleKey::take(name, header, key))
    }
}

impl Tell {
    pub fn frame(&self) -> Frame {
        match self {
            Self::State(state) => state_frame(state),
            Self::Key(key) => frame(KEY_IS, &[&key.header().bytes(), key.expose()]),
            Self::Done => frame(DONE, &[]),
            Self::Refused(refusal) => frame(REFUSED, &[&[refusal_byte(*refusal)]]),
            Self::Orphans(drives) => orphans_frame(drives),
        }
    }
}

impl Told {
    pub fn read(kind: u8, body: Frame) -> io::Result<Self> {
        match (kind, body.as_slice()) {
            (STATE, state) => read_state(state).map(Self::State),
            (KEY_IS, _) => Ok(Self::Answer(Answer::Key(body))),
            (DONE, []) => Ok(Self::Answer(Answer::Done)),
            (REFUSED, [why]) => read_refusal(*why).map(|why| Self::Answer(Answer::Refused(why))),
            (ORPHANS, bytes) => read_orphans(bytes).map(|list| Self::Answer(Answer::Orphans(list))),
            _ => Err(garbled()),
        }
    }
}

fn orphans_frame(drives: &[String]) -> Frame {
    let body_len = drives
        .iter()
        .try_fold(4usize, |acc, drive| {
            acc.checked_add(4)?.checked_add(drive.len())
        })
        .unwrap_or(usize::MAX);
    // If the drive list would exceed the frame cap, collapse conservatively to
    // `["*"]` (hold deletions on every drive) instead of emitting an unreadable
    // oversized frame.
    let fallback = [crate::durability::ALL_DRIVES.to_owned()];
    let list: &[String] = if body_len > MOST { &fallback } else { drives };

    let mut body = Vec::with_capacity(body_len.min(MOST));
    let count = u32::try_from(list.len()).unwrap_or(u32::MAX);
    body.extend_from_slice(&count.to_be_bytes());
    for drive in list {
        let len = u32::try_from(drive.len()).unwrap_or(u32::MAX);
        body.extend_from_slice(&len.to_be_bytes());
        body.extend_from_slice(drive.as_bytes());
    }
    frame(ORPHANS, &[&body])
}

fn read_orphans(body: &[u8]) -> io::Result<Vec<String>> {
    let mut take = Take(body);
    let count = usize::try_from(u32::from_be_bytes(take.array()?)).map_err(|_| garbled())?;
    let mut out = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let len = usize::try_from(u32::from_be_bytes(take.array()?)).map_err(|_| garbled())?;
        let (bytes, rest) = take.0.split_at_checked(len).ok_or_else(garbled)?;
        take.0 = rest;
        let word = std::str::from_utf8(bytes).map_err(|_| garbled())?;
        out.push(word.to_owned());
    }
    take.end()?;
    Ok(out)
}

fn state_frame(state: &State) -> Frame {
    let (tag, reason, until) = match *state {
        State::Locked => (1, 0, 0),
        State::Open { deadline } => (2, 0, deadline.0),
        State::Closing { reason, until } => (3, reason_byte(reason), until.0),
        State::Shutting { reason } => (4, reason_byte(reason), 0),
    };
    frame(STATE, &[&[tag, reason], &until.to_be_bytes()])
}

fn read_state(body: &[u8]) -> io::Result<State> {
    let mut take = Take(body);
    let [tag, reason] = take.array()?;
    let until = BootNs(u64::from_be_bytes(take.array()?));
    take.end()?;
    match (tag, reason, until) {
        (1, 0, BootNs(0)) => Ok(State::Locked),
        (2, 0, deadline) => Ok(State::Open { deadline }),
        (3, reason, until) => read_reason(reason).map(|reason| State::Closing { reason, until }),
        (4, reason, BootNs(0)) => read_reason(reason).map(|reason| State::Shutting { reason }),
        _ => Err(garbled()),
    }
}

const REFUSALS: [Refusal; 15] = [
    Refusal::Locked,
    Refusal::Shutting,
    Refusal::NeedsKey,
    Refusal::KeyRefused,
    Refusal::Envelope,
    Refusal::NoSession,
    Refusal::NotUnderstood,
    Refusal::BareFolderNotEmpty,
    Refusal::BareFolderDamaged,
    Refusal::FolderOlder,
    Refusal::DirectoryOlder,
    Refusal::OtherPair,
    Refusal::PairDamaged,
    Refusal::GocryptfsTooOld,
    Refusal::FolderMount,
];

fn refusal_byte(refusal: Refusal) -> u8 {
    match refusal {
        Refusal::Locked => 1,
        Refusal::Shutting => 2,
        Refusal::NeedsKey => 3,
        Refusal::KeyRefused => 4,
        Refusal::Envelope => 5,
        Refusal::NoSession => 6,
        Refusal::NotUnderstood => 7,
        Refusal::BareFolderNotEmpty => 8,
        Refusal::BareFolderDamaged => 9,
        Refusal::FolderOlder => 10,
        Refusal::DirectoryOlder => 11,
        Refusal::OtherPair => 12,
        Refusal::PairDamaged => 13,
        Refusal::GocryptfsTooOld => 14,
        Refusal::FolderMount => 15,
    }
}

fn read_refusal(byte: u8) -> io::Result<Refusal> {
    let known = REFUSALS.into_iter().find(|one| refusal_byte(*one) == byte);
    known.ok_or_else(garbled)
}
