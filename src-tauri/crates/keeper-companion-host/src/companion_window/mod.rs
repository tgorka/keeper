//! The companion window, from keeper's side (CO/AD-8): the companion
//! server's own web client in a window of a process of its own
//! ([`crate::companion_process`]), which holds nothing of keeper's and gives
//! its page no way to call it.
//!
//! - [`Windows::open`] shows the [`WindowPlaceVm`] it is handed: in the
//!   window when there is one (taken there and brought forward), else in a new
//!   one. There is one at most, and one that ended is started again only here.
//!   Opened as it was, a new one begins at the conversation that stood there
//!   last, whose ids are kept in its web data ([`data::last`]).
//!   Only the window's own word that it came forward is that it did: a place
//!   asked for while it ends waits until it is over and has a new one, or it is
//!   said that there is none.
//! - [`Windows::disconnected`] ends it, waits until it is over and then
//!   removes what it kept ([`data`]). What could not be removed is said. No
//!   later window uses it either way: each connection's web data is its own.
//! - [`process`] starts it, tells it and hears it. A one-time code reaches it
//!   over its input alone, never in an argument or a variable.
//! - [`pairing`] signs the page in when it stands on the server's sign-in
//!   page, with [`Host::sign_in`]'s one-time code.
//! - On Linux, where [`prepare`] made room for it, the window is no process:
//!   it is one live view that stands inside keeper's own window
//!   ([`open_inside`]) or in a window of its own ([`open`], [`detach`]) and is
//!   moved between them (AA/AD-2). All of the above holds for it as it is;
//!   [`inside`] is what keeper's page hears of it.
//!
//! It is keeper's window process that starts it, in both of keeper's
//! modes. No line logs the window's address, a code, a conversation or a
//! prompt.

pub mod data;
mod eyes;
mod inside;
#[cfg(test)]
mod live_tests;
pub mod pairing;
mod process;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_companion_api::{CompanionInsideState, CompanionInsideVm, WindowPlaceVm};
use keeper_runtime_api::{ErrorCode, OpError};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::companion_process::messages::{FromWindow, Geometry, Look, ToWindow};
use crate::companion_process::Start;
use data::Store;
pub use eyes::{Conversation, Front};
use eyes::{Eyes, Own};
use inside::Board;
use pairing::{Pairing, SignIn, Stands};
use process::{Process, Waits};

/// The window's label in keeper's own rules: no window of keeper's has it,
/// and `window_gate` gives it nothing.
pub const LABEL: &str = "companion";

/// What the window needs of the process that starts it: keeper's own, or a
/// test's.
pub trait Host: Clone + Send + Sync + 'static {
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
    /// Ask the companion module for a one-time sign-in code; `confirmed` once
    /// the person said yes.
    fn sign_in(
        &self,
        confirmed: bool,
    ) -> impl std::future::Future<Output = Result<SignIn, OpError>> + Send;
    /// Remove web data where WebKit keeps it apart from the data directory
    /// (macOS: the data store of this identifier); nothing elsewhere.
    fn forget_store(
        &self,
        _id: [u8; 16],
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        std::future::ready(Ok(()))
    }
    /// The page inside keeper's window is so now: tell keeper's own page.
    fn inside(&self, _vm: &CompanionInsideVm) {}
    /// The person left it by a key; keeper's page has the focus.
    fn left(&self, _back: bool, _shrink: bool) {}
    /// The person pressed the key for full screen in it.
    fn full_screen(&self) {}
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
    fn of(place: &WindowPlaceVm) -> Result<Self, OpError> {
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

fn window_failed() -> OpError {
    OpError::new(
        ErrorCode::Internal,
        "window_failed",
        "keeper could not open the companion window",
    )
}

/// What the window kept is still there after it was to go.
fn data_left() -> OpError {
    OpError::new(
        ErrorCode::Internal,
        "window_data_left",
        "keeper could not remove all the companion window kept, its sign-in among it: the folder \
         companion/window in keeper's data folder. No later window uses it, and keeper tries to \
         remove it again when it starts and when you open the window.",
    )
}

/// The window that is open.
struct Open {
    process: Process,
    origin: Url,
    pairing: Arc<Mutex<Pairing>>,
    /// Where its page stands.
    at: watch::Receiver<Stands>,
    word: watch::Receiver<Word>,
    /// What [`Board`] calls it, when it is a view in keeper's own process.
    view: Option<u64>,
    /// Persistence tasks (`signing` / `geometry`) drained when the window ends.
    writers: Vec<tokio::task::JoinHandle<()>>,
}

impl Open {
    /// Stop the window process and drain its persistence workers so no delayed
    /// write can publish stale state after a close or reopen. Handles stay in
    /// `self.writers` until joined so cancelling `stop` never drops them.
    async fn stop(&mut self) -> bool {
        if !self.process.stop().await {
            return false;
        }
        while let Some(task) = self.writers.last_mut() {
            let _ = task.await;
            self.writers.pop();
        }
        true
    }
}

/// The window's last word of itself; said again, it is a new one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Nothing,
    /// It came forward.
    Came,
    /// The person closed it; its process stays warm, hidden.
    Hidden,
    /// The window ended.
    Closed,
}

