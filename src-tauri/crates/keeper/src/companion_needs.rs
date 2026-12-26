//! An agent that needs the person says so (AA A4-REQ-01, A4-REQ-02): keeper's
//! own side of [`keeper_companion_host::companion_notices`], which decides
//! what is told and when.
//!
//! - Who waits comes of `companion.needs`, which no webview may ask.
//! - A press goes to keeper's page, which opens the conversation where the
//!   person's conversations open ([`NEED_PRESSED_EVENT`]): there, or in the
//!   companion's own window. keeper's window comes forward only when the page
//!   says it is there ([`companion_forward`]).
//! - macOS shows the notice as keeper's others and hears no press of it: one
//!   brings keeper forward, and the companion's count says who waits.
//!
//! Nothing here answers an agent.

use keeper_core::vm::IpcError;
use tauri::State;

use crate::core_ipc::CoreError;
use crate::ipc::{to_ipc_error, AppState};

/// The person's setting, "Tell me when an agent needs me": on until they
/// switch it off.
const TELL_KEY: &str = "companion.tell_needs";

/// Whether the person wants to be told.
fn tell(data_dir: &std::path::Path) -> Result<bool, keeper_core::error::CoreError> {
    let kept = keeper_core::registry::get_setting(data_dir, TELL_KEY)?;
    Ok(kept.as_deref() != Some("0"))
}

/// Whether keeper tells the person when an agent needs them.
#[tauri::command]
pub fn companion_tell_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    tell(&data_dir).map_err(to_ipc_error)
}

/// Switch that on or off. Main window only (`window_gate::main_only`).
#[tauri::command]
pub fn companion_tell_set(state: State<'_, AppState>, on: bool) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let kept = if on { "1" } else { "0" };
    keeper_core::registry::set_setting(&data_dir, TELL_KEY, kept).map_err(to_ipc_error)
}

