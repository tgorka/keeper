//! Files the person drops on the page (WebKitGTK only).
//!
//! WebKitGTK tells a page of a dropped file as an address with no file in it
//! (measured on 2.52.6 under X11, in a plain view as well), so keeper reads
//! what was dropped and hands it over (`drops.js`). Only what another program
//! dragged in and the person let go over the page: what is dragged from a page
//! of keeper's own may name any file, and is never read.
//!
//! Pure but for [`read`]; the view hears the drag.

use std::path::{Path, PathBuf};

/// The document-start script, in [`crate::companion_process::clicks::WORLD`],
/// and what it answers whether something was dropped.
pub(crate) const SCRIPT: &str = include_str!("drops.js");
pub(crate) const DROPPED: &str = "keeperDropped()";

/// How many files are taken at once, and how much of them.
const MOST: usize = 10;
const MOST_BYTES: u64 = 50 * 1024 * 1024;

pub(crate) const NOT_TAKEN_TITLE: &str = "The files were not attached";
pub(crate) const NOT_TAKEN_TEXT: &str =
    "keeper hands over up to 10 files at once, 50 MB together, and no folders.";

/// The files a drag holds; none when anything in it is no file.
pub(crate) fn files<'a>(addresses: impl IntoIterator<Item = &'a str>) -> Vec<PathBuf> {
    let files: Option<Vec<PathBuf>> = addresses
        .into_iter()
        .map(|address| {
            let url = url::Url::parse(address).ok()?;
            (url.scheme() == "file")
                .then(|| url.to_file_path().ok())
                .flatten()
        })
        .collect();
    files.unwrap_or_default()
}

fn name(file: &Path) -> String {
    file.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Says to the script that a drag holds `files`, or none.
pub(crate) fn holds(files: &[PathBuf]) -> String {
    let names: Vec<String> = files.iter().map(|file| name(file)).collect();
    // Text always serializes.
    let names = serde_json::to_string(&names).unwrap_or_else(|_| "null".to_owned());
    let names = if files.is_empty() { "null" } else { &names };
    format!("keeperDrag({names})")
}

/// A file as the page is given it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Given {
    pub(crate) name: String,
    pub(crate) bytes: Vec<u8>,
}

/// Read what was dropped: all of it, or nothing.
pub(crate) fn read(files: &[PathBuf]) -> Option<Vec<Given>> {
    use std::io::Read as _;
    if files.len() > MOST {
        return None;
    }
    let mut left = MOST_BYTES;
    files
        .iter()
        .map(|at| {
            // Never a pipe or a device, which may have no end.
            if !std::fs::metadata(at).ok()?.is_file() {
                return None;
            }
            let mut bytes = Vec::new();
            let file = std::fs::File::open(at).ok()?;
            file.take(left + 1).read_to_end(&mut bytes).ok()?;
            left = left.checked_sub(bytes.len() as u64)?;
            Some(Given {
                name: name(at),
                bytes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_holds_files_or_it_does_not() {
        let paths = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();
        for (addresses, held) in [
            (&["file:///a/b%20c.png"][..], paths(&["/a/b c.png"])),
            (&["file:///a", "file:///b"], paths(&["/a", "/b"])),
            (&["https://example.com/a.png"], vec![]),
            (&["file:///a", "https://example.com/"], vec![]),
            (&["file://elsewhere/a"], vec![]),
            (&["not an address"], vec![]),
            (&[], vec![]),
        ] {
            assert_eq!(files(addresses.iter().copied()), held, "{addresses:?}");
        }
        assert_eq!(holds(&[]), "keeperDrag(null)");
        let odd = [PathBuf::from("/a/x\");alert(1);(\".png")];
        assert_eq!(holds(&odd), r#"keeperDrag(["x\");alert(1);(\".png"])"#);
        assert!(
            !SCRIPT.contains("webkit.messageHandlers"),
            "it calls nothing"
        );
    }

    #[test]
    fn all_of_it_is_read_or_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let one = dir.path().join("one.txt");
        std::fs::write(&one, "oats").expect("written");
        let given = read(std::slice::from_ref(&one)).expect("read");
        assert_eq!(
            (given[0].name.as_str(), &given[0].bytes[..]),
            ("one.txt", &b"oats"[..])
        );
        assert_eq!(
            read(&[one.clone(), dir.path().to_owned()]),
            None,
            "a folder"
        );
        assert_eq!(read(&[one.clone(), dir.path().join("none")]), None);
        assert_eq!(read(&vec![one.clone(); MOST + 1]), None, "too many");
        assert_eq!(read(&[PathBuf::from("/dev/zero")]), None, "no end");
        let big = dir.path().join("big");
        let file = std::fs::File::create(&big).expect("made");
        file.set_len(MOST_BYTES + 1).expect("sized");
        assert_eq!(read(&[big]), None, "too much");
    }
}
