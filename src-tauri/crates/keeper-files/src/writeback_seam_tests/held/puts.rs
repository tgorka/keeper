//! What waits in the queue while the files here are looked at after a stop: a put the server
//! refused without deciding about it keeps its request and its pause, no put goes before the
//! look is over, and what is cleaned away of the one is never what the other goes by.

use super::*;
use crate::queue::{Pending, PendingBody, PendingOp};
use std::sync::Mutex;

const MINUTE: i64 = 60_000;
/// What the person saved last, and the server does not decide about.
const MINE: &[u8] = b"what the person saved last, long enough to have two halves";

type Asked = Arc<Mutex<Vec<(String, String)>>>;

impl Here {
    fn queue(&self) -> Vec<Pending> {
        self.dev.files.pending().unwrap()
    }

    fn queue_file(&self) -> PathBuf {
        self.dev._state.path().join("files-queue.json")
    }

    /// The queue as another keeper, or a stop, left it.
    fn save_queue(&self, puts: &[Pending]) {
        crate::queue::Queue::new(self.queue_file())
            .save(puts)
            .unwrap();
    }

    pub(super) fn put_of(&self, bytes: &[u8]) -> Option<Pending> {
        let content = cid(bytes);
        self.queue()
            .into_iter()
            .find(|put| put.content_id == content)
    }

    fn later(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    /// `(request, content)` of every put that comes to the server's door from now on.
    fn at_the_door(&self) -> Asked {
        let asked = Asked::default();
        let noted = Arc::clone(&asked);
        self.dev._replica.at_the_door(move |operation, params| {
            if operation == "files.put" {
                let text =
                    |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
                noted.lock().unwrap().push((
                    text(&params["request_id"]),
                    text(&params["payload"]["operation"]["content_id"]),
                ));
            }
            None
        });
        asked
    }

    /// `name` saved with `bytes`, which the server refuses without deciding about them.
    fn refused(&mut self, name: &str, bytes: &[u8]) -> Pending {
        let content = cid(bytes);
        self.world
            .server
            .break_validator(move |params| params.to_string().contains(&content));
        fs::write(self.path(name), bytes).unwrap();
        self.passes(2);
        let put = self.put_of(bytes).expect("it waits");
        assert!(put.is_refused_for_good() && put.body.is_none(), "{put:?}");
        put
    }

    /// `name` saved with `bytes`, which the server takes; its answer is lost.
    fn sent_unheard(&mut self, name: &str, bytes: &[u8]) {
        fs::write(self.path(name), bytes).unwrap();
        self.pass();
        self.dev._replica.slow_next(Duration::ZERO);
        self.pass();
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while self.dev._replica.is_at_work() {
            assert!(std::time::Instant::now() < end, "still at work");
            std::thread::sleep(Duration::from_millis(1));
        }
        let put = self.put_of(bytes).expect("it waits for its answer");
        assert!(put.body.is_none(), "{put:?}");
    }

    /// `name` saved with `bytes` while nobody is reached.
    fn saved_offline(&mut self, name: &str, bytes: &[u8]) {
        self.offline(true);
        fs::write(self.path(name), bytes).unwrap();
        self.passes(2);
        self.offline(false);
        let put = self.put_of(bytes).expect("it waits for the server");
        assert!(matches!(put.body, Some(PendingBody::Source(_))), "{put:?}");
    }

    /// A put of a keeper from before puts said whose they are.
    fn put_in_the_queue_as_before(&self) {
        let file = TempDir::new().unwrap().path().join("gone");
        let put = serde_json::json!([{
            "request_id": "01J00000000000000000000001", "drive": DRIVE,
            "op": PendingOp::Create {
                entry_id: "01J00000000000000000000002".to_owned(),
                parent_id: self.world.root.clone(),
                name: "of before.md".to_owned(),
            },
            "content_id": cid(b"x"), "size": 1, "mtime_ms": null, "body": file,
        }]);
        fs::write(self.queue_file(), put.to_string()).unwrap();
    }

    /// The live files of the drive, by name.
    fn on_the_server(&self) -> Vec<(String, String)> {
        let mut found: Vec<_> = (self.world.server.entries().into_iter())
            .filter(|entry| entry.lifecycle == Lifecycle::Live)
            .filter_map(|entry| Some((entry.name, entry.content_id?)))
            .collect();
        found.sort();
        found
    }

    fn revision(&self, id: &str) -> u64 {
        self.world
            .server
            .entry(id)
            .unwrap()
            .revision
            .parse()
            .unwrap()
    }

    fn leftovers(&self) -> Vec<String> {
        let rows = self.dev.files.local.pending_rows().unwrap();
        rows.into_iter().map(|row| row.request_id).collect()
    }

    /// Another drive of the domain, with a folder here.
    pub(super) fn second_drive(&self) -> (String, TempDir) {
        let root = self.world.server.create_drive("owner", "other");
        self.dev._replica.pull();
        self.dev.files.subscribe_drives().unwrap();
        self.dev._replica.pull();
        let folder = TempDir::new().unwrap();
        self.dev.files.set_folder("other", folder.path()).unwrap();
        (root, folder)
    }
}

/// The look over the files comes first, whatever became of the pause; then the pause goes on
/// as if nothing had been, and the put goes once, under the request it waited with. The other
/// files wait for the look alone.
#[test]
fn a_refused_put_waits_for_the_look_and_then_out_its_pause() {
    for left in [
        None,
        Some(Left::Half),
        Some(Left::Nothing),
        Some(Left::Empty),
    ] {
        let what = format!("{left:?}");
        let mut here = Here::pinned(false);
        let (a, b) = (here.file("a.md", WHOLE), here.file("b.md", b"b"));
        here.passes(2);
        let refused = here.refused("a.md", MINE);
        here.world.server.mend_validator();
        match left {
            Some(left) => here.cut("a.md", left),
            None => here.stop(),
        }
        let asked = here.at_the_door();
        // Its pause is over: only the look keeps it now.
        let now = here.clock.load(Ordering::SeqCst);
        here.later(MINUTE);
        let flushed = here.dev.files.flush().unwrap();
        assert!(flushed.iter().all(|report| report.held), "{what}");
        assert_eq!(asked.lock().unwrap().len(), 0, "{what}: nothing left");
        assert_eq!(here.put_of(MINE), Some(refused.clone()), "{what}");

        // By the clock of before the pause is not over, and the look is, soon.
        here.clock.store(now, Ordering::SeqCst);
        fs::write(here.path("b.md"), b"saved since").unwrap();
        here.passes(4);
        assert!(!here.dev.files.local.is_unwalked(DRIVE).unwrap(), "{what}");
        assert_eq!(here.on_the_drive(&b), Some(cid(b"saved since")), "{what}");
        assert_eq!(here.put_of(MINE), Some(refused.clone()), "{what}");
        assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)), "{what}");

        here.later(MINUTE);
        here.passes(2);
        let asked: Vec<_> = (asked.lock().unwrap().iter())
            .filter(|(_, content)| *content == cid(MINE))
            .map(|(request, _)| request.clone())
            .collect();
        assert_eq!(asked, [refused.request_id], "{what}: once");
        assert_eq!(here.on_the_drive(&a), Some(cid(MINE)), "{what}");
        assert_eq!(here.on_the_server().len(), 2, "{what}: no copy");
        assert_eq!(here.queue(), Vec::new(), "{what}");
        // An empty file is not fetched over: until the put is through, only it has the bytes.
        let torn = matches!(left, Some(Left::Half | Left::Empty));
        assert_eq!(here.to_check().len(), usize::from(torn), "{what}");
        if torn {
            assert_eq!(here.choose(None, HeldChoice::Theirs), 1);
        }
        here.passes(3);
        assert_eq!(here.read("a.md").as_deref(), Some(MINE), "{what}");
    }
}

