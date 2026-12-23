//! keeper's messenger in a window of its own, beside the companion (D-52): one
//! window, labelled [`LABEL`], on its own document, that shows one room. What its
//! page may invoke and dispatch is `window_gate`'s list, by this label.
//!
//! - **One window.** [`messages_open`] builds it at the room asked for, or brings
//!   the open one forward and tells its page to go there. A page that is still
//!   loading is told as soon as it listens; one that is closing
//!   ([`messages_leaving`]) is let go first, and another window is built.
//! - **How the two speak.** The page gives keeper a channel ([`messages_ready`])
//!   and hears all of [`MessagesPageVm`] on it. It has none of Tauri's events and
//!   none of its window commands: they take the label of any window, and a page
//!   that shows what other people wrote must not reach keeper's other windows. It
//!   closes itself by [`messages_close`], which closes the window that asks.
//! - **Closing.** The page takes a close on itself, to keep what is unsent, and may
//!   ask the person first. It never holds the window by not answering: it says that
//!   it heard ([`messages_close_heard`]) or is closed after [`ANSWERS_WITHIN`], and
//!   once it leaves ([`messages_leaving`]) its window is gone after
//!   [`LEAVES_WITHIN`], whatever becomes of the page.
//! - **What it loads.** `messages.html?account=…&room=…`, and it stays there
//!   ([`stays`]): the river window's rule.
//! - **What it never does.** It holds no inbox and starts nothing the app window
//!   starts. Its room's row is [`conversation_room`], read again when the room
//!   moves; that the person left the room or its account signed out ends what is
//!   heard of the room ([`room_drafts_subscribe`]), which its page is told.
//! - **Title.** Its page's, which names the room ([`title_of`]).
//!
//! No line logs a room, an account or a title.

// A phone builds no window: that half is the desktop's.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_core::account::one_room::ConversationRoomVm;
use keeper_core::vm::{DraftMirrorBatch, IpcError, IpcErrorCode};
use serde::Serialize;
use tauri::ipc::Channel;
#[cfg(desktop)]
use tauri::webview::NewWindowResponse;
#[cfg(desktop)]
use tauri::Manager as _;
use tauri::{DragDropEvent, State, WindowEvent};
use tokio::time::Instant;
use ts_rs::TS;

use crate::ipc::{to_ipc_error, AppState};
use crate::journey_window::{self, Opened, Windows};

/// The messages window's label; there is one such window.
pub(crate) const LABEL: &str = "messages";

/// Its own document, a Vite entry (`vite.config.ts`).
const DOCUMENT: &str = "messages.html";

/// What stands before the room in the page's title, as in every window's.
const TITLE_START: &str = "keeper · ";

/// A new window's size, and the least it may be resized to. It is not remembered.
#[cfg(desktop)]
const WINDOW_SIZE: (f64, f64) = (640.0, 780.0);
#[cfg(desktop)]
const WINDOW_MIN_SIZE: (f64, f64) = (360.0, 420.0);

/// How long a page may take to say that it heard of a close. Its window is closed
/// without it then: a page that hangs or is gone holds no window.
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);

/// How long a page that leaves may take to be gone. It bounds itself by less
/// (`PUT_AWAY_MS` in `messages-window.tsx`).
const LEAVES_WITHIN: Duration = Duration::from_secs(4);

/// How often a window that is going is looked for.
const LOOKED_FOR: Duration = Duration::from_millis(20);

/// The room the window is asked to show.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked {
    account_id: String,
    room_id: String,
}

/// What keeper tells the messages window's page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum MessagesPageVm {
    /// Go to this room.
    Room { account_id: String, room_id: String },
    /// Nothing more will be heard of the room the page follows: its view closed,
    /// the person left the room, or the account signed out.
    RoomEnded,
    /// This account signed out: nothing of it is shown any more.
    AccountEnded { account_id: String },
    /// These files were dropped on the window.
    Dropped { paths: Vec<String> },
    /// The person closes the window: the page lets it go, `messages_close`, once
    /// nothing is lost with it.
    CloseAsked,
}

