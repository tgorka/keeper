//! Every key and every content here is made up.
#![allow(clippy::unwrap_used)]

use std::ffi::OsString;
use std::fs::{self, File};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Barrier;
use std::time::Instant;

use keeper_ports::sealed::{files, install_plain, Of, Store};
use keeper_vault::{EntryKey, Platform, Protection, RecoveryKey};

use super::*;

const DOMAIN: Of<'static> = Of::Domain {
    server: "hq.test-00",
    database: "home",
    actor: "ana",
};
const PLAIN: &str = "files-queue.json";
const SEALED: &str = "files-queue.json.kseal";
const LONG: Duration = Duration::from_secs(60);

fn queue(folder: &Path) -> Place<'_> {
    Store::FilesQueue.at(folder, PLAIN, DOMAIN).unwrap()
}

fn answer(reading: Reading) -> Result<Option<Vec<u8>>, Closed> {
    match reading {
        Reading::Absent => Ok(None),
        Reading::Open(content) => Ok(Some(content.to_vec())),
        Reading::Closed(closed) => Err(closed),
    }
}

/// Everything in the folder: names and bytes.
fn disk(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect();
    all.sort();
    all
}

fn names(folder: &Path) -> Vec<String> {
    disk(folder).into_iter().map(|(name, _)| name).collect()
}

/// The vault of a new installation with throwaway keys.
fn vault() -> Vault {
    let [envelopes, latches] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let folder = |dir: &tempfile::TempDir| Dir::open(dir.path()).unwrap();
    let folders = keeper_vault::Folders {
        envelopes: folder(&envelopes),
        latches: folder(&latches),
    };
    let mut protection = Protection::new(Platform::Linux, folders);
    let entry = EntryKey::generate().unwrap();
    let recovery = RecoveryKey::generate().unwrap();
    match protection.create(&entry, &recovery, false) {
        Ok(unlocked) => unlocked.vault,
        Err(error) => panic!("{error}"),
    }
}

fn open_port() -> SealedPort {
    let port = SealedPort::locked();
    port.unlock(&vault()).unwrap();
    port
}

#[test]
fn a_sealed_file_has_the_ending_and_the_plain_name_stays_absent() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("made/on/the/way");
    let place = queue(&folder);
    let port = open_port();
    assert_eq!(answer(port.read(&place)), Ok(None));
    assert_eq!(port.list(&folder), Ok(Vec::new()));
    assert_eq!(port.remove(&place), Ok(false));
    assert!(!dir.path().join("made").exists(), "only a write makes it");

    for content in [&b"what a person wrote"[..], b"", b"what a person wrote"] {
        assert_eq!(port.write(&place, content), Ok(Kept::Within));
        assert_eq!(answer(port.read(&place)), Ok(Some(content.to_vec())));
        let on_disk = disk(&folder);
        assert_eq!(names(&folder), [SEALED]);
        assert!(!on_disk[0].1.windows(6).any(|part| part == b"person"));
    }
    assert_eq!(port.list(&folder).unwrap(), [PLAIN]);
    assert_eq!(port.remove(&place), Ok(true));
    assert_eq!(disk(&folder), []);
}

/// What the port refuses as a name and what the vault would are the same.
#[test]
fn the_vault_takes_every_name_the_port_gives() {
    let dir = tempfile::tempdir().unwrap();
    let port = open_port();
    let file = "f".repeat(245);
    let around = "files-queue/".len() + "/home/ana/".len() + file.len();
    let server = "s".repeat(4_096 - around);
    let of = Of::Domain {
        server: &server,
        database: "home",
        actor: "ana",
    };
    let place = Store::FilesQueue.at(dir.path(), &file, of).unwrap();
    assert_eq!(place.logical().len(), 4_096);
    assert_eq!(port.write(&place, b"content"), Ok(Kept::Within));
    assert_eq!(answer(port.read(&place)), Ok(Some(b"content".to_vec())));
}

