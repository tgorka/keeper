//! Story 123.8, notes, through keeper's wire dispatcher over a real vault
//! directory and the one shared scan:
//!
//! - AC5: `notes.search` answers the scan's hits, run by both callers; an
//!   unticked vault, and a held vault whose `_drive.toml` names a listed
//!   domain but which the person did not tick, are `NOT_FOUND`; at most 200.
//! - AC6: `notes.read` gives the body and revision the vault reads; a
//!   100 KiB note pages by cursor to the same bytes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::support;

use std::path::Path;
use std::sync::Arc;

use keeper_core_adapter::notes::{scan, NotesVaults};
use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, ErrorCode, OpError};
use serde_json::{json, Value};
use support::{compose, world, DirVaults, TestHost, TGDRIVE};

async fn call(d: &WireDispatcher, id: &str, input: Value) -> Result<Value, OpError> {
    d.call(Door::Cli, "", id, input).await
}

fn vault(root: &Path, notes: &[(&str, String)]) {
    std::fs::create_dir_all(root).expect("vault dir");
    for (name, text) in notes {
        std::fs::write(root.join(format!("{name}.md")), text).expect("note");
    }
}

struct Notes {
    _dir: tempfile::TempDir,
    vaults: Arc<DirVaults>,
}

fn notes() -> Notes {
    let dir = tempfile::tempdir().expect("tempdir");
    let main = dir.path().join("main");
    vault(
        &main,
        &[
            ("alpha", "the lighthouse keeper\nno word here\n".to_owned()),
            (
                "beta",
                "Lighthouse at dawn\nanother lighthouse\n".to_owned(),
            ),
            ("many", "word\n".repeat(250)),
            ("big", "ż".repeat(51_200)), // 100 KiB
        ],
    );
    let shared = dir.path().join("shared");
    vault(&shared, &[("gamma", "lighthouse".to_owned())]);
    // The folder says it belongs to a listed domain; only a tick reaches it.
    std::fs::write(shared.join("_drive.toml"), format!("id = \"{TGDRIVE}\"\n"))
        .expect("_drive.toml");
    let vaults = Arc::new(DirVaults {
        vaults: vec![("main".to_owned(), main), ("shared".to_owned(), shared)],
    });
    Notes { _dir: dir, vaults }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_search_is_the_shared_scan_and_only_a_tick_reaches_a_vault() {
    let world = world().await;
    let notes = notes();
    let host = TestHost::new(&[TGDRIVE]);
    let (_, d) = compose(&world, notes.vaults.clone(), Arc::clone(&host));

    // Nothing ticked: no vault is reached, held or not.
    let none = call(
        &d,
        "notes.search",
        json!({"vault": "main", "text": "lighthouse"}),
    )
    .await
    .expect_err("unticked");
    assert_eq!(none.code, ErrorCode::NotFound);
    host.tick(&["main"]);

    let answer = call(
        &d,
        "notes.search",
        json!({"vault": "main", "text": "lighthouse"}),
    )
    .await
    .expect("searched");
    // The notes view's caller: the same scan over the same index.
    let root = &notes.vaults.vaults[0].1;
    let index = DirVaults::index(root);
    let mut direct = Vec::new();
    scan(
        index
            .iter()
            .map(|(i, p, t)| (i.as_str(), p.as_str(), t.as_str())),
        |path| std::fs::read_to_string(root.join(path)).ok(),
        "lighthouse",
        200,
        |hit| {
            direct.push(json!({"note": hit.id, "line": hit.line, "snippet": hit.snippet}));
            true
        },
    );
    let wire: Vec<Value> = answer["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|h| json!({"note": h["note"], "line": h["line"], "snippet": h["snippet"]}))
        .collect();
    assert_eq!(wire, direct);
    assert_eq!(wire.len(), 3, "{wire:?}");
    assert_eq!(answer["hits"][0]["vault"], "main");
    assert_eq!(answer["hits"][0]["path"], "alpha.md");

    // A vault whose folder names a listed domain, not ticked.
    let unticked = call(
        &d,
        "notes.search",
        json!({"vault": "shared", "text": "lighthouse"}),
    )
    .await
    .expect_err("unticked");
    let unknown = call(&d, "notes.search", json!({"vault": "nope", "text": "x"}))
        .await
        .expect_err("unknown");
    assert_eq!(unticked, unknown);
    assert_eq!(unticked.code, ErrorCode::NotFound);

    // A ticked id the device does not hold is the same answer.
    host.tick(&["main", "gone"]);
    let gone = call(&d, "notes.search", json!({"vault": "gone", "text": "x"}))
        .await
        .expect_err("not held");
    assert_eq!(gone, unknown);

    // Past 200 hits it stops at 200, whatever the caller asks.
    let capped = call(
        &d,
        "notes.search",
        json!({"vault": "main", "text": "word", "limit": 1000}),
    )
    .await
    .expect("searched");
    assert_eq!(capped["hits"].as_array().expect("hits").len(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_read_is_the_vault_s_body_and_pages_to_the_same_bytes() {
    let world = world().await;
    let notes = notes();
    let host = TestHost::new(&[]);
    host.tick(&["main"]);
    let (_, d) = compose(&world, notes.vaults.clone(), Arc::clone(&host));

    let small = call(&d, "notes.read", json!({"vault": "main", "note": "alpha"}))
        .await
        .expect("read");
    let body = notes.vaults.read("main", "alpha").expect("body");
    assert_eq!(small["text"], body.text);
    assert_eq!(small["rev"], body.rev);
    assert!(small.get("next").is_none());

    let whole = notes.vaults.read("main", "big").expect("big");
    assert_eq!(whole.text.len(), 102_400);
    let mut joined = String::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut input = json!({"vault": "main", "note": "big"});
        if let Some(c) = &cursor {
            input["cursor"] = json!(c);
        }
        let page = call(&d, "notes.read", input).await.expect("a page");
        assert_eq!(page["rev"], whole.rev);
        assert_eq!(page["bytes"], 102_400);
        joined.push_str(page["text"].as_str().expect("text"));
        pages += 1;
        match page["next"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(joined, whole.text);
    assert_eq!(pages, 7, "16 KiB pages");

    let missing = call(&d, "notes.read", json!({"vault": "main", "note": "nope"}))
        .await
        .expect_err("missing");
    assert_eq!(missing.code, ErrorCode::NotFound);
}
