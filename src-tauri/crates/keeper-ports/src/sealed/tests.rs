#![allow(clippy::unwrap_used)]
#![cfg(unix)]

use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Barrier;
use std::time::Duration;

use super::plain::{Plain, Step, Steps};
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
    assert_eq!(answer(Plain::new().read(&place)), Ok(None));
    assert_eq!(Plain::new().list(&folder), Ok(Vec::new()));
    assert_eq!(Plain::new().remove(&place), Ok(false));
    assert!(!dir.path().join("made").exists(), "only a write makes it");

    for content in [&b"[]"[..], b"", b"\0\xff not a text", b"[1]\n"] {
        assert_eq!(Plain::new().write(&place, content), Ok(Kept::Within));
        let expected = ("files-queue.json".to_owned(), content.to_vec());
        assert_eq!(disk(&folder), [expected]);
        assert_eq!(
            answer(Plain::new().read(&place)),
            Ok(Some(content.to_vec()))
        );
    }
    assert_eq!(Plain::new().list(&folder).unwrap(), ["files-queue.json"]);
    assert_eq!(Plain::new().remove(&place), Ok(true));
    assert_eq!(disk(&folder), []);
    assert_eq!(answer(Plain::new().read(&place)), Ok(None));
}

#[test]
fn a_file_keeps_its_mode() {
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
    let _ = Plain::new().write(&place, b"1").unwrap();
    assert_eq!(mode("files-queue.json"), mode("today"));
    for kept in [0o600, 0o640, 0o664] {
        set("files-queue.json", kept);
        let _ = Plain::new().write(&place, b"2").unwrap();
        assert_eq!(mode("files-queue.json"), kept);
    }

    // The waiting settings and unsaved texts are their owner's alone today, new and replaced.
    for (store, file, of) in [
        (Store::SettingsWaiting, "models.json", DOMAIN),
        (Store::UnsavedText, "owner-id.json", Of::Device),
        (Store::LastAuthor, "last-here", Of::Device),
    ] {
        let place = store.at(dir.path(), file, of).unwrap();
        let _ = Plain::new().write(&place, b"1").unwrap();
        assert_eq!(mode(file), 0o600, "{store:?}");
        set(file, 0o644);
        let _ = Plain::new().write(&place, b"2").unwrap();
        assert_eq!(mode(file), 0o600, "{store:?}");
    }
}

/// Whatever stands there and does not open is the third answer, is written
/// over by nothing and removed by nothing.
#[test]
fn what_does_not_open_is_never_absent_and_never_written_over() {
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
            unreadable(ErrorKind::InvalidData),
        ),
        (
            "a link to a whole file",
            |folder| {
                fs::write(folder.join("elsewhere"), b"[]").unwrap();
                symlink(folder.join("elsewhere"), folder.join("files-queue.json")).unwrap();
            },
            unreadable(ErrorKind::InvalidData),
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
        assert_eq!(answer(Plain::new().read(&place)), Err(closed), "{what}");
        assert_eq!(
            Plain::new().write(&place, b"new"),
            Err(Refused::Closed(closed)),
            "{what}"
        );
        assert_eq!(
            Plain::new().remove(&place),
            Err(Refused::Closed(closed)),
            "{what}"
        );
        assert_eq!(disk(dir.path()), before, "{what}");
        let listed = Plain::new().list(dir.path()).unwrap();
        assert!(listed.contains(&"files-queue.json".to_owned()), "{what}");
    }

    // The folder is a file: that is not "no such file" either.
    let file = tempfile::NamedTempFile::new().unwrap();
    let closed = unreadable(ErrorKind::NotADirectory);
    assert_eq!(answer(Plain::new().read(&queue(file.path()))), Err(closed));
    assert_eq!(Plain::new().list(file.path()), Err(closed));
    assert!(Plain::new().write(&queue(file.path()), b"new").is_err());
}