/// The stop took the file, and the put the server does not decide about is the only place
/// that has what the person saved. What they save there next was not made over it: it goes
/// out, as what they save after that, and the other is kept beside it, never dropped for it.
/// So it is too where the stop took the row that spoke of the last save.
fn a_refused_put_is_kept(ways: &[&str]) {
    let half = &MINE[..MINE.len() / 2];
    for &left in ways {
        for (new_file, row_lost) in [(false, false), (true, false), (false, true), (true, true)] {
            let what = format!("{left}, new {new_file}, row lost {row_lost}");
            if new_file && matches!(left, "the version before" | "missing, fetched by hand") {
                continue;
            }
            let mut here = Here::pinned(false);
            here.file("b.md", b"b");
            if !new_file {
                here.file("a.md", WHOLE);
            }
            here.passes(2);
            let seen = here.dev.files.local.seen_in(DRIVE).unwrap();
            here.refused("a.md", MINE);
            if row_lost {
                here.sql("DELETE FROM seen; DELETE FROM pending;");
                let local = &here.dev.files.local;
                let generation = local.folder_generation(DRIVE).unwrap().unwrap();
                for seen in seen {
                    assert!(local.set_seen(&seen, &generation).unwrap());
                }
            }
            match left {
                "missing" | "missing, fetched by hand" => here.cut("a.md", Left::Nothing),
                "the version before" => here.cut("a.md", Left::Other(WHOLE)),
                _ => here.cut("a.md", Left::Half),
            }
            let mut last: &[u8] = b"written after the stop";
            // The person is quicker than the look, or as quick.
            match left {
                "half, saved over at once" => fs::write(here.path("a.md"), last).unwrap(),
                "half, saved over during the look" => {
                    let path = here.path("a.md");
                    let save = once(move |_| fs::write(&path, last).unwrap());
                    here.dev.files.seam.found = Some(save);
                }
                "missing, fetched by hand" => here.fetch("a.md"),
                _ => {}
            }
            here.passes(3);
            if left == "half, sent" {
                assert_eq!(here.choose(Some("a.md"), HeldChoice::Mine), 1, "{what}");
                last = half;
            } else if !left.starts_with("half, saved over") {
                fs::write(here.path("a.md"), last).unwrap();
            }
            here.passes(3);
            let on_the_server = here.on_the_server();
            assert_eq!(live_with(&here.world, last), 1, "{what}: {on_the_server:?}");
            assert_eq!(on_the_server.len(), 2, "{what}: {on_the_server:?}");
            last = b"and once more";
            fs::write(here.path("a.md"), last).unwrap();
            here.passes(3);
            let on_the_server = here.on_the_server();
            assert_eq!(live_with(&here.world, last), 1, "{what}: {on_the_server:?}");
            assert_eq!(on_the_server.len(), 2, "{what}: {on_the_server:?}");

            here.world.server.mend_validator();
            for _ in 0..4 {
                here.later(60 * MINUTE);
                here.pass();
            }
            let on_the_server = here.on_the_server();
            assert_eq!(live_with(&here.world, MINE), 1, "{what}: {on_the_server:?}");
            assert_eq!(live_with(&here.world, last), 1, "{what}: {on_the_server:?}");
            assert_eq!(on_the_server.len(), 3, "{what}: {on_the_server:?}");
            assert_eq!(here.queue(), Vec::new(), "{what}");
            assert_eq!(here.read("a.md").as_deref(), Some(last), "{what}");
            assert_eq!(here.to_check(), Vec::<String>::new(), "{what}");
            let local = &here.dev.files.local;
            let noted = local.last_copies().unwrap();
            assert!(noted.is_empty(), "{what}: {noted:?}");
            for row in local.seen_in(DRIVE).unwrap() {
                let known = here.world.server.entry(&row.entry_id);
                assert!(known.is_some(), "{what}: a row of no file: {row:?}");
            }
        }
    }
}

#[test]
fn what_only_a_refused_put_still_has_is_never_given_up() {
    a_refused_put_is_kept(&["missing", "missing, fetched by hand"]);
}

#[test]
fn nor_where_a_half_of_the_file_is_left() {
    a_refused_put_is_kept(&["half", "half, sent"]);
}

#[test]
fn nor_where_it_is_saved_over_before_keeper_has_looked() {
    a_refused_put_is_kept(&[
        "half, saved over at once",
        "half, saved over during the look",
    ]);
}

#[test]
fn nor_where_the_version_before_is_back() {
    a_refused_put_is_kept(&["the version before"]);
}

/// The save the server did not decide about was saved over while nobody was reached, and the
/// stop tore that one: the earlier one is the only whole one there is, and is kept beside
/// whatever is sent next. The same for a new file.
#[test]
fn an_earlier_refused_save_is_kept_where_the_stop_took_the_one_over_it() {
    for (new_file, left) in [
        (false, "half, the next save"),
        (false, "half, sent"),
        (false, "missing"),
        (true, "half, the next save"),
        (true, "half, sent"),
        (true, "missing"),
    ] {
        let what = format!("{left}, new {new_file}");
        let mut here = Here::pinned(false);
        here.file("b.md", b"b");
        if !new_file {
            here.file("a.md", WHOLE);
        }
        here.passes(2);
        let first: &[u8] = b"the save the server does not decide about";
        here.refused("a.md", first);
        here.saved_offline("a.md", MINE);
        here.cut(
            "a.md",
            if left == "missing" {
                Left::Nothing
            } else {
                Left::Half
            },
        );
        here.passes(4);
        let last: &[u8] = match left {
            "half, sent" => {
                assert_eq!(here.choose(Some("a.md"), HeldChoice::Mine), 1, "{what}");
                &MINE[..MINE.len() / 2]
            }
            _ => {
                fs::write(here.path("a.md"), b"the next save").unwrap();
                b"the next save"
            }
        };
        here.passes(3);
        let on_the_server = here.on_the_server();
        assert_eq!(live_with(&here.world, last), 1, "{what}: {on_the_server:?}");
        here.world.server.mend_validator();
        for _ in 0..4 {
            here.later(60 * MINUTE);
            here.pass();
        }
        let on_the_server = here.on_the_server();
        assert_eq!(
            live_with(&here.world, first),
            1,
            "{what}: {on_the_server:?}"
        );
        assert_eq!(live_with(&here.world, last), 1, "{what}: {on_the_server:?}");
        assert_eq!(on_the_server.len(), 3, "{what}: {on_the_server:?}");
        assert_eq!(
            (here.queue(), here.to_check()),
            (Vec::new(), Vec::new()),
            "{what}"
        );
        assert_eq!(here.read("a.md").as_deref(), Some(last), "{what}");
    }
}