/// Whatever was changed about a file, it is closed, and neither a save nor a
/// removal after it touches it.
#[test]
fn a_file_that_does_not_open_is_closed_and_stays_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let port = open_port();
    let place = queue(folder);
    let _ = port.write(&place, b"content").unwrap();
    let whole = fs::read(folder.join(SEALED)).unwrap();

    let stays_closed = |place: &Place<'_>, why: Closed, case: &str| {
        let before = disk(folder);
        assert_eq!(answer(port.read(place)), Err(why), "{case}");
        let refused = Err(Refused::Closed(why));
        assert_eq!(port.write(place, b"new"), refused, "{case}");
        assert_eq!(port.remove(place), Err(Refused::Closed(why)), "{case}");
        assert_eq!(disk(folder), before, "{case}");
    };

    for bit in 0..whole.len() * 8 {
        let mut turned = whole.clone();
        turned[bit / 8] ^= 1 << (bit % 8);
        fs::write(folder.join(SEALED), &turned).unwrap();
        let why = match bit / 8 {
            // The root's count, turned from 1 to 0, is none at all.
            44 if bit % 8 == 0 => Closed::Damaged,
            4 => Closed::OtherVersion,
            5..=44 => Closed::OtherRoot,
            _ => Closed::Damaged,
        };
        stays_closed(&place, why, &format!("bit {bit}"));
    }
    for length in 0..whole.len() {
        fs::write(folder.join(SEALED), &whole[..length]).unwrap();
        stays_closed(&place, Closed::Damaged, &format!("cut to {length}"));
    }
    fs::write(folder.join(SEALED), &whole).unwrap();
    assert_eq!(answer(port.read(&place)), Ok(Some(b"content".to_vec())));

    // The same bytes under another name, for another store of the same and of
    // another purpose, and for somebody else.
    let other_name = Store::FilesQueue.at(folder, "other.json", DOMAIN).unwrap();
    fs::copy(folder.join(SEALED), folder.join("other.json.kseal")).unwrap();
    stays_closed(&other_name, Closed::Damaged, "another name");
    let other_store = Store::JobsQueue.at(folder, PLAIN, DOMAIN).unwrap();
    stays_closed(&other_store, Closed::Damaged, "another store");
    let other_purpose = Store::LiveDraft.at(folder, PLAIN, DOMAIN).unwrap();
    stays_closed(&other_purpose, Closed::Damaged, "another purpose");
    let other_actor = Of::Domain {
        server: "hq.test-00",
        database: "home",
        actor: "ben",
    };
    let other_actor = Store::FilesQueue.at(folder, PLAIN, other_actor).unwrap();
    stays_closed(&other_actor, Closed::Damaged, "another person");

    // And under the root of another installation.
    assert!(port.lock(LONG));
    port.unlock(&vault()).unwrap();
    stays_closed(&place, Closed::OtherRoot, "another root");
}

/// The key alone tells purposes apart, also where the names are the same.
#[test]
fn each_purpose_has_its_own_key() {
    let vault = vault();
    let keys = Keys::of(&vault).unwrap();
    let folder = Path::new("");
    let stores = [
        (Store::FilesQueue, DOMAIN, keeper_vault::Purpose::Queue),
        (Store::UploadPlan, DOMAIN, keeper_vault::Purpose::Plan),
        (Store::LiveDraft, DOMAIN, keeper_vault::Purpose::Draft),
        (Store::UnsavedText, Of::Device, keeper_vault::Purpose::Draft),
        (
            Store::SettingsWaiting,
            DOMAIN,
            keeper_vault::Purpose::Settings,
        ),
        (
            Store::AgentChoices,
            Of::Device,
            keeper_vault::Purpose::State,
        ),
        (Store::LastAuthor, Of::Device, keeper_vault::Purpose::State),
    ];
    let name = Name::new("one name").unwrap();
    for (store, of, purpose) in stores {
        let place = store.at(folder, "a.json", of).unwrap();
        let key = keys.for_place(&place).unwrap();
        assert!(key.purpose() == purpose, "{store:?}");
        let sealed = vault
            .sealing_key(purpose)
            .unwrap()
            .seal(name, b"content", &mut keeper_vault::SystemRandom)
            .unwrap();
        assert!(key.open(name, &sealed).is_ok(), "{store:?}");
    }
}

