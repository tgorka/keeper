//! What the windows still write when keeper ends.
//!
//! A page opens itself here ([`window_end_follow`]) and is told on its channel that
//! keeper ends ([`EndingVm`]). It writes what waits in it, the drafts of its chats and
//! its notes, and says so ([`window_end_said`]); keeper waits for that, for a while. Rust
//! names the window, from the webview, and gives the page its number: what a page says
//! that is no more changes nothing.
//!
//! **The text of a file nobody saved** has no other place where keeper ends and nobody
//! gave it up ([`give_up`]). The page hands it over then ([`window_end_keep`]), and it is put on the disk
//! as a new file of its own in keeper's data directory ([`FOLDER`]), for this user alone.
//! Nothing here reads, shows or removes one. Whose it is keeper does not know at that
//! moment, and says so in it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_core::vm::IpcError;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use ts_rs::TS;

use crate::ipc::AppState;

/// `<data directory>/unsaved-files/unknown-<ULID>.json`.
const FOLDER: &str = "unsaved-files";

/// The window whose unsaved files the question before a quit is about.
const MAIN_WINDOW: &str = "main";

/// How long the disk may take over the texts of one page. The recording is finished
/// beside this and waits for none of it.
const KEPT_WITHIN: Duration = Duration::from_secs(2);

/// keeper ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EndingVm {
    // The page's own number, and that of this end: it answers with both.
    pub page: u32,
    pub token: u32,
    // keeper ends for certain, so the texts of files nobody saved are handed over.
    pub keep: bool,
}

/// The text of a file nobody saved, as its editor had it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsavedText {
    pub domain: String,
    pub entry_id: String,
    pub node_id: String,
    pub name: String,
    pub text: String,
    /// The text the file held when the editing began.
    pub base_text: String,
}

/// One of them on the disk.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    id: String,
    version: u32,
    /// Not known.
    owner: Option<String>,
    #[serde(flatten)]
    text: UnsavedText,
}

type Hears = Box<dyn Fn(EndingVm) -> bool + Send>;

struct Page {
    number: u32,
    /// The last end it was told of and handed its texts over at, and the last one it
    /// said that all is written.
    kept: u32,
    said: u32,
    // A phone's pages are told of no end.
    #[cfg_attr(mobile, allow(dead_code))]
    hears: Hears,
}

static PAGES: Mutex<BTreeMap<String, Page>> = Mutex::new(BTreeMap::new());
static NUMBERS: AtomicU32 = AtomicU32::new(0);

fn pages() -> MutexGuard<'static, BTreeMap<String, Page>> {
    PAGES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn opened(label: &str, hears: Hears) -> u32 {
    let number = NUMBERS.fetch_add(1, Ordering::Relaxed) + 1;
    let page = Page {
        number,
        kept: 0,
        said: 0,
        hears,
    };
    pages().insert(label.to_owned(), page);
    number
}

/// The names of the main window's files that the person quits without: the question named
/// them, and that was the answer.
static GIVEN_UP: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(desktop)]
pub(crate) fn give_up(named: Vec<String>) {
    *GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner) = named;
}

/// What of the `texts` of the window `label` nobody gave up. The question speaks of the
/// main window's files alone.
fn not_given_up(label: &str, texts: Vec<UnsavedText>) -> Vec<UnsavedText> {
    if label != MAIN_WINDOW {
        return texts;
    }
    let given_up = GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner);
    let mut names = BTreeMap::<String, usize>::new();
    for text in &texts {
        *names.entry(text.name.clone()).or_default() += 1;
    }
    // A name that stands for two files says of neither that it was the one.
    let is_given_up =
        |text: &UnsavedText| given_up.contains(&text.name) && names.get(&text.name) == Some(&1);
    texts
        .into_iter()
        .filter(|text| !is_given_up(text))
        .collect()
}

