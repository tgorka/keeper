//! The companion's page inside keeper's own window (AA/AD-2, AA/AD-3), or in a
//! window of its own of keeper's process.
//!
//! [`prepare`] makes the ground while keeper's window is made: its page moves
//! into a `gtk::Overlay`. The view is laid over it there, where keeper's page
//! says ([`place`]), and is told and heard as the window in a process of its
//! own is ([`ToWindow`], [`FromWindow`]). Shown, hidden or placed elsewhere in
//! keeper's window it is the same page, and nothing is loaded again.
//!
//! - Between the two windows the page is loaded anew ([`Ground::renew`]):
//!   WebKitGTK on GTK 3 draws with what the graphics card holds for the window
//!   a view was first drawn in, and never asks for another window's. A view
//!   moved to another one is black there, or shows what that window drew
//!   (measured, 2.54.3 under Wayland; without a graphics card it paints). So no
//!   view is ever moved: the page writes down what nobody sent
//!   ([`View::leave`]), and another view takes its place.
//! - It is on the screen only while keeper's page shows it and it is there to
//!   be seen ([`ready`]). Until then it lies beyond the page's edge in its
//!   true size, so that the client finds the width it will have.
//! - The focus enters it by a press in it or by [`focus`], never by itself: a
//!   question the page asks (`confirm()`) would take it, and the next Enter
//!   meant for keeper would say yes to it (measured).
//! - A key held down goes on being the side's it was pressed in, whatever gets
//!   the focus ([`super::keys`]).
//! - Four keys are taken before the page: F6 and Shift+F6, which leave the
//!   view, Shift+F11, which leaves it to be made smaller, and F11 for full
//!   screen. No other.
//!
//! Everything here is the GTK thread's; what comes from elsewhere is handed
//! over to it. Nothing here logs, as nothing in this module's process does.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gtk::gdk::{self, keys::constants as key, ModifierType};
use gtk::glib::{self, clone, Propagation};
use gtk::prelude::*;
use gtk::{gdk_pixbuf, gio};
use javascriptcore::ValueExt as _;
use tokio::sync::watch;
use url::Url;
use webkit2gtk::{LoadEvent, WebView, WebViewExt as _};

use super::engine::Serving;
use super::keys::{Event, Keys, Press, Side};
use super::messages::{FromWindow, Geometry, ToWindow};
use super::placement::{self, Rect};
use super::view::{Page, Stands, View};
use super::{guard, theme, Out, Start};

/// A moved view paints again once its size changes (measured under X11), and
/// so does one that comes in from beyond the edge: it is a pixel narrower for
/// this long.
const NUDGED: Duration = Duration::from_millis(100);

/// How long another view waits for one that signs in, and how often it looks.
const SIGNS_WITHIN: Duration = Duration::from_secs(20);
const LOOKS_AGAIN: Duration = Duration::from_millis(250);

/// How long the desktop may take to bring a window up.
const COMES_WITHIN: Duration = Duration::from_secs(10);

/// The script world in which keeper's page is asked for its scale.
const WORLD: &str = "keeper-placement";

thread_local! {
    static GROUND: RefCell<Option<Rc<Ground>>> = const { RefCell::new(None) };
}

/// The ground was made.
static THERE: AtomicBool = AtomicBool::new(false);

/// The person looks at where the view is, there already or about to be.
static LOOKED_AT: AtomicBool = AtomicBool::new(false);

/// Whether the person may be asked something for the view's sake.
pub(crate) fn looked_at() -> bool {
    LOOKED_AT.load(Ordering::Relaxed)
}

/// The view is before the person: on the screen, in the window that has the
/// focus.
static FACED: LazyLock<watch::Sender<bool>> = LazyLock::new(watch::Sender::default);

/// Whether the view is before the person, now and at each change.
pub(crate) fn faced() -> watch::Receiver<bool> {
    FACED.subscribe()
}

/// Said each time the person presses a key or a button in the view.
static TOUCHED: LazyLock<watch::Sender<()>> = LazyLock::new(watch::Sender::default);

/// Wakes each time the person presses something in the view.
pub(crate) fn touched() -> watch::Receiver<()> {
    TOUCHED.subscribe()
}

/// Whether the view can be laid inside keeper's window.
pub(crate) fn there() -> bool {
    THERE.load(Ordering::Relaxed)
}