#[test]
fn a_reading_that_fails_is_closed() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let port = open_port();
    type Prepare = fn(&Path);
    let cases: [(&str, Prepare); 3] = [
        ("a folder", |folder| {
            fs::create_dir(folder.join(SEALED)).unwrap();
        }),
        ("a link to what is away", |folder| {
            symlink(folder.join("away"), folder.join(SEALED)).unwrap();
        }),
        ("a plain link to what is away", |folder| {
            symlink(folder.join("away"), folder.join(PLAIN)).unwrap();
        }),
    ];
    for (at, (what, prepare)) in cases.into_iter().enumerate() {
        let folder = dir.path().join(at.to_string());
        fs::create_dir(&folder).unwrap();
        prepare(&folder);
        let place = queue(&folder);
        let is_closed = |refused| matches!(refused, Err(Refused::Closed(Closed::Unreadable(_))));
        assert!(
            matches!(answer(port.read(&place)), Err(Closed::Unreadable(_))),
            "{what}"
        );
        assert!(
            is_closed(port.write(&place, b"new").map(|_| false)),
            "{what}"
        );
        assert!(is_closed(port.remove(&place)), "{what}");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "{what}");
    }
    // The folder is a file.
    let file = tempfile::NamedTempFile::new().unwrap();
    assert!(answer(port.read(&queue(file.path()))).is_err());
    assert!(port.list(file.path()).is_err());
    assert!(port.write(&queue(file.path()), b"new").is_err());
}

#[test]
fn a_plain_file_beside_or_instead_of_a_sealed_one_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let place = queue(folder);
    let port = open_port();
    fs::write(folder.join(PLAIN), b"[]").unwrap();
    let is = |why: Closed| {
        let before = disk(folder);
        assert_eq!(answer(port.read(&place)), Err(why));
        assert_eq!(port.write(&place, b"new"), Err(Refused::Closed(why)));
        assert_eq!(port.remove(&place), Err(Refused::Closed(why)));
        assert_eq!(port.list(folder).unwrap(), [PLAIN]);
        assert_eq!(disk(folder), before);
    };
    is(Closed::StillPlain);

    fs::remove_file(folder.join(PLAIN)).unwrap();
    let _ = port.write(&place, b"sealed").unwrap();
    fs::write(folder.join(PLAIN), b"[]").unwrap();
    is(Closed::Both);
    // Also where the sealed one is damaged.
    fs::write(folder.join(SEALED), b"KSEA").unwrap();
    is(Closed::Both);
}

/// The two sides on one folder never take each other's file for nothing.
#[test]
fn a_device_that_is_protected_no_more_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let _ = open_port().write(&place, b"sealed").unwrap();
    install_plain();
    assert_eq!(answer(files().read(&place)), Err(Closed::StillSealed));
    assert!(files().write(&place, b"[]").is_err());
    assert_eq!(names(dir.path()), [SEALED]);
}

/// Never opened, and locked again: the same.
#[test]
fn while_locked_every_call_is_closed_and_nothing_is_looked_at() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("state");
    let side = Side::over(Watched::default());
    let is_locked = |side: &Side<Watched>| {
        let place = queue(&folder);
        assert_eq!(answer(side.read(&place)), Err(Closed::Locked));
        assert_eq!(
            side.write(&place, b"new"),
            Err(Refused::Closed(Closed::Locked))
        );
        assert_eq!(side.remove(&place), Err(Refused::Closed(Closed::Locked)));
        assert_eq!(side.list(&folder), Err(Closed::Locked));
    };
    is_locked(&side);
    assert!(!folder.exists(), "no folder appears");
    assert_eq!(side.folders.opened.load(Ordering::Relaxed), 0);

    // With a plain file there, which must not be read, and with a sealed one.
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(PLAIN), b"[]").unwrap();
    is_locked(&side);
    fs::remove_file(folder.join(PLAIN)).unwrap();
    side.unlock(&vault()).unwrap();
    let _ = side.write(&queue(&folder), b"content").unwrap();
    let opened = side.folders.opened.load(Ordering::Relaxed);
    let before = disk(&folder);
    assert!(side.lock(LONG));
    is_locked(&side);
    assert_eq!(disk(&folder), before);
    assert_eq!(side.folders.opened.load(Ordering::Relaxed), opened);
}

/// What goes wrong at one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trouble {
    /// The process ends: this step and all after it do not happen, but a write
    /// may have got half way.
    Kill,
    /// This step alone fails, and a write gets half way.
    NoSpace,
}

