#![allow(clippy::unwrap_used)]

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const DOMAIN: Of<'static> = Of::Domain {
    server: "hq.test-00",
    database: "home",
    actor: "ana",
};

fn queue(folder: &Path) -> Place<'_> {
    Store::FilesQueue
        .at(folder, "files-queue.json", DOMAIN)
        .unwrap()
}

/// The three answers, in words that can be compared.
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
            (name, fs::read(entry.path()).unwrap_or_default())
        })
        .collect();
    all.sort();
    all
}

#[test]
fn a_plain_file_is_the_callers_bytes_under_the_plain_name_and_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("made/on/the/way");
    let place = queue(&folder);
    assert_eq!(answer(Plain.read(&place)), Ok(None));
    assert_eq!(Plain.list(&folder), Ok(Vec::new()));
    assert_eq!(Plain.remove(&place), Ok(false));
    assert!(!dir.path().join("made").exists(), "only a write makes it");

    for content in [&b"[]"[..], b"", b"\0\xff not a text", b"[1]\n"] {
        assert_eq!(Plain.write(&place, content), Ok(Kept::Within));
        let expected = ("files-queue.json".to_owned(), content.to_vec());
        assert_eq!(disk(&folder), [expected]);
        assert_eq!(answer(Plain.read(&place)), Ok(Some(content.to_vec())));
    }
    assert_eq!(Plain.list(&folder).unwrap(), ["files-queue.json"]);
    assert_eq!(Plain.remove(&place), Ok(true));
    assert_eq!(disk(&folder), []);
    assert_eq!(answer(Plain.read(&place)), Ok(None));
}

#[cfg(unix)]
#[test]
fn a_file_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let mode = |name: &str| {
        let found = fs::metadata(dir.path().join(name)).unwrap();
        found.permissions().mode() & 0o777
    };
    let set = |name: &str, mode| {
        fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(mode)).unwrap();
    };

    // A new one has what a file made without a word on modes has.
    fs::write(dir.path().join("today"), b"").unwrap();
    let place = queue(dir.path());
    let _ = Plain.write(&place, b"1").unwrap();
    assert_eq!(mode("files-queue.json"), mode("today"));
    for kept in [0o600, 0o640, 0o664] {
        set("files-queue.json", kept);
        let _ = Plain.write(&place, b"2").unwrap();
        assert_eq!(mode("files-queue.json"), kept);
    }

    // The waiting settings are their owner's alone today, new and replaced.
    let waiting = Store::SettingsWaiting
        .at(dir.path(), "models.json", DOMAIN)
        .unwrap();
    let _ = Plain.write(&waiting, b"1").unwrap();
    assert_eq!(mode("models.json"), 0o600);
    set("models.json", 0o644);
    let _ = Plain.write(&waiting, b"2").unwrap();
    assert_eq!(mode("models.json"), 0o600);
}

