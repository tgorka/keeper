//! Socket rung C over real vault directories (`DirVaults`) and a real `Hq`
//! on real local replicas (link down), behind keeper's wire dispatcher:
//!
//! - reads: `notes.vaults`, `notes.list`, `notes.query`, `notes.history`,
//!   `notes.tags` answer only the ticked vaults held here, match the view's
//!   default lens, order, paging and query language, and never touch the
//!   vault files or replica state (checked again after 1 s);
//! - writes: `notes.create`, `notes.trash`, `notes.rename` are refused under
//!   `refuse`, refused `no_proposal_form` under `propose`, refused as
//!   `NOT_FOUND` (`unknown_domain`) on unticked or unknown vaults, run as
//!   the person under `apply`, and reject any path escape or invalid title.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_notes_api::{
    CreateAnswer, HistoryAnswer, NoteRef, NotesPage, Revision, TagCount, TagsAnswer, TrashAnswer,
    VaultInfo, VaultsAnswer,
};
use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, ErrorCode, OpError, WriteMode};
use serde_json::{json, Value};
use support::{
    compose, days_ago, message, session, tree, world, DirVaults, TestHost, World, TGDRIVE, TODAY,
};
use tempfile::TempDir;

struct Fixture {
    world: World,
    host: Arc<TestHost>,
    dispatcher: WireDispatcher,
    parent: TempDir,
    main: PathBuf,
    other: PathBuf,
}

async fn call(d: &WireDispatcher, id: &str, input: Value) -> Result<Value, OpError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call_id = NEXT
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .to_string();
    d.call(Door::Cli, &call_id, id, input).await
}