/// The companion window: one at most.
#[derive(Default)]
pub struct Windows {
    state: tokio::sync::Mutex<State>,
    sweeping: Arc<tokio::sync::Mutex<()>>,
    /// Serializes persistence reads/writes of `last` and `geometry` across
    /// consecutive windows.
    writes: Arc<tokio::sync::Mutex<()>>,
    waits: Waits,
    board: Board,
    own: Arc<watch::Sender<Own>>,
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

/// No page is laid in keeper's own process here, ever: kept, since a channel
/// whose sender went would end who listens.
#[cfg(not(target_os = "linux"))]
static NOT_LAID: std::sync::LazyLock<(watch::Sender<bool>, watch::Sender<()>)> =
    std::sync::LazyLock::new(Default::default);

/// Show `place` in the companion window: whether it is open.
pub async fn open(host: &impl Host, place: &WindowPlaceVm) -> Result<bool, OpError> {
    WINDOWS.open(host, place, false).await
}

/// Show `place` inside keeper's own window: whether it is open.
pub async fn open_inside(host: &impl Host, place: &WindowPlaceVm) -> Result<bool, OpError> {
    if !can_lay() {
        return Err(window_failed());
    }
    WINDOWS.open(host, place, true).await
}

/// Give the page inside keeper's window a window of its own, as it is
/// ([`Windows::detach`]).
pub async fn detach(host: &impl Host) -> Result<bool, OpError> {
    WINDOWS.detach(host).await
}

/// How the page inside keeper's window is now.
#[must_use]
pub fn inside() -> CompanionInsideVm {
    WINDOWS.board.vm()
}

/// Bring keeper's window up over another program for a notice the person
/// pressed, which `act` does: no key held or typed there reaches a page.
pub fn raise(act: impl FnOnce() + Send + 'static) {
    #[cfg(target_os = "linux")]
    crate::companion_process::inside::raise(act);
    #[cfg(not(target_os = "linux"))]
    act();
}

/// The conversation before the person: on the screen, in the window that has
/// the focus. Now and at each change.
pub fn before_the_person() -> watch::Receiver<Option<Front>> {
    let (said, before) = watch::channel(None);
    tokio::spawn(WINDOWS.eyes().follow(said));
    before
}

/// Whether the page can stand inside keeper's own window: on Linux, where
/// [`prepare`] made room for it.
#[must_use]
pub fn can_lay() -> bool {
    #[cfg(target_os = "linux")]
    return crate::companion_process::inside::there();
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(target_os = "linux")]
pub use crate::companion_process::inside::prepare;
#[cfg(target_os = "linux")]
pub use crate::companion_process::placement::Rect;

/// keeper's page shows the page inside its window at `rect`, or hides it.
#[cfg(target_os = "linux")]
pub fn place_inside(rect: Rect, shown: bool) {
    crate::companion_process::inside::place(rect, shown);
}

/// keeper may quit or lock now: wait until the page inside its window, if any,
/// wrote down what the person typed a moment ago. Returns `true` only when no
/// companion page is open or the page confirmed within the bound; `false` on
/// timeout, evaluation error, or a dropped GTK channel.
#[cfg(target_os = "linux")]
pub async fn write_down() -> bool {
    if !can_lay() {
        return true;
    }
    let (written, done) = oneshot::channel();
    crate::companion_process::inside::write_down(move |confirmed| {
        let _ = written.send(confirmed);
    });
    matches!(
        tokio::time::timeout(Duration::from_secs(2), done).await,
        Ok(Ok(true))
    )
}

/// The keyboard goes into the page inside keeper's window.
#[cfg(target_os = "linux")]
pub fn focus_inside() {
    crate::companion_process::inside::focus();
}

/// The person disconnected the companion ([`Windows::disconnected`]): what they
/// were told of it is forgotten too.
pub async fn disconnected(host: &impl Host) -> Result<(), OpError> {
    let done = WINDOWS.disconnected(host).await;
    if let Some(data_dir) = host.data_dir() {
        crate::companion_notices::forget(data_dir).await;
    }
    done
}

/// keeper connected to the companion anew ([`Windows::connected`]).
pub async fn connected(host: &impl Host) {
    WINDOWS.connected(host).await;
}

/// keeper started ([`Windows::tidy`]).
pub async fn tidy(host: &impl Host) {
    WINDOWS.tidy(host).await;
}

impl Windows {
    fn eyes(&self) -> Eyes {
        #[cfg(target_os = "linux")]
        let (faced, touched) = {
            use crate::companion_process::inside;
            (inside::faced(), inside::touched())
        };
        #[cfg(not(target_os = "linux"))]
        let (faced, touched) = (NOT_LAID.0.subscribe(), NOT_LAID.1.subscribe());
        Eyes {
            laid: self.board.follow(),
            faced,
            touched,
            own: self.own.subscribe(),
        }
    }

