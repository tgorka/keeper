//! How keeper ends on a desktop. Every end but a kill comes through here, once:
//!
//! 1. **The pages write what waits** ([`close_work::all_written`]): the composers' drafts,
//!    the notes younger than their autosave's pause, the texts of files nobody saved.
//!    T3 Code's page inside keeper's window (AA/AD-2) writes late as well, and has its
//!    time beside them.
//! 2. **A person who quits is asked** about a recording under way and about what is
//!    unsaved, and may stay. Nobody else is asked.
//! 3. **What runs is put away** ([`put_away`]): the recording, the kept texts, the agent
//!    panels, the search, the device program, the accounts, the sign-in's last answer.
//! 4. The event loop is told to go.
//!
//! None of it runs on the event loop's thread, so a window that hangs holds no recording
//! open.
//!
//! **A stop that comes from the system** ([`by_system`]) is no quit of a person's: a
//! signal (an install, the end of a session), or keeper's background service closing the
//! window's channel. Nobody may be there to answer, and whoever sent it kills what is
//! left. It takes the place of a person's quit that is still being asked about, with all
//! of its own time, and it has a deadline that nothing in keeper can hold up
//! ([`STOPPED_WITHIN`]): a thread of its own ends the process then, with what is on the
//! disk by that time. A kill costs little there: a recording is finished by the rule for a
//! crash, and the texts are on the disk since they were typed.
//!
//! A restart for an update ([`window_relaunch`]) takes the same steps and asks nobody. A
//! Mac's own Quit and the end of its session ask keeper nothing and come to the last
//! event as they are: there the same is done at once ([`exiting`]), but for the pages,
//! which cannot say anything any more: they are heard on the thread that ends then.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager as _};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};

use crate::ipc::{self, AppState};
use crate::kept_texts::{self, Asked};
use crate::{close_work, tray, window_launch};

/// How long a stop by the system takes at most, inside what keeperd waits for its window
/// (`keeper_daemon::headless::WINDOW_EXIT_WITHIN`).
const STOPPED_WITHIN: Duration = Duration::from_secs(14);

/// What is left of it for the way out itself, after everything was put away.
const WAY_OUT: Duration = Duration::from_secs(1);

/// How long the pages have to write what waits.
const WRITTEN_WITHIN: Duration = Duration::from_secs(3);

/// How long the disk may take over the kept texts.
const TEXTS_WITHIN: Duration = Duration::from_secs(3);

/// How long each of what runs beside may take to end.
const SEARCH_WITHIN: Duration = Duration::from_secs(3);
const ACCOUNTS_WITHIN: Duration = Duration::from_secs(3);
const SERVICE_WITHIN: Duration = Duration::from_secs(5);

/// How long the answer may take whether something records or is unsaved.
const LOOKED_WITHIN: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// keeper goes on.
    Open,
    /// A person quits: their pages write, or they are being asked.
    Person,
    /// It ends. There is no way back.
    Ending,
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Open);

/// When a stop by the system is over. Set once.
static STOPS_BY: OnceLock<Instant> = OnceLock::new();

/// All was put away: the event loop may go.
static ENDED: AtomicBool = AtomicBool::new(false);

/// The last act is to have the background service started anew.
static RESTARTS_SERVICE: AtomicBool = AtomicBool::new(false);

static TOKENS: AtomicU32 = AtomicU32::new(0);

/// Go from `from` to `to`; `false` where keeper is somewhere else by now.
fn go(phase: &Mutex<Phase>, from: &[Phase], to: Phase) -> bool {
    let mut phase = phase.lock().unwrap_or_else(PoisonError::into_inner);
    let goes = from.contains(&phase);
    if goes {
        *phase = to;
    }
    goes
}

/// Whether keeper ends, by whoever's word: nothing that must be finished is begun.
pub(crate) fn stopping() -> bool {
    STOPS_BY.get().is_some()
        || *PHASE.lock().unwrap_or_else(PoisonError::into_inner) == Phase::Ending
}