/// Make the ground in the window whose page is `main`, keeper's: before the
/// window is drawn, since a page moved later does not paint (AA/AD-3).
/// Answers whether it could, and must be called on the GTK thread.
pub fn prepare(main: &WebView) -> bool {
    let window = main.toplevel().and_downcast::<gtk::ApplicationWindow>();
    let Some(window) = window else {
        return false;
    };
    let Some(before) = main.parent().and_downcast::<gtk::Container>() else {
        return false;
    };
    if there() || before.parent().as_ref() != Some(window.upcast_ref()) {
        return false;
    }
    before.remove(main);
    window.remove(&before);
    // The page's parent must be the window's own child: what gives keeper's
    // window its edges to resize it by looks for the window there.
    let overlay = gtk::Overlay::new();
    overlay.add(main);
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    overlay.add_overlay(&holder);
    // Empty and unseen, it stays in the window it was made for.
    before.set_no_show_all(true);
    before.hide();
    overlay.add_overlay(&before);
    window.add(&overlay);
    overlay.show();
    main.show();
    main.grab_focus();
    // keeper's window has no Alt shortcuts of GTK's, but a question of the
    // page's (`confirm()`) brings some for its buttons, which would answer to
    // keeper's own Alt keys: they answer to a key no keyboard has.
    window.set_mnemonic_modifier(ModifierType::HYPER_MASK);
    let ground = Rc::new(Ground {
        window,
        overlay,
        main: main.clone(),
        holder,
        own: RefCell::default(),
        laid: RefCell::default(),
        rect: Cell::default(),
        scale: Cell::new(1.0),
        shown: Cell::new(false),
        ready: Cell::new(false),
        inside: Cell::new(true),
        born: Cell::new(true),
        renewing: Cell::new(false),
        loads: Cell::new(false),
        leaving: Cell::new(false),
        signs: Cell::new(None),
        looks_again: Cell::new(false),
        seen: Cell::new(false),
        wanted: Cell::new(false),
        entering: Cell::new(false),
        within: Cell::new(false),
        presses: RefCell::default(),
        keys: RefCell::default(),
        raising: Cell::default(),
    });
    ground.connect();
    GROUND.with(|here| *here.borrow_mut() = Some(ground));
    THERE.store(true, Ordering::Relaxed);
    true
}

/// Do `act` on the ground, in the order asked for.
fn on_ground(act: impl FnOnce(&Rc<Ground>) + Send + 'static) {
    glib::MainContext::default().spawn(async move {
        let ground = GROUND.with(|here| here.borrow().clone());
        if let Some(ground) = ground {
            act(&ground);
        }
    });
}

/// Which view is meant: what was still to be told to one that ended is not the
/// next one's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Name(u64);

impl Name {
    fn next() -> Self {
        static LAID: AtomicU64 = AtomicU64::new(0);
        Self(LAID.fetch_add(1, Ordering::Relaxed))
    }

    /// Whether the view that is `there`, if any, is the one meant.
    fn is(self, there: Option<Self>) -> bool {
        there == Some(self)
    }
}

/// Begin a view as `start` says, which says things to `out`; `ended` is given
/// what served it once it is gone from the window. Answers its name.
pub(crate) fn lay(start: Start, out: Out, ended: impl FnOnce(Serving) + Send + 'static) -> Name {
    let name = Name::next();
    on_ground(move |ground| {
        ground.ready.set(false);
        *ground.laid.borrow_mut() = Some(Laid {
            name,
            start,
            out,
            view: None,
            asked: RefCell::default(),
            told: Cell::new(None),
            ended: Box::new(ended),
        });
    });
    name
}

/// Tell the view of that name, if it is there still.
pub(crate) fn tell(name: Name, message: ToWindow) {
    on_ground(move |ground| {
        let there = ground.laid.borrow().as_ref().map(|laid| laid.name);
        if name.is(there) {
            ground.hear(message);
        }
    });
}

/// keeper's page shows the view at `rect`, or hides it.
pub(crate) fn place(rect: Rect, shown: bool) {
    on_ground(move |ground| ground.place(rect, shown));
}

/// Whether there is something to see in the view.
pub(crate) fn ready(ready: bool) {
    on_ground(move |ground| {
        ground.ready.set(ready);
        ground.settle();
    });
}

/// The keyboard goes into the view, as soon as it is on the screen.
pub(crate) fn focus() {
    on_ground(|ground| {
        ground.wanted.set(true);
        ground.settle();
    });
}

/// keeper's window is to come up over another program, which `act` does, on the
/// GTK thread: what is held or typed there goes into no page, and the keyboard
/// is in keeper's page, not in a conversation of the view's.
pub(crate) fn raise(act: impl FnOnce() + Send + 'static) {
    if !there() {
        act();
        return;
    }
    on_ground(move |ground| {
        ground.main.grab_focus();
        ground.wanted.set(false);
        ground.raising.set(Some(Instant::now()));
        ground.keys.borrow_mut().raised(Instant::now());
        act();
    });
}

/// Let the view's page write down what it holds; `written` is called with `true` once the
/// page confirmed (or when no companion view is open), or `false` if the page timed out or
/// failed to evaluate. The page goes on.
pub(crate) fn write_down(written: impl FnOnce(bool) + Send + 'static) {
    on_ground(move |ground| match &*ground.laid.borrow() {
        Some(Laid {
            view: Some(view), ..
        }) => view.leave_reporting(written),
        _ => written(true),
    });
}

/// A window of the view's own.
struct Own {
    window: gtk::Window,
    holder: gtk::Box,
}

/// The view that is there, or is about to be.
struct Laid {
    name: Name,
    start: Start,
    out: Out,
    view: Option<View>,
    /// Where keeper sent the view while another is to take its place: that is the
    /// other's to load, since this one may not get there any more.
    asked: RefCell<Option<Url>>,
    /// The size and place keeper was told last.
    told: Cell<Option<Geometry>>,
    ended: Box<dyn FnOnce(Serving) + Send>,
}

