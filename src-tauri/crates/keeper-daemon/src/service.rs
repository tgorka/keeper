//! keeper's background service as a systemd user unit (KD/AD-12, story E03
//! S1; E03-REQ-06, E03-REQ-07), on a Linux install Nix did not make: the one
//! unit file (`deploy/linux/keeperd.service`, [`UNIT`]) rendered for the
//! `keeperd` beside the running `keeper`, written under
//! `~/.config/systemd/user`, and the person's switch over `systemctl --user`.
//!
//! - **On** ([`switch_on`]): write the unit atomically, `daemon-reload`, then
//!   `enable`. Not `--now`: in embedded mode the app holds `keeper.lock`, so
//!   a started `keeperd` would exit 3 and leave the unit `failed`. It starts
//!   at the next login (or when D2.3's launcher asks the service manager).
//! - **Off** ([`switch_off`]): `disable --now`.
//! - **State** ([`status`]): `show -p LoadState,UnitFileState,ActiveState`.
//!
//! Every `systemctl` call goes through [`Systemctl`], so the unit tests
//! record the calls instead of touching the host's user manager; the real
//! one runs only inside a VM (`KEEPER_TEST_SYSTEMD_USER=1`).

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
    /// not UTF-8, or holding `"`, `\`, `$` or a control character.
    Path(PathBuf),
    /// No `keeperd` beside the running `keeper`.
    Missing(PathBuf),
    /// The unit names no single `ExecStart=` line.
    NoExecStart,
    /// Neither `$XDG_CONFIG_HOME` nor `$HOME` names a directory.
    NoConfigDir,
    /// The unit file could not be written.
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
    /// `systemctl` could not be run at all.
    Spawn(std::io::Error),
    /// `systemctl --user <args>` failed, saying `stderr`.
    Failed { args: String, stderr: String },
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(
                f,
                "keeper's background service cannot be started from {}: move keeper to a folder \
                 whose path has no quote, backslash, dollar sign or control character",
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
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServiceState {
    /// The manager knows the unit (`LoadState=loaded`).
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
            Some(("LoadState", value)) => state.installed = value == "loaded",
            Some(("UnitFileState", value)) => {
                state.enabled = matches!(value, "enabled" | "enabled-runtime");
            }
            Some(("ActiveState", value)) => state.active = value == "active",
            _ => {}
        }
    }
    Ok(state)
}

