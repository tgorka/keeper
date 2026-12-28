//! Settings › Background & dock › Background service (stories E03 S1 and
//! S2, KD/AD-12, KD/AD-13): whether keeper's background service, `keeperd`,
//! starts at login.
//!
//! - **Linux** (E03-REQ-06…08): on an install Nix did not make, the switch
//!   writes `keeperd`'s systemd user unit for the `keeperd` beside this
//!   `keeper` and enables it; off disables and stops it. Every rule about the
//!   unit lives in `keeper_daemon::service`. A Nix install reads the unit's
//!   state and refuses to change it: there the switch is the NixOS or
//!   home-manager option `programs.keeper.daemon.enable` (a unit written here
//!   would name one store generation's `keeperd`, gone at the next garbage
//!   collection).
//! - **macOS** (E03-REQ-10…12): the switch renders the bundle's agent for the
//!   `keeperd` beside this `keeper` (`Contents/MacOS/keeperd`), writes it to
//!   `~/Library/LaunchAgents/dev.tgorka.keeperd.plist` and bootstraps it into
//!   `gui/<uid>`; off boots it out and removes the file. Every rule about the
//!   agent lives in `keeper_daemon::launchd`.
//!
//! Elsewhere both commands answer `unsupported` and the row renders itself
//! away.

use keeper_core::vm::{IpcError, IpcErrorCode};
use serde::Serialize;
use ts_rs::TS;

/// What Settings shows for keeper's background service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
pub struct DaemonServiceVm {
    /// The service starts with the graphical session.
    pub on: bool,
    /// Who sets it when keeper may not ("Set by your system configuration"
    /// on a Nix install); `None` where the switch works.
    pub set_by: Option<String>,
    /// A sentence under the switch, when there is one to say.
    pub note: Option<String>,
}

/// The sentence a Nix install answers in place of a switch.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const SET_BY_SYSTEM: &str = "Set by your system configuration";

/// Under the switch while it is on and the service is not running yet.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const STARTS_AT_LOGIN: &str = "keeper's background service starts at your next login. \
     While it runs, keeper keeps answering on this computer while its window is closed.";
/// Under the switch while the service runs (KD/AD-16).
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const ANSWERS_CLOSED: &str = "keeper keeps answering on this computer while its window is closed.";
/// Under the switch while macOS keeps the agent from running (E03-REQ-12):
/// the person turned keeper off under Login Items › Allow in the Background.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const ALLOW_IN_LOGIN_ITEMS: &str = "macOS is not letting keeper's background service run. \
     Turn keeper on under System Settings › General › Login Items › Allow in the Background.";

fn failure(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
        account_id: None,
        retriable: false,
    }
}

/// Read the service's state.
#[tauri::command]
pub async fn daemon_service_get() -> Result<DaemonServiceVm, IpcError> {
    blocking(platform::get).await
}

/// Switch the service on or off; answers the state after the switch.
#[tauri::command]
pub async fn daemon_service_set(on: bool) -> Result<DaemonServiceVm, IpcError> {
    blocking(move || platform::set(on)).await
}

