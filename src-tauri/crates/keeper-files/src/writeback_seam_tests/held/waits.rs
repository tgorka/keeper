//! A save that waits to be sent, and a stop of the system: the one keeps the folder's file back
//! until it is over, the other holds a file that may be damaged until a person chose. What was
//! saved last is shown, each text is sent once and stands on the drive in the end, and neither
//! waits for the other for good.

use super::*;
use crate::put::PutReport;
use crate::unsent::NotShown;
use crate::Relies;

const MINUTE: i64 = 60_000;
/// What the drive and the folder have before anything is saved.
const BEFORE: &[u8] = b"the text the drive has, long enough for two halves";
const FROM_THE_MAP: &[u8] = b"what was saved from the map while nobody took it";
const IN_THE_FOLDER: &[u8] = b"what a program saved in the folder, two halves long";

/// Where the person saved before the stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Saved {
    Map,
    Folder,
    /// The folder's file is written after the map's save, by somebody who has not seen it.
    MapThenFolder,
    /// The map's save is made from the one in the folder.
    FolderThenMap,
}

/// Why it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waits {
    Offline,
    /// The server refuses it without deciding about it; its bytes are in the store.
    Refused,
}

/// What the stop leaves of the folder's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Torn {
    Not,
    Half,
    /// Nothing but zeros, under the size and the time it had.
    Zeros,
    Missing,
}

impl Here {
    /// `a.md` as the drive has it, here and opened once.
    fn opened_once(&mut self) -> String {
        let id = self.file("a.md", BEFORE);
        self.passes(2);
        let files = &self.dev.files;
        files
            .get_newest(&Target::Entry(id.clone()), &mut |_| {})
            .expect("it opens");
        id
    }

    /// `bytes` saved from the map, made from what the map was shown.
    fn save_from_the_map(&self, id: &str, bytes: &[u8]) -> PutReport {
        let files = &self.dev.files;
        let shown = files.get_newest(&Target::Entry(id.to_owned()), &mut |_| {});
        let unsent = shown.expect("it opens").unsent.map(|one| one.content_id);
        let relies = unsent.as_deref().map_or(Relies::Nothing, Relies::Bytes);
        let file = files.stage_bytes(bytes).unwrap();
        files
            .put_relying(
                &file,
                &Target::Entry(id.to_owned()),
                relies,
                (true, false),
                &mut |_| {},
            )
            .expect("it is kept")
            .expect("it is no program's")
    }

    /// The text a window shows of the file, read as `keeper-file://` reads it.
    fn shown(&self, id: &str) -> (Vec<u8>, Option<String>) {
        let cached = self.dev.files.cached_file(DOMAIN, id).expect("it opens");
        (fs::read(cached.file).unwrap(), cached.not_shown)
    }

    fn refuses(&self, refuses: bool) {
        match refuses {
            true => (self.world.server)
                .break_validator(|params| params.to_string().contains("content_id")),
            false => self.world.server.mend_validator(),
        }
    }

    fn tear(&mut self, name: &str, torn: Torn) {
        let (path, was) = (self.path(name), self.read(name).unwrap());
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        match torn {
            Torn::Not => {}
            Torn::Half => fs::write(&path, &was[..was.len() / 2]).unwrap(),
            Torn::Zeros => fs::write(&path, vec![0; was.len()]).unwrap(),
            Torn::Missing => fs::remove_file(&path).unwrap(),
        }
        if torn == Torn::Zeros {
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        }
        self.stop();
    }

    /// Until nothing is left to do, however long that is.
    fn go_on(&mut self) {
        for _ in 0..6 {
            self.pass();
            self.clock.fetch_add(60 * MINUTE, Ordering::SeqCst);
        }
    }

    /// How often `bytes` became the content of a file of the drive.
    fn times_sent(&self, bytes: &[u8]) -> usize {
        let (cid, events) = (cid(bytes), self.world.server.events());
        let ops = events[self.events..].iter().flat_map(|(_, ops)| ops);
        ops.filter(|op| op.after_content_id.as_ref() == Some(&cid))
            .count()
    }

    /// The live files that `a.md` came to: itself and the copies beside it.
    fn of_a(&self) -> Vec<(String, Option<String>)> {
        let mut found: Vec<_> = (self.world.server.entries().into_iter())
            .filter(|one| one.lifecycle == Lifecycle::Live && one.name.starts_with('a'))
            .filter(|one| one.content_id.is_some())
            .map(|one| (one.name, one.content_id))
            .collect();
        found.sort();
        found
    }
}

