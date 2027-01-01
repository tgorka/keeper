//! A node of the river map in its own keeper window (journey E02 S4,
//! E02-REQ-32; RJ/AD-8).
//!
//! `journey_open_window(link, title)` takes a `keeper://view/journey?focus=…`
//! link from keeper's app window, asks the Core API's `link.resolve` for its
//! target as the person (`core_ipc::call`, `Caller::Local`) — the grammar and
//! the domain's reach are the `link` module's, never parsed here — and opens
//! that node's window, or shows the one already open.
//!
//! - **One window per node.** The label is `journey-` and the first 8 bytes
//!   of `sha256(node link)` in lowercase hex, the node link being the
//!   canonical `keeper://d/<domain>/node/<id>` built from the resolved target
//!   (`keeper_link_api::node_link`): two spellings of one node resolve to the
//!   same target, so they share a window. A second call shows, unminimises and
//!   focuses it and answers `focused`; the first builds it and answers
//!   `opened`.
//! - **What it loads.** `journey.html?link=<encoded view link>` for a river
//!   map window (`mode=river`, default), or
//!   `journey.html?link=<encoded view link>&mode=file` for a standalone file
//!   viewer window (`mode=file`, 0.14.2). File windows hash `file:<node link>`
//!   so a file's standalone window never collides with a river map window.
//! - **What it may reach.** Exactly what keeper's app window reaches through
//!   `core_*` (`core_ipc::is_core_window` admits [`is_journey_label`]) and the
//!   registry read. Of Tauri it may ask only that a web link opens in the browser
//!   (`capabilities/journey.json`): the core's commands take the label of any window,
//!   so a page could close keeper's app window or listen for it. It never listens for
//!   opened links (`link_ipc`, main only) and never follows the registry.
//! - **Closing.** The system closes it, and nothing asks its page, but while a file in
//!   it holds unsaved changes: the page then holds the close ([`journey_hold_close`]),
//!   is told of it, asks the person, and closes the window that it is in and no other
//!   ([`journey_close`]).
//! - **Title.** The webview's word for the node (it read the frame), with
//!   control characters removed and at most [`TITLE_MAX`] characters:
//!   `keeper · <title>`, or `keeper` when nothing is left. A wrong title
//!   costs a label, never authority.
//! - **What is open.** A label is a hash and cannot be read back, so this
//!   module remembers which node each of its windows was opened for
//!   ([`shown`]), for `keeper_windows`, which lists the open ones.
//! - **Refusals.** A window other than keeper's own app window or a journey
//!   window answers `REFUSED` `core_window_refused` before anything resolves;
//!   a link `link.resolve` refuses, or one that is not the journey view with a
//!   node focus, answers `INVALID_ARGUMENT` `not_a_journey_link` and opens
//!   nothing; a phone answers `UNSUPPORTED` right after the window check,
//!   before any link is resolved.
//!
//! No line logs the link or the title.

// A phone builds no window: the get-or-build half is the desktop's.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_link_api::{LinkKind, LinkTargetVm};
use keeper_runtime_api::{ErrorCode, OpError};
use sha2::{Digest as _, Sha256};
use tauri::ipc::{Channel, JavaScriptChannelId};

use crate::core_ipc::CoreError;

/// Every journey window's label starts with this; `capabilities/journey.json`
/// scopes its grant to `journey-*`.
pub(crate) const JOURNEY_LABEL_PREFIX: &str = "journey-";

/// The journey window's own document, a Vite entry (`vite.config.ts`).
pub(crate) const JOURNEY_DOCUMENT: &str = "journey.html";

/// The view a journey link names.
pub(crate) const JOURNEY_VIEW: &str = "journey";

/// The most characters of a node's title a window's title keeps.
pub(crate) const TITLE_MAX: usize = 120;

/// A new journey window's size, and the least it may be resized to.
#[cfg(desktop)]
const WINDOW_SIZE: (f64, f64) = (1180.0, 780.0);
#[cfg(desktop)]
const WINDOW_MIN_SIZE: (f64, f64) = (720.0, 480.0);

/// A standalone file viewer window's size, and the least it may be resized to
/// (0.14.2 E04-REQ-01).
#[cfg(desktop)]
const FILE_WINDOW_SIZE: (f64, f64) = (960.0, 780.0);
#[cfg(desktop)]
const FILE_WINDOW_MIN_SIZE: (f64, f64) = (540.0, 420.0);