/// A drive that is held because the queue cannot be worked off says so on its card.
#[test]
fn a_drive_held_by_a_broken_queue_says_so() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    let lock = here.dev._state.path().join("files-queue.json.lock");
    let _ = fs::remove_file(&lock);
    fs::create_dir(&lock).unwrap();
    here.stop();
    here.dev._replica.pull();
    here.put_in_the_queue_as_before();
    assert!(here.dev.files.write_back(&mut here.wb).is_err());
    let looking = |here: &Here| here.dev.files.held_files(DRIVE).unwrap()?.looking;
    assert!(looking(&here).unwrap().contains("files-queue.json"));
    fs::remove_dir(&lock).unwrap();
    here.passes(3);
    assert_eq!(looking(&here), None);
}

/// The loop's question before a pass, with the server there: whether one is due because the
/// look after a stop can go on.
fn is_due(here: &mut Here) -> bool {
    let there = !here.wb.is_looking() || here.dev.files.may_look_on().unwrap();
    here.wb.note_the_server(there)
}

/// The server is there, and this device's list of the drive is still the one from before
/// the stop: the look ends once it is not, and the next pass is due then, also after the
/// first one, and where the list comes in the middle of it.
#[test]
fn a_look_waits_for_an_up_to_date_list() {
    for during in [false, true] {
        let mut here = Here::pinned(false);
        let behind = another_replica(&here.world);
        here.file("a.md", WHOLE);
        here.passes(2);
        behind.set_behind(true);
        here.dev._replica = Arc::clone(&behind);
        here.stop();
        let catch_up = move |files: &Files| {
            behind.set_behind(false);
            behind.pull();
            files.subscribe_drives().unwrap();
            behind.pull();
        };
        assert!(!is_due(&mut here), "nothing was looked at yet");
        if during {
            here.dev.files.seam.found = Some(once(catch_up.clone()));
        }
        here.dev.files.write_back(&mut here.wb).unwrap();
        assert!(here.wb.is_looking() && here.wb.awaits_the_server());
        if !during {
            assert!(!is_due(&mut here) && here.wb.awaits_the_server());
            catch_up(&here.dev.files);
        }
        assert!(is_due(&mut here), "during {during}");
        here.passes(2);
        assert!(!here.wb.is_looking(), "during {during}");
        assert_eq!((here.sent(), here.lines()), (Vec::new(), Vec::new()));
    }
}

/// The server is there, and this device has missed something that the next round brings: the look
/// waits for that round and no longer, and the next pass is due as soon as it has ended. So it
/// comes to an end also while rounds come and go, as where somebody writes all the time.
#[test]
fn a_look_waits_for_the_round_that_brings_what_was_missed() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    here.stop();
    here.dev._replica.pull();
    here.dev._replica.set_behind(true);
    for _ in 0..3 {
        here.dev.files.write_back(&mut here.wb).unwrap();
        assert!(here.wb.is_looking() && here.wb.awaits_the_server());
        assert!(!is_due(&mut here), "the round is still to come");
    }
    here.dev._replica.set_behind(false);
    assert!(is_due(&mut here) && !is_due(&mut here), "once");
    // Another change is missed before that pass has run: it is due again after the next round.
    here.dev._replica.set_behind(true);
    here.dev.files.write_back(&mut here.wb).unwrap();
    assert!(here.wb.is_looking() && !is_due(&mut here));
    here.dev._replica.set_behind(false);
    assert!(is_due(&mut here));
    here.passes(2);
    assert!(!here.wb.is_looking());
    here.dev._replica.set_behind(true);
    here.passes(1);
    assert!(!here.wb.is_looking(), "what was looked at stays so");
    assert_eq!((here.sent(), here.lines()), (Vec::new(), Vec::new()));
}

/// A round is at the look, and a pass leaves it to it: the next one is due once the round is
/// done, and not before.
#[test]
fn a_look_a_round_is_at_goes_on_after_it() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    here.passes(2);
    here.stop();
    here.dev._replica.pull();
    let locks = Arc::clone(&here.dev.files.locks);
    let round = locks.look.lock().unwrap();
    assert!(!is_due(&mut here), "nothing was looked at yet");
    here.dev.files.write_back(&mut here.wb).unwrap();
    assert!(here.wb.is_looking() && !is_due(&mut here));
    drop(round);
    assert!(is_due(&mut here));
    here.passes(2);
    assert!(!here.wb.is_looking());
}

/// A new file the server did not decide about, saved again while nobody was reached, and
/// both whole after the stop: nothing is to check, and there is one file on the drive.
#[test]
fn a_new_file_that_waits_twice_is_one_file_after_a_stop() {
    let mut here = Here::pinned(false);
    here.file("b.md", b"b");
    here.passes(2);
    here.refused("a.md", b"the first save");
    here.saved_offline("a.md", MINE);
    here.stop();
    here.passes(4);
    assert_eq!(here.lines(), Vec::new());
    assert_eq!(here.on_the_server().len(), 2, "{:?}", here.on_the_server());
    assert_eq!(live_with(&here.world, MINE), 1);
    assert_eq!(here.queue(), Vec::new());
}

/// A file the stop left whole is what its put has: the next save was made over it, and
/// takes its place, as without a stop.
#[test]
fn a_refused_put_whose_file_is_whole_gives_way_after_a_stop_too() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.refused("a.md", MINE);
    here.stop();
    here.passes(3);
    assert_eq!(here.lines(), Vec::new());
    fs::write(here.path("a.md"), b"the next save").unwrap();
    here.passes(3);
    assert_eq!(here.on_the_drive(&id), Some(cid(b"the next save")));
    assert_eq!(here.queue(), Vec::new());
    assert_eq!(here.on_the_server().len(), 1);
}