/// The steps that change the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    MakeFolder,
    Remove,
    Create,
    Write,
    Sync,
    Rename,
    SyncFile,
    SyncFolder,
}

/// The real disk, watched: it counts, can fail at one step, and can hold a
/// call at its rename until it is let go.
#[derive(Default)]
struct Watched {
    opened: AtomicUsize,
    log: Arc<Log>,
}

#[derive(Default)]
struct Log {
    taken: Mutex<Vec<Step>>,
    trouble: Option<(usize, Trouble)>,
    gate: Mutex<Option<(Sender<()>, Receiver<()>)>>,
    /// What the disk has of the folder that is watched for a power cut: its
    /// files as they were when it was last synced.
    has: Mutex<Vec<(String, Vec<u8>)>>,
}

impl Log {
    /// Whether this step goes wrong, and whether it is the first to.
    fn fails(&self, step: Step) -> Option<bool> {
        let mut taken = held(&self.taken);
        let now = taken.len();
        taken.push(step);
        match self.trouble? {
            (at, _) if at == now => Some(true),
            (at, Trouble::Kill) if at < now => Some(false),
            _ => None,
        }
    }

    fn take<T>(&self, step: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        match self.fails(step) {
            Some(_) => Err(ErrorKind::StorageFull.into()),
            None => act(),
        }
    }
}

struct WatchedDir(Dir, Arc<Log>);

impl Folders for Watched {
    type Folder = WatchedDir;

    fn open(&self, path: &Path) -> io::Result<Option<WatchedDir>> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let found = Dirs.open(path)?;
        Ok(found.map(|dir| WatchedDir(dir, Arc::clone(&self.log))))
    }

    fn make(&self, path: &Path) -> io::Result<WatchedDir> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let dir = self.log.take(Step::MakeFolder, || Dirs.make(path))?;
        Ok(WatchedDir(dir, Arc::clone(&self.log)))
    }
}

impl Folder for WatchedDir {
    type New = File;

    fn names(&self) -> io::Result<Vec<OsString>> {
        self.0.names()
    }

    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        self.0.read(name, most)
    }

    fn create(&self, name: &str) -> io::Result<File> {
        self.1.take(Step::Create, || self.0.create(name))
    }

    fn write(&self, new: &mut File, bytes: &[u8]) -> io::Result<()> {
        match self.1.fails(Step::Write) {
            None => return self.0.write(new, bytes),
            Some(true) => self.0.write(new, &bytes[..bytes.len() / 2])?,
            Some(false) => {}
        }
        Err(ErrorKind::StorageFull.into())
    }

    fn sync(&self, new: File) -> io::Result<()> {
        self.1.take(Step::Sync, || self.0.sync(new))
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        if let Some((reached, go_on)) = held(&self.1.gate).take() {
            reached.send(()).unwrap();
            go_on.recv().unwrap();
        }
        self.1.take(Step::Rename, || self.0.rename(from, to))
    }

    fn remove(&self, name: &str) -> io::Result<bool> {
        self.1.take(Step::Remove, || self.0.remove(name))
    }

    fn sync_file(&self, name: &str) -> io::Result<bool> {
        self.1.take(Step::SyncFile, || self.0.sync_file(name))
    }

    fn sync_folder(&self) -> io::Result<()> {
        self.1.take(Step::SyncFolder, || self.0.sync_folder())?;
        *held(&self.1.has) = self
            .0
            .names()?
            .into_iter()
            .map(|name| name.into_string().unwrap())
            .map(|name| {
                let bytes = self.0.read(&name, usize::MAX).unwrap().unwrap();
                (name, bytes)
            })
            .collect();
        Ok(())
    }
}

