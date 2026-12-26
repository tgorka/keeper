//! The companion window's own process (CO/AD-8): keeper's program started
//! with [`ARGUMENT`] first, which opens one window on the companion server's
//! web client and nothing else of keeper's.
//!
//! [`run_if_asked`] is the first statement of `main`: before keeper's data
//! directory, stores, log, locks, single-instance hand-over or Tauri exist.
//! The window is `tao`'s and the web view WebKit's own. A page here has no way
//! out of its own web context: nobody listens to its messages and no scheme of
//! keeper's is known there, so it can reach no command, channel or store of
//! keeper's. In a process of its own there is none to reach; the same page
//! inside keeper's window ([`inside`]) has that wall alone, and the process
//! around it holds all of keeper.
//!
//! keeper's window process starts it ([`crate::companion_window`]) and speaks
//! to it over its standard input and output in the closed list of
//! [`messages`]; it ends when its input does. Nothing here logs: the addresses it
//! holds may name a conversation or carry a one-time code.
//!
//! - [`guard`] keeps the page on its origin; [`clicks`] says what becomes of
//!   a web address elsewhere; [`theme`] dresses the page in keeper's colours.
//! - [`saves`] is where a file the page saves arrives before the person says
//!   where it goes.
//! - [`view`] is the page itself, on each platform's WebKit.
//!
//! - [`inside`] is the same page on Linux without a process of its own: a view
//!   over keeper's page, or a window beside it (AA/AD-2). It is told and says
//!   the same.
//!
//! This module names nothing of keeper's but its own files, and no way of
//! WebKit's for a page to call the program. [`inside`] alone holds keeper's own
//! page, for the focus, the keys and its scale, and asks it nothing else
//! (`the_window_process_holds_nothing_of_keepers`).

#[cfg(target_os = "linux")]
mod allowed;
mod clicks;
#[cfg(target_os = "linux")]
mod drops;
#[cfg(target_os = "linux")]
pub(crate) mod engine;
mod guard;
#[cfg(target_os = "linux")]
#[path = "inside_linux.rs"]
pub mod inside;
#[cfg(target_os = "linux")]
mod keys;
pub(crate) mod messages;
#[cfg(target_os = "linux")]
mod paste;
#[cfg(target_os = "linux")]
pub(crate) mod placement;
mod saves;
mod theme;
#[cfg(target_os = "linux")]
#[path = "view_linux.rs"]
mod view;
#[cfg(target_os = "macos")]
#[path = "view_macos.rs"]
mod view;

use std::fs::File;
use std::io::{BufReader, Write as _};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Theme, Window, WindowBuilder};
use url::Url;

use messages::{FromWindow, Geometry, Look, ToWindow};

/// What makes keeper's program this process: its first argument.
pub(crate) const ARGUMENT: &str = "--companion-window";

/// The window's title: keeper's word for it, never the server's name or mark.
pub(crate) const TITLE: &str = "Companion";

/// The window's id on a Linux desktop: Wayland's `app_id` and X11's class,
/// which `deploy/linux/dev.tgorka.keeper.companion.desktop` gives keeper's
/// icon.
#[cfg(target_os = "linux")]
pub(crate) const APP_ID: &str = "dev.tgorka.keeper.companion";

/// keeper's icon.
#[cfg(target_os = "linux")]
const ICON: &[u8] = include_bytes!("../../../keeper/icons/128x128.png");

/// A new window's size, and the least it may be resized to. With its list of threads
/// folded T3 Code docks a conversation's details from 1012 pixels on, and gives the
/// chat its whole width beside them from 1140.
const SIZE: (u32, u32) = (1200, 800);
const MIN_SIZE: (u32, u32) = (640, 480);
/// The most a remembered size may say.
const MAX_SIZE: (u32, u32) = (16_384, 16_384);

/// How long the window stands still before its size and place are told.
const SETTLED: Duration = Duration::from_millis(400);

/// How the process ends: asked to or closed; started wrongly; no window.
const ENDED: i32 = 0;
const MISUSED: i32 = 2;
const NO_WINDOW: i32 = 3;

