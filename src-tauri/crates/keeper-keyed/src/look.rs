//! What a program without a vault asks first: does anything of protection stand
//! in this data directory?

use std::io::{ErrorKind, Read as _};
use std::path::Path;

use crate::device::Device;
use crate::shim::PLAIN;

/// The folder of the envelope, below the data directory. The latch lies in a
/// folder of its own beside it ([`Device::latch`]): put back to an earlier day,
/// the data directory alone does not take the latch along.
pub const PROTECTION: &str = "protection";

/// The vault's files: the envelope and the latch, each with the one before it.
pub const PROTECTION_FILES: [&str; 4] =
    ["envelope", "envelope.previous", "latch", "latch.previous"];

/// The answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// A clear no.
    Nothing,
    /// A file of the vault's, or a core database that is not plain.
    Something,
    /// The disk did not say.
    Unknown,
}

impl Standing {
    /// Looks before anything is open: to close a file here lets go of the
    /// locks this process has on it.
    pub(crate) fn of(device: &Device) -> Self {
        let mut answer = vault(&device.dir.join(PROTECTION));
        // Nobody can say where the latch is: nobody can say that there is none.
        let latch = device
            .latch()
            .map_or(Self::Unknown, |folder| vault(&folder));
        if answer != Self::Something && latch != Self::Nothing {
            answer = latch;
        }
        for name in device.core {
            if answer == Self::Something {
                break;
            }
            match database(&device.dir.join(name)) {
                Self::Nothing => {}
                other => answer = other,
            }
        }
        answer
    }
}

fn missing(error: &std::io::Error) -> Standing {
    match error.kind() {
        ErrorKind::NotFound => Standing::Nothing,
        _ => Standing::Unknown,
    }
}

fn vault(folder: &Path) -> Standing {
    for name in PROTECTION_FILES {
        match std::fs::symlink_metadata(folder.join(name)) {
            Ok(_) => return Standing::Something,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Standing::Unknown,
        }
    }
    Standing::Nothing
}

/// A file too short for the first bytes of a database is no sign of anything: a
/// plain SQLite makes an empty one and fills it later, and says itself what is
/// wrong with any other.
fn database(path: &Path) -> Standing {
    let mut head = [0_u8; 16];
    let read = std::fs::File::open(path).and_then(|mut file| {
        if file.metadata()?.len() < 16 {
            return Ok(false);
        }
        file.read_exact(&mut head).map(|()| true)
    });
    match read {
        Ok(false) => Standing::Nothing,
        Ok(true) if &head == PLAIN => Standing::Nothing,
        // Closed, or damaged: nothing is made anew over either.
        Ok(true) => Standing::Something,
        Err(error) => missing(&error),
    }
}
