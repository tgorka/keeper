//! Read-only directory listing for a folder root, one directory at a time.
//!
//! Resolves subpaths through [`keeper_paths::resolve`], filters built-in noise
//! through [`crate::exclude::ExcludeSet`], caps large flat directories at
//! [`LISTING_CAP`], and surfaces non-UTF-8 filenames via
//! [`keeper_paths::names::UnspellableName`] without dropping them.

use std::path::{Path, PathBuf};

use keeper_paths::names::UnspellableName;
use keeper_paths::{resolve, BrowseRefusal};

use crate::exclude::{ExcludeSet, ExcludeVerdict};

/// Maximum entries returned from a single directory listing.
///
/// Lazy expansion bounds depth, not breadth: one flat directory with fifty
/// thousand entries is still one IPC call. Truncation is reported via
/// [`BrowseDirectory::truncated`] rather than hidden.
pub const LISTING_CAP: usize = 1000;

/// One entry in a browsed directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseEntry {
    /// The entry's own file name, with no path in it.
    pub name: String,
    /// The entry's path relative to the root, `/`-joined on every platform.
    pub relative_path: String,
    /// The entry's absolute path, joined onto the resolved directory.
    pub absolute_path: PathBuf,
    /// Whether the entry is a directory, following symlinks.
    pub is_dir: bool,
    /// Byte length for a regular file; `None` for directories or unreadable metadata.
    pub size_bytes: Option<u64>,
    /// Last modification time in milliseconds since the Unix epoch.
    ///
    /// `None` when metadata could not be read; negative for pre-1970 timestamps.
    pub mtime_ms: Option<i64>,
    /// Set when the entry's own name is not valid UTF-8.
    ///
    /// When `Some`, [`Self::name`] and [`Self::relative_path`] are lossy display
    /// renderings and [`keeper_paths::plain_segments`] refuses them on follow-up
    /// calls; [`Self::absolute_path`] holds the undecoded OS path.
    pub unspellable: Option<UnspellableName>,
}

/// One directory's worth of entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseDirectory {
    /// Directories first, then files, each group sorted case-insensitively by name.
    pub entries: Vec<BrowseEntry>,
    /// Whether [`LISTING_CAP`] cut the list short.
    pub truncated: bool,
}

/// What a browse call found, when it was not refused outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseListing {
    /// The directory was read. `entries` may legitimately be empty: that is the
    /// one place "nothing here" is the truth.
    Listed(BrowseDirectory),
    /// The directory is not on disk, on media that is attached (or on a fixed
    /// disk, where there is no media question). Moved, renamed or deleted
    /// outside keeper — a different next step from absent media, so a different
    /// answer.
    Missing,
}

/// List one directory at `subpath` beneath `root`, filtering built-in noise.
///
/// # Errors
///
/// Returns [`BrowseRefusal`] if `subpath` escapes `root`, contains an
/// unspellable segment, or the resolved directory cannot be read.
pub fn browse_root(
    root: &Path,
    subpath: &str,
    excludes: &ExcludeSet,
) -> Result<BrowseListing, BrowseRefusal> {
    let resolved = resolve(root, subpath)?;
    list_resolved(resolved, subpath, excludes)
}

