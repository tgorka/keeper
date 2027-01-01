//! Automatic recovery when a Linux WebKitGTK `WebKitWebProcess` terminates
//! unexpectedly (crash or memory-limit kill).
//!
//! Without a `web-process-terminated` handler, a killed `WebKitWebProcess` leaves
//! keeper's window permanently blank (`#131e19`) and causes Quit to wait out
//! `close_work`'s timeout because the dead renderer can never answer a flush.
//!
//! On Linux, [`plugin`] attaches `connect_web_process_terminated` to every
//! interactive desktop WebView (`main`, `journey-*`, `messages`, `voice`,
//! `quick-capture*`; offscreen `print-*` views are skipped). When WebKit reports
//! a termination whose reason is not `TerminatedByApi`:
//!
//! 1. The event is logged with the window label and `WebProcessTerminationReason`.
//! 2. [`crate::close_work::renderer_terminated`] and [`crate::core_ipc::close_webview`]
//!    release the dead renderer's state immediately so Quit never hangs or blocks
//!    on a dead page.
//! 3. Unless keeper is stopping, a reload is scheduled on the GTK main loop with
//!    stepped backoff (`500 ms`, `2 s`, `5 s`) and a sliding crash-loop breaker
//!    (at most 3 automatic reloads per window in 60 s).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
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

/// Pure, clock-injected crash-loop tracker per window label.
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

#[derive(Default)]
struct RecoveryState {
    tracker: RecoveryTracker,
    attached: BTreeSet<String>,
    pending_reload: BTreeSet<String>,
    generations: BTreeMap<String, u64>,
}

static STATE: LazyLock<Mutex<RecoveryState>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, RecoveryState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScheduleOutcome {
    AlreadyPending,
    ReloadAfter {
        delay: Duration,
        attempt: usize,
        generation: u64,
    },
    Suppressed {
        recent_terminations: usize,
    },
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn claim_attachment(label: &str) -> bool {
    let mut guard = state();
    guard.attached.insert(label.to_owned())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unclaim_attachment(label: &str) {
    let mut guard = state();
    guard.attached.remove(label);
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn schedule_recovery(label: &str, now: Instant) -> ScheduleOutcome {
    let mut guard = state();
    if guard.pending_reload.contains(label) {
        return ScheduleOutcome::AlreadyPending;
    }
    match guard.tracker.record_termination(label, now) {
        RecoveryDecision::ReloadAfter { delay, attempt } => {
            guard.pending_reload.insert(label.to_owned());
            let generation = guard.generations.get(label).copied().unwrap_or(0);
            ScheduleOutcome::ReloadAfter {
                delay,
                attempt,
                generation,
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
fn take_pending_reload(label: &str, generation: u64) -> bool {
    let mut guard = state();
    let current = guard.generations.get(label).copied().unwrap_or(0);
    if current != generation {
        return false;
    }
    guard.pending_reload.remove(label)
}

/// Called from `WindowEvent::Destroyed` so recreated windows with the same label
/// re-attach cleanly and any stale pending reload timer becomes a no-op.
pub(crate) fn window_destroyed(label: &str) {
    let mut guard = state();
    guard.tracker.clear(label);
    guard.attached.remove(label);
    guard.pending_reload.remove(label);
    let next = guard
        .generations
        .get(label)
        .copied()
        .unwrap_or(0)
        .wrapping_add(1);
    guard.generations.insert(label.to_owned(), next);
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

/// Connect WebKitGTK's `web-process-terminated` signal once for `webview`.
#[cfg(target_os = "linux")]
pub(crate) fn attach(webview: &tauri::Webview<tauri::Wry>) {
    use gtk::glib;
    use gtk::prelude::ObjectExt as _;
    use tauri::Manager as _;
    use webkit2gtk::{WebProcessTerminationReason, WebViewExt as _};

    let label = webview.label().to_owned();
    if !should_attach(&label) {
        return;
    }
    if !claim_attachment(&label) {
        return;
    }

    let app = webview.app_handle().clone();
    let label_for_hook = label.clone();
    let attached = webview.with_webview(move |platform_wv| {
        let inner = platform_wv.inner();
        let weak_view = inner.downgrade();
        inner.connect_web_process_terminated(move |view, reason| {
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

            // Release the dead renderer's close_work page and Core API watches
            // immediately so Quit never waits on a dead WebProcess.
            crate::close_work::renderer_terminated(&label_for_hook);
            crate::core_ipc::close_webview(&label_for_hook);

            if crate::quitting::stopping() {
                tracing::info!(
                    label = %label_for_hook,
                    "keeper is stopping; skipping webview reload after web process termination"
                );
                return;
            }

            match schedule_recovery(&label_for_hook, Instant::now()) {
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
                    generation,
                } => {
                    tracing::warn!(
                        label = %label_for_hook,
                        attempt,
                        max_attempts = MAX_RECOVERIES_IN_WINDOW,
                        delay_ms = delay.as_millis() as u64,
                        "scheduling automatic webview reload after web process termination"
                    );
                    let fallback_uri = view.uri().map(|uri| uri.to_string());
                    let app_for_reload = app.clone();
                    let label_for_reload = label_for_hook.clone();
                    let weak_for_reload = weak_view.clone();
                    glib::timeout_add_local_once(delay, move || {
                        if !take_pending_reload(&label_for_reload, generation) {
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
                        if live_view.uri().is_some() {
                            live_view.reload();
                        } else if let Some(uri) =
                            fallback_uri.as_deref().filter(|uri| !uri.is_empty())
                        {
                            live_view.load_uri(uri);
                        } else if let Ok(url) = window.url() {
                            live_view.load_uri(url.as_str());
                        } else {
                            tracing::warn!(
                                label = %label_for_reload,
                                "could not determine URI to reload webview after web process termination"
                            );
                            return;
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
        unclaim_attachment(&label);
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
    fn window_destroyed_invalidates_stale_pending_reload_and_allows_reattach() {
        let label = "web-process-recovery-test-window";
        window_destroyed(label);

        assert!(claim_attachment(label));
        assert!(!claim_attachment(label), "duplicate attach is ignored");

        let t0 = Instant::now();
        let generation = match schedule_recovery(label, t0) {
            ScheduleOutcome::ReloadAfter { generation, .. } => generation,
            other => panic!("expected ReloadAfter, got {other:?}"),
        };
        assert_eq!(
            schedule_recovery(label, t0 + Duration::from_millis(100)),
            ScheduleOutcome::AlreadyPending
        );

        // Destroying the window invalidates the scheduled timer and clears attachment.
        window_destroyed(label);
        assert!(
            !take_pending_reload(label, generation),
            "stale timer must not fire after window destruction"
        );
        assert!(claim_attachment(label), "recreated window can re-attach");

        // Clean up global state.
        window_destroyed(label);
    }
}