async fn setup() -> Fixture {
    let parent = tempfile::tempdir().unwrap();
    let main = parent.path().join("main");
    let other = parent.path().join("other");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&other).unwrap();

    let world = world().await;
    let host = TestHost::new(&[TGDRIVE]);
    host.tick(&["main"]);
    let vaults = Arc::new(DirVaults {
        vaults: vec![
            ("main".to_owned(), main.clone()),
            ("other".to_owned(), other.clone()),
        ],
    });
    let (_, dispatcher) = compose(&world, vaults, Arc::clone(&host));
    Fixture {
        world,
        host,
        dispatcher,
        parent,
        main,
        other,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn row_ids(page: &NotesPage) -> Vec<&str> {
    page.rows.iter().map(|row| row.note.as_str()).collect()
}

fn revision(rev: &str, when_ms: i64, subject: &str) -> Revision {
    Revision {
        rev: rev.to_owned(),
        when_ms,
        device: "hesperia".to_owned(),
        origin: "local".to_owned(),
        source: "person".to_owned(),
        subject: subject.to_owned(),
    }
}

// ------------------------------------------------------------------- reads

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_rung_c_read_writes_the_vault_or_the_replica() {
    let f = setup().await;
    write_file(
        &f.main,
        "alpha.md",
        "title: Alpha\ntags: project\nupdated: 100\n\nalpha body text\n",
    );
    let history = json!({
        "alpha.md": [revision("r1", 1000, "initial")]
    });
    write_file(&f.main, ".keeper/history.json", &history.to_string());

    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, Some(at));
    ops.push(message("q", "s", false, at));
    f.world.write(TGDRIVE, ops);
    f.world.outbox_at(TGDRIVE, 2).await;

    let before = (f.world.marks(TGDRIVE, "s"), tree(&f.main));
    assert!(!before.0 .0.is_null(), "a read point to keep");

    let reads = [
        ("notes.vaults", json!({})),
        ("notes.list", json!({"vault": "main"})),
        (
            "notes.query",
            json!({"vault": "main", "query": "text:alpha"}),
        ),
        ("notes.history", json!({"vault": "main", "note": "alpha"})),
        ("notes.tags", json!({"vault": "main"})),
    ];
    for (id, input) in reads {
        call(&f.dispatcher, id, input).await.expect(id);
        assert_eq!((f.world.marks(TGDRIVE, "s"), tree(&f.main)), before, "{id}");
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        (f.world.marks(TGDRIVE, "s"), tree(&f.main)),
        before,
        "after one second"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vaults_are_the_ticked_ones_held_here() {
    let f = setup().await;
    write_file(&f.main, "a.md", "title: A\n\nbody a\n");
    write_file(&f.main, "b.md", "title: B\n\nbody b\n");
    write_file(&f.other, "c.md", "title: C\n\nbody c\n");

    let first: VaultsAnswer = serde_json::from_value(
        call(&f.dispatcher, "notes.vaults", json!({}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        first.vaults,
        vec![VaultInfo {
            id: "main".to_owned(),
            name: "Vault main".to_owned(),
            notes: 2,
        }]
    );

    f.host.tick(&["main", "other", "ghost"]);
    let second: VaultsAnswer = serde_json::from_value(
        call(&f.dispatcher, "notes.vaults", json!({}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        second.vaults,
        vec![
            VaultInfo {
                id: "main".to_owned(),
                name: "Vault main".to_owned(),
                notes: 2,
            },
            VaultInfo {
                id: "other".to_owned(),
                name: "Vault other".to_owned(),
                notes: 1,
            },
        ]
    );

    f.host.tick(&["other", "ghost", "main"]);
    let reordered: VaultsAnswer = serde_json::from_value(
        call(&f.dispatcher, "notes.vaults", json!({}))
            .await
            .unwrap(),
    )
    .unwrap();
    let ids: Vec<&str> = reordered.vaults.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, vec!["other", "main"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_is_the_view_s_default_lens_and_order() {
    let f = setup().await;
    write_file(
        &f.main,
        "pin-old.md",
        "title: Pin Old\nflags: pinned\nupdated: 100\n\nbody\n",
    );
    write_file(
        &f.main,
        "pin-new.md",
        "title: Pin New\nflags: pinned\nupdated: 200\n\nbody\n",
    );
    write_file(&f.main, "tie-b.md", "title: Tie B\nupdated: 300\n\nbody\n");
    write_file(&f.main, "tie-a.md", "title: Tie A\nupdated: 300\n\nbody\n");
    write_file(&f.main, "older.md", "title: Older\nupdated: 50\n\nbody\n");
    write_file(
        &f.main,
        "archived.md",
        "title: Archived\nflags: archived\nupdated: 999\n\nbody\n",
    );
    write_file(
        &f.main,
        "conflict.md",
        "title: Conflict\nflags: conflict\nupdated: 999\n\nbody\n",
    );
    write_file(
        &f.main,
        "secret.md",
        "title: Secret\nflags: private\nupdated: 400\n\nbody\n",
    );

    let default_page: NotesPage = serde_json::from_value(
        call(&f.dispatcher, "notes.list", json!({"vault": "main"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(default_page.vault, "main");
    assert_eq!(default_page.total, 5);
    assert_eq!(default_page.next, None);
    assert_eq!(
        row_ids(&default_page),
        vec!["pin-new", "pin-old", "tie-a", "tie-b", "older"]
    );
    assert!(default_page.rows[0].pinned);
    assert!(default_page.rows[1].pinned);
    assert!(!default_page.rows[2].pinned);
    assert!(default_page.rows.iter().all(|row| !row.archived));

    // `include_private` is keeper's window's alone: refused from the socket.
    let refused = call(
        &f.dispatcher,
        "notes.list",
        json!({"vault": "main", "include_private": true}),
    )
    .await
    .expect_err("include_private from wire");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_pages_at_most_500() {
    let f = setup().await;
    for i in 0..600u32 {
        write_file(
            &f.main,
            &format!("n{i:03}.md"),
            &format!("title: Note {i:03}\nupdated: {i}\n\nbody {i}\n"),
        );
    }

    let first: NotesPage = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.list",
            json!({"vault": "main", "limit": 1000}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first.rows.len(), 500);
    assert_eq!(first.total, 600);
    assert_eq!(first.next, Some(500));

    let rest: NotesPage = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.list",
            json!({"vault": "main", "offset": 500, "limit": 1000}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(rest.rows.len(), 100);
    assert_eq!(rest.total, 600);
    assert_eq!(rest.next, None);

    let default_page: NotesPage = serde_json::from_value(
        call(&f.dispatcher, "notes.list", json!({"vault": "main"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(default_page.rows.len(), 60);
    assert_eq!(default_page.total, 600);
    assert_eq!(default_page.next, Some(60));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_selects_with_the_view_s_language() {
    let f = setup().await;
    write_file(
        &f.main,
        "p1.md",
        "title: P1\ntags: project\nflags: pinned\nupdated: 200\n\nbody\n",
    );
    write_file(
        &f.main,
        "p2.md",
        "title: P2\ntags: project/x\nupdated: 100\n\nbody\n",
    );
    write_file(
        &f.main,
        "other.md",
        "title: Other\ntags: personal\nupdated: 300\n\nbody\n",
    );
    write_file(
        &f.main,
        "priv.md",
        "title: Priv\ntags: project\nflags: private\nupdated: 400\n\nbody\n",
    );

    let tagged: NotesPage = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.query",
            json!({"vault": "main", "query": "tag:project"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(row_ids(&tagged), vec!["p1", "p2"]);

    let pinned: NotesPage = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.query",
            json!({"vault": "main", "query": "is:pinned"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(row_ids(&pinned), vec!["p1"]);

    for bad in ["date:updated>=", "("] {
        let err = call(
            &f.dispatcher,
            "notes.query",
            json!({"vault": "main", "query": bad}),
        )
        .await
        .expect_err(bad);
        assert_eq!(err.code, ErrorCode::InvalidArgument, "query={bad}");
        assert_eq!(err.reason, "/query", "query={bad}");
        assert!(!err.detail.is_empty(), "query={bad}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_and_tags_answer_the_vault_s() {
    let f = setup().await;
    write_file(
        &f.main,
        "n1.md",
        "title: N1\ntags: project\nupdated: 200\n\nbody\n",
    );
    write_file(
        &f.main,
        "n2.md",
        "title: N2\ntags: project/x\nupdated: 100\n\nbody\n",
    );
    let history_json = json!({
        "n1.md": [
            revision("r2", 2000, "second edit"),
            revision("r1", 1000, "first edit"),
        ]
    });
    write_file(&f.main, ".keeper/history.json", &history_json.to_string());

    let all: HistoryAnswer = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.history",
            json!({"vault": "main", "note": "n1"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(all.vault, "main");
    assert_eq!(all.note, "n1");
    assert_eq!(all.revisions.len(), 2);
    assert_eq!(all.revisions[0].rev, "r2");
    assert_eq!(all.revisions[1].rev, "r1");
    assert!(all.revisions[0].when_ms > all.revisions[1].when_ms);

    let one: HistoryAnswer = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.history",
            json!({"vault": "main", "note": "n1", "limit": 1}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(one.revisions.len(), 1);
    assert_eq!(one.revisions[0].rev, "r2");

    let missing = call(
        &f.dispatcher,
        "notes.history",
        json!({"vault": "main", "note": "missing"}),
    )
    .await
    .expect_err("unknown note");
    assert_eq!(missing.code, ErrorCode::NotFound);

    let tags: TagsAnswer = serde_json::from_value(
        call(&f.dispatcher, "notes.tags", json!({"vault": "main"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(tags.vault, "main");
    assert_eq!(
        tags.tags,
        vec![
            TagCount {
                path: "project".to_owned(),
                count: 2,
            },
            TagCount {
                path: "project/x".to_owned(),
                count: 1,
            },
        ]
    );
}

// --------------------------------------------------------- reach and modes

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unticked_or_unknown_vaults_are_not_found_for_every_op() {
    let f = setup().await;
    write_file(&f.other, "secret.md", "title: Secret\n\nprivate body\n");
    let before_other = tree(&f.other);
    f.host.set_writes(WriteMode::Apply);

    for vault in ["other", "ghost"] {
        let ops = [
            ("notes.list", json!({"vault": vault})),
            (
                "notes.query",
                json!({"vault": vault, "query": "tag:project"}),
            ),
            ("notes.history", json!({"vault": vault, "note": "secret"})),
            ("notes.tags", json!({"vault": vault})),
            (
                "notes.create",
                json!({"vault": vault, "title": "New", "body": "hello"}),
            ),
            ("notes.trash", json!({"vault": vault, "note": "secret"})),
            (
                "notes.rename",
                json!({"vault": vault, "note": "secret", "title": "Renamed"}),
            ),
        ];
        for (id, input) in ops {
            let Err(err) = call(&f.dispatcher, id, input).await else {
                panic!("{id} on {vault} should fail");
            };
            assert_eq!(err.code, ErrorCode::NotFound, "{id} on {vault}");
            assert_eq!(err.reason, "unknown_domain", "{id} on {vault}");
        }
    }
    assert_eq!(tree(&f.other), before_other, "unticked vault unchanged");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_write_is_refused_until_apply_and_never_a_proposal() {
    let f = setup().await;
    write_file(&f.main, "keep.md", "title: Keep\n\nkeep body\n");
    let before = tree(&f.main);

    let writes = [
        (
            "notes.create",
            json!({"vault": "main", "title": "Blocked", "body": "no"}),
        ),
        ("notes.trash", json!({"vault": "main", "note": "keep"})),
        (
            "notes.rename",
            json!({"vault": "main", "note": "keep", "title": "Moved"}),
        ),
    ];
    for (mode, reason) in [
        (WriteMode::Refuse, "writes_refused"),
        (WriteMode::Propose, "no_proposal_form"),
    ] {
        f.host.set_writes(mode);
        for (id, input) in &writes {
            let err = call(&f.dispatcher, id, input.clone()).await.expect_err(id);
            assert_eq!(err.code, ErrorCode::Refused, "{id} {mode:?}");
            assert_eq!(err.reason, reason, "{id} {mode:?}");
        }
    }
    assert_eq!(tree(&f.main), before, "nothing written");
}

// ------------------------------------------------------------------ writes

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_trash_rename_are_the_person_s_under_apply() {
    let f = setup().await;
    f.host.set_writes(WriteMode::Apply);

    let created: CreateAnswer = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.create",
            json!({
                "vault": "main",
                "title": "Design Spec",
                "body": "First draft body",
                "tags": ["project", "project/keeper"],
                "dest": "projects",
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let expected_prefix = format!("projects/{TODAY}-");
    assert_eq!(created.note.vault, "main");
    assert_eq!(created.note.title, "Design Spec");
    assert!(
        created.note.path.starts_with(&expected_prefix) && created.note.path.ends_with(".md"),
        "unexpected path: {}",
        created.note.path
    );
    assert!(f.main.join(&created.note.path).is_file());
    let original_bytes = std::fs::read(f.main.join(&created.note.path)).unwrap();

    let listed: NotesPage = serde_json::from_value(
        call(&f.dispatcher, "notes.list", json!({"vault": "main"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(row_ids(&listed), vec![created.note.note.as_str()]);
    assert_eq!(listed.rows[0].path, created.note.path);
    assert_eq!(listed.rows[0].title, "Design Spec");
    assert_eq!(listed.rows[0].tags, vec!["project", "project/keeper"]);

    let renamed: NoteRef = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.rename",
            json!({
                "vault": "main",
                "note": created.note.note,
                "title": "Final Spec",
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(renamed.vault, "main");
    assert_eq!(renamed.title, "Final Spec");
    assert!(
        renamed.path.starts_with(&expected_prefix) && renamed.path.ends_with(".md"),
        "unexpected renamed path: {}",
        renamed.path
    );
    assert_ne!(renamed.path, created.note.path);
    assert!(!f.main.join(&created.note.path).exists(), "old path gone");
    assert_eq!(
        std::fs::read(f.main.join(&renamed.path)).unwrap(),
        original_bytes,
        "bytes preserved across rename"
    );

    // Renaming another note to the same title picks a free sibling name.
    let second_bytes = b"title: Second\n\nsecond body\n";
    write_file(
        &f.main,
        "projects/second.md",
        std::str::from_utf8(second_bytes).unwrap(),
    );
    let collided: NoteRef = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.rename",
            json!({
                "vault": "main",
                "note": "projects/second",
                "title": "Final Spec",
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(
        collided.path.starts_with(&expected_prefix) && collided.path.ends_with(".md"),
        "unexpected collided path: {}",
        collided.path
    );
    assert_ne!(collided.path, renamed.path);
    assert!(f.main.join(&renamed.path).is_file());
    assert!(f.main.join(&collided.path).is_file());
    assert_eq!(
        std::fs::read(f.main.join(&renamed.path)).unwrap(),
        original_bytes,
        "existing target untouched"
    );
    assert_eq!(
        std::fs::read(f.main.join(&collided.path)).unwrap(),
        second_bytes,
        "renamed note bytes kept"
    );

    // DirVaults derives note id from vault-relative path without `.md`.
    let renamed_id = renamed.path.strip_suffix(".md").unwrap().to_owned();
    let trashed: TrashAnswer = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.trash",
            json!({"vault": "main", "note": renamed_id}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(trashed.vault, "main");
    assert_eq!(trashed.path, renamed.path);
    assert!(!f.main.join(&renamed.path).exists());
    let graves: Vec<_> = std::fs::read_dir(f.main.join(".keeper/trash"))
        .unwrap()
        .flatten()
        .filter(|grave| grave.path().join(&renamed.path).is_file())
        .collect();
    assert_eq!(graves.len(), 1, "one grave holds the trashed note");

    let after_trash: NotesPage = serde_json::from_value(
        call(&f.dispatcher, "notes.list", json!({"vault": "main"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        after_trash.rows.iter().all(|row| row.path != renamed.path),
        "trashed note absent from list"
    );

    let trash_missing = call(
        &f.dispatcher,
        "notes.trash",
        json!({"vault": "main", "note": "does-not-exist"}),
    )
    .await
    .expect_err("unknown note trash");
    assert_eq!(trash_missing.code, ErrorCode::NotFound);

    let rename_missing = call(
        &f.dispatcher,
        "notes.rename",
        json!({"vault": "main", "note": "does-not-exist", "title": "Any"}),
    )
    .await
    .expect_err("unknown note rename");
    assert_eq!(rename_missing.code, ErrorCode::NotFound);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_write_leaves_the_vault() {
    let f = setup().await;
    write_file(&f.main, "seed.md", "title: Seed\n\nbody\n");
    f.host.set_writes(WriteMode::Apply);

    let before_main = tree(&f.main);
    let before_parent = tree(f.parent.path());

    for dest in ["../out", "/abs", "a//b", ".keeper/x", ".Git"] {
        let err = call(
            &f.dispatcher,
            "notes.create",
            json!({"vault": "main", "title": "Bad", "dest": dest}),
        )
        .await
        .expect_err(dest);
        assert_eq!(err.code, ErrorCode::InvalidArgument, "dest={dest}");
        assert_eq!(err.reason, "/dest", "dest={dest}");
    }

    let template_err = call(
        &f.dispatcher,
        "notes.create",
        json!({"vault": "main", "title": "Bad", "template": "../../etc/passwd"}),
    )
    .await
    .expect_err("template escape");
    assert_eq!(template_err.code, ErrorCode::InvalidArgument);
    assert_eq!(template_err.reason, "/template");

    let long_title = "a".repeat(201);
    let title_err = call(
        &f.dispatcher,
        "notes.create",
        json!({"vault": "main", "title": long_title}),
    )
    .await
    .expect_err("201-char title");
    assert_eq!(title_err.code, ErrorCode::InvalidArgument);
    assert_eq!(title_err.reason, "/title");

    let empty_rename = call(
        &f.dispatcher,
        "notes.rename",
        json!({"vault": "main", "note": "seed", "title": ""}),
    )
    .await
    .expect_err("empty rename title");
    assert_eq!(empty_rename.code, ErrorCode::InvalidArgument);
    assert_eq!(empty_rename.reason, "/title");

    assert_eq!(tree(&f.main), before_main, "vault unchanged");
    assert_eq!(tree(f.parent.path()), before_parent, "parent dir unchanged");
}

// ------------------------------------------------- fix round 1: H1 and H3

/// A folder `outside` beside the vaults holding one file, and its snapshot.
fn outside(f: &Fixture) -> (PathBuf, std::collections::BTreeMap<String, Vec<u8>>) {
    let outside = f.parent.path().join("outside");
    write_file(&outside, "secret.md", "title: Outside\n\nOUTSIDE BYTES\n");
    let before = tree(&outside);
    (outside, before)
}

fn assert_note_refused(err: &OpError, what: &str) {
    assert_eq!(err.code, ErrorCode::Refused, "{what}: {err:?}");
    assert_eq!(err.reason, "note_refused", "{what}: {err:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_write_follows_a_link_out_of_the_vault() {
    use std::os::unix::fs::symlink;
    let f = setup().await;
    let (outside, before) = outside(&f);
    write_file(&f.main, "seed.md", "title: Seed\n\nbody\n");
    // A folder link in the middle of a path, a file link used as a template,
    // and a dangling link as a destination folder.
    symlink(&outside, f.main.join("linked")).unwrap();
    symlink(outside.join("secret.md"), f.main.join("tpl.md")).unwrap();
    symlink(outside.join("gone"), f.main.join("dangling")).unwrap();
    f.host.set_writes(WriteMode::Apply);

    for dest in ["linked", "linked/deeper", "dangling"] {
        let err = call(
            &f.dispatcher,
            "notes.create",
            json!({"vault": "main", "title": "Escape", "dest": dest}),
        )
        .await
        .expect_err(dest);
        assert_note_refused(&err, dest);
    }

    // A template that links outside the vault cannot be read safely inside the
    // vault, so the wire gate refuses it before creating a note.
    for template in ["tpl.md", "linked/secret.md"] {
        let err = call(
            &f.dispatcher,
            "notes.create",
            json!({"vault": "main", "title": "From template", "template": template}),
        )
        .await
        .expect_err(template);
        assert_eq!(err.code, ErrorCode::Refused, "{template}: {err:?}");
        assert_eq!(err.reason, "private", "{template}: {err:?}");
    }

    // The index lists the note behind the folder link (a stale or swapped
    // parent); renaming or trashing it must not move the outside file. Because
    // the file cannot be read inside the vault, the wire gate refuses it before
    // any write runs.
    let rename = call(
        &f.dispatcher,
        "notes.rename",
        json!({"vault": "main", "note": "linked/secret", "title": "Pulled in"}),
    )
    .await
    .expect_err("rename through a link");
    assert_eq!(rename.code, ErrorCode::Refused, "rename: {rename:?}");
    let trash = call(
        &f.dispatcher,
        "notes.trash",
        json!({"vault": "main", "note": "linked/secret"}),
    )
    .await
    .expect_err("trash through a link");
    assert_eq!(trash.code, ErrorCode::Refused, "trash: {trash:?}");

    // keeper's own trash folder linked out of the vault.
    symlink(&outside, f.main.join(".keeper")).unwrap();
    let trash = call(
        &f.dispatcher,
        "notes.trash",
        json!({"vault": "main", "note": "seed"}),
    )
    .await
    .expect_err("trash into a linked .keeper");
    assert_note_refused(&trash, "linked trash");
    assert!(f.main.join("seed.md").is_file());

    assert_eq!(
        tree(&outside),
        before,
        "nothing outside written, moved or added"
    );
    assert!(!outside.join("gone").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_create_racing_another_for_its_name_replaces_nothing() {
    let f = setup().await;
    f.host.set_writes(WriteMode::Apply);
    // The competing writer lands on the very name this create chose, after
    // the choice and before the install.
    let _hook = support::before_install(&f.main, |root, rel| {
        std::fs::write(root.join(rel), "THE OTHER WRITER").unwrap();
    });

    let err = call(
        &f.dispatcher,
        "notes.create",
        json!({"vault": "main", "title": "Same Title", "body": "mine"}),
    )
    .await
    .expect_err("the name was taken meanwhile");
    assert_note_refused(&err, "create race");
    let notes = tree(&f.main);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(
        notes.values().next().unwrap(),
        b"THE OTHER WRITER",
        "the other writer's note kept"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_racing_another_for_its_name_replaces_nothing() {
    let f = setup().await;
    write_file(&f.main, "first.md", "title: First\n\nfirst body\n");
    f.host.set_writes(WriteMode::Apply);
    let _hook = support::before_install(&f.main, |root, rel| {
        std::fs::write(root.join(rel), "THE OTHER WRITER").unwrap();
    });

    let err = call(
        &f.dispatcher,
        "notes.rename",
        json!({"vault": "main", "note": "first", "title": "Taken"}),
    )
    .await
    .expect_err("the name was taken meanwhile");
    assert_note_refused(&err, "rename race");
    let notes = tree(&f.main);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!(notes["first.md"], b"title: First\n\nfirst body\n");
    assert!(
        notes.values().any(|bytes| bytes == b"THE OTHER WRITER"),
        "the other writer's note kept"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_refuses_private_template_and_history_omits_private_revisions() {
    let f = setup().await;
    write_file(
        &f.main,
        "templates/secret-tpl.md",
        "---\ntags: [private]\n---\nSecret template body\n",
    );
    write_file(&f.main, "inline-tpl.md", "Template words #private/team\n");
    write_file(&f.main, "open.md", "title: Open\n\nopen now\n");
    write_file(
        &f.main,
        ".keeper/history.json",
        &serde_json::to_string(&json!({
            "open.md": [
                {"rev": "r-open", "when_ms": 300, "device": "d1", "origin": "edit", "source": "person", "subject": "open edit"},
                {"rev": "r-priv", "when_ms": 200, "device": "d1", "origin": "edit", "source": "person", "subject": "secret edit"},
                {"rev": "r-unreadable", "when_ms": 100, "device": "d1", "origin": "edit", "source": "person", "subject": "missing body"}
            ]
        }))
        .unwrap(),
    );
    write_file(
        &f.main,
        ".keeper/history_texts.json",
        &serde_json::to_string(&json!({
            "open.md": {
                "r-open": "Open revision body\n",
                "r-priv": "Formerly #private body\n"
            }
        }))
        .unwrap(),
    );
    f.host.set_writes(WriteMode::Apply);

    let before = tree(&f.main);
    for tpl in ["secret-tpl.md", "templates/secret-tpl.md", "inline-tpl.md"] {
        let err = call(
            &f.dispatcher,
            "notes.create",
            json!({"vault": "main", "title": "Copy", "template": tpl}),
        )
        .await
        .expect_err(tpl);
        assert_eq!(err.code, ErrorCode::Refused, "{tpl}: {err:?}");
        assert_eq!(err.reason, "private", "{tpl}: {err:?}");
    }
    assert_eq!(
        tree(&f.main),
        before,
        "no note created from private template"
    );

    let hist: HistoryAnswer = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.history",
            json!({"vault": "main", "note": "open"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let revs: Vec<&str> = hist.revisions.iter().map(|r| r.rev.as_str()).collect();
    assert_eq!(revs, vec!["r-open"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_filters_out_invalid_utf8_revisions() {
    let f = setup().await;
    write_file(&f.main, "open.md", "title: Open\n\nopen now\n");
    write_file(
        &f.main,
        ".keeper/history.json",
        &serde_json::to_string(&json!({
            "open.md": [
                {"rev": "r-open", "when_ms": 200, "device": "d1", "origin": "edit", "source": "person", "subject": "open"},
                {"rev": "r-bad-utf8", "when_ms": 100, "device": "d1", "origin": "edit", "source": "person", "subject": "bad bytes"}
            ]
        }))
        .unwrap(),
    );
    write_file(
        &f.main,
        ".keeper/history_texts.json",
        &serde_json::to_string(&json!({
            "open.md": {"r-open": "Open revision body\n"}
        }))
        .unwrap(),
    );
    let raw_dir = f.main.join(".keeper").join("history_bytes");
    std::fs::create_dir_all(&raw_dir).unwrap();
    std::fs::write(raw_dir.join("r-bad-utf8"), [0xff, 0xfe, b'h', b'i']).unwrap();

    let hist: HistoryAnswer = serde_json::from_value(
        call(
            &f.dispatcher,
            "notes.history",
            json!({"vault": "main", "note": "open"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let revs: Vec<&str> = hist.revisions.iter().map(|r| r.rev.as_str()).collect();
    assert_eq!(
        revs,
        vec!["r-open"],
        "invalid UTF-8 revision must fail closed and be omitted from notes.history"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_create_refuses_initially_empty_private_role_folder_and_default_template() {
    struct RoleFolderShut {
        private_prefix: String,
    }
    impl keeper_core_adapter::notes::Shut for RoleFolderShut {
        fn open_text(&self, text: &str) -> bool {
            keeper_core_adapter::notes::open_text(text)
        }
        fn left_out(
            &self,
            _: &str,
            subfolder: Option<&str>,
            notes: &[&str],
        ) -> Result<std::collections::HashSet<String>, keeper_core_adapter::notes::ShutError>
        {
            let sub = subfolder.unwrap_or("").trim().trim_matches('/');
            let mut out = std::collections::HashSet::new();
            for rel in notes {
                let rel_trimmed = rel.trim().trim_matches('/');
                let full = match (sub.is_empty(), rel_trimmed.is_empty()) {
                    (true, true) => String::new(),
                    (true, false) => rel_trimmed.to_owned(),
                    (false, true) => sub.to_owned(),
                    (false, false) => format!("{sub}/{rel_trimmed}"),
                };
                if full == self.private_prefix
                    || full.starts_with(&format!("{}/", self.private_prefix))
                {
                    out.insert((*rel).to_owned());
                }
            }
            Ok(out)
        }
    }

    let parent = tempfile::tempdir().unwrap();
    let priv_vault = parent.path().join("priv_vault");
    let open_vault = parent.path().join("open_vault");
    std::fs::create_dir_all(&priv_vault).unwrap();
    std::fs::create_dir_all(&open_vault).unwrap();
    // Initially empty private role folder ("Secret/Notes") with no notes inside.
    write_file(&priv_vault, ".keeper/subfolder", "Secret/Notes\n");
    // Open role folder ("Public/Notes") whose default template is marked private.
    write_file(&open_vault, ".keeper/subfolder", "Public/Notes\n");
    write_file(&open_vault, ".keeper/default_template", "default-tpl.md\n");
    write_file(
        &open_vault,
        "templates/default-tpl.md",
        "---\ntags: [private]\n---\nDefault secret scaffold\n",
    );

    let world = world().await;
    let host = TestHost::new(&["alpha"]);
    host.tick(&["priv_vault", "open_vault"]);
    host.set_writes(WriteMode::Apply);
    let vaults = Arc::new(DirVaults {
        vaults: vec![
            ("priv_vault".to_owned(), priv_vault.clone()),
            ("open_vault".to_owned(), open_vault.clone()),
        ],
    });
    let shut = Arc::new(RoleFolderShut {
        private_prefix: "Secret".to_owned(),
    });
    let (_rt, dispatcher) = support::compose_with_shut(&world, vaults, Arc::clone(&host), shut);

    let before_priv = tree(&priv_vault);
    for (label, input) in [
        (
            "root without dest or template",
            json!({"vault": "priv_vault", "title": "Root Note"}),
        ),
        (
            "explicit dest",
            json!({"vault": "priv_vault", "title": "Sub Note", "dest": "nested"}),
        ),
        (
            "explicit template",
            json!({"vault": "priv_vault", "title": "Tpl Note", "template": "plain.md"}),
        ),
    ] {
        let err = call(&dispatcher, "notes.create", input)
            .await
            .expect_err(label);
        assert_eq!(err.code, ErrorCode::Refused, "{label}: {err:?}");
        assert_eq!(err.reason, "private", "{label}: {err:?}");
    }
    assert_eq!(
        tree(&priv_vault),
        before_priv,
        "nothing written into private role folder"
    );

    let before_open = tree(&open_vault);
    let err = call(
        &dispatcher,
        "notes.create",
        json!({"vault": "open_vault", "title": "Uses Default"}),
    )
    .await
    .expect_err("private default template");
    assert_eq!(err.code, ErrorCode::Refused, "{err:?}");
    assert_eq!(err.reason, "private", "{err:?}");
    assert_eq!(
        tree(&open_vault),
        before_open,
        "nothing written from private default template"
    );
}
