//! Paragraphs 25 to 29 and 50, on the simulated disk and on a real folder.

use std::io;

use super::disk::{Sim, Snapshot, Trouble};
use super::{entry, protected, recovery, refused, Dice, World};
use crate::{
    Closed, FileName, Folder, Name, Platform, Purpose, Reading, SealError, SealedFiles, SealingKey,
    Vault, MOST_CONTENT,
};

fn files(world: &World) -> SealedFiles<Sim, Dice> {
    let [folder, _] = world.folders();
    SealedFiles::with_random(folder, Dice(3))
}

fn vault() -> Vault {
    protected().2.vault
}

fn key() -> SealingKey {
    vault().sealing_key(Purpose::State).unwrap()
}

fn name(name: &str) -> Name<'_> {
    Name::new(name).unwrap()
}

fn file(name: &str) -> FileName<'_> {
    FileName::new(name).unwrap()
}

/// The three answers, in words that can be compared.
fn answer(reading: Reading) -> Result<Option<Vec<u8>>, Closed> {
    match reading {
        Reading::Absent => Ok(None),
        Reading::Open(content) => Ok(Some(content.to_vec())),
        Reading::Closed(closed) => Err(closed),
    }
}

#[test]
fn a_file_is_absent_open_or_closed() {
    let world = World::default();
    let (mut files, key) = (files(&world), key());
    let (file, name) = (file("devices"), name("wire/devices.json"));
    assert_eq!(answer(files.read(file, &key, name)), Ok(None));
    for content in [&b"one"[..], b"", b"two"] {
        files.write(file, &key, name, content).unwrap();
        assert_eq!(
            answer(files.read(file, &key, name)),
            Ok(Some(content.to_vec()))
        );
    }
    let on_disk = world.snapshot()[0].clone();
    assert_eq!(on_disk.keys().collect::<Vec<_>>(), ["devices.kseal"]);
    assert!(!on_disk["devices.kseal"]
        .windows(3)
        .any(|part| part == b"two"));

    // Every write has a nonce of its own.
    files.write(file, &key, name, b"two").unwrap();
    assert_ne!(world.snapshot()[0], on_disk);

    assert!(files.remove(file, &key, name).unwrap());
    assert!(world.is_kept());
    assert!(!files.remove(file, &key, name).unwrap());
    assert_eq!(answer(files.read(file, &key, name)), Ok(None));
}

/// Paragraph 31 for files: another purpose, name, root or installation.
#[test]
fn a_file_opens_for_what_it_was_sealed_for_alone() {
    let world = World::default();
    let vault = vault();
    let mut files = files(&world);
    let key = vault.sealing_key(Purpose::State).unwrap();
    files
        .write(file("a"), &key, name("logical"), b"content")
        .unwrap();

    let all = [
        Purpose::Queue,
        Purpose::Plan,
        Purpose::Draft,
        Purpose::Settings,
        Purpose::Pair,
        Purpose::CutDrives,
    ];
    for purpose in all {
        let other = vault.sealing_key(purpose).unwrap();
        assert_eq!(
            answer(files.read(file("a"), &other, name("logical"))),
            Err(Closed::Refused)
        );
    }
    // Byte by byte: no other case, no normalising.
    for other in ["Logical", "logical ", "logica", "logic\u{430}l"] {
        assert_eq!(
            answer(files.read(file("a"), &key, name(other))),
            Err(Closed::Refused)
        );
    }
    let elsewhere = World::default();
    let mut other = super::protection(&elsewhere, Platform::Linux, 77);
    let other = other
        .create(&entry(4), &recovery(5), false)
        .unwrap()
        .vault
        .sealing_key(Purpose::State)
        .unwrap();
    assert_eq!(
        answer(files.read(file("a"), &other, name("logical"))),
        Err(Closed::OtherRoot)
    );
    // Moved to another place it is the same file, and sealed for the old name.
    let sealed = world.snapshot()[0]["a.kseal"].clone();
    world.put(0, "b.kseal", &sealed);
    assert_eq!(
        answer(files.read(file("b"), &key, name("b"))),
        Err(Closed::Refused)
    );
}

