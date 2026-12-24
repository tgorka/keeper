//! keeper's messenger in a window of its own, beside the companion (D-53): one
//! window, labelled [`LABEL`], on its own document, that shows one room. What its
//! page may invoke and dispatch is `window_gate`'s list, by this label.
//!
//! - **One window, one life.** How far it is with opening and closing, and who may
//!   say so, is one machine without Tauri: [`life`]. This module tells it what
//!   happened and does what it answers. Windows are numbered; the page has its own
//!   number from its address and says it with everything it asks, and every callback
//!   and timer here carries it. [`messages_open`] builds the window at the room asked
//!   for, or brings the open one forward and tells its page to go there; one that is
//!   closing is let go first, and another is built.
//! - **How the two speak.** The page gives keeper a channel ([`messages_ready`])
//!   and hears all of [`MessagesPageVm`] on it. It has none of Tauri's events and
//!   none of its window commands: they take the label of any window, and a page
//!   that shows what other people wrote must not reach keeper's other windows. It
//!   closes itself by [`messages_close`], which closes the window that asks.
//! - **Closing.** The page takes a close on itself, to keep what is unsent, and may
//!   ask the person first. It never holds the window by not answering: it says that
//!   it leaves ([`messages_leaving`]), or that it waits for the person or a message
//!   ([`messages_close_heard`]), or is closed after [`ANSWERS_WITHIN`]; and once it
//!   leaves its window is gone after [`LEAVES_WITHIN`], whatever becomes of the page.
//!   No text is lost with a window that ends without it, nor with keeper: each change
//!   of a draft is written as it is made (`src/lib/draft-writes.ts`).
//! - **What it loads.** `messages.html?window=…&account=…&room=…`, and it stays there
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
use std::sync::LazyLock;
use std::time::Duration;

use keeper_core::vm::{DraftMirrorBatch, IpcError, IpcErrorCode};
use keeper_matrix::account::one_room::ConversationRoomVm;
use serde::Serialize;
use tauri::ipc::Channel;
#[cfg(desktop)]
use tauri::webview::NewWindowResponse;
#[cfg(desktop)]
use tauri::Manager as _;
use tauri::{DragDropEvent, PhysicalPosition, State, WindowEvent};
use tokio::time::Instant;
use ts_rs::TS;

use crate::ipc::{to_ipc_error, AppState};
use crate::journey_window;

mod life;
use life::{Act, Event, Lived};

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

/// How long a page may take to say that it heard of a close, or to leave. Its window
/// is closed without it then: a page that hangs or is gone holds no window. It gives
/// up its own question sooner (`LEAVING_MS` in `messages-window.tsx`).
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);

/// How long a page that leaves may take to be gone.
const LEAVES_WITHIN: Duration = Duration::from_secs(4);

/// How long the system may take to take a window down once it was told to.
const GOES_WITHIN: Duration = Duration::from_secs(1);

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
    /// These files were dropped on the window, at this place of its page.
    Dropped { paths: Vec<String>, x: i32, y: i32 },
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

/// Where window `n` loads its page for `asked`.
fn page_url(n: u64, asked: &Asked) -> String {
    let encode = keeper_link_api::encode;
    format!(
        "{DOCUMENT}?window={n}&account={}&room={}",
        encode(&asked.account_id),
        encode(&asked.room_id)
    )
}

/// This process's messages window.
static LIFE: LazyLock<Lived> = LazyLock::new(Lived::default);

/// `account_id` signed out, said where it ends (`ipc::sign_out`): the page may hear
/// of its room by nothing that ended with the account, or by nothing yet.
pub(crate) fn account_ended(account_id: &str) {
    LIFE.on(Event::AccountEnded(account_id.to_owned()));
}

/// What a page is told of files dropped on its window, by the names it can send back.
fn dropped(paths: &[PathBuf], at: PhysicalPosition<f64>) -> MessagesPageVm {
    let named = paths.iter().filter_map(|path| path.to_str());
    let at = at.cast::<i32>();
    MessagesPageVm::Dropped {
        paths: named.map(str::to_owned).collect(),
        x: at.x,
        y: at.y,
    }
}

