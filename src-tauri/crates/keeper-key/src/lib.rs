//! The one small program that keeps the key of this device's data on Linux
//! (AD-11, AD-12): `keeperd --keep-key`, in a systemd unit of its own.
//!
//! It holds the root key in memory from a person's unlock until the full lock,
//! while keeperd is restarted, crashes or is installed anew. It is not
//! keeperd: it opens no store, and it speaks to the main process of keeperd's
//! unit alone, over a private line that carries no operation of keeper's.
//!
//! - [`Holder`] decides: open, closing, shutting, locked, and what ends each.
//!   Pure, with every moment given in.
//! - [`keep`] runs it: the line, the clock that counts sleep, the login
//!   session, and who is asking.
//! - [`Line`] is keeperd's end. What works with a key runs inside
//!   [`Line::while_open`] and ends with it.
//! - [`Handing`] is the end of the program that asks a person for the key. It
//!   gives the root from an open vault straight to the holder: keeperd lends it
//!   a connection and never sees that key.
//!
//! No key goes into an argument, the environment, a file or the log.
#![cfg(target_os = "linux")]

mod clock;
mod dumps;
pub(crate) mod durability;
mod folder;
mod holder;
mod keep;
mod line;
mod other_end;
mod renewal;
mod system;
mod unlock_ctrl;
mod watched;
mod window_keys;

#[cfg(test)]
mod tests;

pub use dumps::leave_no_dumps;
pub use durability::{DurabilityError, OrphanScan, ALL_DRIVES};
pub use folder::{
    clean_closed_folder, find_busy_holders, mount_status, prepare_bare_folder, BusyHolder,
    BusyScan, FolderConfig, FolderError, HolderKind, MountStatus,
};
pub use holder::{Holder, Reason, Refusal, State};
pub use keep::{keep, Ended, KeepError, Place};
pub use other_end::{lend, Handing, Line, LineError, Lost, Seen, AT_WORK_EVERY};
pub use unlock_ctrl::{
    recv_ctrl, send_ctrl, send_ctrl_timeout, CtrlReader, CtrlToUnlock, UnlockDiag, UnlockToCtrl,
    DEFAULT_CTRL_WRITE_TIMEOUT,
};
pub use window_keys::{WindowKeysBundle, WindowKeysError, FRAME_LEN, SEALED_PURPOSES};