/// Paragraph 27: whatever the third answer is for, nothing is written over it.
#[test]
fn a_closed_or_damaged_file_is_never_overwritten() {
    let world = World::default();
    let (mut files, key) = (files(&world), key());
    let name = name("a");
    files.write(file("a"), &key, name, b"content").unwrap();
    let whole = world.snapshot()[0]["a.kseal"].clone();
    let mut other_version = whole.clone();
    other_version[4] = 2;
    let cases = [
        (Vec::new(), Closed::Malformed),
        (b"{\"plain\":true}".to_vec(), Closed::Malformed),
        (whole[..whole.len() - 1].to_vec(), Closed::Malformed),
        (other_version, Closed::Unknown),
    ];
    for (bytes, closed) in cases {
        world.put(0, "a.kseal", &bytes);
        let before = world.snapshot();
        assert_eq!(answer(files.read(file("a"), &key, name)), Err(closed));
        for refusal in [
            files.write(file("a"), &key, name, b"new").err(),
            files.remove(file("a"), &key, name).err(),
        ] {
            assert!(matches!(refusal, Some(SealError::Closed(why)) if why == closed));
        }
        assert_eq!(world.snapshot(), before);
    }
}

/// Only for the change of a root, and only over what opens under the root
/// before for the same name.
#[test]
fn a_file_of_the_root_before_is_written_over_by_name_alone() {
    let world = World::default();
    let mut files = files(&world);
    let before = vault();
    let after = {
        let (entry, recovery) = (entry(6), recovery(7));
        let new = crate::NewRoot::after(&before, &entry, &recovery, &mut Dice(8));
        new.unwrap().vault
    };
    let [old, new] = [&before, &after].map(|vault| vault.sealing_key(Purpose::Pair).unwrap());
    let state = before.sealing_key(Purpose::State).unwrap();
    let (file, right) = (file("a"), name("a"));
    files.write(file, &old, right, b"of before").unwrap();
    let stands = world.snapshot();
    assert!(files.write(file, &new, right, b"new").is_err());
    assert!(files.write_over(file, &new, &new, right, b"new").is_err());
    assert!(files.write_over(file, &state, &new, right, b"new").is_err());
    assert!(files
        .write_over(file, &old, &new, name("b"), b"new")
        .is_err());
    assert_eq!(world.snapshot(), stands);

    files.write_over(file, &old, &new, right, b"new").unwrap();
    // Again, for whoever was ended after it.
    files.write_over(file, &old, &new, right, b"new").unwrap();
    assert_eq!(
        answer(files.read(file, &new, right)),
        Ok(Some(b"new".to_vec()))
    );
}

/// A folder whose reading fails otherwise than with "not there".
struct Failing(io::ErrorKind);

impl Folder for Failing {
    type New = ();

    fn names(&self) -> io::Result<Vec<std::ffi::OsString>> {
        Err(self.0.into())
    }

    fn read(&self, _: &str, _: usize) -> io::Result<Option<Vec<u8>>> {
        Err(self.0.into())
    }

    fn create(&self, _: &str) -> io::Result<()> {
        panic!("nothing is made after a reading that failed");
    }

    fn write(&self, (): &mut (), _: &[u8]) -> io::Result<()> {
        panic!("nothing is written after a reading that failed");
    }

    fn sync(&self, (): ()) -> io::Result<()> {
        panic!("nothing is synced after a reading that failed");
    }

    fn rename(&self, _: &str, _: &str) -> io::Result<()> {
        panic!("nothing is renamed after a reading that failed");
    }

    fn remove(&self, _: &str) -> io::Result<bool> {
        panic!("nothing is removed after a reading that failed");
    }

    fn sync_folder(&self) -> io::Result<()> {
        panic!("nothing is synced after a reading that failed");
    }
}

#[test]
fn a_reading_that_fails_is_not_an_absent_file() {
    let key = key();
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::NotFound,
        io::ErrorKind::NotConnected,
        io::ErrorKind::Interrupted,
        io::ErrorKind::Other,
    ] {
        let mut files = SealedFiles::new(Failing(kind));
        let (file, name) = (file("a"), name("a"));
        assert_eq!(
            answer(files.read(file, &key, name)),
            Err(Closed::Unreadable(kind))
        );
        assert!(files.write(file, &key, name, b"new").is_err());
        assert!(files.remove(file, &key, name).is_err());
        assert!(files.list().is_err());

        // And of an envelope or a latch: never "not protected".
        let protection = crate::Protection::new(Platform::Linux, Failing(kind), Failing(kind));
        assert!(matches!(
            refused(protection.standing(false)),
            crate::VaultError::Io(_)
        ));
        assert!(matches!(
            refused(protection.envelope()),
            crate::VaultError::Io(_)
        ));
    }
}

