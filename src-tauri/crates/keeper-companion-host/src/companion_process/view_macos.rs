//! The companion window's page on WebKit for macOS (CO/AD-8).
//!
//! `wry` makes the web view on its own data store and asks here where it may
//! go and about the windows it opens. It does not say what a navigation came
//! of, and WebKit's own answer (`WKNavigationAction`) has no word on a
//! person's gesture either, so what `clicks.js` saw decides alone. The windows
//! the page opens are never shown: each is a hidden view that hands the first
//! web address it is sent to over and is gone.
//!
//! The four functions with `unsafe` are listed in
//! `docs/constraints-and-limitations.md`.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{WKContentWorld, WKUserScript, WKUserScriptInjectionTime, WKWebView};
use tao::window::Window;
use url::Url;
use wry::{
    NewWindowFeatures, NewWindowResponse, PageLoadEvent, WebViewBuilder,
    WebViewBuilderExtDarwin as _, WebViewBuilderExtMacos as _, WebViewExtMacOS as _,
};

use super::clicks::{self, Asked, How, Seen, Spent, Verdict};
use super::guard::{self, Way};
use super::messages::FromWindow;
use super::saves::{self, Arriving, Saves};
use super::{data_store, Out, Refused, Told, Wake};

/// How many windows of the page's may wait for their address, and how long:
/// a person may be asked for their consent before one is sent to its address.
const WAITING_MOST: usize = 4;
const WAITING_FOR: Duration = Duration::from_secs(120);

/// How often the page's address is looked at: no word of it comes when the
/// client changes it by itself.
const LOOK: Duration = Duration::from_millis(300);

/// How often, and how long after, an address the page did not get to is
/// loaded again: a client that is still finding its own way, as T3 Code's is
/// right after it was signed in, loads its own first page over what is
/// loading, and `wry` does not say so.
const AGAIN_MOST: u32 = 8;
const AGAIN_AFTER: Duration = Duration::from_secs(1);

const EMPTY: &str = "about:blank";

/// What the page is made with.
pub(super) struct Page {
    /// An address on the origin the page stays on.
    pub(super) origin: Url,
    /// The page's document-start script.
    pub(super) script: String,
    /// Where little is kept on macOS: WebKit takes the identifier its name
    /// stands for ([`data_store`]); a file the page saves arrives here.
    pub(super) web_data: PathBuf,
    pub(super) out: Out,
    pub(super) wake: Wake,
}

pub(super) struct View {
    held: Rc<Held>,
    page: wry::WebView,
    visible: Arc<(Mutex<bool>, Condvar)>,
}

/// A window the page opened: never shown.
struct Waiting {
    id: u64,
    since: Instant,
    view: wry::WebView,
    /// What the page's own document saw when it opened the window, and when
    /// that was.
    seen: Option<(Seen, Instant)>,
    /// The address the window was sent to, and when.
    to: Option<(Url, Instant)>,
}

struct Held {
    /// Set as soon as the view is made, before it loads anything.
    page: OnceCell<Retained<WKWebView>>,
    window: Rc<Window>,
    origin: Url,
    out: Out,
    wake: Wake,
    /// The path keeper was told last.
    at: RefCell<String>,
    /// Where to go once the empty page is there ([`Way::Anew`]).
    next: RefCell<Option<Url>>,
    /// The empty page is there.
    empty: Cell<bool>,
    /// The address keeper sent the page to, until a document of it is there;
    /// how often, and when, it was loaded last.
    wanted: RefCell<Option<(Url, u32, Instant)>>,
    /// What the page was sent to did not load: what stands there is an earlier
    /// document, of which nothing is said until another one is there.
    broken: Cell<bool>,
    waiting: RefCell<Vec<Waiting>>,
    /// Windows that are done with, by id: each goes at the next look, not in
    /// the middle of what it says.
    done: RefCell<Vec<u64>>,
    opened: Cell<u64>,
    /// The clicks that opened the browser.
    spent: RefCell<Spent>,
    saves: Saves,
    arriving: RefCell<Arriving>,
    /// The person is being asked.
    asking: Cell<bool>,
    refused: RefCell<Refused>,
}

