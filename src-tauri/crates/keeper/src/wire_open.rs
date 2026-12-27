//! keeper's window, opened by a program (KD/AD-17; companion E04 S4), on
//! macOS and Linux: what an `open_window` frame does here, whichever process
//! took it. `keeperd` hands the frame to its attached window
//! (`crate::shell_mode`); where the app hosts keeper's core itself, the socket
//! it serves answers it through [`OwnWindow`]. No operation is reached and
//! nothing about the window is answered.

use keeper_daemon::Launcher;
use keeper_link_api::Link;
use keeper_runtime_api::{BoxFuture, Reply};
use tauri::{AppHandle, Manager as _};

/// Show and focus keeper's window, once, and then `follow` what it was opened
/// for. `Err`: this keeper has no window. Off the async runtime: asking a
/// window about itself waits for the main thread.
async fn forward(
    app: AppHandle,
    follow: impl FnOnce(&AppHandle) + Send + 'static,
) -> Result<(), ()> {
    tauri::async_runtime::spawn_blocking(move || {
        if app.get_webview_window("main").is_none() {
            return Err(());
        }
        crate::tray::show_main_window(&app);
        follow(&app);
        Ok(())
    })
    .await
    .unwrap_or(Err(()))
}

/// What `keeperd`'s window does at the frame: `link`, when there is one, goes to
/// the deep-link handler, whatever it is, since the launcher brings the
/// desktop's own links by this frame.
pub(crate) async fn show(app: AppHandle, link: Option<String>) -> Result<(), ()> {
    forward(app, |app| {
        if crate::window_lock::is_locked() {
            return;
        }
        if let Some(link) = link {
            crate::voice_reach::deliver_link(app, &link);
        }
    })
    .await
}

/// Deliver one verified `window.show` event to keeper's `main` window (CV/AD-7):
/// brings the window forward ONLY when `event.bring_forward` is true AND the
/// window is not already focused (so we never disturb keyboard focus of
/// somebody typing in keeper). When `event.bring_forward` is false, delivers
/// quietly without calling `show_main_window`.
pub(crate) async fn show_event(
    app: AppHandle,
    event: keeper_daemon_api::WindowShowEvent,
) -> Result<(), ()> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(window) = app.get_webview_window("main") else {
            return Err(());
        };
        let bring_forward = event.bring_forward;
        if !crate::window_lock::is_locked() {
            crate::window_show_ipc::arrive(event);
        }
        if bring_forward && !window.is_focused().unwrap_or(false) {
            crate::tray::show_main_window(&app);
        }
        Ok(())
    })
    .await
    .unwrap_or(Err(()))
}

/// Has `atlas` follow `link` when keeper's grammar reads a resource or a view in
/// it: one that only navigates (INV-10). A program that reaches the socket may
/// not talk to keeper, pair it, set it up or end a sign-in through it, so any
/// other link reaches nothing. The launcher never sends the app such a link: the
/// desktop hands them to the app itself, where `keeperd`'s window gets them by
/// this frame ([`show`]).
fn follow_navigating(link: Option<&str>, atlas: impl FnOnce(&str)) {
    if let Some(link) = link {
        if let Ok(Link::Resource(_) | Link::View { .. }) = keeper_link_api::parse(link) {
            atlas(link);
        }
    }
}

/// The window of the app that hosts keeper's core, as its socket opens it.
pub(crate) struct OwnWindow(pub(crate) AppHandle);

impl Launcher for OwnWindow {
    fn app_version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        // The Atlas's half of the routing alone, and not the deep-link handler:
        // no pairing, sign-in or account code can be reached from the socket.
        let shown = forward(self.0.clone(), move |app| {
            follow_navigating(link.as_deref(), |link| {
                crate::link_ipc::link_arrived(app, link, true);
            });
        });
        Box::pin(async move {
            match shown.await {
                Ok(()) => Ok(serde_json::json!({"window": "focused"})),
                Err(()) => Err(keeper_daemon::shell::window_closed()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The socket's frame takes a link that navigates and no other: any
    /// program of the person's may send it.
    #[test]
    fn a_link_that_does_more_than_navigate_reaches_nothing() {
        let followed = |link: Option<&str>| {
            let mut followed = None;
            follow_navigating(link, |link| followed = Some(link.to_owned()));
            followed
        };
        for link in [
            "keeper://view/journey",
            "keeper://view/journey?focus=keeper%3A%2F%2Fd%2Fharbor%2Fnode%2Fa",
            "keeper://d/harbor/node/a",
        ] {
            assert_eq!(followed(Some(link)).as_deref(), Some(link));
        }
        for link in [
            "keeper://voice/talk",
            "keeper://setup?server=x",
            "keeper://agents/pair?code=x",
            "KEEPER://AGENTS/pair?code=x",
            "keeper://oauth/x/callback",
            "dev.tgorka.keeper:/callback",
            "https://example.com/",
            "",
            // Of the form, and not the grammar's.
            "keeper://view/",
            "keeper://view/journey#x",
            "keeper://view/journey?focus=keeper%3A%2F%2Fvoice%2Ftalk",
            "keeper://d/harbor",
            "keeper://d/harbor/node/a/b",
            "keeper://d/x/node/a",
        ] {
            assert_eq!(followed(Some(link)), None, "{link}");
        }
        assert_eq!(followed(None), None);
    }

    /// `setup` installs the handler of links before the socket that hands it
    /// some: an early frame's link is followed, not dropped behind `focused`.
    #[test]
    fn the_link_handler_is_there_before_the_socket() {
        let setup = include_str!("lib.rs");
        let at = |call: &str| {
            assert_eq!(setup.matches(call).count(), 1, "{call}");
            setup.find(call)
        };
        let installed = at("voice_reach::install_deep_link(app.handle()");
        assert!(
            at("hq_ipc::init(app)") < installed,
            "a pairing link needs it"
        );
        assert!(installed < at("wire::start(data_dir)"));
        assert!(installed < at("shell_mode::attach(app.handle()"));
    }
}