/// The identifier a web data directory's name stands for, sixteen bytes in
/// hexadecimal: WebKit on macOS takes one and no directory.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn data_store(web_data: &std::path::Path) -> Option<[u8; 16]> {
    let name = web_data.file_name()?.to_str()?;
    let plain = name.len() == 32 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let id = plain.then(|| u128::from_str_radix(name, 16).ok())??;
    Some(id.to_be_bytes())
}

/// What the process is started with. No address: it comes over the input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Start {
    /// The window's web data: a directory that exists.
    pub(crate) web_data: PathBuf,
    /// Its size and place as it was last, if ever.
    pub(crate) geometry: Option<Geometry>,
    /// Whether it draws a title bar.
    pub(crate) decorated: bool,
}

impl Start {
    /// The arguments [`Start::read`] reads.
    pub(crate) fn arguments(&self) -> Vec<std::ffi::OsString> {
        let mut all: Vec<std::ffi::OsString> = vec![
            ARGUMENT.into(),
            "--web-data".into(),
            self.web_data.clone().into(),
        ];
        if let Some(geometry) = self.geometry {
            // Plain numbers always serialize.
            if let Ok(text) = serde_json::to_string(&geometry) {
                all.extend(["--geometry".into(), text.into()]);
            }
        }
        if !self.decorated {
            all.push("--no-title-bar".into());
        }
        all
    }

    /// From the arguments after [`ARGUMENT`]; `None` for any other.
    pub(crate) fn read(arguments: impl Iterator<Item = std::ffi::OsString>) -> Option<Self> {
        let mut arguments = arguments;
        let (mut web_data, mut geometry, mut decorated) = (None, None, true);
        while let Some(argument) = arguments.next() {
            match argument.to_str()? {
                "--web-data" => web_data = Some(PathBuf::from(arguments.next()?)),
                "--geometry" => {
                    let text = arguments.next()?;
                    geometry = Some(serde_json::from_str(text.to_str()?).ok()?);
                }
                "--no-title-bar" => decorated = false,
                _ => return None,
            }
        }
        Some(Self {
            web_data: web_data.filter(|dir| dir.is_absolute())?,
            geometry,
            decorated,
        })
    }
}

/// When this process was started as the companion window: run it until it
/// ends, and answer its exit code. `None` for every other start of keeper.
///
/// Must be the first statement of `main`.
#[must_use]
pub fn run_if_asked() -> Option<i32> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next()? != ARGUMENT {
        return None;
    }
    // Before a word of keeper's is read: it may hold a one-time code.
    if keep_to_itself().is_err() {
        return Some(MISUSED);
    }
    let Some(start) = Start::read(arguments) else {
        return Some(MISUSED);
    };
    let Ok((input, output)) = channel() else {
        return Some(MISUSED);
    };
    Some(run(start, input, Out::new(output)))
}

/// Leave no core dump, here or in the browser engine's processes, which
/// inherit the limit; and on Linux let no other program of the person's look
/// into this process, as keeper's own window does.
fn keep_to_itself() -> rustix::io::Result<()> {
    use rustix::process::{setrlimit, Resource, Rlimit};
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    setrlimit(Resource::Core, none)?;
    #[cfg(target_os = "linux")]
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)?;
    Ok(())
}

/// The two ends keeper gave this process, moved off its standard streams:
/// the browser engine's processes inherit those, and neither a one-time code
/// nor a word to keeper is theirs. Both streams are `/dev/null` from here.
fn channel() -> std::io::Result<(File, File)> {
    use rustix::io::fcntl_dupfd_cloexec;
    use rustix::stdio::{dup2_stdin, dup2_stdout, stdin, stdout};
    let input = fcntl_dupfd_cloexec(stdin(), 3)?;
    let output = fcntl_dupfd_cloexec(stdout(), 3)?;
    let null = File::options().read(true).write(true).open("/dev/null")?;
    dup2_stdin(&null)?;
    dup2_stdout(&null)?;
    Ok((input.into(), output.into()))
}