#[test]
fn a_write_ended_anywhere_leaves_the_old_content_or_the_new() {
    let order = [
        Step::Remove,
        Step::Create,
        Step::Write,
        Step::Sync,
        Step::Rename,
        Step::SyncFolder,
    ];
    let vault = vault();
    let port = SealedPort::locked();
    port.unlock(&vault).unwrap();
    for old in [None, Some(&b"the old content"[..])] {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            for at in 0..=order.len() {
                let case = format!("{trouble:?} at {at}");
                let dir = tempfile::tempdir().unwrap();
                let place = queue(dir.path());
                if let Some(old) = old {
                    let _ = port.write(&place, old).unwrap();
                }
                let side = Side::over(Watched {
                    log: Arc::new(Log {
                        trouble: Some((at, trouble)),
                        ..Log::default()
                    }),
                    ..Watched::default()
                });
                side.unlock(&vault).unwrap();
                let result = side.write(&place, b"what is new");
                let is_done = at == order.len();
                match is_done {
                    true => assert_eq!(result, Ok(Kept::Within)),
                    false => assert_eq!(
                        result,
                        Err(Refused::Failed(ErrorKind::StorageFull)),
                        "{case}"
                    ),
                }
                let taken = held(&side.folders.log.taken);
                assert!(taken.starts_with(&order[..at]), "{case}: {taken:?}");

                // As a new process finds it.
                let expected = match at {
                    0..=4 => old,
                    _ => Some(&b"what is new"[..]),
                };
                let found = answer(port.read(&place)).unwrap();
                assert_eq!(found.as_deref(), expected, "{case}");
                let listed = port.list(dir.path()).unwrap();
                assert_eq!(listed.len(), usize::from(found.is_some()), "{case}");
                if trouble == Trouble::NoSpace {
                    assert_eq!(names(dir.path()).len(), listed.len(), "{case}");
                }

                // And it goes on, with nothing left over.
                let _ = port.write(&place, b"next").unwrap();
                assert_eq!(names(dir.path()), [SEALED], "{case}");
                assert_eq!(answer(port.read(&place)), Ok(Some(b"next".to_vec())));
            }
        }
    }
}

/// A port over a watched disk, open, whose next rename waits at the gate.
struct Gated {
    side: Side<Watched>,
    keys: std::sync::Weak<Keys>,
    has_reached: Receiver<()>,
    go_on: Option<Sender<()>>,
}

impl Gated {
    fn new() -> Self {
        let side = Side::over(Watched::default());
        side.unlock(&vault()).unwrap();
        let keys = match &held(&side.state).stage {
            Stage::Open(keys) => Arc::downgrade(keys),
            _ => panic!("it is open"),
        };
        let (reached, has_reached) = channel();
        let (go_on, may_go_on) = channel();
        *held(&side.folders.log.gate) = Some((reached, may_go_on));
        Self {
            side,
            keys,
            has_reached,
            go_on: Some(go_on),
        }
    }
}

/// Waits until `is` holds; what it waits for is on its way.
fn until(is: impl Fn() -> bool) {
    let began = Instant::now();
    while !is() {
        assert!(began.elapsed() < LONG, "it never came");
        std::thread::yield_now();
    }
}

#[test]
fn a_locking_waits_for_a_call_under_way_and_no_longer_than_it_may() {
    let dir = tempfile::tempdir().unwrap();
    let Gated {
        side,
        keys,
        has_reached,
        mut go_on,
    } = Gated::new();
    std::thread::scope(|scope| {
        // Ours here, so that a failure below lets the held call go.
        let go_on = go_on.take().unwrap();
        let first = scope.spawn(|| side.write(&queue(dir.path()), b"first"));
        has_reached.recv_timeout(LONG).unwrap();
        // It waits for the first to end, and must hold no key while it does.
        let second = scope.spawn(|| side.write(&queue(dir.path()), b"second"));
        until(|| side.came.load(Ordering::SeqCst) == 2);

        let within = Duration::from_millis(50);
        let began = Instant::now();
        assert!(!side.lock(within), "one is under way");
        let took = began.elapsed();
        assert!(took >= within, "{took:?}");
        assert!(took < within * 100, "{took:?}");
        assert!(keys.upgrade().is_some());
        let place = queue(dir.path());
        assert_eq!(answer(side.read(&place)), Err(Closed::Locked));
        assert_eq!(side.list(dir.path()), Err(Closed::Locked));
        // It is on its way to be locked, and takes no other keys before.
        assert_eq!(side.unlock(&vault()), Err(NotUnlocked::Draining));
        assert!(!side.lock(Duration::ZERO));

        go_on.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Ok(Kept::Within));
        assert_eq!(second.join().unwrap(), Err(Refused::Closed(Closed::Locked)));
    });
    assert!(
        keys.upgrade().is_none(),
        "the last call took the keys along"
    );
    assert!(side.lock(Duration::ZERO));
    assert_eq!(names(dir.path()), [SEALED]);
    // Locked, it may be opened, once.
    side.unlock(&vault()).unwrap();
    assert_eq!(side.unlock(&vault()), Err(NotUnlocked::Open));
}

