//! Inline file-query walk over a `keeper-files` drive (119.4 AC10). Until
//! 121.4 this compared against a git-synced folder's walk; that walk left with
//! `keeper-sync`, so the expected names are written out.

use keeper_core::chat::inline;

use super::inline_names_in;
use super::tests::{device, World};

#[test]
fn s1194_ac10_keeper_files_inline_walk_finds_visible_matches_without_fetching() {
    let fixtures = [
        ("docs/plan-q3.pdf", b"%PDF q3".as_slice()),
        ("docs/notes/plan-b.md", b"# Plan B".as_slice()),
        (".hidden/plan-x.pdf", b"%PDF hidden".as_slice()),
    ];

    let world = World::new();
    for (rel, bytes) in fixtures {
        world.file(rel, bytes);
    }

    let dev = device(&world, "ana.1", false);
    let before_gets = world.gets();
    let (mut files_paths, files_capped) = inline_names_in(&dev.files, &dev.held, &|name| {
        inline::walk_finds("plan", name)
    })
    .expect("keeper-files inline names");
    files_paths.sort();

    assert_eq!(
        files_paths,
        vec![
            "docs/notes/plan-b.md".to_owned(),
            "docs/plan-q3.pdf".to_owned(),
        ],
        "only non-hidden matching files are returned as drive-relative paths"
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