/// Begin what a stop has to find and finish, or nothing once a stop has begun. Both are
/// one step: a stop goes on only behind the lock that is held here, so it never comes
/// between the question and the beginning. `begin` waits for nothing.
pub(crate) fn unless_stopping<T>(begin: impl FnOnce() -> T) -> Option<T> {
    begin_in(&PHASE, STOPS_BY.get().is_some(), begin)
}

fn begin_in<T>(phase: &Mutex<Phase>, stops: bool, begin: impl FnOnce() -> T) -> Option<T> {
    let phase = phase.lock().unwrap_or_else(PoisonError::into_inner);
    let begins = !stops && *phase != Phase::Ending;
    begins.then(begin)
}

/// What a step may take of its own `bound`: all of it, but in a stop by the system no
/// more than is left before the way out.
pub(crate) fn left(bound: Duration) -> Duration {
    left_until(bound, STOPS_BY.get().copied())
}

fn left_until(bound: Duration, stops_by: Option<Instant>) -> Duration {
    stops_by.map_or(bound, |by| {
        let by = by.checked_sub(WAY_OUT).unwrap_or(by);
        bound.min(by.saturating_duration_since(Instant::now()))
    })
}

/// What becomes of the texts nobody saved.
enum Texts {
    /// They stay on the disk and are offered at the next start.
    Stay,
    /// The person was asked about these and quits without them.
    Go(Vec<Asked>),
}

/// The event loop is asked to go with `code`.
pub(crate) fn exit_requested(app: &AppHandle, code: Option<i32>, api: &tauri::ExitRequestApi) {
    if ENDED.load(Ordering::SeqCst) {
        return;
    }
    if code == Some(tauri::RESTART_EXIT_CODE) {
        // Tauri goes on with a restart whatever is answered; this one did not come
        // through `window_relaunch`.
        exiting(app);
        return;
    }
    api.prevent_exit();
    if STOPS_BY.get().is_none() && go(&PHASE, &[Phase::Open], Phase::Person) {
        tauri::async_runtime::spawn(person_quits(app.clone(), code.unwrap_or(0)));
    }
}

/// The first word of every end: whoever holds something writes it, and beside that
/// `also` is carried out, which is the recording's end once there is no way back.
///
/// **All at once, on purpose.** None of the three needs another: the pages write notes,
/// drafts and texts to this disk, T3 Code's page to its own server, and the recorder its
/// own files. One after the other their bounds would add up to more than a stop has, and
/// whoever came last would pay for the others. **All of them are waited for**, each for
/// its own time: what is first done cuts nobody off, and a slow one delays nobody's work.
/// Only then is put away what they write with ([`put_the_rest_away`]).
///
/// Answers the token the pages were told, for [`close_work::unsure`].
async fn all_write(also: impl std::future::Future<Output = ()>) -> u32 {
    let token = TOKENS.fetch_add(1, Ordering::Relaxed) + 1;
    let within = left(WRITTEN_WITHIN);
    let pages = close_work::all_written(token, within);
    // It has a shorter bound of its own (2 s), and this one where less is left.
    #[cfg(target_os = "linux")]
    let t3 = async {
        if !keeper_companion_host::companion_window::write_down().await {
            tracing::warn!("companion page did not confirm draft flush in time");
        }
    };
    #[cfg(not(target_os = "linux"))]
    let t3 = async {};
    each_in_its_time(within, pages, t3, also).await;
    token
}

/// Wait for all three: the first two for `within` at most, the last one as long as it
/// takes itself.
async fn each_in_its_time(
    within: Duration,
    pages: impl std::future::Future<Output = ()>,
    t3: impl std::future::Future<Output = ()>,
    also: impl std::future::Future<Output = ()>,
) {
    let (pages, t3, ()) = tokio::join!(
        tokio::time::timeout(within, pages),
        tokio::time::timeout(within, t3),
        also
    );
    if pages.is_err() || t3.is_err() {
        tracing::warn!("a page did not say in time that all it had is written");
    }
}