impl View {
    pub(super) fn new(window: &Rc<Window>, page: Page) -> Option<Self> {
        let kept = data_store(&page.web_data)?;
        let held = Rc::new(Held {
            page: OnceCell::new(),
            window: Rc::clone(window),
            origin: page.origin,
            out: page.out,
            wake: page.wake,
            at: RefCell::default(),
            next: RefCell::default(),
            empty: Cell::new(false),
            wanted: RefCell::default(),
            broken: Cell::new(false),
            waiting: RefCell::default(),
            done: RefCell::default(),
            opened: Cell::new(0),
            spent: RefCell::default(),
            saves: Saves::new(&page.web_data),
            arriving: RefCell::default(),
            asking: Cell::new(false),
            refused: RefCell::default(),
        });
        let (goes, opens, loads) = (Rc::clone(&held), Rc::clone(&held), Rc::clone(&held));
        let (arrive, arrived) = (Rc::clone(&held), Rc::clone(&held));
        let view = WebViewBuilder::new()
            .with_data_store_identifier(kept)
            .with_initialization_script(page.script)
            .with_devtools(cfg!(debug_assertions))
            .with_navigation_handler(move |to| goes.navigates(&to))
            .with_new_window_req_handler(move |_, features| opens.opens(features))
            .with_download_started_handler(move |url, to| arrive.arrives(&url, to))
            .with_download_completed_handler(move |url, _, whole| arrived.arrived(&url, whole))
            .with_on_page_load_handler(move |event, at| match event {
                PageLoadEvent::Finished if at == EMPTY => {
                    loads.empty.set(true);
                    loads.wake.tell(Told::Look);
                }
                PageLoadEvent::Started => {
                    if at != EMPTY {
                        loads.broken.set(false);
                    }
                    let mut wanted = loads.wanted.borrow_mut();
                    if wanted.as_ref().is_some_and(|(url, ..)| url.as_str() == at) {
                        *wanted = None;
                    }
                }
                // Not the client's own first page while keeper's address is on
                // its way.
                PageLoadEvent::Finished if loads.wanted.borrow().is_none() => {
                    // Where it stands first: a page that is there and stands
                    // nowhere would pass for one that left the sign-in page.
                    loads.stands();
                    loads.out.say(&FromWindow::Drawn {});
                }
                PageLoadEvent::Finished => {}
            })
            .build(&**window)
            .ok()?;
        let web: Retained<WKWebView> = view.webview().into_super();
        watch(&web)?;
        held.page.set(web).ok()?;
        let visible = Arc::new((Mutex::new(true), Condvar::new()));
        let shown = Arc::clone(&visible);
        let wake = held.wake.clone();
        std::thread::spawn(move || loop {
            {
                let (lock, cvar) = &*shown;
                let mut is_visible = lock.lock().unwrap_or_else(PoisonError::into_inner);
                while !*is_visible {
                    is_visible = cvar
                        .wait(is_visible)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            std::thread::sleep(LOOK);
            if *shown.0.lock().unwrap_or_else(PoisonError::into_inner) {
                wake.tell(Told::Look);
            }
        });
        Some(Self {
            held,
            page: view,
            visible,
        })
    }

    pub(super) fn set_visible(&self, visible: bool) {
        let (lock, cvar) = &*self.visible;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let was = std::mem::replace(&mut *state, visible);
        drop(state);
        if visible && !was {
            cvar.notify_all();
            self.held.wake.tell(Told::Look);
        }
    }

    /// Take the page to `url`, moving in place when the client is already loaded.
    pub(super) fn go(&self, url: &Url) {
        let held = &self.held;
        held.stands();
        let next = held.next.borrow_mut().take();
        let loading = held
            .wanted
            .borrow()
            .as_ref()
            .map(|(wanted, ..)| wanted.clone());
        if next.is_none()
            && url.fragment().is_none()
            && loading.as_ref().is_some_and(|wanted| wanted == url)
        {
            return;
        }
        // On its way to another address already: that one is not wanted now.
        let now = if next.is_some() || loading.is_some() {
            None
        } else {
            held.address()
        };
        match guard::way(now.as_ref(), url, held.broken.get()) {
            Way::There => {}
            Way::Navigate => {
                if let Some(script) = guard::navigate_script(url) {
                    *held.wanted.borrow_mut() = None;
                    if self.page.evaluate_script(&script).is_ok() {
                        held.tell_at(url);
                    } else {
                        *held.wanted.borrow_mut() = Some((url.clone(), 0, Instant::now()));
                        self.load(url.as_str());
                    }
                } else {
                    *held.wanted.borrow_mut() = Some((url.clone(), 0, Instant::now()));
                    self.load(url.as_str());
                }
            }
            Way::Load => {
                *held.wanted.borrow_mut() = Some((url.clone(), 0, Instant::now()));
                self.load(url.as_str());
            }
            Way::Anew => {
                *held.wanted.borrow_mut() = None;
                held.empty.set(false);
                *held.next.borrow_mut() = Some(url.clone());
                self.load(EMPTY);
            }
        }
    }

    fn load(&self, url: &str) {
        // An address that parsed is one WebKit takes.
        let _ = self.page.load_url(url);
    }

    /// Look at the page: go on from the empty one, tell keeper where the page
    /// stands, and let go of the windows that are done with.
    pub(super) fn look(&self) {
        let held = &self.held;
        if held.empty.replace(false) {
            let next = held.next.borrow_mut().take();
            if let Some(next) = next {
                *held.wanted.borrow_mut() = Some((next.clone(), 0, Instant::now()));
                self.load(next.as_str());
            }
        }
        let now = Instant::now();
        let late = held
            .wanted
            .borrow()
            .as_ref()
            .filter(|(_, _, at)| now.duration_since(*at) >= AGAIN_AFTER)
            .map(|(url, times, _)| (url.clone(), *times));
        // Only where it stands on something else: what is slow is not lost.
        let lost = late.filter(|(url, _)| held.address().as_ref() != Some(url));
        if let Some((url, times)) = lost {
            if times < AGAIN_MOST {
                *held.wanted.borrow_mut() = Some((url.clone(), times + 1, now));
                self.load(url.as_str());
            } else {
                held.fails();
            }
        }
        held.stands();
        let done = held.done.take();
        let gone: Vec<Waiting> = {
            let mut waiting = held.waiting.borrow_mut();
            let (gone, stay) = waiting
                .drain(..)
                .partition(|w| done.contains(&w.id) || now.duration_since(w.since) >= WAITING_FOR);
            *waiting = stay;
            gone
        };
        // Ended outside the borrow: a view going may say so.
        drop(gone);
    }
}

impl Held {
    fn address(&self) -> Option<Url> {
        address(self.page.get()?)
    }

    /// The page did not get to where keeper sent it, however often it was tried:
    /// where it stands is told anew once it is there again.
    fn fails(&self) {
        *self.wanted.borrow_mut() = None;
        self.broken.set(true);
        self.at.borrow_mut().clear();
        self.out.say(&FromWindow::Failed {});
    }

    /// Tell keeper where the page stands: the path alone, when it changed.
    fn stands(&self) {
        if self.broken.get() {
            return;
        }
        let Some(at) = self.address() else {
            return;
        };
        self.tell_at(&at);
    }

    fn tell_at(&self, at: &Url) {
        if !guard::same_origin(at, &self.origin) || *self.at.borrow() == at.path() {
            return;
        }
        *self.at.borrow_mut() = at.path().to_owned();
        self.out.say(&FromWindow::at(at.path()));
    }

    /// Whether the page, or a frame in it, goes to `to`.
    fn navigates(self: &Rc<Self>, to: &str) -> bool {
        let Ok(to) = Url::parse(to) else {
            return false;
        };
        match guard::navigation(&to, &self.origin) {
            guard::Verdict::Stay => true,
            guard::Verdict::Refuse => false,
            guard::Verdict::Leaves => {
                let held = Rc::clone(self);
                if let Some(page) = self.page.get() {
                    ask(page, clicks::SEEN, move |answer| {
                        if let Some(seen) = answer.as_deref().and_then(Seen::parse) {
                            // A redirect is not told apart: the link that was
                            // clicked says another address, so it is asked.
                            let how = How::Goes { redirect: false };
                            held.decide(&to, how, (&seen, Duration::ZERO));
                        }
                    });
                }
                false
            }
        }
    }

    /// Do what is to be done about `to`, which came `after` the page `saw`
    /// what it did; `true` when where its window came from decides.
    fn decide(&self, to: &Url, how: How, (saw, after): (&Seen, Duration)) -> bool {
        let asked = Asked {
            to,
            how,
            after,
            gesture: None,
        };
        let verdict = clicks::verdict(&asked, saw, &self.spent.borrow());
        match verdict {
            Verdict::Browser { click } => {
                self.spent.borrow_mut().add(click, Instant::now());
                self.browser(to);
            }
            Verdict::Ask => self.ask_person(to, saw.clicked(after)),
            Verdict::Nothing => {}
            Verdict::WhoseWindow => return true,
        }
        false
    }

    fn browser(&self, to: &Url) {
        self.out.say(&FromWindow::External {
            url: to.as_str().to_owned(),
        });
    }

    /// Ask the person about `to`: one question at a time, and none that waits
    /// after a no ([`Refused::waits`]).
    fn ask_person(&self, to: &Url, click: Option<&str>) {
        let host = clicks::host(to);
        let waits = self
            .refused
            .borrow_mut()
            .waits(&host, click, Instant::now());
        if self.asking.get() || waits {
            return;
        }
        self.asking.set(true);
        self.refused.borrow_mut().asks(click, Instant::now());
        let answer = rfd::MessageDialog::new()
            .set_title(clicks::ASK_TITLE)
            .set_description(clicks::ask_text(to))
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                clicks::ASK_YES.to_owned(),
                clicks::ASK_NO.to_owned(),
            ))
            .show();
        self.asking.set(false);
        let yes = match answer {
            rfd::MessageDialogResult::Ok => true,
            rfd::MessageDialogResult::Custom(said) => said == clicks::ASK_YES,
            _ => false,
        };
        if yes {
            self.browser(to);
        } else {
            self.refused.borrow_mut().said_no(host, Instant::now());
        }
    }

