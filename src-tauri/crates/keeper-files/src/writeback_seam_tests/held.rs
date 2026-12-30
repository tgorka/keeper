//! After the system stopped with keeper at work: what reaches the server is what a person
//! did, and every byte of theirs is still there.
//!
//! Each test leaves what a stop left, and says so if that changed nothing, then opens the
//! device in the next run of the system.

use std::collections::BTreeMap;

use super::*;
use crate::after_stop::{HeldChoice, HeldLineVm, HeldWhy};
use crate::local::boot::seam::next_run;
use crate::writeback::WriteBackReport;

mod gone;
mod no_list;
mod one_copy;
mod puts;
mod trials;
mod waits;
mod walk;

/// A device with a drive's folder, and the server.
struct Here {
    world: World,
    folder: TempDir,
    dev: Device,
    wb: WriteBack,
    phone: bool,
    offline: bool,
    clock: Arc<std::sync::atomic::AtomicI64>,
    space: Arc<std::sync::atomic::AtomicU64>,
    /// The files some program has open.
    open: Arc<std::sync::Mutex<Vec<PathBuf>>>,
    events: usize,
}

impl Here {
    fn new(phone: bool) -> Self {
        next_run();
        let (world, folder) = (World::new(), TempDir::new().expect("folder"));
        let open = Arc::new(std::sync::Mutex::new(Vec::new()));
        let dev = device_probing(&world, folder.path(), Self::probe(phone, &open));
        let mut here = Self {
            events: 0,
            offline: false,
            clock: Arc::new(std::sync::atomic::AtomicI64::new(T0)),
            space: Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX)),
            world,
            folder,
            dev,
            wb: wb(),
            phone,
            open,
        };
        here.restart();
        here
    }

    /// Everything of the drive is kept here.
    fn pinned(phone: bool) -> Self {
        let here = Self::new(phone);
        let all = ["**".to_owned()];
        here.dev.files.set_pin_rules(DRIVE, &all).expect("pins");
        here
    }

    /// A phone cannot tell whether a file is open.
    fn probe(phone: bool, open: &Arc<std::sync::Mutex<Vec<PathBuf>>>) -> crate::local::OpenProbe {
        let open = Arc::clone(open);
        Arc::new(move |file: &Path| {
            #[cfg(unix)]
            let held = |path: &PathBuf| {
                use std::os::unix::fs::MetadataExt as _;
                let inode = |p: &Path| fs::metadata(p).map(|meta| meta.ino()).ok();
                inode(path).is_some() && inode(path) == inode(file)
            };
            #[cfg(not(unix))]
            let held = |path: &PathBuf| {
                path.canonicalize().ok().as_deref() == file.canonicalize().ok().as_deref()
                    && file.exists()
            };
            match phone {
                true => OpenFileState::Unknown,
                false if open.lock().unwrap().iter().any(held) => OpenFileState::Open,
                false => OpenFileState::Closed,
            }
        })
    }

    /// `name` holding `bytes`, on the drive and fetched here.
    fn file(&self, name: &str, bytes: &[u8]) -> String {
        let id = self.world.file(name, bytes);
        self.fetch(name);
        id
    }

    /// `name` in the folder `dir` of the drive, fetched here; the folder and the file.
    fn file_in(&self, dir: &str, name: &str, bytes: &[u8]) -> (String, String) {
        let (server, root) = (&self.world.server, &self.world.root);
        let dir_id = server.mkdir("owner", root, dir);
        let size = u64::try_from(bytes.len()).unwrap();
        let id = server.create_file("owner", &dir_id, name, &self.world.store.seed(bytes), size);
        self.fetch(&format!("{dir}/{name}"));
        (dir_id, id)
    }

    fn fetch(&self, name: &str) {
        self.dev._replica.pull();
        let files = &self.dev.files;
        files.materialize(&at(name), &mut |_| {}).expect("fetched");
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.path(name)).ok()
    }

    fn on_the_drive(&self, id: &str) -> Option<String> {
        let entry = self.world.server.entry(id)?;
        let live = entry.lifecycle == Lifecycle::Live;
        entry.content_id.filter(|_| live)
    }

    /// One round and a pass, as both the phone's round and the desktop's drivers run
    /// them (`files_phone::phone_round`, `keeper_daemon::drives`).
    fn pass(&mut self) -> WriteBackReport {
        self.dev._replica.pull();
        let _ = self.dev.files.on_round();
        self.clock.fetch_add(6_000, Ordering::SeqCst);
        self.dev.files.write_back(&mut self.wb).expect("pass")
    }

    fn passes(&mut self, many: usize) {
        for _ in 0..many {
            self.pass();
        }
    }

    /// Another opener of the same store, in this run of the system.
    fn opened(&self) -> Files {
        let state = self.dev._state.path().to_path_buf();
        let (clock, space) = (Arc::clone(&self.clock), Arc::clone(&self.space));
        let probes = Probes {
            clock: Arc::new(move || clock.load(Ordering::SeqCst)),
            space: Arc::new(move |_| Ok(space.load(Ordering::SeqCst))),
            open: Self::probe(self.phone, &self.open),
            ..Probes::default()
        };
        // Where its store is, a device knows from before, also offline.
        self.world.store.set_reachable(true);
        let transfer = transfer(&self.world, &state);
        self.world.store.set_reachable(!self.offline);
        Files::new(
            "http://stand-in",
            self.dev._replica.source(DOMAIN),
            Some(transfer),
            &Layout::under(&state),
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(500))
        .with_probes(probes)
    }

    /// keeper is closed or killed, and opened again: what it had read it knows no more.
    fn restart(&mut self) {
        self.dev.files = self.opened();
        self.dev.files.proven().clear();
        self.wb = WriteBack::new().without_watcher();
    }

    /// The system stops without an end of keeper's, and starts again.
    fn stop(&mut self) {
        next_run();
        self.restart();
        self.events = self.world.server.events().len();
    }

    /// The system stops, and `left` is what lies at `name` then.
    #[track_caller]
    fn cut(&mut self, name: &str, left: Left) {
        let (path, was) = (self.path(name), self.read(name));
        let whole = was.clone().expect("a file to cut");
        match left {
            Left::Nothing => fs::remove_file(&path).unwrap(),
            Left::Empty => fs::write(&path, b"").unwrap(),
            Left::Half => fs::write(&path, &whole[..whole.len() / 2]).unwrap(),
            Left::Zeros => fs::write(&path, vec![0; whole.len()]).unwrap(),
            Left::Other(bytes) => save_by_rename(&path, bytes),
        }
        assert_ne!(self.read(name), was, "the stop took nothing");
        self.stop();
    }

    /// What was sent since the stop, by operation and name.
    fn sent(&self) -> Vec<(String, String)> {
        sent_since(&self.world, self.events)
    }

    fn offline(&mut self, offline: bool) {
        self.offline = offline;
        self.world.store.set_reachable(!offline);
        self.dev._replica.set_online(!offline);
    }

    fn sql(&self, sql: &str) {
        let store = self.dev._state.path().join("files.sqlite");
        let store = rusqlite::Connection::open(store).unwrap();
        store.execute_batch(sql).unwrap();
    }

    fn lines(&self) -> Vec<HeldLineVm> {
        let held = self.dev.files.held_files(DRIVE).unwrap();
        held.map(|held| held.lines).unwrap_or_default()
    }

    /// The paths that wait for a person.
    fn to_check(&self) -> Vec<String> {
        let to_check = [
            HeldWhy::Differs,
            HeldWhy::Stray,
            HeldWhy::Loose,
            HeldWhy::Folder,
        ];
        let lines = self
            .lines()
            .into_iter()
            .filter(|line| to_check.contains(&line.why));
        lines.map(|line| line.path).collect()
    }

    /// The paths that were missing and are back.
    fn back(&self) -> Vec<String> {
        let lines = self
            .lines()
            .into_iter()
            .filter(|line| line.why == HeldWhy::Back);
        lines.map(|line| line.path).collect()
    }

    fn choose(&self, path: Option<&str>, choice: HeldChoice) -> u32 {
        let files = &self.dev.files;
        files.choose_held(DRIVE, path, choice, None).unwrap()
    }

    /// The files in the folder, less keeper's own, by name.
    fn files(&self) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        let mut left = vec![self.folder.path().to_path_buf()];
        while let Some(dir) = left.pop() {
            for item in fs::read_dir(dir).unwrap().flatten() {
                let path = item.path();
                let name = path.strip_prefix(self.folder.path()).unwrap();
                let name = name.to_str().unwrap().to_owned();
                match path.is_dir() {
                    _ if item.file_name().to_str().unwrap().starts_with('.') => {}
                    true => left.push(path),
                    false => found.push((name, fs::read(path).unwrap())),
                }
            }
        }
        found.sort();
        found
    }
}

