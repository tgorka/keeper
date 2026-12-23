//! The companion window, from keeper's side (CO/AD-8): the companion
//! server's own web client in a window of a process of its own
//! ([`crate::companion_process`]), which holds nothing of keeper's and gives
//! its page no way to call it.
//!
//! - [`Windows::open`] shows the [`WindowPlaceVm`] it is handed: in the
//!   window when there is one (taken there and brought forward), else in a new
//!   one. There is one at most, and one that ended is started again only here.
//!   Only the window's own word that it came forward is that it did: a place
//!   asked for while it ends waits until it is over and has a new one, or it is
//!   said that there is none.
//! - [`Windows::disconnected`] ends it, waits until it is over and then
//!   removes what it kept ([`data`]). What could not be removed is said. No
//!   later window uses it either way: each connection's web data is its own.
//! - [`process`] starts it, tells it and hears it. A one-time code reaches it
//!   over its input alone, never in an argument or a variable.
//! - [`pairing`] signs the page in when it stands on the server's sign-in
//!   page, with [`crate::companion_ipc::sign_in`]'s one-time code.
//!
//! It is this process that starts it, keeper's window, in both of keeper's
//! modes. No line logs the window's address, a code, a conversation or a
//! prompt.

pub(crate) mod data;
#[cfg(test)]
mod live_tests;
mod pairing;
mod process;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_companion_api::WindowPlaceVm;
use keeper_core::platform::Platform as _;
use keeper_runtime_api::{ErrorCode, OpError};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::companion_process::messages::{FromWindow, Geometry, Look, ToWindow};
use crate::companion_process::Start;
use crate::core_ipc::CoreError;
use data::Store;
use pairing::{Pairing, Stands};
use process::{Process, Waits};

/// The window's label in keeper's own rules: no window of keeper's has it,
/// and `window_gate` gives it nothing.
#[cfg(test)]
pub(crate) const LABEL: &str = "companion";

/// What the window needs of the process that starts it: keeper's own, or a
/// test's.
pub(crate) trait Host: Clone + Send + Sync + 'static {
    /// keeper's data directory.
    fn data_dir(&self) -> Option<PathBuf>;
    /// keeper's own program.
    fn program(&self) -> std::io::Result<PathBuf>;
    /// Whether the window draws a title bar.
    fn decorated(&self) -> bool {
        true
    }
    /// Open `url` in the system's browser.
    fn browse(&self, url: &Url);
    /// Ask the person, in keeper's own dialog, whether to sign the window in
    /// again.
    fn ask(&self) -> impl std::future::Future<Output = bool> + Send;
    /// Remove web data where WebKit keeps it apart from the data directory
    /// (macOS: the data store of this identifier); nothing elsewhere.
    fn forget_store(
        &self,
        _id: [u8; 16],
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        std::future::ready(Ok(()))
    }
}

/// How many addresses may wait for the browser: each comes of a click, or of
/// the person's yes.
const BROWSE_MOST: usize = 16;

/// Where a window goes: an address on `origin`, the origin it stays on.
#[derive(Clone)]
struct Place {
    url: Url,
    origin: Url,
    /// It is this connection's first window.
    fresh: bool,
}

impl std::fmt::Debug for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The address may hold a conversation's id or what the person wrote.
        f.debug_struct("Place")
            .field("origin", &self.origin.origin().ascii_serialization())
            .finish_non_exhaustive()
    }
}

impl Place {
    /// `place`, whose address must be an http(s) one on its own origin, on
    /// this device (CO/AD-2).
    fn of(place: &WindowPlaceVm) -> Result<Self, CoreError> {
        let fresh = place.fresh;
        let parsed = (Url::parse(&place.url), Url::parse(&place.origin));
        let (Ok(url), Ok(origin)) = parsed else {
            tracing::warn!("companion: the companion server's address does not parse");
            return Err(window_failed());
        };
        let web = matches!(origin.scheme(), "http" | "https");
        let here = matches!(origin.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if !web || !here || url.origin() != origin.origin() {
            tracing::warn!("companion: the place is not on the companion server's origin");
            return Err(window_failed());
        }
        Ok(Self { url, origin, fresh })
    }

    /// The server's own first page: wherever the window is, is as good.
    fn is_home(&self) -> bool {
        self.url.path() == "/" && self.url.query().is_none()
    }
}

fn window_failed() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Internal,
        "window_failed",
        "keeper could not open the companion window",
    ))
}