#[test]
fn a_reason_names_no_path_and_no_content() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("SECRETFOLDER");
    fs::create_dir_all(folder.join("files-queue.json")).unwrap();
    let refused = Plain::new()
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
        (Store::UnsavedText, "ab.json", "ab.tmp"),
        (Store::LastAuthor, "last-here", "last-here.tmp"),
        (
            Store::RecordingsKnown,
            "ana.recordings.json",
            "ana.recordings.tmp",
        ),
        (Store::DriveTicksSeen, "ticks.json", "ticks.json.new"),
        (
            Store::DriveSettings,
            "drive-settings.json",
            "drive-settings.json.new",
        ),
        (Store::DeviceRuns, "notes.json", "notes.part"),
    ];
    for (store, file, left) in stores {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(left), b"half of a new").unwrap();
        let of = [Of::Device, DOMAIN]
            .into_iter()
            .find(|of| store.belongs_to(*of))
            .unwrap();
        let place = store.at(dir.path(), file, of).unwrap();
        assert_eq!(answer(Plain::new().read(&place)), Ok(None), "{store:?}");
        assert_eq!(Plain::new().list(dir.path()), Ok(Vec::new()), "{store:?}");
        let _ = Plain::new().write(&place, b"whole").unwrap();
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

/// On a disk that tells no case apart a name that differs only in case is the
/// same file, so what the port calls its own files is nobody's name.
#[test]
fn the_ports_own_endings_are_refused_in_any_case() {
    // The long s and the Kelvin sign are an s and a k there.
    let endings = [
        ".KSEAL",
        ".kSeal",
        ".k\u{17f}eal",
        ".\u{212a}seal",
        ".TMP",
        ".Tmp",
        ".NEW",
        ".nEw",
        ".PART",
        ".Part",
    ];
    for ending in endings {
        assert!(!is_file_name(&format!("a.json{ending}")), "{ending}");
    }
    // Not every name that looks a little like one.
    for good in ["a.kseals", "a.tmpl", "kseal", "a.news", "a.part.json"] {
        assert!(is_file_name(good), "{good}");
    }
    for (store, ..) in STORES {
        for case in [str::to_uppercase, str::to_lowercase] {
            let own = [
                store.unfinished("a.json"),
                format!("a.json{SEALED_ENDING}"),
                format!("a.json{SEALED_ENDING}.new"),
            ];
            for own in own {
                assert!(!is_file_name(&case(&own)), "{store:?} {own}");
            }
        }
    }
    // A listing knows it by the plain name, however the ending is spelled.
    let entries = ["a.json.KSEAL", "b.json.TMP", "c.json"].map(OsString::from);
    assert_eq!(plain_names(entries), ["a.json", "c.json"]);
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
        logical(Store::AgentChoices, "", "choices.json", Of::Device).unwrap(),
        "agent-choices/choices.json"
    );
    // Not whom the store belongs to.
    assert!(logical(Store::FilesQueue, "", "a", Of::Device).is_err());
    assert!(logical(Store::AgentChoices, "", "a", DOMAIN).is_err());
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
    let of = Of::Domain {
        server: &long,
        database: "home",
        actor: "ana",
    };
    assert!(logical(Store::FilesQueue, "", "a", of).is_err());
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
    let side = Plain::over(Faulty::at(usize::MAX, Trouble::Kill));
    let _ = side.put(&queue(dir.path()), b"new").unwrap();
    // The bytes before the name, or a power cut leaves an empty file under it.
    let write = [
        Step::Clear,
        Step::Create,
        Step::Write,
        Step::Sync,
        Step::Rename,
        Step::SyncFolder,
    ];
    assert_eq!(
        side.steps.taken.take(),
        [&[Step::SyncParent], &write[..]].concat()
    );
    // The folder's own name is settled once.
    let _ = side.put(&queue(dir.path()), b"new").unwrap();
    assert_eq!(side.steps.taken.take(), write);
    assert!(side.take_away(&queue(dir.path())).unwrap());
    assert_eq!(side.steps.taken.take(), [Step::Remove, Step::SyncFolder]);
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
                    let _ = Plain::new().write(&place, old).unwrap();
                }
                let side = Plain::over(Faulty::at(at, trouble));
                let result = side.put(&place, b"what is new");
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
                let found = answer(Plain::new().read(&place)).unwrap();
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
                let names = Plain::new().list(dir.path()).unwrap();
                assert_eq!(names.len(), usize::from(found.is_some()), "{case}");
                if trouble == Trouble::NoSpace {
                    assert_eq!(disk(dir.path()).len(), names.len(), "{case}");
                }

                // And it goes on, with nothing left over.
                let _ = Plain::new().write(&place, b"next").unwrap();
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
            let _ = Plain::new().write(&place, b"content").unwrap();
            assert!(Plain::over(Faulty::at(at, trouble))
                .take_away(&place)
                .is_err());
            let expected = (at == 0).then(|| b"content".to_vec());
            assert_eq!(answer(Plain::new().read(&place)), Ok(expected));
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
    let _ = Plain::new().write(&place, &contents[0]).unwrap();
    let (start, done) = (Barrier::new(3), AtomicBool::new(false));
    let writer = |place, content| {
        start.wait();
        let mut written = 0;
        // No fewer than thirty, and on until the reader has seen enough.
        while written < 30 || !done.load(Ordering::Relaxed) {
            if Plain::new().write(place, content) != Ok(Kept::Within) {
                return false;
            }
            written += 1;
        }
        true
    };
    std::thread::scope(|scope| {
        let writers = [
            scope.spawn(|| writer(&place, &contents[0])),
            scope.spawn(|| writer(&other, &contents[1])),
        ];
        start.wait();
        let mut seen = [0; 2];
        let mut strange = None;
        while seen.iter().any(|seen| *seen < 10) && strange.is_none() {
            let found = answer(Plain::new().read(&place));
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
        assert!(seen.iter().all(|seen| *seen >= 10), "{seen:?}");
    });
    assert_eq!(disk(dir.path()).len(), 1);
}

