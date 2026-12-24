//! The logs as keeper's window reads them, over files in a folder of the test's own: no log of the computer
//! this runs on is looked at. Every line, token and name is made up.

use std::path::PathBuf;

use super::*;
use crate::window_gate::{admits, allowlist};

const HOME: &str = "/home/ada";
const PLANTED: &str = "2026-12-23T10:00:00Z WARN sync: Authorization: Bearer planted-0123456789\n\
                       2026-12-23T10:00:01Z WARN files: could not open /home/ada/notes/plan.md\n";
const MASKED: [&str; 2] = [
    "2026-12-23T10:00:00Z WARN sync: Authorization: Bearer ***",
    "2026-12-23T10:00:01Z WARN files: could not open ~/notes/plan.md",
];

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("keeper.log");
    (dir, path)
}

/// E05-REQ-15, E05-REQ-16: this device's newest lines from its file, the one before it included, with the
/// planted token and the home folder masked.
#[test]
fn this_device_s_lines_are_masked() {
    let (_dir, path) = folder();
    let none = own(&path, Some(HOME)).expect("no file is no failure");
    assert_eq!((none.lines.len(), none.at_ms), (0, None));

    let before = keeper_logfile::RotatingFile::generation(&path, 1);
    std::fs::write(&before, PLANTED).expect("written");
    std::fs::write(&path, "").expect("written");
    let log = own(&path, Some(HOME)).expect("read");
    assert_eq!(log.lines, MASKED);
    assert_eq!(log.at_ms, written_ms(&before), "the live file is empty yet");

    std::fs::write(&path, "2026-12-23T10:00:02Z WARN newest\n").expect("written");
    let log = own(&path, Some(HOME)).expect("read");
    assert_eq!(log.lines[..2], MASKED);
    assert_eq!(log.lines[2], "2026-12-23T10:00:02Z WARN newest");
    assert!(log.at_ms.is_some() && !log.more);
}

/// A log that another device sent is masked here once more, whatever that device knew of secrets.
#[test]
fn another_device_s_lines_are_masked_too() {
    let (_dir, path) = folder();
    std::fs::write(
        &path,
        format!("# keeper.log of desk, keeper 9.9.9 (abc).\n{PLANTED}"),
    )
    .expect("written");
    let sent = FetchedLog {
        file: path.clone(),
        at_ms: Some(7),
    };
    let log = others(&sent, Some(HOME)).expect("read");
    assert_eq!(log.lines, MASKED);
    assert_eq!(
        log.at_ms,
        Some(7),
        "when it was sent, not when it came here"
    );

    std::fs::remove_file(&path).expect("gone");
    let refused = others(&sent, None).expect_err("gone");
    assert!(!refused.contains("keeper.log"), "no path: {refused}");
}

/// E05-REQ-16: keeper's app window alone. No other window's list has the commands, and they ask themselves.
#[test]
fn no_window_but_keeper_s_own_reads_a_log() {
    let journey = crate::journey_window::journey_label("keeper://d/alpha/node/n");
    let registered = include_str!("lib.rs");
    for command in ["logs_list", "log_read"] {
        assert!(
            registered.contains(&format!("log_ipc::{command},")),
            "{command}"
        );
        assert!(admits("main", command), "{command}");
        for label in [
            journey.as_str(),
            crate::messages_window::LABEL,
            "quick-capture",
            "voice",
            "print-a1",
            "nobody",
        ] {
            assert!(!admits(label, command), "{label} {command}");
            assert!(!allowlist(label).contains(&command), "{label} {command}");
            let refused = admit(label).expect_err(label);
            assert!(!refused.retriable, "{label}");
        }
    }
    assert!(admit("main").is_ok());
}