/// What the window kept is still there after it was to go.
fn data_left() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Internal,
        "window_data_left",
        "keeper could not remove all the companion window kept, its sign-in among it: the folder \
         companion/window in keeper's data folder. No later window uses it, and keeper tries to \
         remove it again when it starts and when you open the window.",
    ))
}

/// The window that is open.
struct Open {
    process: Process,
    origin: Url,
    pairing: Arc<Mutex<Pairing>>,
    /// Where its page stands.
    at: watch::Receiver<Stands>,
    word: watch::Receiver<Word>,
}

/// The window's last word of itself; said again, it is a new one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Nothing,
    /// It came forward.
    Came,
    /// The person closed it.
    Closed,
}

/// How long after it came forward a window may still say that it was closed before:
/// the system tells it of a close by another way than keeper tells it to come, and on a
/// busy machine the later of the two may arrive first. No person closes a window so
/// soon after they saw it come.
const CROSSES: Duration = Duration::from_millis(400);

/// The companion window: one at most.
#[derive(Default)]
pub(crate) struct Windows {
    state: tokio::sync::Mutex<State>,
    waits: Waits,
}

#[derive(Default)]
struct State {
    open: Option<Open>,
    /// keeper connected or disconnected since the last window was started:
    /// the next one is its connection's first, whatever is still on disk. A
    /// keeper started later has the companion module's word for it
    /// ([`Place::fresh`]).
    anew: bool,
}

/// This process's.
static WINDOWS: std::sync::LazyLock<Windows> = std::sync::LazyLock::new(Windows::default);

/// Show `place` in the companion window: whether it is open.
pub(crate) async fn open(app: &tauri::AppHandle, place: WindowPlaceVm) -> Result<bool, CoreError> {
    WINDOWS.open(app, &place).await
}

/// The person disconnected the companion ([`Windows::disconnected`]).
pub(crate) async fn disconnected(host: &impl Host) -> Result<(), CoreError> {
    WINDOWS.disconnected(host).await
}

/// keeper connected to the companion anew ([`Windows::connected`]).
pub(crate) async fn connected(host: &impl Host) {
    WINDOWS.connected(host).await;
}

/// keeper started ([`Windows::tidy`]).
pub(crate) async fn tidy(host: &impl Host) {
    WINDOWS.tidy(host).await;
}

impl Windows {
    /// Show `place` in the window, starting one when there is none and
    /// bringing it forward when there is: whether it is open.
    pub(crate) async fn open(
        &self,
        host: &impl Host,
        place: &WindowPlaceVm,
    ) -> Result<bool, CoreError> {
        let place = Place::of(place)?;
        let mut state = self.state.lock().await;
        let State { open, anew } = &mut *state;
        if let Some(now) = open {
            let same = !*anew && now.origin.origin() == place.origin.origin();
            if same && now.show(&place, self.waits.ready).await {
                tracing::debug!("companion: the open window came forward");
                return Ok(true);
            }
            // It ended or is about to, hangs, is another connection's, or stays
            // on another origin (the server moved).
            if !now.process.stop().await {
                tracing::warn!("companion: the earlier window did not end");
                return Err(window_failed());
            }
            *open = None;
        }
        let fresh = *anew || place.fresh;
        let (now, there) = self.start(host, place, fresh).await?;
        let now = open.insert(now);
        let there = tokio::time::timeout(self.waits.ready, there).await;
        if !matches!(there, Ok(Ok(()))) {
            tracing::warn!("companion: the window did not open");
            // Kept until it is known to be over: no other starts beside it.
            if now.process.stop().await {
                *open = None;
            }
            return Err(window_failed());
        }
        *anew = false;
        tracing::debug!("companion: the window is open");
        Ok(true)
    }