/// A plain device stops nobody, and does not keep silent about it.
#[test]
fn a_file_beyond_what_a_sealed_one_holds_is_kept_and_said() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let mut content = vec![b' '; MOST_CONTENT];
    assert_eq!(Plain::new().write(&place, &content), Ok(Kept::Within));
    content.push(b' ');
    assert_eq!(Plain::new().write(&place, &content), Ok(Kept::Beyond));
    let found = answer(Plain::new().read(&place)).unwrap().unwrap();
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

/// Every store, written by hand: its word and its purpose are bound into sealed
/// files, so a change here closes what was sealed before.
const STORES: [(Store, &str, Purpose, &str); 16] = [
    (Store::FilesQueue, "files-queue", Purpose::Queue, "domain"),
    (Store::JobsQueue, "jobs-queue", Purpose::Queue, "domain"),
    (Store::UploadPlan, "upload-plan", Purpose::Plan, "domain"),
    (
        Store::UploadHandoff,
        "upload-handoff",
        Purpose::Plan,
        "domain",
    ),
    (Store::LiveDraft, "live-draft", Purpose::Draft, "domain"),
    (Store::UnsavedText, "unsaved-text", Purpose::Draft, "device"),
    (
        Store::LastAuthor,
        "unsaved-last-here",
        Purpose::State,
        "device",
    ),
    (
        Store::SettingsWaiting,
        "settings-waiting",
        Purpose::Settings,
        "domain",
    ),
    (
        Store::DriveSettings,
        "drive-settings",
        Purpose::Settings,
        "device",
    ),
    (
        Store::AgentDecisions,
        "agent-decisions",
        Purpose::State,
        "device",
    ),
    (
        Store::AgentChoices,
        "agent-choices",
        Purpose::State,
        "device",
    ),
    (
        Store::FocusWithheld,
        "focus-withheld",
        Purpose::State,
        "device",
    ),
    (
        Store::DriveTicksSeen,
        "drive-ticks-seen",
        Purpose::State,
        "device",
    ),
    (
        Store::RecordingsKnown,
        "recordings-known",
        Purpose::State,
        "domain",
    ),
    (Store::DeviceRuns, "device-runs", Purpose::State, "device"),
    (
        Store::TranscriptionArrivals,
        "transcription-arrivals",
        Purpose::State,
        "device",
    ),
];