impl Laid {
    /// What its view is made with, to stay on `at`'s origin.
    fn page(&self, at: &Url) -> Page {
        let shut = self.out.clone();
        Page {
            origin: at.clone(),
            script: theme::init_script(&at.origin().ascii_serialization()),
            web_data: self.start.web_data.clone(),
            out: self.out.clone(),
            // Nothing is left to see of it.
            shut: Rc::new(move || shut.say(&FromWindow::Failed {})),
        }
    }
}

struct Ground {
    window: gtk::ApplicationWindow,
    overlay: gtk::Overlay,
    /// keeper's own page.
    main: WebView,
    /// Where the view is while it is inside.
    holder: gtk::Box,
    own: RefCell<Option<Own>>,
    laid: RefCell<Option<Laid>>,
    /// What keeper's page said last, and how many of the window's pixels one
    /// of its own is.
    rect: Cell<Rect>,
    scale: Cell<f64>,
    shown: Cell<bool>,
    ready: Cell<bool>,
    /// The view stands here, not in its own window.
    inside: Cell<bool>,
    /// Where it was made, and so where it can be drawn.
    born: Cell<bool>,
    /// Another takes its place, and is not there to be seen yet.
    renewing: Cell<bool>,
    /// The first page of a view is on its way.
    loads: Cell<bool>,
    /// The one before still writes down what it holds.
    leaving: Cell<bool>,
    /// Since when another waits for it to sign in, and whether that is looked at.
    signs: Cell<Option<Instant>>,
    looks_again: Cell<bool>,
    /// It was on the screen when it was last looked at.
    seen: Cell<bool>,
    /// The keyboard goes into the view once it is on the screen.
    wanted: Cell<bool>,
    /// The focus may enter the view now, and it is there.
    entering: Cell<bool>,
    within: Cell<bool>,
    /// The button that Enter presses in what the page asks, while the person is
    /// not there.
    presses: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    /// The keys that are down, and whose they are.
    keys: RefCell<Keys>,
    /// When keeper brought up a window that has not had the focus since.
    raising: Cell<Option<Instant>>,
}

/// What a key taken before the page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Taken {
    Leave { back: bool, shrink: bool },
    FullScreen,
}

fn taken(pressed: gdk::keys::Key, state: ModifierType) -> Option<Taken> {
    // Not the locks, nor a pressed mouse button.
    let state = state
        & (ModifierType::SHIFT_MASK
            | ModifierType::CONTROL_MASK
            | ModifierType::MOD1_MASK
            | ModifierType::SUPER_MASK
            | ModifierType::META_MASK
            | ModifierType::MOD5_MASK);
    let shift = state == ModifierType::SHIFT_MASK;
    if !state.is_empty() && !shift {
        return None;
    }
    match pressed {
        key::F6 => Some(Taken::Leave {
            back: shift,
            shrink: false,
        }),
        key::F11 if shift => Some(Taken::Leave {
            back: false,
            shrink: true,
        }),
        key::F11 => Some(Taken::FullScreen),
        _ => None,
    }
}

/// Whether the overlay child should be allocated inside keeper's visible page
/// rectangle rather than parked beyond the right edge (`x = size.0`).
const fn placed_on_screen(shown: bool, ready: bool, drawn: bool) -> bool {
    shown && ready && drawn
}

