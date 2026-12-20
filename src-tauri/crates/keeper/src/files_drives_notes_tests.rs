//! Notes vault operations over a real `keeper-files` drive folder (119.4 AC1):
//! indexing, full-text search, content scan, template creation, and trash
//! propagation across replicas.

use std::fs;

use keeper_core::notes::frontmatter::Frontmatter;
use keeper_core::notes::index::IndexBuilder;
use keeper_core::notes::search_index::{NoteDoc, SearchIndex, SEARCH_DB_FILE};
use keeper_core::notes::seed::Seed;
use keeper_core::notes::vm::NoteCreateReq;

#[cfg(target_os = "linux")]
use crate::files_drives::tests::Device;
use crate::files_drives::tests::{device, wb, World};

#[test]
fn s1194_ac1_a_drive_vault_opens_indexes_and_searches_by_body_word() {
    let world = World::new();
    world.file(
        "10-notes/field-notes.md",
        b"---\nid: 01K000000000000000000000N1\ntitle: Field Notes\ntags: [field]\n---\n\nObserved an albatross circling the ridge.\n",
    );
    world.file(
        "10-notes/other.md",
        b"---\nid: 01K000000000000000000000N2\ntitle: Other\n---\n\nNothing unusual here.\n",
    );
    let dev = device(&world, "ana.1", true);
    let vault = crate::notes_files::register_drive(&dev.held).expect("register drive vault");
    assert_eq!(vault.id, dev.held.id());
    assert!(vault.root.ends_with("10-notes"));

    let spaces_prefix = vault.spaces_prefix();
    let mut entries = Vec::new();
    let mut fts = SearchIndex::open(&vault.keeper_dir().join(SEARCH_DB_FILE), &vault.id)
        .expect("open search index");
    for rel in ["field-notes.md", "other.md"] {
        let text = crate::notes_vault::read_note_contained(&vault, rel).expect("read drive note");
        let entry = crate::notes_vault::index_written(rel, &text, &spaces_prefix);
        let (_, offset) = Frontmatter::parse(&text);
        let stat = format!(
            "{}:{}:{}:{}",
            entry.size, entry.mtime_ns, entry.ino, entry.path
        );
        fts.replace_note(&NoteDoc {
            id: &entry.id,
            path: &entry.path,
            title: &entry.title,
            tags: &entry.tags,
            fields: &entry.fields,
            body: &text[offset..],
            stat: Some(&stat),
        })
        .expect("index note into FTS");
        entries.push(entry);
    }
    drop(fts);

    let reader = SearchIndex::open_read_only(&vault.keeper_dir().join(SEARCH_DB_FILE))
        .expect("open read-only search index");
    let fts_hits = reader.query("albatross", 10).expect("FTS query");
    assert_eq!(fts_hits.len(), 1, "expected one FTS hit: {fts_hits:?}");
    assert_eq!(fts_hits[0].note_id, "01K000000000000000000000N1");
    assert!(reader
        .query("unmatchedtoken", 10)
        .expect("empty FTS query")
        .is_empty());

    let snapshot = IndexBuilder::from_entries(entries).snapshot();
    let mut scan_hits = Vec::new();
    crate::notes_ipc::scan_vault(&vault, &snapshot, "albatross", 10, |hit| {
        scan_hits.push(hit);
        true
    });
    assert_eq!(scan_hits.len(), 1, "expected one scan hit: {scan_hits:?}");
    assert_eq!(scan_hits[0].path, "field-notes.md");
    assert!(scan_hits[0].snippet.contains("albatross"));
}

