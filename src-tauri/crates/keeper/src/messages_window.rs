//! keeper's messenger in a window of its own, beside the companion (D-52): one
//! window, labelled [`LABEL`], on its own document, that shows one room. What its
//! page may invoke and dispatch is `window_gate`'s list, by this label.
//!
//! - **One window.** [`messages_open`] builds it at the room asked for, or brings
//!   the open one forward and tells its page to go there ([`ROOM_EVENT`]). A page
//!   that does not listen yet, because it is still loading, says so when it does
//!   ([`READY_EVENT`]) and is told again then ([`Page`]). One that is closing
//!   ([`LEAVING_EVENT`]) is let go first, and another is built.
//! - **What it loads.** `messages.html?account=…&room=…`, and it stays there
//!   ([`stays`]): the river window's rule.
//! - **What it never does.** It holds no inbox and starts nothing the app window
//!   starts. Its room's row is [`conversation_room`], read again when the room
//!   moves; that the person left the room or its account signed out ends what is
//!   heard of the room ([`room_drafts_subscribe`]), which its page is told
//!   ([`ENDED_EVENT`]).
//! - **Title.** Its page's, which names the room ([`title_of`]).
//!
//! No line logs a room, an account or a title.

// A phone builds no window: that half is the desktop's.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_core::account::one_room::ConversationRoomVm;
use keeper_core::vm::{DraftMirrorBatch, IpcError, IpcErrorCode};
use serde::Serialize;
use tauri::ipc::Channel;
#[cfg(desktop)]
use tauri::Listener as _;
use tauri::{Emitter as _, Manager as _, State};

use crate::ipc::{to_ipc_error, AppState};
use crate::journey_window::{self, Opened, Windows};

/// The messages window's label; there is one such window.
pub(crate) const LABEL: &str = "messages";

/// Its own document, a Vite entry (`vite.config.ts`).
const DOCUMENT: &str = "messages.html";

/// Tells the page to go to a room: [`Asked`]. Mirrored, as the three below, in
/// `src/lib/messages-window.ts`.
const ROOM_EVENT: &str = "keeper://messages-room";

/// The page says that it listens for [`ROOM_EVENT`].
const READY_EVENT: &str = "keeper://messages-ready";

/// The page says that it is closing: it hears nothing from here on.
const LEAVING_EVENT: &str = "keeper://messages-leaving";

/// Tells the page that nothing more will be heard of the room it follows: its
/// view closed, the person left the room, or the account signed out.
const ENDED_EVENT: &str = "keeper://messages-room-ended";

/// What stands before the room in the page's title, as in every window's.
const TITLE_START: &str = "keeper · ";

/// A new window's size, and the least it may be resized to. It is not remembered.
#[cfg(desktop)]
const WINDOW_SIZE: (f64, f64) = (640.0, 780.0);
#[cfg(desktop)]
const WINDOW_MIN_SIZE: (f64, f64) = (360.0, 420.0);

/// How long a closing window is waited for, and how often it is looked for: its
/// page lets it go within less (`PUT_AWAY_MS` in `messages-window.tsx`).
#[cfg(desktop)]
const LEAVES_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(desktop)]
const LOOKED_FOR: std::time::Duration = std::time::Duration::from_millis(20);

/// The room the window is asked to show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    account_id: String,
    room_id: String,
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

/// Whether the window's page listens, what waits until it does, and whether it
/// is closing.
#[derive(Default)]
struct Page(Mutex<Standing>);

#[derive(Default)]
struct Standing {
    listening: bool,
    leaving: bool,
    waiting: Option<Asked>,
}

impl Page {
    fn standing(&self) -> MutexGuard<'_, Standing> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page is loading, for the first time or again.
    fn loads(&self) {
        self.standing().listening = false;
    }

    /// The page listens from here on: what it is to be told now.
    fn listens(&self) -> Option<Asked> {
        let mut standing = self.standing();
        standing.listening = true;
        standing.waiting.take()
    }

    /// Keep `asked` for a page that does not listen yet.
    fn keep(&self, asked: Asked) {
        let mut standing = self.standing();
        if !standing.listening {
            standing.waiting = Some(asked);
        }
    }

    /// The page is closing.
    fn leaves(&self) {
        self.standing().leaving = true;
    }

    fn is_leaving(&self) -> bool {
        self.standing().leaving
    }

    /// Another window's page takes this one's place.
    fn begin(&self) {
        *self.standing() = Standing::default();
    }
}

/// This process's messages window's page.
static PAGE: Page = Page(Mutex::new(Standing {
    listening: false,
    leaving: false,
    waiting: None,
}));

/// The windows this one is found in or built among, and how its page is told.
trait Tells: Windows {
    fn tell(&self, asked: &Asked);
}

/// Show `asked` in the one messages window: built at it, or brought forward and
/// told to go there. The room it already stands at is told too: the person may
/// have gone to another one inside it.
fn open_at<W: Tells>(windows: &W, page: &Page, asked: Asked) -> Result<(), IpcError> {
    if windows.find(LABEL).is_none() {
        page.begin();
    }
    let opened = journey_window::get_or_build(windows, LABEL, &page_url(&asked), "keeper")
        .map_err(|_| IpcError {
            code: IpcErrorCode::Internal,
            message: "keeper could not open the messages window.".to_owned(),
            account_id: None,
            retriable: true,
        })?;
    if opened == Opened::Focused {
        // Kept first: a page that says it listens in between is told twice, not never.
        page.keep(asked.clone());
        windows.tell(&asked);
    }
    Ok(())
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

/// Tell the messages window's page `event`; a failure is a WARN line.
fn tell(app: &tauri::AppHandle, event: &str, payload: impl Serialize + Clone) {
    if let Err(error) = app.emit_to(LABEL, event, payload) {
        tracing::warn!(%error, event, "messages: the window's page was not told");
    }
}

/// The app's own windows.
#[cfg(desktop)]
struct AppWindows<'a>(&'a tauri::AppHandle);

#[cfg(desktop)]
impl Tells for AppWindows<'_> {
    fn tell(&self, asked: &Asked) {
        tell(self.0, ROOM_EVENT, asked);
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
        let app = self.0.clone();
        let ready = window.listen(READY_EVENT, move |_| {
            if let Some(asked) = PAGE.listens() {
                tell(&app, ROOM_EVENT, asked);
            }
        });
        let leaving = window.listen(LEAVING_EVENT, |_| PAGE.leaves());
        // Tauri keeps what listens to a window beyond it, and the next one has the same label.
        let app = self.0.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                app.unlisten(ready);
                app.unlisten(leaving);
            }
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
        let since = std::time::Instant::now();
        while PAGE.is_leaving() && windows.find(LABEL).is_some() && since.elapsed() < LEAVES_WITHIN
        {
            tokio::time::sleep(LOOKED_FOR).await;
        }
        open_at(&windows, &PAGE, asked)?;
        Ok(true)
    }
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
/// room too, and the messages window is then told ([`ENDED_EVENT`]).
#[tauri::command]
pub async fn room_drafts_subscribe(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    channel: Channel<DraftMirrorBatch>,
) -> Result<(), IpcError> {
    let app = webview.app_handle().clone();
    let follows = webview.label() == LABEL;
    let end = OnEnd(move || {
        if follows {
            tell(&app, ENDED_EVENT, ());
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
