//! The browser engine's processes that serve one page (Linux), told from the
//! others keeper has: a page inside keeper's window is gone only once they are
//! (AA/AD-2).
//!
//! Read from `/proc` alone. The process that keeps the web data is known by
//! what it has open. A page's own process has nothing of its own open: those
//! that were there before the page was made are not it.

use std::path::Path;

/// How the engine's processes are called there; a name is cut at 15.
const NETWORK: &str = "WebKitNetworkPr";
const WEB: &str = "WebKitWebProces";

/// A process of the engine that this one started.
struct Child {
    id: i32,
    network: bool,
}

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

fn children() -> Vec<Child> {
    let own = i32::try_from(std::process::id()).ok();
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|entry| {
        let id = entry.file_name().to_str()?.parse().ok()?;
        let (name, parent) = stat(id)?;
        let network = name == NETWORK;
        ((network || name == WEB) && Some(parent) == own).then_some(Child { id, network })
    })
    .collect()
}

/// Whether process `id` has something in `dir` open.
fn holds(id: i32, dir: &Path) -> bool {
    let open = std::fs::read_dir(format!("/proc/{id}/fd"));
    open.into_iter()
        .flatten()
        .flatten()
        .any(|entry| std::fs::read_link(entry.path()).is_ok_and(|to| to.starts_with(dir)))
}

/// The engine's processes that were there before a page was made.
pub(crate) struct Before(Vec<i32>);

impl Before {
    pub(crate) fn now() -> Self {
        Self(children().into_iter().map(|child| child.id).collect())
    }

    /// What serves the page on `web_data` that was made since.
    pub(crate) fn serving(&self, web_data: &Path) -> Serving {
        let (mut network, mut web) = (Vec::new(), Vec::new());
        for child in children() {
            if self.0.contains(&child.id) {
                continue;
            }
            if child.network && holds(child.id, web_data) {
                network.push(child.id);
            } else if !child.network {
                web.push(child.id);
            }
        }
        Serving { network, web }
    }
}

/// The engine's processes that serve one page.
#[derive(Clone, Debug, Default)]
pub(crate) struct Serving {
    /// What keeps the web data: this page's and no other's.
    pub(crate) network: Vec<i32>,
    /// What runs the page. A page of keeper's own that opened meanwhile may be
    /// among them: they are waited for a while and never ended.
    pub(crate) web: Vec<i32>,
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
        let read = |text| parse(text);
        assert_eq!(
            read("12 (WebKitWebProces) S 7 12 7 0"),
            Some((WEB.to_owned(), 7))
        );
        assert_eq!(read("12 (a) b) c) R 9 1"), Some(("a) b) c".to_owned(), 9)));
        assert_eq!(read("12 (WebKitWebProces) Z 7 12"), None, "it ended");
        assert_eq!(read(""), None);
    }

    /// A process of another name is none of the engine's, one that ended runs
    /// no more, and what a process has open is found.
    #[test]
    fn only_what_runs_and_is_ours_counts() {
        let dir = tempfile::tempdir().expect("dir");
        let kept = std::fs::File::create(dir.path().join("cookies")).expect("made");
        let own = i32::try_from(std::process::id()).expect("an id");
        assert!(holds(own, dir.path()));
        drop(kept);
        assert!(!holds(own, dir.path()));

        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("started");
        let id = i32::try_from(child.id()).expect("an id");
        assert!(runs(&[id]) && !runs(&[own]) && !runs(&[]));
        assert!(Before::now().0.is_empty());
        child.kill().expect("ended");
        child.wait().expect("over");
        assert!(!runs(&[id]));
    }
}