    /// A file the page saves is on its way from `url`: where it arrives.
    fn arrives(&self, url: &str, to: &mut PathBuf) -> bool {
        let at = self.saves.begin(to);
        self.arriving.borrow_mut().begin(url, at.clone());
        at.map(|at| *to = at).is_some()
    }

    /// A file from `url` arrived `whole`, or did not: once none from there is
    /// on its way, the person says where each goes, or is told ([`Saves`]).
    fn arrived(&self, url: &str, whole: bool) {
        let ended = self.arriving.borrow_mut().end(url, whole);
        let Some((files, whole)) = ended else {
            return;
        };
        let mut done = whole;
        for at in files {
            if whole {
                let name = at.file_name().unwrap_or_default().to_string_lossy();
                let to = rfd::FileDialog::new()
                    .set_title(saves::ASK_TITLE)
                    .set_file_name(name)
                    .save_file();
                done &= to.is_none_or(|to| saves::put(&at, &to).is_ok());
            }
            self.saves.end(&at);
        }
        if !done {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title(saves::FAILED_TITLE)
                .set_description(saves::FAILED_TEXT)
                .show();
        }
    }

    /// The page opens a window: it gets one, which waits unseen for its
    /// address, so that a page which opens it empty and sends it on later
    /// finds it there.
    fn opens(self: &Rc<Self>, features: NewWindowFeatures) -> NewWindowResponse {
        if self.waiting.borrow().len() >= WAITING_MOST {
            return NewWindowResponse::Deny;
        }
        let id = self.opened.get() + 1;
        self.opened.set(id);
        let held = Rc::clone(self);
        let view = WebViewBuilder::new()
            .with_webview_configuration(features.opener.target_configuration)
            .with_visible(false)
            .with_focused(false)
            .with_navigation_handler(move |to| match Url::parse(&to) {
                Ok(to) if to.scheme() == "about" => true,
                Ok(to) if guard::is_web(&to) => {
                    held.sent(id, to);
                    false
                }
                _ => false,
            })
            // It opens no window of its own.
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .build_as_child(&*self.window);
        let Ok(view) = view else {
            return NewWindowResponse::Deny;
        };
        let webview: Retained<WKWebView> = view.webview().into_super();
        self.waiting.borrow_mut().push(Waiting {
            id,
            since: Instant::now(),
            view,
            seen: None,
            to: None,
        });
        let held = Rc::clone(self);
        if let Some(page) = self.page.get() {
            ask(page, clicks::SEEN, move |answer| {
                let seen = answer.as_deref().and_then(Seen::parse);
                if seen.is_none() {
                    held.done(id);
                }
                let now = Instant::now();
                held.with(id, |waiting| waiting.seen = seen.map(|seen| (seen, now)));
                held.settle(id);
            });
        }
        NewWindowResponse::Create { webview }
    }