#[test]
fn s1194_ac1_a_drive_vault_creates_from_a_template_and_trashes_across_replicas() {
    let world = World::new();
    world.file(
        "10-notes/templates/brief.md",
        b"---\ntags: [template, brief]\n---\n\n# {{title}}\nAgenda for {{title}}:\n{{cursor}}- item\n",
    );
    world.file("10-notes/retire.md", b"# Retire\nsoon gone\n");
    let a = device(&world, "ana.1", true);
    let b = device(&world, "ana.2", true);
    let va = crate::notes_files::register_drive(&a.held).expect("vault a");
    let vb = crate::notes_files::register_drive(&b.held).expect("vault b");

    let mut notices = Vec::new();
    let created = crate::notes_ipc::create_note(
        &va,
        &NoteCreateReq {
            title: Some("Launch Review".to_owned()),
            body: None,
            template: Some("brief.md".to_owned()),
            dest: None,
            tags: Vec::new(),
            space: None,
            space_vault_id: None,
        },
        &Seed::default(),
        None,
        &mut notices,
    )
    .expect("create note from template");
    assert!(notices.is_empty(), "unexpected notices: {notices:?}");
    assert_eq!(created.vault_id, va.id);

    let created_on_a =
        crate::notes_vault::read_note(&va, &created.path).expect("read created note");
    assert!(
        created_on_a.contains("# Launch Review\nAgenda for Launch Review:\n- item\n"),
        "expanded template body missing: {created_on_a:?}"
    );
    assert!(
        !created_on_a.contains("{{title}}") && !created_on_a.contains("{{cursor}}"),
        "unexpanded template placeholder remained: {created_on_a:?}"
    );

    a.pass(&mut wb());
    b.follow();
    let created_on_b =
        fs::read_to_string(vb.root.join(&created.path)).expect("created note arrived on b");
    assert_eq!(created_on_b, created_on_a);

    let grave = crate::notes_vault::trash_note(&va, "retire.md").expect("trash note on a");
    assert!(
        !va.root.join("retire.md").exists(),
        "trashed note left vault a"
    );
    assert!(grave.is_file(), "trashed bytes kept in local trash");
    assert!(grave.starts_with(va.keeper_dir().join("trash")));

    a.pass(&mut wb());
    assert!(
        !world.server.entries().iter().any(
            |e| e.name == "retire.md" && e.lifecycle == keeper_files_api::rows::Lifecycle::Live
        ),
        "the trash reached the server as a delete"
    );
    b.follow();
    // Removed wherever this host's open probe can tell nothing holds it. A
    // Linux whose `/proc` walk meets a process it may not inspect keeps it
    // and says so instead (AD-125); the walk B's follower made says which.
    #[cfg(target_os = "linux")]
    let kept = kept_unknown(&b, "10-notes/retire.md");
    #[cfg(not(target_os = "linux"))]
    let kept = false;
    assert!(
        kept || !vb.root.join("retire.md").exists(),
        "trashed note left vault b after sync"
    );
    a.follow();
    assert!(
        !va.root.join("retire.md").exists(),
        "the trash is not undone by following the server"
    );
    assert!(
        !vb.keeper_dir().join("trash").exists(),
        "local .keeper/trash must not replicate to b"
    );
}

/// Whether `dev`'s follower kept the drive-relative `rel` because the walk it
/// made could not tell whether the file is open: the walk then names the
/// process it could not inspect, never itself, and the next pass names the
/// file with [`OPEN_UNKNOWN_SENTENCE`](keeper_files::writeback::OPEN_UNKNOWN_SENTENCE).
/// `false` when every walk for it answered `Closed`.
#[cfg(target_os = "linux")]
fn kept_unknown(dev: &Device, rel: &str) -> bool {
    use keeper_files::writeback::{WriteBackProblem, OPEN_UNKNOWN_SENTENCE};
    use keeper_folder::platform::{BlindSpot, OpenFileState};

    let report = dev
        .walks
        .lock()
        .expect("walks")
        .iter()
        .filter(|(path, _)| path.ends_with(rel))
        .map(|(_, report)| report.clone())
        .find(|report| report.state != OpenFileState::Closed);
    let Some(report) = report else {
        return false;
    };
    assert_eq!(
        report.state,
        OpenFileState::Unknown,
        "nothing holds the trashed note: {report:?}"
    );
    assert!(
        !report.blind_spots.is_empty() && !report.blind_spots.contains(&BlindSpot::Walk),
        "this host's procfs reads, so an Unknown walk names a process: {report:?}"
    );
    for spot in &report.blind_spots {
        eprintln!("blind spot on this host: {spot:?} comm={:?}", spot.comm());
    }
    assert!(dev.path(rel).is_file(), "an Unknown walk keeps the file");
    let pass = dev.files.write_back(&mut wb()).expect("pass");
    let named = pass
        .drives
        .iter()
        .flat_map(|drive| &drive.problems)
        .find(|line| line.path == rel)
        .map(|line| (line.problem, line.sentence.as_str()));
    assert_eq!(
        named,
        Some((WriteBackProblem::OpenUnknown, OPEN_UNKNOWN_SENTENCE)),
        "the kept file is named while it stays"
    );
    true
}