#[test]
fn every_store_keeps_its_word_its_purpose_and_its_owner() {
    // A new store does not compile here before it has a line above.
    let line = |store| match store {
        Store::FilesQueue => 0,
        Store::JobsQueue => 1,
        Store::UploadPlan => 2,
        Store::UploadHandoff => 3,
        Store::LiveDraft => 4,
        Store::UnsavedText => 5,
        Store::LastAuthor => 6,
        Store::SettingsWaiting => 7,
        Store::DriveSettings => 8,
        Store::AgentDecisions => 9,
        Store::AgentChoices => 10,
        Store::FocusWithheld => 11,
        Store::DriveTicksSeen => 12,
        Store::RecordingsKnown => 13,
        Store::DeviceRuns => 14,
        Store::TranscriptionArrivals => 15,
    };
    for (at, (store, word, purpose, owner)) in STORES.into_iter().enumerate() {
        assert_eq!(line(store), at);
        assert_eq!(store.purpose(), purpose, "{store:?}");
        let logical = |of| {
            let place = store.at(Path::new(""), "a.json", of);
            place.map(|place| place.logical().to_owned())
        };
        let (domain, device) = match owner {
            "domain" => (
                Ok(format!("{word}/hq.test-00/home/ana/a.json")),
                Err(BadName),
            ),
            _ => (Err(BadName), Ok(format!("{word}/a.json"))),
        };
        assert_eq!(logical(DOMAIN), domain, "{store:?}");
        assert_eq!(logical(Of::Device), device, "{store:?}");
    }
}

/// The queue as a link to the very file that a write of it clears: the link is
/// refused before anything is cleared, or a full disk would lose the queue.
#[test]
fn a_link_to_the_unfinished_file_is_refused_before_anything_is_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let unfinished = dir.path().join("files-queue.json.tmp");
    fs::write(&unfinished, b"the queue").unwrap();
    symlink("files-queue.json.tmp", dir.path().join("files-queue.json")).unwrap();
    let refused = Refused::Closed(Closed::Unreadable(ErrorKind::InvalidData));
    let side = Plain::over(Faulty::at(3, Trouble::NoSpace));
    assert_eq!(side.put(&place, b"new"), Err(refused));
    assert_eq!(side.take_away(&place), Err(refused));
    assert_eq!(side.steps.taken.take(), []);
    assert_eq!(fs::read(&unfinished).unwrap(), b"the queue");
    assert_eq!(disk(dir.path()).len(), 2);
}

/// Nobody writes to it, so opening it would wait for ever, with the turn of
/// every other writer.
#[test]
fn a_pipe_holds_nobody_up() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("files-queue.json");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let folder = dir.path().to_owned();
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let place = queue(&folder);
        let answers = (
            answer(Plain::new().read(&place)).err(),
            Plain::new().write(&place, b"new").err(),
            Plain::new().remove(&place).err(),
        );
        tell.send(answers).unwrap();
    });
    let closed = Closed::Unreadable(ErrorKind::InvalidData);
    let refused = Some(Refused::Closed(closed));
    let answers = told.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(answers, (Some(closed), refused, refused));
}

