//! What a caller is told when something is refused. An error says what the
//! caller can do next. It never says which secret was wrong, and it holds no
//! byte of one.

use std::io;

/// A length, a counter or a moment is at its limit: refused, never wrapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a length or a counter is at its limit")]
pub struct Bounds;

/// The random source gave nothing. Nothing is made without it (paragraph 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the random source gave no bytes")]
pub struct RandomFailed;

/// The typed or pasted form of a key cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("this is not a key as keeper writes one")]
    Form,
    #[error("a character of this key is wrong: its check sum does not fit")]
    Sum,
}

/// Bytes that are not what they should be, seen before any key is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("this was written by another version of keeper")]
    Unknown,
    #[error("this is cut, too long, or damaged")]
    Malformed,
    #[error("this names a hardware key that this platform does not have")]
    OtherPlatform,
}

/// Why the present state is not opened as it stands: a person has to choose a
/// recovery, with the key of the password entry or the recovery key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Recovery {
    #[error("the envelope is missing")]
    EnvelopeMissing,
    #[error("the envelope is damaged")]
    EnvelopeDamaged,
    #[error("the envelope is older than the last one written")]
    EnvelopeOlder,
    #[error("the latch belongs to another envelope or is damaged")]
    LatchDiffers,
}

/// Anything that ends an operation on the protection of this device.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("nothing is protected here")]
    NotProtected,
    #[error("something is protected here already")]
    AlreadyProtected,
    #[error("this key opens nothing here")]
    KeyRefused,
    #[error("recovery is needed: {0}")]
    Recovery(#[from] Recovery),
    /// Nothing was changed. If it lasts, a person moves the file aside, and
    /// then it counts as missing.
    #[error(
        "the file '{file}' cannot be read ({kind}): \
         try again, or move the file aside by hand"
    )]
    Unreadable {
        file: &'static str,
        kind: io::ErrorKind,
    },
    /// It is seen, and a power cut could still take it back. Nothing was built
    /// on it.
    #[error("the file '{file}' could not be made to last ({kind}): try again when there is room")]
    NotKept {
        file: &'static str,
        kind: io::ErrorKind,
    },
    /// Never written over, even if one turned bit made it so.
    #[error(
        "the file '{file}' was written by another version of keeper: \
         use a newer keeper, or move the file aside by hand"
    )]
    OtherVersion { file: &'static str },
    #[error("the present envelope stands, so there is nothing to recover")]
    NothingToRecover,
    #[error("this would go back to an earlier root: open it in folders of its own")]
    EarlierRoot,
    #[error("this envelope belongs to another device")]
    OtherDevice,
    #[error("the key of the password entry or the recovery key has to be given again")]
    KeyNeeded,
    #[error("this key is in use already; a change needs a fresh one")]
    KeyInUse,
    #[error("another way in is being changed; finish that first")]
    ChangeUnderWay,
    #[error("there is no such way in, or it is the last of its kind")]
    NoSuchWay,
    #[error("the question has ended; ask again")]
    QuestionOver,
    #[error("this device's pairing does not allow it")]
    Pairing,
    #[error("the envelope has changed since; look again")]
    MovedOn,
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error(transparent)]
    Random(#[from] RandomFailed),
    #[error(transparent)]
    Bounds(#[from] Bounds),
    #[error("reading or writing failed: {0}")]
    Io(#[from] io::Error),
}
