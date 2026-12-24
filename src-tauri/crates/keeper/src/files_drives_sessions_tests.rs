//! Story 119.4 AC3 and AC7: `keeper-agent`'s sessions board, journaled move
//! executor and promotion into the notes vault over a real `keeper-files`
//! drive folder across two replicas.

use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_agent::promote::{promote_in, promote_out, OutOf, Request, VaultWriter};
use keeper_agent::sessions::{board, exec, scan};
use keeper_core::sessions::plan::{compile_archive, sha256_hex, ArchiveDecision, Emptying};
use keeper_core::sessions::pool::{read_pool, PoolFile};
use keeper_core::sessions::shape::TaskStatus;
use keeper_core::sessions::tasks::{compile_move, TaskFile};
use keeper_files_api::rows::Operation;

use crate::files_drives::tests::{device, wb, World};

use super::drive_folder;

const README_BOARD: &str = "---\nid: 01J5AAAAAAAAAAAAAAAAAAAAAA\ntags: [about]\n---\n# Release notes\n\n## Summary\n\nNotes for 0.9.\n";
const README_PROMOTE: &str = "---\nid: 01J5AAAAAAAAAAAAAAAAAAAAAA\n---\n# Harvest\n\n## Promote\n\n<!-- promotion notes -->\n\n| workspace | → artifacts | note |\n| --------- | ----------- | ---- |\n\n## After\n\nkept\n";

struct DriveVaultWriter(crate::notes_vault::Vault);

impl VaultWriter for DriveVaultWriter {
    fn subfolder(&self, profile_id: &str) -> Option<String> {
        (self.0.id == profile_id).then(|| self.0.config.subfolder.clone())
    }

    fn write(
        &self,
        profile_id: &str,
        subfolder: &str,
        rel: &str,
        text: &str,
    ) -> Result<(), String> {
        if self.0.id != profile_id || self.0.config.subfolder != subfolder {
            return Err("vault mismatch".to_owned());
        }
        crate::notes_vault::write_vault_file_durable(&self.0, rel, text)
            .map_err(|error| error.to_string())
    }

    fn amend(
        &self,
        _profile_id: &str,
        _rel: &str,
        _amend: &dyn Fn(&str) -> Option<String>,
    ) -> Result<bool, String> {
        Err("amend unused".to_owned())
    }
}