/// Whatever stands there and does not open is the third answer, is written
/// over by nothing and removed by nothing.
#[cfg(unix)]
#[test]
fn what_does_not_open_is_never_absent_and_never_written_over() {
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    type Prepare = fn(&Path);
    let unreadable = |kind| Closed::Unreadable(kind);
    let mut cases: Vec<(&str, Prepare, Closed)> = vec![
        (
            "a folder",
            |folder| fs::create_dir(folder.join("files-queue.json")).unwrap(),
            unreadable(ErrorKind::InvalidData),
        ),
        (
            "a link to what is away",
            |folder| symlink(folder.join("away"), folder.join("files-queue.json")).unwrap(),
            unreadable(ErrorKind::NotFound),
        ),
        (
            "sealed alone",
            |folder| fs::write(folder.join("files-queue.json.kseal"), b"KSEA").unwrap(),
            Closed::StillSealed,
        ),
        (
            "sealed and plain",
            |folder| {
                fs::write(folder.join("files-queue.json.kseal"), b"KSEA").unwrap();
                fs::write(folder.join("files-queue.json"), b"[]").unwrap();
            },
            Closed::Both,
        ),
    ];
    let probe = tempfile::NamedTempFile::new().unwrap();
    fs::set_permissions(probe.path(), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(probe.path()).is_err() {
        // Not as root, whom no mode keeps out.
        cases.push((
            "no leave to read",
            |folder| {
                let file = folder.join("files-queue.json");
                fs::write(&file, b"[]").unwrap();
                fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
            },
            unreadable(ErrorKind::PermissionDenied),
        ));
    }
    for (what, prepare, closed) in cases {
        let dir = tempfile::tempdir().unwrap();
        prepare(dir.path());
        let before = disk(dir.path());
        let place = queue(dir.path());
        assert_eq!(answer(Plain.read(&place)), Err(closed), "{what}");
        assert_eq!(
            Plain.write(&place, b"new"),
            Err(Refused::Closed(closed)),
            "{what}"
        );
        assert_eq!(Plain.remove(&place), Err(Refused::Closed(closed)), "{what}");
        assert_eq!(disk(dir.path()), before, "{what}");
        assert_eq!(Plain.list(dir.path()).unwrap(), ["files-queue.json"]);
    }

    // The folder is a file: that is not "no such file" either.
    let file = tempfile::NamedTempFile::new().unwrap();
    let closed = unreadable(ErrorKind::NotADirectory);
    assert_eq!(answer(Plain.read(&queue(file.path()))), Err(closed));
    assert_eq!(Plain.list(file.path()), Err(closed));
    assert!(Plain.write(&queue(file.path()), b"new").is_err());
}

#[test]
fn a_reason_names_no_path_and_no_content() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("SECRETFOLDER");
    fs::create_dir_all(folder.join("files-queue.json")).unwrap();
    let refused = Plain
        .write(&queue(&folder), b"SECRETCONTENT")
        .err()
        .unwrap();
    for said in [format!("{refused}"), format!("{refused:?}")] {
        assert!(!said.contains("SECRET"), "{said}");
        assert!(!said.contains("files-queue"), "{said}");
    }
}

/// What a keeper of before the port left half written, by the name it had.
#[test]
fn an_old_unfinished_file_is_not_read_not_listed_and_goes_with_the_next_write() {
    let stores = [
        (
            Store::FilesQueue,
            "files-queue.json",
            "files-queue.json.tmp",
        ),
        (Store::JobsQueue, "jobs.json", "jobs.json.tmp"),
        (Store::UploadPlan, "ab.cd.plan.json", "ab.cd.plan.json.tmp"),
        (
            Store::UploadHandoff,
            "q.json.ab.handoff",
            "q.json.ab.json.tmp",
        ),
        (Store::LiveDraft, "ab.json", "ab.tmp"),
        (
            Store::RecordingsKnown,
            "ana.recordings.json",
            "ana.recordings.tmp",
        ),
        (
            Store::LastServer,
            "last-server.json",
            "last-server.json.new",
        ),
        (Store::Domains, "domains.json", "domains.json.new"),
        (
            Store::Authorization,
            "authorization.json",
            "authorization.json.new",
        ),
        (Store::DeviceRuns, "notes.json", "notes.part"),
    ];
    for (store, file, left) in stores {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(left), b"half of a new").unwrap();
        let of = [Of::Device, Of::Server("hq.test-00"), DOMAIN]
            .into_iter()
            .find(|of| store.belongs_to(*of))
            .unwrap();
        let place = store.at(dir.path(), file, of).unwrap();
        assert_eq!(answer(Plain.read(&place)), Ok(None), "{store:?}");
        assert_eq!(Plain.list(dir.path()), Ok(Vec::new()), "{store:?}");
        let _ = Plain.write(&place, b"whole").unwrap();
        assert_eq!(disk(dir.path()), [(file.to_owned(), b"whole".to_vec())]);
    }
}

#[test]
fn a_name_is_one_plain_segment() {
    let folder = Path::new("state");
    let longest = "a".repeat(245);
    for good in ["a", "a.json", "ą ż.json", "a..b", longest.as_str()] {
        assert!(Store::FilesQueue.at(folder, good, DOMAIN).is_ok(), "{good}");
    }
    let too_long = "a".repeat(246);
    let bad = [
        "", ".", "..", "../a", "a/b", "/a", "a\\b", "a\0", ".hidden", "a.kseal", "a.tmp", "a.new",
        "a.part", &too_long,
    ];
    for bad in bad {
        assert!(Store::FilesQueue.at(folder, bad, DOMAIN).is_err(), "{bad}");
    }
}