/// The server took the first save and nobody here heard of it, then another was made; the
/// stop leaves of the file what it leaves. Nothing of the two moves before the look is over.
/// Then the later one goes on from the revision the first one made if its bytes are whole,
/// and else that revision is what the next save, or what a person sends, goes over. There is
/// never a copy of the person's own file.
#[test]
fn a_later_put_of_a_file_a_stop_took_follows_and_makes_no_copy() {
    for (left, mine) in [
        (None, false),
        (Some(Left::Half), true),
        (Some(Left::Half), false),
        (Some(Left::Nothing), false),
        (Some(Left::Empty), false),
    ] {
        let what = format!("{left:?}, mine {mine}");
        let mut here = Here::pinned(false);
        let id = here.file("a.md", WHOLE);
        here.passes(2);
        here.sent_unheard("a.md", b"the first save");
        here.saved_offline("a.md", MINE);
        let before = fs::read_to_string(here.queue_file()).unwrap();
        match left {
            Some(left) => here.cut("a.md", left),
            None => here.stop(),
        }
        here.dev._replica.pull();
        let _ = here.dev.files.flush().unwrap();
        let _ = here.dev.files.on_round();
        let after = fs::read_to_string(here.queue_file()).unwrap();
        assert_eq!(after, before, "{what}: neither base nor request moved");
        here.passes(4);
        assert_eq!(here.queue(), Vec::new(), "{what}");
        assert_eq!(here.on_the_server().len(), 1, "{what}: no copy");
        let torn = &MINE[..MINE.len() / 2];
        let (sent, revision) = match left {
            None => (MINE, 3),
            Some(_) => (&b"the first save"[..], 2),
        };
        assert_eq!(here.on_the_drive(&id), Some(cid(sent)), "{what}");
        assert_eq!(here.revision(&id), revision, "{what}");
        // An empty one is not fetched over while a put of it waits.
        if let Some(lies) = match left {
            Some(Left::Half) => Some(torn),
            Some(Left::Empty) => Some(&b""[..]),
            _ => None,
        } {
            assert_eq!(here.to_check(), ["a.md"], "{what}");
            assert_eq!(here.read("a.md").as_deref(), Some(lies), "{what}");
            if mine {
                assert_eq!(here.choose(None, HeldChoice::Mine), 1, "{what}");
            } else {
                fs::write(here.path("a.md"), b"the next save").unwrap();
            }
            here.passes(4);
            let next = if mine { torn } else { b"the next save" };
            assert_eq!(here.on_the_drive(&id), Some(cid(next)), "{what}");
            assert_eq!(here.revision(&id), 3, "{what}");
        } else {
            assert_eq!(here.read("a.md").as_deref(), Some(sent), "{what}");
        }
        assert_eq!(here.on_the_server().len(), 1, "{what}: still no copy");
        assert_eq!(here.to_check(), Vec::<String>::new(), "{what}");
    }
}

/// Both were sent, and neither answer was heard, before the stop took the file. The server
/// took one of two over the same revision: the other goes under a new request, and its bytes
/// are the store's, whatever lies here.
#[test]
fn a_put_that_was_sent_too_gets_a_new_request_though_its_file_is_to_check() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.sent_unheard("a.md", b"the first save");
    here.saved_offline("a.md", MINE);
    let mut queue = here.queue();
    queue[1].body = None;
    let spent = queue[1].request_id.clone();
    here.save_queue(&queue);
    here.world.server.add_object(&here.world.store.seed(MINE));
    here.cut("a.md", Left::Half);
    let asked = here.at_the_door();
    let _ = here.dev.files.flush().unwrap();
    assert_eq!(here.put_of(MINE).unwrap().request_id, spent);
    here.passes(4);
    let asked = asked.lock().unwrap().clone();
    let of_mine: Vec<_> = (asked.iter())
        .filter(|(_, content)| *content == cid(MINE))
        .collect();
    assert_eq!(of_mine.len(), 1, "{asked:?}");
    assert_ne!(of_mine[0].0, spent);
    assert_eq!(here.on_the_drive(&id), Some(cid(MINE)));
    assert_eq!((here.revision(&id), here.on_the_server().len()), (3, 1));
    assert_eq!(here.to_check(), ["a.md"]);
    assert_eq!(here.choose(None, HeldChoice::Theirs), 1);
    here.passes(3);
    assert_eq!(here.read("a.md").as_deref(), Some(MINE));
}

/// The earlier of two puts is accepted and the later one's file has changed since: that one
/// is dropped, and the next save goes over what the earlier one made. No stop is needed.
#[test]
fn a_dropped_later_put_leaves_the_revision_the_earlier_one_made() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.sent_unheard("a.md", b"the first save");
    here.saved_offline("a.md", MINE);
    fs::write(here.path("a.md"), b"the third save").unwrap();
    here.passes(4);
    assert_eq!(here.on_the_drive(&id), Some(cid(b"the third save")));
    assert_eq!(
        (here.revision(&id), here.on_the_server().len(), here.queue()),
        (3, 1, Vec::new())
    );
}

/// The look after a stop runs in the same pass and round in which a put is refused, and in
/// one that ends with this device's own trouble: it waits for no queue.
#[test]
fn the_look_runs_whatever_holds_up_the_queue() {
    for (own, round) in [(false, false), (true, false), (false, true), (true, true)] {
        let what = format!("this device's own {own}, a round {round}");
        let mut here = Here::pinned(false);
        let (root, second) = here.second_drive();
        let name = "theirs.md";
        let size = u64::try_from(WHOLE.len()).unwrap();
        let cid_of = here.world.store.seed(WHOLE);
        (here.world.server).create_file("owner", &root, name, &cid_of, size);
        let a = here.file("a.md", WHOLE);
        here.passes(2);
        // Of another drive, whose disk is here and whose files nobody looks at.
        let text = b"of the other drive";
        let content = cid(text);
        (here.world.server).break_validator(move |params| params.to_string().contains(&content));
        here.offline(true);
        fs::write(second.path().join("new.md"), text).unwrap();
        here.passes(2);
        here.offline(false);
        assert!(here.put_of(text).is_some(), "{what}");
        here.cut("a.md", Left::Nothing);
        here.sql(
            "DELETE FROM unwalked WHERE drive = 'other'; DELETE FROM unsure WHERE drive = 'other';",
        );
        let lock = here.dev._state.path().join("files-queue.json.lock");
        if own {
            let _ = fs::remove_file(&lock);
            fs::create_dir(&lock).unwrap();
        }
        assert_eq!(here.dev.files.local.unsure(DRIVE).unwrap().len(), 1);
        here.dev._replica.pull();
        let ran = match round {
            true => here.dev.files.on_round().map(|_| ()),
            false => here.dev.files.write_back(&mut here.wb).map(|_| ()),
        };
        assert_eq!(ran.is_err(), own, "{what}: {ran:?}");
        assert_eq!(here.dev.files.local.unsure(DRIVE).unwrap(), [], "{what}");
        let missing = here.lines();
        assert_eq!(missing.len(), 1, "{what}: {missing:?}");
        if own {
            fs::remove_dir(&lock).unwrap();
        }
        here.passes(3);
        assert_eq!(here.read("a.md").as_deref(), Some(WHOLE), "{what}");
        assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)), "{what}");
        assert!(here.put_of(text).unwrap().is_refused_for_good(), "{what}");
    }
}