#[test]
fn s1194_ac3_board_lists_zone_and_moves_a_task_card_in_one_change() {
    const SESSION: &str = "active/2026-09-30-release-notes";
    let world = World::new();
    world.file(
        "60-sessions/active/2026-09-30-release-notes/README.md",
        README_BOARD.as_bytes(),
    );
    world.file(
        "60-sessions/active/2026-09-30-release-notes/collect.md",
        b"---\ntags: [task]\nstatus: todo\norder: 1\n---\n# Collect the merged PRs\n",
    );
    world.file(
        "60-sessions/active/2026-09-30-release-notes/review.md",
        b"---\ntags: [task]\nstatus: done\norder: 2\n---\n# Review the draft\n",
    );

    let a = device(&world, "ana.1", true);
    let b = device(&world, "ana.2", true);
    assert!(crate::sessions_root::register_drive(&a.held).is_some());

    let zone_a = a.path("60-sessions");
    let row_a = scan::scan_zone(&zone_a)
        .into_iter()
        .find(|row| row.path == SESSION)
        .expect("scan_zone lists the seeded session on device a");
    let detail_a = board::detail(&zone_a, row_a);
    let before_card = detail_a
        .tasks
        .iter()
        .find(|task| task.rel_path == "collect.md")
        .expect("board lists collect.md");
    assert_eq!(before_card.status.as_deref(), Some("todo"));

    let pool_read = scan::read_session_pool(&zone_a.join(SESSION), SESSION.to_owned());
    let pool = read_pool(
        &pool_read
            .files
            .iter()
            .map(|(rel, text, _)| PoolFile { rel, text })
            .collect::<Vec<_>>(),
    );
    let text = pool_read
        .files
        .iter()
        .find(|(rel, _, _)| rel == "collect.md")
        .map(|(_, text, _)| text.as_str())
        .expect("collect.md text");
    let column: Vec<TaskFile<'_>> = pool
        .tasks
        .iter()
        .filter(|entry| entry.status == Some(TaskStatus::Done) && entry.rel != "collect.md")
        .map(|entry| TaskFile {
            rel: &entry.rel,
            text: pool_read
                .files
                .iter()
                .find(|(rel, _, _)| *rel == entry.rel)
                .map_or("", |(_, text, _)| text.as_str()),
            order: entry.order.value,
        })
        .collect();
    let plan = compile_move(
        &pool_read.path,
        "collect.md",
        text,
        TaskStatus::Done,
        &column,
        0,
    )
    .expect("compile_move");

    let before = world.server.events().len();
    exec::run(&zone_a, plan).expect("exec::run moves the card");
    a.pass(&mut wb());

    let events = world.server.events();
    let new = &events[before..];
    assert_eq!(new.len(), 1, "one change: {new:?}");
    assert_eq!(new[0].1.len(), 1, "one op: {:?}", new[0].1);
    assert_eq!(new[0].1[0].operation, Operation::Replace);

    b.follow();
    let zone_b = b.path("60-sessions");
    let row_b = scan::scan_zone(&zone_b)
        .into_iter()
        .find(|row| row.path == SESSION)
        .expect("scan_zone lists the session on device b");
    let detail_b = board::detail(&zone_b, row_b);
    let after_card = detail_b
        .tasks
        .iter()
        .find(|task| task.rel_path == "collect.md")
        .expect("moved card on device b");
    assert_eq!(after_card.status.as_deref(), Some("done"));
    assert!(
        after_card.order < 2.0,
        "placed ahead of review.md: {}",
        after_card.order
    );
}

#[test]
fn s1194_ac3_session_archive_move_dir_reaches_other_replica_as_one_move_change() {
    const SESSION: &str = "active/2026-09-30-release-notes";
    const ARCHIVED: &str = "archive/2026/2026-09-30-release-notes";
    let world = World::new();
    world.file(
        "60-sessions/active/2026-09-30-release-notes/README.md",
        README_BOARD.as_bytes(),
    );
    world.file(
        "60-sessions/active/2026-09-30-release-notes/notes.md",
        b"notes\n",
    );
    world.folder("60-sessions/archive/2026");

    let a = device(&world, "ana.1", true);
    let b = device(&world, "ana.2", true);
    let zone_a = a.path("60-sessions");
    let zone_b = b.path("60-sessions");
    assert!(scan::scan_zone(&zone_a).iter().any(|r| r.path == SESSION));
    assert!(b
        .path("60-sessions/active/2026-09-30-release-notes/README.md")
        .is_file());

    let plan = compile_archive(
        SESSION,
        ArchiveDecision {
            before: Vec::new(),
            empty_workspace: false,
            emptying: Emptying::default(),
            year: 2026,
        },
    );
    let before = world.server.events().len();
    exec::run(&zone_a, plan).expect("exec::run archives the session");
    a.pass(&mut wb());

    let events = world.server.events();
    let new = &events[before..];
    assert_eq!(new.len(), 1, "one change: {new:?}");
    assert!(
        new[0].1.iter().all(|op| op.operation == Operation::Move),
        "expected only Move ops: {:?}",
        new[0].1
    );

    b.follow();
    assert!(!b
        .path("60-sessions/active/2026-09-30-release-notes")
        .exists());
    assert!(b
        .path("60-sessions/archive/2026/2026-09-30-release-notes/README.md")
        .is_file());
    let rows_b = scan::scan_zone(&zone_b);
    let archived_row = rows_b
        .iter()
        .find(|row| row.path == ARCHIVED)
        .expect("archived session listed on device b");
    assert_eq!(archived_row.status, "archived");
    assert_eq!(archived_row.archived_year, Some(2026));
}