fn list_resolved(
    resolved: Option<PathBuf>,
    subpath: &str,
    excludes: &ExcludeSet,
) -> Result<BrowseListing, BrowseRefusal> {
    let Some(dir) = resolved else {
        return Ok(BrowseListing::Missing);
    };
    if !dir.is_dir() {
        return Ok(BrowseListing::Missing);
    }

    let prefix = subpath.trim_end_matches('/');
    let read = std::fs::read_dir(&dir).map_err(|error| BrowseRefusal::Unreadable {
        reason: error.to_string(),
    })?;

    let mut entries: Vec<BrowseEntry> = Vec::new();
    let mut truncated = false;
    for entry in read {
        let Ok(entry) = entry else {
            // One unreadable dirent must not fail the whole listing.
            continue;
        };
        let raw_name = entry.file_name();
        let unspellable = UnspellableName::of(&raw_name);
        let name = raw_name.to_string_lossy().into_owned();
        let relative_path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        // `metadata` follows symlinks; bound once so `is_dir`, `size_bytes`,
        // and `mtime_ms` share a single `stat`.
        let absolute_path = entry.path();
        let meta = std::fs::metadata(&absolute_path).ok();
        let is_dir = meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
        let match_path = Path::new(&relative_path);
        if excludes.verdict(match_path, is_dir) == ExcludeVerdict::BuiltinNoise {
            continue;
        }
        if entries.len() == LISTING_CAP {
            truncated = true;
            break;
        }
        let mtime_ms = meta.as_ref().and_then(mtime_ms);
        let size_bytes = meta
            .as_ref()
            .filter(|meta| meta.is_file())
            .map(std::fs::Metadata::len);
        entries.push(BrowseEntry {
            name,
            relative_path,
            absolute_path,
            is_dir,
            size_bytes,
            mtime_ms,
            unspellable,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        })
    });

    Ok(BrowseListing::Listed(BrowseDirectory {
        entries,
        truncated,
    }))
}

