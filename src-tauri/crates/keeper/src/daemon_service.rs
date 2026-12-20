//! Settings › Background & dock › Background service (story E03 S1,
//! KD/AD-12, KD/AD-13; E03-REQ-06, E03-REQ-07, E03-REQ-08): on a Linux
//! install Nix did not make, the switch writes `keeperd`'s systemd user unit
//! for the `keeperd` beside this `keeper` and enables it; off disables and
//! stops it. Every rule about the unit lives in `keeper_daemon::service`.
//!
//! A Nix install reads the unit's state and refuses to change it: there the
//! switch is the NixOS or home-manager option `programs.keeper.daemon.enable`
//! (a unit written here would name one store generation's `keeperd`, gone at
//! the next garbage collection). Off Linux both commands answer
//! `unsupported` and the row renders itself away (macOS's LaunchAgent is
//! story E03 S2's).

use keeper_core::vm::{IpcError, IpcErrorCode};
use serde::Serialize;
use ts_rs::TS;

/// What Settings shows for keeper's background service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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
    blocking(linux::get).await
}

/// Switch the service on or off; answers the state after the switch.
#[tauri::command]
pub async fn daemon_service_set(on: bool) -> Result<DaemonServiceVm, IpcError> {
    blocking(move || linux::set(on)).await
}

/// `systemctl` waits on the user manager: never on the main thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, IpcError> + Send + 'static,
) -> Result<T, IpcError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| failure(IpcErrorCode::Internal, error.to_string()))?
}

#[cfg(not(target_os = "linux"))]
mod linux {
    use super::{failure, DaemonServiceVm, IpcError, IpcErrorCode};

    const UNSUPPORTED: &str = "keeper's background service has no switch on this system yet";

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

    use super::{failure, DaemonServiceVm, IpcError, IpcErrorCode, SET_BY_SYSTEM};

    /// Under the switch while it is on and the service is not running yet.
    const STARTS_AT_LOGIN: &str = "keeper's background service starts at your next login. \
         While it runs, keeper keeps answering on this computer while its window is closed.";
    /// Under the switch while the service runs (KD/AD-16).
    const ANSWERS_CLOSED: &str =
        "keeper keeps answering on this computer while its window is closed.";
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
        let keeperd = exe.parent().unwrap().join("keeperd");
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