/// Say `late` after `time`, and `end` the window it is of if nothing else came of it.
async fn end_after(life: &Lived, time: Duration, late: Event, end: impl FnOnce()) {
    tokio::time::sleep(time).await;
    if life.on(late) == Act::End {
        tracing::warn!("messages: the window's page did not let it go, so keeper closed it");
        end();
    }
}

/// What the system has of the messages window: at most one.
trait Windows {
    fn is_there(&self) -> bool;
    /// Show, unminimise and focus it; `false` when there is none.
    fn raise(&self) -> bool;
    /// Build window `n` at `url`.
    fn build(&self, n: u64, url: &str) -> Result<(), String>;
    /// Close it past its page.
    fn end(&self);
}

/// Whether `is` holds, or comes to within `time`.
async fn within(time: Duration, is: impl Fn() -> bool) -> bool {
    let until = Instant::now() + time;
    while !is() {
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(LOOKED_FOR).await;
    }
    true
}

/// Show `asked` in the one messages window: built at it, or brought forward and told
/// to go there. The room it already stands at is told too: the person may have gone
/// to another one inside it. A window that is closing is waited for, and `asked` gets
/// the next one.
async fn open<W: Windows>(windows: &W, life: &Lived, asked: Asked) -> Result<(), IpcError> {
    loop {
        match life.on(Event::Asked(asked.clone())) {
            Act::Build(n) => {
                // The label is given back a moment after the last window was gone.
                let built = if within(GOES_WITHIN, || !windows.is_there()).await {
                    windows.build(n, &page_url(n, &asked))
                } else {
                    Err("the last window is still there".to_owned())
                };
                return built.map_err(|error| {
                    life.on(Event::Failed(n));
                    tracing::warn!(%error, "messages: the window was not built");
                    failed(NOT_OPENED)
                });
            }
            Act::Raise(_) if windows.raise() => return Ok(()),
            // It is gone, and nobody said so.
            Act::Raise(n) => {
                life.on(Event::Gone(n));
            }
            Act::Wait(n) => until_settled(windows, life, n).await?,
            _ => return Err(failed(NOT_OPENED)),
        }
    }
}

/// Wait until window `n`, which is closing, is gone, or its page took the close on
/// itself. One that does not go is ended, and one that stays all the same is an
/// error: no room is sent to it.
async fn until_settled<W: Windows>(windows: &W, life: &Lived, n: u64) -> Result<(), IpcError> {
    let settled = || life.is_settled(n) || !windows.is_there();
    if !within(LEAVES_WITHIN, settled).await {
        if life.on(Event::Late(n)) == Act::End {
            windows.end();
        }
        if !within(GOES_WITHIN, settled).await {
            tracing::warn!("messages: the window does not close");
            return Err(failed(STILL_CLOSING));
        }
    }
    if !windows.is_there() {
        // It may be gone without a word of it.
        life.on(Event::Gone(n));
    }
    Ok(())
}

const NOT_OPENED: &str = "keeper could not open the messages window.";
const STILL_CLOSING: &str = "The messages window is still closing, so keeper opened no other.";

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

/// Close this very `window`, past its page: a later one with its label stays.
#[cfg(desktop)]
fn end(window: &tauri::WebviewWindow) {
    if let Err(error) = window.destroy() {
        tracing::warn!(%error, "messages: the window was not closed");
    }
}

