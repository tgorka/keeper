//! What closing keeper costs a person now, window by window: the one list that the quit
//! question, a stop by the system and `keeper-cli`'s close check go by.
//!
//! A page opens itself ([`window_edits_open`]), reports whenever something changes
//! ([`window_report_edits`]) and is told on its channel what happens to keeper
//! ([`EditsWordVm`]). Rust names the window, from the webview, and gives the page its
//! number: a report of a page that is no more, or one that a newer has overtaken,
//! changes nothing here. Until its first report a window is unknown, not empty.
//!
//! Counts and kinds alone are asked for by others. The texts a report brings go to
//! [`crate::kept_texts`] and no further.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
#[cfg(desktop)]
use std::time::Duration;

use keeper_core::vm::{IpcError, IpcErrorCode};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use ts_rs::TS;

use crate::authors::{Change, NeverGiven, Turn, Who};
use crate::ipc::AppState;
use crate::kept_texts::{self, ClaimedTextVm, KeptTextVm, TextEndVm};

/// Only the native quit question reads these categories. No typed words
/// or identifiers are needed to say what the person would lose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Page,
    Node,
    Comments,
    Note,
    Session,
    Thread,
    Message,
    Attachments,
    Transcript,
    Recording,
    Approval,
}

/// What one page holds now, and what changed in its texts since it was heard last.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditReport {
    /// The number [`window_edits_open`] gave.
    page: u32,
    /// Grows with every report of the page.
    seq: u32,
    /// The turn in which all of this began ([`crate::authors`]).
    turn: Turn,
    files: u32,
    drafts: u32,
    kinds: BTreeSet<Kind>,
    #[serde(default)]
    texts: Vec<KeptTextVm>,
    #[serde(default)]
    ended: Vec<TextEndVm>,
    /// Texts it was offered and that the person needs no more.
    #[serde(default)]
    refused: Vec<TextEndVm>,
    /// Those of its texts that no editor holds any more, by their ids.
    #[serde(default)]
    loose: Vec<String>,
}

/// A page's answer to its first word: its number, the turn it is, and the texts that
/// wait for whoever's turn it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OpenedEditsVm {
    pub page: u32,
    // Everything that is typed from here on carries it to its end. Another one means that
    // somebody else may be here: what is in an editor is not theirs.
    pub turn: Turn,
    pub texts: Vec<KeptTextVm>,
    // Nobody is signed in: `texts` were typed here by somebody keeper does not know.
    pub of_nobody: bool,
    // This device keeps a text of somebody keeper does not know, and shows it to nobody
    // who is signed in.
    pub strangers: bool,
    // Why what waits could not be read, in a sentence for the person: it is asked for
    // again.
    pub unread: Option<String>,
}

/// What a page is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum EditsWordVm {
    // keeper ends: write what waits to be written, and say so with these two
    // ([`window_edits_told`]). A page may hear it before it knows its own number.
    #[cfg_attr(not(desktop), allow(dead_code))]
    Quitting {
        page: u32,
        token: u32,
    },
    // What waits for whoever works here is another now, or they are: look again. Whose turn
    // it is the page knows from this word alone, whatever becomes of its look.
    Look {
        turn: Turn,
    },
}

type Hears = Box<dyn Fn(EditsWordVm) -> bool + Send>;

struct Edits {
    files: u32,
    drafts: u32,
    #[cfg_attr(not(desktop), allow(dead_code))]
    kinds: BTreeSet<Kind>,
}

struct Page {
    number: u32,
    seq: u32,
    edits: Option<Edits>,
    /// The last word that keeper ends it answered, and whether it wrote all it had then.
    told: u32,
    all: bool,
    hears: Hears,
}

/// What every window would lose at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Totals {
    pub files: u32,
    pub drafts: u32,
    /// Texts kept on the disk since an earlier run that nobody wrote on since: a stop
    /// costs them nothing.
    pub waiting_files: u32,
}

static PAGES: Mutex<BTreeMap<String, Page>> = Mutex::new(BTreeMap::new());
static NUMBERS: AtomicU32 = AtomicU32::new(0);

fn pages() -> MutexGuard<'static, BTreeMap<String, Page>> {
    PAGES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whoever works here is known, or is another one now. In another turn the windows are
