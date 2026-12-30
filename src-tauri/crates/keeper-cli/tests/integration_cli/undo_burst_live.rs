//! `keeper-cli files undo-burst` against a real keeper-hq on a real Postgres 18
//! and store. `undo_burst_live/serve.ts` starts one and writes the fixture file
//! `KEEPER_UNDO_BURST_FIXTURE` names; the tests are run one at a time:
//!
//! ```sh
//! KEEPER_UNDO_BURST_FIXTURE=<file> cargo nextest run -p keeper-cli \
//!   --run-ignored only -j 1 undo_burst_live   # but for three_thousand_events
//! ```
//!
//! Every test has a drive of its own in one domain, so each also shows that
//! another drive is not touched. A person's answers go through a real pty, and a
//! line that is cut goes through a relay ([`relay`]). Trees are compared whole:
//! every live path with its kind, content, size, mode and time.

#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "undo_burst_live/relay.rs"]
mod relay;
#[path = "undo_burst_live/stage.rs"]
mod stage;

use std::time::Duration;

use keeper_files::queue::{Pending, PendingOp, Queue};
use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::wire::WireOp;
use serde_json::Value;

use relay::Relay;
use stage::{delete, deletes, replace, Act, Scene};

const LEFT_ALONE: i32 = 5;
const DRY: i32 = 4;

/// `count` files in folders of ten, each folder in the one before the last.
fn nested(count: usize) -> Vec<(String, String)> {
    (0..count)
        .map(|at| {
            let folder = match at / 10 {
                0 => "a".to_owned(),
                n if n % 2 == 0 => format!("a/b{n}"),
                n => format!("a/b0/c{n}"),
            };
            (format!("{folder}/f{at:03}.txt"), format!("text {at}"))
        })
        .collect()
}

fn paths(count: usize, folder: &str) -> Vec<(String, String)> {
    (0..count)
        .map(|at| (format!("{folder}/n{at:03}.txt"), format!("{folder} {at}")))
        .collect()
}

#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn deletions_with_their_folders_come_back() {
    let scene = Scene::new("deletions", &nested(116));
    let before = scene.tree();
    let old = scene.hand("old");
    let gone = deletes(&scene.rows(&old), "all/a").len();
    assert_eq!(gone, 129, "files and the folders they are in");
    // One event holds 128 of them at most.
    let span = scene.burst(&old, &["all/a"]);
    assert_ne!(scene.tree(), before);

    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
    assert_eq!(scene.undoings(&span), 2, "each event went back whole");

    // Once more: nothing to do, nothing done.
    let head = scene.head();
    let again = scene.answered(&span, "yes");
    assert_eq!(again.code, 0, "{}", again.text);
    assert!(again.text.contains("nothing to undo"), "{}", again.text);
    assert_eq!(scene.head(), head);
}

#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn emptied_files_get_their_words_back() {
    let scene = Scene::new("emptied", &paths(131, "words"));
    let before = scene.tree();
    let old = scene.hand("old");
    let span = scene.each(&old, "all/words/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    assert_eq!(span.to - span.from + 1, 131, "an event each");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(run.text.contains("131 emptied files?"), "{}", run.text);
    assert_eq!(scene.tree(), before);
    assert_eq!(scene.undoings(&span), 131);
}

#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn files_set_back_are_as_they_were() {
    let scene = Scene::new("setback", &paths(24, "v"));
    let first = scene.contents("all/v/");
    scene.rewrite(&paths(24, "v"), "second ");
    let before = scene.tree();
    let old = scene.hand("old");
    let span = scene.each(&old, "all/v/", |row| {
        let (content, size) = &first[&row.path];
        replace(row, content, *size)
    });
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(
        run.text
            .contains("24 files set back to an earlier version?"),
        "{}",
        run.text
    );
    assert_eq!(scene.tree(), before);
}

/// All three at once, what came afterwards, and another device in the same
/// span.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn what_came_afterwards_stays_and_is_named() {
    let mut all = nested(116);
    all.extend(paths(131, "words"));
    all.extend(paths(24, "v"));
    all.extend(paths(5, "ben"));
    all.extend(paths(5, "d"));
    let scene = Scene::new("mixed", &all);
    let first = scene.contents("all/v/");
    scene.rewrite(&paths(24, "v"), "second ");
    let before = scene.lines();
    let old = scene.hand("old");
    let ben = scene.hand("ben");

    let a = scene.burst(&old, &["all/a"]);
    scene.each(&old, "all/d/", delete);
    // Another device deletes in the same span.
    scene.burst(&ben, &["all/ben/n000.txt"]);
    scene.each(&old, "all/words/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let c = scene.each(&old, "all/v/", |row| {
        let (content, size) = &first[&row.path];
        replace(row, content, *size)
    });
    // Its own move, creation and edit in the span are not taken back.
    scene.write(&old, "all/ben/n001.txt", "edited in the span");
    scene.write(&old, "all/ben/made.txt", "made in the span");
    let moved = scene.rename(&old, "all/ben/n002.txt", "n002-moved.txt");
    let span = a.to_seq(moved.max(c.to));

    // Afterwards: another device and the same one edit a file, one is renamed,
    // one is made anew at a deleted path in another case.
    scene.write(&ben, "all/words/n000.txt", "ben's words");
    scene.write(&old, "all/words/n001.txt", "the same device's words");
    scene.rename(&ben, "all/words/n002.txt", "elsewhere.txt");
    scene.write(&ben, "all/d/N000.TXT", "made anew");

    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    for said in [
        "all/words/n000.txt: changed afterwards by",
        "all/words/n001.txt: changed afterwards by",
        "all/words/elsewhere.txt: moved or renamed afterwards by",
        "all/d/n000.txt: something newer has its name: N000.TXT",
        "133 deletions, 128 emptied files and 24 files set back to an earlier version?",
        "on the same device",
        "Moved or renamed: 1",
        "Created: 1",
        "Edited: 1",
    ] {
        assert!(run.text.contains(said), "{said}\n{}", run.text);
    }
    let after = scene.lines();
    for (path, was) in &before {
        let now = after.get(path);
        let theirs = [
            "all/words/n000.txt",
            "all/words/n001.txt",
            "all/words/n002.txt",
            "all/d/n000.txt",
            "all/ben/n000.txt",
            "all/ben/n001.txt",
            "all/ben/n002.txt",
        ];
        if theirs.contains(&path.as_str()) {
            assert_ne!(now, Some(was), "{path} is what came afterwards");
        } else {
            assert_eq!(now, Some(was), "{path}");
        }
    }
    let new: Vec<&String> = after
        .keys()
        .filter(|path| !before.contains_key(*path))
        .collect();
    assert_eq!(
        new,
        [
            "all/ben/made.txt",
            "all/ben/n002-moved.txt",
            "all/d/N000.TXT",
            "all/words/elsewhere.txt"
        ]
    );
    assert_eq!(scene.text("all/words/n000.txt"), "ben's words");
    assert_eq!(scene.text("all/words/n001.txt"), "the same device's words");
    assert_eq!(scene.text("all/d/N000.TXT"), "made anew");

    let (head, tree) = (scene.head(), scene.tree());
    let again = scene.answered(&span, "yes");
    assert_eq!(again.code, LEFT_ALONE, "{}", again.text);
    assert_eq!((scene.head(), scene.tree()), (head, tree));
}