/// What a stop leaves of a file that was not on the disk yet.
#[derive(Clone, Copy, Debug)]
enum Left {
    Nothing,
    Empty,
    Half,
    Zeros,
    /// Other bytes in another file: the version before, or somebody's.
    Other(&'static [u8]),
}

const WHOLE: &[u8] = b"a text long enough to have two halves";

/// Whatever a stop left at the place of a file, nothing of it is sent. What was missing
/// or empty is back, and anything else lies where it lay, for a person to choose.
#[test]
fn nothing_a_stop_left_of_a_file_is_sent() {
    let ways = [
        Left::Nothing,
        Left::Empty,
        Left::Half,
        Left::Zeros,
        Left::Other(b"before"),
    ];
    for left in ways {
        for phone in [false, true] {
            let what = format!("{left:?}, phone {phone}");
            let mut here = Here::pinned(phone);
            let id = here.file("a.md", WHOLE);
            here.passes(2);
            here.cut("a.md", left);
            let lay = here.read("a.md");
            here.passes(4);
            assert_eq!(here.sent(), Vec::new(), "{what}");
            assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)), "{what}");
            match left {
                // Also where a phone cannot tell that nobody has the empty file open: it was
                // last changed before the start.
                Left::Nothing | Left::Empty => {
                    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE), "{what}");
                    assert_eq!(here.back(), ["a.md"], "{what}");
                    assert_eq!(here.choose(None, HeldChoice::Read), 1, "{what}");
                    assert_eq!(here.lines(), Vec::new(), "{what}");
                }
                _ => {
                    assert_eq!(here.read("a.md"), lay, "{what}: left as it was");
                    assert_eq!(here.to_check(), ["a.md"], "{what}");
                }
            }
        }
    }
}

/// keeper alone was closed or killed, or ended with all of it on the disk: every change
/// found then is a person's, as it always was.
#[test]
fn without_such_a_stop_everything_goes_as_always() {
    for ended in [false, true] {
        let mut here = Here::pinned(false);
        let (gone, edited, emptied) = (
            here.file("a.md", WHOLE),
            here.file("b.md", b"b"),
            here.file("c.md", b"c"),
        );
        here.passes(2);
        if ended {
            here.dev.files.end_whole(Duration::from_secs(30));
            next_run();
        }
        fs::remove_file(here.path("a.md")).unwrap();
        fs::write(here.path("b.md"), b"edited").unwrap();
        fs::write(here.path("c.md"), b"").unwrap();
        here.restart();
        here.passes(3);
        assert!(!here.world.live(&gone), "ended {ended}");
        assert_eq!(
            here.on_the_drive(&edited),
            Some(cid(b"edited")),
            "ended {ended}"
        );
        assert_eq!(here.on_the_drive(&emptied), Some(cid(b"")), "ended {ended}");
        assert_eq!(here.lines(), Vec::new(), "ended {ended}");
    }
}

/// The note that all is on the disk goes with the next write to the store, whoever makes
/// it: also one of a keeper that knows nothing of it.
#[test]
fn a_write_after_the_end_takes_the_note_away() {
    let writes = [
        "UPDATE seen SET path = path",
        "INSERT OR REPLACE INTO seen (server, domain, entry_id, drive, path, content_id, \
          size_bytes, mtime_ns, inode) SELECT server, domain, entry_id, drive, path, \
          content_id, size_bytes, mtime_ns, inode FROM seen",
        "DELETE FROM materialized WHERE entry_id = 'none' OR 1",
    ];
    for write in writes {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.dev.files.end_whole(Duration::from_secs(30));
        here.sql(write);
        here.cut("a.md", Left::Half);
        here.passes(2);
        assert_eq!(here.sent(), Vec::new(), "{write}");
        assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)), "{write}");
    }
}

/// A store of a keeper before this one says nothing of how that one ended: its files are
/// looked at once, and only once.
#[test]
fn the_store_of_an_earlier_keeper_is_looked_at_once() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    let b = here.file("b.md", b"b");
    here.passes(2);
    here.sql("DELETE FROM meta WHERE key = 'run'; PRAGMA user_version = 2;");
    fs::remove_file(here.path("a.md")).unwrap();
    here.restart();
    here.passes(2);
    assert_eq!(here.back(), ["a.md"]);
    fs::remove_file(here.path("b.md")).unwrap();
    here.restart();
    here.passes(2);
    assert!(!here.world.live(&b), "the next start is one as always");
}

/// Whoever opens the store first after the stop decides, for whoever comes next.
#[test]
fn a_second_opener_sees_the_same() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Half);
    let other = here.opened();
    let refused = |answer: Result<(), FilesError>, looked: bool| match answer {
        Err(FilesError::Local(LocalRefusal::ToCheck { .. })) => looked,
        Err(FilesError::Local(LocalRefusal::Looking { .. })) => !looked,
        _ => false,
    };
    for looked in [false, true] {
        if looked {
            here.passes(3);
        }
        for files in [&here.dev.files, &other] {
            let put = files.put(&here.path("a.md"), &at("a.md"), &mut |_| {});
            assert!(
                refused(put.map(|_| ()), looked),
                "a put, looked at {looked}"
            );
            let deletes = Change::Delete { target: at("a.md") };
            let deleted = files.change_now(&deletes, None);
            assert!(refused(deleted.map(|_| ()), looked), "a deletion");
            let moves = Change::Move {
                target: at("a.md"),
                to: at("z.md"),
            };
            let moved = files.change_now(&moves, None);
            assert!(refused(moved.map(|_| ()), looked), "a move");
        }
    }
    assert_eq!(other.held_files(DRIVE).unwrap().unwrap().to_check, 1);
    assert_eq!(here.sent(), Vec::new());
}

/// What a person does after the start counts at once, on the base the file had, also
/// where something was held.
#[test]
fn what_a_person_does_after_the_start_counts() {
    let mut here = Here::pinned(false);
    let ids: Vec<String> = ["a.md", "b.md", "c.md", "d.md"]
        .iter()
        .map(|name| here.file(name, name.repeat(9).as_bytes()))
        .collect();
    here.passes(2);
    fs::remove_file(here.path("c.md")).unwrap();
    here.cut("d.md", Left::Half);
    here.offline(true);
    here.pass();
    fs::write(here.path("a.md"), b"saved after").unwrap();
    fs::remove_file(here.path("b.md")).unwrap();
    fs::write(here.path("c.md"), b"written where it was missing").unwrap();
    fs::write(here.path("d.md"), b"saved over what was held").unwrap();
    fs::write(here.path("e.md"), b"new").unwrap();
    here.offline(false);
    here.passes(4);
    assert_eq!(here.on_the_drive(&ids[0]), Some(cid(b"saved after")));
    assert!(!here.world.live(&ids[1]));
    assert_eq!(
        here.on_the_drive(&ids[2]),
        Some(cid(b"written where it was missing"))
    );
    assert_eq!(
        here.on_the_drive(&ids[3]),
        Some(cid(b"saved over what was held"))
    );
    assert_eq!(live_with(&here.world, b"new"), 1);
    assert_eq!(here.lines(), Vec::new());
}

/// A held file that is deleted comes back once; deleted again, it goes from the drive.
#[test]
fn a_held_file_that_is_deleted_comes_back_once() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Half);
    here.pass();
    fs::remove_file(here.path("a.md")).unwrap();
    here.passes(3);
    assert_eq!(
        (here.back(), here.sent()),
        (vec!["a.md".to_owned()], Vec::new())
    );
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
    fs::remove_file(here.path("a.md")).unwrap();
    here.passes(3);
    assert!(!here.world.live(&id));
}

/// "Use the drive's version": the file here goes into the drive beside it, and the
/// drive's comes to its place.
#[test]
fn the_drives_version_comes_and_the_other_one_is_kept_as_a_copy() {
    for phone in [false, true] {
        let mut here = Here::pinned(phone);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.cut("a.md", Left::Other(b"nobody else has this"));
        here.passes(2);
        assert_eq!(here.choose(Some("a.md"), HeldChoice::Theirs), 1);
        here.passes(4);
        assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)), "phone {phone}");
        assert_eq!(here.read("a.md").as_deref(), Some(WHOLE), "phone {phone}");
        assert_eq!(
            live_with(&here.world, b"nobody else has this"),
            1,
            "phone {phone}"
        );
        assert_eq!(here.files().len(), 2, "phone {phone}");
        assert_eq!(here.lines(), Vec::new(), "phone {phone}");
    }
}

