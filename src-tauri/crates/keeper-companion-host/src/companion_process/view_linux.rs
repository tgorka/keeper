//! The companion window's page on WebKitGTK (CO/AD-8).
//!
//! `wry` makes the web view and its web data; everything that decides is
//! connected to the view itself here, before it loads anything: where it may
//! go, what a web address elsewhere came of (WebKit's word on the person's
//! gesture with what `clicks.js` saw), and the windows the page opens, which
//! are never shown: each is an empty view that hands the first web address it
//! is sent to over and is gone.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use javascriptcore::ValueExt as _;
use tao::platform::unix::WindowExtUnix as _;
use tao::window::Window;
use url::Url;
use webkit2gtk::{
    Download, DownloadExt as _, LoadEvent, NavigationAction, NavigationPolicyDecision,
    NavigationPolicyDecisionExt as _, PolicyDecision, PolicyDecisionExt as _, PolicyDecisionType,
    SettingsExt as _, URIRequestExt as _, URIResponseExt as _, UserContentInjectedFrames,
    UserContentManager, UserContentManagerExt as _, UserScript, UserScriptInjectionTime,
    WebContextExt as _, WebView, WebViewExt as _,
};
use wry::{WebViewBuilderExtUnix as _, WebViewExtUnix as _};

use super::clicks::{self, Asked, How, Seen, Spent, Verdict};
use super::guard::{self, Way};
use super::messages::FromWindow;
use super::saves::{self, Saves};
use super::{Out, Refused, Told, Wake};

/// How many windows of the page's may wait for their address, and how long:
/// a person may be asked for their consent before one is sent to its address.
const WAITING_MOST: usize = 4;
const WAITING_FOR: Duration = Duration::from_secs(120);

/// How often, and how long after, an address the page gave up is loaded
/// again.
const AGAIN_MOST: u32 = 8;
const AGAIN_AFTER: Duration = Duration::from_millis(250);

const EMPTY: &str = "about:blank";

/// What the page is made with.
pub(super) struct Page {
    /// An address on the origin the page stays on.
    pub(super) origin: Url,
    /// The page's document-start script.
    pub(super) script: String,
    pub(super) web_data: PathBuf,
    pub(super) out: Out,
    pub(super) wake: Wake,
}

pub(super) struct View {
    held: Rc<Held>,
    _view: wry::WebView,
    _context: wry::WebContext,
}

/// A window the page opened: never shown. Its page ends with it (`wry`
/// destroys a view it lets go of).
struct Waiting {
    id: u64,
    view: wry::WebView,
    /// What holds the view: it goes when nothing does.
    _holder: gtk::Box,
    gesture: bool,
    /// What the page's own document saw when it opened the window, and when
    /// that was.
    seen: Option<(Seen, Instant)>,
    /// The address the window was sent to, and when.
    to: Option<(Url, Instant)>,
}

struct Held {
    page: WebView,
    window: gtk::ApplicationWindow,
    origin: Url,
    out: Out,
    /// The path keeper was told last.
    at: RefCell<String>,
    /// Where to go once the empty page is there ([`Way::Anew`]).
    next: RefCell<Option<Url>>,
    /// The address keeper sent the page to, until it is there, and how often
    /// it was sent again ([`Held::again`]).
    wanted: RefCell<Option<(Url, u32)>>,
    /// What the page was sent to did not load, or its process ended.
    broken: Cell<bool>,
    waiting: RefCell<Vec<Waiting>>,
    opened: Cell<u64>,
    spent: RefCell<Spent>,
    saves: Rc<Saves>,
    /// Where the person is being asked to save files.
    saving: RefCell<Vec<gtk::FileChooserNative>>,
    /// The person is being asked.
    asking: Cell<bool>,
    refused: RefCell<Refused>,
}

