//! A `keeper://` new-form link the OS hands keeper (KD/AD-8, story D1.3):
//! `keeper://d/<domain>/{node,path}/…` and `keeper://view/…`.
//!
//! **No decisions live here.** The deep-link handler (`voice_reach`) sends a
//! new-form link to [`link_arrived`], which asks the Core API's
//! `link.resolve` as the person (`core_ipc::call`, `Caller::Local`) — the one
//! grammar and the domain's reach are the `link` module's. The shell only
//! navigates: on an answer it brings the main window forward on desktop and
//! hands the target to the webview; on a refusal it writes one debug line
//! with the error's code and does nothing else. A link never causes a
//! `write`, `present`, `decide` or `secret` operation (INV-10), and no line
//! logs the link.
//!
//! - **One listener.** The webview's `main` window, and no other
//!   (`core_ipc::admit_main`, not even a journey window), registers one
//!   channel with [`link_listen`]; a later call (a reload) replaces it.
//!   Targets travel on that channel only, never as a global event another
//!   window could forge or read.
//! - **Pending until listening.** A link that launched keeper arrives before
//!   the webview listens (Linux reads it with `get_current()` in `setup`), and
//!   a send can fail: the latest target then waits, and the next
//!   `link_listen` answers it — the `account_subscribe` pattern.
//! - **After the first binding.** A link names a domain (a `d/` link, a
//!   view's focus) that only the core's first binding to this device's
//!   domains lists, which `setup` makes after a launch link arrives: every
//!   new-form link waits for that binding (`Core::bound`, bounded by
//!   `core_ipc::BIND_WAIT`, as `core_ipc::ready` does for an operation the
//!   start's list lacks) before `link.resolve` is asked, so a cold launch does
//!   not race to `unknown_domain`.
//! - **The raw string, on Linux.** `url::Url` removes `.`/`..` segments (and
//!   their `%2e` spellings) before keeper sees a deep link; on Linux the
//!   string the OS handed keeper (the launch arguments, and a second launch's
//!   through the single-instance plugin) is recorded under the URL
//!   `url::Url` parses it to ([`keep_raw`], the plugin's own parse, so an
//!   argument with surrounding whitespace or an inner tab is recorded too)
//!   and resolved instead ([`link_for`]); one longer than a link may be is
//!   refused before any resolve, even where its normalised URL fits, so the grammar's
//!   refusals hold. On macOS the deep-link plugin hands keeper only the
//!   parsed URL: a link with `..` there is resolved as the URL parser
//!   normalised it — still only navigation, still under the domain's reach,
//!   but not refused as the grammar would refuse the string (owed).
//!
//! - **A reload in place (owed).** A channel answers `Ok` while its page
//!   reloads, until the new page calls `link_listen`: a link resolved in that
//!   window is sent to the old page and not kept. Closing it needs the page
//!   to acknowledge each target (a second command); an in-place reload of
//!   keeper's window happens in development or on a webview crash.
//!
//! `link_listen` is a shell command, not a catalogue operation: it reads the
//! shell's deep-link delivery (as KD/AD-17's `open_window` is no operation).

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use keeper_link_api::{LinkTargetVm, RESOLVE};
use keeper_runtime::LocalDispatcher;
use tauri::ipc::Channel;
use tauri::AppHandle;

use crate::core_ipc::CoreError;

/// Where an opened target goes: the listening window's channel. `false`
/// when the send failed.
pub(crate) type Sink = Box<dyn Fn(&LinkTargetVm) -> bool + Send>;

/// The one listener, and the latest target that found none.
#[derive(Default)]
pub(crate) struct Delivery {
    sink: Option<Sink>,
    pending: Option<LinkTargetVm>,
}