/// Says things to keeper, from any thread.
#[derive(Clone)]
pub(crate) struct Out(Arc<dyn Fn(&FromWindow) + Send + Sync>);

impl Out {
    /// To the process that reads `to`; what is longer than keeper reads is not
    /// said. When keeper no longer listens, this process's input is at its end
    /// too, and that ends it.
    fn new(to: File) -> Self {
        let to = Mutex::new(to);
        Self::with(move |message| {
            if let Ok(line) = messages::line(message) {
                let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = to.write_all(&line);
            }
        })
    }

    /// To `heard`, which must not wait.
    pub(crate) fn with(heard: impl Fn(&FromWindow) + Send + Sync + 'static) -> Self {
        Self(Arc::new(heard))
    }

    fn say(&self, message: &FromWindow) {
        (self.0)(message);
    }
}

/// What reaches the event loop from outside it.
enum Told {
    Keeper(ToWindow),
    /// keeper went away.
    Alone,
    /// The window stood still for [`SETTLED`].
    Settled,
    /// The page closed itself.
    #[cfg(target_os = "linux")]
    Shut,
    /// The page wrote down what it held, to end now.
    #[cfg(target_os = "linux")]
    Left,
    /// Look where the page stands, and at what was asked of it (macOS, whose
    /// WebKit tells neither through `wry`).
    #[cfg(target_os = "macos")]
    Look,
}

/// Wakes the event loop, from any thread.
#[derive(Clone)]
struct Wake(EventLoopProxy<Told>);

impl Wake {
    fn tell(&self, told: Told) {
        // The loop has ended: so has the process.
        let _ = self.0.send_event(told);
    }
}

fn run(start: Start, input: File, out: Out) -> i32 {
    if !desktop() {
        return NO_WINDOW;
    }
    // Without an application id: with one, GTK would hand a second start
    // over to the first through the session bus.
    let mut events = EventLoopBuilder::<Told>::with_user_event().build();
    let wake = Wake(events.create_proxy());
    let reader = wake.clone();
    std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        while let Ok(Some(message)) = messages::next::<ToWindow>(&mut input) {
            reader.tell(Told::Keeper(message));
        }
        reader.tell(Told::Alone);
    });
    let mut app = App {
        start,
        out,
        wake,
        look: Look::System,
        open: None,
        told: None,
        moving: false,
    };
    use tao::platform::run_return::EventLoopExtRunReturn as _;
    let mut failed = false;
    events.run_return(|event, target, flow| {
        if !matches!(flow, ControlFlow::ExitWithCode(_)) {
            *flow = ControlFlow::Wait;
        }
        match app.on(event, target) {
            Go::On => {}
            Go::End => *flow = ControlFlow::Exit,
            Go::Failed => {
                failed = true;
                *flow = ControlFlow::Exit;
            }
        }
    });
    if failed {
        NO_WINDOW
    } else {
        ENDED
    }
}

/// Name this process on the desktop; `false` where there is none to show a
/// window on.
#[cfg(target_os = "linux")]
fn desktop() -> bool {
    use gtk::{gdk, gdk_pixbuf, glib};
    glib::set_prgname(Some(APP_ID));
    glib::set_application_name(TITLE);
    if gtk::init().is_err() {
        return false;
    }
    // GTK has made one of the name by now, its first letter a capital.
    gdk::set_program_class(APP_ID);
    if let Ok(icon) = gdk_pixbuf::Pixbuf::from_read(ICON) {
        gtk::Window::set_default_icon(&icon);
    }
    true
}

