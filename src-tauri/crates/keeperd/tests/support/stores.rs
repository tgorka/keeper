//! Walk the real data tree, including directories that happen to be empty.
//! Only a store declared as a tree owns arbitrary descendants.
use std::io;
use std::path::Path;

use keeper_daemon::manifest::STORES;

fn component(pattern: &str, actual: &str) -> bool {
    match pattern.split_once('*') {
        Some((before, after)) => actual
            .strip_prefix(before)
            .and_then(|part| part.strip_suffix(after))
            .is_some_and(|part| !part.is_empty()),
        None => actual == pattern,
    }
}

fn covers(pattern: &str, relative: &str, directory: bool) -> bool {
    let tree = pattern.ends_with('/');
    let mut parts = pattern.trim_end_matches('/').split('/');
    for name in relative.split('/') {
        let Some(part) = parts.next() else {
            return tree;
        };
        if !component(part, name) {
            return false;
        }
    }
    directory == (tree || parts.next().is_some())
}

pub fn named(relative: &str, directory: bool) -> bool {
    STORES.iter().any(|store| {
        if covers(store.path, relative, directory) {
            return true;
        }
        // SQLite sidecars are files beside the named database. Do not
        // ignore arbitrary files just because they end in -wal or -shm.
        !directory
            && ["-wal", "-shm", "-journal"].iter().any(|suffix| {
                relative.strip_suffix(suffix).is_some_and(|base| {
                    covers(store.path, base, false)
                        && [".sqlite", ".db", ".search", ".graph-queue", ".prev-context"]
                            .iter()
                            .any(|ext| base.ends_with(ext))
                })
            })
    })
}

fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn walk_with(
    root: &Path,
    dir: &Path,
    missing: &mut Vec<String>,
    on_dir: &mut impl FnMut(&Path),
) -> io::Result<()> {
    on_dir(dir);
    let Some(entries) = present(std::fs::read_dir(dir))? else {
        return Ok(());
    };
    for entry in entries {
        let Some(entry) = present(entry)? else {
            continue;
        };
        let Some(kind) = present(entry.file_type())? else {
            continue;
        };
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .expect("app data path");
        if !named(relative, kind.is_dir()) {
            missing.push(relative.to_owned());
        } else if kind.is_dir()
            && !STORES.iter().any(|store| {
                store.path.ends_with('/')
                    && covers(store.path, relative, true)
                    && store.path.matches('/').count() == relative.split('/').count()
            })
        {
            walk_with(root, &path, missing, on_dir)?;
        }
    }
    Ok(())
}

fn walk(root: &Path, dir: &Path, missing: &mut Vec<String>) -> io::Result<()> {
    walk_with(root, dir, missing, &mut |_| {})
}

pub fn check(data: &Path) {
    assert!(data.is_dir());
    let mut missing = Vec::new();
    walk(data, data, &mut missing).unwrap();
    assert!(missing.is_empty(),
        "Add {missing:?} to keeper-daemon/src/manifest.rs. Choose Unsent unless the server is known to hold it.");
}

#[test]
fn store_manifest_walk_skips_managed_trees_and_vanished_directories() {
    let root = tempfile::tempdir().unwrap();
    let tree = root.path().join("accounts/one/sdk");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("inside-managed"), []).unwrap();
    // APFS on macOS requires valid UTF-8 filenames and rejects raw bytes with EILSEQ;
    // elsewhere also prove non-Unicode names inside a managed tree are never inspected.
    #[cfg(not(target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt as _;
        std::fs::write(tree.join(std::ffi::OsStr::from_bytes(&[0xff])), []).unwrap();
    }
    let mut visited = Vec::new();
    let mut missing = Vec::new();
    walk_with(root.path(), root.path(), &mut missing, &mut |dir| {
        visited.push(dir.to_path_buf());
    })
    .unwrap();
    assert!(missing.is_empty(), "{missing:?}");
    assert!(visited.contains(&root.path().join("accounts/one")));
    assert!(
        !visited.contains(&tree),
        "managed tree {} must not be walked: {visited:?}",
        tree.display()
    );
    check(root.path());
    walk(root.path(), &root.path().join("gone"), &mut Vec::new()).unwrap();
    assert!(present::<()>(Err(io::ErrorKind::PermissionDenied.into())).is_err());
}