#[test]
fn a_locking_returns_when_the_last_call_ends() {
    let dir = tempfile::tempdir().unwrap();
    let Gated {
        side,
        keys,
        has_reached,
        mut go_on,
    } = Gated::new();
    std::thread::scope(|scope| {
        let go_on = go_on.take().unwrap();
        let write = scope.spawn(|| side.write(&queue(dir.path()), b"first"));
        has_reached.recv_timeout(LONG).unwrap();
        let locking = scope.spawn(|| {
            let began = Instant::now();
            let ended = side.lock(LONG);
            assert!(
                began.elapsed() < LONG / 2,
                "it is told, and does not wait on"
            );
            (ended, keys.upgrade().is_none())
        });
        until(|| held(&side.state).locking == 1);
        assert!(!locking.is_finished(), "a call is under way");
        go_on.send(()).unwrap();
        assert_eq!(locking.join().unwrap(), (true, true));
        assert!(write.join().unwrap().is_ok());
    });
}

/// The last call ended, and whoever locked was not told yet: an unlocking in
/// between would let it say "locked" of a port that is open.
#[test]
fn nobody_unlocks_before_the_one_who_locked_was_answered() {
    let side = Side::over(Watched::default());
    let vault = vault();
    side.unlock(&vault).unwrap();
    // As it stands in that moment.
    held(&side.state).locking = 1;
    held(&side.state).stage = Stage::Locked;
    assert_eq!(side.unlock(&vault), Err(NotUnlocked::Draining));
    held(&side.state).locking = 0;
    side.unlock(&vault).unwrap();
}

/// A write that waits for its turn belongs to the opening it came in. Locked
/// and unlocked meanwhile, perhaps by somebody else, it writes nothing.
#[test]
fn a_change_that_waited_over_a_locking_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let side = Side::over(Watched::default());
    side.unlock(&vault()).unwrap();
    std::thread::scope(|scope| {
        let turn = held(&side.changing);
        let write = scope.spawn(|| side.write(&queue(dir.path()), b"old words"));
        let remove = scope.spawn(|| side.remove(&queue(dir.path())));
        until(|| side.came.load(Ordering::SeqCst) == 2);
        assert!(side.lock(LONG));
        side.unlock(&vault()).unwrap();
        drop(turn);
        let locked = Refused::Closed(Closed::Locked);
        assert_eq!(write.join().unwrap(), Err(locked));
        assert_eq!(remove.join().unwrap(), Err(locked));
    });
    assert_eq!(names(dir.path()), [""; 0]);
    let _ = side.write(&queue(dir.path()), b"new words").unwrap();
}

#[test]
fn two_writers_and_a_reader_never_meet_half_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let port = open_port();
    let place = queue(dir.path());
    let contents = [vec![b'a'; 60_000], vec![b'b'; 40_000]];
    let _ = port.write(&place, &contents[0]).unwrap();
    let (start, done) = (Barrier::new(3), AtomicBool::new(false));
    let writer = |content| {
        start.wait();
        let mut written = 0;
        // No fewer than ten, and on until the reader has seen enough.
        while written < 10 || !done.load(Ordering::Relaxed) {
            if port.write(&place, content) != Ok(Kept::Within) {
                return false;
            }
            written += 1;
        }
        true
    };
    std::thread::scope(|scope| {
        let writers = [
            scope.spawn(|| writer(&contents[0])),
            scope.spawn(|| writer(&contents[1])),
        ];
        start.wait();
        let mut seen = [0; 2];
        let mut strange = None;
        while seen.iter().any(|seen| *seen < 5) && strange.is_none() {
            let found = answer(port.read(&place));
            let at = contents
                .iter()
                .position(|content| matches!(&found, Ok(Some(found)) if found == content));
            match at {
                Some(at) => seen[at] += 1,
                None => strange = Some(found.map(|found| found.map(|bytes| bytes.len()))),
            }
            if writers.iter().any(|writer| writer.is_finished()) {
                break;
            }
        }
        done.store(true, Ordering::Relaxed);
        assert_eq!(strange, None);
        assert_eq!(writers.map(|writer| writer.join().unwrap()), [true; 2]);
        assert!(seen.iter().all(|seen| *seen >= 5), "{seen:?}");
    });
    assert_eq!(names(dir.path()), [SEALED]);
}

