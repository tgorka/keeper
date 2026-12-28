//! The browser engine's processes that serve one page (Linux), told from the
//! others keeper has: a page inside keeper's window is gone only once they are
//! (AA/AD-2).
//!
//! Read from `/proc` alone. The process that keeps the web data is known by
//! what it has open. A page's own process has nothing of its own open, but the
//! engine starts it within the very call that needs one, and never exchanges
//! it by itself (measured on 2.52.6): what is there after such a call and was
//! not before is the page's ([`Pages::during`]).

use std::cell::RefCell;
use std::path::Path;

/// How the engine's processes are called there; a name is cut at 15.
const NETWORK: &str = "WebKitNetworkPr";
const WEB: &str = "WebKitWebProces";

/// `<id> (<name>) <state> <parent> …`; none for one that ended.
fn stat(id: i32) -> Option<(String, i32)> {
    let text = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    parse(&text)
}

fn parse(stat: &str) -> Option<(String, i32)> {
    let (head, after) = stat.rsplit_once(") ")?;
    let (_, name) = head.split_once('(')?;
    let mut after = after.split(' ');
    // Ended, and only not yet asked how.
    if matches!(after.next()?, "Z" | "X") {
        return None;
    }
    Some((name.to_owned(), after.next()?.parse().ok()?))
}

/// This process's children called `name`.
fn children(name: &str) -> Vec<i32> {
    let own = i32::try_from(std::process::id()).ok();
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|entry| {
        let id = entry.file_name().to_str()?.parse().ok()?;
        let (called, parent) = stat(id)?;
        (called == name && Some(parent) == own).then_some(id)
    })
    .collect()
}

/// Whether process `id` has something in `dir` open. The system names what is
/// open by its real place, so `dir` is looked up first: it may lie behind a link.
fn holds(id: i32, dir: &Path) -> bool {
    let real = std::fs::canonicalize(dir);
    let dir = real.as_deref().unwrap_or(dir);
    let open = std::fs::read_dir(format!("/proc/{id}/fd"));
    open.into_iter()
        .flatten()
        .flatten()
        .any(|entry| std::fs::read_link(entry.path()).is_ok_and(|to| to.starts_with(dir)))
}

/// What keeps the web data in `dir`: no other page's has anything there open.
pub(crate) fn keeping(dir: &Path) -> Vec<i32> {
    let mut all = children(NETWORK);
    all.retain(|id| holds(*id, dir));
    all
}

/// What serves one page.
#[derive(Clone, Debug, Default)]
pub(crate) struct Serving {
    /// What keeps its web data.
    pub(crate) network: Vec<i32>,
    /// What runs it.
    pub(crate) web: Vec<i32>,
}

/// The processes that run one page: one that ended is followed by another, and
/// for a moment both are there.
#[derive(Default)]
pub(crate) struct Pages(RefCell<Vec<i32>>);

impl Pages {
    /// Those of a page that takes the place of one `others` ran.
    pub(crate) fn after(others: &Self) -> Self {
        Self(RefCell::new(others.ids()))
    }

    /// Do `act`, which may have the engine start a process for the page.
    pub(crate) fn during<T>(&self, act: impl FnOnce() -> T) -> T {
        self.during_with(|| children(WEB), act)
    }

    fn during_with<T>(&self, there: impl Fn() -> Vec<i32>, act: impl FnOnce() -> T) -> T {
        let before = there();
        let done = act();
        let mut own = self.0.borrow_mut();
        own.retain(|id| runs(&[*id]));
        own.extend(there().into_iter().filter(|id| !before.contains(id)));
        done
    }

    pub(crate) fn ids(&self) -> Vec<i32> {
        self.0.borrow().clone()
    }
}

/// Whether one of `ids` still runs as this process's.
pub(crate) fn runs(ids: &[i32]) -> bool {
    let own = i32::try_from(std::process::id()).ok();
    ids.iter()
        .any(|id| stat(*id).is_some_and(|(_, parent)| Some(parent) == own))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_read_by_its_name_its_state_and_its_parent() {
        assert_eq!(
            parse("12 (WebKitWebProces) S 7 12 7 0"),
            Some((WEB.to_owned(), 7))
        );
        assert_eq!(parse("12 (a) b) c) R 9 1"), Some(("a) b) c".to_owned(), 9)));
        assert_eq!(parse("12 (WebKitWebProces) Z 7 12"), None, "it ended");
        assert_eq!(parse(""), None);
    }

    fn sleeps() -> (std::process::Child, i32) {
        let mut command = std::process::Command::new("sleep");
        let child = command.arg("30").spawn().expect("started");
        let id = i32::try_from(child.id()).expect("an id");
        (child, id)
    }

    /// A process that ended runs no more, one that is not this process's child
    /// does not count, and what a process has open is found.
    #[test]
    fn only_what_runs_and_is_ours_counts() {
        let dir = tempfile::tempdir().expect("dir");
        let kept = std::fs::File::create(dir.path().join("cookies")).expect("made");
        let own = i32::try_from(std::process::id()).expect("an id");
        assert!(holds(own, dir.path()));
        assert!(keeping(dir.path()).is_empty(), "no process of the engine's");
        let other = tempfile::tempdir().expect("dir");
        let link = other.path().join("data");
        std::os::unix::fs::symlink(dir.path(), &link).expect("a link");
        assert!(holds(own, &link), "a folder behind a link is the same one");
        assert!(!holds(own, other.path()));
        drop(kept);
        assert!(!holds(own, dir.path()));

        let (mut child, id) = sleeps();
        assert!(runs(&[id]) && !runs(&[own]) && !runs(&[]));
        child.kill().expect("ended");
        child.wait().expect("over");
        assert!(!runs(&[id]));
    }

    /// The page's process is the one that came with the call; another window's
    /// that came before or between is never taken for it. One that was ended
    /// and is still there for a moment does not hide the next.
    #[test]
    fn a_pages_process_is_the_one_that_came_with_the_call() {
        let (pages, there) = (Pages::default(), RefCell::new(vec![7]));
        let (mut child, id) = sleeps();
        let known = || there.borrow().clone();
        pages.during_with(known, || there.borrow_mut().push(id));
        assert_eq!(pages.ids(), [id]);
        there.borrow_mut().push(9);
        pages.during_with(known, || ());
        assert_eq!(pages.ids(), [id], "another window's came between");
        pages.during_with(known, || there.borrow_mut().push(11));
        assert_eq!(pages.ids(), [id, 11], "the first is not yet gone");
        child.kill().expect("ended");
        child.wait().expect("over");
        there.borrow_mut().retain(|one| *one != id);
        pages.during_with(known, || there.borrow_mut().push(12));
        assert_eq!(pages.ids(), [12]);
    }
}
