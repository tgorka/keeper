//! The build-identity policy `build.rs` applies (story 117.3, the
//! installed client's revision): a stale stamp or export never outranks the
//! checkout's own `git`, and a Git-free tree keeps its stated identity.

#[allow(clippy::module_inception)]
#[path = "../../build_identity.rs"]
mod build_identity;

use build_identity::{choose, Identity};

const HEAD: &str = "2f32ef9a5437";
const OLDER: &str = "5fa6fd50aaaa";

fn identity(sha: &str, source: &'static str) -> (String, &'static str) {
    (sha.to_owned(), source)
}

fn picked(i: &Identity) -> (String, &'static str) {
    (i.sha.clone(), i.source)
}

#[test]
fn a_stale_stamp_loses_to_the_checkouts_git() {
    let chosen = choose(Some(&format!("{OLDER}\n")), None, Some(HEAD));
    assert_eq!(picked(&chosen), identity(HEAD, "git"));
    assert_eq!(chosen.warnings.len(), 1, "{:?}", chosen.warnings);
}

#[test]
fn a_stale_export_loses_to_the_checkouts_git() {
    let chosen = choose(None, Some(OLDER), Some(HEAD));
    assert_eq!(picked(&chosen), identity(HEAD, "git"));
}

#[test]
fn a_stamp_of_the_same_tree_stays_a_stamp() {
    let dirty = format!("{HEAD}-dirty");
    let chosen = choose(Some(&dirty), Some(OLDER), Some(&dirty));
    assert_eq!(picked(&chosen), identity(&dirty, "file"));
    assert!(chosen.warnings.is_empty(), "{:?}", chosen.warnings);
}

#[test]
fn a_git_free_tree_keeps_its_stated_identity() {
    let chosen = choose(Some(OLDER), Some(HEAD), None);
    assert_eq!(picked(&chosen), identity(OLDER, "file"));
    let chosen = choose(None, Some(HEAD), None);
    assert_eq!(picked(&chosen), identity(HEAD, "env"));
    let chosen = choose(Some("  "), None, None);
    assert_eq!(picked(&chosen), identity("unknown", "none"));
}

#[test]
fn a_stated_value_that_is_no_sha_is_ignored_aloud() {
    let chosen = choose(Some("release"), Some(OLDER), None);
    assert_eq!(picked(&chosen), identity(OLDER, "env"));
    assert_eq!(chosen.warnings.len(), 1, "{:?}", chosen.warnings);
    let chosen = choose(Some("NOT-A-SHA"), None, Some(HEAD));
    assert_eq!(picked(&chosen), identity(HEAD, "git"));
}