/// What the same device did to another drive in the same span stays, also in one
/// event with this drive's files.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn another_drive_is_not_touched() {
    let scene = Scene::new("this", &paths(3, "k"));
    let other = Scene::new("other", &paths(3, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    let first = scene.burst(&old, &["all/k/n000.txt"]);
    other.burst(&old, &["all/k/n000.txt"]);
    let theirs = other.rows(&old);
    let both = scene.change(&old, |rows| {
        let mut ops = deletes(rows, "all/k/n001.txt");
        ops.extend(deletes(&theirs, "all/k/n001.txt"));
        Some(ops)
    });
    let last = scene.burst(&old, &["all/k/n002.txt"]);
    assert!(first.from < both.from && both.to < last.to);
    let tree = other.tree();
    let run = scene.answered(&first.to_seq(last.to), "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
    assert_eq!(other.tree(), tree);
}

/// One event with several files, one of which moved on: the others come back,
/// each by itself.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn the_other_files_of_an_event_come_back_singly() {
    let scene = Scene::new("singly", &paths(6, "k"));
    let before = scene.lines();
    let old = scene.hand("old");
    let span = scene.burst(&old, &["all/k"]);
    let ben = scene.hand("ben");
    // A folder of the same name would keep all of them away; so it is a file.
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    let span = scene.change(&old, |rows| {
        Some(
            (0..6)
                .map(|at| replace(&rows[&format!("all/k/n00{at}.txt")], EMPTY_CONTENT_ID, 0))
                .collect(),
        )
    });
    scene.write(&ben, "all/k/n003.txt", "ben's");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(run.text.contains("all/k/n003.txt: changed afterwards"));
    let mut wanted = before;
    let after = scene.lines();
    wanted.insert("all/k/n003.txt".to_owned(), after["all/k/n003.txt"].clone());
    assert_eq!(after, wanted);
    assert_eq!(scene.text("all/k/n003.txt"), "ben's");
    assert_eq!(scene.undoings(&span), 5);
}

/// Judged again in the moment of the step: what changes between the preview and
/// the answer stays, in an event of its own and in one with others.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_change_after_the_preview_stays() {
    let scene = Scene::new("between", &paths(6, "k"));
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let one = scene.each(&old, "all/k/n000", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let several = scene.change(&old, |rows| {
        Some(
            (1..6)
                .map(|at| replace(&rows[&format!("all/k/n00{at}.txt")], EMPTY_CONTENT_ID, 0))
                .collect(),
        )
    });
    let span = one.to_seq(several.to);
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        scene.write(&ben, "all/k/n000.txt", "ben zero");
        scene.write(&ben, "all/k/n004.txt", "ben four");
    });
    assert!(run.text.contains("Left alone: 2."), "{}", run.text);
    assert_eq!(scene.undoings(&span), 4, "each of the others by itself");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    for path in ["all/k/n000.txt", "all/k/n004.txt"] {
        let said = format!("{path}: it was changed after this list was made");
        assert!(run.text.contains(&said), "{said}\n{}", run.text);
    }
    assert_eq!(scene.text("all/k/n000.txt"), "ben zero");
    assert_eq!(scene.text("all/k/n004.txt"), "ben four");
    for at in [1, 2, 3, 5] {
        assert_eq!(scene.text(&format!("all/k/n00{at}.txt")), format!("k {at}"));
    }
}

/// A newer file takes the name of one of several that one event deleted, after
/// the preview: only the server tells, and the others come back.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_name_taken_after_the_preview_stays() {
    let scene = Scene::new("taken", &paths(4, "k"));
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let span = scene.change(&old, |rows| {
        Some(
            (0..4)
                .flat_map(|at| deletes(rows, &format!("all/k/n00{at}.txt")))
                .collect(),
        )
    });
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        scene.write(&ben, "all/k/N002.txt", "newer");
    });
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    let said = "all/k/n002.txt: something newer has its name";
    assert!(run.text.contains(said), "{}", run.text);
    assert_eq!(scene.text("all/k/N002.txt"), "newer");
    assert_eq!(scene.undoings(&span), 3);
    for at in [0, 1, 3] {
        assert_eq!(scene.text(&format!("all/k/n00{at}.txt")), format!("k {at}"));
    }
}

/// The folder of a file is renamed between the preview and the step, or one
/// above it: the file does not turn up where nobody was told.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_folder_renamed_after_the_preview_keeps_its_files_away() {
    let scene = Scene::new("renamed", &[paths(3, "k/deep"), paths(2, "m")].concat());
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let a = scene.each(&old, "all/k/deep/n000", delete);
    scene.each(&old, "all/k/deep/n001", |row| {
        replace(row, EMPTY_CONTENT_ID, 0)
    });
    let b = scene.each(&old, "all/m/n000", delete);
    let span = a.to_seq(b.to);
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        scene.rename(&ben, "all/k", "k-new");
    });
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    for name in ["n000", "n001"] {
        let said = format!("all/k/deep/{name}.txt: its folder was renamed or moved meanwhile");
        assert!(run.text.contains(&said), "{said}\n{}", run.text);
    }
    assert!(!scene.lines().contains_key("all/k-new/deep/n000.txt"));
    assert_eq!(scene.text("all/k-new/deep/n001.txt"), "");
    assert_eq!(scene.text("all/m/n000.txt"), "m 0");
    // A second preview shows the new place, and there they come back.
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(
        run.text.contains("all/k-new/deep/: n000.txt"),
        "{}",
        run.text
    );
    assert_eq!(scene.text("all/k-new/deep/n000.txt"), "k/deep 0");
    assert_eq!(scene.text("all/k-new/deep/n001.txt"), "k/deep 1");
}