/// unknown until they report again: what they said was the last one's work.
pub(crate) fn works_here(data_dir: &std::path::Path, who: Who) {
    let change = {
        // One step: a window's first report of the new turn finds its old counts gone.
        let mut pages = pages();
        let change = kept_texts::works_here(who.clone());
        if change == Change::Another {
            for page in pages.values_mut() {
                page.edits = None;
            }
        }
        change
    };
    if change != Change::Nothing {
        say_to_look();
        kept_texts::remember(data_dir, &who);
        let dir = data_dir.to_owned();
        // Off the thread that says it: a disk may take its time.
        tauri::async_runtime::spawn_blocking(move || kept_texts::named(&dir));
    }
}

fn say_to_look() {
    let turn = kept_texts::turn();
    say(|_| EditsWordVm::Look { turn });
}

/// Tell every page. One that does not hear any more is no more, and lets go of its texts.
fn say(word: impl Fn(&Page) -> EditsWordVm) {
    let mut gone = Vec::new();
    pages().retain(|_, page| {
        let hears = (page.hears)(word(page));
        if !hears {
            gone.push(page.number);
        }
        hears
    });
    if !gone.is_empty() {
        let_go(gone);
    }
}

/// Off the thread that says it: that may be the windows', and this waits for a disk.
fn let_go(gone: Vec<u32>) {
    tauri::async_runtime::spawn_blocking(move || {
        kept_texts::let_go(&gone);
        say_to_look();
    });
}

#[cfg(desktop)]
fn say_that_keeper_ends(token: u32) {
    say(|page| EditsWordVm::Quitting {
        page: page.number,
        token,
    });
}

/// The number of the new page, and that of the one before it in this window.
fn opened(label: &str, hears: Hears) -> (u32, Option<u32>) {
    let number = NUMBERS.fetch_add(1, Ordering::Relaxed) + 1;
    let page = Page {
        number,
        seq: 0,
        edits: None,
        told: 0,
        all: true,
        hears,
    };
    let before = pages().insert(label.to_owned(), page);
    (number, before.map(|page| page.number))
}

fn is_current(label: &str, number: u32) -> bool {
    pages().get(label).is_some_and(|page| page.number == number)
}

fn counted(label: &str, report: &EditReport) {
    let mut pages = pages();
    let Some(page) = pages
        .get_mut(label)
        .filter(|page| page.number == report.page)
    else {
        return;
    };
    if report.seq <= page.seq {
        return;
    }
    page.seq = report.seq;
    // One that was on its way when somebody else began to work here is not of theirs.
    if report.turn == kept_texts::turn() {
        page.edits = Some(Edits {
            files: report.files,
            drafts: report.drafts,
            kinds: report.kinds.clone(),
        });
    }
}

/// Run what reads or writes the kept texts off the runtime's own threads and off the
/// windows', and answer a failure in the person's words.
async fn on_the_disk<T: Send + 'static>(
    state: &AppState,
    failed: fn(&std::io::Error) -> String,
    body: impl FnOnce(PathBuf) -> std::io::Result<T> + Send + 'static,
) -> Result<T, IpcError> {
    let dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::to_ipc_error)?;
    tauri::async_runtime::spawn_blocking(move || body(dir))
        .await
        .map_err(std::io::Error::other)
        .and_then(|done| done)
        .map_err(|error| {
            tracing::error!(%error, "the disk did not take what was said of the kept texts");
            IpcError {
                code: IpcErrorCode::Internal,
                message: failed(&error),
                account_id: None,
                retriable: true,
            }
        })
}

fn why(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            "this computer's disk is full"
        }
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            "keeper may not use its folder"
        }
        std::io::ErrorKind::ResourceBusy => "another keeper window is using this folder",
        _ => "its folder does not answer as it should",
    }
}

fn not_kept(error: &std::io::Error) -> String {
    let why = why(error);
    format!("keeper cannot keep your unsaved text on this computer: {why}. Save the file, or copy your text.")
}

fn not_deleted(error: &std::io::Error) -> String {
    let why = why(error);
    format!("keeper cannot delete the copy it kept of a text you saved or discarded: {why}. It may be offered to you again.")
}

fn not_opened(error: &std::io::Error) -> String {
    let why = why(error);
    format!("keeper cannot open the text it kept for you: {why}. It stays where it is.")
}