impl Ground {
    fn connect(self: &Rc<Self>) {
        self.overlay.connect_get_child_position(
            clone!(@weak self as ground => @default-return None, move |_, child| {
                (child == ground.holder.upcast_ref::<gtk::Widget>()).then(|| ground.lies())
            }),
        );
        // After GTK moved it, so that it is back before another key is heard.
        self.window.connect_local(
            "set-focus",
            true,
            clone!(@weak self as ground => @default-return None, move |_| {
                ground.focus_moved();
                None
            }),
        );
        // Every key of the window comes by here first, whatever in it has the
        // focus: a question of the page's own is no part of its web view.
        self.window.connect_key_press_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, event| {
                if ground.has_focus() {
                    return ground.pressed(event);
                }
                let Some(press) = ground.hears(event, Side::Keeper) else {
                    return Propagation::Stop;
                };
                // The person goes on in keeper: the keyboard stays there. One that
                // was handed back says nothing of that.
                if !matches!(press, Press::Back(_)) {
                    ground.wanted.set(false);
                }
                ground.disarm();
                Propagation::Proceed
            }),
        );
        self.window.connect_key_release_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, event| {
                let side = if ground.has_focus() { Side::View } else { Side::Keeper };
                ground.released(event, side)
            }),
        );
        self.window
            .connect_map(clone!(@weak self as ground => move |_| ground.looked_at()));
        self.window
            .connect_unmap(clone!(@weak self as ground => move |_| ground.looked_at()));
        self.window
            .connect_is_active_notify(clone!(@weak self as ground => move |window| {
                if window.is_active() && ground.came() {
                    ground.keys.borrow_mut().raised(Instant::now());
                }
                ground.looked_at();
            }));
        self.window.connect_window_state_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, _| {
                ground.window_changed();
                Propagation::Proceed
            }),
        );
        let main = &self.main;
        main.connect_button_press_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, _| {
                ground.wanted.set(false);
                Propagation::Proceed
            }),
        );
    }

    /// The window that has the focus from now on is the one keeper brought up:
    /// it may take the desktop a while, and only then do keys come here.
    fn came(&self) -> bool {
        let since = self.raising.take();
        since.is_some_and(|since| since.elapsed() < COMES_WITHIN)
    }

    fn view(&self) -> Option<WebView> {
        let laid = self.laid.borrow();
        let view = laid.as_ref()?.view.as_ref()?;
        Some(view.widget().clone())
    }

    fn out(&self) -> Option<Out> {
        self.laid.borrow().as_ref().map(|laid| laid.out.clone())
    }

    fn say(&self, message: &FromWindow) {
        // Said outside the borrow: whoever hears it may ask for more.
        if let Some(out) = self.out() {
            out.say(message);
        }
    }

    fn hear(self: &Rc<Self>, message: ToWindow) {
        match message {
            ToWindow::Go { url } => {
                let Some(url) = Url::parse(&url).ok().filter(guard::is_web) else {
                    return;
                };
                if self.view().is_none() && !self.make(&url) {
                    self.end();
                    return;
                }
                if let Some(Laid {
                    view: Some(view),
                    asked,
                    ..
                }) = &*self.laid.borrow()
                {
                    if self.at_home() {
                        view.go(&url);
                    } else {
                        asked.replace(Some(url));
                    }
                }
                self.settle();
            }
            ToWindow::Raise {} => {
                if let Some(own) = self.own.borrow().as_ref().filter(|_| !self.inside.get()) {
                    self.presents(&own.window);
                }
                self.say(&FromWindow::Raised {});
            }
            ToWindow::Stand { inside } => self.stand(inside),
            // The process follows keeper's own look already.
            ToWindow::Theme { .. } => {}
            ToWindow::Close {} => self.end(),
        }
    }

    /// Make the view, to stay on `at`'s origin.
    fn make(self: &Rc<Self>, at: &Url) -> bool {
        let page = self.laid.borrow().as_ref().map(|laid| laid.page(at));
        let inside = self.inside.get();
        let Some(view) = page.and_then(|page| View::new(&self.place_of(inside), page, None)) else {
            return false;
        };
        self.born.set(inside);
        self.loads.set(true);
        self.attend(view.widget());
        if let Some(laid) = &mut *self.laid.borrow_mut() {
            laid.view = Some(view);
        }
        self.settle();
        self.say(&FromWindow::Ready {});
        true
    }

    /// Hear the presses in the view before its page does, and when that page is
    /// there.
    fn attend(self: &Rc<Self>, view: &WebView) {
        view.connect_button_press_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, _| {
                ground.enters();
                Propagation::Proceed
            }),
        );
        view.connect_touch_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, _| {
                ground.enters();
                Propagation::Proceed
            }),
        );
        view.connect_load_changed(
            clone!(@weak self as ground => move |page, event| if event == LoadEvent::Finished {
                ground.is_there(page);
            }),
        );
        view.connect_web_process_terminated(
            clone!(@weak self as ground => move |page, _| ground.is_there(page)),
        );
    }

    /// Whether the focus is in the view: on its page, or on what the page asks
    /// in a dialog, which lies in the view.
    fn has_focus(&self) -> bool {
        let focus = self.window.focused_widget();
        focus.is_some_and(|focus| self.lies_in_view(&focus))
    }

    /// The focus went somewhere in keeper's window. Into the view it goes by the
    /// person's act alone: not by the page's own, a question it asks among it,
    /// nor by going past the last thing in keeper's page.
    fn focus_moved(&self) {
        if self.window.focused_widget().is_none() {
            // On its way: what was asked is answered.
            return;
        }
        let enters = self.has_focus();
        if enters && !self.within.get() && !self.entering.get() {
            self.main.grab_focus();
            return;
        }
        self.within.set(enters);
        let presses = self.presses.take().and_then(|button| button.upgrade());
        if let Some(button) = presses {
            if enters && self.lies_in_view(&button) {
                self.window.set_default(Some(&button));
            } else if !enters {
                *self.presses.borrow_mut() = Some(button.downgrade());
            }
        }
    }

    fn lies_in_view(&self, widget: &gtk::Widget) -> bool {
        self.view().is_some_and(|view| {
            widget == view.upcast_ref::<gtk::Widget>() || widget.is_ancestor(&view)
        })
    }

    /// Before a key of keeper's goes on: the button of a question the page asks
    /// makes itself the window's own, which GTK presses for every Enter that
    /// keeper's page has no use for (measured). It is given back when the person
    /// goes into the view.
    fn disarm(&self) {
        let button = self.window.default_widget();
        if let Some(button) = button.filter(|button| self.lies_in_view(button)) {
            self.window.set_default(None::<&gtk::Widget>);
            *self.presses.borrow_mut() = Some(button.downgrade());
        }
    }

    /// The person pressed in the view: the focus may follow, in this event.
    fn enters(self: &Rc<Self>) {
        TOUCHED.send_replace(());
        self.entering.set(true);
        glib::idle_add_local_once(clone!(@weak self as ground => move || {
            ground.entering.set(false);
        }));
    }

    /// What a press is to the page on `side`, which has the focus; `None` when
    /// that page is not to hear it.
    fn hears(&self, event: &gdk::EventKey, side: Side) -> Option<Press> {
        let now = Instant::now();
        let press = Event {
            key: event.hardware_keycode(),
            time: event.time(),
            single: event.is_modifier() || !self.window.display().backend().is_wayland(),
        };
        // Its own window is up before its page is.
        let comes = self.renewing.get() || (self.loads.get() && !self.inside.get());
        let heard = {
            let mut keys = self.keys.borrow_mut();
            if side == Side::View && comes {
                keys.page_comes(now);
            }
            keys.pressed(press, side, now)
        };
        match heard {
            Press::Other => None,
            Press::Back(from) if from != side => {
                self.hand_back(from, event);
                None
            }
            press => Some(press),
        }
    }

    /// A press comes back from the view on `from`, whose page had no use for it,
    /// and the focus is on the other side by now. That view passes on the next
    /// press it gets unheard: this one, or it would be a key the person types.
    fn hand_back(&self, from: Side, event: &gdk::EventKey) {
        let view = match from {
            Side::Keeper => Some(self.main.clone()),
            Side::View => self.view(),
        };
        if let Some(view) = view.filter(|view| view.is_realized()) {
            view.event(event);
        }
    }

    fn released(&self, event: &gdk::EventKey, side: Side) -> Propagation {
        let code = event.hardware_keycode();
        if self.keys.borrow_mut().released(code, side) {
            Propagation::Proceed
        } else {
            Propagation::Stop
        }
    }

    fn pressed(&self, event: &gdk::EventKey) -> Propagation {
        let Some(press) = self.hears(event, Side::View) else {
            return Propagation::Stop;
        };
        if !matches!(press, Press::Back(_)) {
            TOUCHED.send_replace(());
        }
        let act = taken(event.keyval(), event.state());
        // In its own window every key is the page's.
        let Some(act) = act.filter(|_| self.inside.get()) else {
            return Propagation::Proceed;
        };
        self.keys.borrow_mut().take(event.hardware_keycode());
        match act {
            Taken::Leave { back, shrink } => {
                self.main.grab_focus();
                self.say(&FromWindow::Leave { back, shrink });
            }
            Taken::FullScreen => self.say(&FromWindow::FullScreen {}),
        }
        Propagation::Stop
    }

    /// Where the view lies in keeper's window.
    fn lies(&self) -> gdk::Rectangle {
        let page = self.overlay.allocation();
        let size = (page.width(), page.height());
        let (x, y, width, height) = placement::within(self.rect.get(), self.scale.get(), size)
            .unwrap_or((0, 0, size.0.max(1), size.1.max(1)));
        // Not to be seen (hidden or not yet drawn): park beyond the right edge
        // at its true size so WebKitGTK keeps layout width without covering keeper.
        let there = placed_on_screen(self.shown.get(), self.ready.get(), self.is_drawn());
        let x = if there { x } else { size.0 };
        gdk::Rectangle::new(x, y, width, height)
    }

    fn place(self: &Rc<Self>, rect: Rect, shown: bool) {
        let shown = shown && rect.width > 0.0 && rect.height > 0.0;
        if shown {
            self.rect.set(rect);
        }
        self.shown.set(shown);
        self.settle();
        if !shown {
            return;
        }
        // The desktop's text size makes the page's pixels larger than the
        // window's: the page alone knows by how much.
        self.main.evaluate_javascript(
            "devicePixelRatio",
            Some(WORLD),
            None,
            gio::Cancellable::NONE,
            clone!(@weak self as ground => move |answer| {
                let own = f64::from(ground.main.scale_factor());
                let scale = answer.map_or(1.0, |value| value.to_double() / own);
                if scale.is_finite()
                    && scale > 0.0
                    && scale != ground.scale.replace(scale)
                    && ground.shown.get()
                {
                    ground.overlay.queue_resize();
                }
            }),
        );
    }

    /// Whether the view is where the person sees it, inside.
    fn on_screen(&self) -> bool {
        self.inside.get() && self.shown.get() && self.ready.get() && self.is_drawn()
    }

    /// Whether what is there can be drawn where it stands, and is loaded.
    fn is_drawn(&self) -> bool {
        self.at_home() && !self.renewing.get()
    }

    /// Note whether the person looks at where the view is: keeper's own window
    /// may be hidden or minimised around it.
    fn looked_at(&self) {
        let up = self.window.is_mapped()
            && !self
                .window
                .window()
                .is_some_and(|window| window.state().contains(gdk::WindowState::ICONIFIED));
        let looked_at = !self.inside.get() || (self.shown.get() && up);
        LOOKED_AT.store(looked_at, Ordering::Relaxed);
        let faced = if self.inside.get() {
            self.on_screen() && up && self.window.is_active()
        } else {
            let own = self.own.borrow();
            // There is something in it to see: not a page on its way, nor one that
            // was made for the other window.
            self.ready.get()
                && self.is_drawn()
                && own
                    .as_ref()
                    .is_some_and(|own| own.window.is_visible() && own.window.is_active())
        };
        FACED.send_if_modified(|was| std::mem::replace(was, faced) != faced);
    }

    /// keeper's window, or the view's own, is shown, hidden or minimised.
    fn window_changed(&self) {
        self.looked_at();
        if let Some(Laid {
            view: Some(view), ..
        }) = &*self.laid.borrow()
        {
            view.looks();
        }
    }

    /// Show, hide and focus the view as it is to be now.
    fn settle(self: &Rc<Self>) {
        self.renew();
        self.looked_at();
        if let Some(Laid {
            view: Some(view), ..
        }) = &*self.laid.borrow()
        {
            view.stands(if !self.at_home() {
                Stands::Hidden
            } else if !self.inside.get() {
                Stands::Window
            } else if self.on_screen() {
                Stands::Inside
            } else {
                Stands::Hidden
            });
        }
        let Some(view) = self.view() else { return };
        if !self.inside.get() {
            if !self.at_home() {
                // Old view still in the overlay while renewing to its own window:
                // hide both the WebView and its holder so Wayland unmaps it at once.
                view.hide();
                self.holder.hide();
                self.overlay.queue_draw();
            } else {
                self.holder.hide();
                view.show();
            }
            // The one thing in its own window: keys go there without a press.
            if self.at_home() && !view.has_focus() && !view.is_focus() {
                view.grab_focus();
            }
            if self.wanted.replace(false) {
                if let Some(own) = &*self.own.borrow() {
                    self.presents(&own.window);
                }
            }
            return;
        }
        if !self.on_screen() && self.has_focus() {
            // Before it is gone: a window without a focus hears no key.
            self.main.grab_focus();
        }
        if self.shown.get() {
            view.show();
            self.holder.show();
        } else {
            // Under Wayland, hiding only the parent `gtk::Box` can leave WebKitGTK's
            // subsurface mapped at its last allocation; hide the WebView itself and
            // redraw the overlay so keeper's page repaints underneath.
            view.hide();
            self.holder.hide();
            self.wanted.set(false);
            self.overlay.queue_draw();
        }
        let seen = self.on_screen();
        if seen && !self.seen.replace(seen) {
            nudge(&view);
        }
        self.seen.set(seen);
        self.overlay.queue_resize();
        if self.on_screen() && self.wanted.replace(false) {
            self.entering.set(true);
            if let Some(Laid {
                view: Some(view), ..
            }) = &*self.laid.borrow()
            {
                view.focus();
            }
            self.entering.set(false);
        }
    }

    /// The box the view is in, inside or in its own window.
    fn place_of(self: &Rc<Self>, inside: bool) -> gtk::Box {
        if inside {
            return self.holder.clone();
        }
        if let Some(own) = &*self.own.borrow() {
            return own.holder.clone();
        }
        let own = self.window_of_its_own();
        let holder = own.holder.clone();
        *self.own.borrow_mut() = Some(own);
        holder
    }

    /// The view stands in keeper's window from now on, or in its own.
    fn stand(self: &Rc<Self>, inside: bool) {
        if self.inside.replace(inside) != inside && (inside || self.has_focus()) {
            // Not left with a view that is hidden: a window without a focus hears
            // no key.
            self.main.grab_focus();
        }
        if !inside {
            self.place_of(false);
        }
        if let Some(own) = &*self.own.borrow() {
            if inside {
                // The page's own way out of full screen is not taken inside.
                own.window.unfullscreen();
                own.window.hide();
            } else {
                self.shows(&own.window);
            }
        }
        self.settle();
    }

    /// Whether the view was made where it stands now, and so can be drawn.
    fn at_home(&self) -> bool {
        self.born.get() == self.inside.get()
    }

    /// Have another view take the place of one that was made for the other
    /// window: on the same web data, at the same address. The one before stays
    /// where it was made, unseen, until it wrote down what nobody sent. Nothing is
    /// done for a view nobody sees: it may yet go back.
    fn renew(self: &Rc<Self>) {
        if self.renewing.get() {
            return;
        }
        let laid = self.laid.borrow();
        let Some(Laid {
            name,
            view: Some(view),
            asked,
            ..
        }) = &*laid
        else {
            return;
        };
        if self.at_home() {
            self.signs.set(None);
            // It stays after all, and goes where it was sent meanwhile.
            if let Some(url) = asked.take() {
                view.go(&url);
            }
            return;
        }
        let asked = asked.borrow().is_some();
        let seen = !self.inside.get() || self.shown.get();
        if !asked && (!seen || self.signs_in(view)) {
            return;
        }
        let name = *name;
        // Known now: a page that ended forgets it.
        let at = view.whither();
        self.renewing.set(true);
        self.leaving.set(true);
        view.leave(clone!(@weak self as ground => move || ground.takes_its_place(name, at)));
    }

    /// Whether the view is about to sign in: its one-time code is good for one
    /// document, so another view waits for that, and is seen to again then. Not
    /// for ever, since the person may have said no.
    fn signs_in(self: &Rc<Self>, view: &View) -> bool {
        if view.whither().is_none_or(|to| to.path() != "/pair") {
            self.signs.set(None);
            return false;
        }
        let since = self.signs.get().unwrap_or_else(Instant::now);
        self.signs.set(Some(since));
        if since.elapsed() > SIGNS_WITHIN {
            return false;
        }
        if !self.looks_again.replace(true) {
            glib::timeout_add_local_once(
                LOOKS_AGAIN,
                clone!(@weak self as ground => move || {
                    ground.looks_again.set(false);
                    ground.settle();
                }),
            );
        }
        true
    }

    /// The view of that name, which was `at` that address, wrote down what it
    /// holds.
    fn takes_its_place(self: &Rc<Self>, name: Name, at: Option<Url>) {
        if !name.is(self.laid.borrow().as_ref().map(|laid| laid.name)) {
            // It ended meanwhile, and what is there now has its own way.
            return;
        }
        self.leaving.set(false);
        let waits = self.laid.borrow().as_ref().is_some_and(|laid| {
            let signs = |view: &View| laid.asked.borrow().is_none() && self.signs_in(view);
            self.at_home() || laid.view.as_ref().is_some_and(signs)
        });
        if waits {
            // It is back where it was made, or signs in.
            self.renewing.set(false);
            self.settle();
            return;
        }
        let inside = self.inside.get();
        let next = {
            let into = self.place_of(inside);
            let laid = self.laid.borrow();
            laid.as_ref().and_then(|laid| {
                let before = laid.view.as_ref()?;
                let asked = laid.asked.take().or_else(|| before.whither()).or(at);
                let to = asked.unwrap_or_else(|| before.origin().clone());
                let page = laid.page(before.origin());
                Some((View::new(&into, page, Some(before))?, to))
            })
        };
        let Some((view, to)) = next else {
            self.end();
            return;
        };
        self.born.set(inside);
        self.signs.set(None);
        self.attend(view.widget());
        let before = self
            .laid
            .borrow_mut()
            .as_mut()
            .and_then(|laid| laid.view.replace(view));
        // Outside the borrow: what goes with it may ask what is there.
        drop(before);
        if let Some(Laid {
            view: Some(view), ..
        }) = &*self.laid.borrow()
        {
            view.go(&to);
            // What the one before had still to ask or to say.
            view.looks();
        }
        self.settle();
    }

    /// The first `page` of a view, or the one that took the place of another,
    /// loaded, or did not and says so.
    fn is_there(self: &Rc<Self>, page: &WebView) {
        if self.view().as_ref() != Some(page) {
            return;
        }
        let first = self.loads.replace(false);
        let renewed = !self.leaving.get() && self.renewing.replace(false);
        if (first || renewed) && !self.inside.get() {
            // Its window came up before it did: what is typed or held since
            // then was not meant for it.
            self.keys.borrow_mut().page_comes(Instant::now());
        }
        if renewed {
            // It may stand elsewhere again by now.
            self.settle();
        }
    }

    /// Show the view's own window where it stood last: a window that was
    /// hidden is put anywhere else.
    fn shows(&self, window: &gtk::Window) {
        if window.is_visible() {
            return;
        }
        self.raising.set(Some(Instant::now()));
        self.keys.borrow_mut().brought_up(Instant::now());
        let laid = self.laid.borrow();
        let stood = laid
            .as_ref()
            .and_then(|laid| laid.told.get().or(laid.start.geometry));
        let place = stood.and_then(|stood| stood.place);
        if let Some((x, y)) = place.filter(|place| super::shows(*place, screens(window))) {
            window.move_(x, y);
        }
        window.show();
    }

    /// Bring the view's own window forward. It hears no key that was held
    /// before.
    fn presents(&self, window: &gtk::Window) {
        if !window.is_active() {
            self.raising.set(Some(Instant::now()));
            self.keys.borrow_mut().brought_up(Instant::now());
        }
        window.present();
    }

    fn window_of_its_own(self: &Rc<Self>) -> Own {
        let laid = self.laid.borrow();
        let start = laid.as_ref().map(|laid| &laid.start);
        let geometry = start.and_then(|start| start.geometry).map(super::within);
        let (width, height) = geometry.map_or(super::SIZE, |g| (g.width, g.height));
        let size = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title(super::TITLE);
        window.set_default_size(size(width), size(height));
        window.set_size_request(size(super::MIN_SIZE.0), size(super::MIN_SIZE.1));
        window.set_decorated(start.is_none_or(|start| start.decorated));
        let icon: &[u8] = super::ICON;
        if let Ok(icon) = gdk_pixbuf::Pixbuf::from_read(icon) {
            window.set_icon(Some(&icon));
        }
        if geometry.is_some_and(|g| g.maximized) {
            window.maximize();
        }
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.show();
        window.add(&holder);
        window.connect_key_press_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed,
                move |_, event| ground.pressed(event)),
        );
        window.connect_key_release_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed,
                move |_, event| ground.released(event, Side::View)),
        );
        window.connect_is_active_notify(clone!(@weak self as ground => move |window| {
            if window.is_active() && ground.came() {
                ground.keys.borrow_mut().brought_up(Instant::now());
            }
            ground.looked_at();
        }));
        window.connect_window_state_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, _| {
                ground.window_changed();
                Propagation::Proceed
            }),
        );
        // Closed, it gives the view back, unseen until keeper's page shows it.
        window.connect_delete_event(
            clone!(@weak self as ground => @default-return Propagation::Proceed, move |_, _| {
                ground.say_geometry();
                ground.shown.set(false);
                ground.stand(true);
                ground.say(&FromWindow::Hidden {});
                Propagation::Stop
            }),
        );
        let moving = Rc::new(Cell::new(false));
        window.connect_configure_event(
            clone!(@weak self as ground => @default-return false, move |_, _| {
                if !moving.replace(true) {
                    let moving = Rc::clone(&moving);
                    glib::timeout_add_local_once(super::SETTLED, clone!(@weak ground => move || {
                        moving.set(false);
                        ground.say_geometry();
                    }));
                }
                false
            }),
        );
        Own { window, holder }
    }

    /// Tell keeper how the view's own window stands, when it was told
    /// otherwise.
    fn say_geometry(&self) {
        let own = self.own.borrow();
        let Some(window) = own.as_ref().map(|own| &own.window) else {
            return;
        };
        if self.inside.get() || !window.is_visible() {
            return;
        }
        let laid = self.laid.borrow();
        let Some(laid) = &*laid else { return };
        let was = laid.told.get().or(laid.start.geometry);
        let now = super::geometry(super::stands(window), window.is_maximized(), was);
        if laid.told.replace(Some(now)) != Some(now) {
            laid.out.say(&FromWindow::Geometry(now));
        }
    }

    /// End the view: its page writes down what it holds, then it goes, and
    /// what served it is told.
    fn end(self: &Rc<Self>) {
        self.say_geometry();
        self.say(&FromWindow::Closed {});
        if self.has_focus() {
            self.main.grab_focus();
        }
        if let Some(view) = self.view() {
            view.hide();
        }
        self.holder.hide();
        self.overlay.queue_draw();
        if let Some(own) = &*self.own.borrow() {
            own.window.hide();
        }
        self.ready.set(false);
        self.wanted.set(false);
        self.renewing.set(false);
        self.loads.set(false);
        self.leaving.set(false);
        self.signs.set(None);
        self.inside.set(true);
        let Some(laid) = self.laid.take() else { return };
        let Some(view) = laid.view else {
            (laid.ended)(Serving::default());
            return;
        };
        let ended = laid.ended;
        view.stands(Stands::Hidden);
        let view = Rc::new(view);
        let page = Rc::clone(&view);
        page.leave(move || {
            let serving = view.serving();
            drop(view);
            ended(serving);
        });
    }
}