/// The page of the window that asks begins, and hears on `channel` that keeper ends. An
/// earlier page of the window is no more.
#[tauri::command]
pub fn window_end_follow(webview: tauri::Webview, channel: Channel<EndingVm>) -> u32 {
    opened(
        webview.label(),
        Box::new(move |word| channel.send(word).is_ok()),
    )
}

/// The page hands over the texts nobody saved, once at each end.
/// Answers when they are on the disk, or their time is over.
#[tauri::command]
pub async fn window_end_keep(
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
    page: u32,
    token: u32,
    texts: Vec<UnsavedText>,
) -> Result<(), IpcError> {
    if !may_hand_over(webview.label(), page, token) {
        return Ok(());
    }
    let texts = not_given_up(webview.label(), texts);
    if texts.is_empty() {
        return Ok(());
    }
    let dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::to_ipc_error)?;
    let write = tauri::async_runtime::spawn_blocking(move || {
        for text in texts {
            // Neither its name nor a word of it: the log goes to other people.
            match keep(&dir, text) {
                Ok(()) => tracing::info!("the text of a file nobody saved is kept"),
                Err(error) => {
                    tracing::error!(kind = ?error.kind(), "the text of a file nobody saved could not be kept");
                }
            }
        }
    });
    if tokio::time::timeout(KEPT_WITHIN, write).await.is_err() {
        tracing::error!("the disk takes too long over the texts of files nobody saved");
    }
    Ok(())
}

/// The page has written all that waited when it heard of the end `token`.
#[tauri::command]
pub fn window_end_said(webview: tauri::Webview, page: u32, token: u32) {
    said(webview.label(), page, token);
}

fn said(label: &str, number: u32, token: u32) {
    if let Some(page) = pages().get_mut(label).filter(|page| page.number == number) {
        page.said = token.max(page.said);
    }
}

/// Once for each end: a page that says it twice has not two texts.
fn may_hand_over(label: &str, number: u32, token: u32) -> bool {
    let mut pages = pages();
    let page = pages.get_mut(label).filter(|page| page.number == number);
    page.is_some_and(|page| {
        let first = page.kept < token;
        page.kept = token.max(page.kept);
        first
    })
}