/// A put into a folder this device does not know yet may be one of a drive that is still
/// looked at: it stays, and holds up nothing behind it. It goes once the look is over.
#[test]
fn a_put_that_may_be_of_a_looked_at_drive_stays_and_holds_up_no_other() {
    let mut here = Here::pinned(false);
    here.file("a.md", WHOLE);
    let (root, _second) = here.second_drive();
    here.passes(2);
    let aside = TempDir::new().unwrap();
    here.offline(true);
    for text in ["first", "second"] {
        let path = aside.path().join(text);
        fs::write(&path, text).unwrap();
        let target = Target::Path {
            drive: "other".to_owned(),
            path: format!("{text}.md"),
        };
        let put = here.dev.files.put(&path, &target, &mut |_| {}).unwrap();
        assert_eq!(put.outcome, crate::PutOutcome::Queued);
    }
    // The stop took from this device's list the folder the first one goes into.
    let folder = here.world.server.mkdir("owner", &root, "new");
    let mut queue = here.queue();
    let PendingOp::Create { parent_id, .. } = &mut queue[0].op else {
        panic!("a new file: {queue:?}");
    };
    *parent_id = folder;
    here.save_queue(&queue);
    here.stop();
    here.offline(false);
    here.sql("DELETE FROM unwalked WHERE drive = 'other';");
    let asked = here.at_the_door();
    let reports = here.dev.files.flush().unwrap();
    assert_eq!(reports.len(), 2);
    assert!(reports[0].held, "{:?}", reports[0]);
    assert_eq!(reports[1].outcome, crate::PutOutcome::Accepted);
    assert_eq!(asked.lock().unwrap().len(), 1, "the first did not leave");
    assert_eq!(live_with(&here.world, b"first"), 0);
    here.passes(4);
    assert_eq!(live_with(&here.world, b"first"), 1);
    assert_eq!(here.queue(), Vec::new());
}

/// What is noted of puts in no queue is cleaned away, but not before the look is over, which
/// goes by it: a new file that is whole goes up, and one that is not is to check.
#[test]
fn what_is_left_of_a_put_is_cleaned_away_after_the_look() {
    for left in [None, Some(Left::Half), Some(Left::Nothing)] {
        let what = format!("{left:?}");
        let mut here = Here::pinned(false);
        here.file("b.md", b"b");
        here.passes(2);
        here.saved_offline("a.md", MINE);
        let never = here.queue()[0].entry_id().to_owned();
        // A stop between two steps: the queue has forgotten it, and the rows have not.
        fs::write(here.queue_file(), "[]").unwrap();
        match left {
            Some(left) => here.cut("a.md", left),
            None => here.stop(),
        }
        let rows = here.leftovers();
        assert_eq!(rows.len(), 1, "{what}");
        here.dev.files.flush_for_sync(true).unwrap();
        let local = &here.dev.files.local;
        assert_eq!(here.leftovers(), rows, "{what}");
        assert!(local.seen(&never).unwrap().is_some(), "{what}");
        assert!(local.row(&never).unwrap().is_some(), "{what}");
        here.passes(4);
        assert_eq!(here.leftovers(), Vec::<String>::new(), "{what}");
        assert!(
            here.dev.files.local.seen(&never).unwrap().is_none(),
            "{what}"
        );
        let whole = left.is_none();
        assert_eq!(live_with(&here.world, MINE), usize::from(whole), "{what}");
        let torn = matches!(left, Some(Left::Half));
        assert_eq!(here.to_check().len(), usize::from(torn), "{what}");
        assert_eq!(
            here.on_the_server().len(),
            1 + usize::from(whole),
            "{what}: nothing else"
        );
    }
}

/// The rows of a drive that nobody looks at any more are cleaned away though another one's
/// disk stays away for good.
#[test]
fn what_is_left_of_a_put_goes_though_another_drive_is_still_looked_at() {
    let mut here = Here::pinned(false);
    here.file("b.md", b"b");
    let (_, second) = here.second_drive();
    here.passes(2);
    here.saved_offline("a.md", MINE);
    fs::write(here.queue_file(), "[]").unwrap();
    let away = TempDir::new().unwrap();
    fs::rename(second.path(), away.path().join("other")).unwrap();
    here.stop();
    here.passes(5);
    assert!(here.dev.files.local.is_unwalked("other").unwrap());
    assert_eq!(here.leftovers(), Vec::<String>::new());
    assert_eq!(live_with(&here.world, MINE), 1);
}

/// keeper took a file away that the drive had deleted, and the stop brought the row back
/// that spoke of it, but not the file. Then somebody takes the deletion back: the file is
/// nobody's to delete again. So it is where the stop took the drive's list back as well, and
/// also when that comes between the look and the pass after it.
#[test]
fn a_file_that_came_back_to_the_drive_is_not_deleted_for_a_row_a_stop_brought_back() {
    for (list_too, at_once) in [(false, false), (true, false), (false, true), (true, true)] {
        let what = format!("the list too {list_too}, at once {at_once}");
        let mut here = Here::pinned(false);
        let id = here.file("a.md", WHOLE);
        here.file("b.md", b"b");
        here.passes(2);
        let local = &here.dev.files.local;
        let rows = (
            local.seen(&id).unwrap().unwrap(),
            local.row(&id).unwrap().unwrap(),
        );
        let list = another_replica(&here.world);
        delete_on_server(&here.world, &id);
        here.passes(2);
        assert_eq!(here.read("a.md"), None);
        let local = &here.dev.files.local;
        assert_eq!(local.seen(&id).unwrap(), None);
        let generation = local.folder_generation(DRIVE).unwrap().unwrap();
        assert!(local.set_seen(&rows.0, &generation).unwrap());
        local.upsert(&rows.1).unwrap();
        if list_too {
            here.dev._replica = list;
            here.offline(true);
        }
        here.stop();
        if list_too {
            here.dev.files.write_back(&mut here.wb).unwrap();
            here.offline(false);
        }
        match (at_once, list_too) {
            (false, _) => here.passes(3),
            (true, false) => {
                here.dev._replica.pull();
                here.dev.files.look_after_a_stop().unwrap();
            }
            // The file was missing by the list of before: that is over with the next round.
            (true, true) => {
                here.pass();
                here.dev._replica.pull();
                here.dev.files.on_round().unwrap();
            }
        }
        on_server(&here.world, &id, "restore");
        here.events = here.world.server.events().len();
        here.dev._replica.pull();
        here.dev.files.write_back(&mut here.wb).unwrap();
        here.passes(4);
        assert_eq!(here.sent(), Vec::new(), "{what}");
        assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)), "{what}");
        assert_eq!(here.read("a.md").as_deref(), Some(WHOLE), "{what}");
    }
}

