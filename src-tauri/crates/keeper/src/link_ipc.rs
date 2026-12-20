//! A `keeper://` new-form link the OS hands keeper (KD/AD-8, story D1.3):
//! `keeper://d/<domain>/{node,path}/…` and `keeper://view/…`.
//!
//! **No decisions live here.** The deep-link handler (`voice_reach`) sends a
//! new-form link to [`link_arrived`], which asks the Core API's
//! `link.resolve` as the person (`core_ipc::call`, `Caller::Local`) — the one
//! grammar and the domain's reach are the `link` module's. The shell only
//! navigates: on an answer it brings the main window forward on desktop and
//! hands the target to the webview (`keeper-link-opened`); on a refusal it
//! writes one debug line with the error's code and does nothing else. A link
//! never causes a `write`, `present`, `decide` or `secret` operation
//! (INV-10), and no line logs the link.
//!
//! A link that launched keeper arrives before the webview listens (Linux
//! reads it with `get_current()` in `setup`), so the latest target waits
//! until the webview calls [`link_listen`] — the `account_subscribe`
//! pattern. `link_listen` is a shell command, not a catalogue operation: it
//! reads the shell's deep-link delivery.

use std::sync::{Mutex, PoisonError};

use keeper_link_api::{LinkTargetVm, RESOLVE};
use tauri::{AppHandle, Emitter};

/// The event that carries an opened link's target to the webview.
pub const LINK_OPENED_EVENT: &str = "keeper-link-opened";

/// Whether the webview listens yet, and the latest target that arrived
/// before it did.
#[derive(Debug, Default)]
pub(crate) struct Delivery {
    listening: bool,
    pending: Option<LinkTargetVm>,
}

impl Delivery {
    /// A resolved target arrived: the target to emit now, or `None` when it
    /// was kept (replacing an older one) until the webview listens.
    pub(crate) fn arrive(&mut self, target: LinkTargetVm) -> Option<LinkTargetVm> {
        if self.listening {
            Some(target)
        } else {
            self.pending = Some(target);
            None
        }
    }

    /// The webview listens: the target kept for it, if any.
    pub(crate) fn listen(&mut self) -> Option<LinkTargetVm> {
        self.listening = true;
        self.pending.take()
    }
}

static DELIVERY: Mutex<Delivery> = Mutex::new(Delivery {
    listening: false,
    pending: None,
});

fn delivery() -> std::sync::MutexGuard<'static, Delivery> {
    DELIVERY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resolve `link` through the Core API as the person, then bring keeper
/// forward and hand the target to the webview (or keep it until it
/// listens). A refusal is one debug line naming its code.
pub fn link_arrived(app: &AppHandle, link: &str) {
    let app = app.clone();
    let input = serde_json::json!({ "link": link });
    tauri::async_runtime::spawn(async move {
        let answer = match crate::core_ipc::live() {
            Ok(local) => crate::core_ipc::call(&local, RESOLVE, input).await,
            Err(error) => Err(error),
        };
        let target = match answer.map(serde_json::from_value::<LinkTargetVm>) {
            Ok(Ok(target)) => target,
            Ok(Err(_)) => {
                tracing::debug!(code = "INTERNAL", "deep-link: keeper link not opened");
                return;
            }
            Err(error) => {
                tracing::debug!(code = %error.code, "deep-link: keeper link not opened");
                return;
            }
        };
        #[cfg(desktop)]
        crate::tray::show_main_window(&app);
        let emit = delivery().arrive(target);
        if let Some(target) = emit {
            if let Err(error) = app.emit(LINK_OPENED_EVENT, target) {
                tracing::warn!(%error, "deep-link: could not hand the link's target to the window");
            }
        }
    });
}

/// The webview listens for [`LINK_OPENED_EVENT`] now: answers the target of
/// a link that arrived before it did, once.
#[tauri::command]
pub fn link_listen() -> Option<LinkTargetVm> {
    delivery().listen()
}

#[cfg(test)]
mod tests {
    use keeper_link_api::{parse, LinkTargetVm};

    use super::Delivery;

    fn target(link: &str) -> LinkTargetVm {
        LinkTargetVm::of(&parse(link).unwrap_or_else(|e| panic!("{link}: {e}")))
    }

    /// E01-REQ-13: while the webview has not listened, the latest target is
    /// kept and answered on the first `link_listen`, once; after that each
    /// target is emitted at once.
    #[test]
    fn the_latest_target_waits_for_the_first_listen() {
        let mut delivery = Delivery::default();
        let first = target("keeper://view/journey");
        let latest = target("keeper://view/journey?focus=keeper://d/tgdrive/node/x");
        assert_eq!(delivery.arrive(first), None);
        assert_eq!(delivery.arrive(latest.clone()), None);
        assert_eq!(delivery.listen(), Some(latest));
        assert_eq!(delivery.listen(), None, "answered once");
        let later = target("keeper://d/tgdrive/node/y");
        assert_eq!(delivery.arrive(later.clone()), Some(later));
        assert_eq!(delivery.listen(), None);
    }
}