/// An earlier version of the same file is in its history: no copy of it is made.
#[test]
fn an_earlier_version_makes_no_copy() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", b"before");
    replace_on_server(&here.world, &id, WHOLE);
    here.passes(3);
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
    here.cut("a.md", Left::Other(b"before"));
    here.passes(2);
    assert_eq!(here.to_check(), ["a.md"]);
    here.choose(None, HeldChoice::Theirs);
    here.passes(4);
    assert_eq!(here.files(), [("a.md".to_owned(), WHOLE.to_vec())]);
    assert_eq!(
        (here.sent(), here.on_the_drive(&id)),
        (Vec::new(), Some(cid(WHOLE)))
    );
}

/// "Send mine": it goes out as an edit of the file.
#[test]
fn mine_goes_out_as_an_edit() {
    let mut here = Here::pinned(false);
    let ids = [here.file("a.md", WHOLE), here.file("b.md", b"b")];
    here.passes(2);
    fs::write(here.path("b.md"), b"mine b").unwrap();
    here.cut("a.md", Left::Other(b"mine a"));
    here.passes(2);
    assert_eq!(here.choose(None, HeldChoice::Mine), 2);
    here.passes(3);
    assert_eq!(here.on_the_drive(&ids[0]), Some(cid(b"mine a")));
    assert_eq!(here.on_the_drive(&ids[1]), Some(cid(b"mine b")));
    assert_eq!(here.lines(), Vec::new());
}

/// The stop undid what keeper itself had done for another device: a file it had moved, one
/// in a folder it had moved, one it had removed. Nothing of that is sent, and no folder is
/// made; what the drive has elsewhere goes when a person says so.
#[test]
fn what_keeper_itself_moved_or_removed_is_not_sent_back() {
    let mut here = Here::pinned(false);
    let server = Arc::clone(&here.world.server);
    let root = here.world.root.clone();
    let moved = here.file("a.md", b"moved");
    let gone = here.file("b.md", b"removed");
    let (one, below) = here.file_in("one", "c.md", b"in a folder");
    let bare = server.mkdir("owner", &root, "bare");
    let (old, _) = here.file_in("old", "d.md", b"went with its folder");
    here.passes(2);
    server.move_entry("owner", &moved, &root, "z.md");
    server.move_entry("owner", &one, &root, "two");
    delete_on_server(&here.world, &gone);
    here.passes(3);
    let after: Vec<String> = here.files().into_iter().map(|(name, _)| name).collect();
    assert_eq!(after, ["old/d.md", "two/c.md", "z.md"]);
    fs::rename(here.path("z.md"), here.path("a.md")).unwrap();
    fs::rename(here.path("two"), here.path("one")).unwrap();
    fs::write(here.path("b.md"), b"removed").unwrap();
    fs::create_dir(here.path("empty")).unwrap();
    here.stop();
    here.passes(4);
    assert_eq!(here.sent(), Vec::new());
    assert_eq!(here.to_check(), ["a.md", "b.md", "empty", "one/c.md"]);
    assert_eq!(here.back(), ["two/c.md", "z.md"]);
    assert_eq!(here.choose(None, HeldChoice::Theirs), 4);
    here.passes(2);
    let left: Vec<String> = here.files().into_iter().map(|(name, _)| name).collect();
    assert_eq!(left, ["old/d.md", "two/c.md", "z.md"]);
    assert_eq!(here.sent(), Vec::new());
    assert!(here.world.live(&below) && here.world.live(&bare) && here.world.live(&old));
}

/// The row of a file was lost with the stop, and its file is not whole: main took that for
/// somebody's edit.
#[test]
fn a_file_whose_row_was_lost_is_held_unless_it_is_the_drives() {
    for (bytes, held) in [(WHOLE, false), (&WHOLE[..9], true)] {
        for table in ["seen", "seen, materialized"] {
            let mut here = Here::pinned(false);
            let id = here.file("a.md", WHOLE);
            here.passes(2);
            for table in table.split(", ") {
                here.sql(&format!("DELETE FROM {table};"));
            }
            save_by_rename(&here.path("a.md"), bytes);
            here.stop();
            here.passes(3);
            assert_eq!(here.sent(), Vec::new(), "{table}");
            assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)), "{table}");
            assert_eq!(here.to_check().len(), usize::from(held), "{table}");
            assert_eq!(here.read("a.md").as_deref(), Some(bytes), "{table}");
        }
    }
}

/// A new file of a person goes up after a stop too; and one whose folder is new as well.
#[test]
fn a_new_file_goes_up_after_a_stop() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    fs::create_dir(here.path("mine")).unwrap();
    fs::write(here.path("mine/new.md"), b"new").unwrap();
    fs::write(here.path("also.md"), b"also new").unwrap();
    here.stop();
    here.passes(3);
    assert_eq!(here.sent().len(), 3, "{:?}", here.sent());
    assert_eq!(
        (live_with(&here.world, b"new"), here.lines()),
        (1, Vec::new())
    );
}

/// No room, or no answer: a missing file stays held and said, and comes when it can.
#[test]
fn a_missing_file_that_cannot_be_fetched_stays_held() {
    let mut here = Here::new(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Nothing);
    here.space.store(1, Ordering::SeqCst);
    here.passes(3);
    here.offline(true);
    here.passes(2);
    here.offline(false);
    here.restart();
    here.passes(2);
    assert_eq!((here.lines().len(), here.back()), (1, Vec::new()));
    assert!(here.world.live(&id));
    here.space.store(u64::MAX, Ordering::SeqCst);
    here.passes(2);
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
    assert_eq!(
        (here.back(), here.sent()),
        (vec!["a.md".to_owned()], Vec::new())
    );
}

/// An edit that waits in the queue is the person's: it goes up after a stop.
#[test]
fn a_waiting_put_goes_up_after_a_stop() {
    for offline in [false, true] {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.offline(true);
        fs::write(here.path("a.md"), b"edited offline").unwrap();
        here.passes(3);
        here.stop();
        here.offline(offline);
        here.passes(2);
        assert_eq!(here.to_check(), Vec::<String>::new(), "offline {offline}");
        here.offline(false);
        here.passes(3);
        assert_eq!(
            here.on_the_drive(&id),
            Some(cid(b"edited offline")),
            "offline {offline}"
        );
    }
}

/// The drive changes, moves or deletes a file while it is held here: it stays held, and is
/// not sent back; once it holds what the drive has, nothing is left to check.
#[test]
fn a_held_file_stays_held_when_the_drive_changes_it() {
    for change in ["replaced", "moved", "deleted", "became the same"] {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.cut("a.md", Left::Other(b"what lies here"));
        here.passes(2);
        match change {
            "replaced" => replace_on_server(&here.world, &id, b"newer"),
            "moved" => {
                let root = here.world.root.clone();
                here.world.server.move_entry("owner", &id, &root, "z.md");
            }
            "deleted" => delete_on_server(&here.world, &id),
            _ => replace_on_server(&here.world, &id, b"what lies here"),
        }
        here.events = here.world.server.events().len();
        here.passes(4);
        assert_eq!(here.sent(), Vec::new(), "{change}");
        assert_eq!(
            here.read("a.md").as_deref(),
            Some(&b"what lies here"[..]),
            "{change}"
        );
        let held = usize::from(change != "became the same");
        assert_eq!(here.to_check().len(), held, "{change}");
        here.choose(None, HeldChoice::Theirs);
        here.passes(4);
        let kept = live_with(&here.world, b"what lies here");
        assert_eq!(
            kept, 1,
            "{change}: it is on the drive, as a copy or as the file"
        );
    }
}

/// The drive renames the folder a held file and one no row knows are in: they go along, and
/// are to check where they are then.
#[test]
fn what_is_held_goes_along_with_its_folder() {
    let mut here = Here::pinned(false);
    let (dir, id) = here.file_in("one", "a.md", WHOLE);
    here.file("b.md", b"known");
    here.passes(2);
    fs::write(here.path("one/copy.md"), b"known").unwrap();
    here.cut("one/a.md", Left::Half);
    here.passes(2);
    assert_eq!(here.to_check(), ["one/a.md", "one/copy.md"]);
    let root = here.world.root.clone();
    here.world.server.move_entry("owner", &dir, &root, "two");
    here.events = here.world.server.events().len();
    here.passes(4);
    assert_eq!(here.to_check(), ["two/a.md", "two/copy.md"]);
    assert_eq!(
        (here.sent(), here.on_the_drive(&id)),
        (Vec::new(), Some(cid(WHOLE)))
    );
}

