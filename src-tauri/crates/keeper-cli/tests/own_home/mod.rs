//! A home for every keeper-cli that a test starts: an empty one, never the
//! person's. keeper-cli looks for the app's data directory below it, and
//! without `HOME` the system names the real one.

// Not every test program that has this module uses all of it.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// The home and what is found by it, for a command whose environment a test
/// cleared: `.env_clear().envs(own_home::vars())`.
pub fn vars() -> [(&'static str, PathBuf); 6] {
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("own-home");
    std::fs::create_dir_all(&home).expect("a home for the tests");
    [
        ("HOME", home.clone()),
        ("XDG_DATA_HOME", home.join("data")),
        ("XDG_CONFIG_HOME", home.join("config")),
        ("XDG_CACHE_HOME", home.join("cache")),
        ("XDG_STATE_HOME", home.join("state")),
        ("XDG_RUNTIME_DIR", home.join("run")),
    ]
}

/// A command of the standard library's or of tokio's.
pub trait Program {
    fn at_home(self) -> Self;
}

impl Program for std::process::Command {
    fn at_home(mut self) -> Self {
        self.envs(vars());
        self
    }
}

impl Program for tokio::process::Command {
    fn at_home(mut self) -> Self {
        self.envs(vars());
        self
    }
}

/// `program` with a home of its own. A test that needs one with something in it
/// sets that afterwards.
pub fn alone<P: Program>(program: P) -> P {
    program.at_home()
}

/// No test of this folder starts keeper-cli in the home of whoever runs it.
#[test]
fn every_keeper_cli_has_a_home_of_its_own() {
    fn below(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("lists") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                below(&path, found);
            } else if path.extension().is_some_and(|ending| ending == "rs") {
                found.push(path);
            }
        }
    }
    let mut files = Vec::new();
    below(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"),
        &mut files,
    );
    let starts = [
        "Command::new(BIN)",
        "Command::new(exe)",
        "Command::new(bin)",
        concat!("Command::new(env!(\"CARGO_BIN_EXE_", "keeper-cli\"))"),
    ];
    let mut seen = 0;
    for path in files {
        // By its own name this file would find itself.
        if path.ends_with("own_home/mod.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("reads");
        for start in starts {
            for (at, _) in text.match_indices(start) {
                let before = text[..at].trim_end_matches("process::");
                let before = before.trim_end_matches("std::").trim_end_matches("tokio::");
                assert!(before.trim_end().ends_with("alone("), "{path:?}: {start}");
                seen += 1;
            }
        }
        for (at, _) in text.match_indices(".env_clear()") {
            let after = text[at + ".env_clear()".len()..].trim_start();
            let home = after.starts_with(".envs(crate::own_home::vars())")
                || after[..after.len().min(200)].contains(".env(\"HOME\"");
            assert!(home, "{path:?}: a cleared environment has no home");
        }
    }
    assert!(seen > 30, "only {seen} starts were found");
}
