//! What closing keeper costs a person now, window by window: the one list that the quit
//! question, a stop by the system and `keeper-cli`'s close check go by.
//!
//! A page opens itself ([`window_edits_open`]), reports whenever something changes
//! ([`window_report_edits`]) and is told on its channel what happens to keeper
//! ([`EditsWordVm`]). Rust names the window, from the webview, and gives the page its
//! number: a report of a page that is no more, or one that a newer has overtaken,
//! changes nothing here. Until its first report a window is unknown, not empty.
//!
//! `keeper-cli`'s close check asks every page anew ([`totals`]): what a page reports is what
//! the quit question names, and not all that this disk has not got at one moment.
//!
//! Counts and kinds alone are asked for by others. The texts a report brings go to
//! [`crate::kept_texts`] and no further.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_core::vm::{IpcError, IpcErrorCode, VoiceStateVm};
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
    Rules,
    Room,
    Dictation,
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
    /// What the quit question names of it. How much it is a page says only when it is asked.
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

/// One unsaved text that could not be written to disk during a report or flush.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FailedDraftVm {
    pub id: String,
    pub name: String,
    pub reason: String,
}

/// Confirmation returned by `window_report_edits` once the disk has answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReportEditsVm {
    pub confirmed_ids: Vec<String>,
    pub failed: Vec<FailedDraftVm>,
    pub removal_error: Option<String>,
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
    // keeper is about to lock: rescue every unsaved draft to this device's draft
    // store (without writing to drive files) and confirm with [`window_edits_told`].
    #[cfg_attr(not(desktop), allow(dead_code))]
    Locking {
        page: u32,
        token: u32,
    },
    // What waits for whoever works here is another now, or they are: look again. Whose turn
    // it is the page knows from this word alone, whatever becomes of its look.
    Look {
        turn: Turn,
    },
    // Say at once with these two, and write nothing for it, what this page has that is not
    // safe on this disk ([`window_edits_counted`]).
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    Count {
        page: u32,
        token: u32,
    },
}

/// Why pages are asked to flush unsaved drafts.
#[cfg(desktop)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlushPurpose {
    Quit,
    #[allow(dead_code)] // Used by Story 2.6 via quitting::flush_for_lock.
    Lock,
}

/// Outcome of flushing every open window and settling `unsaved-files/` before
/// quitting or locking (E01-REQ-23, E01-REQ-24; reused by Story 2.6 lock).
#[cfg(desktop)]
#[allow(dead_code)] // Fields read by Story 2.6 before hiding windows on lock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FlushReport {
    /// `true` only when every writing window (including any opened mid-flush)
    /// confirmed all drafts saved, no draft failed to write, companion flush completed,
    /// and settling `unsaved-files/` succeeded with zero write failures.
    pub confirmed: bool,
    /// Deduplicated ids of drafts durably confirmed on disk during this flush.
    pub confirmed_ids: Vec<String>,
    /// Structured per-draft failures (distinguished by `id`, never collapsed by name).
    pub failed: Vec<FailedDraftVm>,
    /// Labels of writing windows that did not confirm in time or reported unknown edits.
    pub unanswered_windows: Vec<String>,
}

type Hears = Box<dyn Fn(EditsWordVm) -> bool + Send>;

/// What a page has at the moment it was asked with `token`, in the turn it then was.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
#[derive(Clone, Copy)]
struct Counted {
    token: u32,
    turn: Turn,
    files: u32,
    drafts: u32,
}

struct Page {
    number: u32,
    seq: u32,
    /// What it reported last, in this turn.
    #[cfg_attr(not(desktop), allow(dead_code))]
    edits: Option<BTreeSet<Kind>>,
    /// Its last answer to [`EditsWordVm::Count`].
    counted: Option<Counted>,
    /// Last flush token sent to this page (so newly opened pages mid-flush receive it too).
    #[cfg_attr(not(desktop), allow(dead_code))]
    sent: u32,
    /// Last flush token this page answered, the turn its answer belonged to, whether every
    /// draft succeeded, confirmed draft ids, and structured per-draft failures.
    told: u32,
    #[cfg_attr(not(desktop), allow(dead_code))]
    told_turn: Turn,
    all: bool,
    #[cfg_attr(not(desktop), allow(dead_code))]
    confirmed_ids: Vec<String>,
    #[cfg_attr(not(desktop), allow(dead_code))]
    failed: Vec<FailedDraftVm>,
    hears: Hears,
}

/// What the windows hold that is not safe on this disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Totals {
    pub files: u32,
    pub drafts: u32,
}

struct CloseState {
    pages: BTreeMap<String, Page>,
    /// Labels of desktop windows whose renderer process terminated unexpectedly
    /// (e.g. WebKitGTK `web-process-terminated` with a non-API reason).
    ///
    /// The boolean tracks `awaiting_reload`: while `true`, no post-termination
    /// reload has begun yet, so an in-flight `window_edits_open` queued from the
    /// dead renderer cannot clear dead state or install a zombie `Page`. Calling
    /// [`renderer_reloading`] flips it to `false` once a reload begins so the
    /// fresh page's [`opened`] clears the entry and restores normal tracking.
    #[cfg_attr(not(desktop), allow(dead_code))]
    dead_renderers: BTreeMap<String, bool>,
}

impl CloseState {
    const fn new() -> Self {
        Self {
            pages: BTreeMap::new(),
            dead_renderers: BTreeMap::new(),
        }
    }
}