/// Another folder is chosen for the drive: nothing of the old one is held in it.
#[test]
fn another_folder_has_nothing_to_check() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Half);
    here.passes(2);
    assert_eq!(here.to_check(), ["a.md"]);
    here.folder = TempDir::new().unwrap();
    here.dev
        .files
        .set_folder(DRIVE, here.folder.path())
        .unwrap();
    here.passes(3);
    assert_eq!((here.lines(), here.sent()), (Vec::new(), Vec::new()));
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
}

/// The drive has another file at the place of one it has deleted: the row of the deleted one
/// says nothing of it, and nothing a person chooses takes it away.
#[test]
fn a_row_of_a_deleted_file_says_nothing_of_the_next_one_at_its_place() {
    let mut here = Here::pinned(false);
    let old = here.file("a.md", WHOLE);
    here.passes(2);
    fs::remove_file(here.path("a.md")).unwrap();
    here.stop();
    delete_on_server(&here.world, &old);
    let new = here.world.file("a.md", b"the next one");
    here.passes(2);
    here.stop();
    here.passes(3);
    here.choose(None, HeldChoice::Theirs);
    here.passes(3);
    assert_eq!((here.lines(), here.sent()), (Vec::new(), Vec::new()));
    assert_eq!(here.on_the_drive(&new), Some(cid(b"the next one")));
    assert_eq!(here.read("a.md").as_deref(), Some(&b"the next one"[..]));
}

/// A version this device had since the last stop is still known at the next one.
#[test]
fn a_version_from_this_run_is_known_after_the_next_stop() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", b"version one");
    here.passes(2);
    here.stop();
    replace_on_server(&here.world, &id, b"version two");
    here.passes(3);
    let root = here.world.root.clone();
    here.world.server.move_entry("owner", &id, &root, "z.md");
    here.passes(3);
    fs::remove_file(here.path("z.md")).unwrap();
    fs::write(here.path("a.md"), b"version one").unwrap();
    here.stop();
    here.passes(3);
    assert_eq!(
        (here.to_check(), here.sent()),
        (vec!["a.md".to_owned()], Vec::new())
    );
    assert_eq!(here.read("z.md").as_deref(), Some(&b"version two"[..]));
    // Only the object store knows the earlier version's bytes, not an entry of this drive:
    // the file stays held rather than being unlinked by "use the drive's version".
    assert_eq!(here.choose(None, HeldChoice::Theirs), 0);
    here.passes(2);
    assert_eq!(here.to_check(), ["a.md"]);
    assert_eq!(here.files().len(), 2);
}

/// The stop came between a first fetch and its row, and what lies there is not the file: it
/// is held, and what somebody writes over it goes up.
#[test]
fn a_first_fetch_that_was_cut_off_is_looked_at() {
    for left in [&WHOLE[..9], b"", WHOLE] {
        let mut here = Here::pinned(false);
        let id = here.world.file("a.md", WHOLE);
        here.dev._replica.pull();
        here.world.store.set_reachable(false);
        here.passes(2);
        here.world.store.set_reachable(true);
        assert_eq!(here.read("a.md"), None);
        fs::write(here.path("a.md"), left).unwrap();
        here.stop();
        here.passes(3);
        assert_eq!(here.sent(), Vec::new());
        let held = usize::from(left.len() == 9);
        assert_eq!(here.to_check().len(), held);
        if held == 0 {
            assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
        }
        fs::write(here.path("a.md"), b"written over it").unwrap();
        here.passes(3);
        assert_eq!(here.on_the_drive(&id), Some(cid(b"written over it")));
    }
}

/// A person writes where the drive has moved a missing file to: theirs goes up, and nothing
/// waits for good.
#[test]
fn a_file_written_where_a_missing_one_was_moved_to_goes_up() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Nothing);
    here.offline(true);
    here.pass();
    fs::write(here.path("z.md"), b"mine").unwrap();
    let root = here.world.root.clone();
    here.world.server.move_entry("owner", &id, &root, "z.md");
    here.offline(false);
    here.passes(5);
    assert_eq!(here.lines(), Vec::new());
    assert_eq!(
        (live_with(&here.world, b"mine"), here.world.live(&id)),
        (1, true)
    );
}

/// The drive gives the place of a held file to another one: with the same bytes it is that
/// file, and with others it is to check against that one. Nothing a person chooses takes
/// away what is the drive's by then.
#[test]
fn a_held_place_that_the_drive_gives_to_another_file_is_that_ones() {
    for same in [true, false] {
        let mut here = Here::pinned(false);
        let root = here.world.root.clone();
        let id = here.file("a.md", b"moved to and fro");
        here.passes(2);
        here.world.server.move_entry("owner", &id, &root, "z.md");
        here.passes(3);
        fs::write(here.path("a.md"), b"moved to and fro").unwrap();
        here.stop();
        here.passes(2);
        assert_eq!(here.to_check(), ["a.md"]);
        match same {
            true => here.world.server.move_entry("owner", &id, &root, "a.md"),
            false => drop(here.world.file("a.md", b"another one")),
        }
        here.events = here.world.server.events().len();
        here.passes(3);
        assert_eq!(here.to_check().len(), usize::from(!same));
        here.choose(None, HeldChoice::Theirs);
        here.passes(4);
        assert_eq!((here.lines(), here.world.live(&id)), (Vec::new(), true));
        let names: Vec<String> = here.files().into_iter().map(|(name, _)| name).collect();
        match same {
            true => assert_eq!((names, here.sent()), (vec!["a.md".to_owned()], Vec::new())),
            false => {
                assert_eq!(here.read("a.md").as_deref(), Some(&b"another one"[..]));
                assert_eq!(live_with(&here.world, b"another one"), 1);
                assert!(names.contains(&"z.md".to_owned()));
            }
        }
    }
}

/// The drive moved a file to where somebody's own new one lies, and the stop damaged that
/// one: it is no edit of the drive's.
#[test]
fn a_damaged_file_where_the_drive_has_moved_another_to_is_no_edit() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    fs::write(here.path("z.md"), b"somebody's own new file").unwrap();
    let root = here.world.root.clone();
    here.world.server.move_entry("owner", &id, &root, "z.md");
    here.cut("z.md", Left::Half);
    here.passes(4);
    assert_eq!(
        (here.sent(), here.on_the_drive(&id)),
        (Vec::new(), Some(cid(WHOLE)))
    );
    assert_eq!(here.to_check(), ["z.md"]);
}

/// The stop came between the two rows of a newer version, and undid its file: it comes again,
/// and an edit of the one before is no edit of the newer one.
#[test]
fn a_version_of_which_only_one_row_was_written_comes_again() {
    for edited in [false, true] {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", b"version 1");
        here.passes(2);
        replace_on_server(&here.world, &id, b"version 2");
        let row = here.dev.files.local_store().row(&id).unwrap().unwrap();
        let newer = here.world.server.entry(&id).unwrap();
        here.sql(&format!(
            "UPDATE materialized SET content_id = '{}', revision = '{}'",
            newer.content_id.unwrap(),
            newer.revision
        ));
        assert_ne!(row.revision, newer.revision);
        here.stop();
        if edited {
            here.offline(true);
            here.pass();
            fs::write(here.path("a.md"), b"mine over version 1").unwrap();
            here.offline(false);
        }
        here.passes(5);
        assert_eq!(
            here.read("a.md").as_deref(),
            Some(&b"version 2"[..]),
            "edited {edited}"
        );
        assert_eq!(
            here.on_the_drive(&id),
            Some(cid(b"version 2")),
            "edited {edited}"
        );
        assert_eq!(
            live_with(&here.world, b"mine over version 1"),
            usize::from(edited)
        );
    }
}