fn a_stop_while_a_save_waits(saved: Saved, waits: Waits) {
    let choices = [HeldChoice::Mine, HeldChoice::Theirs];
    for torn in [Torn::Not, Torn::Half, Torn::Zeros, Torn::Missing] {
        for choice in choices {
            let what = format!("{saved:?}, {waits:?}, {torn:?}, {choice:?}");
            let mut here = Here::pinned(false);
            let id = here.opened_once();
            let other = here.file("b.md", b"another file");
            here.passes(2);
            match waits {
                Waits::Offline => here.offline(true),
                Waits::Refused => here.refuses(true),
            }
            let folder = |here: &mut Here| {
                fs::write(here.path("a.md"), IN_THE_FOLDER).unwrap();
                here.passes(2);
            };
            match saved {
                Saved::Map => drop(here.save_from_the_map(&id, FROM_THE_MAP)),
                Saved::Folder => folder(&mut here),
                Saved::MapThenFolder => {
                    here.save_from_the_map(&id, FROM_THE_MAP);
                    folder(&mut here);
                }
                Saved::FolderThenMap => {
                    folder(&mut here);
                    here.save_from_the_map(&id, FROM_THE_MAP);
                }
            }
            here.passes(1);
            let (in_map, in_folder) = (saved != Saved::Folder, saved != Saved::Map);
            // Of a save that was refused the store has the bytes already.
            let is_stored = waits == Waits::Refused;
            let lay = here.read("a.md").unwrap();
            here.tear("a.md", torn);
            here.offline(waits == Waits::Offline);
            here.passes(2);

            // Whatever lies in the folder, the map shows what was saved last and is whole.
            // Where nobody here has that any more, it is the drive's, and what is not shown is told.
            // A save the server refused for good is a copy of its own by the time the folder's
            // file is sent, and that one takes the place.
            let is_the_folders =
                saved == Saved::Folder || saved == Saved::MapThenFolder && is_stored;
            let last = match torn {
                _ if !is_the_folders => (FROM_THE_MAP, None),
                Torn::Not => (IN_THE_FOLDER, None),
                _ if is_stored => (BEFORE, Some(NotShown::Waits)),
                _ => (BEFORE, Some(NotShown::Lost)),
            };
            let (shown, why) = here.shown(&id);
            let told = last.1.map(|why| why.word().to_owned());
            assert_eq!(
                (&shown[..], why),
                (last.0, told),
                "{what}: shown while it waits"
            );
            assert_eq!(here.times_sent(FROM_THE_MAP), 0, "{what}");

            // The server is there again. The map's save does not wait for the held file, nor
            // the others for either.
            here.offline(false);
            here.refuses(false);
            fs::write(here.path("b.md"), b"saved since").unwrap();
            here.go_on();
            if in_map {
                assert_eq!(live_with(&here.world, FROM_THE_MAP), 1, "{what}: no choice");
            }
            assert_eq!(here.on_the_drive(&other), Some(cid(b"saved since")));

            here.choose(None, choice);
            here.go_on();
            let files = here.of_a();
            assert_eq!(here.to_check(), Vec::<String>::new(), "{what}");
            assert_eq!(here.queue_len(), 0, "{what}: {files:?}");
            // No text stands there twice; and what the stop left of one is one of its own where
            // the person keeps it beside the drive's.
            let is_remainder_kept = choice == HeldChoice::Theirs
                && matches!(torn, Torn::Half | Torn::Zeros)
                && saved == Saved::MapThenFolder
                && is_stored;
            let most = 2 + usize::from(is_remainder_kept);
            assert!(files.len() <= most, "{what}: {files:?}");
            let texts: std::collections::HashSet<_> = files.iter().map(|(_, text)| text).collect();
            assert_eq!(texts.len(), files.len(), "{what}: {files:?}");
            let mut wanted = vec![];
            wanted.extend(in_map.then_some(FROM_THE_MAP));
            // The map's save has what it was made from; else it stands by itself.
            if in_folder && saved != Saved::FolderThenMap && (torn == Torn::Not || is_stored) {
                wanted.push(IN_THE_FOLDER);
            }
            for text in &wanted {
                // Of what the store had, the person may put the damaged one in its place after it
                // has arrived: then it is the version before.
                let is_a_version = choice == HeldChoice::Mine
                    && *text == IN_THE_FOLDER
                    && torn != Torn::Not
                    && here.times_sent(text) == 1;
                let is_there = live_with(&here.world, text) == 1 || is_a_version;
                assert!(is_there, "{what}: {files:?}");
            }
            // What was sent of `a.md`, each text once, and never a deletion.
            let sent = here.sent();
            assert!(
                sent.iter().all(|(op, _)| op != "Delete"),
                "{what}: {sent:?}"
            );
            let left = here.read("a.md");
            for text in [FROM_THE_MAP, IN_THE_FOLDER, &lay, b"saved since"] {
                assert!(here.times_sent(text) <= 1, "{what}: {sent:?}");
            }
            assert!(left.is_some(), "{what}: the file is there");

            // At rest.
            let commands = here.world.server.commands();
            here.go_on();
            assert_eq!(here.world.server.commands(), commands, "{what}: at rest");
            assert_eq!(here.of_a(), files, "{what}");
        }
    }
}