/// The logical name is made here alone, from the store, whom it belongs to and
/// the file; never from the folder.
#[test]
fn a_place_has_one_logical_name() {
    let logical = |store: Store, folder: &str, file: &str, of: Of<'_>| {
        store
            .at(Path::new(folder), file, of)
            .map(|place| place.logical().to_owned())
    };
    for folder in ["here", "./here", "/moved/elsewhere"] {
        assert_eq!(
            logical(Store::FilesQueue, folder, "files-queue.json", DOMAIN).unwrap(),
            "files-queue/hq.test-00/home/ana/files-queue.json"
        );
    }
    assert_eq!(
        logical(Store::Domains, "", "domains.json", Of::Server("hq.test-00")).unwrap(),
        "domains/hq.test-00/domains.json"
    );
    assert_eq!(
        logical(Store::AgentChoices, "", "choices.json", Of::Device).unwrap(),
        "agent-choices/choices.json"
    );
    // Not whom the store belongs to.
    assert!(logical(Store::FilesQueue, "", "a", Of::Device).is_err());
    assert!(logical(Store::FilesQueue, "", "a", Of::Server("s")).is_err());
    assert!(logical(Store::AgentChoices, "", "a", DOMAIN).is_err());
    assert!(logical(Store::Domains, "", "a", Of::Device).is_err());
    // A part with a separator could make two places one.
    for part in ["", "a/b", "a\0b"] {
        let of = Of::Domain {
            server: "s",
            database: part,
            actor: "ana",
        };
        assert!(logical(Store::FilesQueue, "", "a", of).is_err());
    }
    let long = "a".repeat(4_096);
    assert!(logical(Store::Domains, "", "a", Of::Server(&long)).is_err());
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

struct Faulty {
    at: usize,
    trouble: Trouble,
    dead: Cell<bool>,
    taken: RefCell<Vec<Step>>,
}

impl Faulty {
    fn at(at: usize, trouble: Trouble) -> Self {
        Self {
            at,
            trouble,
            dead: Cell::new(false),
            taken: RefCell::default(),
        }
    }

    fn fails(&self, step: Step) -> bool {
        if self.dead.get() {
            return true;
        }
        self.taken.borrow_mut().push(step);
        let now = self.taken.borrow().len() - 1 == self.at;
        self.dead.set(now && self.trouble == Trouble::Kill);
        now
    }
}

impl Steps for Faulty {
    fn take<T>(&self, step: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        match self.fails(step) {
            true => Err(ErrorKind::StorageFull.into()),
            false => act(),
        }
    }

    fn write(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        let was_dead = self.dead.get();
        if !self.fails(Step::Write) {
            return file.write_all(bytes);
        }
        if !was_dead {
            file.write_all(&bytes[..bytes.len() / 2])?;
        }
        Err(ErrorKind::StorageFull.into())
    }
}

#[test]
fn a_write_reaches_the_disk_in_one_order() {
    let dir = tempfile::tempdir().unwrap();
    let steps = Faulty::at(usize::MAX, Trouble::Kill);
    let _ = write(&steps, &queue(dir.path()), b"new").unwrap();
    // The bytes before the name, or a power cut leaves an empty file under it.
    assert_eq!(
        steps.taken.take(),
        [
            Step::MakeFolder,
            Step::Clear,
            Step::Create,
            Step::Write,
            Step::Sync,
            Step::Rename,
            Step::SyncFolder,
        ]
    );
    assert!(remove(&steps, &queue(dir.path())).unwrap());
    assert_eq!(steps.taken.take(), [Step::Remove, Step::SyncFolder]);
}

#[test]
fn a_write_ended_anywhere_leaves_the_old_content_or_the_new() {
    let mut seen = (0, 0);
    for old in [None, Some(&b"the old content"[..])] {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            // Seven steps; before the eighth is after the last one.
            for at in 0..=7 {
                let dir = tempfile::tempdir().unwrap();
                let place = queue(dir.path());
                if let Some(old) = old {
                    let _ = Plain.write(&place, old).unwrap();
                }
                let steps = Faulty::at(at, trouble);
                let result = write(&steps, &place, b"what is new");
                let case = format!("{trouble:?} at {at}");
                match at {
                    7 => assert_eq!(result, Ok(Kept::Within)),
                    _ => assert_eq!(
                        result,
                        Err(Refused::Failed(ErrorKind::StorageFull)),
                        "{case}"
                    ),
                }

                // As a new process finds it.
                let found = answer(Plain.read(&place)).unwrap();
                match at {
                    0..=5 => {
                        assert_eq!(found.as_deref(), old, "{case}");
                        seen.0 += 1;
                    }
                    _ => {
                        assert_eq!(found.as_deref(), Some(&b"what is new"[..]), "{case}");
                        seen.1 += 1;
                    }
                }
                let names = Plain.list(dir.path()).unwrap();
                assert_eq!(names.len(), usize::from(found.is_some()), "{case}");
                if trouble == Trouble::NoSpace {
                    assert_eq!(disk(dir.path()).len(), names.len(), "{case}");
                }

                // And it goes on, with nothing left over.
                let _ = Plain.write(&place, b"next").unwrap();
                let next = ("files-queue.json".to_owned(), b"next".to_vec());
                assert_eq!(disk(dir.path()), [next], "{case}");
            }
        }
    }
    assert_eq!(seen, (24, 8));
}