/// A person renames a folder after the start, while keeper still looks at the files: what it
/// then finds missing is not made anew beside it.
#[test]
fn a_folder_renamed_while_keeper_looks_makes_no_second_one() {
    let mut here = Here::pinned(false);
    let (dir, id) = here.file_in("one", "a.md", WHOLE);
    here.passes(2);
    here.stop();
    // A round is at it, so the pass goes on without a look of its own.
    let locks = Arc::clone(&here.dev.files.locks);
    let look = locks.look.lock().unwrap();
    here.dev.files.write_back(&mut here.wb).unwrap();
    drop(look);
    fs::rename(here.path("one"), here.path("two")).unwrap();
    here.passes(4);
    assert_eq!(here.sent(), Vec::new());
    assert_eq!(
        (here.to_check(), here.back()),
        (vec!["two/a.md".to_owned()], vec!["one/a.md".to_owned()])
    );
    assert!(here.world.live(&dir) && here.world.live(&id));
}

/// The stop took the rows of newer versions whose files are here. Somebody who renames their
/// folder at once has renamed it, and made nothing new.
#[test]
fn a_folder_of_files_with_lost_rows_is_renamed_at_once() {
    let mut here = Here::pinned(false);
    let (dir, id) = here.file_in("one", "a.md", b"version 1");
    here.passes(2);
    let store = here.dev.files.local_store();
    let (seen, row) = (
        store.seen(&id).unwrap().unwrap(),
        store.row(&id).unwrap().unwrap(),
    );
    replace_on_server(&here.world, &id, b"version 2");
    here.passes(2);
    here.sql(&format!(
        "UPDATE seen SET content_id = '{}', mtime_ns = '{}', inode = '{}'; \
         UPDATE materialized SET content_id = '{}', revision = '{}'",
        seen.content_id, seen.mtime_ns, seen.inode, row.content_id, row.revision
    ));
    here.stop();
    here.pass();
    fs::rename(here.path("one"), here.path("two")).unwrap();
    here.passes(3);
    assert_eq!(here.sent(), [("Move".to_owned(), "two".to_owned())]);
    assert_eq!(here.world.server.entry(&dir).unwrap().name, "two");
    assert_eq!((here.lines(), here.files().len()), (Vec::new(), 1));
}

/// Another view of the drive by the same device, as it is now.
fn another_replica(world: &World) -> Arc<FilesReplica> {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in crate::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).unwrap();
    }
    replica.pull();
    let state = TempDir::new().unwrap();
    let source = replica.source(DOMAIN);
    let files = Files::new(
        "http://stand-in",
        source,
        None,
        &Layout::under(state.path()),
    );
    files.unwrap().subscribe_drives().unwrap();
    replica.pull();
    replica
}

/// The stop took what this device knew of the drive last, and not what it noted of its own
/// files: a file it has no entry of is not deleted there, and not a new one here.
#[test]
fn a_file_the_device_knows_no_entry_of_yet_is_neither_deleted_nor_new() {
    for left in [
        None,
        Some(Left::Nothing),
        Some(Left::Empty),
        Some(Left::Half),
    ] {
        let what = format!("{left:?}");
        let mut here = Here::pinned(false);
        here.passes(1);
        let behind = another_replica(&here.world);
        let (dir, id) = here.file_in("one", "a.md", WHOLE);
        here.passes(2);
        here.dev._replica = behind;
        here.offline(true);
        match left {
            Some(left) => here.cut("one/a.md", left),
            None => here.stop(),
        }
        here.passes(3);
        here.offline(false);
        here.passes(4);
        assert_eq!(here.sent(), Vec::new(), "{what}");
        assert!(here.world.live(&dir) && here.world.live(&id), "{what}");
        let held = usize::from(matches!(left, Some(Left::Half)));
        assert_eq!(here.to_check().len(), held, "{what}");
        if held == 0 {
            let whole = [("one/a.md".to_owned(), WHOLE.to_vec())];
            assert_eq!(here.files(), whole, "{what}");
        }
    }
}

/// The stop took the rows of a file that had just come, and the drive has replaced and moved
/// it since: no entry has its bytes any more, and the server is asked before it goes up.
#[test]
fn an_older_version_without_a_row_is_no_new_file() {
    for offline in [false, true] {
        let mut here = Here::pinned(false);
        here.passes(1);
        let (dir, id) = here.file_in("one", "a.md", b"version one");
        here.passes(2);
        here.sql("DELETE FROM seen; DELETE FROM materialized;");
        let root = here.world.root.clone();
        replace_on_server(&here.world, &id, b"version two");
        here.world.server.move_entry("owner", &dir, &root, "two");
        fs::write(here.path("one/mine.md"), b"nobody else has this").unwrap();
        here.stop();
        if offline {
            here.offline(true);
            here.passes(3);
            let held = here.dev.files.held_files(DRIVE).unwrap().unwrap();
            assert!(held
                .looking
                .unwrap()
                .contains("until the server can be reached"));
            here.offline(false);
        }
        here.passes(4);
        // Its folder has followed the drive's by now. Offline it was still the version the
        // drive has, as far as this device knew.
        let held: &[&str] = if offline { &[] } else { &["two/a.md"] };
        assert_eq!(here.to_check(), held, "offline {offline}");
        assert_eq!(
            live_with(&here.world, b"version one"),
            0,
            "offline {offline}"
        );
        assert_eq!(
            live_with(&here.world, b"nobody else has this"),
            1,
            "offline {offline}"
        );
        assert_eq!(here.choose(None, HeldChoice::Theirs) as usize, held.len());
        here.passes(2);
        let version = here.read("two/a.md");
        assert_eq!(version.as_deref(), Some(&b"version two"[..]));
        assert_eq!((here.read("one/a.md"), here.lines()), (None, Vec::new()));
    }
}

/// However slow the disk is, each look gets one file further.
#[test]
fn a_look_without_any_time_gets_on() {
    let mut here = Here::pinned(false);
    for n in 0..4 {
        here.file(&format!("{n}.md"), WHOLE);
    }
    here.passes(2);
    here.stop();
    let store = here.dev.files.local_store();
    for left in [3, 2, 1, 0] {
        let more = here.dev.files.look_at_drives(Duration::ZERO).unwrap();
        assert_eq!(store.unsure(DRIVE).unwrap().len(), left);
        assert_eq!(more, left > 0);
    }
}

