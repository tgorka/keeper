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