#[test]
fn a_write_ended_anywhere_leaves_the_old_content_or_the_new() {
    let key = key();
    let (file, name) = (file("a"), name("a"));
    for first in [None, Some(&b"the old one"[..])] {
        let world = World::default();
        if let Some(content) = first {
            files(&world).write(file, &key, name, content).unwrap();
        }
        let base = world.snapshot();
        let run = |step, trouble| {
            let world = World::of(&base);
            world.trouble(step, trouble);
            let result = files(&world).write(file, &key, name, b"the new one, and longer");
            (world, result)
        };
        let (world, result) = run(usize::MAX, Trouble::Kill);
        result.unwrap();
        let steps = world.steps();
        assert_eq!(steps, 6);
        assert!(world.is_kept());
        for step in 0..steps {
            for trouble in [Trouble::Kill, Trouble::NoSpace] {
                let (world, result) = run(step, trouble);
                assert!(result.is_err());
                let mut endings = world.endings();
                if trouble == Trouble::NoSpace {
                    // This process goes on: the unfinished file is gone already.
                    assert!(!world.snapshot()[0].contains_key("a.kseal.new"));
                    endings.insert(world.snapshot());
                }
                for ending in endings {
                    goes_on(&ending, &key, first);
                }
            }
        }
    }
}

fn goes_on(ending: &Snapshot, key: &SealingKey, first: Option<&[u8]>) {
    let world = World::of(ending);
    let mut files = files(&world);
    let (file, name) = (file("a"), name("a"));
    let content = answer(files.read(file, key, name)).unwrap();
    let new = &b"the new one, and longer"[..];
    assert!(content.as_deref() == first || content.as_deref() == Some(new));
    let listed: Vec<_> = content.iter().map(|_| "a".to_owned()).collect();
    assert_eq!(files.list().unwrap(), listed);

    files.write(file, key, name, b"the next").unwrap();
    assert_eq!(world.snapshot()[0].len(), 1);
    assert_eq!(
        answer(files.read(file, key, name)),
        Ok(Some(b"the next".to_vec()))
    );
}

#[test]
fn a_list_names_sealed_files_alone() {
    let world = World::default();
    let (mut files, key) = (files(&world), key());
    for one in ["b", "a", "with.dots"] {
        files.write(file(one), &key, name(one), b"").unwrap();
    }
    world.put(0, "plain.json", b"{}");
    world.put(0, "c.kseal.new", b"unfinished");
    assert_eq!(files.list().unwrap(), ["a", "b", "with.dots"]);
}

