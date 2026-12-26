//! The companion window's page on WebKitGTK (CO/AD-8), in the window's own
//! process or inside keeper's window (AA/AD-2).
//!
//! The web view and its web data are WebKitGTK's own, made here and not
//! through `wry`: its view and the listener it adds hold each other, so the
//! engine's network process outlives the view and keeps the web data
//! (measured), which a process that ends does not mind and keeper's does.
//! For the same reason nothing the view calls holds it: every handler here
//! holds it weakly.
//!
//! Everything that decides is connected before anything loads: where the page
//! may go, what a web address elsewhere came of (WebKit's word on the person's
//! gesture with what `clicks.js` saw), what it may use of the device
//! ([`allowed`]), and the windows the page opens, which are never shown: each
//! is an empty view that hands the first web address it is sent to over and is
//! gone.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gdk::{self, keys::constants as key, ModifierType};
use gtk::glib::{clone, Propagation};
use gtk::prelude::*;
use gtk::{gio, glib};
use javascriptcore::ValueExt as _;
use url::Url;
use webkit2gtk::{
    AutoplayPolicy, ColorChooserRequestExt as _, ContextMenuAction, ContextMenuExt as _,
    ContextMenuItemExt as _, CookieManagerExt as _, CookiePersistentStorage, Download,
    DownloadExt as _, FileChooserRequestExt as _, InputMethodContextExt as _, LoadEvent,
    MediaCaptureState, NavigationAction, NavigationPolicyDecision,
    NavigationPolicyDecisionExt as _, PermissionRequest, PermissionRequestExt as _, PolicyDecision,
    PolicyDecisionExt as _, PolicyDecisionType, SettingsExt as _, URIRequestExt as _,
    URIResponseExt as _, UserContentInjectedFrames, UserContentManager, UserContentManagerExt as _,
    UserMediaPermissionRequest, UserMediaPermissionRequestExt as _, UserScript,
    UserScriptInjectionTime, WebContext, WebContextExt as _, WebView, WebViewExt as _,
    WebsiteDataManager, WebsiteDataManagerExt as _, WebsitePolicies,
};

use super::allowed::{self, Allowed, Kind};
use super::clicks::{self, Asked, How, Seen, Spent, Verdict};
use super::drops;
use super::engine::{self, Pages, Serving};
use super::guard::{self, Way};
use super::messages::FromWindow;
use super::paste::{self, Picture};
use super::saves::{self, Saves};
use super::{Out, Refused};

/// How many windows of the page's may wait for their address, and how long:
/// a person may be asked for their consent before one is sent to its address.
const WAITING_MOST: usize = 4;
const WAITING_FOR: Duration = Duration::from_secs(120);

/// How often, and how long after, an address the page gave up is loaded
/// again.
const AGAIN_MOST: u32 = 8;
const AGAIN_AFTER: Duration = Duration::from_millis(250);

/// How long the page may take to load, and to answer when it seems to hang.
const LOADS_WITHIN: Duration = Duration::from_secs(30);
const ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// How long the page may take to write down what it holds before it ends, and
/// how long that takes to reach the engine's process that keeps it.
const LEAVES_WITHIN: Duration = Duration::from_secs(1);
const WRITTEN_AFTER: Duration = Duration::from_millis(150);

/// How long after a drag is over the page has heard what became of it.
const DROPPED_AFTER: Duration = Duration::from_millis(200);

/// How long the page's window may take to have the focus again after a question,
/// and how often that is looked at.
const BACK_WITHIN: Duration = Duration::from_secs(1);
const LOOKS_BACK: Duration = Duration::from_millis(50);

const EMPTY: &str = "about:blank";

/// Tells the page that it is left, as a browser does: T3 Code writes the
/// text and the pictures nobody sent a moment after they change, and at once
/// when it hears this.
const LEAVE: &str = r#"dispatchEvent(new Event("beforeunload", { cancelable: true }));
dispatchEvent(new PageTransitionEvent("pagehide"));"#;

/// What no page is given to ask with, before a script of its own runs.
///
/// The screen, in no frame: the engine would call that a question about the
/// microphone when it is asked for with sound. The clipboard and the
/// microphone, in none but the page's own document: a frame of anybody's in it
/// could read what was copied after one press (measured), and the question
/// names no frame, so the person would answer it for T3 Code. There are two
/// ways to the clipboard, the functions made for it and `execCommand` with any
/// of the names that begin with "paste"; its other commands stay. What decides
/// that is taken before the frame can put something of its own in its place.
/// The person's own paste into a frame is not a script's and goes on working.
const WITHHELD: &str = r#"(() => {
  const { MediaDevices, Clipboard } = globalThis;
  if (MediaDevices) delete MediaDevices.prototype.getDisplayMedia;
  if (self === top) return;
  if (MediaDevices) delete MediaDevices.prototype.getUserMedia;
  if (Clipboard) {
    delete Clipboard.prototype.read;
    delete Clipboard.prototype.readText;
  }
  const own = Document.prototype.execCommand;
  const { apply } = Reflect;
  const text = String;
  const lower = Function.prototype.call.bind(String.prototype.toLowerCase);
  const starts = Function.prototype.call.bind(String.prototype.startsWith);
  Document.prototype.execCommand = function execCommand(command, ui, value) {
    // Read once: an object could answer with another name the second time.
    const name = text(command);
    return !starts(lower(name), "paste") && apply(own, this, [name, ui, value]);
  };
})();"#;

/// Stands for every host in [`Refused`]: no address has an empty one.
const EVERY_HOST: &str = "";

/// Where the page is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stands {
    /// Nowhere the person sees it: it asks and tells them nothing, and hears
    /// nothing of them.
    Hidden,
    /// Over keeper's own page.
    Inside,
    /// In a window of its own.
    Window,
}