/// Have `view` paint where it is now.
fn nudge(view: &WebView) {
    view.set_margin_end(1);
    let view = view.downgrade();
    glib::timeout_add_local_once(NUDGED, move || {
        if let Some(view) = view.upgrade() {
            view.set_margin_end(0);
        }
    });
}

/// The screens there are, as (x, y, width, height).
fn screens(window: &gtk::Window) -> impl Iterator<Item = (i32, i32, i32, i32)> {
    let display = window.display();
    (0..display.n_monitors())
        .filter_map(move |n| display.monitor(n))
        .map(|screen| {
            let at = screen.geometry();
            (at.x(), at.y(), at.width(), at.height())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was still to be told to a view that ended (its last teller says
    /// "close") is not told to the next one, nor to none.
    #[test]
    fn a_late_word_is_not_the_next_views() {
        let (first, second) = (Name::next(), Name::next());
        assert!(first.is(Some(first)) && second.is(Some(second)));
        assert!(!first.is(Some(second)) && !first.is(None));
    }

    /// Hidden views are never allocated on screen even when ready and drawn.
    #[test]
    fn hidden_view_is_never_allocated_on_screen() {
        assert!(placed_on_screen(true, true, true));
        assert!(!placed_on_screen(false, true, true));
        assert!(!placed_on_screen(true, false, true));
        assert!(!placed_on_screen(true, true, false));
        assert!(!placed_on_screen(false, false, false));
    }

    /// Four keys are taken before the page, with the locks on or off, and no
    /// other: neither with another modifier, AltGr among them.
    #[test]
    fn four_keys_are_taken_and_no_other() {
        let (none, shift) = (ModifierType::empty(), ModifierType::SHIFT_MASK);
        let leave = |back, shrink| Some(Taken::Leave { back, shrink });
        for (pressed, state, act) in [
            (key::F6, none, leave(false, false)),
            (key::F6, shift, leave(true, false)),
            (key::F11, shift, leave(false, true)),
            (key::F11, none, Some(Taken::FullScreen)),
            (key::F6, ModifierType::CONTROL_MASK, None),
            (key::F6, ModifierType::MOD1_MASK, None),
            (key::F6, shift | ModifierType::CONTROL_MASK, None),
            (key::F11, ModifierType::SUPER_MASK, None),
            (key::F6, ModifierType::MOD5_MASK, None),
            (key::Escape, none, None),
            (key::k, ModifierType::CONTROL_MASK, None),
            (key::F5, none, None),
            (key::Tab, none, None),
        ] {
            let locks = ModifierType::LOCK_MASK | ModifierType::MOD2_MASK;
            assert_eq!(taken(pressed, state), act, "{pressed:?} {state:?}");
            assert_eq!(taken(pressed, state | locks), act, "{pressed:?} {state:?}");
        }
    }
}
