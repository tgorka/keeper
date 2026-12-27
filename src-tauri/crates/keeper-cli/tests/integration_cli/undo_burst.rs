//! What `keeper-cli files undo-burst` refuses before it opens anything: no
//! device named, no span, a time that was twice or never. The rest is
//! `undo_burst_live.rs`.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::process::{Command, Stdio};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");

/// The refusal of `files undo-burst --drive main <args>` in New York; the
/// server it names is nobody's.
fn refused(args: &[&str]) -> String {
    let state = tempfile::tempdir().expect("a state");
    let out = crate::own_home::alone(Command::new(BIN))
        .args(["--json", "files", "--state"])
        .arg(state.path())
        .args(["--url", "http://127.0.0.1:9", "--database", "alpha"])
        .args(["--actor", "ana", "--client", "ana.1"])
        .args(["undo-burst", "--drive", "main"])
        .args(args)
        .env_clear()
        .envs(crate::own_home::vars())
        .env("TZ", "America/New_York")
        .env("KEEPER_FILES_TOKEN", "t0ken")
        .stdin(Stdio::null())
        .output()
        .expect("keeper-cli runs");
    let answer: Value = serde_json::from_slice(&out.stdout).expect("an answer");
    assert_eq!(out.status.code(), Some(2), "{answer}");
    assert_eq!(answer["code"], "usage", "{answer}");
    assert_eq!(
        std::fs::read_dir(state.path()).expect("the state").count(),
        0,
        "nothing was opened"
    );
    answer["error"].as_str().expect("a sentence").to_owned()
}

#[test]
fn a_device_is_never_guessed() {
    let said = refused(&["--from-seq", "1", "--to-seq", "2"]);
    assert!(
        said.contains("--device") && said.contains("--list"),
        "{said}"
    );
}

#[test]
fn a_span_has_two_ends() {
    for args in [
        &["--device", "d"][..],
        &["--device", "d", "--from-seq", "4"],
        &["--device", "d", "--from-seq", "4", "--to-seq", "3"],
        &["--device", "d", "--from", "2026-12-20 10:00"],
    ] {
        assert!(refused(args).contains("span"), "{args:?}");
    }
}

#[test]
fn a_time_goes_by_whole_seconds() {
    for at in [
        "2026-12-20T12:00:00.900Z",
        "2026-12-20T12:00:00.000Z",
        "2026-12-20 12:00:00.5",
    ] {
        let args = ["--device", "d", "--from", "2026-12-20 10:00", "--to", at];
        let said = refused(&args);
        assert!(
            said.contains("--to: ") && said.contains("write it"),
            "{said}"
        );
    }
}

#[test]
fn an_hour_that_came_twice_or_never_is_refused() {
    let to = ["--to", "2026-11-02 10:00", "--device", "d"];
    for (from, why) in [
        ("2026-11-01 01:30", "came twice"),
        ("2026-03-08 02:30", "there was no"),
    ] {
        let said = refused(&[&["--from", from][..], &to].concat());
        assert!(said.contains(why) && said.contains("--from-seq"), "{said}");
    }
}
