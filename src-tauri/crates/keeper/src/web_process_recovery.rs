//! Automatic recovery when a Linux WebKitGTK `WebKitWebProcess` terminates
//! unexpectedly (crash or memory-limit kill).
//!
//! Without a `web-process-terminated` handler, a killed `WebKitWebProcess` leaves
//! keeper's window permanently blank (`#131e19`) and causes Quit to wait out
//! `close_work`'s timeout because the dead renderer can never answer a flush.
//!
//! On Linux, [`plugin`] attaches `connect_web_process_terminated` (and
//! `connect_load_changed`) to every interactive desktop WebView (`main`,
//! `journey-*`, `messages`, `voice`, `quick-capture*`; offscreen `print-*` views
//! are skipped). When WebKit reports a termination whose reason is not
//! `TerminatedByApi`:
//!
//! 1. The event is logged with the window label and `WebProcessTerminationReason`.
//! 2. Dead-renderer resources are released immediately:
//!    - [`crate::close_work::renderer_terminated`] (so Quit never stalls or blocks
//!      on a dead page, while `flush_for_lock` stays fail-closed),
//!    - [`crate::core_ipc::close_webview`] (cancels Core API watches),
//!    - [`crate::journey_window::renderer_terminated`] (releases close-holds),
//!    - [`crate::dictation_ipc::renderer_terminated`] (releases active microphone).
//! 3. Unless keeper is stopping, a reload is scheduled on the GTK main loop with
//!    stepped backoff (`500 ms`, `2 s`, `5 s`) and a sliding crash-loop breaker
//!    (at most 3 automatic reloads per window in 60 s).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Maximum automatic reloads per window within [`RECOVERY_WINDOW`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const MAX_RECOVERIES_IN_WINDOW: usize = 3;

/// Sliding window for the crash-loop circuit breaker.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const RECOVERY_WINDOW: Duration = Duration::from_secs(60);

/// Stepped backoff delays for consecutive recoveries within [`RECOVERY_WINDOW`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const BACKOFF_DELAYS: [Duration; MAX_RECOVERIES_IN_WINDOW] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// Outcome of recording one unexpected web-process termination for a window.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryDecision {
    /// Reload the webview after `delay` (`attempt` is 1-indexed within the window).
    ReloadAfter { delay: Duration, attempt: usize },
    /// Crash-loop breaker tripped: too many terminations within [`RECOVERY_WINDOW`].
    Suppressed { recent_terminations: usize },
}

/// How to recover a WebKitGTK view after its web process died.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReloadAction<'a> {
    /// The view has a committed usable history entry; `webkit_web_view_reload` will respawn.
    Reload,
    /// Pre-commit or blank-URI crash; reload by loading the first usable URI explicitly.
    LoadUri(&'a str),
}

/// Filter out empty or `about:blank` URIs that would silently leave the window blank.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn usable_uri(uri: Option<&str>) -> Option<&str> {
    uri.filter(|value| !value.is_empty() && *value != "about:blank")
}

/// Decide whether `webkit_web_view_reload` can restore the page or whether an explicit
/// `load_uri` fallback is required (for example when the web process died before the
/// initial navigation committed and WebKit's back-forward list has no current item).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn choose_reload_action<'a>(
    live_uri: Option<&'a str>,
    has_history_item: bool,
    fallback_uri: Option<&'a str>,
    window_uri: Option<&'a str>,
    initial_uri: Option<&'a str>,
) -> Option<ReloadAction<'a>> {
    if usable_uri(live_uri).is_some() && has_history_item {
        return Some(ReloadAction::Reload);
    }
    usable_uri(live_uri)
        .or_else(|| usable_uri(fallback_uri))
        .or_else(|| usable_uri(window_uri))
        .or_else(|| usable_uri(initial_uri))
        .map(ReloadAction::LoadUri)
}

/// Pure, clock-injected crash-loop tracker per window label.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Default)]
pub(crate) struct RecoveryTracker {
    attempts: BTreeMap<String, VecDeque<Instant>>,
}