    /// Start a window at `place`, on web data of its own when it is `fresh`;
    /// the receiver is told when it is there.
    async fn start<H: Host>(
        &self,
        host: &H,
        place: Place,
        fresh: bool,
    ) -> Result<(Open, oneshot::Receiver<()>), CoreError> {
        let Some(data_dir) = host.data_dir() else {
            tracing::warn!("companion: no data directory for the window's web data");
            return Err(window_failed());
        };
        let at = data_dir.clone();
        let store = blocking(move || {
            // A first window needs nothing of what is there, whatever it is.
            let kept = if fresh { None } else { data::current(&at)? };
            kept.map_or_else(|| data::make(&at), Ok)
        });
        let store = store.await.map_err(|error| {
            tracing::warn!(%error, "companion: no private web data for the window");
            window_failed()
        })?;
        // What earlier connections left goes now if it can; it is not used
        // either way.
        sweep(host, &data_dir, Some(store)).await;
        let program = host.program().map_err(|error| {
            tracing::warn!(%error, "companion: keeper's own program was not found");
            window_failed()
        })?;
        let at = data_dir.clone();
        let geometry = blocking(move || Ok(data::geometry(&at))).await;
        let start = Start {
            web_data: store.at(&data_dir),
            geometry: geometry.ok().flatten(),
            decorated: host.decorated(),
        };
        let first = [
            // keeper's own look follows the desktop's, always.
            ToWindow::Theme { look: Look::System },
            ToWindow::Go {
                url: place.url.as_str().to_owned(),
            },
        ];
        let (heard, there, said) = listener();
        let process =
            Process::start(&program, &start, first, self.waits, heard).map_err(|error| {
                tracing::warn!(%error, "companion: the window's process did not start");
                window_failed()
            })?;
        let pairing = Arc::new(Mutex::new(Pairing::new(place.origin.clone(), place.url)));
        let (at, word) = (said.stands.clone(), said.word.clone());
        let window = Window {
            host: host.clone(),
            to: process.teller(),
            at: at.clone(),
        };
        follow(window, Arc::clone(&pairing), data_dir, said, process.over());
        let open = Open {
            process,
            origin: place.origin,
            pairing,
            at,
            word,
        };
        Ok((open, there))
    }

    /// End the window, wait until it is over, then remove what it kept, its
    /// sign-in among it, and what earlier ones did.
    pub(crate) async fn disconnected(&self, host: &impl Host) -> Result<(), CoreError> {
        let mut state = self.state.lock().await;
        state.anew = true;
        let data_dir = host.data_dir().ok_or_else(data_left)?;
        // First: were keeper to end here, no later window would find it.
        let at = data_dir.clone();
        if let Err(error) = blocking(move || data::let_go(&at)).await {
            tracing::warn!(%error, "companion: the window's web data could not be let go of");
        }
        if let Some(open) = &mut state.open {
            if !open.process.stop().await {
                tracing::warn!("companion: the window did not end; what it kept stays");
                return Err(data_left());
            }
            state.open = None;
        }
        if !sweep(host, &data_dir, None).await {
            return Err(data_left());
        }
        tracing::info!("companion: the window's web data was removed");
        Ok(())
    }

    /// keeper connected anew: a window of the connection before ends, and
    /// what it kept goes if it can. The next one meets none of it.
    pub(crate) async fn connected(&self, host: &impl Host) {
        // What could not be removed was logged; nothing uses it.
        let _ = self.disconnected(host).await;
    }

    /// Remove what earlier connections left, if anything.
    pub(crate) async fn tidy(&self, host: &impl Host) {
        let state = self.state.lock().await;
        let Some(data_dir) = host.data_dir().filter(|_| state.open.is_none()) else {
            return;
        };
        let at = data_dir.clone();
        match blocking(move || data::current(&at)).await {
            Ok(kept) => {
                sweep(host, &data_dir, kept).await;
            }
            Err(error) => {
                tracing::warn!(%error, "companion: the window's web data could not be read");
            }
        }
    }
}