/// Run `body`, which may wait for a disk or a lock, for so long at most.
async fn off<T: Send + 'static>(
    what: &'static str,
    within: Duration,
    body: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let done = tokio::time::timeout(within, tauri::async_runtime::spawn_blocking(body)).await;
    match done {
        Ok(Ok(done)) => Some(done),
        Ok(Err(error)) => {
            tracing::warn!(what, %error, "keeper ends: a step failed");
            None
        }
        Err(_) => {
            tracing::warn!(what, "keeper ends: a step took too long and is left");
            None
        }
    }
}

/// Flush every open window's unsaved drafts into `unsaved-files/` (rescue-only;
/// never writes to drive files) and settle the draft store before locking (E01-REQ-23,
/// E01-REQ-24). Uses one shared deadline across all open windows (including any opened
/// mid-flush), companion flush, and disk settle, and fails closed on missing `data_dir`
/// or companion timeout. Does not enter the quit phase or stop recordings.
#[allow(dead_code)] // Reused by Story 2.6 before hiding windows on lock.
pub(crate) async fn flush_for_lock(app: &AppHandle, within: Duration) -> close_work::FlushReport {
    let token = TOKENS.fetch_add(1, Ordering::Relaxed) + 1;
    let flush_turn = kept_texts::turn();
    let deadline = tokio::time::Instant::now() + within;
    let initial_labels: Vec<String> = app.webview_windows().keys().cloned().collect();
    let labels_app = app.clone();
    let data_dir = app
        .state::<AppState>()
        .platform
        .data_dir()
        .map_err(|error| error.to_string());
    let pages = close_work::flush_all(
        close_work::FlushPurpose::Lock,
        initial_labels,
        move || labels_app.webview_windows().keys().cloned().collect(),
        token,
        deadline,
        data_dir,
    );
    #[cfg(target_os = "linux")]
    let t3 = keeper_companion_host::companion_window::write_down();
    #[cfg(not(target_os = "linux"))]
    let t3 = async { true };
    let (mut report, t3_done) = tokio::join!(pages, tokio::time::timeout_at(deadline, t3));
    if !matches!(t3_done, Ok(true)) {
        tracing::warn!("companion page did not confirm draft flush in time before lock");
        report.confirmed = false;
        if !report
            .unanswered_windows
            .iter()
            .any(|label| label == "companion")
        {
            report.unanswered_windows.push("companion".to_owned());
        }
    }
    // Final re-scan of open windows and active turn after both `settle` and companion wait finish
    // so a window opened or a turn switch during companion/settle never slips past confirmation.
    let final_labels: Vec<String> = app.webview_windows().keys().cloned().collect();
    close_work::recheck_open_windows(&mut report, token, flush_turn, &final_labels);
    report
}