/// `systemctl` and `launchctl` wait on the service manager: never on the
/// main thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, IpcError> + Send + 'static,
) -> Result<T, IpcError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| failure(IpcErrorCode::Internal, error.to_string()))?
}

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use other as platform;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod other {
    use super::{failure, DaemonServiceVm, IpcError, IpcErrorCode};

    const UNSUPPORTED: &str = "keeper's background service has no switch on this system";

    pub fn get() -> Result<DaemonServiceVm, IpcError> {
        Err(failure(IpcErrorCode::Unsupported, UNSUPPORTED))
    }

    pub fn set(on: bool) -> Result<DaemonServiceVm, IpcError> {
        let _ = on;
        Err(failure(IpcErrorCode::Unsupported, UNSUPPORTED))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::Path;

    use keeper_daemon::service::{self, ServiceError, ServiceState, Systemctl, UserSystemctl};

    use super::{
        failure, DaemonServiceVm, IpcError, IpcErrorCode, ANSWERS_CLOSED, SET_BY_SYSTEM,
        STARTS_AT_LOGIN,
    };

    /// Under the disabled switch of a Nix install that has it off.
    const NIX_HOW: &str = "Turn it on with programs.keeper.daemon.enable in your NixOS or \
         home-manager configuration.";

    fn internal(error: &ServiceError) -> IpcError {
        failure(IpcErrorCode::Internal, error.to_string())
    }

    /// What Settings shows for `state` on this kind of install. On only
    /// when systemd loaded the unit: an enabled unit it refused
    /// (`LoadState=bad-setting`) never starts, and the note says so.
    pub(super) fn view(nix: bool, state: &ServiceState) -> DaemonServiceVm {
        // A Nix module enables the unit by linking it into the session
        // target's wants, which systemd may report as other than `enabled`:
        // a running unit there is on.
        let on = state.installed && (state.enabled || (nix && state.active));
        let broken = (!state.installed && !matches!(state.load.as_str(), "" | "not-found"))
            .then(|| ServiceError::NotLoaded(state.load.clone()).to_string());
        let note = match (nix, on, state.active) {
            _ if broken.is_some() => broken,
            (true, false, _) => Some(NIX_HOW.to_owned()),
            (_, true, true) => Some(ANSWERS_CLOSED.to_owned()),
            (false, true, false) => Some(STARTS_AT_LOGIN.to_owned()),
            _ => None,
        };
        DaemonServiceVm {
            on,
            set_by: nix.then(|| SET_BY_SYSTEM.to_owned()),
            note,
        }
    }

    pub(super) fn get_with(
        systemctl: &dyn Systemctl,
        nix: bool,
    ) -> Result<DaemonServiceVm, IpcError> {
        let state = service::status(systemctl).map_err(|error| internal(&error))?;
        Ok(view(nix, &state))
    }

    /// The switch, for the `keeper` at `exe` and the configuration folder
    /// `base` (the unit goes to `<base>/systemd/user`): refused on a Nix
    /// install.
    pub(super) fn set_with(
        systemctl: &dyn Systemctl,
        nix: bool,
        exe: &Path,
        base: &Path,
        on: bool,
    ) -> Result<DaemonServiceVm, IpcError> {
        if nix {
            return Err(failure(IpcErrorCode::Unsupported, SET_BY_SYSTEM));
        }
        if on {
            let keeperd = service::beside(exe)
                .ok_or_else(|| internal(&ServiceError::Missing(exe.to_path_buf())))?;
            service::switch_on(systemctl, base, &keeperd).map_err(|error| internal(&error))?;
        } else {
            service::switch_off(systemctl).map_err(|error| internal(&error))?;
        }
        get_with(systemctl, nix)
    }

    pub fn get() -> Result<DaemonServiceVm, IpcError> {
        get_with(&UserSystemctl, crate::desktop_facts::nix_install())
    }

    pub fn set(on: bool) -> Result<DaemonServiceVm, IpcError> {
        let nix = crate::desktop_facts::nix_install();
        if nix {
            return Err(failure(IpcErrorCode::Unsupported, SET_BY_SYSTEM));
        }
        let exe = std::env::current_exe().map_err(|error| {
            failure(
                IpcErrorCode::Internal,
                format!("keeper could not find its own executable: {error}"),
            )
        })?;
        let base = service::config_base().map_err(|error| internal(&error))?;
        set_with(&UserSystemctl, nix, &exe, &base, on)
    }
}

/// The switch over a per-user LaunchAgent (story E03 S2). A plain agent,
/// not `SMAppService`: with no Apple Developer Program membership keeper is
/// signed ad-hoc, and an `SMAppService` registration pins one build's
/// signature (`keeper_daemon::launchd`'s header).
#[cfg_attr(all(test, not(target_os = "macos")), allow(dead_code))]
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
mod macos {
    use std::path::Path;

    use keeper_daemon::launchd::{
        self, Agent, AgentState, Launchctl, LaunchdError, BUNDLE_ID, LABEL,
    };

    use super::{
        failure, DaemonServiceVm, IpcError, IpcErrorCode, ALLOW_IN_LOGIN_ITEMS, ANSWERS_CLOSED,
        STARTS_AT_LOGIN,
    };

    fn internal(error: &LaunchdError) -> IpcError {
        failure(IpcErrorCode::Internal, error.to_string())
    }

    /// What Settings shows for `state`: on while the agent is in place,
    /// because launchd loads it at the next login whether or not it holds it
    /// now (Neon review: an agent re-allowed under Login Items, or booted out
    /// by hand, is still on). When the person has it switched off under Login
    /// Items, the note says where to allow it (E03-REQ-12).
    pub(super) fn view(state: &AgentState) -> DaemonServiceVm {
        let on = state.installed;
        let note = if state.installed && state.disabled {
            Some(ALLOW_IN_LOGIN_ITEMS)
        } else if state.running {
            Some(ANSWERS_CLOSED)
        } else if on {
            Some(STARTS_AT_LOGIN)
        } else {
            None
        };
        DaemonServiceVm {
            on,
            set_by: None,
            note: note.map(str::to_owned),
        }
    }

    fn state(
        launchctl: &dyn Launchctl,
        uid: u32,
        agents_dir: &Path,
    ) -> Result<AgentState, IpcError> {
        let plist = launchd::plist_path(agents_dir, LABEL);
        launchd::status(launchctl, uid, LABEL, &plist).map_err(|error| internal(&error))
    }

    pub(super) fn get_with(
        launchctl: &dyn Launchctl,
        uid: u32,
        agents_dir: &Path,
    ) -> Result<DaemonServiceVm, IpcError> {
        Ok(view(&state(launchctl, uid, agents_dir)?))
    }

    /// The switch, for the `keeper` at `exe`: the agent for the `keeperd`
    /// beside it goes to `agents_dir`, its output to `log`.
    ///
    /// Straight after a bootstrap, `RunAtLoad`'s keeperd may still read
    /// `running` before it exits 3 on the embedded app's lock: when the job
    /// was not running before the switch-on, the answer does not take that
    /// for a running service (it starts at the next login).
    pub(super) fn set_with(
        launchctl: &dyn Launchctl,
        uid: u32,
        exe: &Path,
        agents_dir: &Path,
        log: &Path,
        on: bool,
    ) -> Result<DaemonServiceVm, IpcError> {
        if !on {
            launchd::switch_off(launchctl, uid, agents_dir, LABEL)
                .map_err(|error| internal(&error))?;
            return get_with(launchctl, uid, agents_dir);
        }
        let keeperd = launchd::beside(exe)
            .ok_or_else(|| internal(&LaunchdError::Missing(exe.to_path_buf())))?;
        let agent = Agent {
            label: LABEL,
            keeperd: &keeperd,
            log,
            bundle_id: BUNDLE_ID,
        };
        let before = state(launchctl, uid, agents_dir)?;
        launchd::switch_on(launchctl, uid, agents_dir, &agent).map_err(|error| internal(&error))?;
        let mut after = state(launchctl, uid, agents_dir)?;
        if !before.running {
            after.running = false;
        }
        Ok(view(&after))
    }

    #[cfg(target_os = "macos")]
    pub fn get() -> Result<DaemonServiceVm, IpcError> {
        let agents_dir = launchd::agents_dir().map_err(|error| internal(&error))?;
        get_with(
            &launchd::UserLaunchctl,
            keeper_wire_api::place::effective_uid(),
            &agents_dir,
        )
    }

    #[cfg(target_os = "macos")]
    pub fn set(on: bool) -> Result<DaemonServiceVm, IpcError> {
        let exe = std::env::current_exe().map_err(|error| {
            failure(
                IpcErrorCode::Internal,
                format!("keeper could not find its own executable: {error}"),
            )
        })?;
        let agents_dir = launchd::agents_dir().map_err(|error| internal(&error))?;
        let log = launchd::log_file().map_err(|error| internal(&error))?;
        set_with(
            &launchd::UserLaunchctl,
            keeper_wire_api::place::effective_uid(),
            &exe,
            &agents_dir,
            &log,
            on,
        )
    }
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use keeper_daemon::service::{Output, ServiceError, ServiceState, Systemctl};

    use super::linux::{set_with, view};
    use super::*;

    /// A user manager that records each call; `show` answers `shown`.
    struct Recording {
        calls: Mutex<Vec<String>>,
        shown: &'static str,
        fail: Option<&'static str>,
    }

    impl Recording {
        fn new(shown: &'static str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                shown,
                fail: None,
            }
        }
    }

    impl Systemctl for Recording {
        fn run(&self, args: &[&str]) -> Result<Output, ServiceError> {
            let joined = args.join(" ");
            self.calls.lock().unwrap().push(joined.clone());
            let failed = self.fail.is_some_and(|prefix| joined.starts_with(prefix));
            Ok(Output {
                success: !failed,
                stdout: if joined.starts_with("show") {
                    self.shown.to_owned()
                } else {
                    String::new()
                },
                stderr: if failed {
                    "Unit file is masked.".to_owned()
                } else {
                    String::new()
                },
            })
        }
    }

    const ENABLED: &str = "LoadState=loaded\nUnitFileState=enabled\nActiveState=inactive\n";

    fn keeper_beside_keeperd(dir: &Path) -> std::path::PathBuf {
        let bin = dir.join("opt k").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("keeperd"), b"").unwrap();
        bin.join("keeper")
    }

    /// E03-REQ-06: on writes the unit for the keeperd beside keeper,
    /// reloads, enables, and answers on with the next-login sentence.
    #[test]
    fn daemon_service_on_writes_the_unit_beside_keeper() {
        let root = tempfile::tempdir().unwrap();
        keeper_daemon::user_file::vouch_above_for_tests(root.path());
        let exe = keeper_beside_keeperd(root.path());
        let base = root.path().join("config");
        let manager = Recording::new(ENABLED);
        let vm = set_with(&manager, false, &exe, &base, true).unwrap();
        assert!(vm.on);
        assert_eq!(vm.set_by, None);
        assert!(vm.note.unwrap().contains("next login"));
        assert_eq!(
            *manager.calls.lock().unwrap(),
            [
                "daemon-reload",
                "show -p LoadState,UnitFileState,ActiveState keeperd.service",
                "enable keeperd.service",
                "show -p LoadState,UnitFileState,ActiveState keeperd.service"
            ]
        );
        let unit = std::fs::read_to_string(base.join("systemd/user/keeperd.service")).unwrap();
        // The unit names the real folder, also where the temporary one lies behind a link.
        let keeperd = exe.parent().unwrap().canonicalize().unwrap();
        let keeperd = keeperd.join("keeperd");
        assert!(
            unit.contains(&format!("ExecStart=\"{}\" --service", keeperd.display())),
            "{unit}"
        );
    }

    /// E03-REQ-06: no keeperd beside keeper: refused with a sentence, and
    /// systemctl is never called.
    #[test]
    fn daemon_service_on_without_keeperd_is_refused() {
        let root = tempfile::tempdir().unwrap();
        keeper_daemon::user_file::vouch_above_for_tests(root.path());
        let manager = Recording::new(ENABLED);
        let error = set_with(
            &manager,
            false,
            &root.path().join("keeper"),
            &root.path().join("units"),
            true,
        )
        .unwrap_err();
        assert!(
            error.message.contains("there is no keeperd at"),
            "{}",
            error.message
        );
        assert!(manager.calls.lock().unwrap().is_empty());
    }

    /// E03-REQ-07: off is `disable --now`; a failure carries systemctl's
    /// stderr.
    #[test]
    fn daemon_service_off_disables_now_and_surfaces_failure() {
        let root = tempfile::tempdir().unwrap();
        keeper_daemon::user_file::vouch_above_for_tests(root.path());
        let manager =
            Recording::new("LoadState=loaded\nUnitFileState=disabled\nActiveState=inactive\n");
        let vm = set_with(
            &manager,
            false,
            &root.path().join("keeper"),
            root.path(),
            false,
        )
        .unwrap();
        assert!(!vm.on);
        assert_eq!(vm.note, None);
        assert_eq!(
            manager.calls.lock().unwrap()[0],
            "disable --now keeperd.service"
        );

        let mut failing = Recording::new(ENABLED);
        failing.fail = Some("disable");
        let error = set_with(
            &failing,
            false,
            &root.path().join("keeper"),
            root.path(),
            false,
        )
        .unwrap_err();
        assert!(
            error.message.contains("Unit file is masked."),
            "{}",
            error.message
        );
    }

    /// E03-REQ-08: a Nix install reads the state and refuses a change.
    #[test]
    fn daemon_service_nix_reads_and_refuses_set() {
        let root = tempfile::tempdir().unwrap();
        keeper_daemon::user_file::vouch_above_for_tests(root.path());
        let manager = Recording::new(ENABLED);
        let error = set_with(
            &manager,
            true,
            &root.path().join("keeper"),
            root.path(),
            true,
        )
        .unwrap_err();
        assert_eq!(error.message, SET_BY_SYSTEM);
        assert!(manager.calls.lock().unwrap().is_empty());

        let on = view(
            true,
            &ServiceState {
                load: "loaded".into(),
                installed: true,
                enabled: false,
                active: true,
            },
        );
        assert!(on.on);
        assert_eq!(on.set_by.as_deref(), Some(SET_BY_SYSTEM));
        let off = view(true, &ServiceState::default());
        assert!(!off.on);
        assert!(off.note.unwrap().contains("programs.keeper.daemon.enable"));
    }

    #[test]
    fn daemon_service_view_says_it_answers_while_running() {
        let running = view(
            false,
            &ServiceState {
                load: "loaded".into(),
                installed: true,
                enabled: true,
                active: true,
            },
        );
        assert!(running.note.unwrap().contains("while its window is closed"));
        assert_eq!(view(false, &ServiceState::default()).note, None);
    }

    /// Review HIGH 2: an enabled unit systemd refused (`bad-setting`) is
    /// off, and the note names the load state.
    #[test]
    fn daemon_service_view_is_off_for_a_unit_systemd_refused() {
        let refused = view(
            false,
            &ServiceState {
                load: "bad-setting".into(),
                installed: false,
                enabled: true,
                active: false,
            },
        );
        assert!(!refused.on);
        assert!(
            refused
                .note
                .as_deref()
                .unwrap()
                .contains("LoadState=bad-setting"),
            "{refused:?}"
        );
    }
}