/// Remove all web data but `kept`: whether none is left.
async fn sweep(host: &impl Host, data_dir: &Path, kept: Option<Store>) -> bool {
    let at = data_dir.to_owned();
    let old = match blocking(move || data::old(&at, kept)).await {
        Ok(old) => old,
        Err(error) => {
            tracing::warn!(%error, "companion: the window's old web data could not be listed");
            return false;
        }
    };
    let mut none = true;
    for (at, store) in old {
        // Before the directory that names it goes.
        if let Some(store) = store {
            if let Err(error) = host.forget_store(store.id()).await {
                tracing::warn!(%error, "companion: a window's old data store could not be removed");
                none = false;
                continue;
            }
        }
        let within = data_dir.to_owned();
        if let Err(error) = blocking(move || data::remove(&within, &at)).await {
            tracing::warn!(%error, "companion: a window's old web data could not be removed");
            none = false;
        }
    }
    none
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)))
}

impl Open {
    /// Take the window to `place` and bring it forward; `false` when it is
    /// over or closed, or is before it did that, and when it does not do it
    /// `within`.
    async fn show(&mut self, place: &Place, within: Duration) -> bool {
        if *self.word.borrow_and_update() == Word::Closed {
            return false;
        }
        // Opened as it is, unless it waits to be signed in.
        if !place.is_home() || self.at.borrow().is_pair() {
            pairing::lock(&self.pairing).want(place.url.clone());
            let url = place.url.as_str().to_owned();
            if !self.process.tell(ToWindow::Go { url }) {
                return false;
            }
        }
        if !self.process.tell(ToWindow::Raise {}) {
            return false;
        }
        let mut over = self.process.over();
        let spoke = tokio::select! {
            // An error is that it can say nothing more.
            spoke = self.word.changed() => spoke.is_ok(),
            _ = over.wait_for(|over| *over) => false,
            () = tokio::time::sleep(within) => {
                tracing::warn!("companion: the window does not come forward");
                false
            }
        };
        let closed = self.word.wait_for(|word| *word == Word::Closed);
        spoke && tokio::time::timeout(CROSSES, closed).await.is_err()
    }
}

/// The open window, for what follows what it says.
struct Window<H> {
    host: H,
    to: mpsc::Sender<ToWindow>,
    at: watch::Receiver<Stands>,
}

impl<H: Host> pairing::Page for Window<H> {
    fn load(&self, url: &Url) {
        let url = url.as_str().to_owned();
        if self.to.try_send(ToWindow::Go { url }).is_err() {
            tracing::warn!("companion: the window does not read what it is told");
        }
    }

    fn waits(&self) -> bool {
        self.at.borrow().is_pair()
    }

    async fn ask(&self) -> bool {
        self.host.ask().await
    }
}

/// What the window said and is still to be done: the last word of itself, of where
/// it stands and how, and a few addresses. However much it says, no more is kept.
struct Said {
    word: watch::Receiver<Word>,
    stands: watch::Receiver<Stands>,
    geometry: watch::Receiver<Option<Geometry>>,
    browse: mpsc::Receiver<Url>,
}

/// Hears the window; the receiver is told once, when it is there.
fn listener() -> (
    impl FnMut(FromWindow) + Send + 'static,
    oneshot::Receiver<()>,
    Said,
) {
    let (ready, there) = oneshot::channel();
    let (speaks, word) = watch::channel(Word::Nothing);
    let (stood, stands) = watch::channel(Stands::default());
    let (stands_so, geometry) = watch::channel(None);
    let (open, browse) = mpsc::channel(BROWSE_MOST);
    let mut ready = Some(ready);
    let heard = move |said| match said {
        FromWindow::Ready {} => {
            if let Some(ready) = ready.take() {
                let _ = ready.send(());
            }
        }
        FromWindow::Raised {} => {
            speaks.send_replace(Word::Came);
        }
        FromWindow::At { path } => stood.send_modify(|at| at.at(path, Instant::now())),
        FromWindow::External { url } => match Url::parse(&url) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => {
                if open.try_send(url).is_err() {
                    tracing::warn!("companion: more addresses at once than the browser is given");
                }
            }
            _ => tracing::warn!("companion: the window asked for what is no web address"),
        },
        FromWindow::Geometry(geometry) => {
            stands_so.send_replace(Some(geometry));
        }
        FromWindow::Closed {} => {
            tracing::debug!("companion: the person closed the window");
            speaks.send_replace(Word::Closed);
        }
    };
    let said = Said {
        word,
        stands,
        geometry,
        browse,
    };
    (heard, there, said)
}