impl RecoveryTracker {
    /// Record an unexpected termination at `now` and decide whether to reload.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn record_termination(&mut self, label: &str, now: Instant) -> RecoveryDecision {
        let history = self.attempts.entry(label.to_owned()).or_default();
        while let Some(&oldest) = history.front() {
            if now.saturating_duration_since(oldest) >= RECOVERY_WINDOW {
                history.pop_front();
            } else {
                break;
            }
        }
        if history.len() >= MAX_RECOVERIES_IN_WINDOW {
            return RecoveryDecision::Suppressed {
                recent_terminations: history.len(),
            };
        }
        history.push_back(now);
        let attempt = history.len();
        let delay = BACKOFF_DELAYS
            .get(attempt.saturating_sub(1))
            .copied()
            .unwrap_or(BACKOFF_DELAYS[MAX_RECOVERIES_IN_WINDOW - 1]);
        RecoveryDecision::ReloadAfter { delay, attempt }
    }

    /// Drop tracked history for a destroyed window.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn clear(&mut self, label: &str) {
        self.attempts.remove(label);
    }
}

/// Whether `label` is an interactive desktop webview that should receive crash
/// recovery. Offscreen ephemeral print pages (`print-*`) are skipped.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn should_attach(label: &str) -> bool {
    !label.starts_with("print-")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Default)]
struct RecoveryState {
    next_id: u64,
    tracker: RecoveryTracker,
    /// Active attachment instance id per open window label (deleted on `Destroyed`).
    attached: BTreeMap<String, u64>,
    /// Pending reload timer token per window label (deleted on fire or `Destroyed`).
    pending_reload: BTreeMap<String, u64>,
}