/// What waits until the person sees the page again.
enum Later {
    Save(PathBuf),
    Say(&'static str, &'static str),
}

/// What the page is made with.
pub(super) struct Page {
    /// An address on the origin the page stays on.
    pub(super) origin: Url,
    /// The page's document-start script.
    pub(super) script: String,
    pub(super) web_data: PathBuf,
    pub(super) out: Out,
    /// The page closed itself.
    pub(super) shut: Rc<dyn Fn()>,
}

/// The page in its web view. Both end when it is let go of, with the
/// engine's processes that serve them.
pub(super) struct View {
    held: Rc<Held>,
}

/// A window the page opened: never shown. Its page ends with it.
struct Waiting {
    id: u64,
    view: WebView,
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
    web_data: PathBuf,
    /// The engine's processes that ran the page.
    pages: Pages,
    stands: Cell<Stands>,
    /// keeper silenced the microphone the page listens to.
    muted: Cell<bool>,
    later: RefCell<Vec<Later>>,
    origin: Url,
    out: Out,
    /// The path keeper was told last.
    at: RefCell<String>,
    /// Where to go once the empty page is there ([`Way::Anew`]).
    next: RefCell<Option<Url>>,
    /// The address keeper sent the page to, until it is there, and how often
    /// it was sent again ([`Held::again`]).
    wanted: RefCell<Option<(Url, u32)>>,
    /// What the page was sent to did not load, or its process ended or hangs.
    broken: Cell<bool>,
    /// Its process does not answer.
    hangs: Cell<bool>,
    /// It was asked whether it does.
    pinged: Cell<bool>,
    /// How often keeper loaded something, and whether the last one is there.
    loads: Cell<(u64, bool)>,
    /// The document there signed the page in ([`Held::load`] is the way on).
    signs: Cell<bool>,
    waiting: RefCell<Vec<Waiting>>,
    opened: Cell<u64>,
    spent: RefCell<Spent>,
    saves: Rc<Saves>,
    /// Files on their way.
    arriving: RefCell<Vec<glib::WeakRef<Download>>>,
    /// Where the person is being asked to save files.
    saving: RefCell<Vec<(gtk::FileChooserNative, PathBuf)>>,
    /// What went wrong that the person is being told of.
    telling: Cell<Option<&'static str>>,
    /// What the person is asked or told now.
    dialogs: RefCell<Vec<gtk::MessageDialog>>,
    /// The files another program's drag over the page holds.
    dragged: RefCell<Vec<PathBuf>>,
    /// The person is being asked about an address.
    asking: Cell<bool>,
    refused: RefCell<Refused>,
    /// The clicks the person was asked something for.
    asked: RefCell<Spent>,
    allowed: Allowed,
    /// What the page asked to use while the person is asked about it.
    wishes: RefCell<Vec<(Kind, PermissionRequest)>>,
}

/// The web data in `at`, as `wry` lays it out: the windows of earlier keepers
/// left theirs so.
fn web_data(at: &Path) -> WebContext {
    let data = WebsiteDataManager::builder()
        .base_cache_directory(at.to_string_lossy())
        .base_data_directory(at.to_string_lossy())
        .build();
    if let Some(cookies) = data.cookie_manager() {
        cookies.set_persistent_storage(
            &at.join("cookies").to_string_lossy(),
            CookiePersistentStorage::Text,
        );
    }
    let context = WebContext::builder().website_data_manager(&data).build();
    context.set_automation_allowed(false);
    context.set_use_system_appearance_for_scrollbars(false);
    context
}

fn scripts(page: &str) -> UserContentManager {
    let scripts = UserContentManager::new();
    let (top, start) = (
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
    );
    let all = UserContentInjectedFrames::AllFrames;
    scripts.add_script(&UserScript::new(WITHHELD, all, start, &[], &[]));
    scripts.add_script(&UserScript::new(page, top, start, &[], &[]));
    for own in [clicks::SCRIPT, drops::SCRIPT] {
        let world = clicks::WORLD;
        scripts.add_script(&UserScript::for_world(own, top, start, world, &[], &[]));
    }
    scripts
}

impl View {
    /// The page in `into`, empty until it is taken somewhere. One that takes
    /// the place of `before` is on the same web data: two contexts on one
    /// folder would not see what the other wrote.
    pub(super) fn new(into: &gtk::Box, page: Page, before: Option<&Self>) -> Option<Self> {
        let (context, pages) = match before {
            Some(before) => (
                before.held.page.context()?,
                Pages::after(&before.held.pages),
            ),
            None => (web_data(&page.web_data), Pages::default()),
        };
        let web = WebView::builder()
            .web_context(&context)
            .user_content_manager(&scripts(&page.script))
            .website_policies(
                &WebsitePolicies::builder()
                    .autoplay(AutoplayPolicy::Allow)
                    .build(),
            )
            .build();
        if let Some(input) = web.input_method_context() {
            // An input method's own window can then stand at the cursor.
            input.set_enable_preedit(false);
        }
        let settings = webkit2gtk::WebViewExt::settings(&web)?;
        settings.set_enable_webgl(true);
        settings.set_enable_webaudio(true);
        settings.set_enable_page_cache(true);
        settings.set_enable_developer_extras(cfg!(debug_assertions));
        // A debug build's seam: a microphone where the machine has none.
        #[cfg(debug_assertions)]
        settings
            .set_enable_mock_capture_devices(std::env::var_os("KEEPER_TEST_MICROPHONE").is_some());
        // Every window a page opens is asked about here, the ones no click
        // led to among them, instead of WebKit dropping those unsaid.
        settings.set_javascript_can_open_windows_automatically(true);
        into.pack_start(&web, true, true, 0);
        web.show();
        let held = Rc::new(Held {
            page: web,
            web_data: page.web_data.clone(),
            pages,
            stands: Cell::new(Stands::Window),
            muted: Cell::new(false),
            later: RefCell::new(before.map_or_else(Vec::new, |before| before.held.leaves())),
            origin: page.origin,
            out: page.out,
            at: RefCell::default(),
            next: RefCell::default(),
            wanted: RefCell::default(),
            broken: Cell::new(false),
            hangs: Cell::new(false),
            pinged: Cell::new(false),
            loads: Cell::new((0, true)),
            signs: Cell::new(false),
            waiting: RefCell::default(),
            opened: Cell::new(0),
            spent: RefCell::default(),
            saves: before.map_or_else(
                || Rc::new(Saves::new(&page.web_data)),
                |before| Rc::clone(&before.held.saves),
            ),
            arriving: RefCell::default(),
            saving: RefCell::default(),
            telling: Cell::new(None),
            dialogs: RefCell::default(),
            dragged: RefCell::default(),
            asking: Cell::new(false),
            refused: RefCell::default(),
            asked: RefCell::default(),
            allowed: Allowed::new(&page.web_data),
            wishes: RefCell::default(),
        });
        held.connect(page.shut);
        Some(Self { held })
    }