/// What waits on this device is not sent by any form of the command.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn nothing_that_waits_goes_out() {
    let scene = Scene::new("waits", &paths(3, "k"));
    let old = scene.hand("old");
    let span = scene.burst(&old, &["all/k/n000.txt"]);
    let ls = scene.new.files(&["ls", "--drive", &scene.drive]);
    assert_eq!(ls.code, 0, "{}", ls.text);
    scene.new.leave_a_commit();
    let list = scene
        .new
        .files(&["undo-burst", "--drive", &scene.drive, "--list"]);
    assert_eq!(list.code, 0, "{}", list.text);
    assert_eq!(scene.new.waiting_commits(), 1, "after --list");
    scene.piped(&span, true, "");
    assert_eq!(scene.new.waiting_commits(), 1, "after --json");
    scene.piped(&span, false, "yes\n");
    assert_eq!(scene.new.waiting_commits(), 1, "after a pipe");
    scene.answered(&span, "no");
    assert_eq!(scene.new.waiting_commits(), 1, "after a no");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.new.waiting_commits(), 1, "after a yes");
    assert_eq!(scene.new.private_states(), 0);
    // It would go out by a verb that links the state.
    scene.new.files(&["ls", "--drive", &scene.drive]);
    assert_eq!(scene.new.waiting_commits(), 0, "the commit was one to send");
}

/// A text that comes back is not passed for its person's own words: the mark
/// goes, whether the event goes back whole or its files singly, and the preview
/// says so. A file that was deleted keeps its bytes and its mark.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn the_mark_of_a_persons_own_words_comes_off() {
    let scene = Scene::new("marks", &paths(5, "k"));
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let rows = scene.rows(&old);
    let entry = |at: usize| rows[&format!("all/k/n00{at}.txt")].id.clone();
    for at in 0..4 {
        old.mark(&entry(at));
    }
    let a = scene.each(&old, "all/k/n000", |row| replace(row, EMPTY_CONTENT_ID, 0));
    scene.change(&old, |rows| {
        Some(
            [1, 2, 4]
                .map(|at| replace(&rows[&format!("all/k/n00{at}.txt")], EMPTY_CONTENT_ID, 0))
                .to_vec(),
        )
    });
    let b = scene.each(&old, "all/k/n003", delete);
    let span = a.to_seq(b.to);
    scene.each(&ben, "all/k/n002", |row| {
        let mut op = replace(row, EMPTY_CONTENT_ID, 0);
        if let WireOp::Replace { mtime_ms, .. } = &mut op {
            *mtime_ms = Some(1);
        }
        op
    });
    let run = scene.answered(&span, "no");
    assert!(
        run.text
            .contains("The mark that its text is its person's own is taken off 2 files"),
        "{}",
        run.text
    );
    assert!(old.is_marked(&entry(0)), "a no changes nothing");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    for at in [0, 1] {
        assert!(!old.is_marked(&entry(at)), "{at}");
        assert_eq!(scene.text(&format!("all/k/n00{at}.txt")), format!("k {at}"));
    }
    assert!(old.is_marked(&entry(2)), "a file left alone is left alone");
    assert!(old.is_marked(&entry(3)), "the same bytes, the same mark");
    assert_eq!(scene.text("all/k/n003.txt"), "k 3");
}

/// A mark that nobody can take off keeps its file as it is.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn no_other_bytes_under_a_mark_that_stays() {
    let scene = Scene::new("markstays", &paths(2, "k"));
    let old = scene.hand("old");
    let entry = scene.rows(&old)["all/k/n000.txt"].id.clone();
    old.mark(&entry);
    let span = scene.each(&old, "all/k/n000", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {
        relay.deny("files.resource_of");
    });
    assert_eq!(run.code, 1, "{}", run.text);
    assert!(run.text.contains("Still open: 1 file"), "{}", run.text);
    assert_eq!(scene.text("all/k/n000.txt"), "");
    relay.up();
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.text("all/k/n000.txt"), "k 0");
    assert!(!old.is_marked(&entry));
}

/// Emptied, then deleted, and the words are gone from the server: the file comes
/// back empty, and is counted once, as back in part.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_file_back_in_part_is_counted_once() {
    let scene = Scene::new("part", &paths(4, "part"));
    let old = scene.hand("old");
    let words = scene.contents("all/part/");
    let a = scene.each(&old, "all/part/n00", |row| {
        replace(row, EMPTY_CONTENT_ID, 0)
    });
    let b = scene.burst(
        &old,
        &[
            "all/part/n000.txt",
            "all/part/n001.txt",
            "all/part/n002.txt",
        ],
    );
    let span = a.to_seq(b.to);
    // One is gone before the preview, one between it and the step.
    scene.fixture.gone(&words["all/part/n000.txt"].0);
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        scene.fixture.gone(&words["all/part/n001.txt"].0);
    });
    let (shown, done) = run
        .text
        .split_once("changes nothing: yes")
        .expect("a question");
    assert!(
        shown.contains("Back only in part, for something of it stays: 1."),
        "{shown}"
    );
    assert!(
        shown.contains("all/part/n000.txt: its earlier content was removed"),
        "{shown}"
    );
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(done.contains("Back: 2 files and folders."), "{done}");
    assert!(
        done.contains("Back only in part, for something of it stays: 2."),
        "{done}"
    );
    assert!(!done.contains("Left alone"), "{done}");
    for name in ["n000", "n001"] {
        let said = format!("all/part/{name}.txt: its earlier content was removed");
        assert!(done.contains(&said), "{done}");
        assert_eq!(scene.text(&format!("all/part/{name}.txt")), "");
    }
    for at in [2, 3] {
        assert_eq!(
            scene.text(&format!("all/part/n00{at}.txt")),
            format!("part {at}")
        );
    }
}