    fn with(&self, id: u64, change: impl FnOnce(&mut Waiting)) {
        if let Some(waiting) = self.waiting.borrow_mut().iter_mut().find(|w| w.id == id) {
            change(waiting);
        }
    }

    /// Window `id` was sent to `to`: the first web address it is sent to is
    /// the one it was opened for.
    fn sent(self: &Rc<Self>, id: u64, to: Url) {
        self.with(id, |waiting| {
            waiting.to.get_or_insert_with(|| (to, Instant::now()));
        });
        self.settle(id);
    }

    /// Decide about window `id` once it is known what it was opened for and
    /// what the page saw then; it is gone after that.
    fn settle(self: &Rc<Self>, id: u64) {
        let ready = self
            .waiting
            .borrow()
            .iter()
            .find(|waiting| waiting.id == id)
            .and_then(|w| {
                Some((
                    w.to.clone()?,
                    w.seen.clone()?,
                    w.view.webview().into_super(),
                ))
            });
        let Some(((to, came), (seen, then), view)) = ready else {
            return;
        };
        let after = came.saturating_duration_since(then);
        if !self.decide(&to, How::Opens { own: None }, (&seen, after)) {
            self.done(id);
            return;
        }
        let held = Rc::clone(self);
        ask(&view, clicks::ORIGIN, move |origin| {
            let own = origin.is_some_and(|o| o == held.origin.origin().ascii_serialization());
            held.decide(&to, How::Opens { own: Some(own) }, (&seen, after));
            held.done(id);
        });
    }