#[test]
fn s1194_ac7_promoted_artifact_reaches_vault_and_other_replica() {
    const SESSION: &str = "active/2026-10-06-harvest";
    const DRAFT: &str = "# Promoted report\n\nFindings.\n";
    const TARGET: &str = "10-notes/promoted/report.md";

    let world = World::new();
    world.file(
        "60-sessions/active/2026-10-06-harvest/README.md",
        README_PROMOTE.as_bytes(),
    );
    world.file(
        "60-sessions/active/2026-10-06-harvest/workspace/draft.md",
        DRAFT.as_bytes(),
    );

    let a = device(&world, "ana.1", true);
    let b = device(&world, "ana.2", true);
    let vault_a = crate::notes_files::register_drive(&a.held).expect("vault a");
    let zone_a = a.path("60-sessions");

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0))
        + 60_000;
    promote_in(
        &zone_a,
        SESSION,
        "workspace/draft.md",
        "artifacts/report.md",
        "weekly",
        5_000,
        now_ms,
    )
    .expect("promote_in");

    let writer = DriveVaultWriter(vault_a);
    let out = OutOf {
        profile: drive_folder(&a.held, Arc::new(|| Err("history unused".to_owned()))),
        vault: &writer,
        pin: Ok(None),
    };
    let read_as = sha256_hex(DRAFT);
    promote_out(
        &zone_a,
        SESSION,
        &Request {
            source: "artifacts/report.md",
            target: TARGET,
            note: "vault",
            expected: Some(&read_as),
        },
        None,
        &out,
    )
    .expect("promote_out");
    assert_eq!(
        fs::read_to_string(a.path(TARGET)).expect("vault copy on a"),
        DRAFT
    );

    a.pass(&mut wb());
    b.follow();

    assert_eq!(
        fs::read_to_string(b.path(TARGET)).expect("vault copy on b"),
        DRAFT
    );
    assert_eq!(
        fs::read_to_string(b.path("60-sessions/active/2026-10-06-harvest/artifacts/report.md"))
            .expect("artifact on b"),
        DRAFT
    );
    assert!(
        fs::read_to_string(b.path("60-sessions/active/2026-10-06-harvest/README.md"))
            .expect("readme on b")
            .contains(TARGET)
    );
}