/// `unit` with its one `ExecStart=` line starting `keeperd --service`:
/// the path quoted, each `%` written `%%` (a unit's specifier sign). A path
/// that is not absolute or UTF-8, or holds `"`, `\`, `$` or a control
/// character, is refused rather than escaped.
pub fn render(unit: &str, keeperd: &Path) -> Result<String, ServiceError> {
    let refused = || ServiceError::Path(keeperd.to_path_buf());
    if !keeperd.is_absolute() {
        return Err(refused());
    }
    let text = keeperd.to_str().ok_or_else(refused)?;
    if text
        .chars()
        .any(|c| matches!(c, '"' | '\\' | '$') || c.is_control())
    {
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

/// The user manager's unit directory: `$XDG_CONFIG_HOME/systemd/user`, or
/// `~/.config/systemd/user`.
pub fn unit_dir() -> Result<PathBuf, ServiceError> {
    unit_dir_from(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn unit_dir_from(config: Option<PathBuf>, home: Option<PathBuf>) -> Result<PathBuf, ServiceError> {
    let base = config
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            home.filter(|dir| dir.is_absolute())
                .map(|home| home.join(".config"))
        })
        .ok_or(ServiceError::NoConfigDir)?;
    Ok(base.join("systemd").join("user"))
}

/// `keeperd` beside the executable `exe` (the running `keeper`).
pub fn beside(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(|dir| dir.join(KEEPERD))
}

/// Write `contents` to `path` atomically: a temporary file beside it, then
/// a rename over it.
fn write_atomically(path: &Path, contents: &str) -> Result<(), ServiceError> {
    use std::io::Write as _;
    let io = |error| ServiceError::Io {
        path: path.to_path_buf(),
        error,
    };
    let dir = path.parent().ok_or_else(|| {
        io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no parent directory",
        ))
    })?;
    std::fs::create_dir_all(dir).map_err(io)?;
    let temporary = dir.join(format!(".{UNIT_NAME}.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(contents.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(io(error));
    }
    Ok(())
}

/// Switch the service on (E03-REQ-06): the unit for `keeperd` written to
/// `<unit_dir>/keeperd.service`, then `daemon-reload` and `enable`.
pub fn switch_on(
    systemctl: &dyn Systemctl,
    unit_dir: &Path,
    keeperd: &Path,
) -> Result<(), ServiceError> {
    if !keeperd.is_file() {
        return Err(ServiceError::Missing(keeperd.to_path_buf()));
    }
    let rendered = render(UNIT, keeperd)?;
    write_atomically(&unit_dir.join(UNIT_NAME), &rendered)?;
    checked(systemctl, &["daemon-reload"])?;
    checked(systemctl, &["enable", UNIT_NAME])?;
    tracing::info!(target: "keeper::daemon", unit = %unit_dir.join(UNIT_NAME).display(), "daemon.service enabled");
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

    /// A user manager that records each call and answers from a script.
    #[derive(Default)]
    struct Recording {
        calls: Mutex<Vec<String>>,
        /// `(args prefix, answer)`: the first whose prefix the call starts
        /// with answers; otherwise success with no output.
        answers: Vec<(&'static str, Output)>,
    }

    impl Recording {
        fn answering(answers: Vec<(&'static str, Output)>) -> Self {
            Self {
                answers,
                ..Self::default()
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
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
                    || Output {
                        success: true,
                        stdout: String::new(),
                        stderr: String::new(),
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

    #[test]
    fn the_shipped_unit_is_the_design() {
        for line in [
            "Type=notify",
            "NotifyAccess=main",
            "ExecStart=/usr/bin/keeperd --service",
            "Restart=on-failure",
            "RestartPreventExitStatus=2 3",
            "KillMode=mixed",
            "PartOf=graphical-session.target",
            "After=graphical-session.target dbus.socket",
            "WantedBy=graphical-session.target",
        ] {
            assert!(UNIT.lines().any(|l| l == line), "{line}");
        }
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

    #[test]
    fn render_refuses_what_a_unit_cannot_quote() {
        for path in [
            "/opt/k\"/keeperd",
            "/opt/k\\/keeperd",
            "/opt/k\n/keeperd",
            "/opt/k\t/keeperd",
            "/opt/$HOME/keeperd",
            "relative/keeperd",
        ] {
            assert!(
                matches!(render(UNIT, Path::new(path)), Err(ServiceError::Path(_))),
                "{path:?}"
            );
        }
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
    fn unit_dir_prefers_xdg_config_home() {
        assert_eq!(
            unit_dir_from(Some("/x/cfg".into()), Some("/home/p".into())).unwrap(),
            PathBuf::from("/x/cfg/systemd/user")
        );
        assert_eq!(
            unit_dir_from(Some("relative".into()), Some("/home/p".into())).unwrap(),
            PathBuf::from("/home/p/.config/systemd/user")
        );
        assert_eq!(
            unit_dir_from(None, Some("/home/p".into())).unwrap(),
            PathBuf::from("/home/p/.config/systemd/user")
        );
        assert!(matches!(
            unit_dir_from(None, None),
            Err(ServiceError::NoConfigDir)
        ));
    }

    #[test]
    fn beside_names_keeperd_in_keepers_folder() {
        assert_eq!(
            beside(Path::new("/opt/k/bin/keeper")),
            Some(PathBuf::from("/opt/k/bin/keeperd"))
        );
    }

    /// E03-REQ-06: the unit written for the keeperd beside keeper, then
    /// `daemon-reload`, then `enable` — no `--now`.
    #[test]
    fn switch_on_writes_the_unit_then_reloads_then_enables() {
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let units = root.path().join("config/systemd/user");
        let manager = Recording::default();
        switch_on(&manager, &units, &keeperd).unwrap();
        assert_eq!(manager.calls(), ["daemon-reload", "enable keeperd.service"]);
        let written = std::fs::read_to_string(units.join(UNIT_NAME)).unwrap();
        assert_eq!(
            exec_line(&written),
            format!("ExecStart=\"{}\" --service", keeperd.display())
        );
        let leftovers: Vec<_> = std::fs::read_dir(&units)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, [std::ffi::OsString::from(UNIT_NAME)]);

        // A second switch-on replaces the file in place.
        switch_on(&manager, &units, &keeperd).unwrap();
        assert_eq!(
            std::fs::read_to_string(units.join(UNIT_NAME)).unwrap(),
            written
        );
    }

    #[test]
    fn switch_on_refuses_a_missing_keeperd_and_calls_nothing() {
        let root = tempfile::tempdir().unwrap();
        let units = root.path().join("units");
        let manager = Recording::default();
        let missing = root.path().join("bin").join(KEEPERD);
        let refused = switch_on(&manager, &units, &missing).unwrap_err();
        assert!(matches!(refused, ServiceError::Missing(_)));
        assert!(refused.to_string().contains("there is no keeperd at"));
        assert!(manager.calls().is_empty());
        assert!(!units.exists());
    }

    #[test]
    fn switch_on_surfaces_systemctls_stderr() {
        let root = tempfile::tempdir().unwrap();
        let keeperd = keeperd_in(root.path());
        let manager = Recording::answering(vec![(
            "enable",
            failed("Failed to connect to bus: No medium found\n"),
        )]);
        let error = switch_on(&manager, &root.path().join("units"), &keeperd).unwrap_err();
        assert_eq!(
            error.to_string(),
            "systemctl --user enable keeperd.service failed: Failed to connect to bus: No medium found"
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
        let show = |stdout: &str| {
            Recording::answering(vec![(
                "show",
                Output {
                    success: true,
                    stdout: stdout.to_owned(),
                    stderr: String::new(),
                },
            )])
        };
        let manager = show("LoadState=loaded\nUnitFileState=enabled\nActiveState=active\n");
        assert_eq!(
            status(&manager).unwrap(),
            ServiceState {
                installed: true,
                enabled: true,
                active: true
            }
        );
        assert_eq!(
            manager.calls(),
            ["show -p LoadState,UnitFileState,ActiveState keeperd.service"]
        );
        let absent = show("LoadState=not-found\nUnitFileState=\nActiveState=inactive\n");
        assert_eq!(status(&absent).unwrap(), ServiceState::default());
        let disabled = show("LoadState=loaded\nUnitFileState=disabled\nActiveState=failed\n");
        assert_eq!(
            status(&disabled).unwrap(),
            ServiceState {
                installed: true,
                enabled: false,
                active: false
            }
        );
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
        let units = unit_dir().unwrap();
        switch_on(&manager, &units, &keeperd).unwrap();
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