impl View {
    pub(super) fn new(window: &Rc<Window>, page: Page) -> Option<Self> {
        let saves = Rc::new(Saves::new(&page.web_data));
        let arrive = Rc::clone(&saves);
        let mut context = wry::WebContext::new(Some(page.web_data));
        let view = wry::WebViewBuilder::new_with_web_context(&mut context)
            .with_initialization_script(page.script)
            .with_devtools(cfg!(debug_assertions))
            // `wry` answers WebKit's question where a file goes, ours being
            // the later one.
            .with_download_started_handler(move |_, to| {
                let at = arrive.begin(to);
                at.map(|at| *to = at).is_some()
            })
            .build_gtk(window.default_vbox()?)
            .ok()?;
        let web = view.webview();
        unheard(&web)?.add_script(&UserScript::for_world(
            clicks::SCRIPT,
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            clicks::WORLD,
            &[],
            &[],
        ));
        // Every window a page opens is asked about here, the ones no click
        // led to among them, instead of WebKit dropping those unsaid.
        webkit2gtk::WebViewExt::settings(&web)?.set_javascript_can_open_windows_automatically(true);
        let held = Rc::new(Held {
            page: web,
            window: window.gtk_window().clone(),
            origin: page.origin,
            out: page.out,
            at: RefCell::default(),
            next: RefCell::default(),
            wanted: RefCell::default(),
            broken: Cell::new(false),
            waiting: RefCell::default(),
            opened: Cell::new(0),
            spent: RefCell::default(),
            saves,
            saving: RefCell::default(),
            asking: Cell::new(false),
            refused: RefCell::default(),
        });
        held.connect(page.wake);
        Some(Self {
            held,
            _view: view,
            _context: context,
        })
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
            .map(|(wanted, _)| wanted.clone());
        if next.is_none()
            && url.fragment().is_none()
            && loading.as_ref().is_some_and(|wanted| wanted == url)
        {
            return;
        }
        let now = held.page.uri().and_then(|at| Url::parse(&at).ok());
        // On its way to another address already: that one is not wanted now.
        let now = if next.is_some() || loading.is_some() {
            None
        } else {
            now
        };
        match guard::way(now.as_ref(), url, held.broken.get()) {
            Way::There => {}
            Way::Navigate => {
                if let Some(script) = guard::navigate_script(url) {
                    *held.wanted.borrow_mut() = None;
                    held.page.evaluate_javascript(
                        &script,
                        None,
                        None,
                        gio::Cancellable::NONE,
                        |_| {},
                    );
                    held.tell_at(url);
                } else {
                    *held.wanted.borrow_mut() = Some((url.clone(), 0));
                    held.page.load_uri(url.as_str());
                }
            }
            Way::Load => {
                *held.wanted.borrow_mut() = Some((url.clone(), 0));
                held.page.load_uri(url.as_str());
            }
            Way::Anew => {
                *held.wanted.borrow_mut() = None;
                *held.next.borrow_mut() = Some(url.clone());
                held.page.load_uri(EMPTY);
            }
        }
    }
}