impl Delivery {
    /// Webview `label` listens on `sink`, replacing any earlier listener:
    /// answers the target kept for it, once. Any window but keeper's own is
    /// refused (`core_ipc::admit_main`: a journey window reaches the Core API
    /// but never drains a link) and changes nothing.
    pub(crate) fn listen(
        &mut self,
        label: &str,
        sink: Sink,
    ) -> Result<Option<LinkTargetVm>, CoreError> {
        crate::core_ipc::admit_main(label)?;
        self.sink = Some(sink);
        Ok(self.pending.take())
    }

    /// A resolved target arrived: sent on the listener's channel (answers
    /// `true`), or kept, replacing an older one, when nothing listens or the
    /// send failed (the listener is then forgotten).
    pub(crate) fn arrive(&mut self, target: LinkTargetVm) -> bool {
        if self.sink.as_ref().is_some_and(|sink| sink(&target)) {
            return true;
        }
        self.sink = None;
        self.pending = Some(target);
        false
    }
}

static DELIVERY: Mutex<Option<Delivery>> = Mutex::new(None);

fn with_delivery<T>(f: impl FnOnce(&mut Delivery) -> T) -> T {
    let mut guard = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
    f(guard.get_or_insert_with(Delivery::default))
}

/// `link`'s target, asked of `local`'s `link.resolve` as the person.
pub(crate) async fn resolve(
    local: &LocalDispatcher,
    link: &str,
) -> Result<LinkTargetVm, CoreError> {
    let answer = crate::core_ipc::call(local, RESOLVE, serde_json::json!({ "link": link })).await?;
    serde_json::from_value(answer).map_err(|_| CoreError {
        code: "INTERNAL".to_owned(),
        reason: "output".to_owned(),
        message: "link.resolve answered no target".to_owned(),
        retryable: false,
    })
}

/// One arrived link: wait for `bound` (the first binding), then take the
/// live dispatcher (`live`, read after the wait: the binding replaces it),
/// resolve, and deliver through `deliver`. Answers whether the target was
/// sent now (`false`: kept pending); an `Err` delivers nothing.
pub(crate) async fn arrive(
    bound: impl Future<Output = bool>,
    live: impl FnOnce() -> Result<LocalDispatcher, CoreError>,
    link: &str,
    deliver: impl FnOnce(LinkTargetVm) -> bool,
) -> Result<bool, CoreError> {
    let _ = bound.await;
    let target = resolve(&live()?, link).await?;
    Ok(deliver(target))
}

/// Whether this process is keeper's window attached to `keeperd`, whose
/// `link.resolve` answers over the pair.
fn over_the_pair() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        crate::shell_mode::is_shell()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

/// `link`'s target, asked of `keeperd`'s `link.resolve` as the person over
/// the window's pair (`core_ipc::person_call`, which waits for the attach).
async fn resolve_over_the_pair(link: &str) -> Result<LinkTargetVm, CoreError> {
    let answer = crate::core_ipc::person_call(RESOLVE, serde_json::json!({ "link": link })).await?;
    serde_json::from_value(answer).map_err(|_| CoreError {
        code: "INTERNAL".to_owned(),
        reason: "output".to_owned(),
        message: "link.resolve answered no target".to_owned(),
        retryable: false,
    })
}

/// The core's first binding to this device's domains, or `true` where there
/// is none to wait for.
async fn first_binding() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Ok(core) = crate::shell_registry::core() {
        return core.bound(crate::core_ipc::BIND_WAIT).await;
    }
    true
}