/// Tell every page that keeper ends, and wait until each has written what it had, for so
/// long at most. A page that is gone, or never opened itself, is waited for by nobody.
#[cfg(desktop)]
pub(crate) async fn all_written(token: u32, keep: bool, within: Duration) {
    pages().retain(|_, page| {
        (page.hears)(EndingVm {
            page: page.number,
            token,
            keep,
        })
    });
    let written = async {
        while pages().values().any(|page| page.said < token) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    if tokio::time::timeout(within, written).await.is_err() {
        tracing::warn!("a window did not say in time that all it had is written");
    }
}

/// Window `label` is gone.
#[cfg(desktop)]
pub(crate) fn gone(label: &str) {
    pages().remove(label);
}

/// Put `text` into a new file: whole or not at all, and there after a power cut.
fn keep(dir: &Path, text: UnsavedText) -> std::io::Result<()> {
    use std::io::Write as _;
    let folder = dir.join(FOLDER);
    if !folder.is_dir() {
        let mut made = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
        match made.create(&folder) {
            // Another window's text came first.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            made => made?,
        }
        sync_folder(dir)?;
    }
    let id = crate::ids::new_ulid();
    let kept = Kept {
        id: id.clone(),
        version: 1,
        owner: None,
        text,
    };
    let bytes = serde_json::to_vec(&kept)?;
    let beside = folder.join(format!("unknown-{id}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&beside)
        .and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&beside, folder.join(format!("unknown-{id}.json"))));
    if let Err(error) = written {
        // What could not be written whole is no text, and this process made it.
        let _ = std::fs::remove_file(&beside);
        return Err(error);
    }
    sync_folder(&folder)
}

/// Windows commits a name with its file and opens no folder.
fn sync_folder(dir: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    fn text(words: &str) -> UnsavedText {
        UnsavedText {
            domain: "alpha".to_owned(),
            entry_id: "e".to_owned(),
            node_id: "n".to_owned(),
            name: "secret plan.md".to_owned(),
            text: words.to_owned(),
            base_text: "before".to_owned(),
        }
    }

    #[tokio::test]
    async fn an_end_waits_for_every_page_and_not_for_ever() {
        let page = opened("quick", Box::new(|_| true));
        opened("gone", Box::new(|_| false));
        let waits = tokio::spawn(all_written(u32::MAX, true, Duration::from_secs(20)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waits.is_finished());
        assert!(!pages().contains_key("gone"), "its page is no more");
        said("quick", page + 1, u32::MAX);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waits.is_finished(),
            "another page's word is not this one's"
        );
        said("quick", page, u32::MAX);
        tokio::time::timeout(Duration::from_secs(5), waits)
            .await
            .expect("all said so")
            .expect("ran");
        let before = std::time::Instant::now();
        opened("silent", Box::new(|_| true));
        all_written(u32::MAX, true, Duration::from_millis(200)).await;
        assert!(before.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_page_hands_its_texts_over_once_at_each_end() {
        let page = opened("window", Box::new(|_| true));
        assert!(may_hand_over("window", page, 1));
        assert!(!may_hand_over("window", page, 1));
        assert!(may_hand_over("window", page, 2));
        assert!(
            !may_hand_over("window", page + 1, 3),
            "a page that is no more"
        );
        assert!(!may_hand_over("another", page, 3));
    }

    /// Dropped is only what the question named and the person answered: neither another
    /// file of the main window nor one of the same name in another window.
    #[test]
    fn only_a_text_that_was_given_up_is_dropped() {
        let texts = || {
            let mut other = text("two");
            other.name = "another.md".to_owned();
            vec![text("one"), other]
        };
        let left = |label: &str| -> Vec<String> {
            let left = not_given_up(label, texts());
            left.into_iter().map(|one| one.text).collect()
        };
        let main = MAIN_WINDOW;
        assert_eq!(left(main), ["one", "two"], "nobody was asked");
        give_up(vec!["secret plan.md".to_owned()]);
        assert_eq!(left(main), ["two"]);
        assert_eq!(left("file-1"), ["one", "two"]);
        // Two files of one name: the question named one of them.
        assert_eq!(not_given_up(main, vec![text("a"), text("d")]).len(), 2);
        give_up(Vec::new());
    }

    #[cfg(unix)]
    #[test]
    fn each_text_is_a_new_file_for_this_user_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().expect("a data directory");
        let folder = home.path().join(FOLDER);
        for words in ["one", "two", "two"] {
            keep(home.path(), text(words)).expect("kept");
        }
        let mode = |path: &Path| {
            let of = std::fs::metadata(path).expect("there").permissions();
            of.mode() & 0o777
        };
        assert_eq!(mode(&folder), 0o700);
        let mut kept = Vec::new();
        for file in std::fs::read_dir(&folder).expect("folder").flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            assert!(
                name.starts_with("unknown-") && name.ends_with(".json"),
                "{name}"
            );
            assert!(!name.contains("plan"), "{name}");
            assert_eq!(mode(&file.path()), 0o600);
            let bytes = std::fs::read(file.path()).expect("text");
            let one: Kept = serde_json::from_slice(&bytes).expect("a text");
            assert_eq!((one.owner, one.version), (None, 1));
            assert_eq!(name, format!("unknown-{}.json", one.id));
            kept.push(one.text.text);
        }
        kept.sort();
        assert_eq!(kept, ["one", "two", "two"]);
    }

    #[test]
    fn a_text_that_cannot_be_kept_is_an_error_and_leaves_nothing() {
        let home = tempfile::tempdir().expect("a data directory");
        std::fs::write(home.path().join(FOLDER), "in the way").expect("a file");
        assert!(keep(home.path(), text("one")).is_err());
        assert!(keep(&home.path().join("gone"), text("one")).is_err());
    }
}
