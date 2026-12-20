//! keeper's background service as a per-user LaunchAgent (KD/AD-12, story
//! E03 S2; E03-REQ-10, E03-REQ-11, E03-REQ-12): the one agent template
//! (`deploy/macos/dev.tgorka.keeperd.plist`, [`PLIST`], which the bundle also
//! carries at `Contents/Library/LaunchAgents/`) rendered for the `keeperd`
//! beside the running `keeper`, written to
//! `~/Library/LaunchAgents/dev.tgorka.keeperd.plist`, and the person's switch
//! over `launchctl` in their `gui/<uid>` domain.
//!
//! A plain agent, not `SMAppService` (owner, 2026-12-20: no Apple Developer
//! Program membership): an `SMAppService` registration of an ad-hoc bundle
//! pins that build's signature, so every local rebuild would silently stop
//! the login start (`OS_REASON_CODESIGNING`, measured on hesperia). A plist
//! naming a path needs no FFI and launchd loads it at every login.
//!
//! The render ([`render`]) replaces four strings of the template and nothing
//! else: the label, the `keeperd` path, the log path (stdout and stderr) and
//! the bundle id in `AssociatedBundleIdentifiers`.
//!
//! - **On** ([`switch_on`]): write the agent whole or not at all (never
//!   through a symbolic link, never over a linked plist), then
//!   `launchctl bootstrap gui/<uid> <plist>`. `RunAtLoad` starts `keeperd` at
//!   once; while keeper's own window embeds the core it holds `keeper.lock`,
//!   so `keeperd` exits 3 and stays down (`KeepAlive` = `Crashed` only) until
//!   the next login or the launcher's `kickstart`. An agent the person has
//!   not allowed in the background (System Settings › General › Login Items)
//!   is written and not bootstrapped: launchd would refuse it.
//! - **Off** ([`switch_off`]): the plist is removed first, then `launchctl
//!   bootout gui/<uid>/<label>` (keeperd gets SIGTERM) and a wait until
//!   launchd lets the job go. In that order because a window attached to
//!   keeperd is its child: it exits as the pair closes, and launchd kills the
//!   job's process group, so a switch made from that window may not outlive
//!   the bootout.
//! - **State** ([`status`]): the plist on disk, `launchctl print
//!   gui/<uid>/<label>` and `launchctl print-disabled gui/<uid>`.
//!
//! Every `launchctl` call goes through [`Launchctl`], so the unit tests
//! record the calls; the real one runs only on a Mac, in its Aqua session,
//! under a scratch label (`KEEPER_TEST_LAUNCHD=1`).

use std::io;
use std::path::{Path, PathBuf};

use crate::user_file::{self, UserFileError};
pub use crate::user_file::{beside, Output, KEEPERD};

/// The agent, as the bundle carries it.
pub const PLIST: &str = include_str!("../../../../deploy/macos/dev.tgorka.keeperd.plist");

/// The agent's label: its job name in `gui/<uid>` and its file's stem.
pub const LABEL: &str = "dev.tgorka.keeperd";

/// keeper's bundle id, the agent's `AssociatedBundleIdentifiers` (the app
/// Login Items lists it under).
pub const BUNDLE_ID: &str = "dev.tgorka.keeper";

/// The template's strings the render replaces, each a whole `<string>`.
const TEMPLATE_LABEL: &str = "<string>dev.tgorka.keeperd</string>";
const TEMPLATE_KEEPERD: &str = "<string>/Applications/keeper.app/Contents/MacOS/keeperd</string>";
const TEMPLATE_LOG: &str = "<string>~/Library/Logs/keeper/keeperd.log</string>";
const TEMPLATE_BUNDLE: &str = "<string>dev.tgorka.keeper</string>";

/// The agent to render: its label, the `keeperd` it starts, the file its
/// stdout and stderr go to, and the bundle id it is associated with
/// ([`BUNDLE_ID`]; a scratch one in tests).
#[derive(Debug, Clone, Copy)]
pub struct Agent<'a> {
    pub label: &'a str,
    pub keeperd: &'a Path,
    pub log: &'a Path,
    pub bundle_id: &'a str,
}

/// Why the agent could not be rendered, written, read or switched.
#[derive(Debug)]
pub enum LaunchdError {
    /// A path cannot stand in the plist: not absolute, not UTF-8, or holding
    /// a control character.
    Path(PathBuf),
    /// A label launchd would not take as a file name and a job name, or a
    /// bundle id of other characters.
    Label(String),
    /// `keeperd` lies in a copy macOS made to run a downloaded app from where
    /// it was opened (App Translocation): the path is gone at the next login.
    Translocated(PathBuf),
    /// `keeperd`, or a folder on the way to it, lets another user change it
    /// ([`user_file::trusted_executable`]).
    Untrusted { path: PathBuf, why: &'static str },
    /// No `keeperd` beside the running `keeper`.
    Missing(PathBuf),
    /// The template does not hold each string the render replaces.
    Template,
    /// `$HOME` names no absolute directory.
    NoHome,
    /// The plist, or its folder, is a symbolic link: managed elsewhere.
    Linked(PathBuf),
    /// The plist or the log folder could not be written or removed.
    Io { path: PathBuf, error: io::Error },
    /// `launchctl` could not be run at all.
    Spawn(io::Error),
    /// `launchctl <args>` failed, saying `stderr`.
    Failed { args: String, stderr: String },
}

impl std::fmt::Display for LaunchdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(
                f,
                "keeper's background service cannot be started from {}: move keeper to a folder \
                 whose path is absolute and has no control character",
                path.display()
            ),
            Self::Label(label) => write!(f, "{label:?} is not a launchd label keeper writes"),
            Self::Untrusted { path, why } => write!(
                f,
                "keeper's background service will not start from {}: {why}, so another user could put \
                 a program there that would run as you at every login. Move keeper to a folder only you \
                 or the system can change, such as /Applications",
                path.display()
            ),
            Self::Translocated(path) => write!(
                f,
                "keeper's background service cannot be started from {}: macOS runs this keeper \
                 from a temporary copy; move keeper to a folder such as /Applications first",
                path.display()
            ),
            Self::Missing(path) => write!(
                f,
                "keeper's background service is missing: there is no keeperd at {}",
                path.display()
            ),
            Self::Template => f.write_str(
                "dev.tgorka.keeperd.plist does not hold the label, keeperd path, log path and \
                 bundle id keeper replaces",
            ),
            Self::NoHome => f.write_str("HOME names no folder"),
            Self::Linked(path) => write!(
                f,
                "{} is a symbolic link, so something else manages keeper's background service \
                 there; keeper writes no agent through it",
                path.display()
            ),
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Spawn(error) => write!(f, "launchctl could not be run: {error}"),
            Self::Failed { args, stderr } => {
                let stderr = stderr.trim();
                if stderr.is_empty() {
                    write!(f, "launchctl {args} failed")
                } else {
                    write!(f, "launchctl {args} failed: {stderr}")
                }
            }
        }
    }
}