/// Without a stop: a file is deleted here and on another device at the same time, and one of
/// the two is taken back. That is the last word.
#[test]
fn a_file_deleted_on_both_sides_comes_back_when_that_is_undone() {
    let mut here = Here::pinned(false);
    let id = here.file("a.md", WHOLE);
    here.passes(2);
    here.offline(true);
    fs::remove_file(here.path("a.md")).unwrap();
    delete_on_server(&here.world, &id);
    here.offline(false);
    here.passes(3);
    assert!(!here.world.live(&id));
    on_server(&here.world, &id, "restore");
    here.events = here.world.server.events().len();
    here.passes(4);
    assert_eq!(here.sent(), Vec::new());
    assert_eq!(here.on_the_drive(&id), Some(cid(WHOLE)));
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
}

/// The store and the queue of the keeper before this one, with everything a queue may have
/// in it: nothing of it is lost, sent twice or sent before the look, and what was changed
/// after that keeper ended is to check.
#[test]
fn a_store_of_the_keeper_before_is_taken_over_with_its_queue() {
    for changed in [false, true] {
        let mut here = Here::pinned(false);
        let ids: Vec<String> = ["a.md", "b.md", "c.md", "d.md"]
            .iter()
            .map(|name| here.file(name, name.repeat(9).as_bytes()))
            .collect();
        here.passes(2);
        // Refused and pausing; sent and not heard of; saved over a waiting one; a new one.
        here.refused("a.md", MINE);
        here.sent_unheard("b.md", b"b, saved once");
        here.saved_offline("b.md", b"b, saved twice");
        here.saved_offline("c.md", b"c, saved offline");
        here.saved_offline("new.md", b"new, saved offline");
        let over = crate::local::PendingRow {
            request_id: "a put in no queue".to_owned(),
            entry_id: Some(ids[3].clone()),
            parent_id: None,
            name: None,
            base_revision: Some("1".to_owned()),
            content_id: cid(b"what d.md was"),
            uploaded_at_ms: Some(T0),
            outcome: Some("sent".to_owned()),
        };
        here.dev.files.local.upsert_pending(&over).unwrap();
        let queue = here.queue();
        assert_eq!(queue.len(), 5);
        here.save_queue(&queue);
        as_the_keeper_before_had_it(&here);
        if changed {
            fs::write(here.path("c.md"), b"c, saved while no keeper ran").unwrap();
        }
        here.world.server.mend_validator();
        next_run();
        here.restart();
        here.events = here.world.server.events().len();
        let version: i64 = rusqlite::Connection::open(here.dev._state.path().join("files.sqlite"))
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 4);
        assert_eq!(here.dev.files.flush().unwrap().len(), 5);
        assert_eq!(here.sent(), Vec::new(), "nothing before the look");
        assert_eq!(here.queue().len(), 5);
        assert!(here.leftovers().contains(&over.request_id));

        here.passes(3);
        here.later(MINUTE);
        here.passes(3);
        assert_eq!(here.queue(), Vec::new());
        assert_eq!(here.leftovers(), Vec::<String>::new());
        assert_eq!(here.on_the_drive(&ids[0]), Some(cid(MINE)));
        assert_eq!(here.on_the_drive(&ids[1]), Some(cid(b"b, saved twice")));
        assert_eq!(live_with(&here.world, b"new, saved offline"), 1);
        assert_eq!(here.on_the_server().len(), 5, "no copy of anything");
        if changed {
            assert_eq!(
                here.on_the_drive(&ids[2]),
                Some(cid("c.md".repeat(9).as_bytes()))
            );
            assert_eq!(here.to_check(), ["c.md"]);
            assert_eq!(here.choose(None, HeldChoice::Mine), 1);
            here.passes(3);
        }
        let c = match changed {
            true => &b"c, saved while no keeper ran"[..],
            false => b"c, saved offline",
        };
        assert_eq!(here.on_the_drive(&ids[2]), Some(cid(c)));
        assert_eq!(here.on_the_server().len(), 5, "no copy of anything");
        assert_eq!(here.lines(), Vec::new());
    }
}

/// `files.sqlite` as the version before this one leaves it: its tables without those of the
/// look after a stop, and nothing that says how a run of the system ended.
fn as_the_keeper_before_had_it(here: &Here) {
    let store = here.dev._state.path().join("files.sqlite");
    let store = rusqlite::Connection::open(store).unwrap();
    let ours: Vec<String> = store
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE '%_unmarks'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ours.len(), 12);
    for trigger in ours {
        store
            .execute_batch(&format!("DROP TRIGGER {trigger}"))
            .unwrap();
    }
    store
        .execute_batch(
            "DROP TABLE unsure; DROP TABLE unwalked; DROP TABLE held;
             DELETE FROM meta WHERE key IN ('run', 'ended_whole', 'ending', 'known_before')
               OR key LIKE 'held_id:%' OR key LIKE 'stop_dir%';
             PRAGMA user_version = 3;",
        )
        .unwrap();
}

/// A file held "to check" after a stop stays held across `leave()` + reboot (including volume
/// device renumbering and a rename while left) + `clear_left()`, and never goes up to the server
/// unchecked.
#[test]
fn a_held_file_stays_held_across_leave_reboot_and_rejoin() {
    let mut here = Here::pinned(false);
    let a = here.file("a.md", WHOLE);
    let c = here.file("c.md", b"another text long enough to have two halves");
    here.passes(2);

    // Tear both files on a sudden stop and let the look hold them (`HeldWhy::Differs`).
    let half_c = b"another text long enough";
    fs::write(here.path("c.md"), half_c).unwrap();
    here.cut("a.md", Left::Half);
    here.passes(4);
    assert_eq!(here.to_check(), ["a.md", "c.md"]);
    assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)));

    let layout = Layout::under(here.dev._state.path());
    crate::local::leave(&layout, "http://stand-in", DOMAIN).unwrap();
    assert_eq!(
        crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
        0
    );

    // Reboot, simulate volume `st_dev` renumbering, and rename `c.md` while left.
    next_run();
    #[cfg(unix)]
    crate::local::boot::seam::RENUMBERED.with(|r| r.set(r.get() + 7));
    fs::rename(here.path("c.md"), here.path("c-moved.md")).unwrap();

    crate::local::clear_left(&layout, "http://stand-in", DOMAIN).unwrap();
    here.restart();
    here.events = here.world.server.events().len();
    here.passes(4);

    assert_eq!(
        here.sent(),
        Vec::new(),
        "held files must not upload after rejoin"
    );
    assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)));
    assert_eq!(
        here.on_the_drive(&c),
        Some(cid(b"another text long enough to have two halves"))
    );
    assert_eq!(here.to_check(), ["a.md", "c-moved.md"]);
    #[cfg(unix)]
    crate::local::boot::seam::RENUMBERED.with(|r| r.set(0));
}

