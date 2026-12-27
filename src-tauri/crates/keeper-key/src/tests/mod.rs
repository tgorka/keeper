//! Every key in these tests is made up, and every bus is a test's own.
#![allow(clippy::unwrap_used)]

mod folder;
mod holding;
mod lines;
mod on_a_bus;
mod told;

use std::path::{Path, PathBuf};

use keeper_paths::protection::{envelope_folder, latch_folder};
use keeper_vault::{Dir, EntryKey, Folders, PersonKey, Platform, Protection, RecoveryKey, Vault};

/// What a refusal said: the types that hold keys have no `Debug`.
fn refused<T, E>(result: Result<T, E>) -> E {
    match result {
        Ok(_) => panic!("this had to be refused"),
        Err(error) => error,
    }
}

/// A protected data directory, and the key of its password entry.
struct Device {
    _home: tempfile::TempDir,
    data: PathBuf,
    entry: EntryKey,
}

fn protection(data: &Path) -> Protection<Dir, Dir> {
    Protection::new(
        Platform::Linux,
        Folders {
            envelopes: Dir::open(&envelope_folder(data)).unwrap(),
            latches: Dir::open(&latch_folder(data).unwrap()).unwrap(),
        },
    )
}

impl Device {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().canonicalize().unwrap().join("data");
        for folder in [envelope_folder(&data), latch_folder(&data).unwrap()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let entry = EntryKey::generate().unwrap();
        let recovery = RecoveryKey::generate().unwrap();
        protection(&data).create(&entry, &recovery, false).unwrap();
        Self {
            _home: home,
            data,
            entry,
        }
    }

    /// The same device for another holder. The first one has to be there still.
    fn again(&self) -> Self {
        Self {
            _home: tempfile::tempdir().unwrap(),
            data: self.data.clone(),
            entry: EntryKey::read(&self.entry.text()).unwrap(),
        }
    }

    /// What the program that asks a person does.
    fn unlock(&self) -> Vault {
        let key = PersonKey::Entry(&self.entry);
        protection(&self.data).unlock(&key).unwrap().vault
    }
}