impl std::error::Error for LaunchdError {}

impl From<user_file::UntrustedError> for LaunchdError {
    fn from(error: user_file::UntrustedError) -> Self {
        match error {
            user_file::UntrustedError::Missing(path) => Self::Missing(path),
            user_file::UntrustedError::Untrusted { path, why } => Self::Untrusted { path, why },
        }
    }
}

impl From<UserFileError> for LaunchdError {
    fn from(error: UserFileError) -> Self {
        match error {
            UserFileError::Linked(at) => Self::Linked(at),
            UserFileError::Io { path, error } => Self::Io { path, error },
        }
    }
}

/// The person's launchd.
pub trait Launchctl {
    /// `launchctl <args>`, whatever it answered.
    fn run(&self, args: &[&str]) -> Result<Output, LaunchdError>;
}

/// The real `/bin/launchctl`.
pub struct UserLaunchctl;

impl Launchctl for UserLaunchctl {
    fn run(&self, args: &[&str]) -> Result<Output, LaunchdError> {
        let output = std::process::Command::new("/bin/launchctl")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(LaunchdError::Spawn)?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// `args`, answered `Ok` only when `launchctl` exited 0.
fn checked(launchctl: &dyn Launchctl, args: &[&str]) -> Result<Output, LaunchdError> {
    let output = launchctl.run(args)?;
    if output.success {
        Ok(output)
    } else {
        Err(LaunchdError::Failed {
            args: args.join(" "),
            stderr: output.stderr,
        })
    }
}

/// The person's GUI domain.
fn domain(uid: u32) -> String {
    format!("gui/{uid}")
}

/// The job's name in that domain.
fn target(uid: u32, label: &str) -> String {
    format!("gui/{uid}/{label}")
}

/// The agent's state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentState {
    /// The plist is in the agents folder.
    pub installed: bool,
    /// launchd holds the job in `gui/<uid>` (`launchctl print` finds it).
    pub loaded: bool,
    /// It runs now (`state = running`).
    pub running: bool,
    /// The person has not allowed it in the background: `print-disabled`
    /// lists the label as disabled (System Settings › General › Login Items).
    pub disabled: bool,
    /// Its pid while it runs.
    pub pid: Option<u32>,
    /// `last exit code` as launchd says it (`3`, `(never exited)`, …).
    pub last_exit: Option<String>,
}

/// The agent's state: the plist at `plist`, and the job `label` in the GUI
/// domain of `uid`.
pub fn status(
    launchctl: &dyn Launchctl,
    uid: u32,
    label: &str,
    plist: &Path,
) -> Result<AgentState, LaunchdError> {
    let mut state = AgentState {
        installed: std::fs::symlink_metadata(plist).is_ok(),
        ..AgentState::default()
    };
    // `print` exits non-zero for a job launchd does not hold: not loaded.
    let printed = launchctl.run(&["print", &target(uid, label)])?;
    if printed.success {
        state.loaded = true;
        read_print(&printed.stdout, &mut state);
    }
    let disabled = checked(launchctl, &["print-disabled", &domain(uid)])?;
    state.disabled = listed_disabled(&disabled.stdout, label);
    Ok(state)
}

/// The job's own lines of `launchctl print` (one tab deep; deeper ones
/// belong to its endpoints and sockets): `state`, `pid`, `last exit code`.
fn read_print(stdout: &str, state: &mut AgentState) {
    for line in stdout.lines() {
        let Some(own) = line.strip_prefix('\t') else {
            continue;
        };
        if own.starts_with('\t') {
            continue;
        }
        match own.split_once(" = ") {
            Some(("state", value)) => state.running = value.trim() == "running",
            Some(("pid", value)) => state.pid = value.trim().parse().ok(),
            Some(("last exit code", value)) => state.last_exit = Some(value.trim().to_owned()),
            _ => {}
        }
    }
}

/// Whether `launchctl print-disabled` lists `label` as disabled (`=>
/// disabled` on recent macOS, `=> true` on older ones).
fn listed_disabled(stdout: &str, label: &str) -> bool {
    let quoted = format!("\"{label}\"");
    stdout.lines().any(|line| {
        line.trim()
            .strip_prefix(&quoted)
            .and_then(|rest| rest.trim().strip_prefix("=>"))
            .is_some_and(|value| matches!(value.trim(), "disabled" | "true"))
    })
}

/// A label launchd and the file system both take: letters, digits, `.`,
/// `-`, `_`, not starting with a dot.
fn label_ok(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('.')
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// `path` as a plist `<string>`: absolute, UTF-8 and free of control
/// characters, XML-escaped (`&`, `<`, `>`, `"`, `'`).
fn xml_path(path: &Path) -> Result<String, LaunchdError> {
    let refused = || LaunchdError::Path(path.to_path_buf());
    if !path.is_absolute() {
        return Err(refused());
    }
    let text = path.to_str().ok_or_else(refused)?;
    if text.chars().any(char::is_control) {
        return Err(refused());
    }
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    Ok(format!("<string>{escaped}</string>"))
}

/// `template` for `agent`: its label, the `keeperd` it starts, its log file
/// (stdout and stderr) and its bundle id put in place of the template's,
/// each XML-escaped; nothing else changes. Each template string must stand
/// there exactly as often as the render expects (the log twice, the others
/// once). A path that is not absolute or UTF-8, or holds a control
/// character, is refused rather than escaped, and so is a `keeperd` under
/// App Translocation.
pub fn render(template: &str, agent: &Agent<'_>) -> Result<String, LaunchdError> {
    for name in [agent.label, agent.bundle_id] {
        if !label_ok(name) {
            return Err(LaunchdError::Label(name.to_owned()));
        }
    }
    if agent
        .keeperd
        .to_string_lossy()
        .contains("/AppTranslocation/")
    {
        return Err(LaunchdError::Translocated(agent.keeperd.to_path_buf()));
    }
    let keeperd = xml_path(agent.keeperd)?;
    let log = xml_path(agent.log)?;
    if template.matches(TEMPLATE_LABEL).count() != 1
        || template.matches(TEMPLATE_KEEPERD).count() != 1
        || template.matches(TEMPLATE_LOG).count() != 2
        || template.matches(TEMPLATE_BUNDLE).count() != 1
    {
        return Err(LaunchdError::Template);
    }
    Ok(template
        .replace(TEMPLATE_LABEL, &format!("<string>{}</string>", agent.label))
        .replace(TEMPLATE_KEEPERD, &keeperd)
        .replace(TEMPLATE_LOG, &log)
        .replace(
            TEMPLATE_BUNDLE,
            &format!("<string>{}</string>", agent.bundle_id),
        ))
}

/// `$HOME`, when it names an absolute folder.
fn home() -> Result<PathBuf, LaunchdError> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or(LaunchdError::NoHome)
}

/// The person's agents folder: `~/Library/LaunchAgents`.
pub fn agents_dir() -> Result<PathBuf, LaunchdError> {
    Ok(home()?.join("Library").join("LaunchAgents"))
}

/// keeperd's log under the agent: `~/Library/Logs/keeper/keeperd.log`,
/// beside the app's `keeper.log`.
pub fn log_file() -> Result<PathBuf, LaunchdError> {
    Ok(home()?
        .join("Library")
        .join("Logs")
        .join("keeper")
        .join("keeperd.log"))
}

/// The agent's file in `agents_dir`: `<label>.plist`.
pub fn plist_path(agents_dir: &Path, label: &str) -> PathBuf {
    agents_dir.join(format!("{label}.plist"))
}

/// Refuse a linked agents folder or a linked plist.
fn refuse_links(agents_dir: &Path, plist: &Path) -> Result<(), LaunchdError> {
    if user_file::is_link(agents_dir) {
        return Err(LaunchdError::Linked(agents_dir.to_path_buf()));
    }
    let base = agents_dir.parent().unwrap_or(agents_dir);
    Ok(user_file::refuse_links(base, plist)?)
}

/// Switch the service on (E03-REQ-10): the agent for `agent` written to
/// `<agents_dir>/<label>.plist`, then `bootstrap gui/<uid>`. A job launchd
/// already holds is left loaded (the rewritten plist counts from the next
/// login); one the person has not allowed in the background is written and
/// not bootstrapped. A failed bootstrap removes the plist again and carries
/// launchctl's stderr.
pub fn switch_on(
    launchctl: &dyn Launchctl,
    uid: u32,
    agents_dir: &Path,
    agent: &Agent<'_>,
) -> Result<(), LaunchdError> {
    switch_on_named(launchctl, uid, agents_dir, agent, &mut user_file::ulid_name)
}

fn switch_on_named(
    launchctl: &dyn Launchctl,
    uid: u32,
    agents_dir: &Path,
    agent: &Agent<'_>,
    unique: &mut dyn FnMut() -> String,
) -> Result<(), LaunchdError> {
    // The plist names the resolved file, and only one nobody else can change.
    let keeperd = user_file::trusted_executable(agent.keeperd)?;
    let agent = &Agent {
        keeperd: &keeperd,
        ..*agent
    };
    let rendered = render(PLIST, agent)?;
    let plist = plist_path(agents_dir, agent.label);
    refuse_links(agents_dir, &plist)?;
    let base = agents_dir.parent().unwrap_or(agents_dir);
    user_file::write_atomically(base, &plist, &rendered, unique)?;
    let loaded = load(launchctl, uid, agent, &plist);
    if loaded.is_err() {
        // The switch reverts: no agent left behind that launchd never took.
        let _ = std::fs::remove_file(&plist);
    }
    loaded
}

/// The written agent's log folder made, then the job bootstrapped unless
/// launchd holds it already or the person has not allowed it.
fn load(
    launchctl: &dyn Launchctl,
    uid: u32,
    agent: &Agent<'_>,
    plist: &Path,
) -> Result<(), LaunchdError> {
    if let Some(dir) = agent.log.parent() {
        std::fs::create_dir_all(dir).map_err(|error| LaunchdError::Io {
            path: dir.to_path_buf(),
            error,
        })?;
    }
    let state = status(launchctl, uid, agent.label, plist)?;
    if state.loaded {
        tracing::info!(target: "keeper::daemon", agent = %plist.display(), "daemon.agent already loaded");
        return Ok(());
    }
    if state.disabled {
        tracing::info!(target: "keeper::daemon", agent = %plist.display(), "daemon.agent written; not allowed in the background");
        return Ok(());
    }
    let plist_text = plist.to_string_lossy();
    checked(launchctl, &["bootstrap", &domain(uid), &plist_text])?;
    tracing::info!(target: "keeper::daemon", agent = %plist.display(), "daemon.agent bootstrapped");
    Ok(())
}

/// How long [`switch_off`] waits for launchd to let the job go: the agent's
/// `ExitTimeOut` (45 s, keeperd draining, then waiting for its window) and a
/// little more.
const BOOTOUT_WAIT: std::time::Duration = std::time::Duration::from_secs(50);

/// Wait until launchd no longer holds `job`: `bootout` answers once keeperd
/// has its SIGTERM, and launchd keeps the job until it exits. A switch-on
/// meanwhile would find it still loaded and bootstrap nothing. Past
/// [`BOOTOUT_WAIT`] it is logged and left to launchd (`SIGKILL` at
/// `ExitTimeOut`).
fn gone(launchctl: &dyn Launchctl, job: &str) {
    let start = std::time::Instant::now();
    while launchctl
        .run(&["print", job])
        .is_ok_and(|printed| printed.success)
    {
        if start.elapsed() > BOOTOUT_WAIT {
            tracing::warn!(target: "keeper::daemon", job, "daemon.agent still held after bootout");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// Switch the service off (E03-REQ-11): the plist removed first, then
/// `bootout gui/<uid>/<label>` while launchd holds the job (keeperd gets
/// SIGTERM) and a wait until launchd lets it go. The file goes first because
/// a switch made from keeper's window attached to keeperd may not outlive the
/// bootout (the window is keeperd's child: it exits as the pair closes, and
/// launchd kills the job's process group); with the file gone, keeperd does
/// not start at the next login either way. A linked folder or plist is
/// refused before anything is removed or booted out.
pub fn switch_off(
    launchctl: &dyn Launchctl,
    uid: u32,
    agents_dir: &Path,
    label: &str,
) -> Result<(), LaunchdError> {
    if !label_ok(label) {
        return Err(LaunchdError::Label(label.to_owned()));
    }
    let plist = plist_path(agents_dir, label);
    refuse_links(agents_dir, &plist)?;
    match std::fs::remove_file(&plist) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(LaunchdError::Io { path: plist, error }),
    }
    let job = target(uid, label);
    if launchctl.run(&["print", &job])?.success {
        checked(launchctl, &["bootout", &job])?;
        gone(launchctl, &job);
    }
    tracing::info!(target: "keeper::daemon", label, "daemon.agent booted out");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const UID: u32 = 501;

    /// What `launchctl print` says for a running job (hesperia, trimmed):
    /// the job's own lines one tab deep, its endpoints' deeper.
    const RUNNING: &str = "gui/501/dev.tgorka.keeperd = {\n\tactive count = 1\n\tpath = /Users/p/Library/LaunchAgents/dev.tgorka.keeperd.plist\n\ttype = LaunchAgent\n\tstate = running\n\n\tprogram = /A/keeper.app/Contents/MacOS/keeperd\n\tpid = 25673\n\tlast exit code = (never exited)\n\tendpoints = {\n\t\t\"x\" = {\n\t\t\tstate = active\n\t\t}\n\t}\n\tjob state = running\n}\n";
    /// The same job after keeperd exited 3.
    const EXITED_3: &str = "gui/501/dev.tgorka.keeperd = {\n\tstate = not running\n\tlast exit code = 3\n\tjob state = exited\n}\n";
    const NOT_DISABLED: &str =
        "\tdisabled services = {\n\t\t\"com.docker.helper\" => enabled\n\t}\n";
    const DISABLED: &str = "\tdisabled services = {\n\t\t\"com.docker.helper\" => enabled\n\t\t\"dev.tgorka.keeperd\" => disabled\n\t}\n";

    /// A launchd that records each call and answers from a script.
    struct Recording {
        calls: Mutex<Vec<String>>,
        /// A file whose presence each `bootout` call records beside it
        /// (`… [plist present]` / `… [plist gone]`).
        watched: Option<PathBuf>,
        /// `(args prefix, answer)`: the first whose prefix the call starts
        /// with answers; `print gui/…/<label>` otherwise answers "not found"
        /// (not loaded), `print-disabled` [`NOT_DISABLED`], anything else
        /// success with no output.
        answers: Vec<(&'static str, Output)>,
    }

    impl Recording {
        fn answering(answers: Vec<(&'static str, Output)>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                watched: None,
                answers,
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    fn ok(stdout: &str) -> Output {
        Output {
            success: true,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    fn failed(stderr: &str) -> Output {
        Output {
            success: false,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    impl Launchctl for Recording {
        fn run(&self, args: &[&str]) -> Result<Output, LaunchdError> {
            let joined = args.join(" ");
            let mut calls = self.calls.lock().unwrap();
            // launchd lets a booted-out job go.
            if joined.starts_with("print ") && calls.iter().any(|call| call.starts_with("bootout"))
            {
                calls.push(joined);
                return Ok(failed("Bad request.\nCould not find service"));
            }
            match &self.watched {
                Some(file) if joined.starts_with("bootout") => {
                    let seen = if file.exists() { "present" } else { "gone" };
                    calls.push(format!("{joined} [plist {seen}]"));
                }
                _ => calls.push(joined.clone()),
            }
            drop(calls);
            Ok(self
                .answers
                .iter()
                .find(|(prefix, _)| joined.starts_with(prefix))
                .map_or_else(
                    || {
                        if joined.starts_with("print-disabled") {
                            ok(NOT_DISABLED)
                        } else if joined.starts_with("print ") {
                            failed("Bad request.\nCould not find service")
                        } else {
                            ok("")
                        }
                    },
                    |(_, answer)| answer.clone(),
                ))
        }
    }

    const PRINT: &str = "print gui/501/dev.tgorka.keeperd";
    const PRINT_DISABLED: &str = "print-disabled gui/501";

    struct Scratch {
        _root: tempfile::TempDir,
        keeperd: PathBuf,
        agents: PathBuf,
        log: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let root = crate::user_file::scratch();
            let bin = root.path().join("A").join("keeper.app/Contents/MacOS");
            std::fs::create_dir_all(&bin).unwrap();
            let keeperd = bin.join(KEEPERD);
            std::fs::write(&keeperd, b"#!/bin/sh\n").unwrap();
            let agents = root.path().join("Library").join("LaunchAgents");
            let log = root.path().join("Library/Logs/keeper/keeperd.log");
            Self {
                _root: root,
                keeperd,
                agents,
                log,
            }
        }

        fn agent(&self) -> Agent<'_> {
            Agent {
                label: LABEL,
                keeperd: &self.keeperd,
                log: &self.log,
                bundle_id: BUNDLE_ID,
            }
        }

        fn plist(&self) -> PathBuf {
            plist_path(&self.agents, LABEL)
        }
    }

    /// The `<string>`s of `ProgramArguments`, as the plist holds them.
    fn program_arguments(plist: &str) -> Vec<String> {
        let after = plist.split("<key>ProgramArguments</key>").nth(1).unwrap();
        let array = after.split("</array>").next().unwrap();
        array
            .split("<string>")
            .skip(1)
            .map(|item| item.split("</string>").next().unwrap().to_owned())
            .collect()
    }

    fn without_comments(plist: &str) -> String {
        let mut out = String::new();
        let mut rest = plist;
        while let Some(start) = rest.find("<!--") {
            out.push_str(&rest[..start]);
            let end = rest[start..].find("-->").unwrap();
            rest = &rest[start + end + 3..];
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn the_shipped_plist_is_the_design() {
        let plist = without_comments(PLIST);
        for wanted in [
            "<key>Label</key>\n\t<string>dev.tgorka.keeperd</string>",
            "<key>RunAtLoad</key>\n\t<true/>",
            "<key>KeepAlive</key>\n\t<dict>\n\t\t<key>Crashed</key>\n\t\t<true/>\n\t</dict>",
            "<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>",
            "<key>ExitTimeOut</key>\n\t<integer>45</integer>",
            "<key>AssociatedBundleIdentifiers</key>\n\t<string>dev.tgorka.keeper</string>",
            "<key>StandardOutPath</key>\n\t<string>~/Library/Logs/keeper/keeperd.log</string>",
            "<key>StandardErrorPath</key>\n\t<string>~/Library/Logs/keeper/keeperd.log</string>",
        ] {
            assert!(plist.contains(wanted), "{wanted}");
        }
        assert_eq!(
            program_arguments(&plist),
            [
                "/Applications/keeper.app/Contents/MacOS/keeperd",
                "--service"
            ]
        );
        assert!(
            !plist.contains("wire."),
            "the agent writes no wire switch (INV-6)"
        );
        // No restart after a clean exit or a held lock: KeepAlive is the
        // Crashed key alone.
        assert!(!plist.contains("SuccessfulExit"));
    }

    /// E03-REQ-10: the path XML-escaped, the label and log replaced, and
    /// nothing else changed.
    #[test]
    fn render_escapes_the_paths_and_changes_nothing_else() {
        let keeperd = Path::new("/A b/K & 'Co' <1>/keeper.app/Contents/MacOS/keeperd");
        let log = Path::new("/Users/p q/Library/Logs/keeper/keeperd.log");
        let rendered = render(
            PLIST,
            &Agent {
                label: "dev.tgorka.keeperd.d32probe",
                keeperd,
                log,
                bundle_id: "dev.tgorka.keeper.d32probe",
            },
        )
        .unwrap();
        assert_eq!(
            program_arguments(&rendered),
            [
                "/A b/K &amp; &apos;Co&apos; &lt;1&gt;/keeper.app/Contents/MacOS/keeperd",
                "--service"
            ]
        );
        assert_eq!(
            rendered
                .matches("<string>/Users/p q/Library/Logs/keeper/keeperd.log</string>")
                .count(),
            2
        );
        assert!(rendered.contains("<string>dev.tgorka.keeperd.d32probe</string>"));
        assert!(rendered.contains(
            "<key>AssociatedBundleIdentifiers</key>\n\t<string>dev.tgorka.keeper.d32probe</string>"
        ));
        assert!(!rendered.contains(TEMPLATE_BUNDLE));
        assert_eq!(rendered.lines().count(), PLIST.lines().count());
        let back = rendered
            .replace("<string>dev.tgorka.keeperd.d32probe</string>", TEMPLATE_LABEL)
            .replace(
                "<string>/A b/K &amp; &apos;Co&apos; &lt;1&gt;/keeper.app/Contents/MacOS/keeperd</string>",
                TEMPLATE_KEEPERD,
            )
            .replace(
                "<string>/Users/p q/Library/Logs/keeper/keeperd.log</string>",
                TEMPLATE_LOG,
            )
            .replace("<string>dev.tgorka.keeper.d32probe</string>", TEMPLATE_BUNDLE);
        assert_eq!(back, PLIST);
    }

    #[test]
    fn render_refuses_what_a_plist_cannot_hold() {
        use std::os::unix::ffi::OsStrExt as _;
        let log = Path::new("/l/keeperd.log");
        let non_utf8 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/A/\xff/keeperd"));
        for keeperd in [
            Path::new("relative/keeperd"),
            Path::new("/A/k\n/keeperd"),
            Path::new("/A/k\t/keeperd"),
            Path::new("/A/k\u{7f}/keeperd"),
            non_utf8.as_path(),
        ] {
            let refused = render(
                PLIST,
                &Agent {
                    label: LABEL,
                    keeperd,
                    log,
                    bundle_id: BUNDLE_ID,
                },
            );
            assert!(matches!(refused, Err(LaunchdError::Path(_))), "{keeperd:?}");
        }
        let refused = render(
            PLIST,
            &Agent {
                label: LABEL,
                keeperd: Path::new("/A/keeperd"),
                log: Path::new("logs/keeperd.log"),
                bundle_id: BUNDLE_ID,
            },
        );
        assert!(matches!(refused, Err(LaunchdError::Path(_))));
        for label in ["", ".hidden", "a/b", "a b", "a<b"] {
            let refused = render(
                PLIST,
                &Agent {
                    label,
                    keeperd: Path::new("/A/keeperd"),
                    log,
                    bundle_id: BUNDLE_ID,
                },
            );
            assert!(matches!(refused, Err(LaunchdError::Label(_))), "{label:?}");
            let refused = render(
                PLIST,
                &Agent {
                    label: LABEL,
                    keeperd: Path::new("/A/keeperd"),
                    log,
                    bundle_id: label,
                },
            );
            assert!(matches!(refused, Err(LaunchdError::Label(_))), "{label:?}");
        }
        let message = render(
            PLIST,
            &Agent {
                label: LABEL,
                keeperd: Path::new("k"),
                log,
                bundle_id: BUNDLE_ID,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(message.contains("move keeper to a folder"), "{message}");
    }

    #[test]
    fn render_needs_the_templates_strings() {
        let agent = Agent {
            label: LABEL,
            keeperd: Path::new("/A/keeperd"),
            log: Path::new("/l/keeperd.log"),
            bundle_id: BUNDLE_ID,
        };
        assert!(matches!(
            render("<plist/>", &agent),
            Err(LaunchdError::Template)
        ));
        let twice = PLIST.replace(TEMPLATE_LOG, TEMPLATE_KEEPERD);
        assert!(matches!(
            render(&twice, &agent),
            Err(LaunchdError::Template)
        ));
        // The bundle id exactly once.
        let no_bundle = PLIST.replace(TEMPLATE_BUNDLE, "<string>x</string>");
        assert!(matches!(
            render(&no_bundle, &agent),
            Err(LaunchdError::Template)
        ));
        let two_bundles = PLIST.replace(
            TEMPLATE_BUNDLE,
            "<string>dev.tgorka.keeper</string><string>dev.tgorka.keeper</string>",
        );
        assert!(matches!(
            render(&two_bundles, &agent),
            Err(LaunchdError::Template)
        ));
    }

    /// A downloaded build opened where it lies runs from a translocated
    /// copy, gone at the next login: refused with where to move keeper, and
    /// nothing written.
    #[test]
    fn a_translocated_keeperd_is_refused() {
        let translocated = Path::new(
            "/private/var/folders/xy/abc/T/AppTranslocation/0A1B/d/keeper.app/Contents/MacOS/keeperd",
        );
        let error = render(
            PLIST,
            &Agent {
                label: LABEL,
                keeperd: translocated,
                log: Path::new("/l/keeperd.log"),
                bundle_id: BUNDLE_ID,
            },
        )
        .unwrap_err();
        assert!(matches!(error, LaunchdError::Translocated(_)), "{error}");
        assert!(
            error
                .to_string()
                .contains("move keeper to a folder such as /Applications first"),
            "{error}"
        );

        // Through the switch: refused before anything is written or asked.
        let scratch = Scratch::new();
        let bin = scratch
            ._root
            .path()
            .join("AppTranslocation/0A1B/d/keeper.app/Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        let keeperd = bin.join(KEEPERD);
        std::fs::write(&keeperd, b"").unwrap();
        let launchd = Recording::answering(Vec::new());
        let error = switch_on(
            &launchd,
            UID,
            &scratch.agents,
            &Agent {
                keeperd: &keeperd,
                ..scratch.agent()
            },
        )
        .unwrap_err();
        assert!(matches!(error, LaunchdError::Translocated(_)), "{error}");
        assert!(launchd.calls().is_empty());
        assert!(!scratch.plist().exists());
    }

    /// Neon review of E03 S2: a keeperd another user could change (or put
    /// in place once keeper moves) is refused before anything is written
    /// or asked: world-writable itself, under a world-writable folder, under
    /// a sticky one (`/tmp`, `/Users/Shared`), or linked from a good folder
    /// to such a place. The plist names the resolved file.
    #[test]
    fn switch_on_refuses_a_keeperd_another_user_could_change() {
        use std::os::unix::fs::PermissionsExt as _;
        let chmod = |path: &Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let refused = |scratch: &Scratch, keeperd: &Path| {
            let launchd = Recording::answering(Vec::new());
            let error = switch_on(
                &launchd,
                UID,
                &scratch.agents,
                &Agent {
                    keeperd,
                    ..scratch.agent()
                },
            )
            .unwrap_err();
            assert!(matches!(error, LaunchdError::Untrusted { .. }), "{error}");
            assert!(
                error
                    .to_string()
                    .contains("only you or the system can change"),
                "{error}"
            );
            assert!(launchd.calls().is_empty());
            assert!(!scratch.plist().exists());
        };

        let scratch = Scratch::new();
        chmod(&scratch.keeperd, 0o757);
        refused(&scratch, &scratch.keeperd);

        let scratch = Scratch::new();
        chmod(&scratch._root.path().join("A"), 0o777);
        refused(&scratch, &scratch.keeperd);

        let scratch = Scratch::new();
        chmod(&scratch._root.path().join("A"), 0o1777);
        refused(&scratch, &scratch.keeperd);

        let scratch = Scratch::new();
        let shared = scratch._root.path().join("Shared");
        std::fs::create_dir_all(&shared).unwrap();
        chmod(&shared, 0o1777);
        let elsewhere = shared.join(KEEPERD);
        std::fs::write(&elsewhere, b"").unwrap();
        std::fs::remove_file(&scratch.keeperd).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &scratch.keeperd).unwrap();
        refused(&scratch, &scratch.keeperd);

        // A good keeperd reached through a link: the plist names the file.
        let scratch = Scratch::new();
        let link_dir = scratch._root.path().join("link");
        std::fs::create_dir_all(&link_dir).unwrap();
        let link = link_dir.join(KEEPERD);
        std::os::unix::fs::symlink(&scratch.keeperd, &link).unwrap();
        let launchd = Recording::answering(Vec::new());
        switch_on(
            &launchd,
            UID,
            &scratch.agents,
            &Agent {
                keeperd: &link,
                ..scratch.agent()
            },
        )
        .unwrap();
        let written = std::fs::read_to_string(scratch.plist()).unwrap();
        let real = std::fs::canonicalize(&scratch.keeperd).unwrap();
        assert!(
            written.contains(&format!("<string>{}</string>", real.display())),
            "{written}"
        );
        assert!(!written.contains(&link.display().to_string()), "{written}");
    }

    #[test]
    fn status_reads_the_plist_the_job_and_the_approval() {
        let scratch = Scratch::new();
        let launchd = Recording::answering(vec![(PRINT, ok(RUNNING))]);
        let state = status(&launchd, UID, LABEL, &scratch.plist()).unwrap();
        assert_eq!(
            state,
            AgentState {
                installed: false,
                loaded: true,
                running: true,
                disabled: false,
                pid: Some(25673),
                last_exit: Some("(never exited)".into()),
            }
        );
        assert_eq!(launchd.calls(), [PRINT, PRINT_DISABLED]);

        let launchd = Recording::answering(vec![(PRINT, ok(EXITED_3))]);
        let state = status(&launchd, UID, LABEL, &scratch.plist()).unwrap();
        assert!(state.loaded && !state.running, "{state:?}");
        assert_eq!(state.pid, None);
        assert_eq!(state.last_exit.as_deref(), Some("3"));

        // Not loaded, not allowed in the background, the plist present.
        std::fs::create_dir_all(&scratch.agents).unwrap();
        std::fs::write(scratch.plist(), "x").unwrap();
        let launchd = Recording::answering(vec![(PRINT_DISABLED, ok(DISABLED))]);
        let state = status(&launchd, UID, LABEL, &scratch.plist()).unwrap();
        assert_eq!(
            state,
            AgentState {
                installed: true,
                disabled: true,
                ..AgentState::default()
            }
        );
        // Older macOS says `=> true`; another label's line is not ours.
        assert!(listed_disabled("\t\"dev.tgorka.keeperd\" => true\n", LABEL));
        assert!(!listed_disabled(
            "\t\"dev.tgorka.keeperd.x\" => disabled\n",
            LABEL
        ));
        assert!(!listed_disabled(
            "\t\"dev.tgorka.keeperd\" => enabled\n",
            LABEL
        ));

        let broken = Recording::answering(vec![(PRINT_DISABLED, failed("no domain"))]);
        assert!(matches!(
            status(&broken, UID, LABEL, &scratch.plist()),
            Err(LaunchdError::Failed { .. })
        ));
    }

    /// E03-REQ-10: the agent written 0644 for the keeperd beside keeper,
    /// then bootstrapped into the person's GUI domain.
    #[test]
    fn switch_on_writes_the_agent_then_bootstraps_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new();
        let launchd = Recording::answering(Vec::new());
        switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap();
        let plist = scratch.plist();
        assert_eq!(
            launchd.calls(),
            [
                PRINT.to_owned(),
                PRINT_DISABLED.to_owned(),
                format!("bootstrap gui/501 {}", plist.display())
            ]
        );
        let written = std::fs::read_to_string(&plist).unwrap();
        assert_eq!(
            program_arguments(&written),
            [scratch.keeperd.to_str().unwrap(), "--service"]
        );
        let mode = std::fs::metadata(&plist).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        assert!(scratch.log.parent().unwrap().is_dir(), "the log folder");
        let names: Vec<_> = std::fs::read_dir(&scratch.agents)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            names,
            [std::ffi::OsString::from("dev.tgorka.keeperd.plist")]
        );
    }

    #[test]
    fn switch_on_refuses_a_missing_keeperd_and_calls_nothing() {
        let scratch = Scratch::new();
        std::fs::remove_file(&scratch.keeperd).unwrap();
        let launchd = Recording::answering(Vec::new());
        let error = switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap_err();
        assert!(matches!(error, LaunchdError::Missing(_)));
        assert!(error.to_string().contains("there is no keeperd at"));
        assert!(launchd.calls().is_empty());
        assert!(!scratch.agents.exists());
    }

    /// E03-REQ-10: a failed bootstrap carries its stderr, and no agent is
    /// left behind.
    #[test]
    fn switch_on_surfaces_a_failed_bootstrap_and_removes_the_agent() {
        let scratch = Scratch::new();
        let launchd = Recording::answering(vec![(
            "bootstrap",
            failed("Bootstrap failed: 5: Input/output error\n"),
        )]);
        let error = switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("failed: Bootstrap failed: 5: Input/output error"),
            "{error}"
        );
        assert!(!scratch.plist().exists());
    }

    /// E03-REQ-12: an agent the person has not allowed is written, never
    /// bootstrapped; a job launchd holds already is left loaded.
    #[test]
    fn switch_on_bootstraps_neither_a_disabled_nor_a_loaded_job() {
        let scratch = Scratch::new();
        let launchd = Recording::answering(vec![(PRINT_DISABLED, ok(DISABLED))]);
        switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap();
        assert_eq!(launchd.calls(), [PRINT, PRINT_DISABLED]);
        assert!(scratch.plist().is_file());

        let launchd = Recording::answering(vec![(PRINT, ok(RUNNING))]);
        switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap();
        assert_eq!(launchd.calls(), [PRINT, PRINT_DISABLED]);
        assert!(scratch.plist().is_file());
    }

    /// E03-REQ-10: a linked plist or agents folder is refused, its target
    /// untouched, and launchd never asked.
    #[test]
    fn switch_on_and_off_refuse_a_linked_plist_or_folder() {
        let scratch = Scratch::new();
        std::fs::create_dir_all(&scratch.agents).unwrap();
        let managed = scratch.agents.parent().unwrap().join("managed.plist");
        std::fs::write(&managed, "managed elsewhere\n").unwrap();
        std::os::unix::fs::symlink(&managed, scratch.plist()).unwrap();
        let launchd = Recording::answering(vec![(PRINT, ok(RUNNING))]);
        let error = switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap_err();
        assert!(matches!(error, LaunchdError::Linked(_)), "{error}");
        let error = switch_off(&launchd, UID, &scratch.agents, LABEL).unwrap_err();
        assert!(matches!(error, LaunchdError::Linked(_)), "{error}");
        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&managed).unwrap(),
            "managed elsewhere\n"
        );
        assert!(launchd.calls().is_empty());

        let scratch = Scratch::new();
        let elsewhere = scratch.agents.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &scratch.agents).unwrap();
        let error = switch_on(&launchd, UID, &scratch.agents, &scratch.agent()).unwrap_err();
        assert!(
            matches!(&error, LaunchdError::Linked(at) if *at == scratch.agents),
            "{error}"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(launchd.calls().is_empty());
    }

    /// E03-REQ-11: off removes the plist, then boots the job out and waits
    /// for launchd to let it go; a job launchd does not hold is only removed.
    #[test]
    fn switch_off_removes_then_boots_out() {
        let scratch = Scratch::new();
        std::fs::create_dir_all(&scratch.agents).unwrap();
        std::fs::write(scratch.plist(), "x").unwrap();
        let mut launchd = Recording::answering(vec![(PRINT, ok(RUNNING))]);
        launchd.watched = Some(scratch.plist());
        switch_off(&launchd, UID, &scratch.agents, LABEL).unwrap();
        // The file is gone before bootout: a switch made from keeper's
        // window attached to keeperd may not outlive the bootout.
        assert_eq!(
            launchd.calls(),
            [
                PRINT,
                "bootout gui/501/dev.tgorka.keeperd [plist gone]",
                PRINT
            ]
        );
        assert!(!scratch.plist().exists());

        let launchd = Recording::answering(Vec::new());
        switch_off(&launchd, UID, &scratch.agents, LABEL).unwrap();
        assert_eq!(launchd.calls(), [PRINT]);

        // A failed bootout is reported; the file is gone all the same, so
        // keeperd does not start at the next login.
        let launchd = Recording::answering(vec![
            (PRINT, ok(RUNNING)),
            ("bootout", failed("Boot-out failed: 5: Input/output error")),
        ]);
        std::fs::write(scratch.plist(), "x").unwrap();
        let error = switch_off(&launchd, UID, &scratch.agents, LABEL).unwrap_err();
        assert!(error.to_string().contains("Boot-out failed"), "{error}");
        assert!(!scratch.plist().exists());
    }

    #[test]
    fn the_agents_folder_and_the_log_are_under_home() {
        let home = home().unwrap();
        assert_eq!(agents_dir().unwrap(), home.join("Library/LaunchAgents"));
        assert_eq!(
            log_file().unwrap(),
            home.join("Library/Logs/keeper/keeperd.log")
        );
        assert_eq!(
            plist_path(Path::new("/h/Library/LaunchAgents"), LABEL),
            PathBuf::from("/h/Library/LaunchAgents/dev.tgorka.keeperd.plist")
        );
    }

    /// The real launchd, only on a Mac in its Aqua session
    /// (`KEEPER_TEST_LAUNCHD=1`, with `KEEPER_TEST_KEEPERD` naming a built
    /// `keeperd`). A scratch label, agents folder, log and data directory;
    /// the agent starts a scratch wrapper that execs that `keeperd` with
    /// `--data-dir` (so its pid is keeperd's). On with the lock held: exit 3,
    /// not restarted; a kickstart serves; SIGSEGV: restarted; off: gone.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_user_agent() {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        use std::time::{Duration, Instant};

        if std::env::var_os("KEEPER_TEST_LAUNCHD").as_deref() != Some(std::ffi::OsStr::new("1")) {
            return;
        }
        let keeperd = PathBuf::from(
            std::env::var_os("KEEPER_TEST_KEEPERD").expect("KEEPER_TEST_KEEPERD names keeperd"),
        );
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&data)
            .unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let wrapper = bin.join(KEEPERD);
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexec '{}' --data-dir '{}' \"$@\"\n",
                keeperd.display(),
                data.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let agents = root.path().join("LaunchAgents");
        let log = root.path().join("logs").join("keeperd.log");
        let label = format!(
            "dev.tgorka.keeperd.test-{}",
            ulid::Ulid::new().to_string().to_lowercase()
        );
        let uid = keeper_wire_api::place::effective_uid();
        let launchd = UserLaunchctl;
        let plist = plist_path(&agents, &label);

        /// Boots the scratch job out and removes its plist, whatever happened.
        struct Cleanup<'a>(u32, &'a str, &'a Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = UserLaunchctl.run(&["bootout", &target(self.0, self.1)]);
                let _ = std::fs::remove_file(self.2);
            }
        }
        let _cleanup = Cleanup(uid, &label, &plist);

        let state = || status(&launchd, uid, &label, &plist).unwrap();
        let until = |what: &str, wait: Duration, done: &dyn Fn(&AgentState) -> bool| {
            let start = Instant::now();
            loop {
                let now = state();
                if done(&now) {
                    return now;
                }
                assert!(start.elapsed() < wait, "{what}: {now:?}");
                std::thread::sleep(Duration::from_millis(250));
            }
        };

        // On while the data directory's lock is held (the embedded app):
        // keeperd exits 3 and launchd does not start it again.
        let lock = keeper_wire_api::DataLock::acquire(&data, "the launchd test").unwrap();
        // A scratch bundle id too: the owner's keeper is never associated.
        let agent = Agent {
            label: &label,
            keeperd: &wrapper,
            log: &log,
            bundle_id: "dev.tgorka.keeper.d32probe",
        };
        switch_on(&launchd, uid, &agents, &agent).unwrap();
        assert!(plist.is_file());
        until("exit 3", Duration::from_secs(20), &|s| {
            s.loaded && !s.running && s.last_exit.as_deref() == Some("3")
        });
        std::thread::sleep(Duration::from_secs(12));
        let held = state();
        assert!(
            held.loaded && !held.running && held.last_exit.as_deref() == Some("3"),
            "not restarted: {held:?}"
        );
        drop(lock);

        // The launcher's kickstart starts it; it serves.
        checked(&launchd, &["kickstart", &target(uid, &label)]).unwrap();
        let running = until("running", Duration::from_secs(20), &|s| {
            s.running && s.pid.is_some()
        });
        let socket = keeper_wire_api::place::socket_path(&data);
        let start = Instant::now();
        while !socket.exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "wire.sock bound");
            std::thread::sleep(Duration::from_millis(250));
        }

        // A crash: launchd starts it again (after its throttle). Rust's
        // runtime may catch a SIGSEGV (its stack-overflow handler puts the
        // default action back and returns, and one sent by `kill` faults
        // nowhere): seen on hesperia, keeperd survived one. So it is sent
        // until the process is gone.
        let crashed = running.pid.unwrap();
        let alive = || {
            std::process::Command::new("/bin/kill")
                .args(["-0", &crashed.to_string()])
                .status()
                .unwrap()
                .success()
        };
        for _ in 0..5 {
            if !alive() {
                break;
            }
            let _ = std::process::Command::new("/bin/kill")
                .args(["-SEGV", &crashed.to_string()])
                .status();
            std::thread::sleep(Duration::from_millis(500));
        }
        assert!(!alive(), "keeperd {crashed} survived SIGSEGV");
        until("restarted", Duration::from_secs(40), &|s| {
            s.running && s.pid.is_some_and(|pid| pid != crashed)
        });

        // Off: booted out and removed.
        switch_off(&launchd, uid, &agents, &label).unwrap();
        let off = state();
        assert!(!off.loaded && !off.installed, "{off:?}");
        assert!(
            !launchd
                .run(&["print", &target(uid, &label)])
                .unwrap()
                .success
        );
        assert!(log.is_file(), "keeperd logged to the agent's log file");
    }
}