/// A folder is absent only where the way to it was walked. One that is reached
/// over a link to a disk that is away is not "nothing yet".
#[test]
fn a_folder_that_cannot_be_reached_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    symlink(dir.path().join("away"), dir.path().join("link")).unwrap();
    fs::write(dir.path().join("file"), b"").unwrap();
    let cases = [
        ("link", ErrorKind::NotFound),
        ("link/state", ErrorKind::NotFound),
        ("link/state/deep", ErrorKind::NotFound),
        ("file/state", ErrorKind::NotADirectory),
        ("file/state/deep", ErrorKind::NotADirectory),
    ];
    let before = disk(dir.path());
    for (folder, kind) in cases {
        let folder = dir.path().join(folder);
        let closed = Closed::Unreadable(kind);
        assert_eq!(answer(Plain::new().read(&queue(&folder))), Err(closed));
        assert_eq!(Plain::new().list(&folder), Err(closed));
        assert_eq!(
            Plain::new().write(&queue(&folder), b"new"),
            Err(Refused::Closed(closed))
        );
        assert_eq!(
            Plain::new().remove(&queue(&folder)),
            Err(Refused::Closed(closed))
        );
        assert_eq!(disk(dir.path()), before);
    }
    assert!(!dir.path().join("away").exists());

    // Not made yet, however deep, is absent.
    let deep = dir.path().join("not/made/yet");
    assert_eq!(answer(Plain::new().read(&queue(&deep))), Ok(None));
    assert_eq!(Plain::new().list(&deep), Ok(Vec::new()));
}

/// A person may keep the state on another disk: the folder may be a link.
#[test]
fn the_folder_itself_may_be_a_link() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("there")).unwrap();
    let link = dir.path().join("state");
    symlink("there", &link).unwrap();
    let _ = Plain::new().write(&queue(&link), b"[]").unwrap();
    let there = dir.path().join("there");
    assert_eq!(
        answer(Plain::new().read(&queue(&there))),
        Ok(Some(b"[]".to_vec()))
    );
    assert_eq!(Plain::new().list(&link).unwrap(), ["files-queue.json"]);
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    // But not where a side takes none.
    assert!(open_folder(&link, LinkedFolder::Refused).is_err());
    assert!(make_folder(&link, LinkedFolder::Refused).is_err());
    assert!(open_folder(&there, LinkedFolder::Refused)
        .unwrap()
        .is_some());
}

/// A new folder whose name is not on the disk takes its files along when the
/// power goes.
#[test]
fn every_folder_that_is_made_is_synced_into_the_one_above() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("one/two");
    let side = Plain::over(Faulty::at(usize::MAX, Trouble::Kill));
    let _ = side.put(&queue(&folder), b"new").unwrap();
    let taken = side.steps.taken.take();
    // The folder that was there already may have been made just before.
    let made = [Step::MakeFolder, Step::SyncParent];
    assert_eq!(
        taken[..5],
        [&[Step::SyncParent], &made[..], &made[..]].concat()
    );
    assert_eq!(taken[5], Step::Clear);

    // Ended there, the next write goes on, and before a file is in it the
    // folder is absent or empty.
    for at in 0..5 {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().join("one/two");
            let side = Plain::over(Faulty::at(at, trouble));
            assert!(side.put(&queue(&folder), b"new").is_err());
            assert_eq!(answer(Plain::new().read(&queue(&folder))), Ok(None));
            let _ = Plain::new().write(&queue(&folder), b"next").unwrap();
            assert_eq!(disk(&folder).len(), 1);
        }
    }
}

/// A folder and what the disk has of it: the names as they were when the
/// folder was last synced, with the bytes of files, all of which were synced
/// before they got their name.
struct Cut<'a> {
    folder: &'a Path,
    has: RefCell<Vec<(String, Vec<u8>)>>,
    /// The process ends before the next sync of the folder.
    ends: Cell<bool>,
}

impl<'a> Cut<'a> {
    fn of(folder: &'a Path) -> Self {
        Self {
            folder,
            has: RefCell::new(disk(folder)),
            ends: Cell::new(false),
        }
    }

    /// The power goes: what the disk has is what is there.
    fn power(&self) {
        for (name, _) in disk(self.folder) {
            fs::remove_file(self.folder.join(name)).unwrap();
        }
        for (name, bytes) in self.has.borrow().iter() {
            fs::write(self.folder.join(name), bytes).unwrap();
        }
    }
}