/// Do what the window says, until it is over: each kind apart, since signing
/// in may wait for the person.
fn follow<H: Host>(
    window: Window<H>,
    pairing: Arc<Mutex<Pairing>>,
    data_dir: PathBuf,
    said: Said,
    mut over: watch::Receiver<bool>,
) {
    let Said {
        mut stands,
        mut geometry,
        mut browse,
        ..
    } = said;
    let host = window.host.clone();
    tokio::spawn(async move {
        while let Some(url) = browse.recv().await {
            host.browse(&url);
        }
    });
    tokio::spawn(async move {
        while geometry.changed().await.is_ok() {
            let Some(now) = *geometry.borrow_and_update() else {
                continue;
            };
            let at = data_dir.clone();
            if let Err(error) = blocking(move || data::remember(&at, &now)).await {
                tracing::debug!(%error, "companion: how the window stands was not kept");
            }
        }
    });
    let signing = async move {
        while stands.changed().await.is_ok() {
            let now = stands.borrow_and_update().clone();
            pairing::step(&pairing, &now, &window).await;
        }
    };
    // When it is over nothing more is done for it.
    tokio::spawn(async move {
        tokio::select! {
            () = signing => {}
            _ = over.wait_for(|over| *over) => {}
        }
    });
}

impl Host for tauri::AppHandle {
    fn data_dir(&self) -> Option<PathBuf> {
        crate::ipc::DesktopPlatform.data_dir().ok()
    }

    fn program(&self) -> std::io::Result<PathBuf> {
        own_program()
    }

    #[cfg(target_os = "linux")]
    fn decorated(&self) -> bool {
        // Under a tiling compositor no window of keeper's carries the
        // toolkit's title bar (`Session::decorations`), as the journey window.
        crate::desktop_facts::session().decorations()
    }

    fn browse(&self, url: &Url) {
        use tauri_plugin_opener::OpenerExt as _;
        match self.opener().open_url(url.as_str(), None::<&str>) {
            Ok(()) => tracing::debug!("companion: a web link went to the browser"),
            // The error may name the address.
            Err(_) => tracing::warn!("companion: the browser did not open a web link"),
        }
    }

    async fn ask(&self) -> bool {
        use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};
        let (said, answer) = oneshot::channel();
        self.dialog()
            .message(pairing::ASK_TEXT)
            .title(pairing::ASK_TITLE)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Sign in".to_owned(),
                "Not now".to_owned(),
            ))
            .show(move |yes| {
                let _ = said.send(yes);
            });
        answer.await.unwrap_or(false)
    }

    #[cfg(target_os = "macos")]
    async fn forget_store(&self, id: [u8; 16]) -> Result<(), String> {
        let kept = self.fetch_data_store_identifiers().await;
        if kept.is_ok_and(|kept| !kept.contains(&id)) {
            return Ok(());
        }
        // WebKit's own processes let go of a store a moment after the window
        // that used it is over.
        let mut left = 10;
        loop {
            match self.remove_data_store(id).await {
                Ok(()) => return Ok(()),
                Err(error) if left == 0 => return Err(error.to_string()),
                Err(_) => left -= 1,
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }
}

/// The program this process runs. On Linux one that was replaced while it
/// runs (an update) is still there as what this process is.
fn own_program() -> std::io::Result<PathBuf> {
    let own = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    if !own.is_file() {
        return Ok("/proc/self/exe".into());
    }
    Ok(own)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