    /// The widget the page is drawn in.
    pub(super) fn widget(&self) -> &WebView {
        &self.held.page
    }

    /// The origin the page stays on.
    pub(super) fn origin(&self) -> &Url {
        &self.held.origin
    }

    /// Where the page is, or is on its way to: nowhere yet, or off its origin,
    /// is no place.
    pub(super) fn whither(&self) -> Option<Url> {
        let held = &self.held;
        let next = held.next.borrow().clone();
        let wanted = || held.wanted.borrow().as_ref().map(|(url, _)| url.clone());
        let at = || held.page.uri().and_then(|at| Url::parse(&at).ok());
        next.or_else(wanted)
            .or_else(at)
            .filter(|url| guard::same_origin(url, &held.origin))
    }

    /// Put the focus into the page, or into what it asks in a dialog.
    pub(super) fn focus(&self) {
        let page = &self.held.page;
        if !self.held.speaks() || !page.child_focus(gtk::DirectionType::TabForward) {
            page.grab_focus();
        }
    }

    /// What serves the page now, to be gone once it is.
    pub(super) fn serving(&self) -> Serving {
        Serving {
            network: engine::keeping(&self.held.web_data),
            web: self.held.pages.ids(),
        }
    }

    /// The page stands there from now on.
    pub(super) fn stands(&self, now: Stands) {
        let held = &self.held;
        let was = held.stands.replace(now);
        if was == now {
            return;
        }
        if was == Stands::Window && now == Stands::Inside {
            held.tell_world("if (document.fullscreenElement) document.exitFullscreen();");
        }
        held.looks();
    }

    /// The window the page is in was minimised, or is back.
    pub(super) fn looks(&self) {
        self.held.looks();
    }

    /// Let the page write down what it holds, then do `then`: once, and in a
    /// bounded time whatever the page does.
    pub(super) fn leave(&self, then: impl FnOnce() + 'static) {
        let then = Rc::new(Cell::new(Some(then)));
        let done = move || {
            if let Some(then) = then.take() {
                then();
            }
        };
        let late = done.clone();
        glib::timeout_add_local_once(LEAVES_WITHIN, late);
        self.held.evaluate(LEAVE, Some(clicks::WORLD), move |_| {
            glib::timeout_add_local_once(WRITTEN_AFTER, done);
        });
    }

    /// Take the page to `url`, moving in place when the client is already loaded.
    pub(super) fn go(&self, url: &Url) {
        let held = &self.held;
        held.tells();
        if held.hangs.replace(false) {
            // It would answer nothing, a move in place among it.
            held.page.terminate_web_process();
        }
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
        let signs = held.signs.replace(false);
        match guard::way(now.as_ref(), url, held.broken.get()) {
            Way::There => held.ping(),
            // Just signed in, the client is still on its way to a page of its
            // own, which would overtake a move in place (measured: a new
            // conversation instead of the one asked for).
            Way::Navigate if signs => held.load(url),
            Way::Navigate => {
                if let Some(script) = guard::navigate_script(url) {
                    *held.wanted.borrow_mut() = None;
                    held.evaluate(&script, None, |_| {});
                    held.tell_at(url);
                    held.ping();
                } else {
                    held.load(url);
                }
            }
            Way::Load => held.load(url),
            Way::Anew => {
                held.begins();
                *held.wanted.borrow_mut() = None;
                *held.next.borrow_mut() = Some(url.clone());
                held.loads_uri(EMPTY);
            }
        }
    }
}

impl Drop for View {
    /// Nothing of the page's is left over: files on their way are given up,
    /// nobody is asked anything any more, and its process ends whatever it
    /// does. By itself one that never stops working, or has a worker, would go
    /// on (measured); what it held it wrote down before ([`View::leave`]).
    fn drop(&mut self) {
        let held = &self.held;
        for download in held.arriving.take() {
            if let Some(download) = download.upgrade() {
                if let Some(at) = download.destination() {
                    // Nobody hears its end any more, and another page may go on
                    // with the same places.
                    held.saves.end(Path::new(at.as_str()));
                }
                download.cancel();
            }
        }
        for (dialog, _) in held.saving.take() {
            dialog.destroy();
        }
        for dialog in held.dialogs.take() {
            dialog.close();
        }
        for (_, wish) in held.wishes.take() {
            wish.deny();
        }
        drop(held.waiting.take());
        held.page.terminate_web_process();
        let parent = held.page.parent().and_downcast::<gtk::Container>();
        if let Some(parent) = parent {
            parent.remove(&held.page);
        }
    }
}

