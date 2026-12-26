//! Files the companion window's page saves (E01-REQ-13).
//!
//! WebKit must be told at once where a file goes, in the middle of a call it
//! may not be asked again in, so the person cannot be asked there. A file
//! arrives in a directory of the window's own web data first ([`Saves`]); once
//! it is whole the person says where it goes, and it is moved ([`put`]). One
//! they do not want, or that did not arrive whole, is removed.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};

/// How many files may be on their way, or wait for the person, at once.
const MOST: usize = 4;

/// What the person is asked, and told.
pub(crate) const ASK_TITLE: &str = "Save a file";
pub(crate) const FAILED_TITLE: &str = "The file was not saved";
pub(crate) const FAILED_TEXT: &str = "It did not arrive whole, or it could not be written where \
you said. Save it again, or somewhere else.";

/// Where files arrive.
pub(crate) struct Saves {
    dir: PathBuf,
    begun: Cell<u64>,
    now: Cell<usize>,
}

impl Saves {
    /// In `web_data`, with nothing of an earlier window's.
    pub(crate) fn new(web_data: &Path) -> Self {
        let dir = web_data.join("saving");
        // Nothing there is the usual case; what cannot go is in nobody's way.
        let _ = std::fs::remove_dir_all(&dir);
        Self {
            dir,
            begun: Cell::new(0),
            now: Cell::new(0),
        }
    }

    /// A file on its way, which would go to `to`: where it arrives, under its
    /// own name; `None` when it is not taken.
    pub(crate) fn begin(&self, to: &Path) -> Option<PathBuf> {
        if self.now.get() >= MOST {
            return None;
        }
        self.begun.set(self.begun.get() + 1);
        let dir = self.dir.join(self.begun.get().to_string());
        std::fs::create_dir_all(&dir).ok()?;
        self.now.set(self.now.get() + 1);
        Some(dir.join(to.file_name().unwrap_or("file".as_ref())))
    }

    /// The file that arrived at `at` is dealt with: whatever is left of it
    /// goes.
    pub(crate) fn end(&self, at: &Path) {
        if let Some(dir) = at.parent().filter(|dir| dir.starts_with(&self.dir)) {
            let _ = std::fs::remove_dir_all(dir);
            self.now.set(self.now.get().saturating_sub(1));
        }
    }
}

/// Move the file at `from` to `to`, the person's choice, over what is there.
pub(crate) fn put(from: &Path, to: &Path) -> io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Another file system: whole beside it first, so that a copy cut short
    // takes the place of nothing.
    // Under a name nothing has, so that no other file is written or removed.
    let part = to.with_file_name(format!(".{}.part", ulid::Ulid::new()));
    let mut new = std::fs::File::create_new(&part)?;
    let copied = std::fs::File::open(from)
        .and_then(|mut from| io::copy(&mut from, &mut new))
        .and_then(|_| std::fs::rename(&part, to));
    if copied.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    copied
}

/// Files on their way, by the address each comes from: that address is all
/// WebKit's word on one that ended says on macOS. Two from one address may
/// end in any order, so they are waited for together.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct Arriving(Vec<Batch>);

#[cfg(any(target_os = "macos", test))]
struct Batch {
    url: String,
    files: Vec<PathBuf>,
    whole: bool,
    ended: usize,
}

#[cfg(any(target_os = "macos", test))]
impl Arriving {
    /// A file from `url` is on its way to `at`; `None` for one not taken.
    pub(crate) fn begin(&mut self, url: &str, at: Option<PathBuf>) {
        let batch = self.0.iter_mut().find(|batch| batch.url == url);
        match (batch, at) {
            (Some(batch), Some(at)) => batch.files.push(at),
            // Its end may be told too, and is not told apart from theirs.
            (Some(batch), None) => batch.whole = false,
            (None, Some(at)) => self.0.push(Batch {
                url: url.to_owned(),
                files: vec![at],
                whole: true,
                ended: 0,
            }),
            (None, None) => {}
        }
    }