impl From<Asked> for MessagesPageVm {
    fn from(asked: Asked) -> Self {
        Self::Room {
            account_id: asked.account_id,
            room_id: asked.room_id,
        }
    }
}

/// Where the window loads its page for `asked`.
fn page_url(asked: &Asked) -> String {
    let encode = keeper_link_api::encode;
    format!(
        "{DOCUMENT}?account={}&room={}",
        encode(&asked.account_id),
        encode(&asked.room_id)
    )
}

/// How a page is told something; `false` when it is gone.
type Hears = Box<dyn Fn(MessagesPageVm) -> bool + Send>;

/// The window's page: how it is told something once it listens, the room that
/// waits until it does, and how far it is with closing.
#[derive(Default)]
struct Page(Mutex<Standing>);

#[derive(Default)]
struct Standing {
    hears: Option<Hears>,
    waiting: Option<Asked>,
    /// How many rooms this page was sent to.
    rooms: u32,
    /// Closes asked of a page so far, and how many of them one heard of.
    closes: u64,
    heard: u64,
    /// The page leaves, since then.
    leaving: Option<Instant>,
}

impl Standing {
    fn tell(&self, said: MessagesPageVm) -> bool {
        self.hears.as_ref().is_some_and(|hears| hears(said))
    }

    fn send(&mut self, asked: Asked) -> bool {
        let told = self.tell(asked.into());
        self.rooms += u32::from(told);
        told
    }
}

/// What a close asked of the window comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Close {
    /// The window closes: no page takes it on itself.
    Now,
    /// The page was told, by this number.
    Asked(u64),
    /// The page is leaving already: there is nothing more to ask it.
    Leaving,
}

impl Page {
    fn standing(&self) -> MutexGuard<'_, Standing> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page listens from here on, a page that loaded again in the place of the
    /// one before: it is told where to go if it was asked for a room meanwhile.
    fn listens(&self, hears: Hears) {
        let mut standing = self.standing();
        standing.hears = Some(hears);
        standing.rooms = 0;
        if let Some(asked) = standing.waiting.take() {
            standing.send(asked);
        }
    }

    /// Tell the page `said`; whether there is one that listens.
    fn tell(&self, said: MessagesPageVm) -> bool {
        self.standing().tell(said)
    }

    /// Send the page to `asked`, as soon as it listens.
    fn go(&self, asked: Asked) {
        let mut standing = self.standing();
        if !standing.send(asked.clone()) {
            standing.waiting = Some(asked);
        }
    }

    /// The person closes the window.
    fn close(&self) -> Close {
        let mut standing = self.standing();
        if let Some(since) = standing.leaving {
            // Past its time the page is not leaving, it is lost.
            return if since.elapsed() < LEAVES_WITHIN {
                Close::Leaving
            } else {
                Close::Now
            };
        }
        if !standing.tell(MessagesPageVm::CloseAsked) {
            return Close::Now;
        }
        standing.closes += 1;
        Close::Asked(standing.closes)
    }

    /// The page heard of every close asked so far.
    fn hears_of_the_close(&self) {
        let mut standing = self.standing();
        standing.heard = standing.closes;
    }

    /// Whether the page did not say that it heard of the close `asked`.
    fn is_silent(&self, asked: u64) -> bool {
        self.standing().heard < asked
    }

    /// The page wants to leave, having gone to `rooms` rooms it was sent to: whether
    /// it may. A room it has not heard of yet keeps it, or that room would go to a
    /// window that is closing.
    fn leaves(&self, rooms: u32) -> bool {
        let mut standing = self.standing();
        if standing.rooms != rooms {
            return false;
        }
        standing.leaving = Some(Instant::now());
        true
    }

    fn is_leaving(&self) -> bool {
        self.standing().leaving.is_some()
    }

    /// The page is loading, for the first time or again: nobody listens.
    fn loads(&self) {
        self.standing().hears = None;
    }