/// If a domain leaves after a stop before the post-stop look finishes, both the uninspected rows
/// (`unsure`/`unwalked`, including server-had provenance for empty-file recovery) and the waiting
/// put are laid by; on rejoin the put stays held until the look inspects torn/empty files and
/// finishes the walk.
#[test]
fn an_unlooked_stop_and_waiting_put_stay_held_across_leave_and_rejoin() {
    let mut here = Here::pinned(false);
    let a = here.file("a.md", WHOLE);
    let empty = here.file("e.md", WHOLE);
    let b = here.file("b.md", b"b");
    here.passes(2);

    let refused = here.refused("b.md", MINE);
    here.world.server.mend_validator();
    fs::write(here.path("e.md"), b"").unwrap();
    here.cut("a.md", Left::Half);

    // Leave BEFORE running any pass: `unsure` and `unwalked` are still pending.
    let layout = Layout::under(here.dev._state.path());
    crate::local::leave(&layout, "http://stand-in", DOMAIN).unwrap();
    assert_eq!(
        crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
        1
    );

    crate::local::clear_left(&layout, "http://stand-in", DOMAIN).unwrap();
    here.restart();
    let asked = here.at_the_door();

    // Even with the refusal pause elapsed, `flush()` before the look must hold the put.
    here.later(MINUTE);
    let flushed = here.dev.files.flush().unwrap();
    assert_eq!(flushed.len(), 1);
    assert!(flushed[0].held, "restored put must wait for the look");
    assert!(asked.lock().unwrap().is_empty(), "nothing sent before look");

    // Once passes run, `a.md` is held (`Differs`), empty `e.md` recovers via preserved `server_had`
    // provenance (`Back` with `WHOLE`), and `b.md`'s put goes out once.
    here.passes(4);
    assert_eq!(here.to_check(), ["a.md"]);
    assert_eq!(here.back(), ["e.md"]);
    assert_eq!(here.read("e.md").as_deref(), Some(WHOLE));
    assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)));
    assert_eq!(here.on_the_drive(&empty), Some(cid(WHOLE)));
    assert_eq!(here.on_the_drive(&b), Some(cid(MINE)));
    assert_eq!(here.queue(), Vec::new());
    let sent_mine: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, content)| *content == cid(MINE))
        .map(|(req, _)| req.clone())
        .collect();
    assert_eq!(sent_mine, [refused.request_id]);
}

/// Sudden power loss while unsent work sits in `laid-by/`: both when cleanly left and when cut
/// mid-`leave()` (`purge_pending`), the first start after the power cut inspects the folder before
/// sending any restored put, holds torn files, and preserves a restored `Replace` put as a
/// `last_copy` even though `leave()` wiped `seen`.
#[test]
fn a_power_cut_while_waiting_in_laid_by_holds_and_protects_last_copy_on_rejoin() {
    // Sub-case A: cleanly left with a waiting Replace put in `laid-by/`, then sudden power cut.
    {
        let mut here = Here::pinned(false);
        let a = here.file("a.md", WHOLE);
        here.file("b.md", b"b");
        here.passes(2);

        here.refused("a.md", MINE);
        let layout = Layout::under(here.dev._state.path());
        crate::local::leave(&layout, "http://stand-in", DOMAIN).unwrap();
        assert_eq!(
            crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
            1
        );

        // Sudden power cut while left: `a.md` on disk is torn to half and the machine reboots.
        let half = &MINE[..MINE.len() / 2];
        fs::write(here.path("a.md"), half).unwrap();
        next_run();

        // Domain rejoins; validator stays broken briefly so we can inspect `last_copies` after look.
        crate::local::clear_left(&layout, "http://stand-in", DOMAIN).unwrap();
        here.restart();
        let asked = here.at_the_door();

        // Before the look finishes, `flush()` must hold the restored Replace put.
        let now = here.clock.load(Ordering::SeqCst);
        here.later(MINUTE);
        let flushed = here.dev.files.flush().unwrap();
        assert_eq!(flushed.len(), 1);
        assert!(flushed[0].held, "restored put must wait for post-stop walk");
        assert!(asked.lock().unwrap().is_empty());

        // Restore clock so put waits out its pause while the walk inspects the torn folder.
        here.clock.store(now, Ordering::SeqCst);
        here.passes(3);
        assert_eq!(here.to_check(), ["a.md"], "torn file held after walk");
        assert_eq!(
            here.dev.files.local.last_copies().unwrap(),
            std::collections::HashSet::from([(a.clone(), cid(MINE))]),
            "restored Replace put protected as last_copy despite wiped seen table"
        );

        // User writes new text over torn `a.md`; BOTH the new save and the waiting `MINE` put
        // must survive on the server once the validator mends.
        let next = b"written over the torn file after rejoin";
        fs::write(here.path("a.md"), next).unwrap();
        here.passes(3);
        here.world.server.mend_validator();
        for _ in 0..4 {
            here.later(60 * MINUTE);
            here.pass();
        }
        assert_eq!(
            live_with(&here.world, MINE),
            1,
            "last_copy put kept beside new save"
        );
        assert_eq!(live_with(&here.world, next), 1);
        assert_eq!(here.queue(), Vec::new());
        assert_eq!(here.to_check(), Vec::<String>::new());
    }

    // Sub-case B: power cut mid-`leave()` (`purge_pending` committed before purge finished).
    {
        let mut here = Here::pinned(false);
        let a = here.file("a.md", WHOLE);
        let b = here.file("b.md", b"b");
        here.passes(2);
        here.saved_offline("b.md", MINE);

        let layout = Layout::under(here.dev._state.path());
        let store =
            crate::local::LocalStore::open(&layout.local_db, "http://stand-in", DOMAIN).unwrap();
        let _generation = store.mark_left_and_purge().unwrap();

        // Crash before `purge_for_departure_locked` runs, tearing `a.md` on disk.
        let half = &WHOLE[..WHOLE.len() / 2];
        fs::write(here.path("a.md"), half).unwrap();
        next_run();

        crate::local::clear_left(&layout, "http://stand-in", DOMAIN).unwrap();
        here.restart();
        let asked = here.at_the_door();

        let flushed = here.dev.files.flush().unwrap();
        assert_eq!(flushed.len(), 1);
        assert!(flushed[0].held, "put must wait after mid-leave power cut");
        assert!(asked.lock().unwrap().is_empty());

        here.passes(4);
        assert_eq!(here.to_check(), ["a.md"]);
        assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)));
        assert_eq!(here.on_the_drive(&b), Some(cid(MINE)));
        assert_eq!(here.queue(), Vec::new());
    }
}