/// Who works here and what waits for them. That it cannot be read is an answer too: a
/// page works without it, and asks again.
async fn waits_for(state: &AppState, page: u32, before: Option<u32>) -> OpenedEditsVm {
    let read = match state.platform.data_dir() {
        Ok(dir) => tauri::async_runtime::spawn_blocking(move || {
            kept_texts::let_go(before.as_slice());
            kept_texts::offered(&dir, page)
        })
        .await
        .map_err(std::io::Error::other),
        Err(error) => Err(std::io::Error::other(error)),
    };
    let offered = read.unwrap_or_else(|error| kept_texts::Offered {
        turn: kept_texts::turn(),
        texts: Vec::new(),
        of_nobody: false,
        strangers: false,
        unread: Some(error),
    });
    let unread = offered.unread.map(|error| {
        tracing::error!(%error, "a kept text could not be read");
        format!(
            "keeper cannot read all of the unsaved text it kept for you: {}. It stays where it is, and keeper tries again.",
            why(&error)
        )
    });
    OpenedEditsVm {
        page,
        turn: offered.turn,
        texts: offered.texts,
        of_nobody: offered.of_nobody,
        strangers: offered.strangers,
        unread,
    }
}

/// The page of the window that asks begins. What happens to keeper it hears on
/// `channel`, from here on and whatever the answer says of the kept texts; an earlier
/// page of the window is no more.
#[tauri::command]
pub async fn window_edits_open(
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
    channel: Channel<EditsWordVm>,
) -> Result<OpenedEditsVm, IpcError> {
    let label = webview.label().to_owned();
    let (page, before) = opened(&label, Box::new(move |word| channel.send(word).is_ok()));
    Ok(waits_for(&state, page, before).await)
}

/// [`window_edits_open`]'s answer as it is now, for a page that was told to look.
#[tauri::command]
pub async fn window_edits_look(
    state: tauri::State<'_, AppState>,
    page: u32,
) -> Result<OpenedEditsVm, IpcError> {
    Ok(waits_for(&state, page, None).await)
}

/// What the page of the window that asks holds. Answers once its texts are on the disk;
/// rejects with a sentence for the person where the disk does not take them.
#[tauri::command]
pub async fn window_report_edits(
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
    report: EditReport,
) -> Result<(), IpcError> {
    let label = webview.label().to_owned();
    counted(&label, &report);
    let EditReport {
        page,
        turn,
        texts,
        ended,
        refused,
        loose,
        ..
    } = report;
    if texts.is_empty() && ended.is_empty() && refused.is_empty() && loose.is_empty() {
        return Ok(());
    }
    let failed = if texts.is_empty() {
        not_deleted
    } else {
        not_kept
    };
    let given = on_the_disk(&state, failed, move |dir| {
        let still = || is_current(&label, page);
        let took = kept_texts::take(&dir, page, still, turn, texts, ended, &loose);
        let Ok((offered_changed, taken)) = took else {
            return Ok(Err(NeverGiven));
        };
        let (too, refused) = kept_texts::refuse(&dir, page, turn, refused);
        // Broadcast only when what other windows are offered actually changed, never on a
        // repeated retry of the same failing report.
        if offered_changed || too {
            say_to_look();
        }
        taken.and(refused).map(Ok)
    })
    .await?;
    given.map_err(|NeverGiven| IpcError {
        code: IpcErrorCode::Internal,
        message: "This window is older than keeper. Copy your text, and open the window again."
            .to_owned(),
        account_id: None,
        retriable: false,
    })
}

/// The window that asks puts an offered text into an editor. It is that window's alone
/// from here on, and offered in no other; `null` where another one has it already, or it
/// is not as it was offered. Asked for before the editor changes.
#[tauri::command]
pub async fn window_claim_text(
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
    page: u32,
    turn: Turn,
    id: String,
    version: u32,
) -> Result<Option<ClaimedTextVm>, IpcError> {
    let label = webview.label().to_owned();
    let claimed = on_the_disk(&state, not_opened, move |dir| {
        let still = || is_current(&label, page);
        Ok(kept_texts::claim(&dir, page, still, turn, &id, version))
    })
    .await?;
    if claimed.is_some() {
        say_to_look();
    }
    Ok(claimed)
}