    /// There is no page: its window is gone, or another one's is to come. A close
    /// that was asked of it is no other page's.
    fn begin(&self) {
        let mut standing = self.standing();
        let closes = standing.closes;
        *standing = Standing {
            closes,
            heard: closes,
            ..Standing::default()
        };
    }

    /// The files `paths` were dropped on the window.
    fn dropped(&self, paths: &[PathBuf]) {
        let named = paths.iter().filter_map(|path| path.to_str());
        self.tell(MessagesPageVm::Dropped {
            paths: named.map(str::to_owned).collect(),
        });
    }
}

/// This process's messages window's page.
static PAGE: LazyLock<Page> = LazyLock::new(Page::default);

/// `account_id` signed out, said where it ends (`ipc::sign_out`): the page may hear
/// of its room by nothing that ended with the account, or by nothing yet.
pub(crate) fn account_ended(account_id: &str) {
    PAGE.tell(MessagesPageVm::AccountEnded {
        account_id: account_id.to_owned(),
    });
}

/// `end` the window after `within` if its page still holds it (`held`) by then.
async fn end_if_held(within: Duration, held: impl Fn() -> bool, end: impl FnOnce()) {
    tokio::time::sleep(within).await;
    if held() {
        tracing::warn!("messages: the window's page did not let it go, so keeper closed it");
        end();
    }
}

/// The one messages window, whichever it is now.
trait Going {
    fn is_there(&self) -> bool;
    fn end(&self);
}

/// Wait until the window whose page is leaving is gone, and end it if it does not
/// go: what is asked for now is another window's.
async fn let_go<W: Going>(window: &W, page: &Page) {
    let since = Instant::now();
    let mut ended = false;
    while page.is_leaving() && window.is_there() {
        if !ended && since.elapsed() >= LEAVES_WITHIN {
            window.end();
            ended = true;
        } else if since.elapsed() >= 2 * LEAVES_WITHIN {
            break;
        }
        tokio::time::sleep(LOOKED_FOR).await;
    }
}

/// Show `asked` in the one messages window: built at it, or brought forward and
/// told to go there. The room it already stands at is told too: the person may
/// have gone to another one inside it.
fn open_at<W: Windows>(windows: &W, page: &Page, asked: Asked) -> Result<(), IpcError> {
    if windows.find(LABEL).is_none() {
        page.begin();
    }
    let opened = journey_window::get_or_build(windows, LABEL, &page_url(&asked), "keeper")
        .map_err(|_| failed("keeper could not open the messages window."))?;
    if opened == Opened::Focused {
        page.go(asked);
    }
    Ok(())
}

fn failed(message: &str) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: message.to_owned(),
        account_id: None,
        retriable: true,
    }
}

/// Whether webview `label` is the messages window, which alone speaks for itself:
/// `window_gate` lets no window but keeper's app window beside it ask at all, and
/// that one is refused here.
fn itself(label: &str) -> Result<(), IpcError> {
    if label == LABEL {
        return Ok(());
    }
    tracing::warn!(
        window = label,
        "messages: another window spoke for the messages window"
    );
    Err(IpcError {
        code: IpcErrorCode::Unsupported,
        message: "Only the messages window may do this.".to_owned(),
        account_id: None,
        retriable: false,
    })
}

/// Whether the window may navigate to `url`: the river window's rule
/// ([`journey_window::navigation_allowed`]), with this window's document in the
/// place of the river's.
fn stays(url: &url::Url, dev: Option<&url::Url>) -> bool {
    if url.path() != format!("/{DOCUMENT}") {
        return false;
    }
    let mut as_the_rivers = url.clone();
    as_the_rivers.set_path(journey_window::JOURNEY_DOCUMENT);
    journey_window::navigation_allowed(&as_the_rivers, journey_window::APP_ORIGIN, dev)
}

/// The room a window titled `title` names.
pub(crate) fn room_of(title: &str) -> Option<&str> {
    title.strip_prefix(TITLE_START)
}