static STATE: Mutex<CloseState> = Mutex::new(CloseState::new());
static NUMBERS: AtomicU32 = AtomicU32::new(0);
/// The question every page was asked last.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
static QUESTIONS: AtomicU32 = AtomicU32::new(0);
/// A page answered it, or is no more.
static ANSWERED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, CloseState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whoever works here is known, or is another one now. In another turn the windows are
/// unknown until they report again: what they said was the last one's work.
pub(crate) fn works_here(data_dir: &std::path::Path, who: Who) {
    let change = {
        // One step: a window's first report of the new turn finds its old counts gone.
        let mut guard = state();
        let change = kept_texts::works_here(who.clone());
        if change == Change::Another {
            for page in guard.pages.values_mut() {
                page.edits = None;
                page.confirmed_ids.clear();
                page.failed.clear();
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
    say_to(|_| true, word);
}

/// [`say`] to the windows of these labels.
fn say_to(whom: impl Fn(&str) -> bool, word: impl Fn(&Page) -> EditsWordVm) {
    let mut gone = Vec::new();
    state().pages.retain(|label, page| {
        let hears = !whom(label) || (page.hears)(word(page));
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

/// Send `purpose` with `token` to every page that has not been sent `token` yet.
#[cfg(desktop)]
fn say_flush_pending(purpose: FlushPurpose, token: u32) {
    let mut gone = Vec::new();
    state().pages.retain(|_, page| {
        if page.sent >= token {
            return true;
        }
        page.sent = token;
        let word = match purpose {
            FlushPurpose::Quit => EditsWordVm::Quitting {
                page: page.number,
                token,
            },
            FlushPurpose::Lock => EditsWordVm::Locking {
                page: page.number,
                token,
            },
        };
        let hears = (page.hears)(word);
        if !hears {
            gone.push(page.number);
        }
        hears
    });
    if !gone.is_empty() {
        let_go(gone);
    }
}

/// The number of the new page, and that of the one before it in this window.
fn opened(label: &str, hears: Hears) -> (u32, Option<u32>) {
    let number = NUMBERS.fetch_add(1, Ordering::Relaxed) + 1;
    let page = Page {
        number,
        seq: 0,
        edits: None,
        counted: None,
        sent: 0,
        told: 0,
        told_turn: kept_texts::turn(),
        all: true,
        confirmed_ids: Vec::new(),
        failed: Vec::new(),
        hears,
    };
    let mut guard = state();
    if guard.dead_renderers.get(label) == Some(&true) {
        // An in-flight `window_edits_open` queued from a dead renderer before any
        // reload started must not clear dead state or install a zombie page.
        return (number, None);
    }
    guard.dead_renderers.remove(label);
    let before = guard.pages.insert(label.to_owned(), page);
    (number, before.map(|page| page.number))
}

fn is_current(label: &str, number: u32) -> bool {
    state()
        .pages
        .get(label)
        .is_some_and(|page| page.number == number)
}

fn counted(label: &str, report: &EditReport) {
    let mut guard = state();
    let Some(page) = guard
        .pages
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
        page.edits = Some(report.kinds.clone());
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

fn why_kind(kind: std::io::ErrorKind) -> &'static str {
    match kind {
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

fn why(error: &std::io::Error) -> &'static str {
    why_kind(error.kind())
}

fn not_kept(error: &std::io::Error) -> String {
    let why = why(error);
    format!("keeper cannot keep your unsaved text on this computer: {why}. Save the file, or copy your text.")
}

fn not_deleted_kind(kind: std::io::ErrorKind) -> String {
    let why = why_kind(kind);
    format!("keeper cannot delete the copy it kept of a text you saved or discarded: {why}. It may be offered to you again.")
}

fn not_deleted(error: &std::io::Error) -> String {
    not_deleted_kind(error.kind())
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

/// What the page of the window that asks holds. Answers with per-text durable
/// confirmation and any named failures once the disk has answered.
#[tauri::command]
pub async fn window_report_edits(
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
    report: EditReport,
) -> Result<ReportEditsVm, IpcError> {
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
        return Ok(ReportEditsVm {
            confirmed_ids: Vec::new(),
            failed: Vec::new(),
            removal_error: None,
        });
    }
    let failed = if texts.is_empty() {
        not_deleted
    } else {
        not_kept
    };
    // From here on and not only once the disk is asked: those before may hold it up.
    let under_way = kept_texts::UnderWay::of(page);
    let given = on_the_disk(&state, failed, move |dir| {
        let still = || is_current(&label, page);
        let took = kept_texts::take(&dir, &under_way, still, turn, texts, ended, &loose);
        drop(under_way);
        let Ok(taken) = took else {
            return Ok(Err(NeverGiven));
        };
        let (too, refused) = kept_texts::refuse(&dir, page, turn, refused);
        // Broadcast only when what other windows are offered actually changed, never on a
        // repeated retry of the same failing report.
        if taken.offered_changed || too {
            say_to_look();
        }
        let removal_kind = taken
            .write
            .failed_removals
            .first()
            .copied()
            .or_else(|| refused.err().map(|error| error.kind()));
        let removal_error = removal_kind.map(not_deleted_kind);
        let failed: Vec<FailedDraftVm> = taken
            .write
            .failed_writes
            .into_iter()
            .map(|item| FailedDraftVm {
                id: item.id,
                name: item.name,
                reason: why_kind(item.kind).to_owned(),
            })
            .collect();
        if !failed.is_empty() || removal_error.is_some() {
            tracing::error!(
                failed_writes = failed.len(),
                removal_failed = removal_error.is_some(),
                "the disk did not take all of the kept texts"
            );
        }
        Ok(Ok(ReportEditsVm {
            confirmed_ids: taken.write.confirmed_ids,
            failed,
            removal_error,
        }))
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

/// The page has written what waited when it was told `token`: `all` of it, the confirmed
/// draft ids, any structured per-draft failures (`failed`), and the `turn` those failure
/// titles belonged to (rejecting late old-turn titles after a turn switch).
#[tauri::command]
pub fn window_edits_told(
    webview: tauri::Webview,
    page: u32,
    token: u32,
    all: bool,
    confirmed_ids: Option<Vec<String>>,
    failed: Option<Vec<FailedDraftVm>>,
    turn: Option<Turn>,
) {
    told(
        webview.label(),
        page,
        token,
        all,
        confirmed_ids.unwrap_or_default(),
        failed.unwrap_or_default(),
        turn,
    );
}

/// What the page has at this moment that is not safe on this disk: its answer to
/// [`EditsWordVm::Count`], in the `turn` it is.
#[tauri::command]
pub fn window_edits_counted(
    webview: tauri::Webview,
    page: u32,
    token: u32,
    turn: Turn,
    files: u32,
    drafts: u32,
) {
    answered(
        webview.label(),
        page,
        Counted {
            token,
            turn,
            files,
            drafts,
        },
    );
}

fn answered(label: &str, number: u32, now: Counted) {
    let mut guard = state();
    if let Some(page) = guard
        .pages
        .get_mut(label)
        .filter(|page| page.number == number)
    {
        if page.counted.is_none_or(|last| last.token < now.token) {
            page.counted = Some(now);
        }
    }
    ANSWERED.notify_all();
}

fn told(
    label: &str,
    number: u32,
    token: u32,
    all: bool,
    confirmed_ids: Vec<String>,
    failed: Vec<FailedDraftVm>,
    turn: Option<Turn>,
) {
    let mut guard = state();
    let current_turn = kept_texts::turn();
    let report_turn = turn.unwrap_or(current_turn);
    if let Some(page) = guard
        .pages
        .get_mut(label)
        .filter(|page| page.number == number)
    {
        if token >= page.told {
            page.told = token;
            page.told_turn = report_turn;
            if report_turn == current_turn {
                page.all = all && failed.is_empty();
                page.confirmed_ids = confirmed_ids;
                page.failed = failed;
            } else {
                // Late ACK from an earlier turn: never store the previous person's draft
                // titles, and do not mark the flush confirmed.
                page.all = false;
                page.confirmed_ids.clear();
                page.failed.clear();
            }
        }
    }
}

/// Tell every page to flush (`purpose`) and wait until each (including any page that opens
/// mid-flush) has confirmed, up to `deadline`.
#[cfg(desktop)]
pub(crate) async fn wait_all_written_until(
    purpose: FlushPurpose,
    token: u32,
    deadline: tokio::time::Instant,
) {
    say_flush_pending(purpose, token);
    let written = async {
        loop {
            say_flush_pending(purpose, token);
            if state().pages.values().all(|page| page.told >= token) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    if tokio::time::timeout_at(deadline, written).await.is_err() {
        tracing::warn!("a window did not say in time that all it had is written");
    }
}

/// Tell every page that keeper ends, and wait until each has written what it had, for so
/// long at most. A page that is gone, or never opened itself, is waited for by nobody.
#[cfg(desktop)]
pub(crate) async fn all_written(token: u32, within: Duration) {
    wait_all_written_until(
        FlushPurpose::Quit,
        token,
        tokio::time::Instant::now() + within,
    )
    .await;
}

/// Human-readable names of drafts that open windows reported as failing to save for `token`
/// in `turn`. Never returns failure titles from an earlier turn.
#[cfg(desktop)]
pub(crate) fn failed_drafts_for<'a>(
    token: u32,
    turn: Turn,
    labels: impl Iterator<Item = &'a String>,
) -> Vec<String> {
    let guard = state();
    if kept_texts::turn() != turn {
        return Vec::new();
    }
    let mut seen_ids = BTreeSet::new();
    let mut names = Vec::new();
    for label in labels {
        if let Some(page) = guard
            .pages
            .get(label)
            .filter(|page| page.told == token && page.told_turn == turn)
        {
            for item in &page.failed {
                if seen_ids.insert(item.id.clone()) {
                    names.push(item.name.clone());
                }
            }
        }
    }
    names
}

#[cfg(desktop)]
#[allow(dead_code)] // Reused by Story 2.6 via quitting::flush_for_lock.
fn collect_flush_report(
    token: u32,
    flush_turn: Turn,
    labels: &BTreeSet<String>,
    settled: std::io::Result<(usize, kept_texts::WriteReport)>,
) -> FlushReport {
    let mut confirmed_ids = Vec::new();
    let mut failed: Vec<FailedDraftVm> = Vec::new();
    let mut failed_ids = BTreeSet::new();
    let mut unanswered_windows = Vec::new();
    let mut turn_unchanged = true;
    {
        let guard = state();
        let current_turn = kept_texts::turn();
        if current_turn != flush_turn {
            turn_unchanged = false;
        }
        for label in labels {
            match guard.pages.get(label) {
                Some(page) if page.told == token => {
                    if page.told_turn == current_turn && turn_unchanged {
                        for id in &page.confirmed_ids {
                            if !confirmed_ids.contains(id) {
                                confirmed_ids.push(id.clone());
                            }
                        }
                        for item in &page.failed {
                            if failed_ids.insert(item.id.clone()) {
                                failed.push(item.clone());
                            }
                        }
                        if (!page.all && page.failed.is_empty()) || page.edits.is_none() {
                            unanswered_windows.push(label.clone());
                        }
                    } else {
                        // A turn switch or stale-turn ACK invalidates confirmation without
                        // carrying the earlier person's draft titles into `failed`.
                        unanswered_windows.push(label.clone());
                    }
                }
                _ if is_written_in(label) => {
                    unanswered_windows.push(label.clone());
                }
                _ => {}
            }
        }
    }
    let settled_ok = match settled {
        Ok((_, report)) => {
            if turn_unchanged {
                for id in report.confirmed_ids {
                    if !confirmed_ids.contains(&id) {
                        confirmed_ids.push(id);
                    }
                }
            }
            let ok = report.failed_writes.is_empty()
                && report.failed_removals.is_empty()
                && !report.any_other_failed;
            if turn_unchanged {
                for item in report.failed_writes {
                    if failed_ids.insert(item.id.clone()) {
                        failed.push(FailedDraftVm {
                            id: item.id,
                            name: item.name,
                            reason: why_kind(item.kind).to_owned(),
                        });
                    }
                }
            }
            ok
        }
        Err(error) => {
            tracing::error!(%error, "settling unsaved-files failed during flush");
            false
        }
    };
    confirmed_ids.retain(|id| !failed_ids.contains(id));
    let confirmed =
        turn_unchanged && failed.is_empty() && unanswered_windows.is_empty() && settled_ok;
    FlushReport {
        confirmed,
        confirmed_ids,
        failed,
        unanswered_windows,
    }
}

/// Broadcast `purpose` (`Quit` or `Lock`) to every open page (including any opened mid-flush),
/// wait until `deadline`, settle `unsaved-files/` within the remaining time before `deadline`
/// (failing closed when `data_dir` is unavailable or times out), and return the structured
/// [`FlushReport`].
#[cfg(desktop)]
#[allow(dead_code)] // Reused by Story 2.6 via quitting::flush_for_lock.
pub(crate) async fn flush_all(
    purpose: FlushPurpose,
    initial_labels: Vec<String>,
    current_labels: impl Fn() -> Vec<String>,
    token: u32,
    deadline: tokio::time::Instant,
    data_dir: Result<PathBuf, String>,
) -> FlushReport {
    let flush_turn = kept_texts::turn();
    wait_all_written_until(purpose, token, deadline).await;
    // Catch any writing window opened while we waited; if time remains, give it a pass too.
    let mut all_labels: BTreeSet<String> = initial_labels.into_iter().collect();
    all_labels.extend(current_labels());
    {
        let guard = state();
        all_labels.extend(guard.pages.keys().cloned());
    }
    let has_new_unanswered = {
        let guard = state();
        all_labels
            .iter()
            .any(|label| guard.pages.get(label).is_some_and(|page| page.told < token))
    };
    if has_new_unanswered && tokio::time::Instant::now() < deadline {
        wait_all_written_until(purpose, token, deadline).await;
        all_labels.extend(current_labels());
        all_labels.extend(state().pages.keys().cloned());
    }
    let settled = match data_dir {
        Err(why) => Err(std::io::Error::other(why)),
        Ok(dir) => {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "settling unsaved-files timed out",
                ))
            } else {
                match tokio::time::timeout_at(
                    deadline,
                    tauri::async_runtime::spawn_blocking(move || kept_texts::settle_detailed(&dir)),
                )
                .await
                {
                    Ok(Ok(done)) => done,
                    Ok(Err(error)) => Err(std::io::Error::other(error)),
                    Err(_) => Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "settling unsaved-files timed out",
                    )),
                }
            }
        }
    };
    // Final re-scan of open windows AFTER `settle_detailed` so a window that opened while
    // settling disk state never escapes confirmation.
    all_labels.extend(current_labels());
    all_labels.extend(state().pages.keys().cloned());
    collect_flush_report(token, flush_turn, &all_labels, settled)
}

/// Final post-companion re-scan of currently open windows and active turn for `token`:
/// if the turn changed while waiting for companion, clears already-collected `confirmed_ids`
/// and `failed` titles and invalidates `confirmed`; also records any writing window that
/// opened while companion or settle was still running and never answered `token` in `flush_turn`.
#[cfg(desktop)]
#[allow(dead_code)] // Reused by Story 2.6 via quitting::flush_for_lock.
pub(crate) fn recheck_open_windows(
    report: &mut FlushReport,
    token: u32,
    flush_turn: Turn,
    open_labels: &[String],
) {
    let guard = state();
    if kept_texts::turn() != flush_turn {
        report.confirmed = false;
        report.confirmed_ids.clear();
        report.failed.clear();
    }
    let mut labels: BTreeSet<String> = open_labels.iter().cloned().collect();
    labels.extend(guard.pages.keys().cloned());
    for label in labels {
        let unanswered = match guard.pages.get(&label) {
            Some(page) if page.told == token && page.told_turn == flush_turn => {
                (!page.all && page.failed.is_empty()) || page.edits.is_none()
            }
            Some(_) => true,
            None => is_written_in(&label),
        };
        if unanswered {
            report.confirmed = false;
            if !report.unanswered_windows.contains(&label) {
                report.unanswered_windows.push(label);
            }
        }
    }
}

/// Whether a person may write in this window. In the voice pill, the window that unlocks and
/// the pages that are printed nobody can; any other is asked, one of a new kind too.
fn is_written_in(label: &str) -> bool {
    !matches!(label, "voice" | "unlock") && !label.starts_with("print-")
}

/// Whether one of the windows named did not say what it holds, or not that all of it was
/// written when it was told `token`: it may hold something, and a person is asked. So they are
/// for what the disk refused of a window that is gone, or has not answered for.
#[cfg(desktop)]
pub(crate) fn unsure<'a>(token: u32, mut labels: impl Iterator<Item = &'a String>) -> bool {
    let guard = state();
    is_left_under_way(&guard.pages)
        || refused_of_closed(&guard.pages) > 0
        || labels.any(|label| match guard.pages.get(label) {
            Some(page) if page.told == token => !page.all || page.edits.is_none(),
            Some(_) => true,
            None => !guard.dead_renderers.contains_key(label) && is_written_in(label),
        })
}

/// Whether the disk has not said yet what it does with the texts of a window that is gone.
#[cfg_attr(not(desktop), allow(dead_code))]
fn is_left_under_way(pages: &BTreeMap<String, Page>) -> bool {
    kept_texts::is_left_under_way(|page| pages.values().any(|open| open.number == page))
}

/// How many texts the disk refused whose window is gone. What it refused of the others they
/// say themselves.
#[cfg_attr(not(desktop), allow(dead_code))]
fn refused_of_closed(pages: &BTreeMap<String, Page>) -> u32 {
    kept_texts::refused(|page| pages.values().any(|open| open.number == page))
}

/// What a person would lose, in words for the quit question.
#[cfg(desktop)]
pub(crate) fn at_risk() -> Vec<&'static str> {
    let is_dictated = is_dictated(&crate::voice_ipc::voice_snapshot());
    let guard = state();
    let edits = guard.pages.values().filter_map(|page| page.edits.as_ref());
    named(edits.flatten().copied().collect(), is_dictated)
}

/// `kinds` in words, and that somebody dictates, whichever of the two ways, once.
#[cfg(desktop)]
fn named(mut kinds: BTreeSet<Kind>, is_dictated: bool) -> Vec<&'static str> {
    if is_dictated {
        kinds.insert(Kind::Dictation);
    }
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
            Kind::Approval => "changes to messages waiting for approval",
            Kind::Rules => "rules for agents",
            Kind::Room => "a new room",
            Kind::Dictation => "a dictation that is not text yet",
        })
        .collect()
}

/// Whether somebody speaks to keeper and their words are not text yet, or stand nowhere but
/// in memory. That the microphone waits for its phrase is no dictation.
#[cfg_attr(not(desktop), allow(dead_code))]
fn is_dictated(voice: &VoiceStateVm) -> bool {
    matches!(
        voice,
        VoiceStateVm::Listening { .. } | VoiceStateVm::Heard { .. }
    )
}

/// Window `label` is gone. Its texts stay on the disk but for those it said were saved
/// or discarded, and are offered again.
#[cfg(desktop)]
pub(crate) fn gone(label: &str) {
    let page = {
        let mut guard = state();
        guard.dead_renderers.remove(label);
        guard.pages.remove(label)
    };
    ANSWERED.notify_all();
    if let Some(page) = page {
        let_go(vec![page.number]);
    }
}

/// Window `label`'s web renderer process terminated unexpectedly (e.g. WebKitGTK
/// `web-process-terminated` with a non-API reason). Removes its stale page and
/// marks the window as dead (with `awaiting_reload = true`) until a reload begins
/// ([`renderer_reloading`]) and registers a new page ([`opened`]), or the window
/// itself is destroyed ([`gone`]). Quit no longer stalls or blocks on the dead
/// renderer while on-disk kept texts remain intact; `flush_for_lock` remains
/// fail-closed for unconfirmed drafts.
#[cfg(desktop)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn renderer_terminated(label: &str) {
    let page = {
        let mut guard = state();
        guard.dead_renderers.insert(label.to_owned(), true);
        guard.pages.remove(label)
    };
    ANSWERED.notify_all();
    if let Some(page) = page {
        let_go(vec![page.number]);
    }
}