/// The menu bar: WebKit takes ⌘C, ⌘V and the like from an Edit menu alone.
#[cfg(target_os = "macos")]
fn desktop() -> bool {
    use muda::{Menu, PredefinedMenuItem as Item, Submenu};
    let menu = Menu::new();
    let submenu = |title: &str, items: &[&dyn muda::IsMenuItem]| {
        Submenu::with_items(title, true, items).and_then(|submenu| menu.append(&submenu))
    };
    let made = submenu(
        TITLE,
        &[
            &Item::hide(None),
            &Item::hide_others(None),
            &Item::show_all(None),
            &Item::separator(),
            &Item::quit(None),
        ],
    )
    .and_then(|()| {
        submenu(
            "Edit",
            &[
                &Item::undo(None),
                &Item::redo(None),
                &Item::separator(),
                &Item::cut(None),
                &Item::copy(None),
                &Item::paste(None),
                &Item::select_all(None),
            ],
        )
    })
    .and_then(|()| {
        submenu(
            "Window",
            &[&Item::minimize(None), &Item::close_window(None)],
        )
    });
    if made.is_ok() {
        menu.init_for_nsapp();
        // The menu bar shows it for as long as this process runs.
        std::mem::forget(menu);
    }
    true
}

/// Whether the process goes on.
enum Go {
    On,
    End,
    /// The window could not be made.
    Failed,
}

struct Open {
    // The page is dropped before the window it is in.
    view: view::View,
    window: Rc<Window>,
    visible: bool,
}

struct App {
    start: Start,
    out: Out,
    wake: Wake,
    look: Look,
    open: Option<Open>,
    /// The size and place keeper was told last.
    told: Option<Geometry>,
    /// A [`Told::Settled`] is on its way.
    moving: bool,
}