/// The window's title for a page titled `said`: clean and capped as every
/// window's, `keeper` for a page that names no room.
fn title_of(said: &str) -> String {
    journey_window::window_title(room_of(said).unwrap_or_default())
}

/// The app's own windows.
#[cfg(desktop)]
struct AppWindows<'a>(&'a tauri::AppHandle);

#[cfg(desktop)]
impl Going for AppWindows<'_> {
    fn is_there(&self) -> bool {
        self.find(LABEL).is_some()
    }

    fn end(&self) {
        if let Some(window) = self.find(LABEL) {
            end(&window);
        }
    }
}

/// Close this very `window`, past its page: a later one with its label stays.
#[cfg(desktop)]
fn end(window: &tauri::WebviewWindow) {
    if let Err(error) = window.destroy() {
        tracing::warn!(%error, "messages: the window was not closed");
    }
}

#[cfg(desktop)]
impl Windows for AppWindows<'_> {
    type Window = tauri::WebviewWindow;

    fn find(&self, label: &str) -> Option<Self::Window> {
        self.0.get_webview_window(label)
    }

    fn raise(&self, window: &Self::Window) {
        journey_window::bring_forward(window);
    }

    fn build(&self, label: &str, url: &str, title: &str) -> Result<Self::Window, String> {
        // The dev server is a navigation target in a dev build only.
        let dev = if cfg!(dev) {
            self.0.config().build.dev_url.clone()
        } else {
            None
        };
        let builder =
            tauri::WebviewWindowBuilder::new(self.0, label, tauri::WebviewUrl::App(url.into()));
        // As the river window's: no second title bar under a tiling compositor.
        #[cfg(target_os = "linux")]
        let builder = builder.decorations(crate::desktop_facts::session().decorations());
        let window = builder
            .on_navigation(move |to| {
                let allowed = stays(to, dev.as_ref());
                if !allowed {
                    tracing::warn!(
                        "messages: a navigation away from the window's document refused"
                    );
                }
                allowed
            })
            // A page asks for a window of its own by `window.open` or a link's target: this one
            // stays the only one, and a web link opens in the browser after the person's yes.
            .on_new_window(|_, _| {
                tracing::warn!("messages: a window of its own was refused to the page");
                NewWindowResponse::Deny
            })
            .on_page_load(|_, page| {
                if page.event() == tauri::webview::PageLoadEvent::Started {
                    PAGE.loads();
                }
            })
            .on_document_title_changed(|window, said| {
                if let Err(error) = window.set_title(&title_of(&said)) {
                    tracing::warn!(%error, "messages: the window's title was not set");
                }
                // The map's list of windows names the room.
                crate::keeper_windows::announce(window.app_handle());
            })
            .title(title)
            // What the navigation rule expects on Windows.
            .use_https_scheme(false)
            .inner_size(WINDOW_SIZE.0, WINDOW_SIZE.1)
            .min_inner_size(WINDOW_MIN_SIZE.0, WINDOW_MIN_SIZE.1)
            .build()
            .map_err(|error| error.to_string())?;
        let this = window.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => match PAGE.close() {
                Close::Now => {}
                Close::Leaving => api.prevent_close(),
                Close::Asked(asked) => {
                    api.prevent_close();
                    let this = this.clone();
                    tauri::async_runtime::spawn(async move {
                        end_if_held(ANSWERS_WITHIN, || PAGE.is_silent(asked), || end(&this)).await;
                    });
                }
            },
            WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => PAGE.dropped(paths),
            WindowEvent::Destroyed => PAGE.begin(),
            _ => {}
        });
        Ok(window)
    }
}

