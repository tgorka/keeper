//! keeper's background service as a systemd user unit (KD/AD-12, story E03
//! S1; E03-REQ-06, E03-REQ-07), on a Linux install Nix did not make: the one
//! unit file (`deploy/linux/keeperd.service`, [`UNIT`]) rendered for the
//! `keeperd` beside the running `keeper`, written under
//! `<config>/systemd/user`, and the person's switch over `systemctl --user`.
//!
//! - **On** ([`switch_on`]): write the unit whole or not at all (never
//!   through a symbolic link, never over a linked unit), `daemon-reload`,
//!   check systemd loaded it, then `enable`. Not `--now`: in embedded mode
//!   the app holds `keeper.lock`, so a started `keeperd` would exit 3 and
//!   leave the unit `failed`. It starts at the next login (or when D2.3's
//!   launcher asks the service manager).
//! - **Off** ([`switch_off`]): `disable --now`.
//! - **State** ([`status`]): `show -p LoadState,UnitFileState,ActiveState`.
//!
//! Every `systemctl` call goes through [`Systemctl`], so the unit tests
//! record the calls instead of touching the host's user manager; the real
//! one runs only inside a VM (`KEEPER_TEST_SYSTEMD_USER=1`).

use std::io;
use std::path::{Path, PathBuf};

/// The unit, as the tarball ships it and the Nix package substitutes it.
pub const UNIT: &str = include_str!("../../../../deploy/linux/keeperd.service");

/// The unit's name under the user manager.
pub const UNIT_NAME: &str = "keeperd.service";

/// The executable's name beside `keeper`.
pub const KEEPERD: &str = "keeperd";

/// What `systemctl` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Whether it exited 0.
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Why the unit could not be rendered, written, read or switched.
#[derive(Debug)]
pub enum ServiceError {
    /// `keeperd`'s path cannot stand in a unit's `ExecStart=`: not absolute,
    /// not UTF-8, or holding a character systemd refuses or expands there.
    Path(PathBuf),
    /// No `keeperd` beside the running `keeper`.
    Missing(PathBuf),
    /// The unit names no single `ExecStart=` line.
    NoExecStart,
    /// Neither `$XDG_CONFIG_HOME` nor `$HOME` names a directory.
    NoConfigDir,
    /// The unit, or a directory on the way to it, is a symbolic link:
    /// managed elsewhere (home-manager, a dotfiles checkout).
    Linked(PathBuf),
    /// The unit file could not be written.
    Io { path: PathBuf, error: io::Error },
    /// systemd read the unit and did not load it (`LoadState`).
    NotLoaded(String),
    /// `systemctl` could not be run at all.
    Spawn(io::Error),
    /// `systemctl --user <args>` failed, saying `stderr`.
    Failed { args: String, stderr: String },
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(
                f,
                "keeper's background service cannot be started from {}: move keeper to a folder \
                 whose path has no quote, backslash, dollar sign, ', *, ?, [, ] or control \
                 character",
                path.display()
            ),
            Self::Missing(path) => write!(
                f,
                "keeper's background service is missing: there is no keeperd at {}",
                path.display()
            ),
            Self::NoExecStart => f.write_str("keeperd.service names no single ExecStart= line"),
            Self::NoConfigDir => {
                f.write_str("neither XDG_CONFIG_HOME nor HOME names a configuration folder")
            }
            Self::Linked(path) => write!(
                f,
                "{} is a symbolic link, so something else manages keeper's background service \
                 there (home-manager, a dotfiles folder); keeper writes no unit through it",
                path.display()
            ),
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
            Self::NotLoaded(state) => write!(
                f,
                "systemd did not load keeper's background service (LoadState={state}); see \
                 journalctl --user -b for why"
            ),
            Self::Spawn(error) => write!(f, "systemctl could not be run: {error}"),
            Self::Failed { args, stderr } => {
                let stderr = stderr.trim();
                if stderr.is_empty() {
                    write!(f, "systemctl --user {args} failed")
                } else {
                    write!(f, "systemctl --user {args} failed: {stderr}")
                }
            }
        }
    }
}