/// What the running keeper of this computer has not sent yet, as far as it can
/// be read; and where it cannot, that is said.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn unsent_changes_of_the_other_keeper_keep_their_file() {
    let scene = Scene::new("elsewhere", &paths(3, "k"));
    let old = scene.hand("old");
    let rows = scene.rows(&old);
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let run = scene.answered(&span, "no");
    assert!(
        !run.text.contains("keeper on this computer"),
        "{}",
        run.text
    );

    let app = scene.new.app_files();
    std::fs::create_dir_all(app.join("live-drafts")).expect("its state");
    std::fs::write(app.join("files-queue.json"), "not a queue").expect("its queue");
    let run = scene.answered(&span, "no");
    assert!(run.text.contains("cannot be told"), "{}", run.text);

    let put = |entry: &str| Pending {
        request_id: "r".to_owned(),
        drive: scene.drive.clone(),
        op: PendingOp::Replace {
            entry_id: entry.to_owned(),
            expected_revision: "1".to_owned(),
            parent_id: "p".to_owned(),
            name: "n".to_owned(),
        },
        content_id: EMPTY_CONTENT_ID.to_owned(),
        size: 0,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: false,
        landed: false,
        domain: None,
        membership: None,
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    let queue = Queue::new(app.join("files-queue.json"));
    queue
        .save([&put(&rows["all/k/n001.txt"].id)])
        .expect("its queue");
    let draft = stage::sha256(rows["all/k/n002.txt"].id.as_bytes());
    std::fs::write(app.join(format!("live-drafts/{draft}.json")), "{}").expect("a draft");
    let before = std::fs::read(app.join("files-queue.json")).expect("its queue");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(run.text.contains("other changes are not seen here"));
    for name in ["n001", "n002"] {
        let said = format!("all/k/{name}.txt: keeper on this computer has a change of it");
        assert!(run.text.contains(&said), "{said}\n{}", run.text);
        assert_eq!(scene.text(&format!("all/k/{name}.txt")), "");
    }
    assert_eq!(scene.text("all/k/n000.txt"), "k 0");
    let after = std::fs::read(app.join("files-queue.json")).expect("its queue");
    assert!(before == after, "its state is only read");
}

/// The list and the preview go by where a file was when it was changed, and name
/// only the events of this drive.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_file_counts_where_it_was_then() {
    let scene = Scene::new("then", &paths(12, "k"));
    let other = Scene::new("later", &paths(12, "o"));
    let old = scene.hand("old");
    other.burst(&old, &["all/o/n000.txt"]);
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let last = other.burst(&old, &["all/o/n001.txt"]);
    // At this revision the server takes such a move only from the device that
    // wrote the rows last.
    scene.move_to(&old, "all/k/", &other);

    let list = |of: &Scene| {
        let run = of
            .new
            .files(&["undo-burst", "--drive", &of.drive, "--list"]);
        assert_eq!(run.code, 0, "{}", run.text);
        run.text
    };
    let words = format!("--from-seq {} --to-seq {}", span.from, span.to);
    let here = list(&scene);
    assert!(here.contains("0 deleted, 12 emptied"), "{here}");
    assert!(here.contains(&words), "{words}\n{here}");
    assert!(list(&other).contains("times in America/Los_Angeles: 0"));

    let wide = stage::Did {
        from: span.from - 1,
        to: last.to,
    };
    let run = scene.answered(&wide, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    let bounds = format!("Its events there: {} to {}.", span.from, span.to);
    assert!(run.text.contains(&bounds), "{bounds}\n{}", run.text);
    assert!(run.text.contains("Left alone: 12."), "{}", run.text);
    assert!(run.text.contains("moved or renamed afterwards"));
}

/// A file the device made and deleted in the span comes back, named as such.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_file_made_and_deleted_in_the_span_is_named_so() {
    let scene = Scene::new("made", &paths(2, "k"));
    let old = scene.hand("old");
    let first = scene.each(&old, "all/k/n000", delete);
    scene.write(&old, "all/k/made.txt", "short");
    let last = scene.burst(&old, &["all/k/made.txt"]);
    let run = scene.answered(&first.to_seq(last.to), "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    let said = "Of these made and deleted in this time: 1\n    all/k/: made.txt";
    assert!(run.text.contains(said), "{}", run.text);
    assert_eq!(scene.text("all/k/made.txt"), "short");
}

