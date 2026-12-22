use std::fs;

use tempfile::TempDir;

use super::*;
use crate::files_drives::tests::{device, World};

#[test]
fn t2b_sync_browse_on_a_files_drive_lists_materialized_entries() {
    let world = World::new();
    world.file("10-notes/alpha.md", b"# Alpha\n");
    world.file("10-notes/beta.md", b"# Beta\n");
    world.file("docs/unpinned.pdf", b"%PDF-1.4\n");
    let dev = device(&world, "ana.1", true);
    assert!(dev.held.id().starts_with("files-"));
    assert!(dev.path("10-notes/alpha.md").is_file());
    assert!(!dev.path("docs/unpinned.pdf").exists());

    let vault = crate::notes_files::register_drive(&dev.held);
    let notes = browse_in(
        &dev.held,
        vault.as_ref(),
        "10-notes".to_owned(),
        Ok(&dev.files),
    )
    .expect("browse notes");
    assert_eq!(notes.profile_id, dev.held.id());
    assert_eq!(notes.state, FilesListingState::Listed);
    let mut names: Vec<&str> = notes
        .entries
        .as_deref()
        .expect("entries")
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["alpha.md", "beta.md"]);

    let root =
        browse_in(&dev.held, vault.as_ref(), String::new(), Ok(&dev.files)).expect("browse root");
    assert_eq!(root.state, FilesListingState::Listed);
    let root_names: Vec<&str> = root
        .entries
        .as_deref()
        .expect("root entries")
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert!(root_names.contains(&"10-notes"));
    assert!(!root_names.contains(&"docs"));
}

/// The git leg's per-entry facts (LFS oid, release clock, virtual counts) have
/// no producer on a files drive, so they are not on the wire at all (R3).
#[test]
fn t2b_a_listed_entry_carries_no_git_sync_fields() {
    let world = World::new();
    world.file("10-notes/alpha.md", b"# Alpha\n");
    let dev = device(&world, "ana.1", true);
    let vault = crate::notes_files::register_drive(&dev.held);
    for subpath in ["", "10-notes"] {
        let listing = browse_in(
            &dev.held,
            vault.as_ref(),
            subpath.to_owned(),
            Ok(&dev.files),
        )
        .expect("browse");
        for entry in listing.entries.as_deref().expect("entries") {
            let json = serde_json::to_value(entry).expect("json");
            for gone in ["lfsOid", "release", "virtualChildren", "virtualBytes"] {
                assert!(json.get(gone).is_none(), "{gone} on {}", entry.name);
            }
        }
    }
}

#[test]
fn t2b_sync_open_entry_on_a_files_drive_fetches_unpinned_and_refuses_escape() {
    let world = World::new();
    world.file("docs/open-me.txt", b"open bytes\n");
    let dev = device(&world, "ana.1", false);
    assert!(dev.held.id().starts_with("files-"));
    assert!(!dev.path("docs/open-me.txt").exists());

    let resolved = resolve_in(|| Ok(&dev.files), &dev.held, "docs/open-me.txt").expect("resolve");
    assert_eq!(fs::read(&resolved).expect("bytes"), b"open bytes\n");
    assert!(resolve_in(|| Ok(&dev.files), &dev.held, "../escape").is_err());
}

#[test]
fn t2b_sync_export_pdf_on_a_files_drive_fetches_unpinned_and_refuses_escape() {
    let world = World::new();
    world.file("10-notes/report.md", b"# Report\n");
    let dev = device(&world, "ana.1", false);
    assert!(dev.held.id().starts_with("files-"));
    assert!(!dev.path("10-notes/report.md").exists());

    let resolved = resolve_in(|| Ok(&dev.files), &dev.held, "10-notes/report.md").expect("resolve");
    assert_eq!(fs::read(&resolved).expect("bytes"), b"# Report\n");
    assert!(resolve_in(|| Ok(&dev.files), &dev.held, "../escape.md").is_err());
}

#[test]
fn t2b_sync_read_text_on_a_files_drive_returns_seed_text() {
    let world = World::new();
    world.file("10-notes/hello.md", b"hello files drive\n");
    let dev = device(&world, "ana.1", false);
    assert!(dev.held.id().starts_with("files-"));
    assert!(!dev.path("10-notes/hello.md").exists());

    let vm = read_text_in(|| Ok(&dev.files), &dev.held, "10-notes/hello.md").expect("read text");
    assert_eq!(vm.text.as_deref(), Some("hello files drive\n"));
    assert!(!vm.oversize);
}

#[test]
fn t2b_sync_read_document_on_a_files_drive_opens_markdown_entry() {
    let world = World::new();
    let seed = b"# Document\nbody\n";
    world.file("10-notes/doc.md", seed);
    let dev = device(&world, "ana.1", false);
    assert!(dev.held.id().starts_with("files-"));
    assert!(!dev.path("10-notes/doc.md").exists());

    let vm =
        read_document_in(|| Ok(&dev.files), &dev.held, "10-notes/doc.md").expect("read document");
    assert_eq!(vm.size_bytes, seed.len() as u64);
    assert!(vm.format.is_none());
}