/// A restored `last_copy` entry is not forgotten by `forget_what_is_over()` while its waiting put
/// still sits in `laid-by/` (for example after `restore_after_stop` succeeded and `puts_back`
/// failed transiently before a later retry).
#[test]
fn last_copy_survives_flush_while_waiting_put_remains_laid_by() {
    let mut here = Here::pinned(false);
    let a = here.file("a.md", WHOLE);
    here.passes(2);
    here.refused("a.md", MINE);
    here.cut("a.md", Left::Half);
    here.passes(3);
    assert_eq!(
        here.dev.files.local.last_copies().unwrap(),
        std::collections::HashSet::from([(a.clone(), cid(MINE))])
    );

    let layout = Layout::under(here.dev._state.path());
    crate::local::leave(&layout, "http://stand-in", DOMAIN).unwrap();
    // Simulate `restore_after_stop` succeeding while `puts_back` failed transiently:
    // put stays in `laid-by/`, `last_copy` is restored in SQLite, and `left` clears.
    let store =
        crate::local::LocalStore::open(&layout.local_db, "http://stand-in", DOMAIN).unwrap();
    crate::local::laid_by::LaidBy::of_store(&layout, &store)
        .restore_after_stop(&store)
        .unwrap();
    store.clear_left().unwrap();
    here.restart();
    assert!(here.queue().is_empty(), "put still sits in laid-by");

    here.dev.files.flush_for_sync(true).unwrap();
    assert_eq!(
        here.dev.files.local.last_copies().unwrap(),
        std::collections::HashSet::from([(a.clone(), cid(MINE))]),
        "forget_what_is_over must preserve last_copy while put sits in laid-by"
    );

    // Once the put returns via fast-path `clear_left`, finishes, and leaves the queue,
    // `last_copy` clears normally.
    crate::local::clear_left(&layout, "http://stand-in", DOMAIN).unwrap();
    here.world.server.mend_validator();
    for _ in 0..4 {
        here.later(60 * MINUTE);
        here.pass();
    }
    assert_eq!(here.queue(), Vec::new());
    assert!(here.dev.files.local.last_copies().unwrap().is_empty());
}

/// An empty, revoked, or partial drive file list makes no decision and never lays waiting work
/// aside; a genuine departure (`leave`) lays both waiting puts and post-stop hold state aside even
/// when the list was previously whole; and after rejoin (`clear_left`) while the fresh replica's
/// file list is still partial, restored puts and post-stop holds keep waiting until the list is
/// whole again.
#[test]
fn partial_or_revoked_list_never_lays_aside_and_holds_restored_work_until_list_is_whole() {
    let mut here = Here::pinned(false);
    let a = here.file("a.md", WHOLE);
    let b = here.file("b.md", b"b");
    here.passes(2);

    let refused = here.refused("b.md", MINE);
    here.world.server.mend_validator();
    here.cut("a.md", Left::Half);

    let layout = Layout::under(here.dev._state.path());
    let unit = keeper_ports::Unit::of(
        crate::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );

    // 1. Revoked / empty file list after start: makes no decision and does NOT lay anything aside.
    here.dev._replica.revoke(unit.clone());
    here.dev._replica.alter("DELETE FROM files_entries");
    here.later(MINUTE);
    let flushed = here.dev.files.flush().unwrap();
    assert_eq!(flushed.len(), 1);
    assert!(flushed[0].held, "put waits while drive list is revoked");
    here.dev.files.on_round().unwrap();
    here.dev.files.write_back(&mut here.wb).unwrap();
    assert!(here.sent().is_empty(), "zero ops sent while list revoked");
    assert!(!crate::local::has_left(&layout, "http://stand-in", DOMAIN));
    assert_eq!(
        crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
        0,
        "revoked/empty drive list must never trigger laying aside"
    );
    assert!(!here.dev.files.local.unsure(DRIVE).unwrap().is_empty());
    assert!(here.dev.files.local.is_unwalked(DRIVE).unwrap());

    // 2. Partial file list after start: still makes no decision and does NOT lay anything aside.
    here.dev._replica.subscribe(unit.clone()).unwrap();
    here.dev._replica.pull();
    here.dev._replica.come_in_parts(&unit, false);
    here.dev
        ._replica
        .alter(&format!("DELETE FROM files_entries WHERE id = '{a}'"));
    here.dev.files.on_round().unwrap();
    here.dev.files.write_back(&mut here.wb).unwrap();
    assert!(here.sent().is_empty(), "zero ops sent while list partial");
    assert!(!crate::local::has_left(&layout, "http://stand-in", DOMAIN));
    assert_eq!(
        crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
        0,
        "partial drive list must never trigger laying aside"
    );

    // 3. Full file list restored, followed by genuine domain departure (`leave`): lays waiting put
    //    and post-stop hold state aside even though the list was whole before departure.
    here.dev._replica.come_in_parts(&unit, true);
    here.dev._replica.pull();
    assert!(!here.dev.files.awaits_file_list(DRIVE).unwrap());
    crate::local::leave(&layout, "http://stand-in", DOMAIN).unwrap();
    assert!(crate::local::has_left(&layout, "http://stand-in", DOMAIN));
    assert_eq!(
        crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
        1
    );

    // 4. Domain rejoins while the fresh replica's drive list is still partial: `clear_left`
    //    restores the waiting put and post-stop hold state, and both wait until the list is whole.
    here.dev._replica.come_in_parts(&unit, false);
    here.dev
        ._replica
        .alter(&format!("DELETE FROM files_entries WHERE id = '{a}'"));
    crate::local::clear_left(&layout, "http://stand-in", DOMAIN).unwrap();
    here.restart();
    let asked = here.at_the_door();

    here.later(MINUTE);
    let flushed = here.dev.files.flush().unwrap();
    assert_eq!(flushed.len(), 1);
    assert!(flushed[0].held, "restored put waits while list is partial");
    here.dev.files.on_round().unwrap();
    here.dev.files.write_back(&mut here.wb).unwrap();
    assert!(asked.lock().unwrap().is_empty());
    assert!(!here.dev.files.local.unsure(DRIVE).unwrap().is_empty());
    assert!(here.dev.files.local.is_unwalked(DRIVE).unwrap());
    assert!(!crate::local::has_left(&layout, "http://stand-in", DOMAIN));
    assert_eq!(
        crate::local::waiting_of_left(&layout, "http://stand-in", DOMAIN),
        0
    );

    // 5. Once the full list arrives, the torn file is held (`Differs`) and the restored put lands.
    here.dev._replica.come_in_parts(&unit, true);
    here.passes(4);
    assert_eq!(here.to_check(), ["a.md"]);
    assert_eq!(here.on_the_drive(&a), Some(cid(WHOLE)));
    assert_eq!(here.on_the_drive(&b), Some(cid(MINE)));
    assert_eq!(here.queue(), Vec::new());
    let sent_mine: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, content)| *content == cid(MINE))
        .map(|(req, _)| req.clone())
        .collect();
    assert_eq!(sent_mine, [refused.request_id]);
}