/// The end vouches only for what it saw: not while a drive's folder is not here, and not
/// where something was written while the disks were flushed.
#[test]
fn an_end_that_cannot_vouch_for_all_is_not_noted() {
    let noted = |here: &Here| {
        let store = rusqlite::Connection::open(here.dev._state.path().join("files.sqlite"));
        let count = "SELECT count(*) FROM meta WHERE key = 'ended_whole'";
        store
            .unwrap()
            .query_row(count, [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let within = Duration::from_secs(30);
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    let away = here.dev._state.path().join("away");
    fs::rename(here.folder.path(), &away).unwrap();
    here.dev.files.end_whole(within);
    assert_eq!(noted(&here), 0, "its disk is not here");
    fs::create_dir(here.folder.path()).unwrap();
    here.dev.files.end_whole(within);
    assert_eq!(noted(&here), 0, "a bare folder in its place");
    fs::remove_dir(here.folder.path()).unwrap();
    fs::rename(&away, here.folder.path()).unwrap();
    here.dev.files.seam.ending = Some(Box::new(|files| {
        let row = &files.local_store().seen_in(DRIVE).unwrap()[0];
        let generation = files
            .local_store()
            .folder_generation(DRIVE)
            .unwrap()
            .unwrap();
        files.local_store().set_seen(row, &generation).unwrap();
    }));
    here.dev.files.end_whole(within);
    assert_eq!(noted(&here), 0, "a row was written meanwhile");
    here.dev.files.seam.ending = None;
    here.dev.files.end_whole(within);
    assert_eq!(noted(&here), 1);
}

/// Nothing leaves this device while the files are looked at, whoever sends it: a file as the
/// stop left it is not even taken, what a person writes meanwhile waits and goes after it,
/// and nothing says that there is no connection. A file that cannot be read keeps nothing else.
#[cfg(unix)]
#[test]
fn nothing_leaves_before_all_was_looked_at() {
    let mut here = Here::pinned(false);
    let known = here.file("a.md", WHOLE);
    let edited = here.file("b.md", b"known to the drive");
    let moved = here.file("c.md", b"c");
    here.passes(2);
    fs::write(here.path("copy.md"), b"known to the drive").unwrap();
    fs::write(here.path("before.md"), b"nobody has this").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(here.path("a.md"), fs::Permissions::from_mode(0o000)).unwrap();
    here.stop();
    let aside = TempDir::new().unwrap();
    let elsewhere = aside.path().join("new.md");
    fs::write(&elsewhere, b"by hand").unwrap();
    let looking = |answer: Result<(), FilesError>| {
        matches!(answer, Err(FilesError::Local(LocalRefusal::Looking { .. })))
    };
    {
        let files = &here.dev.files;
        let put = |path: &Path, name: &str| files.put(path, &at(name), &mut |_| {});
        assert!(looking(
            put(&here.path("before.md"), "before.md").map(|_| ())
        ));
        let queued = put(&elsewhere, "new.md").unwrap();
        assert_eq!(queued.outcome, crate::PutOutcome::Queued);
        // Its bytes go to the store before the request, so they wait as well.
        assert_eq!(here.world.store.object(&cid(b"by hand")), None);
        let proposed = Change::Put {
            file: elsewhere.clone(),
            target: at("other.md"),
        };
        assert!(looking(files.operation(&proposed).map(|_| ())));
        assert_eq!(here.world.store.object(&cid(b"by hand")), None);
        let to = |name: &str| Change::Move {
            target: at("c.md"),
            to: at(name),
        };
        let reviewers = keeper_files_api::wire::Reviewers::Actors(vec!["r".to_owned()]);
        let folder = files.make_folder(Some(crate::readonly::Writes::Open), DRIVE, "", "made");
        assert!(looking(files.change_now(&to("d.md"), None).map(|_| ())));
        assert!(looking(
            files
                .propose(&to("d.md"), &reviewers, None, None)
                .map(|_| ())
        ));
        assert!(folder.unwrap_err().to_string().contains("still looks at"));
        fs::write(here.path("b.md"), b"written since").unwrap();
        fs::write(here.path("since.md"), b"new since").unwrap();
        assert!(files.flush().is_ok());
        assert_eq!(here.choose(None, HeldChoice::Mine), 0);
    }
    assert_eq!(here.sent(), Vec::new());
    let held = here.dev.files.held_files(DRIVE).unwrap().unwrap();
    assert!(held.looking.unwrap().contains("3 files are left"));
    here.passes(6);
    let held = here.dev.files.held_files(DRIVE).unwrap().unwrap();
    assert_eq!((held.unread, held.looking), (1, None));
    assert_eq!(here.to_check(), ["copy.md"]);
    assert_eq!(here.on_the_drive(&edited), Some(cid(b"written since")));
    assert_eq!(here.on_the_drive(&moved), Some(cid(b"c")));
    for text in [&b"by hand"[..], b"new since", b"nobody has this"] {
        assert_eq!(live_with(&here.world, text), 1);
    }
    assert_eq!(here.choose(Some("copy.md"), HeldChoice::Mine), 1);
    here.passes(3);
    assert_eq!(live_with(&here.world, b"known to the drive"), 1);
    // It can be read again.
    fs::set_permissions(here.path("a.md"), fs::Permissions::from_mode(0o644)).unwrap();
    here.passes(4);
    assert_eq!((here.lines(), here.world.live(&known)), (Vec::new(), true));
}

/// Two rows speak of one place: the drive has deleted the one's file and moved the other's,
/// an older and empty one, there. That one is not taken away for the first one's sake.
#[test]
fn an_empty_file_moved_to_the_place_of_a_deleted_one_stays() {
    let mut here = Here::pinned(false);
    let empty = here.file("e.md", b"");
    let gone = here.file("a.md", WHOLE);
    here.passes(2);
    delete_on_server(&here.world, &gone);
    let root = here.world.root.clone();
    here.world.server.move_entry("owner", &empty, &root, "a.md");
    fs::remove_file(here.path("a.md")).unwrap();
    fs::rename(here.path("e.md"), here.path("a.md")).unwrap();
    here.sql(&format!(
        "UPDATE seen SET path = 'a.md' WHERE entry_id = '{empty}'"
    ));
    here.stop();
    here.passes(4);
    assert_eq!((here.sent(), here.lines()), (Vec::new(), Vec::new()));
    assert!(here.world.live(&empty));
    assert_eq!(here.files(), [("a.md".to_owned(), Vec::new())]);
}

/// "Remove it here" takes no file away that a row has come to speak of since.
#[test]
fn what_a_row_speaks_of_is_not_removed() {
    let here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.sql(
        "INSERT INTO held SELECT server, domain, drive, path, NULL, '\"stray\"', content_id, \
          size_bytes, mtime_ns, inode, NULL FROM seen",
    );
    assert_eq!(here.to_check(), ["a.md"]);
    assert_eq!(here.choose(None, HeldChoice::Theirs), 0);
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
}

/// A file that is to check is not taken by hand under another name either, also before a
/// pass has seen that name.
#[test]
fn a_renamed_held_file_is_not_sent_by_hand() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Half);
    here.passes(2);
    assert_eq!(here.to_check(), ["a.md"]);
    fs::rename(here.path("a.md"), here.path("b.md")).unwrap();
    let files = &here.dev.files;
    let put = files.put(&here.path("b.md"), &at("b.md"), &mut |_| {});
    assert!(matches!(
        put,
        Err(FilesError::Local(LocalRefusal::ToCheck { .. }))
    ));
    here.passes(3);
    assert_eq!(
        (here.to_check(), here.back()),
        (vec!["b.md".to_owned()], vec!["a.md".to_owned()])
    );
}

/// Nor in a later run of the system, in which the disk has another number, however the one
/// before ended: neither by hand nor by a pass, in its own drive or in another.
#[test]
fn a_held_file_is_known_in_a_later_run_wherever_it_was_moved() {
    for (in_order, to_other) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut here = Here::pinned(false);
        here.file("a.md", WHOLE);
        here.world.server.create_drive("owner", "other");
        here.dev._replica.pull();
        here.dev.files.subscribe_drives().unwrap();
        here.dev._replica.pull();
        let second = TempDir::new().unwrap();
        here.dev.files.set_folder("other", second.path()).unwrap();
        here.passes(2);
        here.cut("a.md", Left::Half);
        here.passes(3);
        assert_eq!(here.to_check(), ["a.md"]);
        if in_order {
            here.dev.files.end_whole(Duration::from_secs(30));
        }
        here.stop();
        here.passes(3);
        let moved = match to_other {
            true => second.path().join("b.md"),
            false => here.path("b.md"),
        };
        fs::rename(here.path("a.md"), &moved).unwrap();
        let to = match to_other {
            true => Target::Path {
                drive: "other".to_owned(),
                path: "b.md".to_owned(),
            },
            false => at("b.md"),
        };
        let put = here.dev.files.put(&moved, &to, &mut |_| {});
        let what = format!("in order {in_order}, to the other drive {to_other}: {put:?}");
        assert!(matches!(put, Err(FilesError::Local(_))), "{what}");
        here.passes(4);
        assert_eq!(
            live_with(&here.world, &WHOLE[..WHOLE.len() / 2]),
            0,
            "{what}"
        );
    }
}

/// The window sends files a person drags in by a way of its own: none that is to check, by
/// whatever path or name, and nothing of its bytes either.
#[cfg(unix)]
#[test]
fn the_window_uploads_nothing_that_is_to_check() {
    use crate::organise::{Collide, UploadOutcomeKind};
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Half);
    let aside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(here.folder.path(), aside.path().join("link")).unwrap();
    let half = cid(&WHOLE[..WHOLE.len() / 2]);
    let upload = |here: &Here, source: PathBuf| {
        let files = &here.dev.files;
        let writes = Some(crate::readonly::Writes::Open);
        let sources = [source.to_str().unwrap().to_owned()];
        for collide in [Collide::Replace, Collide::KeepBoth] {
            let plan = files.upload_plan(writes, DRIVE, "", &sources).unwrap();
            let ran = files
                .upload_run(plan, collide, &mut |_| {}, &|| false)
                .unwrap();
            let kinds: Vec<_> = ran.outcomes.iter().map(|one| one.kind).collect();
            assert_eq!(kinds, [UploadOutcomeKind::Refused], "{source:?}");
        }
        assert_eq!(here.world.store.object(&half), None);
    };
    for looked in [false, true] {
        assert_eq!(here.to_check().len(), usize::from(looked));
        upload(&here, here.path("a.md"));
        upload(&here, aside.path().join("link/a.md"));
        here.passes(3);
    }
    let moved = aside.path().join("moved out.md");
    fs::rename(here.path("a.md"), &moved).unwrap();
    upload(&here, moved);
    assert_eq!(
        (here.sent(), here.on_the_drive(&id)),
        (Vec::new(), Some(cid(WHOLE)))
    );
}