    /// A file from `url` ended, `whole` or not. Once none from there is on
    /// its way: all of them, and whether every one is whole. One that was not
    /// taken is none, and not whole.
    pub(crate) fn end(&mut self, url: &str, whole: bool) -> Option<(Vec<PathBuf>, bool)> {
        let Some(at) = self.0.iter().position(|batch| batch.url == url) else {
            return Some((Vec::new(), false));
        };
        let batch = &mut self.0[at];
        batch.whole &= whole;
        batch.ended += 1;
        if batch.ended < batch.files.len() {
            return None;
        }
        let batch = self.0.remove(at);
        Some((batch.files, batch.whole))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file arrives under its own name in a place of its own, a few at a
    /// time, and nothing of it stays once it was dealt with.
    #[test]
    fn a_file_arrives_in_the_windows_own_web_data() {
        let web_data = tempfile::tempdir().expect("dir");
        let left = web_data.path().join("saving/9/left.txt");
        std::fs::create_dir_all(left.parent().expect("in")).expect("made");
        std::fs::write(&left, "l").expect("written");
        let saves = Saves::new(web_data.path());
        assert!(!left.exists(), "an earlier window's");

        let to = Path::new("/home/user/Downloads/notes (1).txt");
        let all: Vec<PathBuf> = (0..MOST).filter_map(|_| saves.begin(to)).collect();
        assert_eq!(all.len(), MOST);
        assert_eq!(saves.begin(to), None, "no more at once");
        assert!(all[0] != all[1] && all[0].ends_with("notes (1).txt"));
        assert!(all.iter().all(|at| at.starts_with(web_data.path())));

        std::fs::write(&all[0], "Buy oats.").expect("arrived");
        let kept = web_data.path().join("kept.txt");
        std::fs::write(&kept, "old").expect("written");
        put(&all[0], &kept).expect("moved");
        assert_eq!(std::fs::read_to_string(&kept).expect("read"), "Buy oats.");
        for at in &all {
            saves.end(at);
            assert!(!at.parent().expect("in").exists());
        }
        saves.end(&kept);
        assert!(kept.exists(), "only what arrived here");
        assert!(saves.begin(to).is_some());
    }

    /// Two files from one address are told apart by waiting for both, in
    /// whatever order they end; one that failed makes neither certain.
    #[test]
    fn two_files_from_one_address_are_not_taken_for_each_other() {
        let file = |n: usize| PathBuf::from(format!("/saving/{n}/notes.txt"));
        let (notes, other) = ("http://a/notes", "http://a/other");
        let mut arriving = Arriving::default();
        arriving.begin(notes, Some(file(1)));
        arriving.begin(notes, Some(file(2)));
        arriving.begin(other, Some(file(3)));
        assert_eq!(arriving.end(notes, true), None);
        assert_eq!(arriving.end(other, true), Some((vec![file(3)], true)));
        let both = arriving.end(notes, true);
        assert_eq!(both, Some((vec![file(1), file(2)], true)));

        arriving.begin(notes, Some(file(4)));
        arriving.begin(notes, Some(file(5)));
        assert_eq!(arriving.end(notes, false), None);
        let both = arriving.end(notes, true);
        assert_eq!(both, Some((vec![file(4), file(5)], false)));

        arriving.begin(notes, None);
        assert_eq!(arriving.end(notes, false), Some((vec![], false)));
        arriving.begin(notes, Some(file(6)));
        arriving.begin(notes, None);
        let one = arriving.end(notes, true);
        assert_eq!(one, Some((vec![file(6)], false)), "whose end that was");
    }

    /// A place that cannot be written is said, and nothing is left there.
    #[test]
    fn a_place_that_cannot_be_written_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let from = dir.path().join("notes.txt");
        std::fs::write(&from, "Buy oats.").expect("written");
        assert!(put(&from, &dir.path().join("nowhere/notes.txt")).is_err());
        assert!(from.exists());
        let taken = dir.path().join("taken");
        std::fs::create_dir(&taken).expect("made");
        let theirs = dir.path().join("taken.part");
        std::fs::write(&theirs, "theirs").expect("written");
        assert!(put(&from, &taken).is_err());
        assert_eq!(std::fs::read_to_string(&theirs).expect("there"), "theirs");
        let left = std::fs::read_dir(dir.path()).expect("read").count();
        assert_eq!(left, 3, "nothing of keeper's");
    }
}