impl Held {
    fn connect(self: &Rc<Self>, shut: Rc<dyn Fn()>) {
        let page = &self.page;
        page.connect_decide_policy(clone!(@weak self as held => @default-return true,
            move |_, decision, kind| {
                if kind != PolicyDecisionType::NavigationAction {
                    // A new window is decided when it is made; what a server
                    // answers is WebKit's to show.
                    return false;
                }
                held.navigates(decision);
                true
            }
        ));
        page.connect_create(clone!(@weak self as held => @default-return None,
            move |_, action| held.opens(action)));
        page.connect_uri_notify(clone!(@weak self as held => move |_| held.tells()));
        page.connect_load_changed(clone!(@weak self as held => move |page, event| {
            held.loads(page, event);
        }));
        page.connect_load_failed(clone!(@weak self as held => @default-return false,
            move |_, _, address, error| {
                if error.matches(webkit2gtk::NetworkError::Cancelled)
                    || error.matches(webkit2gtk::PolicyError::FrameLoadInterruptedByPolicyChange)
                {
                    // Given up for another, by keeper or by the page: no failure.
                    held.again(address);
                } else {
                    held.fails();
                }
                false
            }
        ));
        page.connect_web_process_terminated(clone!(@weak self as held => move |_, why| {
            held.broken.set(true);
            // Ended by keeper, to be taken somewhere anew: no failure.
            if why != webkit2gtk::WebProcessTerminationReason::TerminatedByApi {
                held.fails();
            }
        }));
        page.connect_is_web_process_responsive_notify(clone!(@weak self as held => move |page| {
            if !page.is_web_process_responsive() {
                held.ping();
            }
        }));
        page.connect_permission_request(clone!(@weak self as held => @default-return false,
            move |_, wish| {
                held.wishes(wish);
                true
            }
        ));
        page.connect_key_press_event(
            clone!(@weak self as held => @default-return Propagation::Proceed,
                move |_, event| {
                    if pastes(event) {
                        held.pastes();
                    }
                    Propagation::Proceed
                }
            ),
        );
        page.connect_context_menu(clone!(@weak self as held => @default-return false,
            move |_, menu, _, _| {
                let paste = menu.items().into_iter();
                for item in paste.filter(|item| item.stock_action() == ContextMenuAction::Paste) {
                    let act = item.gaction().and_downcast::<gio::SimpleAction>();
                    if let Some(act) = act {
                        act.connect_activate(clone!(@weak held => move |_, _| held.pastes()));
                    }
                }
                false
            }
        ));
        page.connect_drag_data_received(clone!(@weak self as held =>
            move |_, drag, _, _, holds, _, _| held.dragged(drag, holds)));
        page.connect_drag_leave(clone!(@weak self as held => move |_, _, _| held.left()));
        // A mouse's own back and forward, which WebKitGTK leaves alone.
        page.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
        page.connect_button_press_event(|page, event| match event.button() {
            8 => {
                page.go_back();
                Propagation::Stop
            }
            9 => {
                page.go_forward();
                Propagation::Stop
            }
            _ => Propagation::Proceed,
        });
        page.connect_close(move |_| shut());
        // GTK's print dialog holds up the whole program until it is closed, and
        // any page may ask for it at any time (measured).
        page.connect_print(|_, _| true);
        // Either would take keeper's window along.
        page.connect_enter_fullscreen(clone!(@weak self as held => @default-return true,
            move |_| held.stands.get() != Stands::Window));
        page.connect_leave_fullscreen(clone!(@weak self as held => @default-return true,
            move |_| held.stands.get() != Stands::Window));
        // Asked for by a press, they may come after the page was hidden.
        page.connect_run_file_chooser(clone!(@weak self as held => @default-return false,
            move |_, asked| {
                let unseen = !held.seen();
                if unseen {
                    asked.cancel();
                }
                unseen
            }
        ));
        page.connect_run_color_chooser(clone!(@weak self as held => @default-return false,
            move |_, asked| {
                let unseen = !held.seen();
                if unseen {
                    asked.cancel();
                }
                unseen
            }
        ));
        // The window around it is hidden or shown, keeper's own among them; or
        // it begins to listen, which may be after either.
        page.connect_map(clone!(@weak self as held => move |_| held.looks()));
        page.connect_unmap(clone!(@weak self as held => move |_| held.looks()));
        page.connect_microphone_capture_state_notify(
            clone!(@weak self as held => move |_| held.looks()),
        );
        if let Some(context) = page.context() {
            context.connect_download_started(clone!(@weak self as held => move |_, download| {
                held.saves(download);
            }));
        }
    }

    /// The window the page is in now: the one a question belongs to.
    fn window(&self) -> Option<gtk::Window> {
        self.page.toplevel().and_downcast()
    }

    fn load(self: &Rc<Self>, url: &Url) {
        self.begins();
        *self.wanted.borrow_mut() = Some((url.clone(), 0));
        self.loads_uri(url.as_str());
    }

    fn loads_uri(&self, uri: &str) {
        self.pages.during(|| self.page.load_uri(uri));
    }

    /// Run `script` in the page, in a script world of keeper's own or in its.
    fn evaluate(
        &self,
        script: &str,
        world: Option<&str>,
        then: impl FnOnce(Result<javascriptcore::Value, glib::Error>) + 'static,
    ) {
        let none = gio::Cancellable::NONE;
        self.pages.during(|| {
            self.page
                .evaluate_javascript(script, world, None, none, then);
        });
    }

    /// Whether the person sees the page: where it stands, and the window that
    /// is in too.
    fn seen(&self) -> bool {
        let minimised = self
            .window()
            .and_then(|window| window.window())
            .is_some_and(|window| window.state().contains(gdk::WindowState::ICONIFIED));
        self.stands.get() != Stands::Hidden && self.page.is_mapped() && !minimised
    }

