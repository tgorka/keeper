use chrono::FixedOffset;
use keeper_files_api::ids::is_ulid;

use super::*;

fn op(operation: &str, before: Option<&str>, after: Option<&str>, revision: &str) -> Op {
    serde_json::from_value(json!({
        "id": "e/0", "domain": "d", "event_id": "e", "ordinal": 0, "page_key": "d/2026-12",
        "entity_type": "entry", "entity_id": "f", "operation": operation,
        "before_revision": null, "after_revision": revision,
        "before_value": {"content_id": before, "size": 3, "mtime_ms": 7},
        "after_value": null, "before_content_id": before, "after_content_id": after,
    }))
    .expect("an operation")
}

fn given_by(versions: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    versions
        .iter()
        .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
        .collect()
}

#[test]
fn an_id_is_a_ulid_and_the_same_for_the_same_parts() {
    let id = fixed_id(&["a", "bc"]);
    assert!(is_ulid(&id), "{id}");
    assert_eq!(id, fixed_id(&["a", "bc"]));
    assert_ne!(id, fixed_id(&["ab", "c"]));
}

#[test]
fn a_set_back_replaces_another_devices_version_by_an_older_one() {
    let back = op("replace", Some("new"), Some("old"), "3");
    let theirs = given_by(&[("1", "old", "a"), ("2", "new", "b"), ("3", "old", "x")]);
    assert_eq!(judged(&back, &theirs, "x"), Ok(Did::SetBack));
    let own = given_by(&[("1", "old", "a"), ("2", "new", "x"), ("3", "old", "x")]);
    assert_eq!(judged(&back, &own, "x"), Err(Kept::OwnWords));
    let edit = op("replace", Some("new"), Some("newer"), "3");
    let edited = given_by(&[("1", "old", "a"), ("2", "new", "b"), ("3", "newer", "x")]);
    assert_eq!(judged(&edit, &edited, "x"), Err(Kept::Edited));
}

#[test]
fn only_a_file_that_held_something_is_emptied() {
    let empty = Some(EMPTY_CONTENT_ID);
    assert_eq!(
        plain(&op("replace", Some("new"), empty, "2")),
        Ok(Did::Emptied)
    );
    assert_eq!(plain(&op("replace", empty, empty, "2")), Err(Kept::Edited));
    assert_eq!(plain(&op("create", None, empty, "1")), Err(Kept::Created));
}

#[test]
fn a_time_without_an_offset_is_of_the_zone() {
    let zone = FixedOffset::west_opt(8 * 3600).expect("a zone");
    let at = moment("--from", "2026-12-20 10:00", &zone).expect("a time");
    assert_eq!(
        moment("--from", "2026-12-20T18:00:00Z", &zone),
        Ok(at),
        "an offset in the text counts"
    );
    assert_eq!(
        moment("--from", "2026-12-20 10:00:01", &zone),
        Ok(at + 1000)
    );
    assert!(moment("--from", "2026-12-20", &zone).is_err());
}

#[test]
fn a_name_cannot_steer_the_terminal() {
    assert_eq!(plain_text("a\u{1b}[2Jb\nc"), "a\u{fffd}[2Jb\u{fffd}c");
}

#[test]
fn an_inverse_gives_the_content_its_time_and_size() {
    let back = inverse(&op("replace", Some("new"), Some("old"), "3"), "9").expect("an inverse");
    assert_eq!(
        json!(back),
        json!({"op": "replace", "id": "f", "expected_revision": "9", "content_id": "new",
               "size": 3, "mtime_ms": 7, "mode": null, "git_mode": null, "provenance": null})
    );
}

#[test]
fn a_refusal_is_said_in_a_persons_words() {
    let conflict = |precondition: &str| {
        refusal_said(
            Code::Conflict,
            Some(&json!({ "precondition": precondition })),
        )
    };
    assert_eq!(conflict("revision"), CHANGED_NOW);
    assert_eq!(conflict("name"), NAME_TAKEN);
    assert_eq!(conflict("dependency"), FOLDER_GONE);
    let removed = json!({ "reason": "version_removed", "removed_at_ms": 1_700_000_000_000_i64 });
    let said = refusal_said(Code::ContentAbsent, Some(&removed));
    assert!(said.contains("was removed, 2023-11-1"), "{said}");
    let refused = refusal_said(Code::Forbidden, None);
    assert!(refused.contains("(forbidden)"), "{refused}");
}