/// The window that asks claimed a text and has no use for it after all: it is offered
/// again, provided the acquisition token still matches the active claim.
#[tauri::command]
pub async fn window_unclaim_text(
    state: tauri::State<'_, AppState>,
    page: u32,
    turn: Turn,
    id: String,
    claim_token: u32,
) -> Result<(), IpcError> {
    let released = on_the_disk(&state, not_opened, move |dir| {
        Ok(kept_texts::unclaim(&dir, page, turn, &id, claim_token))
    })
    .await?;
    if released {
        say_to_look();
    }
    Ok(())
}

/// The page has written what waited when it was told `token`: `all` of it, or some of it
/// was refused.
#[tauri::command]
pub fn window_edits_told(webview: tauri::Webview, page: u32, token: u32, all: bool) {
    told(webview.label(), page, token, all);
}

fn told(label: &str, number: u32, token: u32, all: bool) {
    if let Some(page) = pages().get_mut(label).filter(|page| page.number == number) {
        if token >= page.told {
            page.told = token;
            page.all = all;
        }
    }
}

/// Tell every page that keeper ends, and wait until each has written what it had, for so
/// long at most. A page that is gone, or never opened itself, is waited for by nobody.
#[cfg(desktop)]
pub(crate) async fn all_written(token: u32, within: Duration) {
    say_that_keeper_ends(token);
    let written = async {
        while pages().values().any(|page| page.told < token) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    if tokio::time::timeout(within, written).await.is_err() {
        tracing::warn!("a window did not say in time that all it had is written");
    }
}

/// Windows a person writes files, drafts or notes in.
fn is_written_in(label: &str) -> bool {
    label == "main"
        || label == crate::messages_window::LABEL
        || keeper_core::capture::is_capture_label(label)
        || crate::journey_window::is_journey_label(label)
}

/// Whether one of the windows named did not say what it holds, or not that all of it was
/// written when it was told `token`: it may hold something, and a person is asked.
#[cfg(desktop)]
pub(crate) fn unsure<'a>(token: u32, mut labels: impl Iterator<Item = &'a String>) -> bool {
    let pages = pages();
    labels.any(|label| match pages.get(label) {
        Some(page) if page.told == token => !page.all || page.edits.is_none(),
        _ => is_written_in(label),
    })
}

/// What a person would lose, in words for the quit question.
#[cfg(desktop)]
pub(crate) fn at_risk() -> Vec<&'static str> {
    let pages = pages();
    let edits = pages.values().filter_map(|page| page.edits.as_ref());
    let kinds: BTreeSet<_> = edits.flat_map(|edits| &edits.kinds).collect();
    kinds
        .into_iter()
        .map(|kind| match kind {
            Kind::File => "file edits",
            Kind::Page => "Keeperbook pages",
            Kind::Node => "graph node edits",
            Kind::Comments => "passage comments",
            Kind::Note => "recording notes",
            Kind::Session => "agent session text",
            Kind::Thread => "thread text or attachments",
            Kind::Message => "message edits",
            Kind::Attachments => "unsent attachments",
            Kind::Transcript => "transcript edits",
            Kind::Recording => "recording details",
            Kind::Approval => "approval edits",
        })
        .collect()
}

/// Window `label` is gone. Its texts stay on the disk but for those it said were saved
/// or discarded, and are offered again.
#[cfg(desktop)]
pub(crate) fn gone(label: &str) {
    if let Some(page) = pages().remove(label) {
        let_go(vec![page.number]);
    }
}