/// Open the messages window at a room, or bring it forward and go there:
/// answers whether it is open. keeper's main window alone may ask. A phone has no
/// second window: there it is refused, and the room opens in Chats.
#[tauri::command]
pub async fn messages_open(
    app: tauri::AppHandle,
    account_id: String,
    room_id: String,
) -> Result<bool, IpcError> {
    let asked = Asked {
        account_id,
        room_id,
    };
    #[cfg(not(desktop))]
    {
        let _ = (&app, &asked);
        Err(to_ipc_error(keeper_core::error::CoreError::Unsupported(
            "keeper opens a chat in its own window on the desktop only".to_owned(),
        )))
    }
    #[cfg(desktop)]
    {
        /// Two asks at once find one window, not two that fight for a label.
        static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _held = ONE_AT_A_TIME.lock().await;
        let windows = AppWindows(&app);
        let_go(&windows, &PAGE).await;
        open_at(&windows, &PAGE, asked)?;
        Ok(true)
    }
}

/// The messages window's page listens on `channel` from here on, and is told at
/// once of a room asked for while it loaded.
#[tauri::command]
pub async fn messages_ready(
    webview: tauri::Webview,
    channel: Channel<MessagesPageVm>,
) -> Result<(), IpcError> {
    itself(webview.label())?;
    PAGE.listens(Box::new(move |said| channel.send(said).is_ok()));
    Ok(())
}

/// The messages window's page heard that the person closes the window, and sees to
/// it from here on.
#[tauri::command]
pub async fn messages_close_heard(webview: tauri::Webview) -> Result<(), IpcError> {
    itself(webview.label())?;
    PAGE.hears_of_the_close();
    Ok(())
}

/// The messages window's page wants to leave, having gone to `rooms` rooms it was
/// sent to: answers whether it may. A room asked for from then on is opened in
/// another window, and this one is gone soon, with its page's help or without.
#[tauri::command]
pub async fn messages_leaving(webview: tauri::Webview, rooms: u32) -> Result<bool, IpcError> {
    itself(webview.label())?;
    let leaves = PAGE.leaves(rooms);
    #[cfg(desktop)]
    if let (true, Some(window)) = (leaves, webview.app_handle().get_webview_window(LABEL)) {
        tauri::async_runtime::spawn(async move {
            end_if_held(LEAVES_WITHIN, || PAGE.is_leaving(), || end(&window)).await;
        });
    }
    Ok(leaves)
}

/// Close the messages window that asks, past its own question: its page has kept
/// what was to be kept. It names no window, so it closes no other.
#[tauri::command]
pub async fn messages_close(webview: tauri::Webview) -> Result<(), IpcError> {
    itself(webview.label())?;
    #[cfg(desktop)]
    webview.window().destroy().map_err(|error| {
        tracing::warn!(%error, "messages: the window was not closed");
        failed("keeper could not close the messages window.")
    })?;
    Ok(())
}

/// One room and its account, for the head of a window that holds no inbox and no
/// list of accounts; `null` when the account is not in the room.
#[tauri::command]
pub async fn conversation_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<Option<ConversationRoomVm>, IpcError> {
    state
        .accounts
        .conversation_room(&state.platform, &account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Runs what it holds when it goes.
struct OnEnd<F: Fn()>(F);

impl<F: Fn()> Drop for OnEnd<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// The person's edits of one room's draft on other devices, over `channel`: of the
/// room open view `view` shows, and only while it shows it. `draft_mirror_subscribe`,
/// which streams every account's, is keeper's main window's alone; this ends with
/// the view, so there is no unsubscribing. It ends when the person is out of the
/// room too, and the messages window is then told ([`MessagesPageVm::RoomEnded`]).
#[tauri::command]
pub async fn room_drafts_subscribe(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    channel: Channel<DraftMirrorBatch>,
) -> Result<(), IpcError> {
    let follows = webview.label() == LABEL;
    let end = OnEnd(move || {
        if follows {
            PAGE.tell(MessagesPageVm::RoomEnded);
        }
    });
    let sink = Box::new(move |edit: DraftMirrorBatch| {
        let _held = &end;
        channel.send(edit).is_ok()
    });
    state
        .accounts
        .subscribe_room_drafts(&account_id, &room_id, view, sink)
        .await
        .map_err(to_ipc_error)
}

#[cfg(test)]
#[path = "messages_window_tests.rs"]
mod tests;