    /// Do what follows from the person seeing the page now, or not.
    fn looks(self: &Rc<Self>) {
        let seen = self.seen();
        // Nobody sees that it listens: it hears nothing until they do.
        let (now, by_keeper) =
            listens(self.page.microphone_capture_state(), seen, self.muted.get());
        self.muted.set(by_keeper);
        if let Some(now) = now {
            self.page.set_microphone_capture_state(now);
        }
        if !seen {
            return;
        }
        for later in self.later.take() {
            match later {
                Later::Save(from) => self.where_to(from),
                Later::Say(title, text) => self.tell_person(title, text),
            }
        }
    }

    /// What the person is still to be asked or told by the page that takes this
    /// one's place: where the files go that arrived, and that one which is on its
    /// way will not.
    fn leaves(&self) -> Vec<Later> {
        let mut later = self.later.take();
        let asked = self.saving.borrow();
        later.extend(asked.iter().map(|(_, file)| Later::Save(file.clone())));
        let arriving = self.arriving.borrow();
        let mut arriving = arriving.iter().filter_map(glib::WeakRef::upgrade);
        if arriving.any(|one| one.estimated_progress() < 1.0) {
            later.push(Later::Say(saves::FAILED_TITLE, saves::FAILED_TEXT));
        }
        later
    }

    /// Whether the page asks or tells the person something in a dialog of a
    /// script's (`alert`, `confirm`, `prompt`), which it waits for: WebKitGTK
    /// draws it as a child of the view.
    fn speaks(&self) -> bool {
        let mut speaks = false;
        self.page.forall(|child| {
            speaks |= child.type_().name() == "WebKitScriptDialogImpl";
        });
        speaks
    }

    /// keeper takes the page to another document, which is to be there in
    /// [`LOADS_WITHIN`].
    fn begins(self: &Rc<Self>) {
        let this = self.loads.get().0 + 1;
        self.loads.set((this, false));
        glib::timeout_add_local_once(
            LOADS_WITHIN,
            clone!(@weak self as held => move || {
                if held.loads.get() == (this, false) {
                    held.fails();
                    // Not only its load: a process that hangs would say nothing
                    // more, nor load the next address.
                    held.page.terminate_web_process();
                }
            }),
        );
    }

    fn loads(self: &Rc<Self>, page: &WebView, event: LoadEvent) {
        // What WebKit shows in the place of what did not load is no page.
        let (this, there) = self.loads.get();
        let instead = there && self.broken.get();
        let at = page.uri().unwrap_or_default();
        match event {
            LoadEvent::Committed if !instead => {
                if at != EMPTY {
                    self.broken.set(false);
                }
                let there = Url::parse(&at).ok();
                let pair = there.is_some_and(|at| at.path() == "/pair");
                self.signs.set(pair);
                let mut wanted = self.wanted.borrow_mut();
                if wanted.as_ref().is_some_and(|(url, _)| url.as_str() == at) {
                    *wanted = None;
                }
            }
            LoadEvent::Finished if at == EMPTY => {
                let next = self.next.borrow_mut().take();
                if let Some(next) = next {
                    self.loads_uri(next.as_str());
                }
            }
            LoadEvent::Finished if !self.broken.get() && self.wanted.borrow().is_none() => {
                self.loads.set((this, true));
                self.tells();
                self.out.say(&FromWindow::Drawn {});
            }
            _ => {}
        }
    }

    /// The page is not to be used as it is: it did not load, ended or hangs.
    fn fails(&self) {
        self.broken.set(true);
        self.loads.set((self.loads.get().0, true));
        *self.wanted.borrow_mut() = None;
        *self.next.borrow_mut() = None;
        // Where it stands is told anew once it is there again.
        self.at.borrow_mut().clear();
        self.out.say(&FromWindow::Failed {});
    }

    /// Ask the page's process for a word. One that says none for
    /// [`ANSWERS_WITHIN`] hangs, unless it waits for the person's own word in a
    /// dialog; one that says it later goes on.
    fn ping(self: &Rc<Self>) {
        if self.broken.get() || self.pinged.replace(true) {
            return;
        }
        let answered = Rc::new(Cell::new(false));
        let heard = Rc::clone(&answered);
        let answer = clone!(@weak self as held => move |answer: Result<_, glib::Error>| {
            heard.set(true);
            held.pinged.set(false);
            if answer.is_ok() && held.hangs.replace(false) {
                held.broken.set(false);
                held.tells();
                held.out.say(&FromWindow::Drawn {});
            }
        });
        self.evaluate("1", Some(clicks::WORLD), answer);
        self.awaits(answered);
    }

    fn awaits(self: &Rc<Self>, answered: Rc<Cell<bool>>) {
        glib::timeout_add_local_once(
            ANSWERS_WITHIN,
            clone!(@weak self as held => move || {
                if answered.get() {
                    return;
                }
                if held.speaks() {
                    held.awaits(answered);
                    return;
                }
                held.hangs.set(true);
                held.fails();
            }),
        );
    }

    /// The person pastes: a picture alone is handed over by keeper
    /// ([`paste`]); everything else is WebKit's to paste.
    fn pastes(self: &Rc<Self>) {
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        let kinds = gdk::Atom::intern("TARGETS");
        clipboard.request_contents(
            &kinds,
            clone!(@weak self as held => move |clipboard, offered| {
                let kinds: Vec<_> = offered.targets().unwrap_or_default();
                let kinds: Vec<_> = kinds.iter().map(|kind| kind.name()).collect();
                if !paste::only_a_picture(kinds.iter().map(|kind| kind.as_str())) {
                    return;
                }
                clipboard.request_contents(
                    &gdk::Atom::intern(paste::PNG),
                    clone!(@weak held => move |_, picture| held.pasted(&picture.data())),
                );
            }),
        );
    }