/// A post-termination reload or fresh navigation has begun for `label`, allowing
/// the reloaded page's [`opened`] call to clear dead-renderer state.
#[cfg(desktop)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn renderer_reloading(label: &str) {
    let mut guard = state();
    if let Some(awaiting_reload) = guard.dead_renderers.get_mut(label) {
        *awaiting_reload = false;
    }
}

/// What the windows named have at this moment that is not safe on this disk, and what it refused
/// of windows that are gone. Every page is asked now and says it itself: `None` where one that a
/// person writes in does not within `within`, where the disk has not answered yet for one that is
/// gone, or keeper does not know yet who works here.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub(crate) fn totals<'a>(
    labels: impl Iterator<Item = &'a str>,
    within: Duration,
) -> Option<Totals> {
    let by = Instant::now() + within;
    // Behind the lock a window without a page shows the lock page alone: nothing can be
    // written there, and what was is on the disk. A window whose renderer died likewise
    // has no live page to query.
    let locked = crate::window_lock::is_locked();
    let labels: Vec<_> = {
        let guard = state();
        labels
            .filter(|label| {
                is_written_in(label)
                    && !guard.dead_renderers.contains_key(*label)
                    && !(locked && !guard.pages.contains_key(*label))
            })
            .collect()
    };
    // Behind the lock no page may say anything; before it, nobody is there yet to read the
    // kept texts for.
    let is_known = if locked {
        labels.is_empty()
    } else {
        kept_texts::waiting().is_some()
    };
    if !is_known {
        return None;
    }
    let is_dictated = is_dictated(&crate::voice_ipc::voice_snapshot());
    let token = QUESTIONS.fetch_add(1, Ordering::Relaxed) + 1;
    say_to(
        |label| labels.contains(&label),
        |page| EditsWordVm::Count {
            page: page.number,
            token,
        },
    );
    let waits = |guard: &mut CloseState| {
        // One that is no more answers nothing: that is known at once.
        labels.iter().all(|label| guard.pages.contains_key(*label))
            && labels.iter().any(|label| {
                let page = guard.pages.get(*label);
                page.is_some_and(|page| page.counted.is_none_or(|now| now.token < token))
            })
    };
    let left = by.saturating_duration_since(Instant::now());
    let (guard, _) = ANSWERED
        .wait_timeout_while(state(), left, waits)
        .unwrap_or_else(PoisonError::into_inner);
    // Before what it refused: a write that ends in between stands there by then.
    if is_left_under_way(&guard.pages) {
        return None;
    }
    let turn = kept_texts::turn();
    let none = Totals {
        files: refused_of_closed(&guard.pages),
        drafts: u32::from(is_dictated),
    };
    labels.into_iter().try_fold(none, |all, label| {
        let now = guard.pages.get(label)?.counted?;
        // Somebody else came to work here since: what was said is not of now.
        if now.token < token || now.turn != turn {
            return None;
        }
        Some(Totals {
            files: all.files.checked_add(now.files)?,
            drafts: all.drafts.checked_add(now.drafts)?,
        })
    })
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    fn report(page: u32, seq: u32, kinds: &[Kind]) -> EditReport {
        EditReport {
            page,
            seq,
            turn: kept_texts::turn(),
            kinds: kinds.iter().copied().collect(),
            ..EditReport::default()
        }
    }

    fn reported(label: &str) -> Option<Vec<Kind>> {
        let guard = state();
        let kinds = guard.pages.get(label)?.edits.as_ref()?;
        Some(kinds.iter().copied().collect())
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
        assert_eq!(reported(label), None, "unknown, not empty");
        counted(label, &report(page, 2, &[Kind::File]));
        counted(label, &report(page, 1, &[Kind::Page]));
        assert_eq!(reported(label), Some(vec![Kind::File]));
        counted(label, &report(page, 3, &[]));
        assert_eq!(reported(label), Some(vec![]));
    }

    #[test]
    fn a_page_that_is_no_more_neither_counts_nor_comes_back() {
        let label = "journey-00000000000000a2";
        let before = open(label);
        counted(label, &report(before, 7, &[Kind::Comments]));
        let after = open(label);
        assert_eq!(reported(label), None, "loaded again it has not reported");
        counted(label, &report(before, 8, &[]));
        assert_eq!(reported(label), None);
        counted(label, &report(after, 1, &[Kind::File]));
        assert_eq!(reported(label), Some(vec![Kind::File]));
        state().pages.remove(label);
        counted(label, &report(after, 2, &[]));
        assert_eq!(reported(label), None);
        assert!(!state().pages.contains_key(label));
    }

    #[tokio::test]
    async fn a_stop_waits_for_every_page_and_not_for_ever() {
        let [quick, gone] = ["journey-00000000000000a3", "journey-00000000000000a4"];
        let page = open(quick);
        state().pages.insert(
            gone.to_owned(),
            Page {
                number: 0,
                seq: 0,
                edits: None,
                counted: None,
                sent: 0,
                told: 0,
                told_turn: kept_texts::turn(),
                all: true,
                confirmed_ids: Vec::new(),
                failed: Vec::new(),
                hears: Box::new(|_| false),
            },
        );
        let waits = tokio::spawn(all_written(u32::MAX, Duration::from_secs(20)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waits.is_finished());
        assert!(!state().pages.contains_key(gone), "its page is no more");
        told(
            quick,
            page + 1,
            u32::MAX,
            true,
            Vec::new(),
            Vec::new(),
            None,
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waits.is_finished(),
            "another page's word is not this one's"
        );
        told(quick, page, u32::MAX, true, Vec::new(), Vec::new(), None);
        tokio::time::timeout(Duration::from_secs(5), waits)
            .await
            .expect("all said so")
            .expect("ran");
        let before = std::time::Instant::now();
        let silent = open("journey-00000000000000a5");
        all_written(u32::MAX, Duration::from_millis(200)).await;
        assert!(before.elapsed() < Duration::from_secs(5), "{silent}");
        state().pages.remove("journey-00000000000000a5");
    }

    /// A window that says nothing, or that some of its writes were refused, may hold
    /// something: a quit asks. One that nobody writes files in is asked about only where
    /// it says so.
    #[test]
    fn a_quit_asks_where_a_window_does_not_know_that_all_is_written() {
        let label = "journey-00000000000000a6".to_owned();
        let current_turn = kept_texts::turn();
        let asks = || unsure(5, [&label].into_iter());
        assert!(asks(), "it never opened itself");
        let page = open(&label);
        counted(&label, &report(page, 1, &[]));
        assert!(asks(), "it did not answer");
        told(&label, page, 5, false, Vec::new(), Vec::new(), None);
        assert!(asks(), "something was refused");
        told(
            &label,
            page,
            5,
            true,
            Vec::new(),
            vec![FailedDraftVm {
                id: "d-1".to_owned(),
                name: "Broken.md".to_owned(),
                reason: "this computer's disk is full".to_owned(),
            }],
            Some(current_turn),
        );
        assert!(asks(), "named failed drafts force unsure even if all=true");
        assert_eq!(
            failed_drafts_for(5, current_turn, [&label].into_iter()),
            vec!["Broken.md".to_owned()]
        );
        // Late ACK carrying an earlier turn's failure title is rejected without leaking titles.
        told(
            &label,
            page,
            6,
            false,
            Vec::new(),
            vec![FailedDraftVm {
                id: "d-old".to_owned(),
                name: "Previous Person Secret".to_owned(),
                reason: "disk full".to_owned(),
            }],
            Some(current_turn.wrapping_add(1)),
        );
        assert!(
            failed_drafts_for(6, current_turn, [&label].into_iter()).is_empty(),
            "stale-turn ACK must never expose earlier turn titles"
        );
        assert!(
            unsure(6, [&label].into_iter()),
            "stale-turn ACK must still keep unsure=true"
        );
        told(&label, page, 7, true, Vec::new(), Vec::new(), None);
        assert!(!unsure(7, [&label].into_iter()));
        let again = open(&label);
        told(&label, again, 7, true, Vec::new(), Vec::new(), None);
        assert!(
            unsure(7, [&label].into_iter()),
            "it did not say what it holds"
        );
        state().pages.remove(&label);
        let other = "voice".to_owned();
        assert!(!unsure(5, [&other].into_iter()));
    }

    /// Story 1.7 + Story 2.6 contract (Bloker 8 + Important 1): `flush_all(FlushPurpose::Lock, ...)`
    /// broadcasts `EditsWordVm::Locking`, carries structured `confirmed_ids` + `failed: Vec<FailedDraftVm>`
    /// (preserving two distinct drafts with the same name), fails closed when `data_dir` is missing,
    /// catches newly opened windows mid-flush, and shares one single deadline.
    #[tokio::test]
    async fn flush_for_lock_broadcasts_locking_and_reports_failures_and_timeouts() {
        use std::sync::Arc;

        let dir = tempfile::tempdir().expect("temp data dir");
        kept_texts::begin(dir.path());
        let ok_label = "journey-00000000000000b1".to_owned();
        let seen = Arc::new(Mutex::new(Vec::<EditsWordVm>::new()));
        let seen_clone = Arc::clone(&seen);
        let ok_page = opened(
            &ok_label,
            Box::new(move |word| {
                seen_clone
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(word);
                true
            }),
        )
        .0;
        counted(&ok_label, &report(ok_page, 1, &[]));

        // Case 1: Confirmed lock flush carries `confirmed_ids`.
        let token_ok = 9001;
        let label_for_task = ok_label.clone();
        let dir_path = dir.path().to_path_buf();
        let task = tokio::spawn(flush_all(
            FlushPurpose::Lock,
            vec![label_for_task.clone()],
            move || vec![label_for_task.clone()],
            token_ok,
            tokio::time::Instant::now() + Duration::from_secs(5),
            Ok(dir_path),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        told(
            &ok_label,
            ok_page,
            token_ok,
            true,
            vec!["draft-ok".to_owned()],
            Vec::new(),
            None,
        );
        let rep = task.await.expect("ran");
        assert!(rep.confirmed, "expected confirmed lock flush, got {rep:?}");
        assert_eq!(rep.confirmed_ids, vec!["draft-ok".to_owned()]);
        assert!(rep.failed.is_empty());
        assert!(rep.unanswered_windows.is_empty());
        assert!(
            seen.lock()
                .expect("seen")
                .iter()
                .any(|w| matches!(w, EditsWordVm::Locking { page, token } if *page == ok_page && *token == token_ok)),
            "lock flush must send EditsWordVm::Locking"
        );

        // Case 2: Two distinct failed drafts sharing the same name are BOTH preserved by id.
        let token_fail = 9002;
        let label_for_task = ok_label.clone();
        let dir_path = dir.path().to_path_buf();
        let task = tokio::spawn(flush_all(
            FlushPurpose::Lock,
            vec![label_for_task.clone()],
            move || vec![label_for_task.clone()],
            token_fail,
            tokio::time::Instant::now() + Duration::from_secs(5),
            Ok(dir_path),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let f1 = FailedDraftVm {
            id: "d-a".to_owned(),
            name: "Untitled".to_owned(),
            reason: "this computer's disk is full".to_owned(),
        };
        let f2 = FailedDraftVm {
            id: "d-b".to_owned(),
            name: "Untitled".to_owned(),
            reason: "this computer's disk is full".to_owned(),
        };
        told(
            &ok_label,
            ok_page,
            token_fail,
            false,
            vec!["draft-ok".to_owned()],
            vec![f1.clone(), f2.clone()],
            None,
        );
        let rep = task.await.expect("ran");
        assert!(!rep.confirmed);
        assert_eq!(rep.confirmed_ids, vec!["draft-ok".to_owned()]);
        assert_eq!(rep.failed, vec![f1, f2]);
        assert!(rep.unanswered_windows.is_empty());

        // Case 3: Missing data_dir fails closed (`confirmed == false`) even when windows answer ok.
        let token_nodir = 9003;
        let label_for_task = ok_label.clone();
        let task = tokio::spawn(flush_all(
            FlushPurpose::Lock,
            vec![label_for_task.clone()],
            move || vec![label_for_task.clone()],
            token_nodir,
            tokio::time::Instant::now() + Duration::from_secs(5),
            Err("no data directory".to_owned()),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        told(
            &ok_label,
            ok_page,
            token_nodir,
            true,
            Vec::new(),
            Vec::new(),
            None,
        );
        let rep = task.await.expect("ran");
        assert!(
            !rep.confirmed,
            "missing data_dir must fail closed during lock flush"
        );

        // Case 4: Newly opened writing window mid-flush that never answers fails closed.
        let silent_label = "journey-00000000000000b2".to_owned();
        let silent_page = open(&silent_label);
        counted(&silent_label, &report(silent_page, 1, &[]));
        let token_timeout = 9004;
        let initial = vec![ok_label.clone()];
        let both = vec![ok_label.clone(), silent_label.clone()];
        let dir_path = dir.path().to_path_buf();
        let task = tokio::spawn(flush_all(
            FlushPurpose::Lock,
            initial,
            move || both.clone(),
            token_timeout,
            tokio::time::Instant::now() + Duration::from_millis(100),
            Ok(dir_path),
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        told(
            &ok_label,
            ok_page,
            token_timeout,
            true,
            Vec::new(),
            Vec::new(),
            None,
        );
        let rep = task.await.expect("ran");
        assert!(!rep.confirmed);
        assert!(rep.unanswered_windows.contains(&silent_label));
        // Unregister `silent_label` before Case 5 so Case 5 settles promptly instead of timing out.
        state().pages.remove(&silent_label);

        // Case 5: Window appearing AFTER initial wait / during settle fails closed via final re-scan.
        let late_label = "journey-00000000000000b3".to_owned();
        let token_late = 9005;
        let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let polls_for_task = polls.clone();
        let ok_for_task = ok_label.clone();
        let late_for_task = late_label.clone();
        let dir_path = dir.path().to_path_buf();
        let task = tokio::spawn(flush_all(
            FlushPurpose::Lock,
            vec![ok_for_task.clone()],
            move || {
                // Only appear on the final post-settle re-scan (call #2+).
                if polls_for_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1 {
                    vec![ok_for_task.clone(), late_for_task.clone()]
                } else {
                    vec![ok_for_task.clone()]
                }
            },
            token_late,
            tokio::time::Instant::now() + Duration::from_secs(5),
            Ok(dir_path),
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        told(
            &ok_label,
            ok_page,
            token_late,
            true,
            Vec::new(),
            Vec::new(),
            None,
        );
        let rep = task.await.expect("ran");
        assert!(
            !rep.confirmed,
            "window opened during settle must fail closed on final re-scan"
        );
        assert!(rep.unanswered_windows.contains(&late_label));

        // Case 6: `recheck_open_windows` catches a window opened after `flush_all` while companion
        // was still waiting AND clears `failed` on a turn mismatch; `collect_flush_report` fails
        // closed on non-empty `failed_removals` or `any_other_failed`.
        let active_turn = kept_texts::turn();
        let mut fake_ok = FlushReport {
            confirmed: true,
            confirmed_ids: Vec::new(),
            failed: Vec::new(),
            unanswered_windows: Vec::new(),
        };
        recheck_open_windows(
            &mut fake_ok,
            token_late,
            active_turn,
            &[ok_label.clone(), late_label.clone()],
        );
        assert!(!fake_ok.confirmed);
        assert!(fake_ok.unanswered_windows.contains(&late_label));

        let mut stale_turn_report = FlushReport {
            confirmed: false,
            confirmed_ids: vec!["prev-id".to_owned()],
            failed: vec![FailedDraftVm {
                id: "prev-fail".to_owned(),
                name: "Previous Turn Title".to_owned(),
                reason: "disk full".to_owned(),
            }],
            unanswered_windows: Vec::new(),
        };
        recheck_open_windows(
            &mut stale_turn_report,
            token_late,
            active_turn.wrapping_add(1),
            std::slice::from_ref(&ok_label),
        );
        assert!(!stale_turn_report.confirmed);
        assert!(
            stale_turn_report.failed.is_empty(),
            "turn switch during companion wait must clear already-collected failed titles"
        );
        assert!(stale_turn_report.confirmed_ids.is_empty());

        let removal_failed = kept_texts::WriteReport {
            confirmed_ids: Vec::new(),
            failed_writes: Vec::new(),
            failed_removals: vec![std::io::ErrorKind::PermissionDenied],
            any_other_failed: false,
        };
        let rep_removal = collect_flush_report(
            token_late,
            active_turn,
            &BTreeSet::from([ok_label.clone()]),
            Ok((0, removal_failed)),
        );
        assert!(
            !rep_removal.confirmed,
            "failed_removals during settle must invalidate FlushReport::confirmed"
        );

        let other_turn_failed = kept_texts::WriteReport {
            confirmed_ids: Vec::new(),
            failed_writes: Vec::new(),
            failed_removals: Vec::new(),
            any_other_failed: true,
        };
        let rep_other = collect_flush_report(
            token_late,
            active_turn,
            &BTreeSet::from([ok_label.clone()]),
            Ok((0, other_turn_failed)),
        );
        assert!(
            !rep_other.confirmed,
            "other author/turn settle failure must invalidate FlushReport::confirmed without leaking titles"
        );
        assert!(rep_other.failed.is_empty());

        state().pages.remove(&ok_label);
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

    /// A page that says what it has, `held`, whenever it is asked, as `close-report.ts` does.
    fn answers(label: &'static str, held: impl Fn() -> (u32, u32) + Send + 'static) -> u32 {
        let hears = move |word| {
            if let EditsWordVm::Count { page, token } = word {
                let (files, drafts) = held();
                // Its answer comes on the windows' thread, later than the question.
                std::thread::spawn(move || {
                    let turn = kept_texts::turn();
                    answered(
                        label,
                        page,
                        Counted {
                            token,
                            turn,
                            files,
                            drafts,
                        },
                    );
                });
            }
            true
        };
        opened(label, Box::new(hears)).0
    }

    fn held(labels: &[&str], within: u64) -> Option<(u32, u32)> {
        totals(labels.iter().copied(), Duration::from_millis(within))
            .map(|held| (held.files, held.drafts))
    }

    /// `keeper-cli app safe-to-close`: every window is asked at that moment, one that does not
    /// say is unknown, and behind the lock page nothing can be written.
    #[test]
    fn safe_to_close_counts_the_texts_of_every_window() {
        use crate::window_lock::{set_locked, WindowLockReason};
        use std::sync::atomic::AtomicU32;
        use std::sync::Arc;
        let dir = tempfile::tempdir().expect("a folder");
        let [first, second] = ["main", "journey-00000000000000b1"];
        let both = || held(&[first, second, "voice"], 5_000);
        assert_eq!(both(), None);
        set_locked(true, Some(WindowLockReason::StartedLocked));
        assert_eq!(both(), Some((0, 0)), "only the lock page was there");
        set_locked(false, None);

        kept_texts::works_here(Who::Nobody);
        let typed = Arc::new(AtomicU32::new(2));
        let drafts = Arc::clone(&typed);
        let page = answers(first, move || (1, drafts.load(Ordering::SeqCst)));
        answers(second, || (0, 0));
        assert_eq!(both(), None, "the kept texts were not read");
        assert!(kept_texts::offered(dir.path(), page).unread.is_none());
        assert_eq!(both(), Some((1, 2)));
        typed.store(5, Ordering::SeqCst);
        assert_eq!(
            both(),
            Some((1, 5)),
            "as it is now, and not as it said before"
        );

        // What the page reported by itself is no answer: it may have changed since.
        let silent = open(second);
        counted(second, &report(silent, 1, &[]));
        assert_eq!(held(&[first, second], 100), None);
        answers(second, || (3, 0));
        assert_eq!(both(), Some((4, 5)));
        assert_eq!(held(&[first], 5_000), Some((1, 5)));

        set_locked(true, Some(WindowLockReason::StartedLocked));
        assert_eq!(both(), None, "a page behind the lock may say nothing");
        set_locked(false, None);

        state().pages.remove(first);
        let asked = Instant::now();
        assert_eq!(both(), None, "a window without a page");
        assert!(asked.elapsed() < Duration::from_secs(4), "and at once");
        state().pages.remove(second);
    }

    /// An answer of the person before, or to an earlier question, says nothing of now.
    #[test]
    fn safe_to_close_takes_no_answer_of_another_question_or_turn() {
        let dir = tempfile::tempdir().expect("a folder");
        kept_texts::works_here(Who::Nobody);
        let label = "journey-00000000000000b7";
        let late = |token_before: u32, turn_before: Turn| {
            let hears = move |word| {
                if let EditsWordVm::Count { page, token } = word {
                    std::thread::spawn(move || {
                        let now = Counted {
                            token: token - token_before,
                            turn: kept_texts::turn().wrapping_sub(turn_before),
                            files: 0,
                            drafts: 0,
                        };
                        answered(label, page, now);
                    });
                }
                true
            };
            opened(label, Box::new(hears)).0
        };
        let page = late(0, 0);
        assert!(kept_texts::offered(dir.path(), page).unread.is_none());
        assert_eq!(held(&[label], 5_000), Some((0, 0)));
        late(1, 0);
        assert_eq!(held(&[label], 100), None);
        late(0, 1);
        assert_eq!(held(&[label], 5_000), None);
        state().pages.remove(label);
    }

    /// The disk refuses a text, and its window is closed: it is in keeper's memory alone.
    #[cfg(unix)]
    #[test]
    fn safe_to_close_counts_what_the_disk_refused_of_a_window_that_is_gone() {
        let dir = tempfile::tempdir().expect("a folder");
        kept_texts::works_here(Who::Nobody);
        let label = "journey-00000000000000b8";
        let page = answers(label, || (0, 0));
        assert!(kept_texts::offered(dir.path(), page).unread.is_none());
        let typed = |version| KeptTextVm {
            id: "t-1".to_owned(),
            version,
            domain: "harbor".to_owned(),
            entry_id: "e-1".to_owned(),
            node_id: "n-1".to_owned(),
            name: "plan.md".to_owned(),
            text: "half a thought".to_owned(),
            base_text: String::new(),
            at: 0,
        };
        let turn = kept_texts::turn();
        let writes = |version| {
            let texts = vec![typed(version)];
            let way = kept_texts::UnderWay::of(page);
            let took = kept_texts::take(dir.path(), &way, || true, turn, texts, Vec::new(), &[]);
            took.map(|taken| taken.write.failed_writes.len())
        };
        assert_eq!(writes(1).ok(), Some(0));
        let files = std::fs::read_dir(dir.path().join("unsaved-files")).expect("kept");
        let mut paths = files.filter_map(|file| Some(file.ok()?.path()));
        let file = paths
            .find(|path| path.extension().is_some_and(|end| end == "json"))
            .expect("its file");
        std::fs::remove_file(&file).expect("out of the way");
        std::fs::create_dir(&file).expect("in its place");
        assert_eq!(writes(2).ok(), Some(1), "the disk refuses it");
        assert_eq!(
            held(&[label], 5_000),
            Some((0, 0)),
            "its page is there, and says so itself"
        );
        state().pages.remove(label);
        kept_texts::let_go(&[page]);
        assert_eq!(held(&[], 0), Some((1, 0)));
        assert!(unsure(1, [].into_iter()), "nor does a quit pass over it");
        std::fs::remove_dir(&file).expect("away");
        kept_texts::settle(dir.path()).expect("written");
        assert_eq!(held(&[], 0), Some((0, 0)));
        assert!(!unsure(1, [].into_iter()));
    }

    /// The disk hangs over the texts of a window, and that is closed: nobody can say of them.
    #[test]
    fn safe_to_close_cannot_tell_while_the_disk_hangs_over_a_window_that_is_gone() {
        let dir = tempfile::tempdir().expect("a folder");
        kept_texts::works_here(Who::Nobody);
        let label = "journey-00000000000000b9";
        let page = answers(label, || (1, 0));
        assert!(kept_texts::offered(dir.path(), page).unread.is_none());
        let (goes_on, waits) = std::sync::mpsc::channel::<()>();
        let (came, comes) = std::sync::mpsc::channel::<()>();
        let (turn, folder) = (kept_texts::turn(), dir.path().to_owned());
        let under_way = kept_texts::UnderWay::of(page);
        let write = std::thread::spawn(move || {
            let still = || {
                came.send(()).expect("begun");
                waits.recv().is_ok()
            };
            let nothing = (Vec::new(), Vec::new());
            let took =
                kept_texts::take(&folder, &under_way, still, turn, nothing.0, nothing.1, &[]);
            took.is_ok()
        });
        comes.recv().expect("the disk has it");
        assert_eq!(held(&[label], 5_000), Some((1, 0)), "its page says so");
        state().pages.remove(label);
        assert_eq!(held(&[], 0), None);
        assert!(unsure(1, [].into_iter()), "nor does a quit pass over it");
        goes_on.send(()).expect("goes on");
        assert!(write.join().expect("ran"));
        kept_texts::let_go(&[page]);
        assert_eq!(held(&[], 0), Some((0, 0)));
        assert!(!unsure(1, [].into_iter()));
    }

    /// A window of a new kind is asked until somebody names it here, and never passed over.
    #[test]
    fn every_window_is_asked_but_those_in_which_nobody_can_write() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities");
        let mut unasked = BTreeSet::new();
        for file in std::fs::read_dir(folder).expect("the capabilities") {
            let text = std::fs::read_to_string(file.expect("a file").path()).expect("read");
            let file: serde_json::Value = serde_json::from_str(&text).expect("a capability");
            for label in file["windows"].as_array().expect("windows") {
                let label = label.as_str().expect("a label");
                if !is_written_in(&label.replace('*', "00000000000000a1")) {
                    unasked.insert(label.to_owned());
                }
            }
        }
        let unasked: Vec<_> = unasked.iter().map(String::as_str).collect();
        assert_eq!(unasked, ["print-*", "unlock", "voice"]);
        assert_eq!(crate::voice_window::VOICE_WINDOW_LABEL, "voice");
        #[cfg(target_os = "linux")]
        assert_eq!(crate::unlock_mode::UNLOCK_WINDOW_LABEL, "unlock");
        assert!(is_written_in("one-of-a-new-kind"));

        let label = "one-of-a-new-kind";
        kept_texts::works_here(Who::Nobody);
        let dir = tempfile::tempdir().expect("a folder");
        assert!(kept_texts::offered(dir.path(), 0).unread.is_none());
        assert_eq!(held(&["voice"], 0), Some((0, 0)));
        assert_eq!(held(&["voice", label], 0), None, "it has not answered");
    }

    /// In a page and at the voice pill at once it is one word of the quit question.
    #[test]
    fn a_dictation_is_named_once() {
        let kinds = || BTreeSet::from([Kind::File, Kind::Dictation]);
        let both = named(kinds(), true);
        assert_eq!(both, ["file edits", "a dictation that is not text yet"]);
        assert_eq!(both, named(kinds(), false));
        assert_eq!(named(BTreeSet::new(), true).len(), 1);
        assert!(named(BTreeSet::new(), false).is_empty());
    }

    #[test]
    fn a_dictation_is_what_is_heard_and_not_text_yet() {
        let level = None;
        let heard = String::new();
        assert!(is_dictated(&VoiceStateVm::Listening { heard, level }));
        let text = "half a thought".to_owned();
        assert!(is_dictated(&VoiceStateVm::Heard { text, level }));
        assert!(!is_dictated(&VoiceStateVm::Speaking));
        assert!(!is_dictated(&VoiceStateVm::Idle {
            wake: None,
            listening_for_wake: true,
            last_wait_ms: None,
        }));
    }

    #[tokio::test]
    async fn dead_renderer_unblocks_quit_flush_guards_stale_open_and_fails_closed_for_lock() {
        let dir = tempfile::tempdir().expect("temp data dir");
        kept_texts::begin(dir.path());
        let label = "journey-00000000000000c1".to_owned();
        let _page = open(&label);
        assert!(unsure(42, [&label].into_iter()));

        // Renderer dies unexpectedly: flush does not wait for timeout and Quit is not blocked.
        renderer_terminated(&label);
        let started = Instant::now();
        all_written(42, Duration::from_secs(5)).await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "dead renderer must not stall all_written"
        );
        assert!(
            !unsure(42, [&label].into_iter()),
            "dead renderer must not mark Quit as unsure"
        );

        // An in-flight `window_edits_open` queued from the dead renderer before reload begins
        // must not install a zombie page or clear dead state.
        let zombie = open(&label);
        assert!(
            !is_current(&label, zombie),
            "stale open before reload must not become current"
        );
        assert!(
            !unsure(42, [&label].into_iter()),
            "stale open before reload must keep dead state intact"
        );

        // Lock flush still returns promptly (no stall) AND fails closed because the dead
        // window never confirmed saving its drafts.
        let lock_start = Instant::now();
        let lock_label = label.clone();
        let report_lock = flush_all(
            FlushPurpose::Lock,
            vec![label.clone()],
            move || vec![lock_label.clone()],
            9101,
            tokio::time::Instant::now() + Duration::from_secs(5),
            Ok(dir.path().to_path_buf()),
        )
        .await;
        assert!(
            lock_start.elapsed() < Duration::from_secs(1),
            "dead renderer must not stall flush_all"
        );
        assert!(
            !report_lock.confirmed,
            "flush_for_lock must fail closed when a writing window died unconfirmed"
        );
        assert!(report_lock.unanswered_windows.contains(&label));

        // Once reload starts and the fresh page calls `opened`, Quit checks it normally again.
        renderer_reloading(&label);
        let reloaded = open(&label);
        assert!(is_current(&label, reloaded));
        assert!(
            unsure(43, [&label].into_iter()),
            "reloaded page must clear dead state until it reports"
        );
        counted(&label, &report(reloaded, 1, &[]));
        told(&label, reloaded, 43, true, Vec::new(), Vec::new(), None);
        assert!(!unsure(43, [&label].into_iter()));

        // Destroying a window while dead clears both page and dead-renderer state.
        renderer_terminated(&label);
        gone(&label);
        assert!(!state().dead_renderers.contains_key(&label));
        assert!(
            unsure(44, [&label].into_iter()),
            "destroyed label is no longer marked dead"
        );
    }
}
