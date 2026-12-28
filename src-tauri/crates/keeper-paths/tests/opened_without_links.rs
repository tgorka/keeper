//! `SQLITE_OPEN_NOFOLLOW` refuses a link anywhere in the path, and a phone's data lies behind one.
//! Whoever opens a database with it follows the links above the file first
//! (`keeper_paths::sqlite::behind_its_links`, or `canonicalize` on the folder).
//!
//! The tablet's build of 2026-12-28 could not open its own replica: one place had forgotten it, and
//! no test on a computer lies behind a link. So every place is counted here.

use std::path::{Path, PathBuf};

/// Each file that opens so, how often, and how its folder is resolved.
const KNOWN: [(&str, usize); 7] = [
    // `canonicalize(data_dir)`.
    (
        "src-tauri/crates/keeper-core/src/org_account/settings_sync.rs",
        1,
    ),
    // `canonicalize` on `wire/` and on the data folder.
    ("src-tauri/crates/keeper-daemon/src/state.rs", 3),
    // `root.canonicalize()`, by `stage` for `writable`.
    ("src-tauri/crates/keeper-kce/src/sync/state.rs", 3),
    // `behind_its_links`.
    ("src-tauri/crates/keeper-settings/src/identity.rs", 1),
    // Computers alone; the folder is resolved before.
    ("src-tauri/crates/keeper-migrate/src/db_copy.rs", 1),
    ("src-tauri/crates/keeper-migrate/src/verify.rs", 4),
    // The path comes from keeper-replica's `ReaderPool`: `behind_its_links`.
    ("tools/syncular-client/src/client.rs", 1),
];

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).expect("a folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ending| ending == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn every_database_opened_without_links_has_its_folder_resolved_first() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("the repository");
    let mut files = Vec::new();
    for one in std::fs::read_dir(repo.join("src-tauri/crates"))
        .expect("crates")
        .flatten()
    {
        if one.path().join("src").is_dir() {
            sources(&one.path().join("src"), &mut files);
        }
    }
    sources(&repo.join("tools/syncular-client/src"), &mut files);

    let mut found: Vec<(String, usize)> = files
        .iter()
        .filter_map(|file| {
            let text = std::fs::read_to_string(file).ok()?;
            let times = text.matches("OpenFlags::SQLITE_OPEN_NOFOLLOW").count();
            let name = file.strip_prefix(repo).ok()?.to_str()?.to_owned();
            (times > 0).then_some((name, times))
        })
        .collect();
    found.sort();
    let mut known: Vec<(String, usize)> =
        KNOWN.map(|(file, times)| (file.to_owned(), times)).into();
    known.sort();
    assert_eq!(
        found, known,
        "a database is opened with SQLITE_OPEN_NOFOLLOW in a new place: follow the links above it first \
         (keeper_paths::sqlite::behind_its_links), show it with a folder behind a link, and add it here"
    );
}
