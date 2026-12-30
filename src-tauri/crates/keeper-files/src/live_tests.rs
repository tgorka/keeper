//! What a domain's sync says in each state of its link and its queue.

use std::path::PathBuf;

use super::*;
use crate::queue::{PendingBody, PendingOp};

/// A path of this device, and what a server may say: neither is told.
const PLACE: &str = "/home/somebody/secret-place";
const ANSWER: &str = "refused because of secret-place";

fn put(name: &str, refused: bool, sent: bool) -> Pending {
    Pending {
        request_id: "r1".to_owned(),
        drive: "main".to_owned(),
        op: PendingOp::Replace {
            entry_id: "e1".to_owned(),
            expected_revision: "1".to_owned(),
            parent_id: "p1".to_owned(),
            name: name.to_owned(),
        },
        content_id: "sha256:0".to_owned(),
        size: 2_048,
        mtime_ms: None,
        body: (!sent).then(|| PendingBody::Source(PathBuf::from(PLACE))),
        conflict_of: None,
        recreates: false,
        refused: refused.then(|| ANSWER.to_owned()),
        written: false,
        landed: false,
        domain: None,
        membership: None,
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    }
}

fn told(link: LinkState, commits: usize, puts: &[Pending]) -> LiveSaid {
    let said = said(link, commits, puts, true).expect("known");
    let whole = format!("{said:?}");
    assert!(!whole.contains("secret-place"), "{whole}");
    assert!(said.sentence.chars().count() <= 300, "{}", said.sentence);
    said
}

#[test]
fn each_state_of_the_link_has_its_words() {
    for (link, brief, sentence) in [
        (
            LinkState::Connected,
            "in step",
            "This drive is in step with its server.",
        ),
        (
            LinkState::Connecting,
            "connecting",
            "This drive is connecting to its server.",
        ),
        (
            LinkState::Offline,
            "offline",
            "This drive cannot reach its server now.",
        ),
        (
            LinkState::Refused,
            "refused by the server",
            "This drive is not synced: the server does not let this device in.",
        ),
        (
            LinkState::Local,
            "no server",
            "This drive is on this device alone, with no server.",
        ),
    ] {
        let said = told(link, 0, &[]);
        assert_eq!(
            (said.brief.as_str(), said.sentence.as_str()),
            (brief, sentence)
        );
        assert!(said.lines.is_empty());
    }
    assert!(said(LinkState::Closed, 0, &[], true).is_err());
}

#[test]
fn what_waits_is_counted_and_named_what_is_held_back_first() {
    let puts = [
        put("tides.md", false, false),
        put("pier.md", true, false),
        put("light.md", false, true),
    ];
    let said = told(LinkState::Connected, 1, &puts);
    let counts = "1 file held back, 2 files waiting, 1 change waiting";
    assert_eq!(said.brief, format!("sending, {counts}"));
    assert_eq!(
        said.sentence,
        format!("This drive is sending to its server, {counts}.")
    );
    assert_eq!(
        said.lines,
        [
            "pier.md (2 KB): held back, and tried again with the next sync",
            "tides.md (2 KB): waiting for the server to have it",
            "light.md (2 KB): waiting for the server to have it",
        ]
    );
    // Something that waits is never "in step".
    for (commits, puts) in [(1, &[][..]), (0, &puts[..1]), (0, &puts[1..2])] {
        let said = told(LinkState::Connected, commits, puts);
        assert!(said.brief.starts_with("sending"), "{}", said.brief);
    }
}

/// The server has its bytes, and only a mark of this device's is owed.
#[test]
fn a_put_that_landed_waits_for_nothing() {
    let mut landed = put("tides.md", false, true);
    landed.landed = true;
    let said = told(LinkState::Connected, 0, &[landed]);
    assert_eq!(said, told(LinkState::Connected, 0, &[]));
}

/// D-94: that a log waits is said, and not whose it is, which its name tells.
#[test]
fn a_log_is_told_without_its_name() {
    let mut log = put("01DEVICE.log", false, false);
    log.drive = ".keeper-logs".to_owned();
    let said = told(LinkState::Offline, 0, &[log, put("tides.md", false, false)]);
    assert_eq!(
        said.lines,
        [
            "a log (2 KB): waiting for the server to have it",
            "tides.md (2 KB): waiting for the server to have it",
        ]
    );
}

/// No row of the domain has it, so who reads the domain cannot know its name.
#[test]
fn a_new_file_is_told_without_its_name() {
    let mut new = put("secret-place.md", false, false);
    new.op = PendingOp::Create {
        entry_id: "e1".to_owned(),
        parent_id: "p1".to_owned(),
        name: "secret-place.md".to_owned(),
    };
    let said = told(LinkState::Connected, 0, &[new]);
    assert_eq!(
        said.lines,
        ["a new file (2 KB): waiting for the server to have it"]
    );
}

#[test]
fn a_drive_whose_files_are_not_listed_here_is_not_in_step() {
    let said = said(LinkState::Connected, 0, &[], false).expect("known");
    assert_eq!(
        said.sentence,
        "This drive is connected to its server, not all of its files are listed here yet."
    );
    assert!(!said.brief.contains("in step"), "{}", said.brief);
}

#[test]
fn a_long_queue_is_counted_past_its_first_files() {
    let puts: Vec<Pending> = (0..MOST + 2)
        .map(|n| put(&format!("{n}.md"), false, false))
        .collect();
    let said = told(LinkState::Offline, 0, &puts);
    assert_eq!(said.lines.len(), MOST + 1);
    assert_eq!(said.lines[MOST], "2 more files");
    assert_eq!(said.brief, "offline, 52 files waiting");
}
