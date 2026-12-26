//! The companion window's process, from keeper's side (CO/AD-8): started,
//! told and heard over its standard input and output, and ended.
//!
//! It is keeper's own program ([`crate::companion_process`]). Its arguments
//! say where its web data is and how the window stood, never an address, and
//! no variable of keeper's reaches its environment. It leads a process group,
//! and is said to be over only once nothing of that group is left, what the
//! browser engine started included.
//!
//! Nothing here grows with what either side says: what it is told waits in a
//! short queue, and what it says is handed over line by line. A line outside
//! the closed list, or longer than either side writes, ends it.
//!
//! On Linux the window may be a view in keeper's own process instead
//! ([`Process::lay`]): told, heard and ended the same way, and over only once
//! the browser engine's processes that served it are gone.

use std::path::Path;
use std::process::Stdio;
#[cfg(target_os = "linux")]
use std::sync::PoisonError;
use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{kill_process_group, test_kill_process_group, Pid, Signal};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};

use crate::companion_process::messages::{self, FromWindow, ToWindow};
use crate::companion_process::Start;
#[cfg(target_os = "linux")]
use crate::companion_process::{engine, inside, Out};

/// What of keeper's environment the window is not given.
const KEEPERS: &str = "KEEPER_";

/// How much the window may be told that it has not read: one that reads
/// nothing for so long is as good as over.
const TELL_MOST: usize = 32;

/// How long keeper waits: for the window to be there, for it to end when
/// asked to, and for what is left of it once it was killed; and how it knows
/// that nothing is ([`gone`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Waits {
    pub(crate) ready: Duration,
    pub(crate) close: Duration,
    pub(crate) kill: Duration,
    pub(crate) gone: fn(Pid) -> bool,
}

/// Whether nothing of `group` is left: only the system's word that there is
/// no such group is that.
pub(crate) fn gone(group: Pid) -> bool {
    test_kill_process_group(group) == Err(Errno::SRCH)
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            // A web view's first start on a busy machine.
            ready: Duration::from_secs(20),
            close: Duration::from_secs(4),
            kill: Duration::from_secs(4),
            gone,
        }
    }
}

/// How long the browser engine's processes have to write down what they hold
/// once the window ended by itself.
const LINGER: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);

/// How long a laid view's own page may outlive the process that kept its web
/// data. One that does is a page of keeper's own, which opened meanwhile.
#[cfg(target_os = "linux")]
const PAGE_ENDS: Duration = Duration::from_secs(2);

/// What is killed when it does not end by itself.
enum End {
    Group(Pid),
    /// The engine's processes that keep a laid view's web data, once it is
    /// known which.
    #[cfg(target_os = "linux")]
    Laid(watch::Receiver<Vec<i32>>),
}

impl End {
    fn kill(&self) {
        match self {
            Self::Group(group) => {
                let _ = kill_process_group(*group, Signal::KILL);
            }
            #[cfg(target_os = "linux")]
            Self::Laid(serving) => {
                for id in serving.borrow().iter().filter(|id| engine::runs(&[**id])) {
                    if let Some(id) = Pid::from_raw(*id) {
                        let _ = rustix::process::kill_process(id, Signal::KILL);
                    }
                }
            }
        }
    }
}

/// The running process, or the view laid in keeper's own.
pub(crate) struct Process {
    to: mpsc::Sender<ToWindow>,
    over: watch::Receiver<bool>,
    end: End,
    waits: Waits,
    /// It was told to end: it is nobody's window any more, even while it is
    /// not known to be over.
    ending: bool,
}