    fn pasted(self: &Rc<Self>, bytes: &[u8]) {
        match paste::picture(bytes) {
            Picture::None => {}
            Picture::TooBig => self.tell_person(paste::TOO_BIG_TITLE, paste::TOO_BIG_TEXT),
            Picture::Taken => {
                let given = glib::VariantDict::new(None);
                given.insert("png", glib::base64_encode(bytes).as_str());
                self.page.call_async_javascript_function(
                    paste::SCRIPT,
                    Some(&given.end()),
                    Some(clicks::WORLD),
                    None,
                    gio::Cancellable::NONE,
                    |_| {},
                );
            }
        }
    }

    /// A drag over the page `holds` something: files of another program's are
    /// what the page is to be given when the person lets go ([`drops`]).
    fn dragged(&self, drag: &gdk::DragContext, holds: &gtk::SelectionData) {
        let uris = holds.uris();
        // From a page of keeper's own it may name any file at all.
        if uris.is_empty() || self.broken.get() || drag.drag_get_source_widget().is_some() {
            return;
        }
        let files = drops::files(uris.iter().map(|uri| uri.as_str()));
        if *self.dragged.borrow() != files {
            self.tell_world(&drops::holds(&files));
            *self.dragged.borrow_mut() = files;
        }
    }

    /// The drag is over: away, or let go on the page, which hears of that a
    /// moment later.
    fn left(self: &Rc<Self>) {
        let files = self.dragged.take();
        if files.is_empty() {
            return;
        }
        glib::timeout_add_local_once(
            DROPPED_AFTER,
            clone!(@weak self as held => move || {
                ask(&held.page, drops::DROPPED, clone!(@weak held => move |dropped| {
                    if dropped.as_deref() == Some("true") {
                        held.dropped(files);
                    } else if held.dragged.borrow().is_empty() {
                        held.tell_world(&drops::holds(&[]));
                    }
                }));
            }),
        );
    }

