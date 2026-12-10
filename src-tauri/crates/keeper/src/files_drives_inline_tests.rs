//! Inline file-query walk parity between a `keeper-files` drive and a plain
//! git-profile folder (119.4 AC10).

use std::fs;

use keeper_core::chat::inline;
use tempfile::TempDir;

use super::inline_names_in;
use super::tests::{device, World};

#[test]
fn s1194_ac10_keeper_files_inline_walk_matches_git_profile_without_fetching() {
    let fixtures = [
        ("docs/plan-q3.pdf", b"%PDF q3".as_slice()),
        ("docs/notes/plan-b.md", b"# Plan B".as_slice()),
        (".hidden/plan-x.pdf", b"%PDF hidden".as_slice()),
    ];

    let plain = TempDir::new().expect("plain drive");
    let world = World::new();
    for (rel, bytes) in fixtures {
        let full = plain.path().join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&full, bytes).expect("write plain file");
        world.file(rel, bytes);
    }

    let dev = device(&world, "ana.1", false);
    let limits = keeper_sync::bots_fs::Limits {
        max_read_bytes: 0,
        max_entries: 0,
        max_matches: 0,
        max_paths: inline::INLINE_WALK_KEEP,
        max_walk_entries: inline::INLINE_WALK_ENTRIES,
        max_write_bytes: 0,
        max_match_line_bytes: 0,
    };

    let before_gets = world.gets();
    let (mut files_paths, files_capped) = inline_names_in(&dev.files, &dev.held, &|name| {
        inline::walk_finds("plan", name)
    })
    .expect("keeper-files inline names");
    let git_found = keeper_sync::bots_fs::find_names(
        plain.path(),
        "",
        &limits,
        &inline::walk_enters,
        &|name| inline::walk_finds("plan", name),
    )
    .expect("git profile inline names");
    let mut git_paths = git_found.paths;
    files_paths.sort();
    git_paths.sort();

    assert_eq!(
        files_paths, git_paths,
        "keeper-files inline walk must match git profile walk"
    );
    assert_eq!(
        files_paths,
        vec![
            "docs/notes/plan-b.md".to_owned(),
            "docs/plan-q3.pdf".to_owned(),
        ],
        "only non-hidden matching files are returned as drive-relative paths"
    );
    assert_eq!(
        files_capped, git_found.walk_capped,
        "keeper-files walk_capped must match git profile walk_capped"
    );
    assert!(!files_capped, "small tree is not walk-capped");
    assert_eq!(
        world.gets(),
        before_gets,
        "inline walk over keeper-files must not fetch from the object store"
    );
    for (rel, _) in fixtures {
        assert!(
            !dev.path(rel).exists(),
            "unpinned file {rel} must not be materialized on disk"
        );
    }
}