/// Killed between the rename and the sync of the folder; the next process reads
/// what is there and does something durable because of it; the power goes. What
/// it built on is still there.
#[test]
fn what_was_read_after_a_kill_outlives_a_power_cut() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let vault = vault();
    // A process on the watched disk, which ends at step `at`.
    let process = |at: usize| {
        let side = Side::over(Watched {
            log: Arc::new(Log {
                trouble: Some((at, Trouble::Kill)),
                has: Mutex::new(disk(dir.path())),
                ..Log::default()
            }),
            ..Watched::default()
        });
        side.unlock(&vault).unwrap();
        side
    };
    let power_goes = |has: &[(String, Vec<u8>)]| {
        for name in names(dir.path()) {
            fs::remove_file(dir.path().join(name)).unwrap();
        }
        for (name, bytes) in has {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
    };
    let _ = process(usize::MAX).write(&place, b"old").unwrap();

    // The sync of the folder is the sixth step of a write.
    let killed = process(5);
    assert!(killed.write(&place, b"new").is_err());
    let has = held(&killed.folders.log.has).clone();
    power_goes(&has);
    let old = Ok(Some(b"old".to_vec()));
    assert_eq!(
        answer(process(usize::MAX).read(&place)),
        old,
        "it may be gone"
    );

    let killed = process(5);
    assert!(killed.write(&place, b"new").is_err());
    let has = held(&killed.folders.log.has).clone();
    let next = process(usize::MAX);
    *held(&next.folders.log.has) = has;
    let read = answer(next.read(&place));
    assert_eq!(read, Ok(Some(b"new".to_vec())));
    // Elsewhere: this is on the disk, and says that the new one was seen.
    power_goes(&held(&next.folders.log.has));
    assert_eq!(answer(process(usize::MAX).read(&place)), read);

    // Once alone, for every file of the folder.
    assert_eq!(answer(next.read(&place)), read);
    let other = Store::JobsQueue
        .at(dir.path(), "jobs.json", DOMAIN)
        .unwrap();
    assert_eq!(answer(next.read(&other)), Ok(None));
    assert_eq!(next.list(dir.path()).unwrap(), [PLAIN]);
    assert_eq!(*held(&next.folders.log.taken), [Step::SyncFolder]);

    // A list alone promises as much.
    let lister = process(usize::MAX);
    assert_eq!(lister.list(dir.path()).unwrap(), [PLAIN]);
    assert_eq!(*held(&lister.folders.log.taken), [Step::SyncFolder]);

    // A sync that fails promises nothing.
    let failing = process(0);
    let refused = Closed::Unreadable(ErrorKind::StorageFull);
    assert_eq!(answer(failing.read(&place)), Err(refused));
}

/// The folder of the state is the folder itself, and one that cannot be
/// reached is not absent.
#[test]
fn a_folder_that_is_a_link_is_closed() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let port = open_port();
    let there = dir.path().join("there");
    let _ = port.write(&queue(&there), b"content").unwrap();
    symlink("there", dir.path().join("link")).unwrap();
    symlink("away", dir.path().join("dangling")).unwrap();
    let folders = [
        "link",
        "link/",
        "link/.",
        "dangling",
        "dangling/",
        "dangling/.",
        "dangling/state",
    ];
    for folder in folders {
        let folder = dir.path().join(folder);
        assert!(
            matches!(
                answer(port.read(&queue(&folder))),
                Err(Closed::Unreadable(_))
            ),
            "{folder:?}"
        );
        assert!(port.list(&folder).is_err());
        assert!(matches!(
            port.write(&queue(&folder), b"new"),
            Err(Refused::Closed(Closed::Unreadable(_)))
        ));
        assert!(port.remove(&queue(&folder)).is_err());
    }
    assert!(!dir.path().join("away").exists());
    assert_eq!(names(&there), [SEALED]);
    // The way to it may lead through one.
    symlink(".", dir.path().join("way")).unwrap();
    let way = dir.path().join("way/there");
    assert_eq!(
        answer(port.read(&queue(&way))),
        Ok(Some(b"content".to_vec()))
    );
}

