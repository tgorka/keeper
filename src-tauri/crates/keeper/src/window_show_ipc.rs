//! `window.show` delivery to keeper's `main` webview (CV/AD-7, amending D-51).
//!
//! Mirrors `link_ipc.rs`:
//! - Only keeper's `main` webview (`core_ipc::admit_main`, never a detached
//!   journey or messages window) may listen via [`window_show_listen`].
//! - At most one pending event is kept before the webview listens (several
//!   calls in a row: only the latest counts).
//! - A later [`window_show_listen`] (e.g. reload) replaces the listener.

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::{Mutex, PoisonError};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_daemon_api::WindowShowEvent;
use tauri::ipc::Channel;

use crate::core_ipc::CoreError;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) type Sink = Box<dyn Fn(&WindowShowEvent) -> bool + Send>;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Default)]
pub(crate) struct Delivery {
    sink: Option<Sink>,
    pending: Option<WindowShowEvent>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Delivery {
    pub(crate) fn listen(
        &mut self,
        label: &str,
        sink: Sink,
    ) -> Result<Option<WindowShowEvent>, CoreError> {
        crate::core_ipc::admit_main(label)?;
        self.sink = Some(sink);
        Ok(self.pending.take())
    }

    pub(crate) fn arrive(&mut self, event: WindowShowEvent) -> bool {
        if self.sink.as_ref().is_some_and(|sink| sink(&event)) {
            return true;
        }
        self.sink = None;
        self.pending = Some(event);
        false
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
static DELIVERY: Mutex<Option<Delivery>> = Mutex::new(None);

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn with_delivery<T>(f: impl FnOnce(&mut Delivery) -> T) -> T {
    let mut guard = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
    f(guard.get_or_insert_with(Delivery::default))
}

/// Deliver one verified `window.show` event to the listening `main` webview,
/// or keep it as the single pending event until the webview listens.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn arrive(event: WindowShowEvent) -> bool {
    with_delivery(|delivery| delivery.arrive(event))
}

/// The `main` window listens for `window.show` events on `channel`, replacing
/// any earlier listener: answers the latest pending event, once. Any other
/// window is refused.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tauri::command]
pub fn window_show_listen(
    webview: tauri::Webview,
    channel: Channel<WindowShowEvent>,
) -> Result<Option<WindowShowEvent>, CoreError> {
    let sink: Sink = Box::new(move |event| channel.send(event.clone()).is_ok());
    with_delivery(|delivery| delivery.listen(webview.label(), sink))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[tauri::command]
pub fn window_show_listen(
    webview: tauri::Webview,
    _channel: Channel<serde_json::Value>,
) -> Result<Option<serde_json::Value>, CoreError> {
    crate::core_ipc::admit_main(webview.label())?;
    Ok(None)
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::sync::{Arc, Mutex};

    use keeper_daemon_api::{WindowShowBy, WindowShowEvent, WindowShowKind};

    use super::Delivery;

    fn sample(seq: u64, bring_forward: bool) -> WindowShowEvent {
        WindowShowEvent {
            seq,
            server: "https://hq.example".into(),
            domain: "alpha".into(),
            by: WindowShowBy::Mcp,
            bring_forward,
            target: WindowShowKind::Search {
                query: "tide".into(),
            },
        }
    }

    #[test]
    fn only_main_window_may_listen_and_latest_pending_wins() {
        let mut d = Delivery::default();
        assert!(!d.arrive(sample(1, true)));
        assert!(!d.arrive(sample(2, false)));
        // A detached journey window is refused and does not drain pending.
        let refused = d.listen("journey-0123456789abcdef", Box::new(|_| true));
        assert!(refused.is_err());

        let seen: Arc<Mutex<Vec<u64>>> = Arc::default();
        let sink_seen = Arc::clone(&seen);
        let pending = d
            .listen(
                "main",
                Box::new(move |event| {
                    sink_seen.lock().expect("lock").push(event.seq);
                    true
                }),
            )
            .expect("main listens");
        assert_eq!(pending.map(|e| e.seq), Some(2));
        assert!(d.arrive(sample(3, true)));
        assert_eq!(*seen.lock().expect("lock"), vec![3]);
    }
}
