//! What a program without a vault asks first: does anything of protection stand
//! in this data directory?

use std::io::{ErrorKind, Read as _};
use std::path::Path;

use keeper_paths::protection::envelope_folder;

use crate::device::Device;
use crate::shim::PLAIN;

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

/// How protection stands on a device before any key is known (vault format 48,
/// 75, 82; AD-9, AD-13), without linking `keeper-vault` or modifying disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectionStanding {
    /// Neither envelope, latch, previous file, nor non-plain core database.
    Never,
    /// The envelope stands as a regular file and no protection directory or
    /// latch entry is unreadable or malformed on disk. (Programs that link
    /// `keeper-vault` additionally validate envelope and latch structure.)
    Locked,
    /// Protection stands without a usable present envelope (envelope missing
    /// while latch, previous file, or non-plain core DB exists), or a
    /// protection/latch path cannot be resolved or read (fail closed, INV-6).
    Recovery,
}

impl Standing {
    /// Looks before anything is open: to close a file here lets go of the
    /// locks this process has on it.
    pub(crate) fn of(device: &Device) -> Self {
        let mut answer = vault(&envelope_folder(&device.dir));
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

/// Inspects `device` read-only without opening any database that `device.core`
/// does not name, returning [`ProtectionStanding::Never`],
/// [`ProtectionStanding::Locked`], or [`ProtectionStanding::Recovery`].
///
/// Mirrors vault format §48 & §75/§82:
/// - `envelope=no, latch=no, previous=no, encrypted_db=no` -> `Never`
/// - `envelope=no` with latch, previous file, or encrypted DB -> `Recovery`
/// - `envelope=yes, latch=no` -> `Locked` (unlock rewrites latch per §48)
/// - any unreadable/symlinked protection or latch folder/file, or unresolvable
///   latch path -> `Recovery` (never `Never`).
#[must_use]
pub fn inspect(device: &Device) -> ProtectionStanding {
    let env_dir = envelope_folder(&device.dir);
    let env = inspect_folder(
        &env_dir,
        "envelope",
        &["envelope.previous", "latch", "latch.previous"],
    );
    let latch = match device.latch() {
        Ok(folder) => inspect_folder(
            &folder,
            "latch",
            &["latch.previous", "envelope", "envelope.previous"],
        ),
        Err(_) => FolderSeen::Error,
    };
    let mut encrypted_db = false;
    let mut db_error = false;
    for name in device.core {
        match database(&device.dir.join(name)) {
            Standing::Nothing => {}
            Standing::Something => encrypted_db = true,
            Standing::Unknown => db_error = true,
        }
    }
    let (env_primary, env_other) = match env {
        FolderSeen::Error => return ProtectionStanding::Recovery,
        FolderSeen::Clear { primary, other } => (primary, other),
    };
    let (latch_primary, latch_other) = match latch {
        FolderSeen::Error => return ProtectionStanding::Recovery,
        FolderSeen::Clear { primary, other } => (primary, other),
    };
    if db_error {
        return ProtectionStanding::Recovery;
    }
    if env_primary {
        ProtectionStanding::Locked
    } else if latch_primary || env_other || latch_other || encrypted_db {
        ProtectionStanding::Recovery
    } else {
        ProtectionStanding::Never
    }
}

enum FolderSeen {
    Clear { primary: bool, other: bool },
    Error,
}

/// Inspects `folder` without following symlinks: `primary` must be a regular
/// file if present; any symlink/non-directory for `folder` or non-regular file
/// / I/O error for `primary` or `others` fails closed as [`FolderSeen::Error`].
fn inspect_folder(folder: &Path, primary: &str, others: &[&str]) -> FolderSeen {
    match std::fs::symlink_metadata(folder) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return FolderSeen::Error,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return FolderSeen::Clear {
                primary: false,
                other: false,
            };
        }
        Err(_) => return FolderSeen::Error,
    }
    let primary_present = match std::fs::symlink_metadata(folder.join(primary)) {
        Ok(meta) if meta.file_type().is_file() => true,
        Ok(_) => return FolderSeen::Error,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(_) => return FolderSeen::Error,
    };
    let mut other_present = false;
    for name in others {
        match std::fs::symlink_metadata(folder.join(name)) {
            Ok(_) => other_present = true,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return FolderSeen::Error,
        }
    }
    FolderSeen::Clear {
        primary: primary_present,
        other: other_present,
    }
}

fn missing(error: &std::io::Error) -> Standing {
    match error.kind() {
        ErrorKind::NotFound => Standing::Nothing,
        _ => Standing::Unknown,
    }
}

fn vault(folder: &Path) -> Standing {
    match std::fs::symlink_metadata(folder) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Standing::Unknown,
        Err(error) if error.kind() == ErrorKind::NotFound => return Standing::Nothing,
        Err(_) => return Standing::Unknown,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_distinguishes_never_locked_and_recovery() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        std::fs::create_dir(&data).expect("data");
        let device = Device::new(&data, &["keeper.db"]);

        // Neither envelope, latch, nor encrypted DB -> Never.
        assert_eq!(inspect(&device), ProtectionStanding::Never);

        // Plain SQLite header -> still Never.
        let mut plain = Vec::from(PLAIN);
        plain.extend_from_slice(&[0_u8; 32]);
        std::fs::write(data.join("keeper.db"), &plain).expect("plain db");
        assert_eq!(inspect(&device), ProtectionStanding::Never);

        // Non-plain core DB with no envelope or latch -> Recovery.
        std::fs::write(data.join("keeper.db"), [0x5a_u8; 64]).expect("encrypted db");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);

        // Envelope present, latch absent -> Locked (§48 row 4).
        let env_dir = envelope_folder(&data);
        std::fs::create_dir(&env_dir).expect("protection");
        std::fs::write(env_dir.join("envelope"), b"KENV").expect("envelope");
        assert_eq!(inspect(&device), ProtectionStanding::Locked);

        // Envelope + latch present -> Locked.
        let latch_dir = device.latch().expect("latch path");
        std::fs::create_dir(&latch_dir).expect("latch dir");
        std::fs::write(latch_dir.join("latch"), b"KLAT").expect("latch");
        assert_eq!(inspect(&device), ProtectionStanding::Locked);

        // Envelope removed while latch remains -> Recovery.
        std::fs::remove_file(env_dir.join("envelope")).expect("rm envelope");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);

        // Missing data dir with surviving latch -> Recovery.
        std::fs::remove_dir_all(&data).expect("rm data");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);
    }

    #[cfg(unix)]
    #[test]
    fn inspect_fails_closed_on_symlinked_or_non_regular_entries() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        std::fs::create_dir(&data).expect("data");
        let device = Device::new(&data, &[]);

        let env_dir = envelope_folder(&data);
        std::fs::create_dir(&env_dir).expect("protection");
        std::fs::create_dir(env_dir.join("envelope")).expect("dir as envelope");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);

        std::fs::remove_dir(env_dir.join("envelope")).expect("rm");
        std::fs::write(env_dir.join("envelope"), b"KENV").expect("regular envelope");
        let latch_dir = device.latch().expect("latch");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("elsewhere");
        symlink(&elsewhere, &latch_dir).expect("symlink latch dir");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);
    }
}