    /// Window `id` is gone at the next look.
    fn done(&self, id: u64) {
        self.done.borrow_mut().push(id);
        self.wake.tell(Told::Look);
    }
}

/// keeper's script world: apart from the page's, which reaches nothing in it.
#[allow(unsafe_code)]
fn world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    // SAFETY: `worldWithName:` (macOS 11) takes any string and answers a
    // world, on the main thread, which `mtm` proves.
    unsafe { WKContentWorld::worldWithName(&NSString::from_str(clicks::WORLD), mtm) }
}

/// Run `clicks.js` at every document's start, in [`world`].
#[allow(unsafe_code)]
fn watch(view: &WKWebView) -> Option<()> {
    let mtm = MainThreadMarker::new()?;
    let world = world(mtm);
    // SAFETY: both calls (macOS 11) take objects made here and keep what they
    // need of them; they run on the main thread, which `mtm` proves, before
    // the view loads anything.
    unsafe {
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(clicks::SCRIPT),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
            &world,
        );
        view.configuration()
            .userContentController()
            .addUserScript(&script);
    }
    Some(())
}

/// What `question` is in [`world`] of `view`'s own document, as text; `None`
/// when it does not answer. Then it does not say so either: nothing follows.
#[allow(unsafe_code)]
fn ask(view: &WKWebView, question: &str, then: impl FnOnce(Option<String>) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let then = Cell::new(Some(then));
    let answered = block2::RcBlock::new(move |answer: *mut AnyObject, _: *mut NSError| {
        // SAFETY: WebKit passes nil or an object it keeps for the length of
        // the call.
        let answer = unsafe { answer.as_ref() }
            .and_then(|answer| answer.downcast_ref::<NSString>())
            .map(ToString::to_string);
        if let Some(then) = then.take() {
            then(answer);
        }
    });
    // SAFETY: `evaluateJavaScript:inFrame:inContentWorld:completionHandler:`
    // (macOS 11) takes nil for the main frame and copies the block, which it
    // calls once on the main thread.
    unsafe {
        view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(question),
            None,
            &world(mtm),
            Some(&answered),
        );
    }
}

/// Where `view` stands; `None` where nothing loaded (`wry`'s own `url`
/// panics there).
#[allow(unsafe_code)]
fn address(view: &WKWebView) -> Option<Url> {
    // SAFETY: a property read, on the thread the view lives on: it is not
    // `Send`.
    let at = unsafe { view.URL() }?.absoluteString()?;
    Url::parse(&at.to_string()).ok()
}