async fn person_quits(app: AppHandle, code: i32) {
    let token = all_write(async {}).await;
    let turn_before = kept_texts::turn();
    let looks = app.clone();
    let found = off("look", LOOKED_WITHIN, move || {
        let state = looks.state::<AppState>();
        let unsaved = state
            .platform
            .data_dir()
            .map(|dir| kept_texts::unsaved(&dir));
        (ipc::is_recording(&state), unsaved.unwrap_or_default())
    })
    .await;
    // One that does not answer is being started: that is a recording too.
    let (recording, unsaved) = found.unwrap_or((true, Vec::new()));
    let turn_now = kept_texts::turn();
    let same_turn = turn_now == turn_before;
    let names: Vec<_> = if same_turn {
        unsaved.iter().map(|one| one.name.clone()).collect()
    } else {
        Vec::new()
    };
    let labels: Vec<String> = app.webview_windows().keys().cloned().collect();
    let failed = if same_turn {
        close_work::failed_drafts_for(token, turn_now, labels.iter())
    } else {
        Vec::new()
    };
    let unsure = !same_turn || close_work::unsure(token, labels.iter());
    let Some(message) = window_launch::quit_confirm_message(recording, &names, &failed, unsure)
    else {
        if go(&PHASE, &[Phase::Person], Phase::Ending) {
            end(app, Texts::Go(unsaved), code).await;
        }
        return;
    };
    if stopping() {
        return;
    }
    // Re-validate turn right before showing the native dialog so a turn switch while preparing
    // the prompt never displays the previous person's unsaved or failed draft titles.
    let message = if kept_texts::turn() != turn_now {
        window_launch::quit_confirm_message(recording, &[], &[], true).unwrap_or(message)
    } else {
        message
    };
    // The question stands on the main window, which a quit from the tray finds hidden.
    tray::show_main_window(&app);
    let answered = app.clone();
    app.dialog()
        .message(message)
        .title("Quit keeper?")
        .buttons(MessageDialogButtons::OkCancel)
        .show(move |quits| {
            if !quits {
                RESTARTS_SERVICE.store(false, Ordering::SeqCst);
                // Nothing to go back to where the system ended keeper meanwhile.
                go(&PHASE, &[Phase::Person], Phase::Open);
            } else if go(&PHASE, &[Phase::Person], Phase::Ending) {
                tauri::async_runtime::spawn(end(answered, Texts::Go(unsaved), code));
            }
        });
}

/// End keeper because the system or its background service says so (`why`): nobody is
/// asked. Said twice it is one stop.
pub(crate) fn by_system(app: &AppHandle, why: &'static str) {
    let by = Instant::now() + STOPPED_WITHIN;
    if STOPS_BY.set(by).is_err() {
        return;
    }
    // Before anything else, a word in the log too: that may wait for whoever reads it.
    let armed = std::thread::Builder::new()
        .name("keeper-stops-by".to_owned())
        .spawn(move || go_at_the_deadline(by));
    #[cfg(debug_assertions)]
    if stalls("log") {
        crate::debug_log::hold_for_test();
    }
    #[cfg(debug_assertions)]
    if stalls("loop") {
        let _ = app.run_on_main_thread(|| std::thread::sleep(Duration::from_secs(60)));
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // A person's quit that is carried out already goes on, by this deadline.
        if go(&PHASE, &[Phase::Open, Phase::Person], Phase::Ending) {
            end(app, Texts::Stay, 0).await;
        }
    });
    if let Err(error) = armed {
        tracing::error!(%error, "this stop has no deadline");
    }
    tracing::info!(why, "keeper ends, and asks nobody");
}

/// The deadline's own thread. It takes no lock and writes nothing, not a word of the
/// log either, which may wait for whoever reads it: nothing holds this thread. That
/// keeper went this way is seen at its end, which is by SIGKILL.
fn go_at_the_deadline(by: Instant) {
    while let Some(left) = by.checked_duration_since(Instant::now()) {
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left);
    }
    kill_this_process();
}

/// Not an exit, which waits for whatever hangs: the last resort of a deadline.
fn kill_this_process() {
    #[cfg(unix)]
    {
        use rustix::process::{getpid, kill_process, Signal};
        let _ = kill_process(getpid(), Signal::KILL);
    }
    std::process::abort();
}

/// Put everything away and let the event loop go with `code`.
async fn end(app: AppHandle, texts: Texts, code: i32) {
    put_away(&app, texts).await;
    if RESTARTS_SERVICE.load(Ordering::SeqCst) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        off("service", left(SERVICE_WITHIN), || {
            crate::shell_mode::service_manager(true);
        })
        .await;
    }
    ENDED.store(true, Ordering::SeqCst);
    if code == tauri::RESTART_EXIT_CODE {
        app.request_restart();
    } else {
        app.exit(code);
    }
}

