//! The one place that gives SQLite its keys (D-118, AD-1, AD-2).
//!
//! A program that links this crate has SQLCipher for its SQLite, and tells it
//! once, at its start, how this device's data stands:
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use keeper_keyed::{begin, Device};
//! let device = Device::new("/data/dir", &["keeper.db", "wire/state.db"]);
//! let untold = begin()?; // the first line of main: no database file opens now
//! untold.without_a_key(&[device])?; // never protected, or locked
//! # Ok(())
//! # }
//! ```
//!
//! - **Never protected** ([`Untold::never_protected`]): the hook and the shim
//!   are taken away again. SQLite is as it is without this crate.
//! - **Locked** ([`Untold::locked`], [`Keyed::lock`]): every opening below the
//!   data directory is refused in keeper's words. Nothing is made or changed.
//! - **Open** ([`Keyed::unlock`]): every connection below the data directory
//!   has the key, also those of `syncular-client` and `matrix-sdk`, which open
//!   with a plain `Connection::open`. None elsewhere has it.
//!
//! # Two parts, one judgement
//!
//! SQLite calls the *hook* (`hook`, an auto-extension) at the end of every
//! `sqlite3_open*`, before a page is read. It is the only place that reaches
//! connections other crates open, and gives the key or refuses.
//!
//! The hook alone does not do: by then SQLite has made the file. A refused
//! opening would leave an empty one, and an empty one that was there before
//! could not be told from it. So the *shim* (`shim`) stands before SQLite's own
//! file layer, owns `xOpen` and nothing else, and asks the same judgement
//! (`judge`) first. What it refuses gets a file object that touches no disk,
//! and the hook then says why.
//!
//! What they do not cover is `ATTACH`: SQLite calls no hook for it, and from a
//! connection without a key it would make a plain file. A test forbids the word
//! in keeper's code (`tests/scans.rs`).
//!
//! # An empty file
//!
//! A database of 0 bytes that was there before is damage, never a new one. Who
//! makes the file itself, for its mode, opens it with the parameter
//! [`JUST_MADE`] in a `file:` address; SQLite without this crate ignores it.

mod device;
mod engine;
mod hook;
mod judge;
mod key;
mod look;
mod refusal;
mod shim;
mod told;

pub use device::Device;
pub use engine::{versions, Versions, CIPHER, SQLITE};
pub use key::{Key, NotAKey};
pub use look::{Standing, PROTECTION, PROTECTION_FILES};
pub use refusal::{refusal, Why};
pub use told::{begin, is_protected, Core, Failed, Keyed, Untold};

/// The parameter of a `file:` address by which a caller says that it made this
/// empty file itself, just now: `file:/dir/new.db?keeper_just_made=1`.
pub const JUST_MADE: &str = "keeper_just_made";