/// Which kind of standalone journey window to open: the river map rooted at a
/// collection, or a standalone file viewer for a leaf node (0.14.2 E04-REQ-01).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowMode {
    River,
    File,
}

impl WindowMode {
    pub(crate) fn parse(raw: Option<&str>) -> Result<Self, CoreError> {
        match raw.map(str::trim) {
            None | Some("") | Some("river") => Ok(Self::River),
            Some("file") => Ok(Self::File),
            Some(_) => Err(CoreError::from(&OpError::new(
                ErrorCode::InvalidArgument,
                "invalid_window_mode",
                "window mode must be river or file",
            ))),
        }
    }
}

/// The hex digits of the label's hash: 8 bytes.
const LABEL_HEX: usize = 16;

/// What `journey_open_window` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// A new window was built for the node.
    Opened,
    /// The node's window was already open: shown and focused.
    Focused,
}

impl Opened {
    fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Focused => "focused",
        }
    }
}

/// The window label of the node whose canonical link is `node_link`.
#[must_use]
pub(crate) fn journey_label(node_link: &str) -> String {
    let digest = Sha256::digest(node_link.as_bytes());
    let mut label = String::with_capacity(JOURNEY_LABEL_PREFIX.len() + LABEL_HEX);
    label.push_str(JOURNEY_LABEL_PREFIX);
    for byte in digest.iter().take(LABEL_HEX / 2) {
        // Writing to a `String` cannot fail.
        let _ = write!(label, "{byte:02x}");
    }
    label
}

/// Whether webview `label` is a journey window's: [`JOURNEY_LABEL_PREFIX`]
/// and exactly sixteen lowercase hex digits, as [`journey_label`] makes it.
#[must_use]
pub(crate) fn is_journey_label(label: &str) -> bool {
    label.strip_prefix(JOURNEY_LABEL_PREFIX).is_some_and(|hex| {
        hex.len() == LABEL_HEX && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// A node's title as a window may show it: control characters and byte-order
/// marks removed, trimmed, at most [`TITLE_MAX`] characters.
fn plain_title(title: &str) -> String {
    let clean: String = title
        .chars()
        .filter(|c| !c.is_control() && *c != '\u{feff}')
        .collect();
    let capped: String = clean.trim().chars().take(TITLE_MAX).collect();
    capped.trim_end().to_owned()
}

/// The window title for a node titled `title`: `keeper · <title>` in its
/// [`plain_title`]; `keeper` when nothing is left.
#[must_use]
pub(crate) fn window_title(title: &str) -> String {
    let plain = plain_title(title);
    if plain.is_empty() {
        "keeper".to_owned()
    } else {
        format!("keeper · {plain}")
    }
}

/// What one journey window was opened for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) mode: WindowMode,
    /// The canonical `keeper://d/<domain>/node/<id>`.
    pub(crate) link: String,
    /// The node's title as the opener said it, without keeper's name before it.
    pub(crate) title: String,
}

/// Label → what the window was opened for. Never asked whether a window exists,
/// which the app's own windows answer: so a closed window's node may stay, and
/// there is no order of closing and opening again to get wrong.
static SHOWN: Mutex<BTreeMap<String, Shown>> = Mutex::new(BTreeMap::new());

fn registry() -> MutexGuard<'static, BTreeMap<String, Shown>> {
    SHOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the journey window labelled `label` was opened for.
pub(crate) fn shown(label: &str) -> Option<Shown> {
    registry().get(label).cloned()
}

fn remember(label: &str, shown: Shown) {
    registry().insert(label.to_owned(), shown);
}

/// How a page is told something; `false` when it is gone.
type Hears = Box<dyn Fn() -> bool + Send>;

/// The pages that listen for one thing, by their windows' labels. A page gives a channel
/// for itself, so it hears nothing of another window's.
pub(crate) struct Listening(Mutex<BTreeMap<String, Hears>>);

impl Listening {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    fn pages(&self) -> MutexGuard<'_, BTreeMap<String, Hears>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page of window `label` listens; one that did before does not any more.
    pub(crate) fn listens(&self, label: &str, hears: Hears) {
        self.pages().insert(label.to_owned(), hears);
    }

    /// Nobody in window `label` listens any more.
    pub(crate) fn ends(&self, label: &str) {
        self.pages().remove(label);
    }

    /// Tell the page of window `label`: whether one was told.
    fn say_to(&self, label: &str) -> bool {
        self.pages().get(label).is_some_and(|hears| hears())
    }

    /// Tell every page, and forget those that are gone.
    pub(crate) fn say_to_all(&self) {
        self.pages().retain(|_, hears| hears());
    }
}

/// The map windows whose pages hold their close, and are told of one instead.
static HOLDING: Listening = Listening::new();

/// The web renderer of `label` terminated unexpectedly: release any close hold
/// so clicking the window's close button is never permanently swallowed.
#[cfg(target_os = "linux")]
pub(crate) fn renderer_terminated(label: &str) {
    HOLDING.ends(label);
}

fn not_a_journey_link() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::InvalidArgument,
        "not_a_journey_link",
        "this link does not open a node of the river map",
    ))
}