impl Held {
    fn connect(self: &Rc<Self>, wake: Wake) {
        let held = Rc::clone(self);
        self.page.connect_decide_policy(move |_, decision, kind| {
            if kind != PolicyDecisionType::NavigationAction {
                // A new window is decided when it is made; what a server
                // answers is WebKit's to show.
                return false;
            }
            held.navigates(decision);
            true
        });
        let held = Rc::clone(self);
        self.page
            .connect_create(move |_, action| held.opens(action));
        let held = Rc::clone(self);
        self.page.connect_uri_notify(move |_| held.stands());
        let held = Rc::clone(self);
        self.page
            .connect_load_changed(move |page, event| match event {
                LoadEvent::Committed => {
                    let at = page.uri().unwrap_or_default();
                    if at != EMPTY {
                        held.broken.set(false);
                    }
                    let mut wanted = held.wanted.borrow_mut();
                    if wanted.as_ref().is_some_and(|(url, _)| url.as_str() == at) {
                        *wanted = None;
                    }
                }
                LoadEvent::Finished if page.uri().is_some_and(|at| at == EMPTY) => {
                    if let Some(next) = held.next.borrow_mut().take() {
                        page.load_uri(next.as_str());
                    }
                }
                _ => {}
            });
        let held = Rc::clone(self);
        self.page.connect_load_failed(move |_, _, address, error| {
            if error.matches(webkit2gtk::NetworkError::Cancelled)
                || error.matches(webkit2gtk::PolicyError::FrameLoadInterruptedByPolicyChange)
            {
                // Given up for another, by keeper or by the page: no failure.
                held.again(address);
            } else {
                held.broken.set(true);
                *held.wanted.borrow_mut() = None;
            }
            false
        });
        let held = Rc::clone(self);
        self.page
            .connect_web_process_terminated(move |_, _| held.broken.set(true));
        self.page.connect_close(move |_| wake.tell(Told::Shut));
        if let Some(context) = self.page.context() {
            let held = Rc::clone(self);
            context.connect_download_started(move |_, download| held.saves(download));
        }
    }

    /// A file the page saves arrived, or did not: the person says where it
    /// goes, or is told ([`Saves`]).
    fn saves(self: &Rc<Self>, download: &Download) {
        let failed = Rc::new(Cell::new(false));
        let said = Rc::clone(&failed);
        download.connect_failed(move |_, _| said.set(true));
        let held = Rc::clone(self);
        // Said after a failure too.
        download.connect_finished(move |download| {
            let at = PathBuf::from(download.destination().unwrap_or_default().as_str());
            // A server that stops halfway is no failure to WebKitGTK.
            let promised = download.response().map_or(0, |r| r.content_length());
            if failed.get() || download.received_data_length() < promised {
                held.saves.end(&at);
                held.not_saved();
            } else {
                held.where_to(at);
            }
        });
    }

    fn where_to(self: &Rc<Self>, from: PathBuf) {
        let dialog = gtk::FileChooserNative::new(
            Some(saves::ASK_TITLE),
            Some(&self.window),
            gtk::FileChooserAction::Save,
            Some("Save"),
            Some("Cancel"),
        );
        dialog.set_do_overwrite_confirmation(true);
        dialog.set_current_name(&from.file_name().unwrap_or_default().to_string_lossy());
        let place = glib::user_special_dir(glib::UserDirectory::Downloads);
        dialog.set_current_folder(place.unwrap_or_else(glib::home_dir));
        let held = Rc::clone(self);
        dialog.connect_response(move |dialog, answer| {
            let to = dialog.filename();
            if let Some(to) = to.filter(|_| answer == gtk::ResponseType::Accept) {
                if saves::put(&from, &to).is_err() {
                    held.not_saved();
                }
            }
            held.saves.end(&from);
            // Nothing else keeps it, and it is in the middle of saying this.
            let (held, dialog) = (Rc::clone(&held), dialog.clone());
            glib::idle_add_local_once(move || {
                held.saving.borrow_mut().retain(|one| *one != dialog);
            });
        });
        self.saving.borrow_mut().push(dialog.clone());
        dialog.show();
    }

    fn not_saved(&self) {
        let dialog = gtk::MessageDialog::new(
            Some(&self.window),
            gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Error,
            gtk::ButtonsType::Close,
            saves::FAILED_TITLE,
        );
        dialog.set_title(saves::FAILED_TITLE);
        dialog.set_secondary_text(Some(saves::FAILED_TEXT));
        dialog.connect_response(|dialog, _| dialog.close());
        dialog.show_all();
    }