async fn put_away(app: &AppHandle, texts: Texts) {
    all_write(ipc::finish_recording(app)).await;
    put_the_rest_away(app, texts).await;
}

async fn put_the_rest_away(app: &AppHandle, texts: Texts) {
    let held = app.clone();
    off("texts", left(TEXTS_WITHIN), move || {
        let dir = match held.state::<AppState>().platform.data_dir() {
            Ok(dir) => dir,
            Err(error) => return tracing::error!(%error, "the kept texts have no folder"),
        };
        let done = match texts {
            Texts::Stay => kept_texts::settle(&dir).map(|kept| {
                if kept > 0 {
                    tracing::info!(kept, "texts nobody saved stay on this device");
                }
            }),
            Texts::Go(asked) => kept_texts::discard(&dir, asked),
        };
        if let Err(error) = done {
            tracing::error!(%error, "the disk did not take what became of the kept texts");
        }
    })
    .await;
    let accounts = app.clone();
    tokio::join!(
        // The A2UI surfaces' rows still inside a coalescing window reach the sync
        // target's replica outbox (E04 story 1).
        off("panels", left(SEARCH_WITHIN), || {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            crate::a2ui_store::stop_for_quit();
        }),
        off("search", left(SEARCH_WITHIN), || {
            #[cfg(debug_assertions)]
            if stalls("search") {
                std::thread::sleep(Duration::from_secs(60));
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            crate::wire::stop_search_for_quit();
        }),
        // The program of a recording device is told to put away what it has: it may be
        // at hours of sound, so it ends by itself after this process.
        off("device", left(SEARCH_WITHIN), || {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            keeper_daemon::device_source::stop_for_quit();
        }),
        async {
            let state = accounts.state::<AppState>();
            let shut = state.accounts.shutdown_all();
            if tokio::time::timeout(left(ACCOUNTS_WITHIN), shut)
                .await
                .is_err()
            {
                tracing::warn!("the accounts did not shut down in time; exiting anyway");
            }
        },
        crate::hq_ipc::settle(),
    );
}

/// The last event, or a restart that nobody announced: what was not put away yet is put
/// away here and now, on the event loop's own thread, because there is no later.
pub(crate) fn exiting(app: &AppHandle) {
    if ENDED.swap(true, Ordering::SeqCst) {
        return;
    }
    go(&PHASE, &[Phase::Open, Phase::Person], Phase::Ending);
    let all = Duration::from_secs(20);
    tauri::async_runtime::block_on(async {
        // The pages are not waited for: what they say comes by this very thread.
        let away = async {
            ipc::finish_recording(app).await;
            put_the_rest_away(app, Texts::Stay).await;
        };
        if tokio::time::timeout(all, away).await.is_err() {
            tracing::warn!("keeper goes before all was put away");
        }
    });
}

/// Start keeper anew, for an update that is installed: as at any end, and nobody is asked.
#[tauri::command]
pub fn window_relaunch(app: AppHandle) {
    if go(&PHASE, &[Phase::Open], Phase::Ending) {
        tauri::async_runtime::spawn(end(app, Texts::Stay, tauri::RESTART_EXIT_CODE));
    }
}

/// Quit as a person does, and have the background service started anew as the last act:
/// not at all where the person stays after all.
pub(crate) fn then_restart_service(app: &AppHandle) {
    RESTARTS_SERVICE.store(true, Ordering::SeqCst);
    app.exit(0);
}

/// From here on SIGTERM, SIGINT and SIGHUP end keeper as [`by_system`] does. A login
/// session's end sends SIGHUP right after SIGTERM, so one that is not heard would cut the
/// other short.
///
/// Heard on a thread of its own, with a runtime of its own: the deadline of a stop is armed
/// by whoever hears it, so nothing that holds keeper's own runtime up may keep it from being
/// heard.
#[cfg(unix)]
pub(crate) fn follow_signals(app: &AppHandle) {
    let app = app.clone();
    let hears = move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()?;
        if let Some(why) = runtime.block_on(a_signal()) {
            by_system(&app, why);
        }
        // A second one kills nothing either: the handlers stay as long as the process.
        std::io::Result::Ok(())
    };
    let thread = std::thread::Builder::new().name("keeper-signals".to_owned());
    let begun = thread.spawn(move || {
        if let Err(error) = hears() {
            tracing::error!(%error, "keeper cannot hear the signals that end it");
        }
    });
    if let Err(error) = begun {
        tracing::error!(%error, "keeper cannot hear the signals that end it");
    }
}