    fn dropped(self: &Rc<Self>, files: Vec<PathBuf>) {
        // Read beside the window, which goes on meanwhile.
        let read = gio::spawn_blocking(move || drops::read(&files));
        let held = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let read = read.await.ok().flatten();
            let Some(held) = held.upgrade() else { return };
            if read.is_none() {
                held.tell_person(drops::NOT_TAKEN_TITLE, drops::NOT_TAKEN_TEXT);
            }
            let files: Vec<_> = read
                .unwrap_or_default()
                .into_iter()
                .map(|file| {
                    let (kind, _) = gio::content_type_guess(Some(&file.name), &file.bytes);
                    let kind = gio::content_type_get_mime_type(&kind).unwrap_or_default();
                    serde_json::json!({
                        "name": file.name,
                        "type": kind.as_str(),
                        "data": glib::base64_encode(&file.bytes).as_str(),
                    })
                })
                .collect();
            held.tell_world(&format!("keeperDrop({})", serde_json::Value::from(files)));
        });
    }

    /// Run `script` in keeper's own script world of the page.
    fn tell_world(&self, script: &str) {
        self.evaluate(script, Some(clicks::WORLD), |_| {});
    }

    /// The page wishes to use something of the device: the person says, once
    /// for each kind they can say yes to ([`allowed`]). Everything else is
    /// refused, and so is a page nobody sees.
    fn wishes(self: &Rc<Self>, wish: &PermissionRequest) {
        let media = wish.downcast_ref::<UserMediaPermissionRequest>();
        let kind = match media {
            Some(media) => (media.is_for_audio_device() && !media.is_for_video_device())
                .then_some(Kind::Microphone),
            // The binding is older than this kind.
            None => (wish.type_().name() == "WebKitClipboardPermissionRequest")
                .then_some(Kind::Clipboard),
        };
        let at = self.page.uri().and_then(|at| Url::parse(&at).ok());
        let own = at.is_some_and(|at| guard::same_origin(&at, &self.origin));
        let Some(kind) = kind.filter(|_| own && self.seen()) else {
            wish.deny();
            return;
        };
        match self.allowed.said(kind) {
            Some(true) => return wish.allow(),
            Some(false) => return wish.deny(),
            None => {}
        }
        let asked = self.wishes.borrow().iter().any(|(other, _)| *other == kind);
        self.wishes.borrow_mut().push((kind, wish.clone()));
        if asked {
            return;
        }
        let held = Rc::downgrade(self);
        self.ask(
            (kind.ask_title(), kind.ask_text()),
            (allowed::ASK_NO, allowed::ASK_YES),
            move |yes| {
                let Some(held) = held.upgrade() else { return };
                held.allowed.say(kind, yes);
                let (now, later) = held
                    .wishes
                    .take()
                    .into_iter()
                    .partition::<Vec<_>, _>(|(other, _)| *other == kind);
                *held.wishes.borrow_mut() = later;
                // Hidden meanwhile, it is not given what the yes was for.
                let now = now.into_iter().map(|(_, wish)| wish).collect();
                if yes {
                    held.gives(now, BACK_WITHIN);
                } else {
                    now.iter().for_each(PermissionRequest::deny);
                }
            },
        );
    }

    /// Give the page what it asked for once the window has the focus again after
    /// the question: under Wayland what was copied can be read by no other. One
    /// that nobody sees by then is given nothing.
    fn gives(self: &Rc<Self>, wishes: Vec<PermissionRequest>, within: Duration) {
        let active = self.window().is_some_and(|window| window.is_active());
        if self.seen() && !active && !within.is_zero() {
            glib::timeout_add_local_once(
                LOOKS_BACK,
                clone!(@weak self as held => move || {
                    held.gives(wishes, within.saturating_sub(LOOKS_BACK));
                }),
            );
            return;
        }
        for wish in wishes {
            if self.seen() {
                wish.allow();
            } else {
                wish.deny();
            }
        }
    }

    /// Ask the person in keeper's own dialog; `then` hears whether they said
    /// yes. Closing it, or the page ending, is a no.
    fn ask(
        self: &Rc<Self>,
        (title, text): (&str, &str),
        (no, yes): (&str, &str),
        then: impl Fn(bool) + 'static,
    ) {
        let dialog = gtk::MessageDialog::new(
            self.window().as_ref(),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            title,
        );
        dialog.set_title(title);
        dialog.set_secondary_text(Some(text));
        dialog.add_button(no, gtk::ResponseType::Cancel);
        dialog.add_button(yes, gtk::ResponseType::Accept);
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let answered = Cell::new(false);
        self.shows(&dialog, move |answer| {
            // Closing it after the answer says another one.
            if !answered.replace(true) {
                then(answer == gtk::ResponseType::Accept);
            }
        });
    }

    fn tell_person(self: &Rc<Self>, title: &'static str, text: &'static str) {
        // One at a time, and nothing twice, however much goes wrong.
        let telling = self.telling.get();
        if telling.is_some() || !self.seen() {
            let mut later = self.later.borrow_mut();
            let waits = later
                .iter()
                .any(|one| matches!(one, Later::Say(_, other) if *other == text));
            if !waits && telling != Some(text) {
                later.push(Later::Say(title, text));
            }
            return;
        }
        self.telling.set(Some(text));
        let dialog = gtk::MessageDialog::new(
            self.window().as_ref(),
            gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Error,
            gtk::ButtonsType::Close,
            title,
        );
        dialog.set_title(title);
        dialog.set_secondary_text(Some(text));
        let held = Rc::downgrade(self);
        self.shows(&dialog, move |_| {
            if let Some(held) = held.upgrade() {
                held.telling.set(None);
                // Once this one is gone: what went wrong meanwhile.
                glib::idle_add_local_once(clone!(@weak held => move || held.looks()));
            }
        });
    }

    /// Show `dialog` until it is answered or the page ends.
    fn shows(
        self: &Rc<Self>,
        dialog: &gtk::MessageDialog,
        then: impl Fn(gtk::ResponseType) + 'static,
    ) {
        let held = Rc::downgrade(self);
        dialog.connect_response(move |dialog, answer| {
            then(answer);
            if let Some(held) = held.upgrade() {
                held.dialogs.borrow_mut().retain(|one| one != dialog);
            }
            dialog.close();
        });
        self.dialogs.borrow_mut().push(dialog.clone());
        dialog.show_all();
    }

    /// A file the page saves arrived, or did not: the person says where it
    /// goes, or is told ([`Saves`]).
    fn saves(self: &Rc<Self>, download: &Download) {
        let mut arriving = self.arriving.borrow_mut();
        arriving.retain(|one| one.upgrade().is_some());
        arriving.push(download.downgrade());
        // Of a page nobody sees, or one too many at once: not taken, and the
        // person, who may know of none, is told nothing.
        let taken = Rc::new(Cell::new(true));
        let takes = Rc::clone(&taken);
        download.connect_decide_destination(clone!(@weak self as held => @default-return false,
            move |download, name| {
                let at = held.seen().then(|| held.saves.begin(Path::new(name)));
                match at.flatten() {
                    Some(at) => download.set_destination(&at.to_string_lossy()),
                    None => {
                        takes.set(false);
                        download.cancel();
                    }
                }
                true
            }
        ));
        let failed = Rc::new(Cell::new(false));
        let said = Rc::clone(&failed);
        download.connect_failed(move |_, _| said.set(true));
        // Said after a failure too.
        download.connect_finished(clone!(@weak self as held => move |download| {
            if !taken.get() {
                return;
            }
            let at = PathBuf::from(download.destination().unwrap_or_default().as_str());
            // A server that stops halfway is no failure to WebKitGTK.
            let promised = download.response().map_or(0, |r| r.content_length());
            if failed.get() || download.received_data_length() < promised {
                held.saves.end(&at);
                held.tell_person(saves::FAILED_TITLE, saves::FAILED_TEXT);
            } else {
                held.where_to(at);
            }
        }));
    }

    fn where_to(self: &Rc<Self>, from: PathBuf) {
        if !self.seen() {
            // It arrived after the page was hidden: asked about once it shows.
            self.later.borrow_mut().push(Later::Save(from));
            return;
        }
        let dialog = gtk::FileChooserNative::new(
            Some(saves::ASK_TITLE),
            self.window().as_ref(),
            gtk::FileChooserAction::Save,
            Some("Save"),
            Some("Cancel"),
        );
        dialog.set_do_overwrite_confirmation(true);
        dialog.set_current_name(&from.file_name().unwrap_or_default().to_string_lossy());
        let place = glib::user_special_dir(glib::UserDirectory::Downloads);
        dialog.set_current_folder(place.unwrap_or_else(glib::home_dir));
        let file = from.clone();
        dialog.connect_response(clone!(@weak self as held => move |dialog, answer| {
            let to = dialog.filename();
            if let Some(to) = to.filter(|_| answer == gtk::ResponseType::Accept) {
                if saves::put(&from, &to).is_err() {
                    held.tell_person(saves::FAILED_TITLE, saves::FAILED_TEXT);
                }
            }
            held.saves.end(&from);
            // Nothing else keeps it, and it is in the middle of saying this.
            let dialog = dialog.clone();
            glib::idle_add_local_once(move || {
                held.saving.borrow_mut().retain(|(one, _)| *one != dialog);
            });
        }));
        self.saving.borrow_mut().push((dialog.clone(), file));
        dialog.show();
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
        glib::timeout_add_local_once(
            AGAIN_AFTER,
            clone!(@weak self as held => move || {
                let wanted = held.wanted.borrow().as_ref().map(|(url, _)| url.clone());
                if let Some(url) = wanted {
                    held.loads_uri(url.as_str());
                }
            }),
        );
    }

    /// Tell keeper where the page stands: the path alone, when it changed. One
    /// that is broken, or is on its way to where keeper sent it, stands nowhere
    /// until it is there.
    fn tells(&self) {
        let (_, there) = self.loads.get();
        if self.broken.get() || !there {
            return;
        }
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
                ask(
                    &self.page,
                    clicks::SEEN,
                    clone!(@weak self as held => move |answer| {
                        if let Some(seen) = answer.as_deref().and_then(Seen::parse) {
                            held.decide(&to, how, gesture, (&seen, Duration::ZERO));
                        }
                    }),
                );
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

    /// Ask the person about `to`: one question at a time, and none about a
    /// host they said no to a moment ago. After a no the page may ask about no
    /// host at all for that long, until the person `clicked` something in it
    /// again, and then once for that click. None of a page they do not see.
    fn ask_person(self: &Rc<Self>, to: &Url, clicked: Option<&str>) {
        let host = clicks::host(to);
        let clicked = clicked.filter(|click| !self.asked.borrow().holds(click));
        let waits = {
            let (mut refused, now) = (self.refused.borrow_mut(), Instant::now());
            refused.holds(&host, now) || (clicked.is_none() && refused.holds(EVERY_HOST, now))
        };
        if self.asking.get() || waits || !self.seen() {
            return;
        }
        self.asking.set(true);
        if let Some(click) = clicked {
            self.asked
                .borrow_mut()
                .add(click.to_owned(), Instant::now());
        }
        let (held, to) = (Rc::downgrade(self), to.clone());
        self.ask(
            (clicks::ASK_TITLE, &clicks::ask_text(&to)),
            (clicks::ASK_NO, clicks::ASK_YES),
            move |yes| {
                let Some(held) = held.upgrade() else { return };
                held.asking.set(false);
                if yes {
                    held.browser(&to);
                } else {
                    let (mut refused, now) = (held.refused.borrow_mut(), Instant::now());
                    refused.add(clicks::host(&to), now);
                    refused.add(EVERY_HOST.to_owned(), now);
                }
            },
        );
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
        // Of the page's own web data, with no script and nobody listening.
        let view = WebView::builder().related_view(&self.page).build();
        holder.pack_start(&view, true, true, 0);
        view.connect_decide_policy(clone!(@weak self as held => @default-return true,
            move |_, decision, kind| {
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
            }
        ));
        // It opens no window of its own, and is given nothing of the device.
        view.connect_create(|_, _| None);
        view.connect_permission_request(|_, wish| {
            wish.deny();
            true
        });
        view.connect_print(|_, _| true);
        view.connect_enter_fullscreen(|_| true);
        view.connect_close(clone!(@weak self as held => move |_| held.done(id)));
        glib::timeout_add_local_once(
            WAITING_FOR,
            clone!(@weak self as held => move || held.done(id)),
        );
        self.waiting.borrow_mut().push(Waiting {
            id,
            view: view.clone(),
            _holder: holder,
            gesture: action.is_user_gesture(),
            seen: None,
            to: None,
        });
        ask(
            &self.page,
            clicks::SEEN,
            clone!(@weak self as held => move |answer| {
                let seen = answer.as_deref().and_then(Seen::parse);
                if seen.is_none() {
                    held.done(id);
                }
                let now = Instant::now();
                held.with(id, |waiting| waiting.seen = seen.map(|seen| (seen, now)));
                held.settle(id);
            }),
        );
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
            ready.then(|| Some((w.to.clone()?, w.seen.clone()?, w.gesture, w.view.clone())))?
        });
        let Some(((to, came), (seen, then), gesture, view)) = ready else {
            return;
        };
        let after = came.saturating_duration_since(then);
        if !self.decide(&to, How::Opens { own: None }, gesture, (&seen, after)) {
            self.done(id);
            return;
        }
        ask(
            &view,
            clicks::ORIGIN,
            clone!(@weak self as held => move |origin| {
                let own = origin.is_some_and(|o| o == held.origin.origin().ascii_serialization());
                held.decide(&to, How::Opens { own: Some(own) }, gesture, (&seen, after));
                held.done(id);
            }),
        );
    }

    /// Window `id` is gone. Not at once: it may be the one that says so.
    fn done(self: &Rc<Self>, id: u64) {
        glib::idle_add_local_once(clone!(@weak self as held => move || {
            let gone = {
                let mut waiting = held.waiting.borrow_mut();
                let at = waiting.iter().position(|w| w.id == id);
                at.map(|at| waiting.swap_remove(at))
            };
            // Ended outside the borrow: a view going may say so.
            drop(gone);
        }));
    }
}