    /// The page gave up going to `address`. When that is where keeper sent
    /// it, it is sent there again a little later: a client that is still
    /// finding its own way, as T3 Code's is right after it was signed in,
    /// loads its own first page over what is loading.
    fn again(self: &Rc<Self>, address: &str) {
        match &mut *self.wanted.borrow_mut() {
            Some((url, times)) if url.as_str() == address && *times < AGAIN_MOST => *times += 1,
            _ => return,
        }
        let held = Rc::clone(self);
        glib::timeout_add_local_once(AGAIN_AFTER, move || {
            let wanted = held.wanted.borrow().as_ref().map(|(url, _)| url.clone());
            if let Some(url) = wanted {
                held.page.load_uri(url.as_str());
            }
        });
    }

    /// Tell keeper where the page stands: the path alone, when it changed.
    fn stands(&self) {
        let Some(at) = self.page.uri().and_then(|at| Url::parse(&at).ok()) else {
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

    fn navigates(self: &Rc<Self>, decision: &PolicyDecision) {
        let Some((to, mut action)) = navigation(decision) else {
            decision.ignore();
            return;
        };
        match guard::navigation(&to, &self.origin) {
            guard::Verdict::Stay => decision.use_(),
            guard::Verdict::Refuse => decision.ignore(),
            guard::Verdict::Leaves => {
                decision.ignore();
                let gesture = action.is_user_gesture();
                let how = How::Goes {
                    redirect: action.is_redirect(),
                };
                let held = Rc::clone(self);
                ask(&self.page, clicks::SEEN, move |answer| {
                    if let Some(seen) = answer.as_deref().and_then(Seen::parse) {
                        held.decide(&to, how, gesture, (&seen, Duration::ZERO));
                    }
                });
            }
        }
    }

    /// Do what is to be done about `to`, which came `after` the page `saw`
    /// what it did; `true` when where its window came from decides.
    fn decide(
        self: &Rc<Self>,
        to: &Url,
        how: How,
        gesture: bool,
        (saw, after): (&Seen, Duration),
    ) -> bool {
        let asked = Asked {
            to,
            how,
            after,
            gesture: Some(gesture),
        };
        let verdict = clicks::verdict(&asked, saw, &self.spent.borrow());
        match verdict {
            Verdict::Browser { click } => {
                self.spent.borrow_mut().add(click, Instant::now());
                self.browser(to);
            }
            Verdict::Ask => self.ask_person(to),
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

    /// Ask the person about `to`: one question at a time, and none about a
    /// host they said no to a moment ago.
    fn ask_person(self: &Rc<Self>, to: &Url) {
        let host = clicks::host(to);
        if self.asking.get() || self.refused.borrow_mut().holds(&host, Instant::now()) {
            return;
        }
        self.asking.set(true);
        let dialog = gtk::MessageDialog::new(
            Some(&self.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            clicks::ASK_TITLE,
        );
        dialog.set_title(clicks::ASK_TITLE);
        dialog.set_secondary_text(Some(&clicks::ask_text(to)));
        dialog.add_button(clicks::ASK_NO, gtk::ResponseType::Cancel);
        dialog.add_button(clicks::ASK_YES, gtk::ResponseType::Accept);
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let (held, to) = (Rc::clone(self), to.clone());
        dialog.connect_response(move |dialog, answer| {
            held.asking.set(false);
            if answer == gtk::ResponseType::Accept {
                held.browser(&to);
            } else {
                held.refused
                    .borrow_mut()
                    .add(clicks::host(&to), Instant::now());
            }
            dialog.close();
        });
        dialog.show_all();
    }

    /// The page opens a window: it gets one, which waits unseen for its
    /// address, so that a page which opens it empty and sends it on later
    /// finds it there.
    fn opens(self: &Rc<Self>, action: &NavigationAction) -> Option<gtk::Widget> {
        if self.waiting.borrow().len() >= WAITING_MOST {
            return None;
        }
        let id = self.opened.get() + 1;
        self.opened.set(id);
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let window = wry::WebViewBuilder::new()
            .with_related_view(self.page.clone())
            .with_visible(false)
            .with_focused(false)
            .with_devtools(false)
            .build_gtk(&holder)
            .ok()?;
        let view = window.webview();
        unheard(&view)?;
        let held = Rc::clone(self);
        view.connect_decide_policy(move |_, decision, kind| {
            if kind == PolicyDecisionType::Response {
                decision.ignore();
                return true;
            }
            match navigation(decision) {
                Some((to, _)) if to.scheme() == "about" => decision.use_(),
                Some((to, _)) if guard::is_web(&to) => {
                    decision.ignore();
                    held.sent(id, to);
                }
                _ => decision.ignore(),
            }
            true
        });
        // It opens no window of its own.
        view.connect_create(|_, _| None);
        let held = Rc::clone(self);
        view.connect_close(move |_| held.done(id));
        let held = Rc::clone(self);
        glib::timeout_add_local_once(WAITING_FOR, move || held.done(id));
        self.waiting.borrow_mut().push(Waiting {
            id,
            view: window,
            _holder: holder,
            gesture: action.is_user_gesture(),
            seen: None,
            to: None,
        });
        let held = Rc::clone(self);
        ask(&self.page, clicks::SEEN, move |answer| {
            let seen = answer.as_deref().and_then(Seen::parse);
            if seen.is_none() {
                held.done(id);
            }
            let now = Instant::now();
            held.with(id, |waiting| waiting.seen = seen.map(|seen| (seen, now)));
            held.settle(id);
        });
        Some(view.upcast())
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
        let ready = self.waiting.borrow().iter().find_map(|w| {
            let ready = w.id == id;
            ready.then(|| Some((w.to.clone()?, w.seen.clone()?, w.gesture, w.view.webview())))?
        });
        let Some(((to, came), (seen, then), gesture, view)) = ready else {
            return;
        };
        let after = came.saturating_duration_since(then);
        if !self.decide(&to, How::Opens { own: None }, gesture, (&seen, after)) {
            self.done(id);
            return;
        }
        let held = Rc::clone(self);
        ask(&view, clicks::ORIGIN, move |origin| {
            let own = origin.is_some_and(|o| o == held.origin.origin().ascii_serialization());
            held.decide(&to, How::Opens { own: Some(own) }, gesture, (&seen, after));
            held.done(id);
        });
    }

    /// Window `id` is gone. Not at once: it may be the one that says so.
    fn done(self: &Rc<Self>, id: u64) {
        let held = Rc::clone(self);
        glib::idle_add_local_once(move || {
            let gone = {
                let mut waiting = held.waiting.borrow_mut();
                let at = waiting.iter().position(|w| w.id == id);
                at.map(|at| waiting.swap_remove(at))
            };
            // Ended outside the borrow: a view going may say so.
            drop(gone);
        });
    }
}

/// What gives `view`'s page its scripts, with nothing listening to it: `wry`
/// listens to a page's messages whether or not anyone handles them.
fn unheard(view: &WebView) -> Option<UserContentManager> {
    let scripts = view.user_content_manager()?;
    scripts.unregister_script_message_handler("ipc");
    Some(scripts)
}

/// The address a navigation decision is about, and what it came of.
fn navigation(decision: &PolicyDecision) -> Option<(Url, NavigationAction)> {
    let decision = decision.dynamic_cast_ref::<NavigationPolicyDecision>()?;
    let action = decision.navigation_action()?;
    let to = Url::parse(action.request()?.uri()?.as_str()).ok()?;
    Some((to, action))
}

/// What `question` is in [`clicks::WORLD`] of `view`'s own document, as
/// text; `None` when it does not answer.
fn ask(view: &WebView, question: &str, then: impl FnOnce(Option<String>) + 'static) {
    view.evaluate_javascript(
        question,
        Some(clicks::WORLD),
        None,
        gio::Cancellable::NONE,
        |answer| {
            then(
                answer
                    .ok()
                    .filter(|value| value.is_string())
                    .map(|value| value.to_str().to_string()),
            );
        },
    );
}