/// One entry's modification time in milliseconds since the Unix epoch.
///
/// `None` when the OS does not provide an `mtime`; negative for pre-1970
/// timestamps, saturating at the `i64` bounds.
pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> Option<i64> {
    let time = meta.modified().ok()?;
    Some(match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_excludes() -> ExcludeSet {
        ExcludeSet::new(&[]).expect("builtin corpus compiles")
    }

    fn names(listing: &BrowseListing) -> Vec<String> {
        match listing {
            BrowseListing::Listed(dir) => dir.entries.iter().map(|e| e.name.clone()).collect(),
            other => panic!("expected a listing, got {other:?}"),
        }
    }

    #[cfg(unix)]
    fn create_unspellable(dir: &Path, bytes: &[u8]) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let path = dir.join(std::ffi::OsString::from_vec(bytes.to_vec()));
        match std::fs::write(&path, "x") {
            Ok(()) => Some(path),
            Err(error) if error.raw_os_error() == Some(92) => None,
            Err(error) => panic!("could not create the fixture: {error}"),
        }
    }

    #[cfg(unix)]
    const UNSPELLABLE_UNAVAILABLE: &str =
        "skipped: this filesystem refuses a non-UTF-8 filename (macOS/APFS EILSEQ)";

    #[test]
    fn tier_zero_noise_is_filtered_by_the_one_exclude_set() {
        let root = tempfile::tempdir().expect("temp");
        for dir in ["node_modules", ".keeper", ".git", ".keeper-sync", "Notes"] {
            std::fs::create_dir(root.path().join(dir)).expect("dir");
        }
        for file in [".DS_Store", "clip.mov.partial", "notes.md"] {
            std::fs::write(root.path().join(file), "x").expect("file");
        }
        assert_eq!(
            names(&browse_root(root.path(), "", &no_excludes()).expect("no refusal")),
            vec!["Notes", "notes.md"]
        );
    }

    #[test]
    fn folders_sort_before_files_and_names_sort_case_insensitively() {
        let root = tempfile::tempdir().expect("temp");
        for dir in ["zeta", "Alpha"] {
            std::fs::create_dir(root.path().join(dir)).expect("dir");
        }
        for file in ["b.md", "A.md"] {
            std::fs::write(root.path().join(file), "x").expect("file");
        }
        assert_eq!(
            names(&browse_root(root.path(), "", &no_excludes()).expect("no refusal")),
            vec!["Alpha", "zeta", "A.md", "b.md"]
        );
    }

    #[test]
    fn a_child_listing_carries_the_parent_prefix_and_the_composed_absolute_path() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(root.path().join("2026/Standup")).expect("tree");
        std::fs::write(root.path().join("2026/Standup/manifest.json"), "{}").expect("file");

        let listing = browse_root(root.path(), "2026/Standup", &no_excludes()).expect("no refusal");
        let BrowseListing::Listed(dir) = listing else {
            panic!("expected a listing");
        };
        assert_eq!(dir.entries.len(), 1);
        let entry = &dir.entries[0];
        assert_eq!(entry.relative_path, "2026/Standup/manifest.json");
        assert!(!entry.is_dir);
        assert_eq!(
            entry.absolute_path,
            root.path()
                .canonicalize()
                .expect("canonical root")
                .join("2026/Standup/manifest.json")
        );
        assert!(!entry
            .relative_path
            .contains(&*root.path().to_string_lossy()));
    }

    #[test]
    fn listing_a_directory_does_not_descend_into_its_children() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(root.path().join("deep/deeper")).expect("tree");
        std::fs::write(root.path().join("deep/deeper/buried.md"), "x").expect("file");

        let listing = browse_root(root.path(), "", &no_excludes()).expect("no refusal");
        let BrowseListing::Listed(dir) = listing else {
            panic!("expected a listing");
        };
        assert_eq!(dir.entries.len(), 1);
        assert_eq!(dir.entries[0].name, "deep");
        assert!(dir.entries[0].is_dir);
        assert_eq!(dir.entries[0].size_bytes, None);
    }

    #[test]
    fn a_file_carries_its_byte_count_and_directories_report_none() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir(root.path().join("folder")).expect("dir");
        std::fs::write(root.path().join("empty.txt"), b"").expect("empty");
        std::fs::write(root.path().join("sized.txt"), b"hello").expect("sized");

        let BrowseListing::Listed(dir) =
            browse_root(root.path(), "", &no_excludes()).expect("no refusal")
        else {
            panic!("expected a listing");
        };
        let by_name = |name: &str| {
            dir.entries
                .iter()
                .find(|entry| entry.name == name)
                .expect("entry")
        };
        assert_eq!(by_name("folder").size_bytes, None);
        assert_eq!(by_name("empty.txt").size_bytes, Some(0));
        assert_eq!(by_name("sized.txt").size_bytes, Some(5));
    }

    #[test]
    fn a_modification_time_before_1970_is_reported_as_a_negative_and_not_as_nothing() {
        let root = tempfile::tempdir().expect("temp");
        let path = root.path().join("ancient.txt");
        std::fs::write(&path, b"from the tape").expect("write");
        let when = std::time::UNIX_EPOCH - std::time::Duration::from_secs(86_400);
        if std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(when))
            .is_err()
        {
            return;
        }

        let BrowseListing::Listed(dir) =
            browse_root(root.path(), "", &no_excludes()).expect("no refusal")
        else {
            panic!("expected a listing");
        };
        assert_eq!(
            dir.entries[0].mtime_ms,
            Some(-86_400_000),
            "a day before the epoch, in milliseconds, carried as a negative"
        );
    }

    #[test]
    fn a_directory_beyond_the_cap_reports_that_it_was_cut_short() {
        let root = tempfile::tempdir().expect("temp");
        for index in 0..(LISTING_CAP + 5) {
            std::fs::write(root.path().join(format!("f{index:06}.md")), "x").expect("file");
        }
        let BrowseListing::Listed(dir) =
            browse_root(root.path(), "", &no_excludes()).expect("no refusal")
        else {
            panic!("expected a listing");
        };
        assert_eq!(dir.entries.len(), LISTING_CAP);
        assert!(dir.truncated);
    }

    #[test]
    fn expanding_a_file_reports_missing_rather_than_an_empty_folder() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::write(root.path().join("notes.md"), "x").expect("file");
        assert_eq!(
            browse_root(root.path(), "notes.md", &no_excludes()).expect("no refusal"),
            BrowseListing::Missing
        );
    }

    #[test]
    fn a_plain_root_refuses_every_escape() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir(root.path().join("inner")).expect("inner");
        for subpath in ["..", "../..", "inner/..", "/etc", "inner//child", "."] {
            assert!(
                matches!(
                    browse_root(root.path(), subpath, &no_excludes()),
                    Err(BrowseRefusal::Escapes { .. })
                ),
                "{subpath} must not be listed"
            );
        }
    }

    #[test]
    fn a_plain_root_reports_a_folder_that_is_not_there_as_missing() {
        let root = tempfile::tempdir().expect("temp");
        assert_eq!(
            browse_root(root.path(), "gone", &no_excludes()).expect("no refusal"),
            BrowseListing::Missing,
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_root_refuses_an_unreadable_directory_with_the_reason() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().expect("temp");
        let shut = root.path().join("shut");
        std::fs::create_dir(&shut).expect("dir");
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).expect("chmod");

        let refusal = browse_root(root.path(), "shut", &no_excludes());

        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(
            matches!(refusal, Err(BrowseRefusal::Unreadable { .. })),
            "expected an unreadable refusal, got {refusal:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_listed_and_marked_rather_than_dropped() {
        let root = tempfile::tempdir().expect("temp");
        if create_unspellable(root.path(), b"doc-\xffepuap.txt").is_none() {
            eprintln!("{UNSPELLABLE_UNAVAILABLE}");
            return;
        }
        std::fs::write(root.path().join("ordinary.txt"), "x").expect("file");

        let BrowseListing::Listed(dir) =
            browse_root(root.path(), "", &no_excludes()).expect("no refusal")
        else {
            panic!("expected a listing");
        };

        assert_eq!(dir.entries.len(), 2, "neither file may be dropped");
        let odd = dir
            .entries
            .iter()
            .find(|e| e.unspellable.is_some())
            .expect("the unspellable entry is marked");
        let marker = odd.unspellable.as_ref().expect("marked");
        assert_eq!(marker.display, "doc-\u{FFFD}epuap.txt");
        assert_eq!(marker.escaped, "doc-\\xffepuap.txt");
        assert!(odd.absolute_path.exists());

        let ordinary = dir
            .entries
            .iter()
            .find(|e| e.name == "ordinary.txt")
            .expect("the ordinary entry");
        assert_eq!(
            ordinary.unspellable, None,
            "an ordinary name must not be reported, or every file is a finding"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_lossy_rendering_is_refused_rather_than_resolved_to_a_different_file() {
        let root = tempfile::tempdir().expect("temp");
        if create_unspellable(root.path(), b"a\xff.txt").is_none() {
            eprintln!("{UNSPELLABLE_UNAVAILABLE}");
            return;
        }
        std::fs::write(root.path().join("a\u{FFFD}.txt"), "a different file").expect("decoy");

        let BrowseListing::Listed(dir) =
            browse_root(root.path(), "", &no_excludes()).expect("no refusal")
        else {
            panic!("expected a listing");
        };
        let clicked = dir
            .entries
            .iter()
            .find(|e| e.unspellable.is_some())
            .expect("the mangled row");

        assert_eq!(
            dir.entries
                .iter()
                .filter(|e| e.relative_path == clicked.relative_path)
                .count(),
            2,
            "the renderings collide, so a resolve on one of them is a coin toss"
        );

        let resolved = resolve(root.path(), &clicked.relative_path);
        assert!(
            matches!(resolved, Err(BrowseRefusal::Unspellable { .. })),
            "a rendering must be refused, never resolved; got {resolved:?}"
        );
        assert!(matches!(
            keeper_paths::lexical_join(root.path(), &clicked.relative_path),
            Err(BrowseRefusal::Unspellable { .. })
        ));
        assert!(matches!(
            keeper_paths::plain_segments("notes/a\u{FFFD}.txt"),
            Err(BrowseRefusal::Unspellable { .. })
        ));
    }
}