/// The command that goes on does not fail on the list the first one wrote.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn the_way_on_leaves_the_list_out() {
    let scene = Scene::new("wayon", &paths(6, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    let mut args = scene.args(&span);
    let file = scene.scratch().join("list.txt");
    args.extend([
        "--list-to".to_owned(),
        file.to_str().expect("a path").to_owned(),
    ]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    relay.down_after(2);
    let run = new.terminal(&args, Act::Say("yes"), &|| {});
    assert_eq!(run.code, 1, "{}", run.text);
    assert!(
        run.text
            .contains("Run the same command without --list-to, or with a new file for it"),
        "{}",
        run.text
    );
    relay.up();
    let run = new.terminal(&args[..args.len() - 2], Act::Say("yes"), &|| {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
}

/// A killed run leaves its private state, and the next one removes that and
/// nothing else: not what a person called alike, not what has no marker, and not
/// what a link leads to.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn only_its_own_private_state_is_removed() {
    let scene = Scene::new("private", &paths(4, "k"));
    let old = scene.hand("old");
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Kill(1), || {});
    assert_eq!(run.code, -1, "{}", run.text);
    assert_eq!(scene.new.private_states(), 1);

    let place = scene.new.private_place();
    let killed = std::fs::read_dir(&place).expect("its place").flatten();
    let marker = ".made-by-keeper-undo-burst";
    let says = killed
        .map(|found| std::fs::read(found.path().join(marker)).expect("its marker"))
        .next()
        .expect("the killed run's");
    let far = scene.scratch().join("far");
    let theirs = [
        scene.new.state().join("undo-burst-backup"),
        place.join("run-of-mine"),
        far.clone(),
    ];
    for folder in &theirs {
        std::fs::create_dir_all(folder).expect("a folder");
        std::fs::write(folder.join("words"), "a person's").expect("words");
    }
    std::fs::write(far.join(marker), says).expect("a marker");
    std::os::unix::fs::symlink(&far, place.join("run-link")).expect("a link");

    let run = scene.answered(&span, "no");
    assert_eq!(run.code, DRY, "{}", run.text);
    for folder in &theirs {
        let words = std::fs::read_to_string(folder.join("words"));
        assert_eq!(words.ok().as_deref(), Some("a person's"), "{folder:?}");
    }
    assert_eq!(
        scene.new.private_states(),
        2,
        "the person's folder and link"
    );
}

/// The mark comes off for one file, once nothing speaks against its step: where
/// its words are gone already it keeps the mark, whatever becomes of the other
/// files of its event.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_mark_stays_where_the_words_are_gone() {
    let scene = Scene::new("markkept", &paths(3, "markkept"));
    let old = scene.hand("old");
    let words = scene.contents("all/markkept/");
    let rows = scene.rows(&old);
    let entry = |at: usize| rows[&format!("all/markkept/n00{at}.txt")].id.clone();
    old.mark(&entry(0));
    old.mark(&entry(1));
    let span = scene.change(&old, |rows| {
        Some(
            (0..3)
                .map(|at| {
                    let path = format!("all/markkept/n00{at}.txt");
                    replace(&rows[&path], EMPTY_CONTENT_ID, 0)
                })
                .collect(),
        )
    });
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        scene.fixture.gone(&words["all/markkept/n000.txt"].0);
    });
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    let said = "all/markkept/n000.txt: its earlier content was removed";
    assert!(run.text.contains(said), "{}", run.text);
    assert!(old.is_marked(&entry(0)), "not changed, so still marked");
    assert_eq!(scene.text("all/markkept/n000.txt"), "");
    assert!(!old.is_marked(&entry(1)));
    for at in [1, 2] {
        let path = format!("all/markkept/n00{at}.txt");
        assert_eq!(scene.text(&path), format!("markkept {at}"));
    }
}

/// Refused in the moment after its mark came off: that is said by name.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_file_that_only_lost_its_mark_is_named() {
    let scene = Scene::new("marklost", &paths(1, "marklost"));
    let old = scene.hand("old");
    let words = scene.contents("all/marklost/");
    let entry = scene.rows(&old)["all/marklost/n000.txt"].id.clone();
    old.mark(&entry);
    let span = scene.each(&old, "all/marklost/", |row| {
        replace(row, EMPTY_CONTENT_ID, 0)
    });
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    let (fixture, id) = (
        scene.fixture.clone(),
        words["all/marklost/n000.txt"].0.clone(),
    );
    relay.before(1, move || fixture.gone(&id));
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    let said = "all/marklost/n000.txt: not changed, but no longer marked as a person's own words: \
                its earlier content was removed";
    assert!(run.text.contains(said), "{}", run.text);
    assert!(!old.is_marked(&entry), "it is not put back");
    assert_eq!(scene.text("all/marklost/n000.txt"), "");
}

/// The mark is off before the bytes go, not only after.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_mark_is_off_before_the_bytes_go() {
    let scene = Scene::new("markwhen", &paths(2, "k"));
    let old = scene.hand("old");
    let rows = scene.rows(&old);
    let entry = |at: usize| rows[&format!("all/k/n00{at}.txt")].id.clone();
    old.mark(&entry(1));
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    // The newest event is undone first: that of the marked file.
    let (fixture, marked) = (scene.fixture.clone(), entry(1));
    let (tell, told) = std::sync::mpsc::channel();
    relay.before(1, move || {
        let marked = fixture.hand("ben").is_marked(&marked);
        tell.send(marked).expect("told");
    });
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(told.recv(), Ok(false), "off when the bytes go");
    assert!(!old.is_marked(&entry(1)));
    assert_eq!(scene.text("all/k/n001.txt"), "k 1");
}

/// The mark comes in the very moment the bytes go: the second look finds it.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_mark_set_as_the_bytes_go_comes_off() {
    let scene = Scene::new("marknow", &paths(1, "k"));
    let old = scene.hand("old");
    let entry = scene.rows(&old)["all/k/n000.txt"].id.clone();
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    let (fixture, id) = (scene.fixture.clone(), entry.clone());
    relay.before(1, move || fixture.hand("ben").mark(&id));
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.text("all/k/n000.txt"), "k 0");
    assert!(
        !old.is_marked(&entry),
        "an older text is not passed for new words"
    );
}

/// The plain reversal of one event takes the mark off before the bytes go.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn files_reverse_takes_the_mark() {
    let scene = Scene::new("reverse", &paths(1, "k"));
    let old = scene.hand("old");
    let entry = scene.rows(&old)["all/k/n000.txt"].id.clone();
    old.mark(&entry);
    scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    let (fixture, marked) = (scene.fixture.clone(), entry.clone());
    let (tell, told) = std::sync::mpsc::channel();
    relay.before(1, move || {
        let marked = fixture.hand("ben").is_marked(&marked);
        tell.send(marked).expect("told");
    });
    let run = new.files(&["reverse", &scene.last_event()]);
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(told.recv(), Ok(false), "off when the bytes go");
    assert_eq!(scene.text("all/k/n000.txt"), "k 0");
    assert!(!old.is_marked(&entry));
}

/// Something was changed before the rights went: that is no refused command.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn rights_that_go_after_a_step_are_no_refused_command() {
    let scene = Scene::new("rightsgo", &paths(1, "k"));
    let old = scene.hand("old");
    let a = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let b = scene.burst(&old, &["all/k/n000.txt"]);
    let relay = Relay::to(&scene.fixture.url);
    let sam = scene.device("sam").through(&relay.url);
    let fixture = scene.fixture.clone();
    relay.before(2, move || fixture.only_reads("sam"));
    let span = a.to_seq(b.to);
    let run = scene.at_terminal(&sam, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(
        run.text
            .contains("Back only in part, for something of it stays: 1."),
        "{}",
        run.text
    );
    assert!(run.text.contains("(forbidden)"), "{}", run.text);
    assert_eq!(scene.text("all/k/n000.txt"), "");
}

