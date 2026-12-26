//! `keeper-vault`: the key that closes a device's local data (vault format 1).
//!
//! One random root key per installation is wrapped for each way in: a password
//! entry, a recovery key on paper, and on phones the device's hardware. The
//! wraps and the local policy stand in an *envelope*; a *latch* in another
//! place says that something is protected and how far the envelope got. Every
//! store has a key derived from the root.
//!
//! The crate is a leaf and pure: no platform, no database, no process, no
//! network and no clock. Moments are given in, random bytes come from
//! [`Random`], and the disk is behind [`Folder`]. It logs nothing.
//!
//! - [`Protection`] opens, changes and recovers, and writes in one order.
//! - [`Vault`] gives the keys, each a type of its own.
//! - [`SealedFiles`] keeps small files closed.
//! - [`judge`] decides what a wish from outside may do.
//! - [`Grant`] says for how long a phone's hardware may be asked.
//! - [`RootInHand`] and [`SingleKey`] are what may go to another program of
//!   keeper's own.
//! - [`pair`] refuses a data directory and a closed folder of different days.
//!
//! What it does not do: it cannot tell when everything on the machine is put
//! back to an earlier day together, and it holds no lock between processes.
//! One process holds the folders.

mod bytes;
mod crypto;
#[cfg(unix)]
mod dir;
mod envelope;
mod error;
mod folder;
mod grant;
mod hand;
mod keys;
mod latch;
pub mod pair;
mod policy;
mod protection;
mod random;
mod sealed;
mod secret;
mod text;
mod vault;

#[cfg(test)]
mod tests;

#[cfg(unix)]
pub use dir::Dir;
pub use envelope::{
    Envelope, HardwareDraft, HardwareRequest, HardwareSlot, Header, InstallationId, Kind,
    NewHardware, Platform, RootId, SlotId,
};
pub use error::{Bounds, FormatError, RandomFailed, Recovery, TextError, VaultError};
pub use folder::Folder;
pub use grant::{BootId, Grant, GrantKey, GrantMac, Granted, Moment, NoGrant, GRANT_LEN};
pub use hand::{KeyName, NoSuchKey, RootInHand, SingleKey};
pub use keys::{CacheNameKey, DatabaseKey, FolderId, FolderPassword, JournalKey, SqlcipherSalt};
pub use policy::{
    judge, BootNs, EnrolmentId, Limits, Policy, Question, Times, UtcMs, Verdict, Wish,
};
pub use protection::{CutOff, Folders, LatchFound, Noted, Protection, Source, Standing, Unlocked};
pub use random::{Random, SystemRandom};
pub use sealed::{
    Closed, FileName, Name, Purpose, Reading, Reseal, SealError, SealedFiles, SealingKey,
    MOST_CONTENT,
};
pub use secret::{EntryKey, HardwareKey, PersonKey, RecoveryKey};
pub use vault::{Again, NewRoot, Presence, Vault};