/// Resolve `link` through the Core API as the person, then bring keeper
/// forward, unless it was just now (`shown`), and hand the target to the
/// listening window (or keep it until one listens). A refusal is one debug
/// line naming its code.
pub fn link_arrived(app: &AppHandle, link: &str, shown: bool) {
    let app = app.clone();
    let link = link.to_owned();
    tauri::async_runtime::spawn(async move {
        let answer = if over_the_pair() {
            // keeperd's window (story E05 S1): `link` is keeperd's, over
            // the domains its own agents server holds; asked over the pair.
            resolve_over_the_pair(&link)
                .await
                .map(|target| with_delivery(|delivery| delivery.arrive(target)))
        } else {
            arrive(first_binding(), crate::core_ipc::live, &link, |target| {
                with_delivery(|delivery| delivery.arrive(target))
            })
            .await
        };
        match answer {
            Ok(_) => {
                #[cfg(desktop)]
                if !shown {
                    crate::tray::show_main_window(&app);
                }
                #[cfg(not(desktop))]
                let _ = (&app, shown);
            }
            Err(error) => {
                tracing::debug!(code = %error.code, "deep-link: keeper link not opened");
            }
        }
    });
}

/// The `main` window listens for opened links on `channel`, replacing any
/// earlier listener: answers the target of a link that arrived before
/// anything listened, once. Any other window is refused.
#[tauri::command]
pub fn link_listen(
    webview: tauri::Webview,
    channel: Channel<LinkTargetVm>,
) -> Result<Option<LinkTargetVm>, CoreError> {
    let sink: Sink = Box::new(move |target| channel.send(target.clone()).is_ok());
    with_delivery(|delivery| delivery.listen(webview.label(), sink))
}

/// How many raw link arguments are kept.
const RAW_KEPT: usize = 16;

/// What keeper was handed for one link URL, by that URL's string as
/// `url::Url` parses it (the plugin's own parse).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Raw {
    /// The argument as the OS handed it, whitespace, `..` and all: the
    /// grammar reads this, never the normalised URL.
    Kept(String),
    /// Longer than a link may be (`MAX_LINK_BYTES`), whatever `url::Url`
    /// made of it: never resolved.
    TooLong,
}

/// One argument's entry: the parsed URL's string and what was handed, for
/// every argument `url::Url` reads as a `keeper://` new-form URL (`None`
/// for any other).
pub(crate) fn raw_entry(arg: &str) -> Option<(String, Raw)> {
    let url = url::Url::parse(arg).ok()?;
    if !keeper_link_api::is_new_form(url.as_str()) {
        return None;
    }
    let raw = if arg.len() > keeper_link_api::MAX_LINK_BYTES {
        Raw::TooLong
    } else {
        Raw::Kept(arg.to_owned())
    };
    Some((url.as_str().to_owned(), raw))
}

static RAW: Mutex<VecDeque<(String, Raw)>> = Mutex::new(VecDeque::new());

/// Keep an entry for each of `args` that `url::Url` reads as a `keeper://`
/// new-form URL (Linux: the launch arguments, a second launch's), the
/// newest last, at most [`RAW_KEPT`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn keep_raw(args: impl IntoIterator<Item = String>) {
    let mut raw = RAW.lock().unwrap_or_else(PoisonError::into_inner);
    for entry in args.into_iter().filter_map(|arg| raw_entry(&arg)) {
        if raw.len() == RAW_KEPT {
            raw.pop_front();
        }
        raw.push_back(entry);
    }
}

/// The newest of `kept` recorded for `url`.
pub(crate) fn raw_for<'a>(
    url: &url::Url,
    kept: impl DoubleEndedIterator<Item = &'a (String, Raw)>,
) -> Option<&'a Raw> {
    kept.rev()
        .find(|(parsed, _)| parsed == url.as_str())
        .map(|(_, raw)| raw)
}

/// The string to resolve for `url`: the raw argument kept for it, else its
/// own string; `None` when what was handed is refused before any resolve
/// (longer than a link may be).
pub(crate) fn link_for(url: &url::Url) -> Option<String> {
    let raw = RAW.lock().unwrap_or_else(PoisonError::into_inner);
    match raw_for(url, raw.iter()) {
        Some(Raw::Kept(link)) => Some(link.clone()),
        Some(Raw::TooLong) => None,
        None => Some(url.as_str().to_owned()),
    }
}

#[cfg(test)]
#[path = "link_ipc_tests.rs"]
mod tests;