/// The other keeper's queue could be read for the preview and cannot be after:
/// its files are left alone.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_queue_that_can_no_longer_be_read_keeps_the_files() {
    let scene = Scene::new("unread", &paths(2, "k"));
    let old = scene.hand("old");
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let app = scene.new.app_files();
    std::fs::create_dir_all(&app).expect("its state");
    let queue = app.join("files-queue.json");
    std::fs::write(&queue, "[]").expect("its queue");
    let (head, tree) = (scene.head(), scene.tree());
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        std::fs::write(&queue, "cut in the mid").expect("its queue");
    });
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    let said = "all/k/n000.txt: whether keeper on this computer has a change of it can no longer";
    assert!(run.text.contains(said), "{}", run.text);
    assert_eq!((scene.head(), scene.tree()), (head, tree));
    // Told before the yes, it is the person's to decide.
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(run.text.contains("cannot be told"), "{}", run.text);
}

/// Four questions run side by side, and their count is written.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn the_preview_asks_four_at_once_and_counts() {
    let scene = Scene::new("four", &paths(12, "k"));
    let old = scene.hand("old");
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    relay.count("files.preview_reversal");
    let run = scene.at_terminal(&new, &span, &[], Act::Say("no"), || {});
    assert_eq!(run.code, DRY, "{}", run.text);
    assert_eq!(relay.at_most(), 4);
    for said in [
        "Looking at changes: 1 of 12",
        "Looking at changes: 12 of 12",
    ] {
        assert!(run.text.contains(said), "{said}\n{}", run.text);
    }
}

/// How long the preview and the steps of 3,000 events take. Run by itself, with
/// `cargo test … -- --ignored --nocapture three_thousand`: it is longer than
/// nextest lets a test be.
#[test]
#[ignore = "requires undo_burst_live/serve.ts, and minutes"]
fn three_thousand_events() {
    let scene = Scene::new("many", &paths(3000, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    let rows = scene.rows(&old);
    let files: Vec<_> = rows
        .values()
        .filter(|row| row.path.starts_with("all/k/"))
        .collect();
    let mut dids = Vec::new();
    std::thread::scope(|scope| {
        let lanes: Vec<_> = files
            .chunks(files.len().div_ceil(8))
            .map(|chunk| {
                let old = &old;
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|row| old.sent(vec![replace(row, EMPTY_CONTENT_ID, 0)]))
                        .collect::<Vec<u64>>()
                })
            })
            .collect();
        for lane in lanes {
            dids.extend(lane.join().expect("a lane"));
        }
    });
    let span = stage::Did {
        from: *dids.iter().min().expect("events"),
        to: *dids.iter().max().expect("events"),
    };
    assert_eq!(dids.len(), 3000);
    let started = std::time::Instant::now();
    let run = scene.answered(&span, "no");
    eprintln!("preview: {:?}", started.elapsed());
    assert_eq!(run.code, DRY, "{}", run.text);
    if std::env::var_os("KEEPER_UNDO_BURST_PREVIEW_ONLY").is_some() {
        return;
    }
    let started = std::time::Instant::now();
    let run = scene.answered(&span, "yes");
    eprintln!("preview and steps: {:?}", started.elapsed());
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
}

/// A burst whose files were changed twice, some in one event: every step is
/// killed after, and the next run goes on.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_run_killed_after_any_step_goes_on() {
    let mut steps = 0;
    let mut kill_after = 1;
    loop {
        let scene = Scene::new(&format!("killed{kill_after}"), &paths(5, "k"));
        let before = scene.tree();
        let old = scene.hand("old");
        let a = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
        let b = scene.burst(&old, &["all/k"]);
        let span = a.to_seq(b.to);
        // Kill the first run after `kill_after` steps, and the next after one.
        let run = scene.at_terminal(&scene.new, &span, &[], Act::Kill(kill_after), || {});
        assert_eq!(run.code, -1, "killed: {}", run.text);
        assert_eq!(scene.new.private_states(), 1, "killed with its state there");
        steps = steps.max(run.of);
        let run = scene.at_terminal(&scene.new, &span, &[], Act::Kill(1), || {});
        if run.code == -1 {
            let run = scene.answered(&span, "yes");
            assert_eq!(run.code, 0, "{}", run.text);
        }
        assert_eq!(scene.new.private_states(), 0, "the next run removed it");
        assert_eq!(scene.tree(), before, "killed after {kill_after}");
        assert_eq!(scene.undoings(&span), steps, "killed after {kill_after}");
        kill_after += 1;
        if kill_after > steps {
            break;
        }
    }
    assert_eq!(steps, 6, "one deletion and five replacements");
}

#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_server_that_goes_away_is_told_and_gone_on_with() {
    let scene = Scene::new("away", &paths(8, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    relay.down_after(3);
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 1, "{}", run.text);
    assert!(run.text.contains("Still open: "), "{}", run.text);
    assert!(run.text.contains("goes on from here"), "{}", run.text);
    // While it is away nothing is asked and nothing is said to be done.
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 1, "{}", run.text);
    relay.up();
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
    assert_eq!(scene.undoings(&span), 8);
}

/// The server did a step and its answer was lost: it is asked again under the
/// same id, and does nothing twice.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_lost_answer_does_nothing_twice() {
    let scene = Scene::new("lost", &paths(4, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    let a = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let b = scene.burst(&old, &["all/k"]);
    let span = a.to_seq(b.to);
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    relay.lose(&[1, 3]);
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(relay.lost() >= 2, "answers were lost");
    assert_eq!(scene.tree(), before);
    assert_eq!(scene.undoings(&span), 5);
}

#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn nothing_changes_without_a_yes() {
    let scene = Scene::new("unasked", &paths(3, "k"));
    let old = scene.hand("old");
    let span = scene.burst(&old, &["all/k"]);
    let (head, tree) = (scene.head(), scene.tree());
    for answer in ["no", "y", "YES", "yes please", ""] {
        let run = scene.answered(&span, answer);
        assert_eq!(run.code, DRY, "{answer}: {}", run.text);
        assert!(run.text.contains("Nothing was changed."), "{}", run.text);
    }
    // The terminal is closed at the question.
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Leave, || {});
    assert_eq!(run.code, DRY, "{}", run.text);
    // A `yes` through a pipe is nobody's.
    for json in [false, true] {
        let run = scene.piped(&span, json, "yes\n");
        assert_eq!(run.code, DRY, "{}", run.text);
        if json {
            let answer: Value = serde_json::from_str(&run.text).expect("one answer");
            assert_eq!(answer["changed"], false);
            assert_eq!(answer["comes_back"].as_array().map(Vec::len), Some(4));
        } else {
            assert!(run.text.contains("no terminal to ask at"), "{}", run.text);
        }
    }
    // At a terminal, `--json` is a script's.
    let run = scene.at_terminal(&scene.new, &span, &["--json"], Act::Watch, || {});
    assert_eq!(run.code, DRY, "{}", run.text);
    assert_eq!((scene.head(), scene.tree()), (head, tree));
}