/// keeper's window comes forward: the person pressed a notice whose
/// conversation opens in it. What they held or typed in another program goes
/// into no page of keeper's (INV-2).
#[tauri::command]
pub fn companion_forward(webview: tauri::Webview) -> Result<(), CoreError> {
    crate::core_ipc::admit_main(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use tauri::Manager as _;
        let app = webview.app_handle().clone();
        keeper_companion_host::companion_window::raise(move || {
            crate::tray::show_main_window(&app);
        });
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use told::start;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod told {
    use std::path::{Path, PathBuf};

    use keeper_companion_api::{CompanionNeedPressVm, CompanionNeedsVm};
    use keeper_companion_host::companion_notices::{run, Conversation, Desk, Rules};
    use keeper_companion_host::companion_window::before_the_person;
    use keeper_core::platform::Platform as _;
    use keeper_core::registry;
    use keeper_runtime_api::OpError;
    use tauri::Emitter as _;

    use crate::ipc::DesktopPlatform;

    /// Said to keeper's main window with a [`CompanionNeedPressVm`].
    pub(super) const NEED_PRESSED_EVENT: &str = "companion://need-pressed";

    #[derive(Clone)]
    struct App(tauri::AppHandle);

    impl Desk for App {
        async fn needs(&self, seen: Option<String>) -> Result<CompanionNeedsVm, OpError> {
            crate::companion_ipc::needs(seen)
                .await
                .map_err(crate::companion_window::op_error)
        }

        fn rules(&self) -> Rules {
            self.data_dir().map_or(QUIET, |dir| rules(&dir))
        }

        fn data_dir(&self) -> Option<PathBuf> {
            DesktopPlatform.data_dir().ok()
        }

        fn pressed(&self, to: Option<Conversation>, token: Option<String>) {
            // Before the page is told: whichever window comes up uses it.
            #[cfg(target_os = "linux")]
            if let Some(token) = token {
                let handed = move || crate::activation::hand_over(&token);
                if let Err(error) = self.0.run_on_main_thread(handed) {
                    tracing::warn!(%error, "companion: the desktop's leave was not taken");
                }
            }
            #[cfg(not(target_os = "linux"))]
            drop(token);
            let (thread_id, environment_id) =
                to.map(|to| (to.thread_id, to.environment_id)).unzip();
            let pressed = CompanionNeedPressVm {
                thread_id,
                environment_id,
            };
            if let Err(error) = self.0.emit_to("main", NEED_PRESSED_EVENT, pressed) {
                tracing::warn!(%error, "companion: keeper's page was not told of a press");
            }
        }
    }

    const QUIET: Rules = Rules {
        tell: false,
        titles: false,
    };

    /// What the person's settings say, read each time: do-not-disturb and
    /// previews are those of keeper's other notices. One that cannot be read
    /// disturbs nobody and names nothing.
    pub(super) fn rules(data_dir: &Path) -> Rules {
        let quiet = registry::get_dnd_global(data_dir).unwrap_or(true);
        Rules {
            tell: !quiet && super::tell(data_dir).unwrap_or(false),
            titles: registry::get_notify_previews(data_dir).unwrap_or(false),
        }
    }

    /// Tell the person from now on, for as long as keeper runs.
    pub(crate) fn start(app: tauri::AppHandle) {
        tauri::async_runtime::spawn(async move {
            #[cfg(target_os = "linux")]
            let notifier = keeper_companion_host::companion_notices::desktop::Desktop::default();
            #[cfg(target_os = "macos")]
            let notifier = plain::Plain;
            run(App(app), notifier, before_the_person()).await;
        });
    }

    /// keeper's own way to a notice, which hears no press and takes none back.
    #[cfg(target_os = "macos")]
    mod plain {
        use keeper_companion_host::companion_notices::{Heard, Notice, Notifier};
        use keeper_core::platform::Platform as _;
        use keeper_core::vm::NotifyTarget;

        use crate::ipc::DesktopPlatform;

        pub(super) struct Plain;

        impl Notifier for Plain {
            async fn show(&mut self, _: u32, notice: &Notice) -> bool {
                let shown =
                    DesktopPlatform.notify(&notice.title, &notice.body, &NotifyTarget::None);
                // The error is the system's; it quotes nothing of the notice.
                if let Err(error) = &shown {
                    tracing::warn!(%error, "companion: a notice could not be shown");
                }
                shown.is_ok()
            }
            async fn withdraw(&mut self, _: u32) {}
            async fn heard(&mut self) -> Heard {
                std::future::pending().await
            }
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use keeper_companion_host::companion_notices::Rules;
    use keeper_core::registry;

    use super::told::rules;
    use super::TELL_KEY;

    /// On until the person says otherwise, and never against do-not-disturb;
    /// with previews off no conversation is named.
    #[test]
    fn the_persons_settings_are_kept() {
        let dir = tempfile::tempdir().expect("dir");
        let is = |tell, titles| assert_eq!(rules(dir.path()), Rules { tell, titles });
        is(true, true);
        registry::set_dnd_global(dir.path(), true).expect("set");
        is(false, true);
        registry::set_dnd_global(dir.path(), false).expect("set");
        registry::set_notify_previews(dir.path(), false).expect("set");
        is(true, false);
        registry::set_setting(dir.path(), TELL_KEY, "0").expect("set");
        is(false, false);
        registry::set_setting(dir.path(), TELL_KEY, "1").expect("set");
        is(true, false);
    }

    /// The names two languages share.
    #[test]
    fn the_page_listens_for_the_press() {
        let page = include_str!("../../../../src/lib/ipc/companion-inside.ts");
        assert!(page.contains(&format!("\"{}\"", super::told::NEED_PRESSED_EVENT)));
        let key = keeper_settings_api::keys::KEYS
            .iter()
            .find(|spec| spec.key == TELL_KEY)
            .expect("the setting is in the registry of keys");
        assert_eq!(key.default, "1");
    }
}