impl RecoveryState {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
static STATE: LazyLock<Mutex<RecoveryState>> = LazyLock::new(Mutex::default);

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn state() -> MutexGuard<'static, RecoveryState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScheduleOutcome {
    StaleAttachment,
    AlreadyPending,
    ReloadAfter {
        delay: Duration,
        attempt: usize,
        reload_token: u64,
    },
    Suppressed {
        recent_terminations: usize,
    },
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn claim_attachment(label: &str) -> Option<u64> {
    let mut guard = state();
    if guard.attached.contains_key(label) {
        return None;
    }
    let id = guard.alloc_id();
    guard.attached.insert(label.to_owned(), id);
    Some(id)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unclaim_attachment(label: &str, instance_id: u64) {
    let mut guard = state();
    if guard.attached.get(label) == Some(&instance_id) {
        guard.attached.remove(label);
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_current_attachment(label: &str, instance_id: u64) -> bool {
    state().attached.get(label) == Some(&instance_id)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn schedule_recovery(label: &str, instance_id: u64, now: Instant) -> ScheduleOutcome {
    let mut guard = state();
    if guard.attached.get(label) != Some(&instance_id) {
        return ScheduleOutcome::StaleAttachment;
    }
    if guard.pending_reload.contains_key(label) {
        return ScheduleOutcome::AlreadyPending;
    }
    match guard.tracker.record_termination(label, now) {
        RecoveryDecision::ReloadAfter { delay, attempt } => {
            let reload_token = guard.alloc_id();
            guard.pending_reload.insert(label.to_owned(), reload_token);
            ScheduleOutcome::ReloadAfter {
                delay,
                attempt,
                reload_token,
            }
        }
        RecoveryDecision::Suppressed {
            recent_terminations,
        } => ScheduleOutcome::Suppressed {
            recent_terminations,
        },
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn take_pending_reload(label: &str, instance_id: u64, reload_token: u64) -> bool {
    let mut guard = state();
    if guard.attached.get(label) != Some(&instance_id) {
        return false;
    }
    if guard.pending_reload.get(label) != Some(&reload_token) {
        return false;
    }
    guard.pending_reload.remove(label);
    true
}

/// Called from `WindowEvent::Destroyed` on Linux so recreated windows with the
/// same label re-attach cleanly, stale callbacks/timers become no-ops, and no
/// per-window entry is retained in memory.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn window_destroyed(label: &str) {
    let mut guard = state();
    guard.tracker.clear(label);
    guard.attached.remove(label);
    guard.pending_reload.remove(label);
}

/// Attach `web-process-terminated` recovery to every interactive desktop WebView
/// as soon as Tauri creates it (covers `main`, `quick-capture*`, `journey-*`,
/// `messages`, `voice`, and any future desktop window).
#[cfg(target_os = "linux")]
pub(crate) fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("keeper-web-process-recovery")
        .on_webview_ready(|webview| attach(&webview))
        .build()
}

/// Connect WebKitGTK's `web-process-terminated` and `load-changed` signals once
/// for `webview`.
#[cfg(target_os = "linux")]
pub(crate) fn attach(webview: &tauri::Webview<tauri::Wry>) {
    use gtk::glib;
    use gtk::prelude::ObjectExt as _;
    use tauri::Manager as _;
    use webkit2gtk::{
        BackForwardListExt as _, LoadEvent, WebProcessTerminationReason, WebViewExt as _,
    };

    let label = webview.label().to_owned();
    if !should_attach(&label) {
        return;
    }
    let Some(instance_id) = claim_attachment(&label) else {
        return;
    };

    let initial_uri = webview.url().ok().map(|url| url.to_string());
    let app = webview.app_handle().clone();
    let label_for_hook = label.clone();
    let attached = webview.with_webview(move |platform_wv| {
        let inner = platform_wv.inner();
        let weak_view = inner.downgrade();

        // Any fresh navigation start on this attached view (automatic or manual)
        // allows the reloaded page's `window_edits_open` to clear dead state.
        let label_for_load = label_for_hook.clone();
        inner.connect_load_changed(move |_, event| {
            if matches!(event, LoadEvent::Started | LoadEvent::Committed)
                && is_current_attachment(&label_for_load, instance_id)
            {
                crate::close_work::renderer_reloading(&label_for_load);
            }
        });

        inner.connect_web_process_terminated(move |view, reason| {
            if !is_current_attachment(&label_for_hook, instance_id) {
                tracing::debug!(
                    label = %label_for_hook,
                    ?reason,
                    "ignoring web-process-terminated from stale webview instance"
                );
                return;
            }
            if reason == WebProcessTerminationReason::TerminatedByApi {
                tracing::warn!(
                    label = %label_for_hook,
                    ?reason,
                    "webkit web process terminated by API; skipping automatic reload"
                );
                return;
            }

            tracing::error!(
                label = %label_for_hook,
                ?reason,
                "webkit web process terminated unexpectedly"
            );

            // Release dead-renderer state immediately so Quit never stalls,
            // journey close-holds cannot trap close clicks, Core API watches
            // close cleanly, and any active dictation microphone is released.
            crate::close_work::renderer_terminated(&label_for_hook);
            crate::core_ipc::close_webview(&label_for_hook);
            crate::journey_window::renderer_terminated(&label_for_hook);
            crate::dictation_ipc::renderer_terminated(&label_for_hook);

            if crate::quitting::stopping() {
                tracing::info!(
                    label = %label_for_hook,
                    "keeper is stopping; skipping webview reload after web process termination"
                );
                return;
            }

            match schedule_recovery(&label_for_hook, instance_id, Instant::now()) {
                ScheduleOutcome::StaleAttachment => {}
                ScheduleOutcome::AlreadyPending => {
                    tracing::debug!(
                        label = %label_for_hook,
                        "webview reload already scheduled after web process termination"
                    );
                }
                ScheduleOutcome::Suppressed {
                    recent_terminations,
                } => {
                    tracing::error!(
                        label = %label_for_hook,
                        recent_terminations,
                        window_secs = RECOVERY_WINDOW.as_secs(),
                        "suppressing automatic webview reload after repeated web process terminations"
                    );
                }
                ScheduleOutcome::ReloadAfter {
                    delay,
                    attempt,
                    reload_token,
                } => {
                    let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
                    tracing::warn!(
                        label = %label_for_hook,
                        attempt,
                        max_attempts = MAX_RECOVERIES_IN_WINDOW,
                        delay_ms,
                        "scheduling automatic webview reload after web process termination"
                    );
                    let fallback_uri = view.uri().map(|uri| uri.to_string());
                    let initial_for_reload = initial_uri.clone();
                    let app_for_reload = app.clone();
                    let label_for_reload = label_for_hook.clone();
                    let weak_for_reload = weak_view.clone();
                    glib::timeout_add_local_once(delay, move || {
                        if !take_pending_reload(&label_for_reload, instance_id, reload_token) {
                            return;
                        }
                        if crate::quitting::stopping() {
                            tracing::info!(
                                label = %label_for_reload,
                                "keeper started stopping before scheduled webview reload"
                            );
                            return;
                        }
                        let Some(window) = app_for_reload.get_webview_window(&label_for_reload)
                        else {
                            tracing::debug!(
                                label = %label_for_reload,
                                "webview window closed before scheduled reload"
                            );
                            return;
                        };
                        let Some(live_view) = weak_for_reload.upgrade() else {
                            tracing::debug!(
                                label = %label_for_reload,
                                "webkit webview dropped before scheduled reload"
                            );
                            return;
                        };
                        let live_uri = live_view.uri().map(|uri| uri.to_string());
                        let has_history_item = live_view
                            .back_forward_list()
                            .and_then(|list| list.current_item())
                            .is_some();
                        let window_uri = window.url().ok().map(|url| url.to_string());
                        let Some(action) = choose_reload_action(
                            live_uri.as_deref(),
                            has_history_item,
                            fallback_uri.as_deref(),
                            window_uri.as_deref(),
                            initial_for_reload.as_deref(),
                        ) else {
                            tracing::warn!(
                                label = %label_for_reload,
                                "could not determine usable URI to reload webview after web process termination"
                            );
                            return;
                        };
                        crate::close_work::renderer_reloading(&label_for_reload);
                        match action {
                            ReloadAction::Reload => live_view.reload(),
                            ReloadAction::LoadUri(uri) => live_view.load_uri(uri),
                        }
                        tracing::info!(
                            label = %label_for_reload,
                            attempt,
                            "reloaded webview after web process termination"
                        );
                    });
                }
            }
        });
    });

    if let Err(error) = attached {
        unclaim_attachment(&label, instance_id);
        tracing::warn!(
            label = %label,
            %error,
            "could not attach web-process-terminated recovery handler"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_ephemeral_print_windows_and_covers_interactive_desktop_windows() {
        assert!(should_attach("main"));
        assert!(should_attach("journey-0123456789abcdef"));
        assert!(should_attach("messages"));
        assert!(should_attach("voice"));
        assert!(should_attach("quick-capture"));
        assert!(should_attach("quick-capture-7"));
        assert!(!should_attach("print-a1b2"));
    }

    #[test]
    fn choose_reload_action_handles_committed_and_pre_commit_uris() {
        assert_eq!(
            choose_reload_action(
                Some("tauri://localhost/"),
                true,
                None,
                None,
                Some("tauri://localhost/"),
            ),
            Some(ReloadAction::Reload)
        );
        // Pre-commit crash (no history item): falls back to explicit load_uri.
        assert_eq!(
            choose_reload_action(
                Some("tauri://localhost/"),
                false,
                None,
                None,
                Some("tauri://localhost/"),
            ),
            Some(ReloadAction::LoadUri("tauri://localhost/"))
        );
        // Blank or empty live URI skips straight to initial_uri.
        assert_eq!(
            choose_reload_action(
                Some("about:blank"),
                true,
                Some(""),
                Some("about:blank"),
                Some("tauri://localhost/index.html"),
            ),
            Some(ReloadAction::LoadUri("tauri://localhost/index.html"))
        );
        assert_eq!(
            choose_reload_action(None, false, Some("about:blank"), Some(""), None),
            None
        );
    }

    #[test]
    fn stepped_backoff_and_sliding_window_circuit_breaker() {
        let mut tracker = RecoveryTracker::default();
        let t0 = Instant::now();

        assert_eq!(
            tracker.record_termination("main", t0),
            RecoveryDecision::ReloadAfter {
                delay: Duration::from_millis(500),
                attempt: 1,
            }
        );
        assert_eq!(
            tracker.record_termination("main", t0 + Duration::from_secs(10)),
            RecoveryDecision::ReloadAfter {
                delay: Duration::from_secs(2),
                attempt: 2,
            }
        );
        assert_eq!(
            tracker.record_termination("main", t0 + Duration::from_secs(20)),
            RecoveryDecision::ReloadAfter {
                delay: Duration::from_secs(5),
                attempt: 3,
            }
        );
        assert_eq!(
            tracker.record_termination("main", t0 + Duration::from_secs(30)),
            RecoveryDecision::Suppressed {
                recent_terminations: 3,
            }
        );

        // Another window's budget is independent.
        assert_eq!(
            tracker.record_termination("messages", t0 + Duration::from_secs(30)),
            RecoveryDecision::ReloadAfter {
                delay: Duration::from_millis(500),
                attempt: 1,
            }
        );

        // Once the first attempt falls outside the 60s window, recovery is allowed again.
        assert_eq!(
            tracker.record_termination("main", t0 + Duration::from_secs(60)),
            RecoveryDecision::ReloadAfter {
                delay: Duration::from_secs(5),
                attempt: 3,
            }
        );

        // After a full quiet window, backoff resets to attempt 1.
        assert_eq!(
            tracker.record_termination("main", t0 + Duration::from_secs(121)),
            RecoveryDecision::ReloadAfter {
                delay: Duration::from_millis(500),
                attempt: 1,
            }
        );
    }

    #[test]
    fn window_destroyed_prevents_stale_crosstalk_and_leaves_no_retained_entries() {
        let label = "web-process-recovery-test-window";
        window_destroyed(label);

        let first_id = claim_attachment(label).expect("first attach succeeds");
        assert!(
            claim_attachment(label).is_none(),
            "duplicate attach is ignored"
        );
        assert!(is_current_attachment(label, first_id));

        let t0 = Instant::now();
        let first_token = match schedule_recovery(label, first_id, t0) {
            ScheduleOutcome::ReloadAfter { reload_token, .. } => reload_token,
            other => panic!("expected ReloadAfter, got {other:?}"),
        };
        assert_eq!(
            schedule_recovery(label, first_id, t0 + Duration::from_millis(100)),
            ScheduleOutcome::AlreadyPending
        );

        // Destroying the window invalidates the scheduled timer and leaves no map entries.
        window_destroyed(label);
        {
            let guard = state();
            assert!(!guard.attached.contains_key(label));
            assert!(!guard.pending_reload.contains_key(label));
            assert!(!guard.tracker.attempts.contains_key(label));
        }
        assert!(
            !take_pending_reload(label, first_id, first_token),
            "stale timer must not fire after window destruction"
        );

        // A recreated window gets a fresh instance_id; stale callbacks from first_id are ignored.
        let second_id = claim_attachment(label).expect("recreated window can re-attach");
        assert_ne!(first_id, second_id);
        assert!(!is_current_attachment(label, first_id));
        assert_eq!(
            schedule_recovery(label, first_id, t0 + Duration::from_secs(1)),
            ScheduleOutcome::StaleAttachment
        );
        unclaim_attachment(label, first_id);
        assert!(
            is_current_attachment(label, second_id),
            "stale unclaim must not remove the recreated attachment"
        );

        window_destroyed(label);
    }
}