    /// Show `place` in the window, starting one when there is none and
    /// bringing it forward when there is: whether it is open.
    /// `inside` is where a view in keeper's own process stands from then on.
    pub async fn open(
        &self,
        host: &impl Host,
        place: &WindowPlaceVm,
        inside: bool,
    ) -> Result<bool, OpError> {
        let mut place = Place::of(place)?;
        let mut state = self.state.lock().await;
        let State { open, anew } = &mut *state;
        if let Some(now) = open {
            let same = !*anew && now.origin.origin() == place.origin.origin();
            if same {
                let again = self.board.failed();
                self.goes(host, now, &place, inside);
                if now.show(&place, inside, again, self.waits.ready).await {
                    tracing::debug!("companion: the open window came forward");
                    return Ok(true);
                }
            }
            // It ended or is about to, hangs, is another connection's, or stays
            // on another origin (the server moved).
            if !now.stop().await {
                tracing::warn!("companion: the earlier window did not end");
                return Err(window_failed());
            }
            *open = None;
            self.board.turn(host, CompanionInsideVm::default());
        }
        let fresh = *anew || place.fresh;
        if !fresh && place.is_home() {
            // As it was, when keeper ran before: at that address from the start.
            let _writes = self.writes.lock().await;
            place.url = stood(host, &place.origin).await.unwrap_or(place.url);
        }
        let (now, there) = match self.start(host, place, fresh, inside).await {
            Ok(started) => started,
            Err(failed) => {
                let (lingering, error) = *failed;
                *open = lingering;
                self.board.turn(host, CompanionInsideVm::default());
                return Err(error);
            }
        };
        let now = open.insert(now);
        let there = tokio::time::timeout(self.waits.ready, there).await;
        if !matches!(there, Ok(Ok(()))) {
            tracing::warn!("companion: the window did not open");
            // Kept until it is known to be over: no other starts beside it.
            if now.stop().await {
                *open = None;
            }
            self.board.turn(host, CompanionInsideVm::default());
            return Err(window_failed());
        }
        *anew = false;
        tracing::debug!("companion: the window is open");
        Ok(true)
    }