impl Steps for &Cut<'_> {
    fn take<T>(&self, step: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        if step != Step::SyncFolder {
            return act();
        }
        if self.ends.take() {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let done = act()?;
        *self.has.borrow_mut() = disk(self.folder);
        Ok(done)
    }
}

/// Killed between the rename and the sync of the folder; the next process reads
/// what is there and does something durable because of it; the power goes. What
/// it built on is still there.
#[test]
fn what_was_read_after_a_kill_outlives_a_power_cut() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let _ = Plain::new().write(&place, b"old").unwrap();
    let cut = Cut::of(dir.path());

    cut.ends.set(true);
    assert!(Plain::over(&cut).put(&place, b"new").is_err());
    assert_eq!(
        cut.has.borrow()[0].1,
        b"old",
        "the disk has not heard of it"
    );

    let next = Plain::over(&cut);
    let read = answer(next.answer(&place).unwrap()).unwrap();
    assert_eq!(read, Some(b"new".to_vec()));
    // Elsewhere: this is on the disk, and says that the new one was seen.
    cut.power();
    assert_eq!(answer(Plain::new().read(&place)).unwrap(), read);

    // The same of a removal, and of a list.
    cut.ends.set(true);
    assert!(Plain::over(&cut).take_away(&place).is_err());
    assert_eq!(cut.has.borrow().len(), 1);
    assert_eq!(answer(Plain::over(&cut).answer(&place).unwrap()), Ok(None));
    cut.power();
    assert_eq!(disk(dir.path()), []);

    cut.ends.set(true);
    assert!(Plain::over(&cut).put(&place, b"new").is_err());
    assert_eq!(cut.has.borrow().len(), 0);
    let listed = Plain::over(&cut).names(dir.path()).unwrap();
    cut.power();
    assert_eq!(Plain::new().list(dir.path()).unwrap(), listed);
    assert_eq!(listed, ["files-queue.json"]);
}

/// The same within one process, where a write failed at its last step: what it
/// left is synced by the next reading, and by one alone.
#[test]
fn a_place_is_settled_once_and_again_after_a_change_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let place = queue(dir.path());
    let cut = Cut::of(dir.path());
    let side = Plain::over(&cut);
    let _ = side.put(&place, b"old").unwrap();
    cut.ends.set(true);
    assert!(
        side.answer(&place).is_ok(),
        "a write that ended well is enough"
    );
    assert!(side.put(&place, b"new").is_err());
    assert_eq!(cut.has.borrow()[0].1, b"old");
    cut.ends.set(true);
    let refused = Closed::Unreadable(ErrorKind::BrokenPipe);
    assert_eq!(
        side.answer(&place).err(),
        Some(refused),
        "it cannot promise"
    );
    assert!(side.answer(&place).is_ok());
    assert_eq!(cut.has.borrow()[0].1, b"new");
    cut.ends.set(true);
    assert!(side.answer(&place).is_ok());
}

/// A reading that syncs while a change is under way promises nothing for what
/// the change does after it.
#[test]
fn a_reading_during_a_change_settles_nothing() {
    let settled = Settled::default();
    let folder = Path::new("state");
    let place = &Settled::listing_of(folder);
    let synced = Cell::new(0);
    let once = || {
        let sync = || {
            synced.set(synced.get() + 1);
            Ok(())
        };
        settled.once(place, sync).unwrap();
        synced.get()
    };
    assert_eq!((once(), once()), (1, 1));
    let change = settled.change(folder);
    assert_eq!((once(), once()), (2, 3));
    drop(change);
    assert_eq!((once(), once()), (4, 4));
    // One that began in the middle of a sync.
    settled.change(folder);
    let sync = || {
        settled.change(folder);
        Ok(())
    };
    settled.once(place, sync).unwrap();
    assert_eq!((once(), once()), (5, 5));
    settled.change(folder).kept();
    assert_eq!(once(), 5);
    // Two at once, where the other one failed: neither is taken at its word.
    let kept = settled.change(folder);
    drop(settled.change(folder));
    kept.kept();
    assert_eq!((once(), once()), (6, 6));
    // A disk that knows no sync is not asked again; one that failed is.
    let elsewhere = Path::new("state/b.json");
    let fails = |kind: ErrorKind| settled.once(elsewhere, || Err(kind.into())).is_ok();
    assert!(!fails(ErrorKind::Other));
    assert!(fails(ErrorKind::ReadOnlyFilesystem));
    assert!(fails(ErrorKind::Other), "it is settled");
}

