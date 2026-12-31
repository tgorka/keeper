//! `keeper-cli app safe-to-close`, the whole way (E02-REQ-39): what stands in keeper's own page,
//! the page's own count of it, the window, keeperd, the socket, and the code the command ends
//! with. Nothing on that way is a stand-in.
//!
//! It needs a `keeper` that has its page in it, and `keeper-cli` beside it: `bun run build`, then
//! `cargo build -p keeper --features tauri/custom-protocol` and `cargo build -p keeper-cli`.
//! Like the other webview tests in `shell_e2e`, it stays un-ignored and gates on
//! `KEEPER_SHELL_E2E=1` so the frontend-less CI job (`--run-ignored only`) does not select it.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};

use super::{attached_window, keeper, page_said, page_script, until, Home, Running};

/// The code it ends with, and its document.
fn safe_to_close(home: &Home) -> (Option<i32>, Value) {
    let cli = Path::new(env!("CARGO_BIN_EXE_keeperd")).with_file_name("keeper-cli");
    let output = home
        .command(&cli)
        .args(["app", "safe-to-close", "--json"])
        .stdout(Stdio::piped())
        .output()
        .expect("build keeper-cli beside keeperd");
    let document = serde_json::from_slice(&output.stdout).unwrap_or_default();
    (output.status.code(), document)
}

#[test]
fn safe_to_close_follows_what_is_typed_in_the_window() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let script = page_script(
        &home,
        "close",
        include_str!("close.js"),
        &json!({"each": 6_000}),
    );
    let mut command = home.command(Path::new(env!("CARGO_BIN_EXE_keeperd")));
    command
        .env("KEEPER_TEST_WEBVIEW_SCRIPT", &script)
        .env("KEEPER_SHELL_BIN", &keeper)
        .arg("--data-dir")
        .arg(home.data());
    let mut daemon = Running::spawn(command);
    let ready = until(Duration::from_secs(30), || daemon.said("daemon.ready"));
    assert!(ready, "keeperd is not ready: {:?}", daemon.lines());
    let mut launcher = Running::spawn(home.command(&keeper));
    assert_eq!(launcher.exit(Duration::from_secs(30)), Some(0));
    attached_window(&daemon, 1);

    let unsaved = |document: &Value| {
        let blocks = &document["blocks"];
        (
            blocks["unsaved_files"].clone(),
            blocks["unsaved_drafts"].clone(),
        )
    };
    let mut codes = Vec::new();
    for (at, drafts) in [0, 1, 0].into_iter().enumerate() {
        let typed = || {
            let said = page_said(&daemon.lines());
            assert!(
                !said.iter().any(|line| line == "page=none"),
                "keeper has no page in it: build it with --features tauri/custom-protocol"
            );
            said.iter().any(|line| line == &format!("typed={at}"))
        };
        assert!(
            until(Duration::from_secs(90), typed),
            "{:?}",
            daemon.lines()
        );
        let (code, document) = safe_to_close(&home);
        println!("typed={at}: {code:?} {document}");
        assert_eq!(unsaved(&document), (json!(0), json!(drafts)), "{document}");
        codes.push(code);
    }
    assert_eq!(codes[1], Some(12), "words that are in the page alone");
    assert_ne!(codes[0], Some(12));
    assert_eq!(codes[2], codes[0], "they are gone, and nothing else came");

    daemon.signal("TERM");
    assert_eq!(daemon.exit(Duration::from_secs(45)), Some(0));
}