#[cfg(desktop)]
impl Windows for AppWindows<'_> {
    fn is_there(&self) -> bool {
        self.0.get_webview_window(LABEL).is_some()
    }

    fn raise(&self) -> bool {
        let window = self.0.get_webview_window(LABEL);
        window.inspect(journey_window::bring_forward).is_some()
    }

    fn end(&self) {
        if let Some(window) = self.0.get_webview_window(LABEL) {
            end(&window);
        }
    }

    fn build(&self, n: u64, url: &str) -> Result<(), String> {
        // The dev server is a navigation target in a dev build only.
        let dev = if cfg!(dev) {
            self.0.config().build.dev_url.clone()
        } else {
            None
        };
        let builder =
            tauri::WebviewWindowBuilder::new(self.0, LABEL, tauri::WebviewUrl::App(url.into()));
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
            .on_page_load(move |_, page| {
                if page.event() == tauri::webview::PageLoadEvent::Started {
                    LIFE.on(Event::Loads(n));
                }
            })
            .on_document_title_changed(|window, said| {
                if let Err(error) = window.set_title(&title_of(&said)) {
                    tracing::warn!(%error, "messages: the window's title was not set");
                }
                // The map's list of windows names the room.
                crate::keeper_windows::announce(window.app_handle());
            })
            .title(title_of(""))
            // What the navigation rule expects on Windows.
            .use_https_scheme(false)
            .inner_size(WINDOW_SIZE.0, WINDOW_SIZE.1)
            .min_inner_size(WINDOW_MIN_SIZE.0, WINDOW_MIN_SIZE.1)
            .build()
            .map_err(|error| error.to_string())?;
        let this = window.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => match LIFE.on(Event::Closes(n)) {
                Act::Hold => api.prevent_close(),
                Act::HoldAndWatch(close) => {
                    api.prevent_close();
                    let this = this.clone();
                    tauri::async_runtime::spawn(async move {
                        let silent = Event::Silent { n, close };
                        end_after(&LIFE, ANSWERS_WITHIN, silent, || end(&this)).await;
                    });
                }
                _ => {}
            },
            WindowEvent::DragDrop(DragDropEvent::Drop { paths, position }) => {
                LIFE.on(Event::Tell(n, dropped(paths, *position)));
            }
            WindowEvent::Destroyed => {
                LIFE.on(Event::Gone(n));
            }
            _ => {}
        });
        Ok(())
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
        open(&AppWindows(&app), &LIFE, asked).await?;
        Ok(true)
    }
}

/// The page of messages window `number` listens on `channel` from here on, and is told
/// at once of a room asked for while it loaded.
#[tauri::command]
pub async fn messages_ready(
    webview: tauri::Webview,
    number: u64,
    channel: Channel<MessagesPageVm>,
) -> Result<(), IpcError> {
    itself(webview.label())?;
    let hears = Box::new(move |said| channel.send(said).is_ok());
    LIFE.on(Event::Listens(number, hears));
    Ok(())
}

/// The page of messages window `number` heard that the person closes it, and sees to
/// it from here on.
#[tauri::command]
pub async fn messages_close_heard(webview: tauri::Webview, number: u64) -> Result<(), IpcError> {
    itself(webview.label())?;
    LIFE.on(Event::Heard(number));
    Ok(())
}

/// The page of messages window `number` wants to leave, having gone to `rooms` rooms it
/// was sent to: answers whether it may. A room asked for from then on is opened in
/// another window, and this one is gone soon, with its page's help or without.
#[tauri::command]
pub async fn messages_leaving(
    webview: tauri::Webview,
    number: u64,
    rooms: u32,
) -> Result<bool, IpcError> {
    itself(webview.label())?;
    let leaves = LIFE.on(Event::Leaves { n: number, rooms }) == Act::MayLeave;
    #[cfg(desktop)]
    if let (true, Some(window)) = (leaves, webview.app_handle().get_webview_window(LABEL)) {
        tauri::async_runtime::spawn(async move {
            end_after(&LIFE, LEAVES_WITHIN, Event::Late(number), || end(&window)).await;
        });
    }
    Ok(leaves)
}

/// Close messages window `number`, which asks, past its own question: its page was told
/// that it may leave, and has kept what was to be kept. No other window is closed by it.
#[tauri::command]
pub async fn messages_close(webview: tauri::Webview, number: u64) -> Result<(), IpcError> {
    itself(webview.label())?;
    #[cfg(desktop)]
    if LIFE.on(Event::Left(number)) == Act::End {
        webview.window().destroy().map_err(|error| {
            tracing::warn!(%error, "messages: the window was not closed");
            failed("keeper could not close the messages window.")
        })?;
    }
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
/// room too, and the page of messages window `number`, which asked, is then told
/// ([`MessagesPageVm::RoomEnded`]).
#[tauri::command]
pub async fn room_drafts_subscribe(
    state: State<'_, AppState>,
    number: u64,
    account_id: String,
    room_id: String,
    view: u64,
    channel: Channel<DraftMirrorBatch>,
) -> Result<(), IpcError> {
    let end = OnEnd(move || {
        LIFE.on(Event::Tell(number, MessagesPageVm::RoomEnded));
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
