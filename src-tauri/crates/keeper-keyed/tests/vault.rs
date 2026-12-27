//! With the real vault: its files are the ones a program without a key looks
//! for, and its key opens the data.
#![cfg(unix)]

use std::path::Path;

use keeper_keyed::{begin, Core, Device, Key, Standing, PROTECTION, PROTECTION_FILES};
use keeper_vault::{Dir, EntryKey, Folders, PersonKey, Platform, Protection, RecoveryKey, Vault};
use rusqlite::Connection;

const CORE: &[&str] = &["keeper.db"];

/// A vault beside `device`'s data, changed once so that each of its files has
/// the one before it.
fn protected(data: &Path, device: &Device) -> Vault {
    let envelopes = data.join(PROTECTION);
    let latches = device.latch().expect("a place");
    for folder in [&envelopes, &latches] {
        std::fs::create_dir(folder).expect("made");
    }
    let folders = Folders {
        envelopes: Dir::open(&envelopes).expect("opens"),
        latches: Dir::open(&latches).expect("opens"),
    };
    let mut protection = Protection::new(Platform::Linux, folders);
    let entry = EntryKey::generate().expect("random");
    let recovery = RecoveryKey::generate().expect("random");
    let created = protection.create(&entry, &recovery, false);
    let mut vault = created
        .map_err(|error| error.to_string())
        .expect("made")
        .vault;
    let second = EntryKey::generate().expect("random");
    protection
        .give_again(&vault, &PersonKey::Entry(&entry))
        .and_then(|again| protection.add_entry(&mut vault, &second, again))
        .map_err(|error| error.to_string())
        .expect("changed");
    vault
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .expect("lists")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .into_string()
                .expect("text")
        })
        .collect();
    names.sort();
    names
}

#[test]
fn the_vaults_files_are_the_ones_that_are_looked_for() {
    let dir = tempfile::tempdir().expect("a directory");
    let data = dir.path().join("data");
    std::fs::create_dir(&data).expect("made");
    let device = Device::new(&data, CORE);
    protected(&data, &device);
    let latch = device.latch().expect("a place");
    let mut written = names(&data.join(PROTECTION));
    written.extend(names(&latch));
    assert_eq!(written, PROTECTION_FILES);
    // Either folder alone says that something is protected.
    std::fs::remove_dir_all(data.join(PROTECTION)).expect("gone");
    let told = begin().expect("begun").without_a_key(&[device]);
    assert_eq!(told.expect("told"), Standing::Something);
}

#[test]
fn the_vaults_key_opens_the_data() {
    let dir = tempfile::tempdir().expect("a directory");
    let data = dir.path().join("data");
    std::fs::create_dir(&data).expect("made");
    let device = Device::new(&data, CORE);
    let vault = protected(&data, &device);
    let key = || Key::raw(vault.database_key().expect("a key").raw()).expect("its form");
    let keyed = begin().expect("begun").locked(&device).expect("told");
    keyed.unlock(key(), Core::FirstStart).expect("open");
    Connection::open(data.join("keeper.db"))
        .and_then(|db| db.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (1)"))
        .expect("written");
    keyed.lock();
    keyed.unlock(key(), Core::MustBeThere).expect("open again");
}