/// A step the server refused gets another id once the cause is gone.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_refused_step_passes_when_the_cause_is_gone() {
    let scene = Scene::new("refused", &paths(2, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let span = scene.burst(&old, &["all/k/n000.txt"]);
    // A file made after the preview has the name, so the server refuses.
    let run = scene.at_terminal(&scene.new, &span, &[], Act::Say("yes"), || {
        scene.write(&ben, "all/k/N000.txt", "in the way");
    });
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(
        run.text.contains("something newer has its name"),
        "{}",
        run.text
    );
    scene.burst(&ben, &["all/k/N000.txt"]);
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
}

/// A newer folder at the place of a deleted one keeps it and all in it away,
/// told in one line; once it has another name, everything comes back.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_newer_folder_keeps_the_old_one_away() {
    let scene = Scene::new("folder", &nested(15));
    let before = scene.lines();
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let span = scene.burst(&old, &["all/a"]);
    scene.folder(&ben, "all/A");
    scene.write(&ben, "all/A/F000.TXT", "newer");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    let said = "all/a and 17 in it: something newer has its name: A";
    assert!(run.text.contains(said), "{}", run.text);
    assert_eq!(scene.text("all/A/F000.TXT"), "newer");
    scene.rename(&ben, "all/A", "A-new");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    let mut after = scene.lines();
    after.retain(|path, _| !path.starts_with("all/A-new"));
    assert_eq!(after, before);
}

/// The same name in another Unicode form is the same name to the server.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_name_in_another_form_is_in_the_way() {
    let scene = Scene::new(
        "forms",
        &[(
            "k/za\u{17c}\u{f3}\u{142}\u{107}.txt".to_owned(),
            "words".to_owned(),
        )],
    );
    let old = scene.hand("old");
    let ben = scene.hand("ben");
    let span = scene.burst(&old, &["all/k/za\u{17c}\u{f3}\u{142}\u{107}.txt"]);
    let other = "all/k/ZAz\u{307}o\u{301}\u{141}C\u{301}.txt";
    scene.write(&ben, other, "newer");
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(
        run.text.contains("something newer has its name: ZAz"),
        "{}",
        run.text
    );
    assert_eq!(scene.text(other), "newer");
}

/// Bytes of the undoing device that wait to be sent, for a file of the burst.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn an_unsent_change_of_this_device_keeps_its_file() {
    let scene = Scene::new("unsent", &paths(3, "k"));
    let old = scene.hand("old");
    let relay = Relay::to(&scene.fixture.url);
    let new = scene.new.through(&relay.url);
    let span = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    // The rows are here; then a put is made with the server away, and waits.
    let ls = new.files(&["ls", "--drive", &scene.drive, "all/k"]);
    assert_eq!(ls.code, 0, "{}", ls.text);
    relay.down_after(0);
    let words = scene.file("my own words");
    let put = new.files(&[
        "put",
        "--file",
        &words,
        "--drive",
        &scene.drive,
        "all/k/n001.txt",
    ]);
    assert_eq!(put.code, 4, "it waits: {}", put.text);
    relay.up();
    let queue = std::fs::read(new.state().join("files-queue.json")).expect("the queue");
    let run = scene.at_terminal(&new, &span, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(
        run.text
            .contains("all/k/n001.txt: this device has a change of it that was not sent yet"),
        "{}",
        run.text
    );
    assert_eq!(scene.text("all/k/n001.txt"), "");
    assert_eq!(scene.text("all/k/n000.txt"), "k 0");
    let still = std::fs::read(new.state().join("files-queue.json")).expect("the queue");
    assert!(queue == still, "the queue was not touched");
    // They arrive as an ordinary change, not as a conflict copy.
    let ls = new.files(&["ls", "--drive", &scene.drive, "all/k"]);
    assert_eq!(ls.code, 0, "{}", ls.text);
    assert_eq!(scene.text("all/k/n001.txt"), "my own words");
    assert_eq!(scene.lines().len(), 6, "no copy beside it");
}

/// A file in the drive's folder on the undoing device that somebody wrote in and
/// that was not sent: the words stay, and so does the file.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn words_in_the_drives_folder_keep_their_file() {
    let scene = Scene::new("folderwords", &paths(3, "k"));
    let old = scene.hand("old");
    let folder = scene.scratch().join("drive");
    std::fs::create_dir_all(&folder).expect("a folder");
    let place = folder.to_str().expect("a path");
    let set = scene.new.files(&["folder", "--drive", &scene.drive, place]);
    assert_eq!(set.code, 0, "{}", set.text);
    for name in ["all/k/n001.txt", "all/k/n002.txt"] {
        let here = scene
            .new
            .files(&["materialize", "--drive", &scene.drive, name]);
        assert_eq!(here.code, 0, "{}", here.text);
    }
    std::fs::write(folder.join("all/k/n001.txt"), "written here").expect("words");
    let span = scene.burst(
        &old,
        &["all/k/n000.txt", "all/k/n001.txt", "all/k/n002.txt"],
    );
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(
        run.text
            .contains("all/k/n001.txt: this device has a change of it that was not sent yet"),
        "{}",
        run.text
    );
    assert_eq!(scene.text("all/k/n000.txt"), "k 0");
    assert_eq!(scene.text("all/k/n002.txt"), "k 2");
    assert!(!scene.lines().contains_key("all/k/n001.txt"));
    let words = std::fs::read_to_string(folder.join("all/k/n001.txt")).expect("the words");
    assert_eq!(words, "written here");
}