/// Snapshot of every path in a directory tree: directories carry `None`,
/// files carry `Some(sha256_hex)`.
fn hash_tree(root: &std::path::Path) -> std::collections::BTreeMap<String, Option<String>> {
    fn walk(
        base: &std::path::Path,
        dir: &std::path::Path,
        out: &mut std::collections::BTreeMap<String, Option<String>>,
    ) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .expect("under base")
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).expect("metadata");
            if meta.is_dir() {
                out.insert(rel, None);
                walk(base, &path, out);
            } else {
                use sha2::Digest as _;
                let bytes = fs::read(&path).expect("read file");
                let digest = format!("{:x}", sha2::Sha256::digest(&bytes));
                out.insert(rel, Some(digest));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn s25_drive_tree_is_byte_for_byte_identical_across_keeper_start_without_unfinished_plan() {
    let world = World::new();
    world.file(
        "60-sessions/active/2026-09-30-alpha/README.md",
        README_BOARD.as_bytes(),
    );
    world.file(
        "60-sessions/active/2026-09-30-alpha/AGENTS.md",
        b"# Agents contract\n",
    );
    world.file(
        "60-sessions/active/2026-09-30-alpha/2026-09-30-0900-opened.md",
        b"---\ntags: [log]\n---\n# Opened\n",
    );
    world.file(
        "60-sessions/active/2026-09-30-alpha/workspace/scratch.md",
        b"scratch bytes\n",
    );
    world.file(
        "60-sessions/active/2026-09-30-alpha/artifacts/report.md",
        b"promoted bytes\n",
    );
    world.file(
        "60-sessions/active/2026-09-30-alpha/conversations/2026-12-22-1405-chat-abcd1234.md",
        b"---\ntype: Chat Log\n---\nHello\n",
    );
    world.file(
        "60-sessions/archive/2025/2025-03-01-beta/README.md",
        b"# Archived session\n",
    );
    world.file("60-sessions/_template/README.md", b"# <session title>\n");
    world.file(
        "60-sessions/_spaces/about.md",
        b"---\nkeeper:\n  space: tag:about\n---\n# About\n",
    );
    world.file("10-notes/alpha.md", b"# Note\n");

    let dev = device(&world, "ana.1", true);
    let before = hash_tree(&dev.held.folder);

    // Keeper's start path over this drive's sessions zone.
    let root = crate::sessions_root::register_drive(&dev.held).expect("sessions drive registered");
    crate::sessions_root::resume_zone(&root.zone_path());
    let rows = scan::scan_zone(&root.zone_path());
    assert_eq!(rows.len(), 2, "active and archived sessions still readable");

    let after = hash_tree(&dev.held.folder);
    assert_eq!(
        before, after,
        "starting keeper with no unfinished plan must leave every file in the drive byte-for-byte identical"
    );
}

#[test]
fn s25_unfinished_plan_finishes_on_start_and_other_files_stay_byte_for_byte_identical() {
    use keeper_core::sessions::plan::compile_create;

    let world = World::new();
    world.file(
        "60-sessions/active/2026-09-30-alpha/README.md",
        README_BOARD.as_bytes(),
    );
    world.file(
        "60-sessions/active/2026-09-30-alpha/conversations/2026-12-22-1405-chat-abcd1234.md",
        b"---\ntype: Chat Log\n---\nHello\n",
    );
    world.file(
        "60-sessions/archive/2025/2025-03-01-beta/README.md",
        b"# Archived session\n",
    );
    world.file("10-notes/alpha.md", b"# Note\n");

    let dev = device(&world, "ana.1", true);
    let zone = dev.path("60-sessions");

    // Seed an interrupted create plan at step 1 (directory made, README not yet written).
    let plan = compile_create(
        "2026-10-01-resumed",
        "_template",
        &[],
        "---\nid: 01J5BBBBBBBBBBBBBBBBBBBBBB\n---\n# Resumed\n",
    );
    fs::create_dir_all(zone.join("active/2026-10-01-resumed")).expect("partial dir");
    fs::create_dir_all(zone.join(".keeper")).expect(".keeper");
    fs::write(
        zone.join(".keeper/sessions-journal.json"),
        serde_json::to_string(&serde_json::json!({ "plan": plan, "done": 1 })).expect("json"),
    )
    .expect("seed journal");

    let person_files = |tree: &std::collections::BTreeMap<String, Option<String>>| {
        tree.iter()
            .filter(|(rel, hash)| {
                hash.is_some()
                    && !rel.starts_with("60-sessions/.keeper/")
                    && !rel.starts_with("60-sessions/active/2026-10-01-resumed/")
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };

    let before_person = person_files(&hash_tree(&dev.held.folder));

    let root = crate::sessions_root::register_drive(&dev.held).expect("sessions drive registered");
    crate::sessions_root::resume_zone(&root.zone_path());

    // The unfinished plan finished cleanly and cleared its journal.
    assert!(
        zone.join("active/2026-10-01-resumed/README.md").is_file(),
        "unfinished plan must complete on start"
    );
    assert!(
        !zone.join(".keeper/sessions-journal.json").exists(),
        "journal must be cleared once finished"
    );

    let after_person = person_files(&hash_tree(&dev.held.folder));
    assert_eq!(
        before_person, after_person,
        "finishing an unfinished plan must leave every other file of the person byte-for-byte identical"
    );
}