/// The `(domain, node)` a resolved target focuses: the journey view with a
/// node focus, and nothing else.
pub(crate) fn journey_focus(target: &LinkTargetVm) -> Result<(String, String), CoreError> {
    if target.kind != LinkKind::View || target.view.as_deref() != Some(JOURNEY_VIEW) {
        return Err(not_a_journey_link());
    }
    let Some(focus) = target.focus.as_deref() else {
        return Err(not_a_journey_link());
    };
    match (focus.kind, focus.domain.as_deref(), focus.node.as_deref()) {
        (LinkKind::Node, Some(domain), Some(node)) => Ok((domain.to_owned(), node.to_owned())),
        _ => Err(not_a_journey_link()),
    }
}

/// Where a journey window goes: its label and the document URL carrying the
/// canonical view link of `(domain, node)` for `mode`.
///
/// File windows hash `"file:{node_link}"` so a file's standalone viewer window
/// gets its own `journey-<16 hex>` label (admitted by `is_journey_label` and
/// `capabilities/journey.json`) distinct from any river window.
pub(crate) fn placement_for(domain: &str, node: &str, mode: WindowMode) -> (String, String) {
    let node_link = keeper_link_api::node_link(domain, node);
    let view_link = keeper_link_api::view_link(JOURNEY_VIEW, Some(&node_link));
    let encoded = keeper_link_api::encode(&view_link);
    match mode {
        WindowMode::River => (
            journey_label(&node_link),
            format!("{JOURNEY_DOCUMENT}?link={encoded}"),
        ),
        WindowMode::File => (
            journey_label(&format!("file:{node_link}")),
            format!("{JOURNEY_DOCUMENT}?link={encoded}&mode=file"),
        ),
    }
}

/// Where a river journey window goes: its label and document URL.
#[cfg(test)]
pub(crate) fn placement(domain: &str, node: &str) -> (String, String) {
    placement_for(domain, node, WindowMode::River)
}

/// Where keeper serves its own pages to a window it builds: `tauri://localhost`
/// on macOS and Linux, `http://tauri.localhost` on Windows and Android (a
/// journey window is built without `use_https_scheme`, so never `https`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppOrigin {
    /// `tauri://localhost`.
    TauriScheme,
    /// `http://tauri.localhost`.
    HttpLocalhost,
}

/// This platform's [`AppOrigin`].
pub(crate) const APP_ORIGIN: AppOrigin = if cfg!(any(windows, target_os = "android")) {
    AppOrigin::HttpLocalhost
} else {
    AppOrigin::TauriScheme
};

/// Whether a journey window may navigate to `url` (security review H1, re-check
/// M1): only to its own document, `journey.html`, at this platform's app
/// origin ([`AppOrigin`]: no port, no user name or password), or at the dev
/// server's origin when `dev` names one — which a release build never passes
/// (`cfg!(dev)`). A link a page holds, a PDF's link annotation or a refresh
/// can never take the window anywhere else.
#[must_use]
pub(crate) fn navigation_allowed(
    url: &url::Url,
    origin: AppOrigin,
    dev: Option<&url::Url>,
) -> bool {
    if url.path() != format!("/{JOURNEY_DOCUMENT}")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    if dev.is_some_and(|dev| dev.origin() == url.origin()) {
        return true;
    }
    if url.port().is_some() {
        return false;
    }
    match origin {
        AppOrigin::TauriScheme => url.scheme() == "tauri" && url.host_str() == Some("localhost"),
        AppOrigin::HttpLocalhost => {
            url.scheme() == "http" && url.host_str() == Some("tauri.localhost")
        }
    }
}