/// A device that set back its own words did what a person wanted.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_device_that_set_back_its_own_words_is_not_undone() {
    let scene = Scene::new("own", &paths(1, "k"));
    let first = scene.contents("all/k/");
    let old = scene.hand("old");
    scene.write(&old, "all/k/n000.txt", "its own second");
    // The same bytes once more, by somebody else, are no version of theirs.
    scene.each(&scene.hand("ben"), "all/k/", |row| {
        replace(row, &row.content, row.size)
    });
    let span = scene.each(&old, "all/k/", |row| {
        let (content, size) = &first[&row.path];
        replace(row, content, *size)
    });
    let tree = scene.tree();
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(
        run.text
            .contains("the version it replaced was this device's own: 1"),
        "{}",
        run.text
    );
    assert_eq!(scene.tree(), tree);
}

/// The server says who may: an editor not another person's changes, a reader
/// none.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn the_server_decides_who_may() {
    let scene = Scene::new("rights", &paths(3, "k"));
    let old = scene.hand("old");
    // Two layers, of which only single reversals could take off the lower.
    let a = scene.each(&old, "all/k/", |row| replace(row, EMPTY_CONTENT_ID, 0));
    let b = scene.burst(&old, &["all/k/n000.txt"]);
    let span = a.to_seq(b.to);
    let (head, tree) = (scene.head(), scene.tree());
    for who in ["eve", "rob"] {
        let run = scene.at_terminal(&scene.device(who), &span, &[], Act::Say("yes"), || {});
        assert_eq!(run.code, 2, "{who}: {}", run.text);
        assert!(run.text.contains("forbidden"), "{who}: {}", run.text);
    }
    assert_eq!((scene.head(), scene.tree()), (head, tree));
}

/// An undoing is an event: it can be undone, and then stays so.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn an_undoing_that_was_undone_stays_undone() {
    let scene = Scene::new("reundone", &paths(2, "k"));
    let old = scene.hand("old");
    let span = scene.burst(&old, &["all/k/n000.txt"]);
    // By the very device of the burst, in a span that has no end yet: its own
    // reversals are no part of the burst.
    let open = span.to_seq(u64::MAX / 2);
    let same = scene.device("old");
    drop(old);
    let run = scene.at_terminal(&same, &open, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    let there = scene.tree();
    let run = scene.at_terminal(&same, &open, &[], Act::Say("yes"), || {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(run.text.contains("nothing to undo"), "{}", run.text);
    assert_eq!(scene.tree(), there);

    let undoing = scene.last_event();
    let reversed = scene.new.files(&["reverse", &undoing]);
    assert_eq!(reversed.code, 0, "{}", reversed.text);
    let tree = scene.tree();
    assert_ne!(tree, there);
    let run = scene.answered(&span, "yes");
    assert_eq!(run.code, LEFT_ALONE, "{}", run.text);
    assert!(
        run.text
            .contains("it was brought back, and that was undone afterwards by"),
        "{}",
        run.text
    );
    assert_eq!(scene.tree(), tree);
}

/// The list shows the burst with the words that undo it, the span may be given
/// by time, and the whole list goes to a new file of one's own.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn a_burst_is_found_by_the_list_and_by_time() {
    use std::os::unix::fs::PermissionsExt as _;

    let scene = Scene::new("listed", &paths(12, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    // The span begins at a second of its own.
    std::thread::sleep(Duration::from_millis(1_100));
    let span = scene.burst(&old, &["all/k"]);
    let list = scene
        .new
        .files(&["undo-burst", "--drive", &scene.drive, "--list"]);
    assert_eq!(list.code, 0, "{}", list.text);
    let words = format!(
        "--device {} --from-seq {} --to-seq {}",
        scene.old_client(),
        span.from,
        span.to
    );
    assert!(list.text.contains(&words), "{words}\n{}", list.text);
    assert!(list.text.contains("13 deleted, 0 emptied, 0 set back"));
    assert!(list.text.contains("America/Los_Angeles"), "{}", list.text);
    let line = list
        .text
        .lines()
        .find(|line| line.starts_with("20") && line.contains(" to "))
        .expect("the burst's times")
        .to_owned();
    let (from, to) = line.split_once(" to ").expect("two times");

    let file = scene.scratch().join("all.txt");
    let file = file.to_str().expect("a path");
    let args = [
        "undo-burst",
        "--drive",
        &scene.drive,
        "--device",
        &scene.old_client(),
        "--from",
        from,
        "--to",
        to,
        "--list-to",
        file,
    ];
    let run = scene.new.terminal(&args, Act::Say("no"), &|| {});
    assert_eq!(run.code, DRY, "{}", run.text);
    let whole = std::fs::read_to_string(file).expect("the list");
    assert_eq!(whole.matches("all/k/n0").count(), 12, "{whole}");
    let mode = std::fs::metadata(file).expect("the list").permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    // Never over a file.
    let run = scene.new.terminal(&args, Act::Watch, &|| {});
    assert_eq!(run.code, 2, "{}", run.text);
    // Nor into the folder of a drive.
    let folder = scene.scratch().join("drive");
    std::fs::create_dir_all(folder.join("in")).expect("a folder");
    let set = scene.new.files(&[
        "folder",
        "--drive",
        &scene.drive,
        folder.to_str().expect("a path"),
    ]);
    assert_eq!(set.code, 0, "{}", set.text);
    let inside = folder.join("in/all.txt");
    let mut args = args;
    args[10] = inside.to_str().expect("a path");
    let run = scene.new.terminal(&args, Act::Watch, &|| {});
    assert_eq!(run.code, 2, "{}", run.text);
    assert!(!inside.exists());

    let run = scene.new.terminal(&args[..9], Act::Say("yes"), &|| {});
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(scene.tree(), before);
}

/// The scene itself: a deleted folder is gone from the tree, so a comparison of
/// trees can fail.
#[test]
#[ignore = "requires undo_burst_live/serve.ts"]
fn the_stage_sees_a_deletion() {
    let scene = Scene::new("stage", &paths(2, "k"));
    let before = scene.tree();
    let old = scene.hand("old");
    scene.change(&old, |rows| Some(deletes(rows, "all/k/n000.txt")));
    assert_ne!(scene.tree(), before);
}