impl App {
    fn on(&mut self, event: Event<'_, Told>, target: &EventLoopWindowTarget<Told>) -> Go {
        match event {
            Event::UserEvent(Told::Keeper(message)) => return self.hear(message, target),
            Event::UserEvent(Told::Alone) => return Go::End,
            Event::UserEvent(Told::Settled) => {
                self.moving = false;
                self.say_geometry();
            }
            Event::WindowEvent {
                event: WindowEvent::Destroyed,
                ..
            } => return Go::End,
            Event::WindowEvent {
                event: WindowEvent::Focused(on),
                ..
            } => self.out.say(&FromWindow::Focus { on }),
            #[cfg(target_os = "linux")]
            Event::UserEvent(Told::Shut) => self.hide(),
            #[cfg(target_os = "linux")]
            Event::UserEvent(Told::Left) => return self.closed(),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => self.hide(),
            #[cfg(target_os = "macos")]
            Event::UserEvent(Told::Look) => {
                if let Some(open) = &self.open {
                    open.view.look();
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Moved(_) | WindowEvent::Resized(_),
                ..
            } if !self.moving && self.open.as_ref().is_some_and(|open| open.visible) => {
                self.moving = true;
                let wake = self.wake.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(SETTLED);
                    wake.tell(Told::Settled);
                });
            }
            _ => {}
        }
        Go::On
    }

    fn hide(&mut self) {
        self.say_geometry();
        if let Some(open) = &mut self.open {
            open.visible = false;
            open.window.set_visible(false);
            #[cfg(target_os = "macos")]
            open.view.set_visible(false);
            #[cfg(target_os = "linux")]
            open.view.stands(view::Stands::Hidden);
        }
        self.out.say(&FromWindow::Focus { on: false });
        self.out.say(&FromWindow::Hidden {});
    }

    fn show_window(open: &mut Open) {
        open.visible = true;
        #[cfg(target_os = "macos")]
        open.view.set_visible(true);
        open.window.set_minimized(false);
        open.window.set_visible(true);
        #[cfg(target_os = "linux")]
        open.view.stands(view::Stands::Window);
    }

    fn closed(&mut self) -> Go {
        self.say_geometry();
        self.out.say(&FromWindow::Closed {});
        Go::End
    }

    fn hear(&mut self, message: ToWindow, target: &EventLoopWindowTarget<Told>) -> Go {
        match message {
            ToWindow::Go { url } => {
                let Some(url) = Url::parse(&url).ok().filter(guard::is_web) else {
                    return if self.open.is_some() {
                        Go::On
                    } else {
                        Go::Failed
                    };
                };
                if self.open.is_none() {
                    let Some(open) = self.build(&url, target) else {
                        return Go::Failed;
                    };
                    self.open = Some(open);
                    self.out.say(&FromWindow::Ready {});
                }
                if let Some(open) = &mut self.open {
                    Self::show_window(open);
                    open.view.go(&url);
                }
            }
            ToWindow::Raise {} => {
                if let Some(open) = &mut self.open {
                    Self::show_window(open);
                    open.window.set_focus();
                    self.out.say(&FromWindow::Raised {});
                }
            }
            ToWindow::Theme { look } => {
                let was = std::mem::replace(&mut self.look, look);
                if let Some(Open { window, .. }) = &self.open {
                    follow(window, look, was);
                }
            }
            // It has no other place to stand.
            ToWindow::Stand { .. } => {}
            #[cfg(target_os = "linux")]
            ToWindow::Close {} if self.open.is_some() => {
                if let Some(open) = &self.open {
                    let wake = self.wake.clone();
                    open.view.leave(move || wake.tell(Told::Left));
                }
            }
            ToWindow::Close {} => return self.closed(),
        }
        Go::On
    }

    fn build(&self, at: &Url, target: &EventLoopWindowTarget<Told>) -> Option<Open> {
        let geometry = self.start.geometry.map(within);
        let (width, height) = geometry.map_or(SIZE, |g| (g.width, g.height));
        let mut window = WindowBuilder::new()
            .with_title(TITLE)
            .with_inner_size(LogicalSize::new(width, height))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1))
            .with_maximized(geometry.is_some_and(|g| g.maximized))
            .with_decorations(self.start.decorated);
        let screens = || {
            target.available_monitors().map(|screen| {
                let scale = screen.scale_factor();
                let at = screen.position().to_logical::<i32>(scale);
                let size = screen.size().to_logical::<i32>(scale);
                (at.x, at.y, size.width, size.height)
            })
        };
        if let Some((x, y)) = geometry
            .and_then(|g| g.place)
            .filter(|place| shows(*place, screens()))
        {
            window = window.with_position(LogicalPosition::new(x, y));
        }
        let window = Rc::new(window.build(target).ok()?);
        if self.look != Look::System {
            follow(&window, self.look, Look::System);
        }
        let page = view::Page {
            origin: at.clone(),
            script: theme::init_script(&at.origin().ascii_serialization()),
            web_data: self.start.web_data.clone(),
            out: self.out.clone(),
            #[cfg(target_os = "linux")]
            shut: {
                let wake = self.wake.clone();
                Rc::new(move || wake.tell(Told::Shut))
            },
            #[cfg(target_os = "macos")]
            wake: self.wake.clone(),
        };
        #[cfg(target_os = "linux")]
        let view = {
            use gtk::prelude::WidgetExt as _;
            use tao::platform::unix::WindowExtUnix as _;
            let view = view::View::new(window.default_vbox()?, page, None)?;
            view.widget().grab_focus();
            view
        };
        #[cfg(target_os = "macos")]
        let view = view::View::new(&window, page)?;
        Some(Open {
            view,
            window,
            visible: true,
        })
    }

    /// Tell keeper the window's size and place, when they are not what it was
    /// told. A maximized window keeps the size it goes back to.
    fn say_geometry(&mut self) {
        let Some(Open {
            window,
            visible: true,
            ..
        }) = &self.open
        else {
            return;
        };
        let was = self.told.or(self.start.geometry);
        #[cfg(target_os = "linux")]
        let at = {
            use gtk::prelude::Cast as _;
            use tao::platform::unix::WindowExtUnix as _;
            stands(window.gtk_window().upcast_ref())
        };
        #[cfg(target_os = "macos")]
        let at = stands(window);
        let now = geometry(at, window.is_maximized(), was);
        if Some(now) != self.told {
            self.told = Some(now);
            self.out.say(&FromWindow::Geometry(now));
        }
    }
}

/// How a window stands that is so large and there. A maximized one keeps the
/// size it goes back to.
fn geometry(
    (width, height, place): (u32, u32, Option<(i32, i32)>),
    maximized: bool,
    was: Option<Geometry>,
) -> Geometry {
    match was {
        Some(was) if maximized => Geometry {
            maximized: true,
            ..was
        },
        _ => Geometry {
            width,
            height,
            place,
            maximized,
        },
    }
}