/// What the windows named hold together: `None` while one that a person writes in has not
/// reported yet, or the kept texts were not read.
#[allow(dead_code)] // `keeper-cli`'s close check asks (cli/safe-to-close).
pub(crate) fn totals<'a>(labels: impl Iterator<Item = &'a str>) -> Option<Totals> {
    let waiting_files = kept_texts::waiting()?;
    let pages = pages();
    let none = Totals {
        files: 0,
        drafts: 0,
        waiting_files,
    };
    labels
        .filter(|label| is_written_in(label))
        .try_fold(none, |all, label| {
            let edits = pages.get(label)?.edits.as_ref()?;
            Some(Totals {
                files: all.files.checked_add(edits.files)?,
                drafts: all.drafts.checked_add(edits.drafts)?,
                ..all
            })
        })
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;
    use crate::authors::UNKNOWN;

    fn report(page: u32, seq: u32, files: u32, kinds: &[Kind]) -> EditReport {
        EditReport {
            page,
            seq,
            turn: UNKNOWN,
            files,
            kinds: kinds.iter().copied().collect(),
            ..EditReport::default()
        }
    }

    fn files(label: &str) -> Option<u32> {
        let pages = pages();
        let edits = pages.get(label)?.edits.as_ref()?;
        Some(edits.files)
    }

    fn open(label: &str) -> u32 {
        opened(label, Box::new(|_| true)).0
    }

    /// Side by side the reports of one page arrive in any order: the last one said
    /// stands, whichever comes last.
    #[test]
    fn a_report_that_was_overtaken_changes_nothing() {
        let page = open("journey-00000000000000a1");
        let label = "journey-00000000000000a1";
        assert_eq!(files(label), None, "unknown, not empty");
        counted(label, &report(page, 2, 2, &[]));
        counted(label, &report(page, 1, 1, &[]));
        assert_eq!(files(label), Some(2));
        counted(label, &report(page, 3, 0, &[]));
        assert_eq!(files(label), Some(0));
    }

    #[test]
    fn a_page_that_is_no_more_neither_counts_nor_comes_back() {
        let label = "journey-00000000000000a2";
        let before = open(label);
        counted(label, &report(before, 7, 1, &[Kind::Comments]));
        let after = open(label);
        assert_eq!(files(label), None, "loaded again it has not reported");
        counted(label, &report(before, 8, 1, &[]));
        assert_eq!(files(label), None);
        counted(label, &report(after, 1, 3, &[]));
        assert_eq!(files(label), Some(3));
        pages().remove(label);
        counted(label, &report(after, 2, 3, &[]));
        assert_eq!(files(label), None);
        assert!(!pages().contains_key(label));
    }

    #[tokio::test]
    async fn a_stop_waits_for_every_page_and_not_for_ever() {
        let [quick, gone] = ["journey-00000000000000a3", "journey-00000000000000a4"];
        let page = open(quick);
        pages().insert(
            gone.to_owned(),
            Page {
                number: 0,
                seq: 0,
                edits: None,
                told: 0,
                all: true,
                hears: Box::new(|_| false),
            },
        );
        let waits = tokio::spawn(all_written(u32::MAX, Duration::from_secs(20)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waits.is_finished());
        assert!(!pages().contains_key(gone), "its page is no more");
        told(quick, page + 1, u32::MAX, true);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waits.is_finished(),
            "another page's word is not this one's"
        );
        told(quick, page, u32::MAX, true);
        tokio::time::timeout(Duration::from_secs(5), waits)
            .await
            .expect("all said so")
            .expect("ran");
        let before = std::time::Instant::now();
        let silent = open("journey-00000000000000a5");
        all_written(u32::MAX, Duration::from_millis(200)).await;
        assert!(before.elapsed() < Duration::from_secs(5), "{silent}");
        pages().remove("journey-00000000000000a5");
    }

    /// A window that says nothing, or that some of its writes were refused, may hold
    /// something: a quit asks. One that nobody writes files in is asked about only where
    /// it says so.
    #[test]
    fn a_quit_asks_where_a_window_does_not_know_that_all_is_written() {
        let label = "journey-00000000000000a6".to_owned();
        let asks = || unsure(5, [&label].into_iter());
        assert!(asks(), "it never opened itself");
        let page = open(&label);
        counted(&label, &report(page, 1, 0, &[]));
        assert!(asks(), "it did not answer");
        told(&label, page, 5, false);
        assert!(asks(), "something was refused");
        told(&label, page, 5, true);
        assert!(!asks());
        let again = open(&label);
        told(&label, again, 5, true);
        assert!(asks(), "it did not say what it holds");
        pages().remove(&label);
        let other = "voice".to_owned();
        assert!(!unsure(5, [&other].into_iter()));
    }

    #[test]
    fn the_person_reads_why_a_text_is_not_kept() {
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert!(not_kept(&full).contains("disk is full"));
        assert!(not_kept(&full).contains("Save the file"));
    }

    #[test]
    fn every_window_is_let_go_as_it_is_destroyed() {
        let source = include_str!("lib.rs");
        let (_, handler) = source
            .split_once(".on_window_event(|window, event|")
            .expect("window events");
        let (_, destroyed) = handler
            .split_once("if matches!(event, WindowEvent::Destroyed) {")
            .expect("all windows");
        let (body, _) = destroyed.split_once('}').expect("end");
        assert!(body.contains("close_work::gone(window.label());"));
    }
}