/// The first signal that ends keeper, by its name; `None` where none can be heard.
#[cfg(unix)]
async fn a_signal() -> Option<&'static str> {
    use tokio::signal::unix::{signal, SignalKind};
    let heard = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    );
    let (Ok(mut terminate), Ok(mut interrupt)) = heard else {
        tracing::error!("keeper cannot hear the signals that end it");
        return None;
    };
    // One that keeper was started not to hear (`nohup`) stays unheard.
    let mut hangup = if ignores_hangup() {
        None
    } else {
        signal(SignalKind::hangup()).ok()
    };
    let hung_up = async {
        match hangup.as_mut() {
            Some(hangup) => hangup.recv().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = terminate.recv() => Some("SIGTERM"),
        _ = interrupt.recv() => Some("SIGINT"),
        _ = hung_up => Some("SIGHUP"),
    }
}

/// Whether this process was started with SIGHUP ignored. Linux says so; elsewhere it is
/// taken not to be.
#[cfg(unix)]
fn ignores_hangup() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|status| hangup_in(&status))
}

/// SIGHUP is signal 1, the lowest bit of the mask.
#[cfg(unix)]
fn hangup_in(status: &str) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .is_some_and(|mask| mask & 1 != 0)
}

/// A debug build's seam (`keeperd/tests/shell_e2e/stop.rs`): `KEEPER_TEST_STALL` names
/// what hangs in this run. A release build has none.
#[cfg(debug_assertions)]
pub(crate) fn stalls(what: &str) -> bool {
    std::env::var("KEEPER_TEST_STALL").is_ok_and(|stalls| stalls == what)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bounds of a stop by the system fit into each other: the recording's, however
    /// long it takes, into keeper's own, and that into keeperd's for its window.
    #[test]
    fn a_stop_by_the_system_fits_into_what_keeperd_waits() {
        use keeper_recorder::status::{QUIT_FINALIZE_TIMEOUT, QUIT_KILL_JOIN_TIMEOUT};
        let recording = QUIT_FINALIZE_TIMEOUT + QUIT_KILL_JOIN_TIMEOUT;
        assert!(recording < STOPPED_WITHIN - WAY_OUT);
        assert!(STOPPED_WITHIN < keeper_daemon::headless::WINDOW_EXIT_WITHIN);
    }

    /// Whatever comes after the recording takes what is left, and a person's quit all.
    #[test]
    fn a_step_takes_what_is_left() {
        let bound = Duration::from_secs(5);
        assert_eq!(left_until(bound, None), bound);
        let by = Instant::now() + Duration::from_secs(60);
        assert_eq!(left_until(bound, Some(by)), bound);
        let by = Instant::now() + WAY_OUT + Duration::from_secs(1);
        assert!(left_until(bound, Some(by)) <= Duration::from_secs(1));
        assert_eq!(left_until(bound, Some(Instant::now())), Duration::ZERO);
    }

    /// A stop by the system takes a person's quit over at any point of it, and the
    /// person's own steps, which come later, find that they are none any more.
    #[test]
    fn a_stop_by_the_system_takes_over_a_quit_that_is_asked_about() {
        let phase = Mutex::new(Phase::Open);
        assert!(go(&phase, &[Phase::Open], Phase::Person));
        assert!(
            !go(&phase, &[Phase::Open], Phase::Person),
            "one quit at a time"
        );
        assert!(go(&phase, &[Phase::Open, Phase::Person], Phase::Ending));
        for late in [Phase::Ending, Phase::Open] {
            assert!(!go(&phase, &[Phase::Person], late), "{late:?}");
        }
        assert_eq!(*phase.lock().expect("phase"), Phase::Ending);
    }

    /// Whoever is done first cuts nobody off, and a slow page of T3 Code neither delays
    /// the end of a recording nor is it cut off by it.
    #[tokio::test(start_paused = true)]
    async fn the_pages_t3_and_the_recording_each_have_their_time() {
        use std::sync::Arc;
        let second = Duration::from_secs(1);
        let within = second * 3;
        // When each was done, in seconds: the pages, T3 Code's, the recording; and all.
        for (takes, done) in [
            ([0, 2, 1], [Some(0), Some(2), Some(1)]),
            ([2, 0, 0], [Some(2), Some(0), Some(0)]),
            ([1, 1, 10], [Some(1), Some(1), Some(10)]),
            // One that hangs has its bound, and the recording is over long before.
            ([0, 60, 1], [Some(0), None, Some(1)]),
        ] {
            let from = tokio::time::Instant::now();
            let ended = Arc::new(Mutex::new([None; 3]));
            let part = |at: usize| {
                let ended = Arc::clone(&ended);
                async move {
                    tokio::time::sleep(second * takes[at]).await;
                    ended.lock().expect("ended")[at] = Some(from.elapsed().as_secs());
                }
            };
            each_in_its_time(within, part(0), part(1), part(2)).await;
            assert_eq!(*ended.lock().expect("ended"), done, "{takes:?}");
            let last = done.map(|at| at.unwrap_or(within.as_secs()));
            assert_eq!(from.elapsed().as_secs(), last[0].max(last[1]).max(last[2]));
        }
    }

    /// A stop waits for what is being begun, and nothing begins behind it.
    #[test]
    fn nothing_begins_once_a_stop_has_begun() {
        let phase = Mutex::new(Phase::Open);
        let begun = AtomicBool::new(false);
        let (started, starts) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                begin_in(&phase, false, || {
                    started.send(()).expect("heard");
                    std::thread::sleep(Duration::from_millis(200));
                    begun.store(true, Ordering::SeqCst);
                })
                .expect("nothing stops yet");
            });
            starts.recv().expect("begins");
            assert!(go(&phase, &[Phase::Open, Phase::Person], Phase::Ending));
            assert!(begun.load(Ordering::SeqCst), "the stop finds it");
        });
        assert_eq!(begin_in(&phase, false, || ()), None);
        assert_eq!(begin_in(&Mutex::new(Phase::Open), true, || ()), None);
        assert_eq!(begin_in(&Mutex::new(Phase::Person), false, || ()), Some(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_keeper_started_under_nohup_is_known() {
        assert!(hangup_in("Name:\tkeeper\nSigIgn:\t0000000000001001\n"));
        assert!(!hangup_in("Name:\tkeeper\nSigIgn:\t0000000000001000\n"));
        assert!(!hangup_in(""));
    }

    /// What keeper sent to sign in is waited for at the last event there is (D-102), and
    /// a desktop's last event finds everything else put away.
    #[test]
    fn every_end_puts_away_and_waits_for_what_was_sent() {
        let source = include_str!("lib.rs");
        let from = source.find("tauri::RunEvent::Exit => {").expect("the end");
        let arm = &source[from..];
        let away = arm
            .find("quitting::exiting(app_handle);")
            .expect("put away");
        let waited = arm.find("hq_ipc::settle_for_quit();").expect("waited for");
        // Android's process ends right there, so nothing may stand before the wait.
        let ends = arm.find("android::end_process();").expect("Android's end");
        assert!(away < waited && waited < ends);
    }
}