/// A choice for all is for what the card offers it for: "send mine" leaves alone what is on
/// its way as the drive's version, "use the drive's version" what the drive has none of, and
/// either is refused once the list is another than the person was asked about.
#[test]
fn a_choice_for_all_is_for_what_it_was_offered_for() {
    let mut here = Here::pinned(false);
    let first = here.file("a.md", b"the first text, long enough");
    let second = here.file("b.md", b"the second text, long enough");
    let third = here.file("c.md", b"the third text, long enough");
    here.passes(2);
    for name in ["a.md", "b.md", "c.md"] {
        fs::write(here.path(name), &here.read(name).unwrap()[..9]).unwrap();
    }
    here.stop();
    here.passes(2);
    fs::rename(here.path("c.md"), here.path("d.md")).unwrap();
    here.passes(2);
    assert_eq!(here.to_check(), ["a.md", "b.md", "d.md"]);
    let all = |here: &Here, choice, token: &str| {
        here.dev
            .files
            .choose_held(DRIVE, None, choice, Some(token))
            .unwrap()
    };
    let token = |here: &Here| {
        here.dev
            .files
            .held_files(DRIVE)
            .unwrap()
            .unwrap()
            .choice_token
    };
    let before = token(&here);
    assert_eq!(
        (
            all(&here, HeldChoice::Mine, "sha256:stale"),
            all(&here, HeldChoice::Theirs, "sha256:other")
        ),
        (0, 0)
    );
    // The drive's version of one is chosen, and cannot come yet.
    here.space.store(1, Ordering::SeqCst);
    assert_eq!(here.choose(Some("a.md"), HeldChoice::Theirs), 1);
    here.passes(2);
    assert_eq!(all(&here, HeldChoice::Theirs, &before), 0, "stale token");
    let after_a = token(&here);
    assert_eq!(
        all(&here, HeldChoice::Theirs, &after_a),
        1,
        "not the one with another name"
    );
    assert_eq!(here.to_check(), ["d.md"]);
    let after_b = token(&here);
    assert_eq!(
        all(&here, HeldChoice::Mine, &after_b),
        1,
        "not those on their way"
    );
    here.space.store(u64::MAX, Ordering::SeqCst);
    here.passes(5);
    let texts = [&first, &second, &third].map(|id| here.on_the_drive(id));
    let whole = ["first", "second", "third"];
    let whole = whole.map(|text| Some(cid(format!("the {text} text, long enough").as_bytes())));
    assert_eq!(texts, whole);
    assert_eq!(
        here.read("a.md").as_deref(),
        Some(&b"the first text, long enough"[..])
    );
    assert_eq!(
        (here.to_check(), live_with(&here.world, b"the third")),
        (Vec::new(), 1)
    );
}

/// What leaves this device goes through [`Files::deliver`], and the bytes of a file only
/// where [`Files::may_leave`], or what it is made of, was asked before. Whoever adds a way
/// asks there first, and counts it here.
#[test]
fn every_way_out_is_known() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut left, mut found) = (vec![src.clone()], BTreeMap::new());
    while let Some(dir) = left.pop() {
        for item in fs::read_dir(dir).unwrap().flatten() {
            let (path, name) = (item.path(), item.file_name().into_string().unwrap());
            if path.is_dir() {
                left.push(path);
            } else if name.ends_with(".rs") && !path.to_string_lossy().contains("test") {
                let text = fs::read_to_string(&path).unwrap();
                let ways = [
                    ".remote_command(",
                    ".stage_put(",
                    ".upload_proposal(",
                    ".upload(",
                ];
                let count: usize = ways.map(|way| text.matches(way).count()).iter().sum();
                if count > 0 {
                    let name = path
                        .strip_prefix(&src)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned();
                    found.insert(name, count);
                }
            }
        }
    }
    let known = [
        ("command.rs", 1),
        // Typed text and the server's, never a folder's file.
        ("live_editor.rs", 4),
        ("mirror.rs", 1),
        // Test-only Replica wrappers inside #[cfg(test)].
        ("module.rs", 5),
        // Of the memory and the views, no drive's.
        ("module/live_view.rs", 1),
        ("module/memory.rs", 2),
        ("put.rs", 2),
        ("review.rs", 1),
    ];
    let known: BTreeMap<_, _> = known.map(|(name, count)| (name.to_owned(), count)).into();
    assert_eq!(found, known);
}

/// A folder that cannot be listed holds up nothing else, and what is in it is looked at once
/// it can be.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_listed_is_looked_into_later() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    fs::create_dir(here.path("shut")).unwrap();
    fs::write(here.path("shut/copy.md"), WHOLE).unwrap();
    fs::write(here.path("new.md"), b"nobody has this").unwrap();
    let rights = |mode| fs::set_permissions(here.path("shut"), fs::Permissions::from_mode(mode));
    rights(0o000).unwrap();
    here.stop();
    here.passes(4);
    assert_eq!(live_with(&here.world, b"nobody has this"), 1);
    let unread: Vec<_> = here
        .lines()
        .into_iter()
        .map(|line| (line.path, line.why))
        .collect();
    assert_eq!(unread, [("shut".to_owned(), HeldWhy::Unread)]);
    fs::set_permissions(here.path("shut"), fs::Permissions::from_mode(0o755)).unwrap();
    here.passes(4);
    assert_eq!(here.to_check(), ["shut/copy.md"]);
    assert_eq!(live_with(&here.world, WHOLE), 1);
}

/// A program that runs no passes looks at all of it itself, before it sends something, and
/// sends nothing of what lies in the folder.
#[test]
fn a_program_without_passes_looks_by_itself() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    let moved = here.file("b.md", b"b");
    here.passes(2);
    fs::write(here.path("copy.md"), b"b").unwrap();
    fs::write(here.path("mine.md"), b"nobody has this").unwrap();
    here.cut("a.md", Left::Half);
    let aside = TempDir::new().unwrap();
    let elsewhere = aside.path().join("new.md");
    fs::write(&elsewhere, b"by hand").unwrap();
    here.offline(true);
    let alone = here.opened().without_passes();
    let put = |files: &Files| files.put(&elsewhere, &at("new.md"), &mut |_| {}).unwrap();
    assert_eq!(put(&alone).outcome, crate::PutOutcome::Queued);
    assert_eq!(here.sent(), Vec::new());
    here.offline(false);
    here.dev._replica.pull();
    let alone = here.opened().without_passes();
    assert_eq!(alone.flush().unwrap().len(), 1);
    let to = Change::Move {
        target: at("b.md"),
        to: at("c.md"),
    };
    alone.change_now(&to, None).unwrap();
    assert_eq!(here.world.server.entry(&moved).unwrap().name, "c.md");
    assert_eq!(live_with(&here.world, b"by hand"), 1);
    assert_eq!(live_with(&here.world, b"nobody has this"), 0);
    assert_eq!(here.to_check(), ["a.md", "copy.md"]);
    assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)));
}

/// A person saves a file while the look is under way: it is theirs, and goes up.
#[test]
fn a_file_saved_during_the_look_is_theirs() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.stop();
    let path = here.path("a.md");
    here.dev.files.seam.found = Some(once(move |_| save_by_rename(&path, b"my text")));
    here.pass();
    here.dev.files.seam.found = None;
    here.passes(3);
    assert_eq!(here.lines(), Vec::new());
    assert_eq!(here.on_the_drive(&id), Some(cid(b"my text")));
}

/// The look goes on as soon as the server is there, and not with the next pass that comes by.
#[test]
fn a_pass_is_due_once_the_server_is_there() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    let due = |here: &mut Here, there| here.wb.note_the_server(there);
    assert!(
        !due(&mut here, false) && !due(&mut here, true),
        "no stop, no look"
    );
    here.stop();
    here.offline(true);
    assert!(!due(&mut here, false));
    here.pass();
    assert!(here.wb.awaits_the_server() && !due(&mut here, false));
    here.offline(false);
    assert!(due(&mut here, true) && !due(&mut here, true), "once");
    here.passes(2);
    assert!(!here.wb.awaits_the_server() && here.lines().is_empty());
    assert!(!due(&mut here, false) && !due(&mut here, true));
}

