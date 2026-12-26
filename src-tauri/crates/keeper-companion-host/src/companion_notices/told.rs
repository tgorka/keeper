//! Which requests the person was told of, across restarts: their digests
//! ([`keeper_companion_api::CompanionNeedVm::key`]) alone, at most [`MOST`].

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// The most that are remembered: the oldest is forgotten first, and the bound
/// gives way to what still waits.
pub(super) const MOST: usize = 500;

/// A digest's length.
const KEY: usize = 32;

/// Under the data directory (`keeper_daemon::manifest`).
const FOLDER: &str = "companion";
const FILE: &str = "companion/told";

#[derive(Default)]
pub(super) struct Told {
    data_dir: Option<PathBuf>,
    /// The oldest first.
    keys: Vec<String>,
}

impl Told {
    /// What an earlier keeper wrote in `data_dir`: nothing, when it cannot be
    /// read.
    pub(super) fn read(data_dir: Option<PathBuf>) -> Self {
        let text = data_dir.as_deref().map(|dir| read(&dir.join(FILE)));
        let text = match text {
            None => String::new(),
            Some(Ok(text)) => text,
            Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Some(Err(error)) => {
                tracing::warn!(%error, "companion: which requests were told could not be read");
                String::new()
            }
        };
        let is_key = |line: &&str| line.len() == KEY && line.bytes().all(|b| b.is_ascii_hexdigit());
        let mut keys: Vec<String> = text.lines().filter(is_key).map(str::to_owned).collect();
        keys.drain(..keys.len().saturating_sub(MOST));
        Self { data_dir, keys }
    }

    pub(super) fn has(&self, key: &str) -> bool {
        self.keys.iter().any(|told| told == key)
    }

    /// Remember `keys`, while `waiting` wait; whether any was new.
    pub(super) fn add(&mut self, keys: &[String], waiting: &BTreeSet<String>) -> bool {
        let new: Vec<String> = keys.iter().filter(|key| !self.has(key)).cloned().collect();
        if new.is_empty() {
            return false;
        }
        self.keys.extend(new);
        while self.keys.len() > MOST {
            let Some(oldest) = self.keys.iter().position(|key| !waiting.contains(key)) else {
                break;
            };
            self.keys.remove(oldest);
        }
        true
    }

    /// `keys` were not told after all.
    pub(super) fn take_back(&mut self, keys: &[String]) {
        self.keys.retain(|key| !keys.contains(key));
    }

    pub(super) fn clear(&mut self) {
        self.keys.clear();
    }

    /// Keep it for the next keeper. Without it a request may be told twice,
    /// after a restart; that is all.
    pub(super) async fn keep(&self) {
        let Some(data_dir) = self.data_dir.clone() else {
            return;
        };
        let text = self.keys.join("\n");
        let written = tokio::task::spawn_blocking(move || write(&data_dir, &text)).await;
        if let Err(error) = written.unwrap_or_else(|error| Err(io::Error::other(error))) {
            tracing::warn!(%error, "companion: which requests were told could not be kept");
        }
    }
}

/// Remove what was written in `data_dir`.
pub(super) fn remove(data_dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(data_dir.join(FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

fn read(at: &Path) -> io::Result<String> {
    use std::io::Read as _;
    let mut text = String::new();
    // Longer than keeper writes it, it is not keeper's.
    let most = 2 * (MOST * (KEY + 1)) as u64;
    std::fs::File::open(at)?
        .take(most)
        .read_to_string(&mut text)?;
    Ok(text)
}

fn write(data_dir: &Path, text: &str) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    if text.is_empty() {
        return remove(data_dir);
    }
    let folder = data_dir.join(FOLDER);
    match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    crate::companion_window::data::write(data_dir, FILE, text.as_bytes())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn key(n: usize) -> String {
        format!("{n:032x}")
    }

    #[tokio::test]
    async fn what_was_told_is_kept_and_bounded() {
        let dir = tempfile::tempdir().expect("dir");
        let at = || Told::read(Some(dir.path().to_owned()));
        let mut told = at();
        assert!(!told.has(&key(0)));
        let waiting = BTreeSet::from([key(0)]);
        assert!(told.add(&[key(0), key(1)], &waiting));
        assert!(!told.add(&[key(0)], &waiting), "nothing new");
        told.keep().await;
        assert!(at().has(&key(0)) && at().has(&key(1)));

        let more: Vec<String> = (2..=MOST).map(key).collect();
        assert!(told.add(&more, &waiting));
        told.keep().await;
        let again = at();
        assert_eq!(again.keys.len(), MOST);
        assert!(again.has(&key(0)), "it waits still");
        assert!(!again.has(&key(1)), "the oldest of the others went");

        // The bound gives way to what waits: else each look would tell it anew.
        let mut full = at();
        let all: BTreeSet<String> = (0..=MOST).map(key).collect();
        full.add(&[key(1)], &all);
        assert!(all.iter().all(|key| full.has(key)));
        full.take_back(&[key(1)]);
        assert!(!full.has(&key(1)) && full.has(&key(2)));
        full.clear();
        full.keep().await;
        assert!(!dir.path().join(FILE).exists(), "nothing is left of it");

        std::fs::write(dir.path().join(FILE), "a title\n../x\n").expect("written");
        assert_eq!(at().keys.len(), 0);
        // A link in the folder's place is not followed.
        let elsewhere = tempfile::tempdir().expect("dir");
        std::fs::remove_dir_all(dir.path().join(FOLDER)).expect("gone");
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join(FOLDER)).expect("linked");
        told.keep().await;
        assert_eq!(
            std::fs::read_dir(elsewhere.path()).expect("read").count(),
            0
        );
    }
}