#[test]
fn a_removal_ended_anywhere_leaves_the_file_or_none() {
    for trouble in [Trouble::Kill, Trouble::NoSpace] {
        for at in 0..2 {
            let dir = tempfile::tempdir().unwrap();
            let place = queue(dir.path());
            let _ = Plain.write(&place, b"content").unwrap();
            assert!(remove(&Faulty::at(at, trouble), &place).is_err());
            let expected = (at == 0).then(|| b"content".to_vec());
            assert_eq!(answer(Plain.read(&place)), Ok(expected));
        }
    }
}

#[test]
fn two_writers_and_a_reader_never_meet_half_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    // The other writer spells the folder another way.
    let spelled = dir.path().join(".");
    let other = queue(&spelled);
    let contents = [vec![b'a'; 300_000], vec![b'b'; 200_000]];
    let _ = Plain.write(&place, &contents[0]).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let found = answer(Plain.read(&place)).unwrap().unwrap();
                assert!(contents.contains(&found), "{} bytes", found.len());
            }
        });
        let writers = [(&place, &contents[0]), (&other, &contents[1])].map(|(place, content)| {
            scope.spawn(move || {
                for _ in 0..50 {
                    assert_eq!(Plain.write(place, content), Ok(Kept::Within));
                }
            })
        });
        let ended = writers.map(|writer| writer.join().is_ok());
        done.store(true, Ordering::Relaxed);
        assert_eq!(ended, [true; 2]);
        reader.join().unwrap();
    });
    assert_eq!(disk(dir.path()).len(), 1);
}

/// A plain device stops nobody, and does not keep silent about it.
#[test]
fn a_file_beyond_what_a_sealed_one_holds_is_kept_and_said() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let mut content = vec![b' '; MOST_CONTENT];
    assert_eq!(Plain.write(&place, &content), Ok(Kept::Within));
    content.push(b' ');
    assert_eq!(Plain.write(&place, &content), Ok(Kept::Beyond));
    let found = answer(Plain.read(&place)).unwrap().unwrap();
    assert!(found == content);
}

#[test]
fn before_the_installation_every_call_is_closed_and_touches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("files-queue.json"), b"[]").unwrap();
    let before = disk(dir.path());
    let place = queue(dir.path());
    let closed = Closed::NotInstalled;
    assert_eq!(answer(NotInstalled.read(&place)), Err(closed));
    assert_eq!(NotInstalled.write(&place, b"new"), Err(closed.into()));
    assert_eq!(NotInstalled.remove(&place), Err(closed.into()));
    assert_eq!(NotInstalled.list(dir.path()), Err(closed));
    assert_eq!(disk(dir.path()), before);
}

/// The buffer a side read into is the one the caller sees, and it goes, with
/// whatever its going does, when the content goes.
#[test]
fn content_is_the_sides_own_buffer() {
    struct Buffer(Vec<u8>, Arc<AtomicBool>);
    impl AsRef<[u8]> for Buffer {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    impl Drop for Buffer {
        fn drop(&mut self) {
            self.1.store(true, Ordering::Relaxed);
        }
    }
    let gone = Arc::new(AtomicBool::new(false));
    let bytes = b"content".to_vec();
    let at = bytes.as_ptr();
    let content = Content::new(Buffer(bytes, Arc::clone(&gone)));
    let moved = Reading::Open(content);
    let Reading::Open(content) = moved else {
        panic!("it is open");
    };
    assert_eq!(content.as_ptr(), at);
    assert!(!gone.load(Ordering::Relaxed));
    drop(content);
    assert!(gone.load(Ordering::Relaxed));
}