/// The windows a journey window is found in or built among: the app's, or a
/// test's record.
pub(crate) trait Windows {
    type Window;
    /// The open window labelled `label`.
    fn find(&self, label: &str) -> Option<Self::Window>;
    /// Show, unminimise and focus `window`.
    fn raise(&self, window: &Self::Window);
    /// Build a window labelled `label` at `url`, titled `title`.
    fn build(&self, label: &str, url: &str, title: &str) -> Result<Self::Window, String>;
}

fn window_failed() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Internal,
        "window_failed",
        "keeper could not open a window for this node",
    ))
}

/// The window labelled `label`: raised when open (`Focused`), else built at
/// `url` (`Opened`). A build that lost a race to another call for the same
/// node raises the window that call built.
pub(crate) fn get_or_build<W: Windows>(
    windows: &W,
    label: &str,
    url: &str,
    title: &str,
) -> Result<Opened, CoreError> {
    if let Some(window) = windows.find(label) {
        windows.raise(&window);
        return Ok(Opened::Focused);
    }
    match windows.build(label, url, title) {
        Ok(_) => Ok(Opened::Opened),
        Err(error) => {
            if let Some(window) = windows.find(label) {
                windows.raise(&window);
                return Ok(Opened::Focused);
            }
            tracing::warn!(%error, "journey: could not open a window");
            Err(window_failed())
        }
    }
}

/// Show, unminimise and focus `window`.
#[cfg(desktop)]
pub(crate) fn bring_forward(window: &tauri::WebviewWindow) {
    if window.is_minimized().unwrap_or(false) {
        if let Err(error) = window.unminimize() {
            tracing::warn!(%error, "journey: could not unminimise a window");
        }
    }
    if let Err(error) = window.show() {
        tracing::warn!(%error, "journey: could not show a window");
    }
    if let Err(error) = window.set_focus() {
        tracing::warn!(%error, "journey: could not focus a window");
    }
}

/// The app's own windows, and the node one is opened for.
#[cfg(desktop)]
struct AppWindows<'a> {
    app: &'a tauri::AppHandle,
    node: Shown,
}

#[cfg(desktop)]
impl Windows for AppWindows<'_> {
    type Window = tauri::WebviewWindow;

    fn find(&self, label: &str) -> Option<Self::Window> {
        use tauri::Manager as _;
        self.app.get_webview_window(label)
    }

    fn raise(&self, window: &Self::Window) {
        bring_forward(window);
    }

    fn build(&self, label: &str, url: &str, title: &str) -> Result<Self::Window, String> {
        // The dev server is a navigation target in a dev build only: a release
        // build carries its URL in its config but never honours it here.
        let dev = if cfg!(dev) {
            self.app.config().build.dev_url.clone()
        } else {
            None
        };
        let (size, min_size) = match self.node.mode {
            WindowMode::River => (WINDOW_SIZE, WINDOW_MIN_SIZE),
            WindowMode::File => (FILE_WINDOW_SIZE, FILE_WINDOW_MIN_SIZE),
        };
        let builder =
            tauri::WebviewWindowBuilder::new(self.app, label, tauri::WebviewUrl::App(url.into()));
        // Under a tiling compositor no window of keeper's carries the toolkit's title bar
        // (`Session::decorations`): where the compositor draws one, it would be a second, with a
        // second close button.
        #[cfg(target_os = "linux")]
        let builder = builder.decorations(crate::desktop_facts::session().decorations());
        // Before the window is there: the main thread says it is as soon as it is, and whoever
        // asks then already finds its node.
        remember(label, self.node.clone());
        let window = builder
            .on_navigation(move |to| {
                let allowed = navigation_allowed(to, APP_ORIGIN, dev.as_ref());
                if !allowed {
                    tracing::warn!("journey: a navigation away from the window's document refused");
                }
                allowed
            })
            .on_page_load(|window, page| {
                // A page that loads again holds nothing yet.
                if page.event() == tauri::webview::PageLoadEvent::Started {
                    HOLDING.ends(window.label());
                }
            })
            .title(title)
            // `http://tauri.localhost` on Windows and Android, as `APP_ORIGIN` and
            // the navigation guard expect.
            .use_https_scheme(false)
            .inner_size(size.0, size.1)
            .min_inner_size(min_size.0, min_size.1)
            .build()
            .map_err(|error| error.to_string())?;
        let label = label.to_owned();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } if HOLDING.say_to(&label) => {
                api.prevent_close();
            }
            tauri::WindowEvent::Destroyed => {
                HOLDING.ends(&label);
                crate::journey_places::forget(&label);
            }
            _ => {}
        });
        Ok(window)
    }
}

