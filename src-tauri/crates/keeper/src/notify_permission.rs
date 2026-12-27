//! When keeper asks the person whether it may notify them.
//!
//! A computer asks at start, as it always did. A phone and a tablet ask when there is somebody to hear
//! from: at the first start with an account, or as one comes, by signing in, by adding a Matrix account or
//! by pairing; and at the latest when there is something to say. Asked over the very first screen the question has no reason a person could see, and iOS
//! puts it once: a no there is final but for the system's Settings.

use std::sync::atomic::{AtomicBool, Ordering};

use keeper_core::platform::Platform;
use tauri::AppHandle;

/// Whether this process asked already: every way an account comes may say so, more than once.
static ASKED: AtomicBool = AtomicBool::new(false);

/// Who may be heard from on this device.
#[derive(Clone, Copy, Default)]
struct Here {
    matrix: bool,
    signed_in: bool,
    paired: bool,
}

impl Here {
    /// Read from the device alone. Blocking: the keychain, which on Android answers on the activity's thread.
    fn read(platform: &dyn Platform) -> Self {
        crate::install_settings_layers(platform);
        Self {
            matrix: platform
                .data_dir()
                .and_then(|dir| keeper_core::registry::list_accounts(&dir))
                .is_ok_and(|accounts| !accounts.is_empty()),
            signed_in: crate::account_ipc::signed_in(),
            paired: keeper_hq_client::paired_here(platform),
        }
    }

    const fn somebody(self) -> bool {
        self.matrix || self.signed_in || self.paired
    }
}

/// keeper starts: a computer asks, and a phone when somebody is here.
pub fn at_start(app: &AppHandle) {
    if cfg!(mobile) {
        look();
    } else {
        ask(app);
    }
}

/// A phone asks if there is somebody to hear from by now; read off the calling thread.
pub fn look() {
    use tauri::Manager;
    let Some(app) = crate::ipc::notify_app().filter(|_| cfg!(mobile)) else {
        return;
    };
    std::thread::spawn(move || {
        let platform = std::sync::Arc::clone(&app.state::<crate::ipc::AppState>().platform);
        if Here::read(platform.as_ref()).somebody() {
            ask(app);
        }
    });
}

/// An account is on this device now, or something is to be said. Before keeper has started it does nothing:
/// [`at_start`] sees the account.
pub fn needed() {
    if let Some(app) = crate::ipc::notify_app() {
        ask(app);
    }
}

/// Reads the permission and asks for it, off the calling thread and once in a process.
///
/// On iOS both calls round-trip through `run_mobile_plugin`, which parks the
/// calling thread on a channel until the Swift side responds — and
/// `request_permission()` only responds once the user answers the OS
/// permission dialog. Run inline in setup (the UIKit main thread) it starved the
/// main run loop, so the WKWebView custom-protocol handler could never serve
/// index.html: the app sat on a white screen until the dialog was answered.
/// Best effort: a failure only means the OS drops notifications.
fn ask(app: &AppHandle) {
    use tauri_plugin_notification::{NotificationExt, PermissionState};
    if ASKED.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        let notifier = handle.notification();
        match notifier.permission_state() {
            Ok(PermissionState::Granted) => {}
            Ok(_) => {
                if let Err(e) = notifier.request_permission() {
                    tracing::warn!(error = %e, "could not request notification permission");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not read notification permission state");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_one_way_to_be_here_is_enough_and_none_is_nobody() {
        let nobody = Here::default();
        assert!(!nobody.somebody());
        for one in [
            Here {
                matrix: true,
                ..nobody
            },
            Here {
                signed_in: true,
                ..nobody
            },
            Here {
                paired: true,
                ..nobody
            },
        ] {
            assert!(one.somebody());
        }
    }

    #[test]
    fn an_account_before_keeper_started_asks_nothing() {
        needed();
        assert!(!ASKED.load(Ordering::SeqCst));
    }
}