/// The macOS switch's rules, over a recorded `launchctl`: they run on Linux
/// too (the module is compiled for its tests there).
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests_macos {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use keeper_daemon::launchd::{AgentState, Launchctl, LaunchdError, Output};

    use super::macos::{set_with, view};
    use super::*;

    /// A launchd that records each call; `print gui/…` answers `printed`
    /// (`None`: not loaded), `print-disabled` lists the label when
    /// `disabled`.
    struct Recording {
        calls: Mutex<Vec<String>>,
        printed: Option<&'static str>,
        /// What `print` answers once a `bootstrap` ran (`None`: as before).
        after_bootstrap: Option<&'static str>,
        disabled: bool,
        bootstrap_fails: bool,
    }

    impl Recording {
        fn new(printed: Option<&'static str>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                printed,
                after_bootstrap: None,
                disabled: false,
                bootstrap_fails: false,
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Launchctl for Recording {
        fn run(&self, args: &[&str]) -> Result<Output, LaunchdError> {
            let joined = args.join(" ");
            self.calls.lock().unwrap().push(joined.clone());
            let answer = |success: bool, stdout: &str, stderr: &str| Output {
                success,
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
            };
            Ok(if joined.starts_with("print-disabled") {
                answer(
                    true,
                    if self.disabled {
                        "\t\"dev.tgorka.keeperd\" => disabled\n"
                    } else {
                        ""
                    },
                    "",
                )
            } else if joined.starts_with("print ") {
                // launchd lets a booted-out job go.
                let calls = self.calls.lock().unwrap();
                let booted = calls.iter().any(|call| call.starts_with("bootout"));
                let bootstrapped = calls.iter().any(|call| call.starts_with("bootstrap"));
                drop(calls);
                let printed = match self.after_bootstrap {
                    Some(after) if bootstrapped => Some(after),
                    _ => self.printed,
                };
                match printed.filter(|_| !booted) {
                    Some(printed) => answer(true, printed, ""),
                    None => answer(false, "", "Could not find service"),
                }
            } else if joined.starts_with("bootstrap") && self.bootstrap_fails {
                answer(false, "", "Bootstrap failed: 5: Input/output error")
            } else {
                answer(true, "", "")
            })
        }
    }

    const EXITED_3: &str = "\tstate = not running\n\tlast exit code = 3\n";

    struct Mac {
        _root: tempfile::TempDir,
        exe: PathBuf,
        agents: PathBuf,
        log: PathBuf,
    }

    fn mac() -> Mac {
        let root = tempfile::tempdir().unwrap();
        keeper_daemon::user_file::vouch_above_for_tests(root.path());
        let bin = root
            .path()
            .join("A b & c")
            .join("keeper.app/Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("keeperd"), b"").unwrap();
        Mac {
            exe: bin.join("keeper"),
            agents: root.path().join("Library/LaunchAgents"),
            log: root.path().join("Library/Logs/keeper/keeperd.log"),
            _root: root,
        }
    }

    fn plist(mac: &Mac) -> PathBuf {
        mac.agents.join("dev.tgorka.keeperd.plist")
    }

    /// E03-REQ-10: on writes the agent for the keeperd beside keeper,
    /// bootstraps it, and (keeperd exited 3: the app holds the lock) answers
    /// on with the next-login sentence.
    #[test]
    fn daemon_service_macos_on_writes_the_agent_beside_keeper() {
        let mac = mac();
        let launchd = Recording::new(None);
        // This fake answers "not loaded" throughout; the view of the loaded
        // job (keeperd exited 3) is read below.
        set_with(&launchd, 501, &mac.exe, &mac.agents, &mac.log, true).unwrap();
        let calls = launchd.calls();
        // The state before the switch, the switch's own reading, then the
        // bootstrap.
        assert_eq!(
            calls[..5],
            [
                "print gui/501/dev.tgorka.keeperd".to_owned(),
                "print-disabled gui/501".to_owned(),
                "print gui/501/dev.tgorka.keeperd".to_owned(),
                "print-disabled gui/501".to_owned(),
                format!("bootstrap gui/501 {}", plist(&mac).display()),
            ]
        );
        assert!(written_bundle_is_keepers(&mac));
        let written = std::fs::read_to_string(plist(&mac)).unwrap();
        assert!(
            written.contains("A b &amp; c/keeper.app/Contents/MacOS/keeperd</string>"),
            "{written}"
        );
        let loaded = Recording::new(Some(EXITED_3));
        let vm = super::macos::get_with(&loaded, 501, &mac.agents).unwrap();
        assert!(vm.on);
        assert_eq!(vm.set_by, None);
        assert_eq!(vm.note.as_deref(), Some(STARTS_AT_LOGIN));
    }

    fn written_bundle_is_keepers(mac: &Mac) -> bool {
        std::fs::read_to_string(plist(mac)).unwrap().contains(
            "<key>AssociatedBundleIdentifiers</key>\n\t<string>dev.tgorka.keeper</string>",
        )
    }

    const RUNNING: &str = "\tstate = running\n\tpid = 4242\n\tlast exit code = (never exited)\n";

    /// Straight after the bootstrap `RunAtLoad`'s keeperd may still read
    /// running before it exits 3 on the embedded app's lock: the answer is
    /// the next-login sentence, not "keeps answering".
    #[test]
    fn daemon_service_macos_on_right_after_bootstrap_says_next_login() {
        let mac = mac();
        let mut launchd = Recording::new(None);
        launchd.after_bootstrap = Some(RUNNING);
        let vm = set_with(&launchd, 501, &mac.exe, &mac.agents, &mac.log, true).unwrap();
        assert!(launchd
            .calls()
            .iter()
            .any(|call| call.starts_with("bootstrap")));
        assert!(vm.on);
        assert_eq!(vm.note.as_deref(), Some(STARTS_AT_LOGIN));

        // A job that already ran before the switch still reads running.
        let mut launchd = Recording::new(Some(RUNNING));
        launchd.after_bootstrap = Some(RUNNING);
        let vm = set_with(&launchd, 501, &mac.exe, &mac.agents, &mac.log, true).unwrap();
        assert_eq!(vm.note.as_deref(), Some(ANSWERS_CLOSED));
    }

    #[test]
    fn daemon_service_macos_on_without_keeperd_is_refused() {
        let mac = mac();
        std::fs::remove_file(mac.exe.with_file_name("keeperd")).unwrap();
        let launchd = Recording::new(None);
        let error = set_with(&launchd, 501, &mac.exe, &mac.agents, &mac.log, true).unwrap_err();
        assert!(
            error.message.contains("there is no keeperd at"),
            "{}",
            error.message
        );
        // Only the state was read: nothing written, nothing bootstrapped.
        assert!(launchd.calls().iter().all(|call| call.starts_with("print")));
        assert!(!plist(&mac).exists());
    }

    #[test]
    fn daemon_service_macos_a_failed_bootstrap_carries_its_stderr() {
        let mac = mac();
        let mut launchd = Recording::new(None);
        launchd.bootstrap_fails = true;
        let error = set_with(&launchd, 501, &mac.exe, &mac.agents, &mac.log, true).unwrap_err();
        assert!(
            error.message.contains("Bootstrap failed: 5"),
            "{}",
            error.message
        );
        assert!(!plist(&mac).exists());
    }

    /// E03-REQ-11: off boots the job out and removes the agent.
    #[test]
    fn daemon_service_macos_off_boots_out_and_removes() {
        let mac = mac();
        std::fs::create_dir_all(&mac.agents).unwrap();
        std::fs::write(plist(&mac), "x").unwrap();
        let launchd = Recording::new(Some(EXITED_3));
        let vm = set_with(&launchd, 501, &mac.exe, &mac.agents, &mac.log, false).unwrap();
        assert_eq!(
            launchd.calls()[..2],
            [
                "print gui/501/dev.tgorka.keeperd",
                "bootout gui/501/dev.tgorka.keeperd"
            ]
        );
        assert!(!plist(&mac).exists());
        assert!(!vm.on);
        assert_eq!(vm.note, None);
    }

    /// E03-REQ-12: an agent the person has not allowed reads on, and the
    /// note names System Settings › General › Login Items.
    #[test]
    fn daemon_service_macos_view_names_login_items_when_not_allowed() {
        let state = AgentState {
            installed: true,
            disabled: true,
            ..AgentState::default()
        };
        let vm = view(&state);
        assert!(vm.on);
        let note = vm.note.unwrap();
        assert!(
            note.contains("System Settings › General › Login Items"),
            "{note}"
        );
        assert_eq!(note, ALLOW_IN_LOGIN_ITEMS);
    }

    #[test]
    fn daemon_service_macos_view_reads_the_states() {
        let running = view(&AgentState {
            installed: true,
            loaded: true,
            running: true,
            pid: Some(7),
            ..AgentState::default()
        });
        assert!(running.on);
        assert_eq!(running.note.as_deref(), Some(ANSWERS_CLOSED));
        let off = view(&AgentState::default());
        assert!(!off.on);
        assert_eq!(off.note, None);
        // Loaded with no plist (removed by hand): off; launchd forgets it at
        // the next login.
        let stray = view(&AgentState {
            loaded: true,
            ..AgentState::default()
        });
        assert!(!stray.on);
        // In place, not held now and not refused (re-allowed under Login
        // Items, or booted out by hand): on, and it starts at the next login,
        // so the person can switch it off from here.
        let unloaded = view(&AgentState {
            installed: true,
            ..AgentState::default()
        });
        assert!(unloaded.on);
        assert_eq!(unloaded.note.as_deref(), Some(STARTS_AT_LOGIN));
    }
}