impl Here {
    fn queue_len(&self) -> usize {
        self.dev.files.pending().unwrap().len()
    }
}

macro_rules! a_save_waits_and_the_system_stops {
    ($($cell:ident: $saved:ident, $waits:ident;)*) => {
        $(#[test] fn $cell() { a_stop_while_a_save_waits(Saved::$saved, Waits::$waits); })*
    };
}

a_save_waits_and_the_system_stops! {
    of_the_map_offline: Map, Offline;
    of_the_map_refused: Map, Refused;
    of_the_folder_offline: Folder, Offline;
    of_the_folder_refused: Folder, Refused;
    of_the_map_and_then_the_folder_offline: MapThenFolder, Offline;
    of_the_map_and_then_the_folder_refused: MapThenFolder, Refused;
    of_the_folder_and_then_the_map_offline: FolderThenMap, Offline;
    of_the_folder_and_then_the_map_refused: FolderThenMap, Refused;
}

/// Of a held file whose save keeps failing the card says both: that it is to be checked, and that
/// a save of it does not get through.
#[test]
fn the_card_names_the_file_to_check_and_its_save_that_fails() {
    let mut here = Here::pinned(false);
    let id = here.opened_once();
    here.refuses(true);
    here.save_from_the_map(&id, FROM_THE_MAP);
    here.tear("a.md", Torn::Half);
    here.go_on();
    let report = here.pass();
    let lines = &report.drive(DRIVE).unwrap().problems;
    let of_a: Vec<_> = lines.iter().filter(|line| line.path == "a.md").collect();
    assert_eq!(of_a.len(), 1, "{lines:?}");
    assert_eq!(of_a[0].problem, WriteBackProblem::Failed);
    assert_eq!(here.to_check(), ["a.md"]);
    let card = here.dev.files.drive_card(DRIVE).unwrap();
    assert_eq!(card.held.expect("held").to_check, 1);
    // The one going through takes its line and leaves the other's.
    here.refuses(false);
    here.go_on();
    let report = here.pass();
    assert_eq!(report.drive(DRIVE).unwrap().problems, Vec::new());
    assert_eq!(here.to_check(), ["a.md"]);
    assert_eq!(live_with(&here.world, FROM_THE_MAP), 1);
}

/// The store has a save the server does not decide about, and after a stop nothing in the folder
/// has it. What the person writes on in it has it too: one file in the end. What somebody else
/// writes in the folder has not, and then it is kept beside that.
#[test]
fn what_is_written_on_in_a_waiting_save_needs_no_copy_of_it() {
    for in_the_folder in [false, true] {
        let what = format!("written in the folder: {in_the_folder}");
        let mut here = Here::pinned(false);
        let id = here.opened_once();
        here.refuses(true);
        here.save_from_the_map(&id, FROM_THE_MAP);
        here.passes(1);
        here.stop();
        here.passes(3);
        let on: &[u8] = b"what was saved from the map, and written on in";
        match in_the_folder {
            false => drop(here.save_from_the_map(&id, on)),
            true => fs::write(here.path("a.md"), on).unwrap(),
        }
        here.passes(2);
        here.refuses(false);
        here.go_on();
        let files = here.of_a();
        assert_eq!(live_with(&here.world, on), 1, "{what}: {files:?}");
        let beside = live_with(&here.world, FROM_THE_MAP);
        assert_eq!(beside, usize::from(in_the_folder), "{what}: {files:?}");
        assert_eq!(files.len(), 1 + beside, "{what}: {files:?}");
        assert_eq!(here.queue_len(), 0, "{what}");
    }
}

/// The last save is lost with the file it was to be sent from, and the one before it is not: that
/// one opens, and is told not to be the last. What is made from it goes on from there.
#[test]
fn where_the_last_save_is_lost_the_one_before_it_opens() {
    let mut here = Here::pinned(false);
    let id = here.opened_once();
    here.refuses(true);
    here.save_from_the_map(&id, FROM_THE_MAP);
    here.offline(true);
    let elsewhere = TempDir::new().unwrap();
    let file = elsewhere.path().join("made.md");
    fs::write(&file, IN_THE_FOLDER).unwrap();
    let first = cid(FROM_THE_MAP);
    let files = &here.dev.files;
    let target = Target::Entry(id.clone());
    let relies = Relies::Bytes(&first);
    let put = files.put_relying(&file, &target, relies, (false, true), &mut |_| {});
    assert!(put.expect("queued").is_some());
    assert_eq!(here.shown(&id), (IN_THE_FOLDER.to_vec(), None));
    fs::write(&file, &IN_THE_FOLDER[..9]).unwrap();
    here.stop();
    here.offline(true);
    let lost = Some("lost".to_owned());
    assert_eq!(here.shown(&id), (FROM_THE_MAP.to_vec(), lost));
    let on: &[u8] = b"and written on in it";
    here.save_from_the_map(&id, on);
    assert_eq!(here.shown(&id), (on.to_vec(), None));
    here.offline(false);
    here.refuses(false);
    here.go_on();
    let files = here.of_a();
    assert_eq!((files.len(), here.queue_len()), (1, 0), "{files:?}");
    assert_eq!(here.on_the_drive(&id), Some(cid(on)));
}

/// A file goes from the folder while a save of it waits: no deletion goes out, before the stop,
/// after it, or with the row of the file gone. The save arrives, and the file is there again.
#[test]
fn a_file_deleted_while_a_save_of_it_waits_comes_back_with_it() {
    for (waits, after) in [
        (Waits::Offline, false),
        (Waits::Offline, true),
        (Waits::Refused, false),
        (Waits::Refused, true),
    ] {
        let what = format!("{waits:?}, deleted after the stop: {after}");
        let mut here = Here::pinned(false);
        let id = here.opened_once();
        match waits {
            Waits::Offline => here.offline(true),
            Waits::Refused => here.refuses(true),
        }
        here.save_from_the_map(&id, FROM_THE_MAP);
        here.passes(1);
        if !after {
            fs::remove_file(here.path("a.md")).unwrap();
        }
        here.stop();
        here.offline(waits == Waits::Offline);
        if after {
            here.passes(1);
            fs::remove_file(here.path("a.md")).unwrap();
        }
        here.passes(3);
        assert_eq!(here.shown(&id), (FROM_THE_MAP.to_vec(), None), "{what}");
        here.offline(false);
        here.refuses(false);
        here.go_on();
        let sent = here.sent();
        assert!(
            sent.iter().all(|(op, _)| op != "Delete"),
            "{what}: {sent:?}"
        );
        assert_eq!(here.on_the_drive(&id), Some(cid(FROM_THE_MAP)), "{what}");
        assert_eq!(here.of_a().len(), 1, "{what}");
        assert_eq!(here.queue_len(), 0, "{what}");
        assert_eq!(here.read("a.md").as_deref(), Some(FROM_THE_MAP), "{what}");
    }
}

/// The folder is named through a link, and the queue names the file itself: its next save is one
/// of the same file all the same, and waits for none.
#[cfg(unix)]
#[test]
fn a_folder_named_through_a_link_waits_for_no_save_of_its_own() {
    let mut here = Here::pinned(false);
    let link = here.dev._state.path().with_extension("link");
    std::os::unix::fs::symlink(here.folder.path(), &link).unwrap();
    here.dev.files.set_folder(DRIVE, &link).unwrap();
    here.passes(1);
    here.offline(true);
    for text in ["first", "second", "third"] {
        fs::write(here.path("new.md"), text).unwrap();
        let report = {
            here.passes(1);
            here.pass()
        };
        let lines = &report.drive(DRIVE).unwrap().problems;
        let waits_for_a_save = |line: &crate::writeback::WriteBackProblemVm| {
            line.problem == WriteBackProblem::AfterASave
        };
        assert!(!lines.iter().any(waits_for_a_save), "{text}: {lines:?}");
    }
    here.offline(false);
    here.go_on();
    assert_eq!(live_with(&here.world, b"third"), 1);
    assert_eq!((live_with(&here.world, b"first"), here.queue_len()), (0, 0));
    fs::remove_file(link).unwrap();
}

/// The server goes on refusing the map's save, and nothing else: a choice for the held file is
/// done all the same, and both the save and the rest of the drive are as they were.
#[test]
fn a_choice_waits_for_no_save_the_server_goes_on_refusing() {
    for saved in [Saved::Map, Saved::MapThenFolder] {
        for choice in [HeldChoice::Mine, HeldChoice::Theirs] {
            let what = format!("{saved:?}, {choice:?}");
            let mut here = Here::pinned(false);
            let id = here.opened_once();
            let map = cid(FROM_THE_MAP);
            let breaks = move |params: &serde_json::Value| params.to_string().contains(&map);
            here.world.server.break_validator(breaks);
            here.save_from_the_map(&id, FROM_THE_MAP);
            here.passes(2);
            if saved == Saved::MapThenFolder {
                fs::write(here.path("a.md"), IN_THE_FOLDER).unwrap();
                here.go_on();
                assert_eq!(here.on_the_drive(&id), Some(cid(IN_THE_FOLDER)), "{what}");
            }
            let lay = here.read("a.md").unwrap();
            here.tear("a.md", Torn::Half);
            here.passes(3);
            assert_eq!(here.to_check(), ["a.md"], "{what}");
            here.choose(None, choice);
            here.go_on();
            let files = here.of_a();
            assert_eq!(here.to_check(), Vec::<String>::new(), "{what}: {files:?}");
            assert_eq!(here.lines(), Vec::new(), "{what}: {files:?}");
            let half = &lay[..lay.len() / 2];
            assert_eq!(live_with(&here.world, half), 1, "{what}: {files:?}");
            let left = here.read("a.md");
            let now = if choice == HeldChoice::Mine {
                half
            } else {
                &lay[..]
            };
            assert_eq!(left.as_deref(), Some(now), "{what}");
            // Its own is not over: it waits, once, until the server takes it.
            assert!(here.put_of(FROM_THE_MAP).is_some(), "{what}");
            assert_eq!(here.queue_len(), 1, "{what}");
            here.world.server.mend_validator();
            here.go_on();
            let files = here.of_a();
            assert_eq!(live_with(&here.world, FROM_THE_MAP), 1, "{what}: {files:?}");
            assert_eq!(live_with(&here.world, half), 1, "{what}: {files:?}");
            assert_eq!(here.queue_len(), 0, "{what}: {files:?}");
        }
    }
}

/// What this thread has read so far, of any file.
#[cfg(target_os = "linux")]
fn read_so_far() -> u64 {
    let io = fs::read_to_string("/proc/thread-self/io").unwrap();
    let read = io.lines().find_map(|line| line.strip_prefix("rchar: "));
    read.unwrap().parse().unwrap()
}

/// A large file that waits is read twice for each time it is tried, to see that it is what was
/// queued and by whoever sends it, and not once more for every question that is asked of it.
#[cfg(target_os = "linux")]
#[test]
fn a_large_file_that_waits_is_read_no_more_than_twice_for_each_try() {
    const LARGE: usize = 4 << 20;
    let mut here = Here::pinned(false);
    here.file("a.bin", b"before");
    here.passes(2);
    here.offline(true);
    fs::write(here.path("a.bin"), vec![b'b'; LARGE]).unwrap();
    here.passes(2);
    assert_eq!(here.queue_len(), 1);
    let before = read_so_far();
    for _ in 0..4 {
        here.dev.files.flush().unwrap();
    }
    let times = (read_so_far() - before) as f64 / LARGE as f64;
    assert!(times < 8.5, "read {times} times in four tries");
}
