//! A file the drive has deleted, which this device never took away because it cannot tell
//! whether some program has it open: it may lie in the folder for good, and no stop makes
//! an edit, a copy or a question of it.

use super::*;

/// `a.md` is deleted on the drive and still lies here with its rows, beside `b.md`.
fn left_here() -> (Here, String) {
    let mut here = Here::pinned(true);
    let id = here.file("a.md", WHOLE);
    here.file("b.md", b"goes on");
    here.passes(2);
    delete_on_server(&here.world, &id);
    here.passes(3);
    let local = &here.dev.files.local;
    assert!(local.seen(&id).unwrap().is_some() && local.row(&id).unwrap().is_some());
    assert_eq!((here.on_the_drive(&id), here.files().len()), (None, 2));
    here.events = here.world.server.events().len();
    (here, id)
}

/// The system stops, or a keeper with this in it starts for the first time: the file is as
/// its row says, or another one with the same bytes, and nothing is in doubt. What somebody
/// writes there later is theirs and goes up.
#[test]
fn a_file_the_drive_deleted_and_that_still_lies_here_stays_as_it_is() {
    for what in ["stop", "stops", "update", "restored", "off"] {
        let (mut here, id) = left_here();
        match what {
            "update" => {
                here.sql("DELETE FROM meta WHERE key = 'run'; PRAGMA user_version = 2;");
                here.restart();
            }
            "restored" => {
                save_by_rename(&here.path("a.md"), WHOLE);
                here.stop();
            }
            "off" => {
                here.offline(true);
                here.stop();
                here.passes(2);
                here.offline(false);
            }
            _ => here.stop(),
        }
        here.passes(3);
        if what == "stops" {
            here.stop();
            here.passes(3);
        }
        assert_eq!(here.sent(), Vec::new(), "{what}");
        assert_eq!(here.lines(), Vec::new(), "{what}");
        assert_eq!(here.read("a.md").as_deref(), Some(WHOLE), "{what}");
        assert_eq!((here.on_the_drive(&id), here.files().len()), (None, 2));
        assert_eq!(live_with(&here.world, WHOLE), 0, "{what}");
        fs::write(here.path("a.md"), b"written after all that").unwrap();
        here.passes(3);
        let theirs = live_with(&here.world, b"written after all that");
        assert_eq!((theirs, here.files().len()), (1, 2), "{what}");
    }
}

/// The stop took its row, or some of its bytes: that is to check, and is sent by nobody but
/// the person.
#[test]
fn what_a_stop_changed_of_a_file_the_drive_deleted_is_to_check() {
    for what in ["seen", "rows", "zeros", "half", "other", "empty", "nothing"] {
        let (mut here, id) = left_here();
        match what {
            "seen" => here.sql("DELETE FROM seen WHERE path = 'a.md';"),
            "rows" => here.sql(&format!(
                "DELETE FROM seen WHERE path = 'a.md'; DELETE FROM materialized WHERE entry_id = '{id}';"
            )),
            "zeros" => here.cut("a.md", Left::Zeros),
            "half" => here.cut("a.md", Left::Half),
            "other" => here.cut("a.md", Left::Other(b"nobody else has this")),
            "empty" => here.cut("a.md", Left::Empty),
            _ => here.cut("a.md", Left::Nothing),
        }
        if what == "seen" || what == "rows" {
            here.stop();
        }
        let lay = here.read("a.md");
        here.passes(4);
        assert_eq!(here.sent(), Vec::new(), "{what}");
        // Of an empty one nothing is lost, and there is none in the drive that would come back.
        let in_doubt = !matches!(what, "empty" | "nothing");
        assert_eq!(here.to_check().len(), usize::from(in_doubt), "{what}");
        assert_eq!(here.read("a.md"), lay.filter(|_| in_doubt), "{what}");

        // The drive's version is none: what the drive had goes, and other bytes are kept.
        here.choose(None, HeldChoice::Theirs);
        here.passes(4);
        let others = matches!(what, "zeros" | "half" | "other");
        assert_eq!(here.sent().len(), usize::from(others), "{what}");
        assert_eq!(here.read("a.md").is_some(), others, "{what}");
        assert_eq!((here.on_the_drive(&id), here.lines()), (None, Vec::new()));
    }
}
