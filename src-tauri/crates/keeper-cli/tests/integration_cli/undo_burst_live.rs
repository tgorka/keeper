//! `keeper-cli files undo-burst` against a real keeper-hq on a real Postgres 18
//! and store. `undo_burst_live/serve.ts` starts one and writes the fixture file
//! `KEEPER_UNDO_BURST_FIXTURE` names; the tests are run one at a time:
//!
//! ```sh
//! KEEPER_UNDO_BURST_FIXTURE=<file> cargo nextest run -p keeper-cli \
//!   --run-ignored only -j 1 undo_burst_live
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

use keeper_files_api::ids::EMPTY_CONTENT_ID;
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
        steps = steps.max(run.of);
        let run = scene.at_terminal(&scene.new, &span, &[], Act::Kill(1), || {});
        if run.code == -1 {
            let run = scene.answered(&span, "yes");
            assert_eq!(run.code, 0, "{}", run.text);
        }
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
        assert_ne!(run.code, 0, "{who}: {}", run.text);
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