/// However many files lie there, the folder is synced once: 200 drafts must not
/// be felt at a start.
#[test]
fn a_folder_is_synced_once_for_all_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..20).map(|n| format!("{n}.json")).collect();
    let place = |name| Store::LiveDraft.at(dir.path(), name, DOMAIN).unwrap();
    for name in &names {
        let _ = Plain::new().write(&place(name), b"draft").unwrap();
    }
    let side = Plain::over(Faulty::at(usize::MAX, Trouble::Kill));
    assert_eq!(side.names(dir.path()).unwrap().len(), names.len());
    for name in &names {
        assert!(side.answer(&place(name)).is_ok());
    }
    assert_eq!(
        side.steps.taken.take(),
        [Step::SyncFolder, Step::SyncParent]
    );
}

/// A folder may be known by two spellings. A write that failed under one leaves
/// nothing settled under the other.
#[test]
fn a_change_that_failed_unsettles_every_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    symlink("real", dir.path().join("link")).unwrap();
    let link = dir.path().join("link");
    let _ = Plain::new().write(&queue(&real), b"old").unwrap();
    let cut = Cut::of(&real);
    let side = Plain::over(&cut);
    assert!(side.answer(&queue(&link)).is_ok());
    cut.ends.set(true);
    assert!(side.put(&queue(&real), b"new").is_err());
    assert_eq!(cut.has.borrow()[0].1, b"old");
    let read = answer(side.answer(&queue(&link)).unwrap()).unwrap();
    assert_eq!(read, Some(b"new".to_vec()));
    assert_eq!(
        cut.has.borrow()[0].1,
        b"new",
        "it was synced before it was told"
    );

    // One that ended well leaves the others as they were.
    let _ = side.put(&queue(&real), b"newer").unwrap();
    cut.ends.set(true);
    assert!(side.answer(&queue(&link)).is_ok());
    assert!(cut.ends.get(), "no sync was needed");
}

/// With a separator at its end the system looks behind a link, not at it.
#[test]
fn an_ending_of_the_folder_hides_no_link() {
    let dir = tempfile::tempdir().unwrap();
    let there = dir.path().join("there");
    fs::create_dir(&there).unwrap();
    symlink("there", dir.path().join("link")).unwrap();
    symlink("away", dir.path().join("gone")).unwrap();
    for ending in ["", "/", "/.", "//", "/./"] {
        let spelled = |name: &str| format!("{}/{name}{ending}", dir.path().display());
        let (link, gone, new) = (spelled("link"), spelled("gone"), spelled("new"));
        let (link, gone) = (Path::new(&link), Path::new(&gone));
        for linked in [LinkedFolder::Followed, LinkedFolder::Refused] {
            assert!(open_folder(gone, linked).is_err(), "{gone:?}");
            assert!(make_folder(gone, linked).is_err(), "{gone:?}");
        }
        assert!(open_folder(link, LinkedFolder::Followed).unwrap().is_some());
        assert!(
            open_folder(link, LinkedFolder::Refused).is_err(),
            "{link:?}"
        );
        assert!(
            make_folder(link, LinkedFolder::Refused).is_err(),
            "{link:?}"
        );
        let closed = Closed::Unreadable(ErrorKind::NotFound);
        assert_eq!(answer(Plain::new().read(&queue(gone))), Err(closed));
        assert_eq!(answer(Plain::new().read(&queue(Path::new(&new)))), Ok(None));
    }
}