impl std::error::Error for ServiceError {}

/// The person's user service manager.
pub trait Systemctl {
    /// `systemctl --user <args>`, whatever it answered.
    fn run(&self, args: &[&str]) -> Result<Output, ServiceError>;
}

/// The real `systemctl --user`.
pub struct UserSystemctl;

impl Systemctl for UserSystemctl {
    fn run(&self, args: &[&str]) -> Result<Output, ServiceError> {
        let output = std::process::Command::new("systemctl")
            .arg("--user")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(ServiceError::Spawn)?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// `args`, answered `Ok` only when `systemctl` exited 0.
fn checked(systemctl: &dyn Systemctl, args: &[&str]) -> Result<Output, ServiceError> {
    let output = systemctl.run(args)?;
    if output.success {
        Ok(output)
    } else {
        Err(ServiceError::Failed {
            args: args.join(" "),
            stderr: output.stderr,
        })
    }
}

/// The unit's state under the user manager.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceState {
    /// `LoadState` as systemd says it (`loaded`, `not-found`,
    /// `bad-setting`, `error`, `masked`, …).
    pub load: String,
    /// The manager loaded the unit (`LoadState=loaded`).
    pub installed: bool,
    /// It starts with the graphical session (`UnitFileState=enabled`).
    pub enabled: bool,
    /// It runs now (`ActiveState=active`).
    pub active: bool,
}

/// The unit's state, as `systemctl --user show` reads it.
pub fn status(systemctl: &dyn Systemctl) -> Result<ServiceState, ServiceError> {
    let output = checked(
        systemctl,
        &[
            "show",
            "-p",
            "LoadState,UnitFileState,ActiveState",
            UNIT_NAME,
        ],
    )?;
    let mut state = ServiceState::default();
    for line in output.stdout.lines() {
        match line.trim().split_once('=') {
            Some(("LoadState", value)) => {
                state.installed = value == "loaded";
                state.load = value.to_owned();
            }
            Some(("UnitFileState", value)) => {
                state.enabled = matches!(value, "enabled" | "enabled-runtime");
            }
            Some(("ActiveState", value)) => state.active = value == "active",
            _ => {}
        }
    }
    Ok(state)
}

/// Characters a unit's executable path cannot hold: `"` and `\` (quoting),
/// `$` (expanded), and `'`, `*`, `?`, `[`, `]`, which systemd refuses in an
/// executable path even quoted ("Executable path contains special
/// characters", `LoadState=bad-setting`).
fn refused_in_exec(c: char) -> bool {
    matches!(c, '"' | '\\' | '$' | '\'' | '*' | '?' | '[' | ']') || c.is_control()
}

/// `unit` with its one `ExecStart=` line starting `keeperd --service`:
/// the path quoted, each `%` written `%%` (a unit's specifier sign). A path
/// that is not absolute or UTF-8, or holds a character [`refused_in_exec`]
/// names, is refused rather than escaped.
pub fn render(unit: &str, keeperd: &Path) -> Result<String, ServiceError> {
    let refused = || ServiceError::Path(keeperd.to_path_buf());
    if !keeperd.is_absolute() {
        return Err(refused());
    }
    let text = keeperd.to_str().ok_or_else(refused)?;
    if text.chars().any(refused_in_exec) {
        return Err(refused());
    }
    let exec = format!("ExecStart=\"{}\" --service", text.replace('%', "%%"));
    let starts = unit
        .lines()
        .filter(|line| line.starts_with("ExecStart="))
        .count();
    if starts != 1 {
        return Err(ServiceError::NoExecStart);
    }
    let mut rendered = String::with_capacity(unit.len() + exec.len());
    for line in unit.lines() {
        if line.starts_with("ExecStart=") {
            rendered.push_str(&exec);
        } else {
            rendered.push_str(line);
        }
        rendered.push('\n');
    }
    Ok(rendered)
}

/// The user's configuration folder: `$XDG_CONFIG_HOME`, or `~/.config`.
pub fn config_base() -> Result<PathBuf, ServiceError> {
    config_base_from(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn config_base_from(
    config: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Result<PathBuf, ServiceError> {
    config
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            home.filter(|dir| dir.is_absolute())
                .map(|home| home.join(".config"))
        })
        .ok_or(ServiceError::NoConfigDir)
}

/// The user manager's unit directory under `base`: `<base>/systemd/user`.
pub fn unit_dir(base: &Path) -> PathBuf {
    base.join("systemd").join("user")
}

/// `keeperd` beside the executable `exe` (the running `keeper`).
pub fn beside(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(|dir| dir.join(KEEPERD))
}

/// Whether `path` itself is a symbolic link (not followed).
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Refuse when a directory below `base` on the way to `path` is a symbolic
/// link, or `path` itself is one: the write would land where something else
/// manages the unit. Directories not there yet are made as directories.
fn refuse_links(base: &Path, path: &Path) -> Result<(), ServiceError> {
    if let Some(below) = path.parent().and_then(|dir| dir.strip_prefix(base).ok()) {
        let mut at = base.to_path_buf();
        for part in below.components() {
            at.push(part);
            if is_link(&at) {
                return Err(ServiceError::Linked(at));
            }
        }
    }
    if is_link(path) {
        return Err(ServiceError::Linked(path.to_path_buf()));
    }
    Ok(())
}

/// How many temporary names [`write_atomically`] tries before it gives up.
const TEMP_TRIES: usize = 4;

/// Write `contents` to `path` whole or not at all (the pattern of
/// `keeper_wire_api::browser`'s manifests): refused through a linked
/// directory below `base` or over a linked unit; a 0644 file made beside it
/// exclusively, never through a link, named by `unique` and tried again
/// under a new name if one is taken; synced; checked again that `path` is
/// no link; then renamed over it.
fn write_atomically(
    base: &Path,
    path: &Path,
    contents: &str,
    unique: &mut dyn FnMut() -> String,
) -> Result<(), ServiceError> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Write as _;
    let io = |error| ServiceError::Io {
        path: path.to_path_buf(),
        error,
    };
    refuse_links(base, path)?;
    let dir = path.parent().ok_or_else(|| {
        io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no parent directory",
        ))
    })?;
    std::fs::create_dir_all(dir).map_err(io)?;
    // `create_dir_all` follows links: a link made meanwhile is refused here.
    refuse_links(base, path)?;
    let mode = Mode::from_raw_mode(0o644);
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut tries = 0;
    let (temporary, fd) = loop {
        let temporary = dir.join(format!(".{UNIT_NAME}.{}.tmp", unique()));
        match rustix::fs::open(&temporary, flags, mode) {
            Ok(fd) => break (temporary, fd),
            Err(rustix::io::Errno::EXIST) if tries + 1 < TEMP_TRIES => tries += 1,
            Err(error) => return Err(io(io::Error::from(error))),
        }
    };
    let written = (|| {
        // The umask may have narrowed it: a unit is world-readable.
        rustix::fs::fchmod(&fd, mode).map_err(|error| io(io::Error::from(error)))?;
        let mut file = std::fs::File::from(fd);
        file.write_all(contents.as_bytes()).map_err(io)?;
        file.sync_all().map_err(io)?;
        if is_link(path) {
            return Err(ServiceError::Linked(path.to_path_buf()));
        }
        std::fs::rename(&temporary, path).map_err(io)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Switch the service on (E03-REQ-06): the unit for `keeperd` written to
/// `<base>/systemd/user/keeperd.service`, then `daemon-reload`, a check
/// that systemd loaded it, and `enable`.
pub fn switch_on(
    systemctl: &dyn Systemctl,
    base: &Path,
    keeperd: &Path,
) -> Result<(), ServiceError> {
    switch_on_named(systemctl, base, keeperd, &mut || {
        ulid::Ulid::new().to_string()
    })
}

fn switch_on_named(
    systemctl: &dyn Systemctl,
    base: &Path,
    keeperd: &Path,
    unique: &mut dyn FnMut() -> String,
) -> Result<(), ServiceError> {
    if !keeperd.is_file() {
        return Err(ServiceError::Missing(keeperd.to_path_buf()));
    }
    let rendered = render(UNIT, keeperd)?;
    let path = unit_dir(base).join(UNIT_NAME);
    write_atomically(base, &path, &rendered, unique)?;
    checked(systemctl, &["daemon-reload"])?;
    let state = status(systemctl)?;
    if !state.installed {
        return Err(ServiceError::NotLoaded(state.load));
    }
    checked(systemctl, &["enable", UNIT_NAME])?;
    tracing::info!(target: "keeper::daemon", unit = %path.display(), "daemon.service enabled");
    Ok(())
}

/// Switch the service off (E03-REQ-07): `disable --now`, so it neither
/// starts at the next login nor runs now.
pub fn switch_off(systemctl: &dyn Systemctl) -> Result<(), ServiceError> {
    checked(systemctl, &["disable", "--now", UNIT_NAME])?;
    tracing::info!(target: "keeper::daemon", "daemon.service disabled");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const LOADED: &str = "LoadState=loaded\nUnitFileState=disabled\nActiveState=inactive\n";

    /// A user manager that records each call and answers from a script.
    struct Recording {
        calls: Mutex<Vec<String>>,
        /// `(args prefix, answer)`: the first whose prefix the call starts
        /// with answers; `show` otherwise answers [`LOADED`], anything else
        /// success with no output.
        answers: Vec<(&'static str, Output)>,
    }

    impl Default for Recording {
        fn default() -> Self {
            Self::answering(Vec::new())
        }
    }

    impl Recording {
        fn answering(answers: Vec<(&'static str, Output)>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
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

    impl Systemctl for Recording {
        fn run(&self, args: &[&str]) -> Result<Output, ServiceError> {
            let joined = args.join(" ");
            self.calls.lock().unwrap().push(joined.clone());
            Ok(self
                .answers
                .iter()
                .find(|(prefix, _)| joined.starts_with(prefix))
                .map_or_else(
                    || {
                        ok(if joined.starts_with("show") {
                            LOADED
                        } else {
                            ""
                        })
                    },
                    |(_, answer)| answer.clone(),
                ))
        }
    }

    fn failed(stderr: &str) -> Output {
        Output {
            success: false,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    const SHOW: &str = "show -p LoadState,UnitFileState,ActiveState keeperd.service";

    fn keeperd_in(dir: &Path) -> PathBuf {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let keeperd = bin.join(KEEPERD);
        std::fs::write(&keeperd, b"#!/bin/sh\n").unwrap();
        keeperd
    }

    fn exec_line(unit: &str) -> &str {
        unit.lines()
            .find(|line| line.starts_with("ExecStart="))
            .unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_shipped_unit_is_the_design() {
        for line in [
            "Type=notify",
            "NotifyAccess=main",
            "ExecStart=/usr/bin/keeperd --service",
            "Restart=on-failure",
            "RestartSec=2",
            "RestartPreventExitStatus=2 3",
            "StartLimitIntervalSec=60s",
            "StartLimitBurst=5",
            "KillMode=mixed",
            "KeyringMode=inherit",
            "PartOf=graphical-session.target",
            "After=graphical-session.target dbus.socket",
            "WantedBy=graphical-session.target",
        ] {
            assert!(UNIT.lines().any(|l| l == line), "{line}");
        }
        // The start limit belongs to [Unit]: under [Service] systemd ignores it.
        let unit_section = UNIT.split("[Service]").next().unwrap();
        assert!(unit_section.contains("StartLimitIntervalSec=60s"));
        assert!(unit_section.contains("StartLimitBurst=5"));
        assert!(
            !UNIT
                .lines()
                .filter(|line| !line.starts_with('#'))
                .any(|line| line.contains("wire.")),
            "the unit writes no wire switch (INV-6)"
        );
    }

    #[test]
    fn render_quotes_the_path_and_doubles_percent() {
        let unit = render(UNIT, Path::new("/opt/k 1/50%/keeperd")).unwrap();
        assert_eq!(
            exec_line(&unit),
            "ExecStart=\"/opt/k 1/50%%/keeperd\" --service"
        );
        assert_eq!(unit.lines().count(), UNIT.lines().count());
        assert!(unit.contains("Type=notify"));
    }

    /// Review HIGH 2: systemd refuses `'`, `*`, `?`, `[` in an executable
    /// path even quoted (`LoadState=bad-setting`); `]` is refused with them.
    #[test]
    fn render_refuses_what_a_unit_cannot_quote() {
        for path in [
            "/opt/k\"/keeperd",
            "/opt/k\\/keeperd",
            "/opt/k\n/keeperd",
            "/opt/k\t/keeperd",
            "/opt/$HOME/keeperd",
            "/opt/it's/keeperd",
            "/opt/k*/keeperd",
            "/opt/k?/keeperd",
            "/opt/k[1]/keeperd",
            "/opt/k]/keeperd",
            "relative/keeperd",
        ] {
            let refused = render(UNIT, Path::new(path));
            assert!(matches!(refused, Err(ServiceError::Path(_))), "{path:?}");
        }
        let message = render(UNIT, Path::new("/opt/k*/keeperd"))
            .unwrap_err()
            .to_string();
        assert!(message.contains("move keeper to a folder"), "{message}");
    }

    #[test]
    fn render_needs_one_exec_start() {
        assert!(matches!(
            render("[Service]\n", Path::new("/k/keeperd")),
            Err(ServiceError::NoExecStart)
        ));
        assert!(matches!(
            render("ExecStart=/a\nExecStart=/b\n", Path::new("/k/keeperd")),
            Err(ServiceError::NoExecStart)
        ));
    }

    #[test]
    fn config_base_prefers_xdg_config_home() {
        assert_eq!(
            config_base_from(Some("/x/cfg".into()), Some("/home/p".into())).unwrap(),
            PathBuf::from("/x/cfg")
        );
        assert_eq!(
            config_base_from(Some("relative".into()), Some("/home/p".into())).unwrap(),
            PathBuf::from("/home/p/.config")
        );
        assert_eq!(
            config_base_from(None, Some("/home/p".into())).unwrap(),
            PathBuf::from("/home/p/.config")
        );
        assert!(matches!(
            config_base_from(None, None),
            Err(ServiceError::NoConfigDir)
        ));
        assert_eq!(
            unit_dir(Path::new("/x/cfg")),
            PathBuf::from("/x/cfg/systemd/user")
        );
    }

    #[test]
    fn beside_names_keeperd_in_keepers_folder() {
        assert_eq!(
            beside(Path::new("/opt/k/bin/keeper")),
            Some(PathBuf::from("/opt/k/bin/keeperd"))
        );
    }

    /// E03-REQ-06: the unit written 0644 for the keeperd beside keeper, then
    /// `daemon-reload`, the load check, then `enable` — no `--now`.
    #[test]
    fn switch_on_writes_the_unit_then_reloads_checks_then_enables() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let base = root.path().join("config");
        let units = unit_dir(&base);
        let manager = Recording::default();
        switch_on(&manager, &base, &keeperd).unwrap();
        assert_eq!(
            manager.calls(),
            ["daemon-reload", SHOW, "enable keeperd.service"]
        );
        let written = std::fs::read_to_string(units.join(UNIT_NAME)).unwrap();
        assert_eq!(
            exec_line(&written),
            format!("ExecStart=\"{}\" --service", keeperd.display())
        );
        let mode = std::fs::metadata(units.join(UNIT_NAME))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        assert_eq!(names(&units), [UNIT_NAME]);

        // A second switch-on replaces the file in place.
        switch_on(&manager, &base, &keeperd).unwrap();
        assert_eq!(
            std::fs::read_to_string(units.join(UNIT_NAME)).unwrap(),
            written
        );
        assert_eq!(names(&units), [UNIT_NAME]);
    }

    /// Review HIGH 2: a unit systemd did not load is an error, and nothing
    /// is enabled.
    #[test]
    fn switch_on_refuses_a_unit_systemd_did_not_load() {
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let manager = Recording::answering(vec![(
            "show",
            ok("LoadState=bad-setting\nUnitFileState=\nActiveState=inactive\n"),
        )]);
        let error = switch_on(&manager, &root.path().join("config"), &keeperd).unwrap_err();
        assert!(matches!(&error, ServiceError::NotLoaded(state) if state == "bad-setting"));
        assert!(
            error.to_string().contains("LoadState=bad-setting"),
            "{error}"
        );
        assert_eq!(manager.calls(), ["daemon-reload", SHOW]);
    }

    #[test]
    fn switch_on_refuses_a_missing_keeperd_and_calls_nothing() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("config");
        let manager = Recording::default();
        let missing = root.path().join("bin").join(KEEPERD);
        let refused = switch_on(&manager, &base, &missing).unwrap_err();
        assert!(matches!(refused, ServiceError::Missing(_)));
        assert!(refused.to_string().contains("there is no keeperd at"));
        assert!(manager.calls().is_empty());
        assert!(!base.exists());
    }

    #[test]
    fn switch_on_surfaces_systemctls_stderr() {
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let manager = Recording::answering(vec![(
            "enable",
            failed("Failed to connect to bus: No medium found\n"),
        )]);
        let error = switch_on(&manager, &root.path().join("config"), &keeperd).unwrap_err();
        assert_eq!(
            error.to_string(),
            "systemctl --user enable keeperd.service failed: Failed to connect to bus: No medium found"
        );
    }

    /// Review HIGH 3: a unit that is a symbolic link (home-manager, a
    /// dotfiles checkout) is left as it is, and its target untouched.
    #[test]
    fn switch_on_leaves_a_linked_unit_alone() {
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let base = root.path().join("config");
        let units = unit_dir(&base);
        std::fs::create_dir_all(&units).unwrap();
        let managed = root.path().join("managed.service");
        std::fs::write(&managed, "managed elsewhere\n").unwrap();
        std::os::unix::fs::symlink(&managed, units.join(UNIT_NAME)).unwrap();
        let manager = Recording::default();
        let error = switch_on(&manager, &base, &keeperd).unwrap_err();
        assert!(matches!(error, ServiceError::Linked(_)), "{error}");
        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&managed).unwrap(),
            "managed elsewhere\n"
        );
        assert!(std::fs::symlink_metadata(units.join(UNIT_NAME))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(manager.calls().is_empty());
        assert_eq!(names(&units), [UNIT_NAME]);
    }

    /// Review HIGH 3: a linked directory below the configuration folder
    /// (`systemd` or `systemd/user`) is refused and nothing is written
    /// through it.
    #[test]
    fn switch_on_refuses_a_linked_directory_on_the_way() {
        for linked in ["systemd", "systemd/user"] {
            let root = tempfile::tempdir().unwrap();
            let keeperd = keeperd_in(root.path());
            let base = root.path().join("config");
            let elsewhere = root.path().join("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            let link = base.join(linked);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
            let manager = Recording::default();
            let error = switch_on(&manager, &base, &keeperd).unwrap_err();
            assert!(
                matches!(&error, ServiceError::Linked(at) if *at == link),
                "{linked}: {error}"
            );
            assert!(names(&elsewhere).is_empty(), "{linked}");
            assert!(manager.calls().is_empty());
        }
    }

    /// Review HIGH 3: a temporary name already taken (by anything, even a
    /// link) is never opened through: the next name is tried, and the
    /// taken one is untouched.
    #[test]
    fn a_taken_temporary_name_is_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let base = root.path().join("config");
        let units = unit_dir(&base);
        std::fs::create_dir_all(&units).unwrap();
        let target = root.path().join("target");
        std::os::unix::fs::symlink(&target, units.join(format!(".{UNIT_NAME}.taken.tmp"))).unwrap();
        let mut names_given = vec!["fresh".to_owned(), "taken".to_owned()];
        let manager = Recording::default();
        switch_on_named(&manager, &base, &keeperd, &mut || {
            names_given.pop().unwrap()
        })
        .unwrap();
        assert!(!target.exists(), "nothing was written through the link");
        assert_eq!(
            names(&units),
            [format!(".{UNIT_NAME}.taken.tmp"), UNIT_NAME.to_owned()]
        );

        // Every name taken: an error, the unit as it was.
        let before = std::fs::read_to_string(units.join(UNIT_NAME)).unwrap();
        let error =
            switch_on_named(&manager, &base, &keeperd, &mut || "taken".to_owned()).unwrap_err();
        assert!(matches!(error, ServiceError::Io { .. }), "{error}");
        assert_eq!(
            std::fs::read_to_string(units.join(UNIT_NAME)).unwrap(),
            before
        );
    }

    /// E03-REQ-07: `disable --now`, and its failure surfaced.
    #[test]
    fn switch_off_disables_now() {
        let manager = Recording::default();
        switch_off(&manager).unwrap();
        assert_eq!(manager.calls(), ["disable --now keeperd.service"]);

        let manager = Recording::answering(vec![("disable", failed("Access denied"))]);
        let error = switch_off(&manager).unwrap_err();
        assert!(
            error.to_string().ends_with("failed: Access denied"),
            "{error}"
        );
    }

    #[test]
    fn status_reads_the_three_states() {
        let show = |stdout: &str| Recording::answering(vec![("show", ok(stdout))]);
        let manager = show("LoadState=loaded\nUnitFileState=enabled\nActiveState=active\n");
        assert_eq!(
            status(&manager).unwrap(),
            ServiceState {
                load: "loaded".into(),
                installed: true,
                enabled: true,
                active: true
            }
        );
        assert_eq!(manager.calls(), [SHOW]);
        let absent = show("LoadState=not-found\nUnitFileState=\nActiveState=inactive\n");
        let state = status(&absent).unwrap();
        assert!(!state.installed && !state.enabled && !state.active);
        assert_eq!(state.load, "not-found");
        let bad = show("LoadState=bad-setting\nUnitFileState=enabled\nActiveState=inactive\n");
        let state = status(&bad).unwrap();
        assert!(!state.installed && state.enabled, "{state:?}");
        let broken = Recording::answering(vec![("show", failed("no bus"))]);
        assert!(matches!(status(&broken), Err(ServiceError::Failed { .. })));
    }

    /// The real user manager, only inside a VM
    /// (`KEEPER_TEST_SYSTEMD_USER=1`, with `KEEPER_TEST_KEEPERD` naming a
    /// built `keeperd`): switch on writes and enables without starting;
    /// a start serves; switch off disables and stops.
    #[test]
    fn the_real_user_manager() {
        if std::env::var_os("KEEPER_TEST_SYSTEMD_USER").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            return;
        }
        let keeperd = PathBuf::from(
            std::env::var_os("KEEPER_TEST_KEEPERD").expect("KEEPER_TEST_KEEPERD names keeperd"),
        );
        let manager = UserSystemctl;
        let base = config_base().unwrap();
        switch_on(&manager, &base, &keeperd).unwrap();
        let state = status(&manager).unwrap();
        assert!(state.installed && state.enabled, "{state:?}");
        assert!(!state.active, "switch-on does not start it: {state:?}");

        checked(&manager, &["start", UNIT_NAME]).unwrap();
        assert!(status(&manager).unwrap().active);

        switch_off(&manager).unwrap();
        let state = status(&manager).unwrap();
        assert!(!state.enabled && !state.active, "{state:?}");
    }
}
