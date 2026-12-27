//! Story 123.7 (rung `files-read`, AC3): `keeper-cli files` is one word. Its
//! catalogue verbs (`drives`, `ls`, `get`, `put`) are generated from the
//! files module's catalogue; the verbs not on it yet stay written by hand
//! under the same word, with 116.4's module arguments before the verb
//! (`--state --url --database --actor --client [--token-env] [--wait-ms]`).
//! `tests/integration_cli/files_verb.rs` holds the generated verbs to 116.4's JSON; these
//! hold the hand-written ones to the same command line, the server
//! unreachable.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const DEAD_URL: &str = "http://127.0.0.1:9";

/// `keeper-cli --json files --state <state> --url <dead> --database alpha
/// --actor ana --client ana.1 --wait-ms 10 <verb…>`, its token in the
/// environment.
fn files(state: &Path, verb: &[&str]) -> (u8, Value) {
    let mut cmd = crate::own_home::alone(Command::new(BIN));
    cmd.args(["--json", "files", "--state"])
        .arg(state)
        .args([
            "--url",
            DEAD_URL,
            "--database",
            "alpha",
            "--actor",
            "ana",
            "--client",
            "ana.1",
            "--wait-ms",
            "10",
        ])
        .args(verb)
        .env_clear()
        .envs(crate::own_home::vars())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("KEEPER_FILES_TOKEN", "t0ken")
        .stdin(Stdio::null());
    let Output {
        status,
        stdout,
        stderr,
    } = cmd.output().expect("keeper-cli runs");
    let text = String::from_utf8_lossy(&stdout).into_owned();
    let json = serde_json::from_str(text.trim().lines().last().unwrap_or(""))
        .unwrap_or_else(|e| panic!("{e}: {text} {}", String::from_utf8_lossy(&stderr)));
    let code = u8::try_from(status.code().expect("exited")).expect("a small code");
    (code, json)
}

/// A verb not on the catalogue yet (`release`, 119.1) runs under the same
/// `files` word with the module's arguments before it, as before: offline,
/// a release pass over no drive folder is done.
#[test]
fn a_hand_written_verb_runs_under_the_same_word() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (code, json) = files(&dir.path().join("state"), &["release"]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["release"], serde_json::json!([]), "{json}");
    assert_eq!(json["at"]["domain"], "alpha", "{json}");
}

/// `files --actor ana … history --actor bob`: the module's `--actor` is the
/// person, the verb's filters the history (116.6). Both parse; offline, the
/// server's history is not reached.
#[test]
fn history_s_actor_filter_is_the_verb_s_own() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (code, json) = files(&dir.path().join("state"), &["history", "--actor", "bob"]);
    assert_eq!(json["code"], "offline", "{json}");
    assert_eq!(code, 1, "{json}");
}