/// `geometry` with a size a window can have.
fn within(geometry: Geometry) -> Geometry {
    Geometry {
        width: geometry.width.clamp(MIN_SIZE.0, MAX_SIZE.0),
        height: geometry.height.clamp(MIN_SIZE.1, MAX_SIZE.1),
        ..geometry
    }
}

/// Whether a window whose corner is at `place` shows on one of `screens`
/// (x, y, width, height): enough of it to take hold of.
fn shows((x, y): (i32, i32), screens: impl Iterator<Item = (i32, i32, i32, i32)>) -> bool {
    const HOLD: i32 = 64;
    screens.into_iter().any(|(left, top, width, height)| {
        x >= left - HOLD && x <= left + width - HOLD && y >= top - HOLD && y <= top + height - HOLD
    })
}

/// The window's size and place, as asked for when it is built again.
#[cfg(target_os = "linux")]
fn stands(window: &gtk::Window) -> (u32, u32, Option<(i32, i32)>) {
    use gtk::gdk::prelude::DisplayExtManual as _;
    use gtk::prelude::{GtkWindowExt as _, WidgetExt as _};
    // What GTK takes back: `tao`'s own sizes count the title bar GTK draws.
    let (width, height) = window.size();
    let place = (!window.display().backend().is_wayland()).then(|| window.position());
    (
        u32::try_from(width).unwrap_or(SIZE.0),
        u32::try_from(height).unwrap_or(SIZE.1),
        place,
    )
}

#[cfg(target_os = "macos")]
fn stands(window: &Window) -> (u32, u32, Option<(i32, i32)>) {
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical::<u32>(scale);
    let place = window.outer_position().ok().map(|at| {
        let at = at.to_logical::<i32>(scale);
        (at.x, at.y)
    });
    (size.width, size.height, place)
}

/// Show the window, and so the page, in `look`.
fn follow(window: &Window, look: Look, was: Look) {
    match look {
        Look::Light => window.set_theme(Some(Theme::Light)),
        Look::Dark => window.set_theme(Some(Theme::Dark)),
        // The desktop's look is followed until one is set.
        Look::System if was == Look::System => {}
        Look::System => {
            window.set_theme(None);
            // On Linux "none" is light and not the desktop's: ask it.
            #[cfg(target_os = "linux")]
            window.set_theme(Some(window.theme()));
        }
    }
}

/// Addresses the person said no to, or was not asked about: a page that asks
/// again and again is not asked for again at once.
#[derive(Default)]
struct Refused {
    hosts: Vec<(String, Instant)>,
    /// The clicks the person was asked something for.
    asked: clicks::Spent,
}

impl Refused {
    const FOR: Duration = Duration::from_secs(60);
    /// Stands for every host: no address has an empty one.
    const EVERY: &str = "";

    /// Whether the person is not to be asked about `host` now. A click that
    /// already brought a question never brings another (even after Yes); a
    /// host they said no to waits; and after any no, no other host is asked
    /// until a fresh click arrives.
    fn waits(&mut self, host: &str, click: Option<&str>, now: Instant) -> bool {
        if click.is_some_and(|click| self.asked.holds(click)) {
            return true;
        }
        let anew = click.is_some();
        self.holds(host, now) || (!anew && self.holds(Self::EVERY, now))
    }

    /// The person is asked now, after `click`: that one brings no other
    /// question past a no.
    fn asks(&mut self, click: Option<&str>, now: Instant) {
        if let Some(click) = click {
            self.asked.add(click.to_owned(), now);
        }
    }

    /// The person said no to `host`: no other is asked about either, until they
    /// click something in the page again.
    fn said_no(&mut self, host: String, now: Instant) {
        self.add(host, now);
        self.add(Self::EVERY.to_owned(), now);
    }

    fn add(&mut self, host: String, now: Instant) {
        self.hosts.push((host, now));
    }

    fn holds(&mut self, host: &str, now: Instant) -> bool {
        self.hosts
            .retain(|(_, at)| now.duration_since(*at) < Self::FOR);
        self.hosts.iter().any(|(refused, _)| refused == host)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