/// What becomes of a microphone in state `now` of a page that is `seen` or not,
/// and whether it was keeper that silenced it, as `by_keeper` says it was
/// before: `None` leaves it as it is.
fn listens(
    now: MediaCaptureState,
    seen: bool,
    by_keeper: bool,
) -> (Option<MediaCaptureState>, bool) {
    match now {
        MediaCaptureState::Active if !seen => (Some(MediaCaptureState::Muted), true),
        MediaCaptureState::Muted if seen && by_keeper => (Some(MediaCaptureState::Active), false),
        MediaCaptureState::Muted => (None, by_keeper),
        // Just silenced and seen again at once, as when the page moves between
        // two windows: the engine says "muted" only after this, and then it is
        // still keeper that did it.
        MediaCaptureState::Active => (None, by_keeper),
        _ => (None, false),
    }
}

/// Whether `event` is the key the person pastes with. Pasting without
/// formatting (Shift too) is for text.
fn pastes(event: &gdk::EventKey) -> bool {
    let held = event.state()
        & (ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK | ModifierType::MOD1_MASK);
    let pressed = event.keyval();
    (held == ModifierType::CONTROL_MASK && (pressed == key::v || pressed == key::V))
        || (held == ModifierType::SHIFT_MASK
            && (pressed == key::Insert || pressed == key::KP_Insert))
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

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