    /// Say where a view in keeper's own process is taken now.
    fn goes(&self, host: &impl Host, now: &Open, place: &Place, inside: bool) {
        let Some(view) = now.view else { return };
        self.board.change(host, view, |vm| {
            vm.place = inside::place(inside);
            if vm.state == CompanionInsideState::Failed {
                vm.state = CompanionInsideState::Starting;
                if !place.is_home() {
                    (vm.thread_id, vm.environment_id) = inside::conversation(&place.url);
                }
            }
        });
    }

    /// Give the view inside keeper's window a window of its own, as it is and
    /// where it is: whether there was one.
    pub async fn detach(&self, host: &impl Host) -> Result<bool, OpError> {
        let mut state = self.state.lock().await;
        let Some((now, view)) = state
            .open
            .as_mut()
            .and_then(|now| now.view.map(|view| (now, view)))
        else {
            return Ok(false);
        };
        if self.board.failed() {
            // Its page is not there any more and forgot where it was: keeper
            // knows, and the one that comes goes there.
            let was = {
                let mut pairing = pairing::lock(&now.pairing);
                let was = pairing.is_at(&now.at.borrow());
                pairing.want(was.clone());
                was.as_str().to_owned()
            };
            if !now.process.tell(ToWindow::Stand { inside: false })
                || !now.process.tell(ToWindow::Go { url: was })
            {
                return Err(window_failed());
            }
        }
        if !now.comes(false, self.waits.ready).await {
            return Err(window_failed());
        }
        self.board
            .change(host, view, |vm| vm.place = inside::place(false));
        Ok(true)
    }