/// Resolve `link` as the person — through this process's transport, in
/// process or over `keeperd`'s pair in daemon mode — and require a journey
/// view with a node focus.
async fn focus_of(link: &str) -> Result<(String, String), CoreError> {
    let answer = crate::core_ipc::person_call(
        keeper_link_api::RESOLVE,
        serde_json::json!({ "link": link }),
    )
    .await
    .map_err(|_| not_a_journey_link())?;
    let target: LinkTargetVm = serde_json::from_value(answer).map_err(|_| not_a_journey_link())?;
    journey_focus(&target)
}

/// Open the node `link` focuses (`keeper://view/journey?focus=<node link>`)
/// in its own window, titled from `title`, or show the window already open
/// for it: answers `opened` or `focused`. When `mode` is `"file"`, opens a
/// standalone file viewer window (`journey.html?link=…&mode=file`).
#[tauri::command]
pub async fn journey_open_window(
    app: tauri::AppHandle,
    webview: tauri::Webview,
    link: String,
    title: String,
    mode: Option<String>,
) -> Result<&'static str, CoreError> {
    crate::core_ipc::admit_call(webview.label())?;
    // A phone opens no window: said before any link is resolved.
    #[cfg(not(desktop))]
    {
        let _ = (&app, &link, &title, &mode);
        return Err(CoreError {
            code: "UNSUPPORTED".to_owned(),
            reason: "desktop_only".to_owned(),
            message: "keeper opens a node in its own window on the desktop only".to_owned(),
            retryable: false,
        });
    }
    #[cfg(desktop)]
    let mode = WindowMode::parse(mode.as_deref())?;
    #[cfg(desktop)]
    let (domain, node) = match focus_of(&link).await {
        Ok(focus) => focus,
        Err(error) => {
            tracing::debug!(code = %error.code, reason = %error.reason, "journey: no window opened");
            return Err(error);
        }
    };
    #[cfg(desktop)]
    {
        let (label, url) = placement_for(&domain, &node, mode);
        let node = Shown {
            mode,
            link: keeper_link_api::node_link(&domain, &node),
            title: plain_title(&title),
        };
        let windows = AppWindows { app: &app, node };
        let opened = get_or_build(&windows, &label, &url, &window_title(&title))?;
        tracing::debug!(outcome = opened.as_str(), "journey: window");
        Ok(opened.as_str())
    }
}

/// Whether webview `label` is a map window, which alone closes itself or holds its
/// close: keeper's app window has its own way.
pub(crate) fn itself(label: &str) -> Result<(), CoreError> {
    if is_journey_label(label) {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// The map window that asks is not closed by the system from here on: its page hears of a
/// close on `channel`, and finishes it by [`journey_close`]. Without a channel it is closed
/// as any other again. A page that is gone holds nothing.
#[tauri::command]
pub fn journey_hold_close(
    webview: tauri::Webview,
    channel: Option<JavaScriptChannelId>,
) -> Result<(), CoreError> {
    itself(webview.label())?;
    let label = webview.label().to_owned();
    match channel {
        Some(id) => {
            let channel: Channel<()> = id.channel_on(webview);
            HOLDING.listens(&label, Box::new(move || channel.send(()).is_ok()));
        }
        None => HOLDING.ends(&label),
    }
    Ok(())
}

/// Close the map window that asks, past its own hold. It names no window, so it closes no
/// other.
#[tauri::command]
pub async fn journey_close(webview: tauri::Webview) -> Result<(), CoreError> {
    itself(webview.label())?;
    #[cfg(desktop)]
    webview.window().destroy().map_err(|error| {
        tracing::warn!(%error, "journey: a window was not closed");
        window_failed()
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "journey_window_tests.rs"]
mod tests;