#[test]
fn more_than_a_sealed_file_holds_is_refused_and_leaves_no_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("state");
    let port = open_port();
    let content = vec![0; MOST_CONTENT + 1];
    let result = port.write(&queue(&folder), &content);
    assert_eq!(result, Err(Refused::TooLarge));
    assert!(!folder.exists());
}

/// The port says `Kept::Beyond` of exactly what the vault would refuse.
#[test]
fn the_port_and_the_vault_have_one_limit() {
    assert_eq!(MOST_CONTENT, keeper_vault::MOST_CONTENT);
}

#[test]
fn unlock_keys_opens_from_derived_keys_and_refuses_bad_sets() {
    use keeper_vault::Purpose as Vp;

    let v1 = vault();
    let v2 = vault();
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());

    // Duplicate purpose is refused.
    let port = SealedPort::locked();
    let dup = [
        v1.sealing_key(Vp::Queue).unwrap(),
        v1.sealing_key(Vp::Queue).unwrap(),
        v1.sealing_key(Vp::Draft).unwrap(),
        v1.sealing_key(Vp::Settings).unwrap(),
        v1.sealing_key(Vp::State).unwrap(),
    ];
    assert_eq!(port.unlock_keys(dup), Err(NotUnlocked::Keys));

    // Unexpected purpose (`CutDrives`) is refused.
    let bad_purpose = [
        v1.sealing_key(Vp::Queue).unwrap(),
        v1.sealing_key(Vp::Plan).unwrap(),
        v1.sealing_key(Vp::Draft).unwrap(),
        v1.sealing_key(Vp::Settings).unwrap(),
        v1.sealing_key(Vp::CutDrives).unwrap(),
    ];
    assert_eq!(port.unlock_keys(bad_purpose), Err(NotUnlocked::Keys));

    // Mismatched header across two vaults is refused.
    let mixed = [
        v1.sealing_key(Vp::Queue).unwrap(),
        v1.sealing_key(Vp::Plan).unwrap(),
        v1.sealing_key(Vp::Draft).unwrap(),
        v1.sealing_key(Vp::Settings).unwrap(),
        v2.sealing_key(Vp::State).unwrap(),
    ];
    assert_eq!(port.unlock_keys(mixed), Err(NotUnlocked::Keys));

    // Complete 5-purpose set (even out of canonical order) unlocks cleanly and
    // round-trips identically to `unlock(&vault)`.
    let good = [
        v1.sealing_key(Vp::State).unwrap(),
        v1.sealing_key(Vp::Settings).unwrap(),
        v1.sealing_key(Vp::Draft).unwrap(),
        v1.sealing_key(Vp::Plan).unwrap(),
        v1.sealing_key(Vp::Queue).unwrap(),
    ];
    port.unlock_keys(good).unwrap();
    assert_eq!(port.write(&place, b"from-derived-keys"), Ok(Kept::Within));
    assert_eq!(
        answer(port.read(&place)),
        Ok(Some(b"from-derived-keys".to_vec()))
    );

    // Calling unlock_keys while already Open fails with `NotUnlocked::Open`.
    let again = [
        v1.sealing_key(Vp::Queue).unwrap(),
        v1.sealing_key(Vp::Plan).unwrap(),
        v1.sealing_key(Vp::Draft).unwrap(),
        v1.sealing_key(Vp::Settings).unwrap(),
        v1.sealing_key(Vp::State).unwrap(),
    ];
    assert_eq!(port.unlock_keys(again), Err(NotUnlocked::Open));

    // A port unlocked with `&v1` reads what `unlock_keys` wrote.
    let peer = SealedPort::locked();
    peer.unlock(&v1).unwrap();
    assert_eq!(
        answer(peer.read(&place)),
        Ok(Some(b"from-derived-keys".to_vec()))
    );
}