#[test]
fn names_have_their_bounds() {
    for good in ["a", "wire/devices.json", "żółć", &"x".repeat(4_096)] {
        assert!(Name::new(good).is_ok());
    }
    for bad in ["", "a\0b", &"x".repeat(4_097), &"ż".repeat(2_049)] {
        assert!(Name::new(bad).is_err());
    }
    let longest = "x".repeat(255 - ".kseal.new".len());
    for good in ["a", "with.dots", longest.as_str()] {
        assert!(FileName::new(good).is_ok());
    }
    let longer = format!("{longest}x");
    for bad in [
        "", ".", "..", ".hidden", "a/b", "/a", "a\\b", "a\0", &longer,
    ] {
        assert!(FileName::new(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_content_at_its_bound_comes_back() {
    let key = key();
    let most = vec![1; 64 * 1024 * 1024];
    assert_eq!(most.len(), MOST_CONTENT);
    let sealed = key.seal(name("a"), &most, &mut Dice(1)).unwrap();
    assert_eq!(sealed.len(), most.len() + 89);
    assert!(key.open(name("a"), &sealed).is_ok_and(|open| *open == most));
}

/// Refused before anything is encrypted, decrypted or written.
#[test]
fn a_content_one_byte_above_its_bound_is_refused() {
    let world = World::default();
    let (mut files, key) = (files(&world), key());
    let above = vec![1; MOST_CONTENT + 1];
    let refusal = refused(files.write(file("a"), &key, name("a"), &above));
    assert!(matches!(refusal, SealError::Bounds(_)));
    assert_eq!(world.snapshot(), Snapshot::default());

    // A whole file whose length field and content are one byte above.
    let mut sealed = key.seal(name("a"), b"", &mut Dice(1)).unwrap();
    sealed[69..73].copy_from_slice(&u32::try_from(above.len()).unwrap().to_be_bytes());
    sealed.splice(73..73, above);
    world.put(0, "a.kseal", &sealed);
    assert_eq!(
        answer(files.read(file("a"), &key, name("a"))),
        Err(Closed::Malformed)
    );
}

/// The length field says the most there may be, and four bytes are there.
#[test]
fn a_length_without_its_bytes_is_refused() {
    let key = key();
    let mut sealed = key.seal(name("a"), b"four", &mut Dice(1)).unwrap();
    for length in [MOST_CONTENT, MOST_CONTENT + 1, 5, 3] {
        sealed[69..73].copy_from_slice(&u32::try_from(length).unwrap().to_be_bytes());
        assert!(matches!(
            key.open(name("a"), &sealed),
            Err(Closed::Malformed)
        ));
    }
}

#[cfg(unix)]
mod on_a_real_folder {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::{Dir, Protection};

    #[test]
    fn an_installation_and_its_files_live_there() {
        let place = tempfile::tempdir().unwrap();
        let (inside, outside) = (place.path().join("in"), place.path().join("out"));
        fs::create_dir(&inside).unwrap();
        fs::create_dir(&outside).unwrap();
        let open = || {
            let (inside, outside) = (Dir::open(&inside), Dir::open(&outside));
            Protection::new(Platform::Linux, inside.unwrap(), outside.unwrap())
        };
        open().create(&entry(4), &recovery(5), false).unwrap();
        let mut vault = super::super::by_entry(&mut open(), 4).unwrap().vault;
        let limits = crate::Limits {
            idle_s: 60,
            hard_s: 3_600,
        };
        open().set_limits(&mut vault, limits, None).unwrap();
        let opened = super::super::by_recovery(&mut open(), 5).unwrap().vault;
        assert_eq!(opened.policy().limits(), limits);

        let mut files = SealedFiles::new(Dir::open(&inside).unwrap());
        let key = opened.sealing_key(Purpose::Draft).unwrap();
        files.write(file("a"), &key, name("a"), b"typed").unwrap();
        files.write(file("a"), &key, name("a"), b"more").unwrap();
        assert_eq!(files.list().unwrap(), ["a"]);
        assert_eq!(
            answer(files.read(file("a"), &key, name("a"))),
            Ok(Some(b"more".to_vec()))
        );
        let mut names: Vec<_> = fs::read_dir(&inside)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        names.sort_by_key(fs::DirEntry::file_name);
        assert_eq!(
            names
                .iter()
                .map(fs::DirEntry::file_name)
                .collect::<Vec<_>>(),
            ["a.kseal", "envelope", "envelope.previous"]
        );
        for entry in names {
            let mode = entry.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(files.remove(file("a"), &key, name("a")).unwrap());
        assert!(!inside.join("a.kseal").exists());
    }

    #[test]
    fn what_is_no_regular_file_is_closed_and_stays() {
        let place = tempfile::tempdir().unwrap();
        let target = place.path().join("target");
        fs::write(&target, b"somebody's").unwrap();
        symlink(&target, place.path().join("link.kseal")).unwrap();
        symlink("nowhere", place.path().join("broken.kseal")).unwrap();
        fs::create_dir(place.path().join("folder.kseal")).unwrap();
        let pipe = place.path().join("pipe.kseal");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());

        let mut files = SealedFiles::new(Dir::open(place.path()).unwrap());
        let key = key();
        for one in ["link", "broken", "folder", "pipe"] {
            assert!(matches!(
                files.read(file(one), &key, name(one)),
                Reading::Closed(Closed::Unreadable(_))
            ));
            assert!(files.write(file(one), &key, name(one), b"x").is_err());
            assert!(files.remove(file(one), &key, name(one)).is_err());
        }
        assert_eq!(fs::read(&target).unwrap(), b"somebody's");
        assert_eq!(files.list().unwrap(), ["broken", "folder", "link", "pipe"]);
    }

    /// A folder that was taken away under the handle: "gone" says nothing of
    /// what was in it. How a removed folder shows itself was tried on Linux
    /// alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_that_is_gone_has_no_absent_files() {
        let place = tempfile::tempdir().unwrap();
        let inside = place.path().join("in");
        fs::create_dir(&inside).unwrap();
        let files = SealedFiles::new(Dir::open(&inside).unwrap());
        assert!(matches!(
            files.read(file("a"), &key(), name("a")),
            Reading::Absent
        ));
        fs::remove_dir(&inside).unwrap();
        assert!(matches!(
            files.read(file("a"), &key(), name("a")),
            Reading::Closed(Closed::Unreadable(io::ErrorKind::NotFound))
        ));
        assert!(files.list().is_err());
        assert!(Dir::open(&inside).is_err());
    }
}