#[test]
fn t2b_sync_export_entry_on_a_files_drive_fetches_unpinned_and_copies_bytes() {
    let world = World::new();
    world.file("docs/handout.txt", b"export payload\n");
    let dev = device(&world, "ana.1", false);
    assert!(dev.held.id().starts_with("files-"));
    assert!(!dev.path("docs/handout.txt").exists());

    let dest = TempDir::new().expect("dest");
    let exported =
        export_entry_in(&dev.files, &dev.held, "docs/handout.txt", dest.path()).expect("export");
    assert_eq!(
        exported.path.file_name().and_then(|name| name.to_str()),
        Some("handout.txt")
    );
    assert_eq!(
        fs::read(&exported.path).expect("copied"),
        b"export payload\n"
    );
}

#[test]
fn t2b_sync_write_entry_on_a_files_drive_writes_vault_and_unmanaged_and_refuses_escape() {
    let world = World::new();
    world.file("10-notes/n.md", b"before\n");
    world.file("docs/plain.txt", b"old\n");
    let dev = device(&world, "ana.1", true);
    assert!(dev.held.id().starts_with("files-"));
    let vault = crate::notes_files::register_drive(&dev.held).expect("vault");

    let vault_route = write_entry_in(&dev.held, Some(vault.clone()), "10-notes/n.md", "after\n")
        .expect("vault write");
    assert!(matches!(vault_route, WriteRoute::Vault { .. }));
    assert_eq!(
        fs::read_to_string(dev.path("10-notes/n.md")).expect("vault disk"),
        "after\n"
    );

    resolve_in(|| Ok(&dev.files), &dev.held, "docs/plain.txt").expect("materialize unmanaged");
    let unmanaged_route = write_entry_in(&dev.held, Some(vault.clone()), "docs/plain.txt", "new\n")
        .expect("unmanaged write");
    assert!(matches!(unmanaged_route, WriteRoute::Unmanaged(_)));
    assert_eq!(
        fs::read_to_string(dev.path("docs/plain.txt")).expect("unmanaged disk"),
        "new\n"
    );

    assert!(write_entry_in(&dev.held, Some(vault), "../x", "nope").is_err());
}

#[test]
fn t2b_sync_read_frontmatter_on_a_files_drive_returns_frontmatter_block() {
    let world = World::new();
    world.file("10-notes/meta.md", b"---\ntitle: Hello\n---\nBody\n");
    let dev = device(&world, "ana.1", false);
    assert!(dev.held.id().starts_with("files-"));
    assert!(!dev.path("10-notes/meta.md").exists());
    let vault = crate::notes_files::register_drive(&dev.held).expect("vault");

    let block = read_frontmatter_in(
        || Ok(&dev.files),
        &dev.held,
        Some(vault),
        "10-notes/meta.md",
    )
    .expect("read frontmatter");
    assert_eq!(block, "---\ntitle: Hello\n---\n");
}

#[test]
fn t2b_sync_write_frontmatter_on_a_files_drive_updates_and_rejects_stale() {
    let world = World::new();
    world.file("10-notes/props.md", b"---\nstatus: draft\n---\nBody\n");
    let dev = device(&world, "ana.1", true);
    assert!(dev.held.id().starts_with("files-"));
    let vault = crate::notes_files::register_drive(&dev.held).expect("vault");

    let (route, has_sessions, landed) = write_frontmatter_in(
        || Ok(&dev.files),
        &dev.held,
        Some(vault.clone()),
        "10-notes/props.md",
        "---\nstatus: draft\n---\n",
        "---\nstatus: done\n---\n",
    )
    .expect("write frontmatter");
    assert!(matches!(route, WriteRoute::Vault { .. }));
    assert!(has_sessions);
    assert_eq!(landed, "---\nstatus: done\n---\n");
    assert_eq!(
        fs::read_to_string(dev.path("10-notes/props.md")).expect("disk"),
        "---\nstatus: done\n---\nBody\n"
    );

    let stale = write_frontmatter_in(
        || Ok(&dev.files),
        &dev.held,
        Some(vault),
        "10-notes/props.md",
        "---\nstatus: draft\n---\n",
        "---\nstatus: other\n---\n",
    );
    assert!(stale.is_err());
}

#[test]
fn t2b_held_drive_returns_missing_error_for_unknown_files_id() {
    let err = held_drive("files-nope").expect_err("unknown id");
    assert!(
        err.message.contains("holds no drive"),
        "unexpected message: {}",
        err.message
    );
}

#[test]
fn a_sessions_scratch_file_is_marked_as_staying_here_not_waiting() {
    let mark = entry_mark(DriveEntryStatus::Scratch, None);
    assert_eq!(mark.status, FilesSyncStatusVm::Excluded);
    assert_eq!(mark.detail.as_deref(), Some(SCRATCH_SENTENCE));
}