#[test]
fn the_span_is_shown_as_it_is_used() {
    let shown = clock_exact(1_700_000_000_999);
    assert!(shown.contains(":20.999 "), "{shown}");
}

#[test]
fn a_file_that_turned_up_elsewhere_is_said_to_be_there() {
    let mut outcome = Outcome::default();
    for (entity, shown, place) in [("1", "a/x", "b/x"), ("2", "a/y", "a/y")] {
        outcome.done.insert(entity.to_owned(), shown.to_owned());
        outcome.places.insert(entity.to_owned(), place.to_owned());
    }
    let ends = Ends {
        back: vec!["1".to_owned(), "2".to_owned()],
        in_part: Vec::new(),
        left: Vec::new(),
        open: Vec::new(),
    };
    let undo = UndoArgs {
        drive: "main".to_owned(),
        device: None,
        list: false,
        at_least: 1,
        from: None,
        to: None,
        from_seq: None,
        to_seq: None,
        list_to: None,
    };
    let said = report(&undo, &outcome, &ends);
    assert!(said.contains("a/x is now b/x"), "{said}");
    assert!(!said.contains("a/y is now"), "{said}");
}

#[test]
fn undo_stops_before_taking_marks_or_reversing_when_drive_is_unwalked() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use keeper_accounts_api::Role;
    use keeper_files::{Files, Layout};
    use keeper_ports::written::{MarkStays, WrittenMarks};
    use keeper_ports::Replica as _;
    use keeper_testkit::files::{FilesReplica, FilesServer};
    use tempfile::TempDir;

    struct CountMarks(AtomicUsize);
    impl WrittenMarks for CountMarks {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    let server = Arc::new(FilesServer::new("alpha"));
    let root = server.create_drive("owner", "main");
    let content_v1 = "sha256:0000000000000000000000000000000000000000000000000000000000000001";
    server.add_object(content_v1);
    let entry_id = server.create_file("ana", &root, "note.md", content_v1, 10);
    server.delete_entry("ana", &entry_id);
    let del_ev = server.events().last().expect("delete event").0.clone();
    let del_event = del_ev.id;
    let del_seq: u64 = del_ev.seq.parse().expect("seq");

    let replica = Arc::new(FilesReplica::new(
        Arc::clone(&server),
        "ana",
        "ana.1",
        Role::Editor,
    ));
    for unit in keeper_files::units("alpha", "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();

    let state = TempDir::new().expect("state");
    let base = TempDir::new().expect("base");
    let bound = base.path().join("bound");
    let hidden = base.path().join("hidden");
    std::fs::create_dir_all(&bound).expect("bound dir");
    let layout = Layout::under(state.path());
    {
        let setup = Files::new("http://stand-in", replica.source("alpha"), None, &layout)
            .expect("setup files");
        setup.subscribe_drives().expect("drives");
        replica.pull();
        setup.set_folder("main", &bound).expect("bind");
    }
    // Simulate unclean stop by clearing ended_whole and recording a prior boot id in meta,
    // and move the bound folder aside so even passless mode cannot walk it.
    {
        let conn = rusqlite::Connection::open(&layout.local_db).expect("open sqlite");
        conn.execute("DELETE FROM meta WHERE key = 'ended_whole'", [])
            .expect("clear ended_whole");
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('run', 'prior-boot-id')",
            [],
        )
        .expect("set prior boot");
    }
    std::fs::rename(&bound, &hidden).expect("hide folder");

    let marks = Arc::new(CountMarks(AtomicUsize::new(0)));
    let files = Files::new("http://stand-in", replica.source("alpha"), None, &layout)
        .expect("reopen files")
        .without_passes()
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    let source = replica.source("alpha");
    let args = Args {
        state: state.path().to_path_buf(),
        url: "http://stand-in".to_owned(),
        database: "alpha".to_owned(),
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
        opening: crate::files::Opening::with_file(
            state.path().join("token"),
            Duration::from_secs(1),
        ),
    };
    let unsent = Unsent::read(&files, &args).expect("unsent");
    let undoing = Undoing {
        files: &files,
        source: &source,
        unsent: &unsent,
    };
    let plan = Plan {
        device: "ana.1".to_owned(),
        people: BTreeSet::new(),
        span: Span::Seqs {
            from: 1,
            to: del_seq,
        },
        ends: None,
        steps: vec![Step {
            event: del_event,
            seq: del_seq,
            reverse: true,
            items: vec![Item {
                entity: entry_id.clone(),
                path: "note.md".to_owned(),
                is_dir: false,
                did: vec![Did::Deleted],
                ops: vec![WireOp::Restore {
                    id: entry_id,
                    expected_revision: "2".to_owned(),
                    provenance: None,
                }],
                above: Vec::new(),
                made: false,
            }],
        }],
        left: Vec::new(),
        kept: BTreeMap::new(),
        back: 0,
        marks: 0,
        through: del_seq,
        elsewhere: None,
        untold: false,
    };
    let cmds_before = server.commands();
    let outcome = undo(&undoing, &plan);
    std::fs::rename(&hidden, &bound).expect("restore folder");

    assert!(
        outcome.stopped.is_some(),
        "undo must stop while bound drive is unwalked: done={:?} left={:?}",
        outcome.done,
        outcome.left
    );
    assert!(outcome.done.is_empty(), "nothing may be undone");
    assert_eq!(marks.0.load(Ordering::SeqCst), 0, "no mark may be taken");
    assert_eq!(
        server.commands(),
        cmds_before,
        "no reverse command may be sent while drive is unwalked"
    );
}