/// What was written since the system started counts as a person's, but only by a clock that
/// can be believed: one that says it started before the last time known from before the stop
/// is wrong, and a time that has not come yet says nothing.
#[test]
fn a_time_counts_only_by_a_clock_that_can_be_believed() {
    use crate::local::boot::seam::STARTED;
    let now = || {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap();
        i128::try_from(now.as_nanos()).unwrap()
    };
    const HOUR: i128 = 3_600_000_000_000;
    for case in ["since", "a clock behind", "a time ahead"] {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.stop();
        fs::write(here.path("a.md"), b"half").unwrap();
        match case {
            // As if the file was from before the stop, and the clock came up behind.
            "a clock behind" => STARTED.with(|at| at.set(Some(now() - HOUR))),
            "a time ahead" => {
                let ahead = std::time::SystemTime::now() + Duration::from_secs(3_600);
                let file = fs::File::options().write(true).open(here.path("a.md"));
                file.unwrap().set_modified(ahead).unwrap();
            }
            _ => {}
        }
        here.passes(5);
        let (sent, held) = match case {
            "since" => (Some(cid(b"half")), 0),
            _ => (Some(cid(WHOLE)), 1),
        };
        assert_eq!(here.on_the_drive(&id), sent, "{case}");
        assert_eq!(here.to_check().len(), held, "{case}");
    }
}

/// The copy went in, and the drive's version cannot come yet: the line stays with the reason,
/// no second copy is made, and it comes when it can.
#[test]
fn a_choice_stays_on_the_list_until_the_drives_version_is_here() {
    for pinned in [false, true] {
        let mut here = if pinned {
            Here::pinned(false)
        } else {
            Here::new(false)
        };
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.cut("a.md", Left::Other(b"nobody else has this"));
        here.passes(2);
        here.space.store(1, Ordering::SeqCst);
        assert_eq!(here.choose(None, HeldChoice::Theirs), 1);
        here.passes(4);
        let lines = here.lines();
        // The copy already went in and left the path vacant: only the drive's version is missing
        // now, with the space error shown and no "send mine" offered for an absent file.
        assert_eq!(
            (lines.len(), lines[0].why),
            (1, HeldWhy::Missing),
            "pinned {pinned}"
        );
        assert_ne!(
            lines[0].sentence,
            "Missing. It is fetched when the drive can be reached."
        );
        assert_eq!(
            here.dev.files.held_files(DRIVE).unwrap().unwrap().missing,
            1
        );
        assert_eq!(
            live_with(&here.world, b"nobody else has this"),
            1,
            "pinned {pinned}"
        );
        here.space.store(u64::MAX, Ordering::SeqCst);
        here.passes(2);
        assert_eq!(
            (here.lines(), here.read("a.md").as_deref()),
            (Vec::new(), Some(WHOLE))
        );
        assert_eq!(
            live_with(&here.world, b"nobody else has this"),
            1,
            "pinned {pinned}"
        );
        assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)));
    }
}

/// Empty files no row knows, and a folder where a fetch was cut off, go when a person says so.
#[test]
fn what_is_empty_and_unknown_is_to_check() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    fs::write(here.path("empty.md"), b"").unwrap();
    fs::create_dir(here.path("bare")).unwrap();
    let part = format!("bare/.keeper.{}.tmp.part", ulid::Ulid::new());
    fs::write(here.path(&part), b"half").unwrap();
    here.stop();
    here.passes(3);
    assert_eq!(
        (here.to_check(), here.sent()),
        (vec!["bare".to_owned(), "empty.md".to_owned()], Vec::new())
    );
    assert_eq!(here.choose(None, HeldChoice::Theirs), 2);
    here.passes(2);
    assert_eq!((here.lines(), here.sent()), (Vec::new(), Vec::new()));
    assert!(!here.path("empty.md").exists() && !here.path("bare").exists());
}

/// Somebody saves an empty file while keeper looks at it: their text goes up.
#[test]
fn a_file_saved_while_an_empty_one_is_looked_at_is_theirs() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.cut("a.md", Left::Empty);
    let path = here.path("a.md");
    here.dev.files.seam.aside = Some(once(move |_| fs::write(&path, b"my text").unwrap()));
    here.pass();
    here.dev.files.seam.aside = None;
    here.passes(4);
    assert_eq!(here.on_the_drive(&id), Some(cid(b"my text")));
    // One that a program has open is nobody's to take away.
    here.cut("a.md", Left::Empty);
    here.open.lock().unwrap().push(here.path("a.md"));
    here.passes(3);
    assert_eq!(
        (here.read("a.md"), here.to_check().len()),
        (Some(Vec::new()), 1)
    );
}

/// A desktop hides what some program has open: an empty file from before the start comes
/// back by itself all the same, one written since is to check, and neither makes a copy.
#[test]
fn an_empty_file_comes_back_where_open_files_are_hidden() {
    let now = || {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        i128::try_from(now.unwrap().as_nanos()).unwrap()
    };
    for started_after in [true, false] {
        let mut here = Here::pinned(true);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        fs::write(here.path("a.md"), b"").unwrap();
        let started = if started_after {
            now() + 1_000_000_000
        } else {
            0
        };
        here.stop();
        crate::local::boot::seam::STARTED.with(|at| at.set(Some(started)));
        here.passes(3);
        assert_eq!(here.back().len(), usize::from(started_after));
        assert_eq!(here.to_check().len(), usize::from(!started_after));
        here.choose(None, HeldChoice::Theirs);
        here.passes(3);
        assert_eq!(here.files(), [("a.md".to_owned(), WHOLE.to_vec())]);
        assert_eq!(
            (here.sent(), here.on_the_drive(&id)),
            (Vec::new(), Some(cid(WHOLE)))
        );
    }
}

/// Behind a program that serves the volume nothing proves that all is on the disk: no
/// note is made there.
#[test]
fn no_note_is_made_where_a_volume_cannot_prove_it() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    crate::folder::seam::SERVED.with(|served| served.set(true));
    here.dev.files.end_whole(Duration::from_secs(30));
    crate::folder::seam::SERVED.with(|served| served.set(false));
    here.cut("a.md", Left::Nothing);
    here.passes(2);
    assert_eq!(
        (here.back().len(), here.on_the_drive(&id)),
        (1, Some(cid(WHOLE)))
    );
}

/// The first look at many files after a stop: `HELD_FILES` of them (`-- --ignored`).
#[test]
#[ignore = "measures"]
fn measure_the_first_look() {
    let many = std::env::var("HELD_FILES").map_or(1_000, |many| many.parse().unwrap());
    let mut here = Here::new(false);
    for n in 0..many {
        here.file(&format!("{n}.md"), format!("text {n}").as_bytes());
    }
    here.passes(2);
    let time = |here: &mut Here| {
        let started = std::time::Instant::now();
        here.pass();
        started.elapsed()
    };
    let always = time(&mut here);
    println!("{many} files: a pass as always {always:?}");
    for (what, lately) in [("none written lately", Some(i128::MAX)), ("all read", None)] {
        crate::local::boot::seam::LATELY.with(|at| at.set(lately));
        here.stop();
        let opened = std::time::Instant::now();
        drop(here.opened());
        let (opened, first, next) = (opened.elapsed(), time(&mut here), time(&mut here));
        println!("{what}: opened in {opened:?}, the first pass {first:?}, the next {next:?}");
    }
    assert_eq!(here.lines(), Vec::new());
}

/// As after a start the round and the pass write the store at once, each with a handle of its
/// own: one waits for the other, and neither fails because the other was quicker.
#[test]
fn a_look_and_a_round_write_the_store_at_once() {
    let mut here = Here::pinned(false);
    let (_, id) = here.file_in("box", "a.md", WHOLE);
    here.passes(2);
    let other = here.opened();
    let store = &here.dev.files.local;
    let bound = store.folder_generation(DRIVE).unwrap().unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let place = [("another".to_owned(), "another".to_owned())];
            while !done.load(Ordering::SeqCst) {
                other.local.set_folder_places("other", &place).unwrap();
                std::thread::sleep(Duration::from_micros(100));
            }
        });
        let failed = (0..200).find_map(|turn| {
            let ways = [("box", "there"), ("there", "box")];
            let (from, to) = ways[turn % 2];
            let looked = &[id.as_str()];
            let looked = store.looked_at_in(DRIVE, &bound, &[], looked, &[], &[], &[], &[], &[]);
            let walked = store.finish_walk(DRIVE, &bound, &[], &[], true);
            let carried = store.carry_below(DRIVE, from, to, &bound);
            let mut all = [looked, walked, carried].into_iter();
            all.find_map(Result::err)
        });
        done.store(true, Ordering::SeqCst);
        assert!(failed.is_none(), "{failed:?}");
    });
}