    /// Start a window at `place`, on web data of its own when it is `fresh`;
    /// the receiver is told when it is there. When `place.fresh` is true, the
    /// child process boots in parallel with minting the initial `/pair` code
    /// so the window navigates directly to `/pair#token=…`.
    async fn start<H: Host>(
        &self,
        host: &H,
        place: Place,
        fresh: bool,
        inside: bool,
    ) -> Result<(Open, oneshot::Receiver<()>), Box<(Option<Open>, OpError)>> {
        let pre_mint = place.fresh;
        let view = can_lay().then(|| {
            let (thread_id, environment_id) = inside::conversation(&place.url);
            let vm = CompanionInsideVm {
                state: CompanionInsideState::Starting,
                place: inside::place(inside),
                thread_id,
                environment_id,
            };
            self.board.turn(host, vm)
        });
        let initial_url = (!pre_mint).then(|| place.url.as_str().to_owned());
        let boot = async {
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
            // What earlier connections left goes in the background so it never
            // holds up starting the window; it is not used either way.
            let (sweep_host, sweep_dir, sweeping) =
                (host.clone(), data_dir.clone(), Arc::clone(&self.sweeping));
            tokio::spawn(async move {
                let _guard = sweeping.lock().await;
                sweep(&sweep_host, &sweep_dir, Some(store)).await;
            });
            let at = data_dir.clone();
            let geometry = {
                let _writes = self.writes.lock().await;
                blocking(move || Ok(data::geometry(&at))).await
            };
            let start = Start {
                web_data: store.at(&data_dir),
                geometry: geometry.ok().flatten(),
                decorated: host.decorated(),
            };
            // keeper's own look follows the desktop's, always.
            let first = std::iter::once(ToWindow::Theme { look: Look::System })
                .chain(initial_url.map(|url| ToWindow::Go { url }));
            let (heard, there, said) = listener(view.is_none().then(|| Arc::clone(&self.own)));
            let web_data = start.web_data.clone();
            #[cfg(target_os = "linux")]
            if view.is_some() {
                let first = std::iter::once(ToWindow::Stand { inside }).chain(first);
                let process = Process::lay(start, first, self.waits, heard);
                return Ok((process, data_dir, web_data, there, said));
            }
            let program = host.program().map_err(|error| {
                tracing::warn!(%error, "companion: keeper's own program was not found");
                window_failed()
            })?;
            let process =
                Process::start(&program, &start, first, self.waits, heard).map_err(|error| {
                    tracing::warn!(%error, "companion: the window's process did not start");
                    window_failed()
                })?;
            Ok((process, data_dir, web_data, there, said))
        };
        let mint = async {
            if !pre_mint {
                return Ok(None);
            }
            match tokio::time::timeout(self.waits.ready, host.sign_in(false)).await {
                Ok(Ok(answer)) => Ok(Some(answer)),
                Ok(Err(error)) => {
                    tracing::warn!(
                        code = %error.code.as_str(),
                        reason = %error.reason,
                        "companion: the window could not be signed in"
                    );
                    Err(error)
                }
                Err(_) => {
                    tracing::warn!("companion: signing the window in timed out");
                    Err(window_failed())
                }
            }
        };
        // Spawn the child process first so any local boot error (`data_dir`,
        // `data::make`, `program`, `Process::start`) fails before minting a
        // one-time `/pair` code (avoiding unconsumed tokens or false 30-day
        // `WindowSession::Holds` state). Once spawned, the child boots WebKit /
        // WKWebView concurrently in the OS while `host.sign_in(false)` runs.
        let (process, data_dir, web_data, there, said) =
            boot.await.map_err(|error| Box::new((None, error)))?;
        let minted = mint.await;
        let mut pairing = Pairing::new(place.origin.clone(), place.url.clone());
        let first_go = match minted {
            Ok(Some(SignIn::At(code))) => match pairing.pre_sign(&code) {
                Some(pair_url) => Ok(Some(pair_url.as_str().to_owned())),
                None => Err(window_failed()),
            },
            Ok(Some(SignIn::AskFirst)) => Ok(Some(place.url.as_str().to_owned())),
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        let pairing = Arc::new(Mutex::new(pairing));
        let (at, word) = (said.stands.clone(), said.word.clone());
        let mut open = Open {
            process,
            origin: place.origin,
            pairing: Arc::clone(&pairing),
            at: at.clone(),
            word,
            view,
            writers: Vec::new(),
        };
        let go_url = match first_go {
            Ok(url) => url,
            Err(error) => {
                let lingering = (!open.stop().await).then_some(open);
                return Err(Box::new((lingering, error)));
            }
        };
        if let Some(url) = go_url {
            if !open.process.tell(ToWindow::Go { url }) {
                let lingering = (!open.stop().await).then_some(open);
                return Err(Box::new((lingering, window_failed())));
            }
        }
        let window = Window {
            host: host.clone(),
            to: open.process.teller(),
            at,
        };
        let board = view.map(|view| (self.board.clone(), view));
        if view.is_none() {
            // One that ended without a word is before nobody.
            let (own, mut over) = (Arc::clone(&self.own), open.process.over());
            tokio::spawn(async move {
                let _ = over.wait_for(|over| *over).await;
                own.send_replace(Own::default());
            });
        }
        let kept = (data_dir, web_data);
        open.writers = follow(
            window,
            pairing,
            kept,
            said,
            open.process.over(),
            board,
            Arc::clone(&self.writes),
        );
        Ok((open, there))
    }

    /// End the window, wait until it is over, then remove what it kept, its
    /// sign-in among it, and what earlier ones did.
    pub async fn disconnected(&self, host: &impl Host) -> Result<(), OpError> {
        let mut state = self.state.lock().await;
        state.anew = true;
        let data_dir = host.data_dir().ok_or_else(data_left)?;
        // First: were keeper to end here, no later window would find it.
        let at = data_dir.clone();
        if let Err(error) = blocking(move || data::let_go(&at)).await {
            tracing::warn!(%error, "companion: the window's web data could not be let go of");
        }
        if let Some(open) = &mut state.open {
            if !open.stop().await {
                tracing::warn!("companion: the window did not end; what it kept stays");
                return Err(data_left());
            }
            state.open = None;
            self.board.turn(host, CompanionInsideVm::default());
        }
        let _writes = self.writes.lock().await;
        let _guard = self.sweeping.lock().await;
        if !sweep(host, &data_dir, None).await {
            return Err(data_left());
        }
        tracing::info!("companion: the window's web data was removed");
        Ok(())
    }

    /// keeper connected anew: a window of the connection before ends, and
    /// what it kept goes if it can. The next one meets none of it.
    pub async fn connected(&self, host: &impl Host) {
        // What could not be removed was logged; nothing uses it.
        let _ = self.disconnected(host).await;
    }

    /// Remove what earlier connections left, if anything.
    pub async fn tidy(&self, host: &impl Host) {
        let state = self.state.lock().await;
        let Some(data_dir) = host.data_dir().filter(|_| state.open.is_none()) else {
            return;
        };
        let _guard = self.sweeping.lock().await;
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

/// The address of the conversation that stood in the last window of this
/// connection, if one did.
async fn stood(host: &impl Host, origin: &Url) -> Option<Url> {
    let data_dir = host.data_dir()?;
    let read = blocking(move || {
        let store = data::current(&data_dir)?;
        Ok(store.and_then(|store| data::last(&store.at(&data_dir))))
    });
    inside::address(origin, &read.await.ok()??)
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
    /// over or closed, or ends before it did that, and when it does not do it
    /// `within`. `again`: its page is not there any more, and is loaded anew.
    async fn show(&mut self, place: &Place, inside: bool, again: bool, within: Duration) -> bool {
        if !self.process.runs() || *self.word.borrow_and_update() == Word::Closed {
            return false;
        }
        // A page that ended or did not load says so, a sign-in among it. One whose
        // code came to nothing without a word is tried again after as long as a
        // page may be on its way: a slow one keeps its code until then.
        let again = again || self.at.borrow().failed;
        let named = (!place.is_home()).then(|| place.url.clone());
        if !again && pairing::lock(&self.pairing).wants_after(inside::STARTS_WITHIN, named) {
            return self.comes(inside, within).await;
        }
        // Opened as it is, unless it waits to be signed in.
        if !place.is_home() || again || self.at.borrow().is_pair() {
            let url = {
                let mut pairing = pairing::lock(&self.pairing);
                let was = pairing.is_at(&self.at.borrow());
                let to = if place.is_home() && again {
                    was
                } else {
                    place.url.clone()
                };
                pairing.want(to.clone());
                to.as_str().to_owned()
            };
            // Where it is to stand first: the view that is there then loads it.
            if self.view.is_some() && !self.process.tell(ToWindow::Stand { inside }) {
                return false;
            }
            if !self.process.tell(ToWindow::Go { url }) {
                return false;
            }
        }
        self.comes(inside, within).await
    }

    /// Bring the window forward, a view in keeper's own process where it is to
    /// stand; `false` as [`Open::show`].
    async fn comes(&mut self, inside: bool, within: Duration) -> bool {
        self.word.borrow_and_update();
        if self.view.is_some() && !self.process.tell(ToWindow::Stand { inside }) {
            return false;
        }
        if !self.process.tell(ToWindow::Raise {}) {
            return false;
        }
        let mut over = self.process.over();
        let came = async {
            while self.word.changed().await.is_ok() {
                match *self.word.borrow_and_update() {
                    Word::Came => return true,
                    Word::Closed => return false,
                    Word::Nothing | Word::Hidden => {}
                }
            }
            false
        };
        let shown = tokio::select! {
            shown = came => shown,
            _ = over.wait_for(|over| *over) => false,
            () = tokio::time::sleep(within) => {
                tracing::warn!("companion: the window does not come forward");
                false
            }
        };
        shown && !*over.borrow() && *self.word.borrow() != Word::Closed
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
        // Nobody is asked about a view they do not look at; opened again, it
        // asks then.
        #[cfg(target_os = "linux")]
        if can_lay() && !crate::companion_process::inside::looked_at() {
            tracing::debug!("companion: a view nobody looks at is to be signed in");
            return false;
        }
        self.host.ask().await
    }

    async fn sign_in(&self, confirmed: bool) -> Result<SignIn, OpError> {
        self.host.sign_in(confirmed).await
    }
}

/// What the window said and is still to be done: the last word of itself, of where
/// it stands and how, and a few addresses. However much it says, no more is kept.
struct Said {
    word: watch::Receiver<Word>,
    stands: watch::Receiver<Stands>,
    geometry: watch::Receiver<Option<Geometry>>,
    browse: mpsc::Receiver<Url>,
    keys: mpsc::Receiver<Key>,
}

/// A key keeper took in the view inside its window.
#[derive(Clone, Copy)]
enum Key {
    Leave { back: bool, shrink: bool },
    FullScreen,
}

/// Hears the window; the receiver is told once, when it is there. `own` keeps
/// what one with a process of its own says of itself.
fn listener(
    own: Option<Arc<watch::Sender<Own>>>,
) -> (
    impl FnMut(FromWindow) + Send + 'static,
    oneshot::Receiver<()>,
    Said,
) {
    let (ready, there) = oneshot::channel();
    let (speaks, word) = watch::channel(Word::Nothing);
    let (stood, stands) = watch::channel(Stands::default());
    let (stands_so, geometry) = watch::channel(None);
    let (open, browse) = mpsc::channel(BROWSE_MOST);
    let (pressed, keys) = mpsc::channel(BROWSE_MOST);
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
        FromWindow::At { path } => {
            if let Some(own) = &own {
                own.send_modify(|own| own.path.clone_from(&path));
            }
            stood.send_modify(|at| at.at(path, Instant::now()));
        }
        FromWindow::Focus { on } => {
            if let Some(own) = &own {
                own.send_modify(|own| own.focused = on);
            }
        }
        FromWindow::Drawn {} => {
            if let Some(own) = &own {
                own.send_modify(|own| own.drawn = true);
            }
            stood.send_modify(Stands::drew);
        }
        FromWindow::Failed {} => {
            if let Some(own) = &own {
                own.send_modify(|own| own.drawn = false);
            }
            tracing::warn!("companion: the window's page ended, hangs or did not load");
            stood.send_modify(Stands::fails);
        }
        FromWindow::Leave { back, shrink } => {
            let _ = pressed.try_send(Key::Leave { back, shrink });
        }
        FromWindow::FullScreen {} => {
            let _ = pressed.try_send(Key::FullScreen);
        }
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
        FromWindow::Hidden {} => {
            tracing::debug!("companion: the person hid the window");
            speaks.send_replace(Word::Hidden);
        }
        FromWindow::Closed {} => {
            tracing::debug!("companion: the window closed");
            speaks.send_replace(Word::Closed);
        }
    };
    let said = Said {
        word,
        stands,
        geometry,
        browse,
        keys,
    };
    (heard, there, said)
}

/// Do what the window says, until it is over: each kind apart, since signing
/// in may wait for the person.
fn follow<H: Host>(
    window: Window<H>,
    pairing: Arc<Mutex<Pairing>>,
    (data_dir, web_data): (PathBuf, PathBuf),
    said: Said,
    mut over: watch::Receiver<bool>,
    board: Option<(Board, u64)>,
    writes: Arc<tokio::sync::Mutex<()>>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let Said {
        mut stands,
        mut geometry,
        mut browse,
        mut word,
        mut keys,
    } = said;
    let host = window.host.clone();
    let hears = host.clone();
    tokio::spawn(async move {
        while let Some(key) = keys.recv().await {
            match key {
                Key::Leave { back, shrink } => hears.left(back, shrink),
                Key::FullScreen => hears.full_screen(),
            }
        }
    });
    if let Some((board, view)) = board.clone() {
        // Its own window closed: the view is back in keeper's.
        let host = host.clone();
        tokio::spawn(async move {
            while word.changed().await.is_ok() {
                if *word.borrow_and_update() == Word::Hidden {
                    board.change(&host, view, |vm| vm.place = inside::place(true));
                }
            }
        });
    }
    tokio::spawn(async move {
        while let Some(url) = browse.recv().await {
            host.browse(&url);
        }
    });
    let mut geom_over = over.clone();
    let geom_writes = Arc::clone(&writes);
    let geom_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = geom_over.wait_for(|over| *over) => break,
                changed = geometry.changed() => if changed.is_err() { break },
            }
            let Some(now) = *geometry.borrow_and_update() else {
                continue;
            };
            let _guard = geom_writes.lock().await;
            if *geom_over.borrow() {
                break;
            }
            let at = data_dir.clone();
            if let Err(error) = blocking(move || data::remember(&at, &now)).await {
                tracing::debug!(%error, "companion: how the window stands was not kept");
            }
        }
    });
    let told = board.clone();
    let ends = window.host.clone();
    let signing_task = tokio::spawn(async move {
        let mut starting = board.is_some();
        let mut last = inside::Last::Same;
        loop {
            let late = async {
                if starting {
                    tokio::time::sleep(inside::STARTS_WITHIN).await;
                } else {
                    std::future::pending().await
                }
            };
            tokio::select! {
                biased;
                _ = over.wait_for(|over| *over) => break,
                changed = stands.changed() => if changed.is_err() { break },
                () = late => {
                    starting = false;
                    if let Some((board, view)) = &board {
                        board.change(&window.host, *view, |vm| {
                            if vm.state == CompanionInsideState::Starting {
                                vm.state = CompanionInsideState::Failed;
                            }
                        });
                    }
                    continue;
                }
            }
            let now = stands.borrow_and_update().clone();
            let signed = tokio::select! {
                biased;
                _ = over.wait_for(|over| *over) => break,
                signed = pairing::step(&pairing, &now, &window) => signed,
            };
            // What it stands at by now: a question may have taken a while.
            let now = stands.borrow().clone();
            let there = inside::last(&now, &pairing::lock(&pairing));
            if there != inside::Last::Same && there != last {
                let _guard = writes.lock().await;
                if *over.borrow() {
                    break;
                }
                let at = web_data.clone();
                let ids = match &there {
                    inside::Last::Conversation(ids) => Some(ids.clone()),
                    _ => None,
                };
                match blocking(move || data::stands(&at, ids.as_ref())).await {
                    Ok(()) => last = there,
                    Err(error) => {
                        tracing::debug!(%error, "companion: the last conversation was not kept");
                    }
                }
            }
            let Some((board, view)) = &board else {
                continue;
            };
            let (state, at) = {
                let pairing = pairing::lock(&pairing);
                (inside::state(&now, &pairing, signed), pairing.is_at(&now))
            };
            starting = state == CompanionInsideState::Starting;
            board.change(&window.host, *view, |vm| {
                vm.state = state;
                (vm.thread_id, vm.environment_id) = inside::conversation(&at);
            });
        }
        if let Some((board, view)) = told {
            board.change(&ends, view, |vm| *vm = CompanionInsideVm::default());
        }
    });
    vec![geom_task, signing_task]
}

/// The program this process runs. On Linux one that was replaced while it
/// runs (an update) is still there as what this process is.
pub fn own_program() -> std::io::Result<PathBuf> {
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
