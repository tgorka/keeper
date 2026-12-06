//! Socket rung D over the wire dispatcher and `SyncModule`:
//!
//! - `sync.status` answers only the ticked folders this device holds, in tick
//!   order, strips credentials from warnings, starts no sync pass, and rejects
//!   unknown input fields;
//! - `sync.now` is refused under `refuse` (`writes_refused`), refused under
//!   `propose` (`no_proposal_form`) with no pass run, runs under `apply` with
//!   credentials stripped from its summary line, and reaches only a ticked
//!   vault.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use keeper_notes_api::{SyncNowAnswer, SyncStatusAnswer};
use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, ErrorCode, OpError, WriteMode};
use serde_json::{json, Value};
use support::{compose_with_sync, folder, world, DirSync, DirVaults, TestHost, World, TGDRIVE};
use tempfile::TempDir;

async fn call(d: &WireDispatcher, id: &str, input: Value) -> Result<Value, OpError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let call_id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
    d.call(Door::Cli, &call_id, id, input).await
}

async fn setup() -> (World, TempDir, Arc<DirSync>, Arc<TestHost>, WireDispatcher) {
    let world = world().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let main = dir.path().join("main");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&main).expect("main vault dir");
    std::fs::create_dir_all(&other).expect("other vault dir");
    let vaults = Arc::new(DirVaults {
        vaults: vec![("main".to_owned(), main), ("other".to_owned(), other)],
    });
    let sync = DirSync::new(vec![
        folder(
            "main",
            Some("fetch https://ana:s3cret@git.example/main.git failed"),
        ),
        folder("other", None),
    ]);
    let host = TestHost::new(&[TGDRIVE]);
    host.tick(&["main"]);
    let (_, dispatcher) = compose_with_sync(&world, vaults, Arc::clone(&sync), Arc::clone(&host));
    (world, dir, sync, host, dispatcher)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_names_the_ticked_folders_alone() {
    let (_world, _dir, _sync, host, dispatcher) = setup().await;

    let answer: SyncStatusAnswer =
        serde_json::from_value(call(&dispatcher, "sync.status", json!({})).await.unwrap()).unwrap();
    let vaults: Vec<&str> = answer.folders.iter().map(|f| f.vault.as_str()).collect();
    assert_eq!(vaults, vec!["main"]);

    host.tick(&["other", "main", "ghost"]);
    let answer: SyncStatusAnswer =
        serde_json::from_value(call(&dispatcher, "sync.status", json!({})).await.unwrap()).unwrap();
    let vaults: Vec<&str> = answer.folders.iter().map(|f| f.vault.as_str()).collect();
    assert_eq!(vaults, vec!["other", "main"]);
}

/// The reviewer's probe inputs (H2) and more: remote addresses of every
/// spelling, query tokens, bare and nested credentials.
const ENGINE_TEXTS: [&str; 6] = [
    "fetch https://ana:s3cret@git.example/main.git failed",
    "cause: https://git.example/repo?access_token=synthetic-secret",
    "fetch failed: caused by: Authorization: Bearer synthetic-secret",
    "fetch git@git.example:private/repo failed",
    "push to git.example:private/repo.git: caused by: token synthetic-secret",
    "http 401: caused by: ghp_synthetic0123 rejected",
];

/// What no reply may carry.
const FORBIDDEN: [&str; 6] = [
    "s3cret",
    "ana",
    "synthetic",
    "git.example",
    "private/repo",
    "ghp_",
];

fn assert_clean(text: &str) {
    for forbidden in FORBIDDEN {
        assert!(!text.contains(forbidden), "{forbidden:?} in {text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_carries_no_credential() {
    let (_world, _dir, sync, host, dispatcher) = setup().await;
    {
        let mut folders = sync.folders.lock().unwrap();
        folders.clear();
        for (i, text) in ENGINE_TEXTS.iter().enumerate() {
            let mut status = folder(&format!("v{i}"), Some(text));
            status.error = Some(format!("{text}: caused by: {}", ENGINE_TEXTS[0]));
            folders.push(status);
        }
    }
    let ticked: Vec<String> = (0..ENGINE_TEXTS.len()).map(|i| format!("v{i}")).collect();
    host.tick(&ticked.iter().map(String::as_str).collect::<Vec<_>>());

    let raw = call(&dispatcher, "sync.status", json!({})).await.unwrap();
    assert_clean(&raw.to_string());
    let answer: SyncStatusAnswer = serde_json::from_value(raw).unwrap();
    assert_eq!(answer.folders.len(), ENGINE_TEXTS.len());
    let warning = answer.folders[0].warning.as_deref().expect("warning");
    assert_eq!(warning, "fetch <remote> failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_now_carries_no_credential() {
    let (_world, _dir, sync, host, dispatcher) = setup().await;
    host.set_writes(WriteMode::Apply);
    for text in ENGINE_TEXTS {
        *sync.fail_now.lock().unwrap() = Some(format!("{text}: caused by: {}", ENGINE_TEXTS[2]));
        let err = call(&dispatcher, "sync.now", json!({"vault": "main"}))
            .await
            .expect_err("the pass fails");
        assert_eq!(err.code, ErrorCode::Unavailable, "{err:?}");
        assert_clean(&format!(
            "{} {} {}",
            err.reason,
            err.detail,
            json!(err.detail)
        ));
        assert!(err.detail.contains("<remote>") || err.detail.contains("<redacted>"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_is_a_read_and_starts_no_pass() {
    let (_world, _dir, sync, host, dispatcher) = setup().await;

    for mode in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
        host.set_writes(mode);
        call(&dispatcher, "sync.status", json!({}))
            .await
            .expect("sync.status succeeds in every write mode");
    }
    assert!(sync.passes.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn now_is_refused_until_apply_and_never_a_proposal() {
    let (_world, _dir, sync, host, dispatcher) = setup().await;

    for (mode, reason) in [
        (WriteMode::Refuse, "writes_refused"),
        (WriteMode::Propose, "no_proposal_form"),
    ] {
        host.set_writes(mode);
        let err = call(&dispatcher, "sync.now", json!({"vault": "main"}))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Refused, "{mode:?}");
        assert_eq!(err.reason, reason, "{mode:?}");
    }
    assert!(sync.passes.lock().unwrap().is_empty());

    host.set_writes(WriteMode::Apply);
    let raw = call(&dispatcher, "sync.now", json!({"vault": "main"}))
        .await
        .unwrap();
    let answer: SyncNowAnswer = serde_json::from_value(raw).unwrap();
    assert_eq!(answer.vault, "main");
    assert!(answer.committed);
    assert!(!answer.line.contains("s3cret"), "{}", answer.line);
    assert!(!answer.line.contains("ana:"), "{}", answer.line);
    assert_eq!(*sync.passes.lock().unwrap(), vec!["main".to_owned()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn now_reaches_only_a_ticked_vault() {
    let (_world, _dir, sync, host, dispatcher) = setup().await;
    host.set_writes(WriteMode::Apply);

    for vault in ["other", "ghost"] {
        let err = call(&dispatcher, "sync.now", json!({"vault": vault}))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound, "{vault}");
        assert_eq!(err.reason, "unknown_domain", "{vault}");
    }
    assert!(sync.passes.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_input_is_refused() {
    let (_world, _dir, _sync, _host, dispatcher) = setup().await;

    let err = call(&dispatcher, "sync.status", json!({"all": true}))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
}