impl Process {
    /// Start `program` as `start` says, telling it `first`. `heard` is given
    /// each thing it says, in order, and must not wait.
    pub(crate) fn start(
        program: &Path,
        start: &Start,
        first: impl IntoIterator<Item = ToWindow>,
        waits: Waits,
        heard: impl FnMut(FromWindow) + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut command = Command::new(program);
        command
            .args(start.arguments())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The browser engine writes there, addresses among it.
            .stderr(Stdio::null())
            .process_group(0);
        // What the page saves lands in the person's downloads, or, where they
        // named none, here.
        if let Some(home) = dirs::home_dir().filter(|home| home.is_dir()) {
            command.current_dir(home);
        }
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with(KEEPERS) {
                command.env_remove(name);
            }
        }
        let mut child = command.spawn()?;
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let (Some(input), Some(output), Some(group)) =
            (child.stdin.take(), child.stdout.take(), group)
        else {
            return Err(std::io::Error::other("the window's process has no ends"));
        };
        let (to, told) = mpsc::channel(TELL_MOST);
        let (ends, over) = watch::channel(false);
        for message in first {
            let _ = to.try_send(message);
        }
        tokio::spawn(tell(input, told));
        tokio::spawn(hear(output, group, heard));
        tokio::spawn(wait(child, group, waits.gone, ends));
        Ok(Self {
            to,
            over,
            end: End::Group(group),
            waits,
            ending: false,
        })
    }

    /// Lay a view as `start` says in keeper's own process, telling it `first`.
    /// `heard` is given each thing it says, in order, on the GTK thread, and
    /// must not wait.
    #[cfg(target_os = "linux")]
    pub(crate) fn lay(
        start: Start,
        first: impl IntoIterator<Item = ToWindow>,
        waits: Waits,
        heard: impl FnMut(FromWindow) + Send + 'static,
    ) -> Self {
        let (to, mut told) = mpsc::channel(TELL_MOST);
        let (ends, over) = watch::channel(false);
        let (known, serving) = watch::channel(Vec::new());
        for message in first {
            let _ = to.try_send(message);
        }
        let heard = std::sync::Mutex::new(heard);
        let out = Out::with(move |message| {
            let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
            heard(message.clone());
        });
        let (gone, left) = tokio::sync::oneshot::channel();
        inside::lay(start, out, move |serving| {
            let _ = gone.send(serving);
        });
        tokio::spawn(async move {
            while let Some(message) = told.recv().await {
                inside::tell(message);
            }
            // Nobody is left to tell it anything.
            inside::tell(ToWindow::Close {});
        });
        tokio::spawn(async move {
            // It is gone from the window; one that was never there served nobody.
            let serving = left.await.unwrap_or_default();
            known.send_replace(serving.network.clone());
            while engine::runs(&serving.network) {
                tokio::time::sleep(POLL).await;
            }
            let until = tokio::time::Instant::now() + PAGE_ENDS;
            while engine::runs(&serving.web) && tokio::time::Instant::now() < until {
                tokio::time::sleep(POLL).await;
            }
            tracing::debug!("companion: the view inside keeper's window is over");
            ends.send_replace(true);
        });
        Self {
            to,
            over,
            end: End::Laid(serving),
            waits,
            ending: false,
        }
    }

    /// Tell it `message`; `false` when it is over or was told to end, or reads
    /// nothing.
    pub(crate) fn tell(&self, message: ToWindow) -> bool {
        !self.ending && self.runs() && self.to.try_send(message).is_ok()
    }

    /// Something to tell it with from elsewhere.
    pub(crate) fn teller(&self) -> mpsc::Sender<ToWindow> {
        self.to.clone()
    }

    pub(crate) fn runs(&self) -> bool {
        !*self.over.borrow()
    }

    /// Becomes true when it is over: the process and all it started, and not
    /// before that is known.
    pub(crate) fn over(&self) -> watch::Receiver<bool> {
        self.over.clone()
    }

    /// End it, killing it when it does not end by itself: whether it is over.
    pub(crate) async fn stop(&mut self) -> bool {
        self.ending = true;
        let _ = self.to.try_send(ToWindow::Close {});
        if self.ended(self.waits.close).await {
            return true;
        }
        tracing::warn!("companion: the window did not end when asked to; ending it");
        self.end.kill();
        self.ended(self.waits.kill).await
    }

    async fn ended(&mut self, within: Duration) -> bool {
        let over = self.over.wait_for(|over| *over);
        // An error is a waiter that is gone, after it said so.
        tokio::time::timeout(within, over).await.is_ok()
    }
}

/// Write what the window is told, until nobody tells it anything or it does
/// not read: its input ends then, and so does it.
async fn tell(mut input: ChildStdin, mut told: mpsc::Receiver<ToWindow>) {
    while let Some(message) = told.recv().await {
        let Ok(line) = messages::line(&message) else {
            continue;
        };
        if input.write_all(&line).await.is_err() || input.flush().await.is_err() {
            return;
        }
    }
}

/// Read what the window says, until its output ends. A line outside the
/// closed list, or longer than either side writes, ends the window: what
/// follows it cannot be trusted.
async fn hear(output: ChildStdout, group: Pid, mut heard: impl FnMut(FromWindow)) {
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut bounded = (&mut output).take(messages::LINE_MAX as u64 + 1);
        match bounded.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => match messages::read(&line) {
                Ok(message) => heard(message),
                Err(_) => {
                    tracing::warn!(
                        bytes = line.len(),
                        "companion: the window said what keeper does not read; ending it"
                    );
                    let _ = kill_process_group(group, Signal::KILL);
                    return;
                }
            },
        }
    }
}

/// Say when the process and everything it started are over, once `gone` says
/// so and never before. What outlives it by [`LINGER`] is killed, again and
/// again until it is.
async fn wait(mut child: Child, group: Pid, gone: fn(Pid) -> bool, ends: watch::Sender<bool>) {
    match child.wait().await {
        Ok(status) => tracing::debug!(%status, "companion: the window's process ended"),
        Err(error) => tracing::warn!(%error, "companion: the window's process was lost"),
    }
    let mut told = false;
    while !left(group, gone, LINGER).await {
        if !std::mem::replace(&mut told, true) {
            tracing::warn!("companion: something of the window outlived it; ending it");
        }
        let _ = kill_process_group(group, Signal::KILL);
    }
    ends.send_replace(true);
}

/// Whether nothing of `group` is left within `within`.
async fn left(group: Pid, gone: fn(Pid) -> bool, within: Duration) -> bool {
    let until = tokio::time::Instant::now() + within;
    while !gone(group) {
        if tokio::time::Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(POLL).await;
    }
    true
}