/// Whoever is no person at a terminal gets the numbers and the reasons, and no name.
#[test]
fn a_plan_without_names_has_none_in_any_form() {
    let item = Item {
        entity: "f".to_owned(),
        path: "diary/monday.md".to_owned(),
        is_dir: false,
        did: vec![Did::Deleted],
        ops: Vec::new(),
        above: vec!["d".to_owned()],
        made: true,
    };
    let left = |entity: &str, why: String| Left {
        entity: entity.to_owned(),
        path: format!("diary/{entity}.md"),
        why,
        forbidden: false,
    };
    let mut plan = Plan {
        device: "ann.7f20".to_owned(),
        people: BTreeSet::new(),
        span: Span::Seqs { from: 1, to: 2 },
        ends: Some(((1, 0), (2, 0))),
        steps: vec![Step {
            event: "e".to_owned(),
            seq: 1,
            reverse: true,
            items: vec![item],
        }],
        left: vec![
            left("tuesday", name_taken("diary-tuesday.md")),
            left("friday", FOLDER_GONE.to_owned()),
        ],
        kept: BTreeMap::from([(Kept::Moved, vec!["diary/sunday.md".to_owned()])]),
        back: 0,
        marks: 0,
        through: 2,
        elsewhere: None,
        untold: false,
    };
    let undo = UndoArgs {
        drive: "main".to_owned(),
        device: None,
        list: false,
        at_least: 1,
        from: None,
        to: None,
        from_seq: None,
        to_seq: None,
        list_to: None,
    };
    let said = |plan: &Plan| {
        let whole = whole_list("main", plan);
        [preview(&undo, plan), whole, listed(plan).to_string()]
    };
    for said in said(&plan) {
        assert!(said.contains("diary"), "{said}");
    }
    plan.without_names();
    for said in said(&plan) {
        assert!(!said.contains("day") && !said.contains("diary"), "{said}");
    }
    let [shown, _, json] = said(&plan);
    assert!(shown.contains("Comes back: 1 file or folder."), "{shown}");
    assert!(shown.contains(&format!("1: {NAME_TAKEN}")), "{shown}");
    assert!(shown.contains(&format!("1: {FOLDER_GONE}")), "{shown}");
    let json: Value = serde_json::from_str(&json).expect("an answer");
    assert_eq!(json["comes_back"][0]["path"], Value::Null);
    assert_eq!(json["comes_back"][0]["entry_id"], Value::Null);
    assert_eq!(json["left_alone"].as_array().map(Vec::len), Some(2));
}
