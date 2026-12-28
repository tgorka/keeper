//! The voice driving adapter (Epic 62, Story 62.4): every `voice_*` command.
//!
//! **No decisions live here.** The turn's state machine, the silence budget,
//! the phrase's normalisation and length rules, the barge-in order and the
//! re-arm rule are all [`keeper_recordings::voice`]. This module holds one
//! [`Turn`], one port, and one channel; a command translates its arguments
//! into a [`TurnEvent`] or a [`WakePhrase`], hands it to
//! [`Turn::drive`], and streams the resulting [`VoiceStateVm`] to the
//! webview with a `Channel`.
//!
//! # The turn is Rust's from the phrase to the last word (Epic 67, AD-205)
//!
//! Two hops of the hands-free turn used to be the webview's: sending what
//! was heard, and reading the answer aloud. On a phone whose screen is
//! locked the webview does not run, so the turn parked in `Heard` until
//! somebody opened keeper. Now [`transition`] performs [`Effect::SendText`]
//! itself — [`send_spoken`] resolves the target chosen under *Speak to*
//! (`keeper_recordings::voice::target`) and hands the text to the agent send —
//! and the answer's close calls back into [`answer_complete`] (or
//! [`answer_failed`]), which drives the `Speak`. The webview observes the
//! turn through the snapshots it already watches; it drives nothing.
//!
//! # Where the person stopped listening (AD-411, Q10, Q17)
//!
//! When the answer read aloud is an agent's, this module keeps the
//! question's [`HeardMark`] — outside the follow task, so the next
//! question's abort of that task loses nothing. Each sentence handed to
//! the synthesiser adds its end; each utterance the port reports read to
//! its end ([`TurnEvent::SentenceSpoken`]) counts. When a move stops the
//! answer — the stop phrase, a stop by hand, a question asked over it —
//! [`HeardMark::reason`] says so, and the mark goes into the agent's session
//! as a heard row through `hq_ipc::spoken_heard` before anything else
//! (R-HQ-68): the next spoken question — asked over the answer, or after a
//! stop — waits for the row to be written before it is submitted, so the
//! agent's next turn is cut where the person stopped; it waits at most
//! [`HEARD_MARK_WAIT`], then goes without it. The mark is a mark, not a
//! cancel (R44, DW-419).
//!
//! # The one lock, and who never takes it
//!
//! [`voice()`] is a mutex over the turn and its watcher. The port's callbacks
//! — a recogniser result, a finished utterance — arrive on framework threads
//! through [`deliver`], which does **not** take the lock: it spawns the
//! transition onto the async runtime. A port method called from inside the
//! lock (`stop_listening` cancelling a task whose handler answers
//! synchronously with an error) would otherwise re-enter it. The
//! end-of-turn listener's thread is the exception: nothing under the lock
//! waits on it, so [`heard`] takes the lock there, in the order the
//! listener heard, and checks and applies each event in one hold.
//!
//! # The clock
//!
//! `Listening` has a silence budget ([`keeper_recordings::voice::silence_budget`]),
//! and so has `Finishing`, the wait for the recogniser's last words; this
//! module owns the timer that spends it. Every move core says restarts the
//! clock ([`keeper_recordings::voice::restarts_budget`]) gives the turn a new
//! [`Turn::budget`] and, where the new state has a budget, arms one sleep
//! stamped with it. A sleep that wakes to find the budget replaced does
//! nothing — the person spoke, or stopped, before it mattered — and the
//! check and the `Silence` it feeds are one hold of the lock.
//!
//! # Every target
//!
//! iOS has a port ([`crate::voice_ios`]), so does macOS
//! ([`crate::voice_macos`], Story 63.4) and so does Android
//! (`crate::voice_android`, Epic 98 story 98.4); every other target holds
//! [`AbsentPort`], whose every answer is [`VoiceUnavailable::Unsupported`],
//! so the command list is identical everywhere and a desktop that asks gets
//! a sentence rather than "command not found" (AD-27, the `sessions_ipc`
//! twin pattern with the twin folded into the port).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use keeper_core::failure::FailureOperation;
use keeper_core::registry;
use keeper_core::vm::{IpcError, IpcErrorCode, VoiceStateVm, VoiceUnavailableVm, VoiceWakeVm};
use keeper_hq_client::sessions::AgentSessionRef;
use keeper_hq_client::spoken::{HeardMark, HEARD_MARK_WAIT};
use keeper_recordings::voice::away::{Away, Moment, Screen};
use keeper_recordings::voice::end_of_turn::Heard;
use keeper_recordings::voice::events::VoiceEventKind;
use keeper_recordings::voice::speech::Sentence;
use keeper_recordings::voice::timings::TurnClock;
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
use keeper_recordings::voice::EventSink;
use keeper_recordings::voice::{
    locale, should_rearm, silence_budget, ConsentPort, Effect, Turn, TurnEvent, TurnState,
    VoicePort, WakePhrase,
};
#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
use keeper_recordings::voice::{VoicePlatform, VoiceUnavailable};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

use crate::ipc::{to_ipc_error, AppState};

/// The turn, its port, and the surface watching it.
struct Voice {
    turn: Turn,
    port: Arc<dyn VoicePort>,
    /// The channel `voice_watch` or `voice_start` last registered. One, not
    /// many: the surface is one control, and a second registration from a
    /// remounted pane replaces the first rather than doubling every snapshot.
    watcher: Option<Channel<VoiceStateVm>>,
    /// Which registration `watcher` is, so `voice_unwatch` from an unmount
    /// that lost the race to a remount is a no-op rather than a silencing.
    watch_serial: u64,
    /// The clock points of the spoken turn in progress (AD-411, NFR-114),
    /// written to the voice ring and the app log when it sends.
    clock: TurnClock,
    /// How far the person heard the agent's answer to the question named,
    /// while that question is the turn's (AD-411).
    mark: Option<(u64, HeardMark)>,
    /// The heard mark's send while it may still be in flight: the next
    /// spoken question waits for it (Q10, [`after_mark`]), and so does a
    /// later mark.
    sending_mark: Option<tauri::async_runtime::JoinHandle<()>>,
    /// Where the registry is, kept from [`boot`] for the re-arm hooks
    /// (Epic 65, AD-190) and the spoken send (Epic 67, AD-205): a lifecycle
    /// event, the port's own resume and a `SendText` effect arrive with no
    /// `State` in hand. `None` only before boot.
    data_dir: Option<PathBuf>,
    /// The app, kept from [`boot`] so a change the person did not make here
    /// can be announced to every window ([`VOICE_WAKE_EVENT`]). `None` only
    /// before boot.
    app: Option<AppHandle>,
    /// Whether persisted voice settings (`voice.locale`, `voice.stop_phrase`)
    /// and turn-model loading have been seeded from `data_dir` yet.
    seeded: bool,
    /// Since when the person is away. Only an iPhone, an iPad and a Mac ever say so ([`seen`]).
    away: Away,
    /// How many more looks may arm the phrase again after a return ([`REARMS`]).
    #[cfg(any(test, target_os = "ios", target_os = "macos"))]
    rearms: u8,
}

/// The microphone may come later than the person: one on a cable or in a display wakes in its own time. That
/// is a minute of a Mac's looks and two and a half of an iPhone's, and not for ever, as a refusal may also be
/// here to stay.
#[cfg(any(test, target_os = "ios", target_os = "macos"))]
const REARMS: u8 = 30;

/// Boot handles recorded during `.setup()` without touching SQLite,
/// `platform_port()`, or `voice_availability` on the main startup path.
struct BootConfig {
    app: AppHandle,
    data_dir: PathBuf,
}

static BOOT: Mutex<Option<BootConfig>> = Mutex::new(None);
static VOICE: OnceLock<Mutex<Voice>> = OnceLock::new();

/// The single voice state for the process, initialised lazily on first use.
fn voice() -> MutexGuard<'static, Voice> {
    let lock = VOICE.get_or_init(|| {
        let port = platform_port();
        Mutex::new(Voice {
            turn: Turn::new(port.platform()),
            port,
            watcher: None,
            watch_serial: 0,
            clock: TurnClock::default(),
            mark: None,
            sending_mark: None,
            data_dir: None,
            app: None,
            seeded: false,
            away: Away::default(),
            #[cfg(any(test, target_os = "ios", target_os = "macos"))]
            rearms: 0,
        })
    });
    // A poisoned lock means a transition panicked. The turn is a value the
    // next event overwrites and the watcher a channel; refusing every later
    // command would be the worse failure.
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The booted `data_dir`, read without initialising [`VOICE`] or spawning the
/// platform voice worker.
fn boot_data_dir() -> Option<PathBuf> {
    if let Some(dir) = BOOT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|cfg| cfg.data_dir.clone())
    {
        return Some(dir);
    }
    VOICE.get().and_then(|lock| {
        lock.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .data_dir
            .clone()
    })
}

/// The one iOS port: the same worker answers as [`VoicePort`] and as
/// [`ConsentPort`], so a permission dialog and a capture never race on two
/// threads that each own "the" audio session.
#[cfg(target_os = "ios")]
fn ios_port() -> Arc<crate::voice_ios::IosVoicePort> {
    static PORT: std::sync::LazyLock<Arc<crate::voice_ios::IosVoicePort>> =
        std::sync::LazyLock::new(|| Arc::new(crate::voice_ios::IosVoicePort::new(sink())));
    Arc::clone(&PORT)
}

/// The port for this target.
#[cfg(target_os = "ios")]
fn platform_port() -> Arc<dyn VoicePort> {
    ios_port()
}

/// The consent half for this target (FR-408).
#[cfg(target_os = "ios")]
fn platform_consent() -> Arc<dyn ConsentPort> {
    ios_port()
}

/// The one macOS port (Story 63.4): the same worker answers as [`VoicePort`]
/// and as [`ConsentPort`], for the same reason as on iOS — a permission
/// dialog and a capture never race on two threads.
#[cfg(target_os = "macos")]
fn macos_port() -> Arc<crate::voice_macos::MacVoicePort> {
    static PORT: std::sync::LazyLock<Arc<crate::voice_macos::MacVoicePort>> =
        std::sync::LazyLock::new(|| Arc::new(crate::voice_macos::MacVoicePort::new(sink())));
    Arc::clone(&PORT)
}

/// The port for this target.
#[cfg(target_os = "macos")]
fn platform_port() -> Arc<dyn VoicePort> {
    macos_port()
}

/// The consent half for this target (FR-408).
#[cfg(target_os = "macos")]
fn platform_consent() -> Arc<dyn ConsentPort> {
    macos_port()
}

/// The one Android port (Epic 98, story 98.4): the same object answers as
/// [`VoicePort`] and as [`ConsentPort`], and the plugin's event channel
/// (`voice_android`) hands it what the recogniser and the engine report.
#[cfg(target_os = "android")]
pub(crate) fn android_port() -> Arc<crate::voice_android::AndroidVoicePort> {
    static PORT: std::sync::LazyLock<Arc<crate::voice_android::AndroidVoicePort>> =
        std::sync::LazyLock::new(|| Arc::new(crate::voice_android::AndroidVoicePort::new(sink())));
    Arc::clone(&PORT)
}

/// The port for this target.
#[cfg(target_os = "android")]
fn platform_port() -> Arc<dyn VoicePort> {
    android_port()
}

/// The consent half for this target (FR-408).
#[cfg(target_os = "android")]
fn platform_consent() -> Arc<dyn ConsentPort> {
    android_port()
}

/// The port for this target.
#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
fn platform_port() -> Arc<dyn VoicePort> {
    Arc::new(AbsentPort)
}

/// The consent half for this target: nothing to ask for.
#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
fn platform_consent() -> Arc<dyn ConsentPort> {
    Arc::new(AbsentPort)
}

/// The port every target without one holds: honest, non-panicking,
/// unsupported.
#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
struct AbsentPort;

#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
impl VoicePort for AbsentPort {
    /// No platform to name: this port covers every target without one, and
    /// its one sentence names no device.
    fn platform(&self) -> VoicePlatform {
        VoicePlatform::ABSENT
    }
    fn availability(&self) -> Result<(), VoiceUnavailable> {
        Err(VoiceUnavailable::Unsupported)
    }
    /// No recogniser, so no locale runs and no system locale is worth
    /// naming: the surface this feeds is absent on this target (AD-179).
    fn locales(&self) -> locale::DeviceLocales {
        locale::DeviceLocales::default()
    }
    fn set_locale(&self, _requested: Option<String>) {}
    fn start_listening(&self, _wake: Option<&WakePhrase>) -> Result<(), VoiceUnavailable> {
        Err(VoiceUnavailable::Unsupported)
    }
    fn stop_listening(&self) {}
    /// No synthesiser, so no voice and no language to speak in.
    fn voices(&self) -> Vec<String> {
        Vec::new()
    }
    fn listening(&self) -> String {
        String::new()
    }
    fn detect_language(&self, _text: &str, _constraints: &[String]) -> Option<String> {
        None
    }
    fn speak(&self, _text: &str, _language: &str) -> Result<(), VoiceUnavailable> {
        Err(VoiceUnavailable::Unsupported)
    }
    fn enqueue(&self, _text: &str, _language: &str) -> Result<(), VoiceUnavailable> {
        Err(VoiceUnavailable::Unsupported)
    }
    fn stop_speaking(&self) {}
    /// No synthesiser, so nothing to pause.
    fn pause_speaking(&self) {}
    fn continue_speaking(&self) {}
    /// No recogniser, so nothing to finish.
    fn finish_recognition(&self, _finish: u64) {}
}

#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
impl ConsentPort for AbsentPort {
    fn consent(&self) -> Result<keeper_recordings::voice::Consent, VoiceUnavailable> {
        Err(VoiceUnavailable::Unsupported)
    }
    fn ask(&self, _ask: keeper_recordings::voice::Ask) -> keeper_recordings::voice::Permission {
        keeper_recordings::voice::Permission::Denied
    }
}

/// Where the port delivers what it heard: off the framework thread, onto the
/// runtime, into [`transition`].
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
fn sink() -> EventSink {
    Arc::new(deliver)
}

/// Hand a port event to the turn without taking the lock on the caller's
/// thread.
///
/// A [`TurnEvent::Level`] arrives at most ~25 times a second — the port's
/// `keeper_recordings::voice::level::Meter` is the limiter, so one spawned task
/// per reading is the whole cost here and no coalescing is needed. Every
/// other event is a transition.
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
fn deliver(event: TurnEvent) {
    tauri::async_runtime::spawn(async move {
        match event {
            TurnEvent::Level(level) => meter(level),
            TurnEvent::SentenceSpoken => sentence_spoken(),
            event => transition(event),
        }
    });
}

/// The synthesiser read one utterance of the answer to its end: the
/// question's mark counts it. Not a transition.
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
fn sentence_spoken() {
    let mut voice = voice();
    let question = voice.turn.question();
    if let Some((asked, mark)) = &mut voice.mark {
        if Some(*asked) == question {
            mark.spoken();
        }
    }
}

/// Record one level reading and stream the snapshot if it changed.
///
/// Not a transition: the turn's budget is not replaced and the silence clock is
/// not touched. A level that moved would otherwise re-arm the
/// end-of-utterance pause on every reading, and a room with any noise in it
/// would never let a sentence end.
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
fn meter(level: f32) {
    let mut voice = voice();
    let before = voice.turn.level();
    voice.turn.apply(TurnEvent::Level(level));
    if voice.turn.level() != before {
        push(&mut voice);
    }
}

/// Apply one event, stream the snapshot, and arm the silence clock.
///
/// Since Epic 67 (AD-205) this is also where a [`Effect::SendText`] is
/// carried out: the text the turn heard goes to [`send_spoken`] on the
/// runtime, off this lock — it reads the store and the agents, and the
/// turn's own `note_sent` will want the lock back. The question's
/// generation goes with it, taken from the turn under this lock before
/// anything is awaited: every report of the send carries it back, and only
/// the turn's current question's moves the turn ([`Turn::owns_answer`]).
fn transition(event: TurnEvent) {
    transition_locked(voice(), event);
}

/// [`transition`] under a hold of the lock the caller already took — and
/// checked something under — so nothing moves the turn in between.
fn transition_locked(mut voice: MutexGuard<'static, Voice>, event: TurnEvent) {
    ensure_seeded(&mut voice);
    // Between two looks the screen may have been locked, and a question goes out at once.
    if is_gone() {
        voice.away.seen(Screen::Away, now());
    }
    mind_away(&mut voice);
    let port = Arc::clone(&voice.port);
    let state_before = voice.turn.state().clone();
    let question_before = voice.turn.question();
    let budget_before = voice.turn.budget();
    let before = VoiceEventKind::turn(&state_before);
    let logged = event.clone();
    // When the event reached the turn, before the port carried anything out:
    // where a pause's deciding words are stamped (97.3 #10).
    let heard_ms = crate::voice_log::now_ms();
    let effects = voice.turn.drive(event, port.as_ref());
    let table = voice.turn.table_event().cloned();
    crate::voice_log::transition(
        before,
        &logged,
        table.as_ref(),
        voice.turn.state(),
        &effects,
    );
    let now_ms = crate::voice_log::now_ms();
    let (ended, read) = {
        let Voice { turn, clock, .. } = &mut *voice;
        let ended = clock.observe(&state_before, &logged, turn.state(), &effects, now_ms);
        let read = table.as_ref().map(|table| {
            clock.observe_reading(
                &state_before,
                table,
                turn.state(),
                &effects,
                heard_ms,
                now_ms,
            )
        });
        (ended, read)
    };
    if let Some(ended) = ended {
        crate::voice_log::turn_end(&ended);
    }
    if let Some((pause, spoken)) = read {
        if let Some(pause) = pause {
            crate::voice_log::pause(&pause);
        }
        if let Some(spoken) = spoken {
            crate::voice_log::spoken(&spoken);
        }
    }
    // Where the person stopped: the mark of the question this move stopped
    // the answer to, if it stopped one; a mark whose question is over
    // otherwise is let go.
    let reason = table
        .as_ref()
        .and_then(|table| HeardMark::reason(&state_before, table, &effects));
    let stopped = match voice.mark.take() {
        Some((asked, mark)) if reason.is_some() && Some(asked) == question_before => {
            reason.and_then(|reason| mark.metadata(reason).map(|metadata| (mark, metadata)))
        }
        Some((asked, mark)) if Some(asked) == voice.turn.question() => {
            voice.mark = Some((asked, mark));
            None
        }
        _ => None,
    };
    #[cfg(target_os = "ios")]
    crate::voice_notify::answer(&effects);
    tracing::debug!(state = ?voice.turn.state(), ?effects, "voice: transition");
    let restarts = voice.turn.budget() != budget_before;
    after_change(&mut voice, restarts);
    let heard = effects.into_iter().find_map(|effect| match effect {
        Effect::SendText(text) => Some(text),
        _ => None,
    });
    let question = match (heard, voice.turn.question()) {
        (Some(text), Some(question)) => Some((question, text)),
        _ => None,
    };
    if stopped.is_none() && question.is_none() {
        return;
    }
    let Some(dir) = voice.data_dir.clone() else {
        tracing::warn!("voice: a question or a heard mark before boot; nothing to send it with");
        return;
    };
    if let Some((mark, metadata)) = stopped {
        let earlier = voice.sending_mark.take();
        voice.sending_mark = Some(tauri::async_runtime::spawn(async move {
            after_mark(earlier).await;
            match crate::hq_ipc::spoken_heard(mark.key().clone(), metadata).await {
                Ok(()) => {
                    tracing::info!("voice: told the agent where the person stopped listening")
                }
                Err(error) => {
                    tracing::warn!(
                        target: keeper_telemetry::SHELL_AGENTS_TARGET,
                        message = %error.message,
                        "voice: could not tell the agent where the person stopped listening"
                    );
                }
            }
        }));
    }
    if let Some((question, text)) = question {
        // The mark first: a question — asked over the answer, or after a
        // stop — is submitted only once the mark in flight is in the room
        // (Q10), or once it has waited `HEARD_MARK_WAIT` for it.
        let mark = voice.sending_mark.take();
        drop(voice);
        tauri::async_runtime::spawn(async move {
            after_mark(mark).await;
            send_spoken(&dir, question, text).await;
        });
    }
}

/// Send what the voice turn heard as `question` to the agent chosen under
/// *Speak to* (AD-206, AD-384; 108.2): `voice.target` resolved by
/// `keeper_recordings::voice::target` against the agents of the databases this
/// device holds, then `hq_ipc::send_spoken`, which writes the question into
/// that agent's main conversation through `Hq::spoken_send` and reports back
/// to the turn as the answer grows. Every refusal ends the turn on its
/// sentence and nothing is sent anywhere: nothing chosen, an agent no held
/// database names, the replicas still opening (`Hq::spoken_agents`), and —
/// from the send itself — an agent with several databases and none chosen.
/// The refusal names the person's agent or the agents server, so it is
/// logged under the shell's agents target and stays on this device
/// (R1082-03). No network is reached from here: the agents' half is
/// `hq_ipc`'s.
async fn send_spoken(dir: &Path, question: u64, text: String) {
    // A new question: an earlier one's answer is not this turn's to speak.
    crate::hq_ipc::drop_spoken_answer();
    match spoken_agent(dir).await {
        Ok(agent) => crate::hq_ipc::send_spoken(question, agent, text),
        Err(sentence) => {
            tracing::warn!(
                target: keeper_telemetry::SHELL_AGENTS_TARGET,
                message = %sentence,
                "voice: a spoken question was refused"
            );
            answer_failed(question, sentence);
        }
    }
}

/// The agent a spoken question goes to, or the sentence that says why there
/// is none. The agents are read only when the choice names one: an unset
/// choice is refused without opening the databases.
async fn spoken_agent(dir: &Path) -> Result<String, String> {
    use keeper_recordings::voice::target;
    let chosen = registry::get_voice_target(dir).map_err(|error| error.to_string())?;
    let agents = match chosen
        .as_deref()
        .and_then(keeper_hq_client::spoken::target_agent)
    {
        Some(_) => crate::hq_ipc::spoken_agents()
            .await
            .map_err(|refusal| refusal.message)?,
        None => Vec::new(),
    };
    target::resolve(chosen.as_deref(), &agents).map_err(|refusal| refusal.message().to_owned())
}

/// Wait for the heard mark still being sent, if one is, at most
/// [`HEARD_MARK_WAIT`]: past that what follows goes without it, and the
/// mark goes on sending.
async fn after_mark(sending: Option<tauri::async_runtime::JoinHandle<()>>) {
    let Some(sending) = sending else {
        return;
    };
    if tokio::time::timeout(HEARD_MARK_WAIT, sending)
        .await
        .is_err()
    {
        tracing::warn!("voice: the heard mark is still being sent; what follows goes without it");
    }
}

/// The voice turn's current question, when an answer is its to hear: what a
/// send arming now belongs to.
pub fn question_now() -> Option<u64> {
    voice().turn.question()
}

/// One sentence of the spoken turn's answer to `question` has arrived (Epic
/// 68, AD-214): the agent send calls this from the answer as its
/// segmenter closes each one. The first takes the turn to `Speaking` with a
/// `Speak`; every later one is an `Enqueue` behind it. Only the turn whose
/// question it is moves.
pub fn answer_sentence(question: u64, sentence: Sentence) {
    let mut voice = voice();
    if voice.turn.owns_answer(question) {
        hand(&mut voice, question, sentence.end);
        transition_locked(voice, TurnEvent::AnswerSentence(sentence.text));
    }
}

/// A sentence of the answer to `question`, ending at `end` in its text, is
/// handed to the synthesiser: the question's mark keeps where it ends. Every
/// sentence a turn that owns the answer is handed is spoken or queued — a
/// segmenter's sentence is never blank.
fn hand(voice: &mut Voice, question: u64, end: usize) {
    if let Some((asked, mark)) = &mut voice.mark {
        if *asked == question {
            mark.handed(end);
        }
    }
}

/// The agent's answer to the message `asked` in session `key` began, and
/// it answers `question` (AD-384): from here on, how far the person heard
/// it is kept, while the question is the turn's.
pub fn answer_anchored(question: u64, key: AgentSessionRef, asked: String) {
    let mut voice = voice();
    if voice.turn.owns_answer(question) {
        let mut mark = HeardMark::new(key, asked);
        mark.anchored();
        voice.mark = Some((question, mark));
    }
}

/// The spoken turn's answer to `question` has finished arriving (Epic 67,
/// AD-205; Epic 68, AD-214): the agent send calls this from the answer's
/// clean close with what was left after the last sentence it handed out —
/// the whole answer when nothing was streamed sentence by sentence, nothing
/// when the last sentence closed it. The turn queues the rest, and from
/// here the synthesiser's own end is the turn's end. Only the turn whose
/// question it is moves; a typed conversation's close is nothing here.
pub fn answer_complete(question: u64, rest: Option<Sentence>) {
    let mut voice = voice();
    if voice.turn.owns_answer(question) {
        let rest = rest.map_or_else(String::new, |rest| {
            hand(&mut voice, question, rest.end);
            rest.text
        });
        transition_locked(voice, TurnEvent::AnswerDone(rest));
    }
}

/// The spoken turn's stream for `question` ended without a clean answer —
/// stopped, failed, or never opened (Epic 67, AD-205). The turn ends on
/// `reason`, the sentence the surface shows beside the switch (AD-190) and
/// the ring records, and the microphone is released: a turn left in
/// `Sending` with nothing coming would hold the device open until somebody
/// noticed. Only the turn whose question it is moves.
pub fn answer_failed(question: u64, reason: String) {
    if voice().turn.owns_answer(question) {
        crate::voice_log::record(VoiceEventKind::Refused, Some(reason.clone()));
        transition(TurnEvent::Failed(reason));
    }
}

/// The request for what the turn heard as `question` has left (Story 64.3,
/// AD-186), to the agent named `name`: the agent send calls this as the
/// question leaves. Only a turn in `Heard` whose question it is
/// moves — to `Sending` — so a typed message leaving while no voice turn
/// runs, or an earlier question's send landing late, is nothing here. The
/// moment is stamped on the turn (AD-215), so the surface can count from
/// it.
pub fn note_sent(question: u64, name: &str) {
    let awaiting = {
        let mut voice = voice();
        let awaiting = matches!(voice.turn.state(), TurnState::Heard { .. })
            && voice.turn.owns_answer(question);
        if awaiting {
            voice
                .turn
                .note_sent(name.to_owned(), crate::voice_log::now_ms());
        }
        awaiting
    };
    if awaiting {
        transition(TurnEvent::Sent);
    }
}

/// The first token of the answer to `question` arrived, `after_ms` after
/// the request left (Story 64.3, AD-186; Epic 68, AD-215): the agent send
/// calls this on the answer's first words. Only a turn in `Sending` whose
/// question it is that has not yet seen one moves, so a stream that is not
/// the voice turn's costs a lock and nothing else. The wait is stamped on
/// the turn and recorded in the ring as `first_token` — the provider's
/// seconds, named.
pub fn note_answer_chunk(question: u64, after_ms: u64) {
    let thinking = {
        let mut voice = voice();
        let thinking = matches!(voice.turn.state(), TurnState::Sending { answering: false })
            && voice.turn.owns_answer(question);
        if thinking {
            let after_ms = i64::try_from(after_ms).unwrap_or(i64::MAX);
            if voice.turn.note_first_token(after_ms) {
                crate::voice_log::record(
                    VoiceEventKind::FirstToken,
                    Some(format!("after_ms={after_ms}")),
                );
            }
        }
        thinking
    };
    if thinking {
        transition(TurnEvent::AnswerChunk);
    }
}

/// What every change does once the turn has moved: push the snapshot, tell
/// the end-of-turn listener what the turn is doing now, and — when the move
/// gave the turn a new [`Turn::budget`] — spend the new state's silence
/// budget if it has one.
fn after_change(state: &mut Voice, restarts: bool) {
    push(state);
    // Over the answer the ear listens only on a capture that keeps keeper's
    // voice out; the port is asked only where that matters.
    let echo_free = matches!(
        state.turn.state(),
        TurnState::Speaking | TurnState::Paused { .. }
    ) && state.port.half_duplex().is_none();
    crate::voice_turn_models::ear().follow(state.turn.state(), echo_free);
    if !restarts {
        return;
    }
    if let Some(wait) = silence_budget(state.turn.state(), crate::voice_log::now_ms()) {
        let budget = state.turn.budget();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(wait).await;
            // Checked and spent in one hold: a move in between — a finished
            // sentence taking `Listening` to `Finishing` — would otherwise
            // let this spent budget end the turn that replaced it.
            let voice = voice();
            if voice.turn.budget() == budget {
                transition_locked(voice, TurnEvent::Silence);
            }
        });
    }
}

/// What the end-of-turn listener heard in listening `generation` (AD-411),
/// on its own thread, one event at a time in the order heard: core's
/// [`keeper_recordings::voice::end_of_turn::Ear::admit`] decides, under the
/// lock, whether that listening is still the turn's, writes the clock
/// points to the turn's record, and names the move a finished sentence
/// makes, which is made in the same hold. An unfinished sentence or a
/// failed model is only logged, and the pause decides.
pub fn heard(generation: u64, event: Heard) {
    match &event {
        Heard::Unfinished {
            speech_end_ms,
            score,
        } => {
            tracing::debug!(speech_end_ms, score, "voice: the sentence is not finished");
            return;
        }
        Heard::Failed(error) => {
            tracing::warn!(%error, "voice: the end-of-turn models failed; the pause decides");
            return;
        }
        Heard::UtteranceEnd {
            speech_end_ms,
            score,
        } => tracing::debug!(speech_end_ms, score, "voice: the sentence is finished"),
        Heard::Onset { .. } | Heard::SpeechEnd { .. } => {}
    }
    let mut voice = voice();
    let admitted = crate::voice_turn_models::ear().admit(generation, &event, &mut voice.clock);
    if let Some(event) = admitted {
        transition_locked(voice, event);
    }
}

/// Stream the current snapshot to the watcher, dropping a watcher whose
/// webview has gone.
///
/// Since Story 64.4 the pill window sees every snapshot first
/// (`voice_window::observe`) — a Rust-side fan-out rather than a second
/// registration, because the watcher slot is one deep on purpose and a
/// second `voice_watch` would evict the pane. `observe` only queues onto
/// the main thread, so it is safe under this lock. On the phone the island
/// (`voice_island::observe`, Story 65.5) and the lock-screen banner
/// (`voice_notify::observe`, Story 67.2) are the same fan-out.
fn push(voice: &mut Voice) {
    let snapshot = voice.turn.vm();
    #[cfg(desktop)]
    crate::voice_window::observe(&snapshot);
    #[cfg(target_os = "ios")]
    crate::voice_island::observe(&snapshot);
    #[cfg(target_os = "ios")]
    crate::voice_notify::observe(&snapshot);
    if let Some(channel) = &voice.watcher {
        if channel.send(snapshot).is_err() {
            voice.watcher = None;
        }
    }
}

/// The turn's current snapshot, for a surface that lives in Rust — the tray
/// item's tick (Story 63.5) reads it the way `ipc::recording_snapshot` is
/// read. No decision here; the same projection the watcher streams.
///
/// Before any voice command or trigger has run, answers the default idle
/// snapshot directly without initialising the platform voice worker.
pub fn voice_snapshot() -> VoiceStateVm {
    match VOICE.get() {
        Some(lock) => lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .turn
            .vm(),
        None => VoiceStateVm::Idle {
            wake: None,
            listening_for_wake: false,
            last_wait_ms: None,
        },
    }
}

/// A phrase refusal is the person's input, so it says what to type instead
/// and is `internal` only in the sense the taxonomy has no better word — the
/// message is the point.
fn refused(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: false,
    }
}

/// Whether voice can work right now: `None` when it can, otherwise why, in
/// the sentence the surface shows (FR-402).
///
/// The verdict is logged: it is asked once per surface mount, and it is
/// the one line that tells a log reader whether voice is alive on this
/// phone — a build that shipped without its recogniser was once invisible
/// precisely because nothing wrote this down.
///
/// Asked on the blocking pool, never on the caller's thread: a port may
/// wait for what it has not read yet (Android's first facts, Epic 98 story
/// 98.4), and the thing it waits for may need the main thread.
#[tauri::command]
pub async fn voice_availability() -> Result<Option<VoiceUnavailableVm>, IpcError> {
    tauri::async_runtime::spawn_blocking(availability_now)
        .await
        .map_err(|error| IpcError {
            code: IpcErrorCode::Internal,
            message: format!("voice availability was not answered: {error}"),
            account_id: None,
            retriable: true,
        })?
}

/// [`voice_availability`]'s answer, on the thread that asks — also what the
/// reach surfaces read (`voice_reach::present`).
pub(crate) fn availability_now() -> Result<Option<VoiceUnavailableVm>, IpcError> {
    let port = {
        let mut voice = voice();
        ensure_seeded(&mut voice);
        Arc::clone(&voice.port)
    };
    let refusal = port.availability().err();
    match &refusal {
        Some(why) => tracing::info!(?why, "voice: unavailable"),
        None => tracing::info!("voice: available"),
    }
    refusal
        .as_ref()
        .map(|why| refusal_vm(why, &port.platform()))
        .transpose()
}

/// A refusal as the surface receives it — or, for a question the port could
/// not answer yet (`VoiceUnavailable::answered`: Android before it has read
/// the device), a retriable error, so the surface keeps the question
/// unanswered and draws nothing on it (AD-179).
fn refusal_vm(
    why: &keeper_recordings::voice::VoiceUnavailable,
    platform: &keeper_recordings::voice::VoicePlatform,
) -> Result<VoiceUnavailableVm, IpcError> {
    if why.answered() {
        return Ok(why.vm(platform));
    }
    Err(IpcError {
        code: IpcErrorCode::Internal,
        message: why.message(platform),
        account_id: None,
        retriable: true,
    })
}

/// Register `channel` as the watcher and return its id.
fn watch(voice: &mut Voice, channel: Channel<VoiceStateVm>) -> u64 {
    voice.watch_serial = voice.watch_serial.wrapping_add(1);
    voice.watcher = Some(channel);
    push(voice);
    voice.watch_serial
}

/// Watch the turn without starting one: `channel` receives the current
/// snapshot at once and one after every transition (FR-405 — the surface
/// shows listening whenever the device is open, including for the phrase).
/// Returns an id for [`voice_unwatch`].
#[tauri::command]
pub fn voice_watch(channel: Channel<VoiceStateVm>) -> Result<u64, IpcError> {
    let mut voice = voice();
    ensure_seeded(&mut voice);
    Ok(watch(&mut voice, channel))
}

/// Stop watching. An id that is not the current watcher's — the pane was
/// remounted before its unmount resolved — is a no-op; the turn itself is
/// untouched, because a surface going away does not disarm the phrase.
#[tauri::command]
pub fn voice_unwatch(id: u64) -> Result<(), IpcError> {
    let mut voice = voice();
    if voice.watch_serial == id {
        voice.watcher = None;
    }
    Ok(())
}

/// Start a turn by hand (FR-401, FR-407). Snapshots go to the watcher
/// [`voice_watch`] registered — the surface keeps one stream, and a start
/// that replaced it would leave the wake chip on a dead channel and the
/// pane's unwatch a no-op against a serial it never saw.
#[tauri::command]
pub fn voice_start() -> Result<(), IpcError> {
    transition(TurnEvent::WakeMatched);
    Ok(())
}

/// The one manual stop (AD-212): abandon the turn, whatever state it is in.
/// While the answer is read aloud the turn's `Speaking` arm stops the voice
/// mid-word before the device goes; everywhere else the microphone is
/// released and nothing heard is sent (NFR-51). The mic button in both its
/// stopping faces, the tray item and — from `Speaking` — the hotkey and the
/// deep link all end here, so `port.stop_speaking()` is reached from every
/// control that says "stop".
#[tauri::command]
pub fn voice_stop() -> Result<(), IpcError> {
    transition(TurnEvent::Abandoned);
    Ok(())
}

/// Record the boot handles (`app`, `data_dir`) without blocking `.setup()` on
/// SQLite reads, platform voice-worker creation, or turn-model loading.
///
/// Locale / stop-phrase seeding and turn-model loading run lazily and
/// idempotently on first voice use through [`ensure_seeded`]. Safe to call
/// more than once.
pub fn boot(app: &AppHandle, data_dir: &Path) {
    {
        let mut slot = BOOT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(BootConfig {
            app: app.clone(),
            data_dir: data_dir.to_owned(),
        });
    }
    if let Some(lock) = VOICE.get() {
        let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.data_dir = Some(data_dir.to_owned());
        guard.app = Some(app.clone());
        guard.seeded = false;
    }
}

/// Seed `voice` once from the recorded [`BOOT`] config: hands persisted
/// `voice.locale` to the port, sets `voice.stop_phrase` on the turn, and
/// spawns off-thread turn-model loading where supported. Idempotent and
/// race-free under [`VOICE`].
fn ensure_seeded(voice: &mut Voice) {
    if voice.seeded {
        return;
    }
    if voice.data_dir.is_none() || voice.app.is_none() {
        let boot = BOOT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cfg) = boot.as_ref() {
            if voice.data_dir.is_none() {
                voice.data_dir = Some(cfg.data_dir.clone());
            }
            if voice.app.is_none() {
                voice.app = Some(cfg.app.clone());
            }
        }
    }
    let Some(data_dir) = voice.data_dir.clone() else {
        return;
    };
    seed_from_dir(voice, &data_dir);
    // Load any turn models already on disk off-thread once voice is first used.
    if crate::voice_turn_models::supported() {
        let models_dir = data_dir;
        if let Err(error) = std::thread::Builder::new()
            .name("keeper-turn-models-load".into())
            .spawn(move || {
                crate::voice_turn_models::refresh(&models_dir);
                announce_wake();
            })
        {
            tracing::warn!(%error, "voice: the turn models could not be loaded");
        }
    }
}

/// Pure settings-seeding step for [`ensure_seeded`], factored out so unit
/// tests can verify idempotency and persisted locale / stop-phrase loading
/// without a Tauri `AppHandle`.
fn seed_from_dir(voice: &mut Voice, data_dir: &Path) {
    if voice.seeded {
        return;
    }
    voice.seeded = true;
    match registry::get_voice_locale(data_dir) {
        Ok(requested) => {
            tracing::info!(?requested, "voice: locale choice loaded");
            voice.port.set_locale(requested);
        }
        Err(error) => {
            tracing::warn!(%error, "voice: could not read voice.locale; choosing for the person");
            voice.port.set_locale(None);
        }
    }
    match registry::get_voice_stop_phrase(data_dir) {
        Ok(phrase) => {
            let parsed = WakePhrase::parse_stop(&phrase);
            if let Err(why) = &parsed {
                tracing::warn!(%why, phrase, "voice: the stored stop phrase is refused; no word stops an answer");
            }
            voice.turn.set_stop(parsed.ok());
        }
        Err(error) => {
            tracing::warn!(%error, "voice: could not read voice.stop_phrase; no word stops an answer");
            voice.turn.set_stop(None);
        }
    }
}

/// The wake VM as persisted plus what the port knows about locales: the
/// one in force is core's answer, the list is the port's cache. The stop
/// phrase and the voice target are read as stored; the turn models' line is
/// `voice_turn_models`'s (none where voice runs no turn models).
fn wake_vm(
    data_dir: &std::path::Path,
    enabled: bool,
    phrase: String,
    port: &dyn VoicePort,
) -> Result<VoiceWakeVm, IpcError> {
    let locale_chosen = registry::get_voice_locale(data_dir).map_err(to_ipc_error)?;
    let stop_phrase = registry::get_voice_stop_phrase(data_dir).map_err(to_ipc_error)?;
    let voice_target = registry::get_voice_target(data_dir).map_err(to_ipc_error)?;
    let locale::DeviceLocales { system, on_device } = port.locales();
    // The port's own platform, not one const for every target: a Mac was
    // showing iOS's sentence under its switch (screenshot, 2026-09-04). A
    // capture that could not get voice processing (AD-213) adds the
    // sentence naming the device; `arm` ran first, so the port knows.
    let platform = port.platform();
    let limits = match port.half_duplex() {
        Some(device) => format!(
            "{} {}",
            platform.limits,
            platform.half_duplex_sentence(&device)
        ),
        None => platform.limits.to_owned(),
    };
    Ok(VoiceWakeVm {
        enabled,
        phrase,
        limits,
        locale: locale::in_force(locale_chosen.as_deref(), &system, &on_device),
        locale_chosen,
        on_device_locales: on_device,
        stop_phrase,
        voice_target,
        turn_models: crate::voice_turn_models::state_vm(data_dir),
    })
}

/// The wake VM from the persisted switch and phrase.
fn persisted_wake_vm(data_dir: &Path, port: &dyn VoicePort) -> Result<VoiceWakeVm, IpcError> {
    let enabled = registry::get_voice_wake_enabled(data_dir).map_err(to_ipc_error)?;
    let phrase = registry::get_voice_wake_phrase(data_dir).map_err(to_ipc_error)?;
    wake_vm(data_dir, enabled, phrase, port)
}

/// The wake switch and phrase as persisted (FR-404, FR-405), with the
/// sentence about what listening costs (FR-406) and the recogniser's
/// language (Epic 63). Reads only: whether the device is open is the
/// turn's, streamed over the watcher.
#[tauri::command]
pub fn voice_wake_get(state: State<'_, AppState>) -> Result<VoiceWakeVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let port = {
        let mut voice = voice();
        ensure_seeded(&mut voice);
        Arc::clone(&voice.port)
    };
    persisted_wake_vm(&data_dir, port.as_ref())
}

/// The event every window hears the wake VM on when the turn models' line
/// may have moved with no voice command asking: a models fetch began or
/// ended, the launch load finished, a synced pick landed, the account was
/// forgotten. The webview's voice store mirrors it, so nothing there polls.
pub const VOICE_WAKE_EVENT: &str = "keeper://voice-wake";

/// Re-read `voice.locale` and `voice.stop_phrase` into the live voice port
/// and turn after synced or seeded settings land, and announce the updated
/// wake view model. Never arms listening remotely.
pub(crate) fn settings_applied() {
    // Only synced records call this, and none sync in this window beside the service.
    if crate::hq_ipc::in_daemon_mode() {
        return;
    }
    // Voice nobody has used yet reads both when it is first asked for.
    if VOICE.get().is_none() {
        return;
    }
    {
        let mut voice = voice();
        let Some(data_dir) = voice.data_dir.clone() else {
            return;
        };
        match registry::get_voice_locale(&data_dir) {
            Ok(requested) => voice.port.set_locale(requested),
            Err(error) => {
                tracing::warn!(%error, "voice: could not re-read voice.locale");
            }
        }
        match registry::get_voice_stop_phrase(&data_dir) {
            Ok(phrase) => {
                let parsed = WakePhrase::parse_stop(&phrase);
                if let Err(why) = &parsed {
                    tracing::warn!(%why, phrase, "voice: the stored stop phrase is refused");
                }
                voice.turn.set_stop(parsed.ok());
            }
            Err(error) => {
                tracing::warn!(%error, "voice: could not re-read voice.stop_phrase");
            }
        }
    }
    announce_wake();
}

/// Send the wake VM as it reads now on [`VOICE_WAKE_EVENT`]. What the line
/// says is `keeper_recordings::voice::turn_models`'s; this only says it may have
/// moved — and so may the port's languages and its sentence beside the
/// switch, which Android reads off the device after launch (98.4). Blocking
/// — the line hashes the turn group's files — so a caller on the async
/// runtime runs it through `spawn_blocking`. Nothing before [`boot`].
pub fn announce_wake() {
    let (app, data_dir, port) = {
        let mut voice = voice();
        ensure_seeded(&mut voice);
        let (Some(app), Some(data_dir)) = (voice.app.clone(), voice.data_dir.clone()) else {
            return;
        };
        (app, data_dir, Arc::clone(&voice.port))
    };
    match persisted_wake_vm(&data_dir, port.as_ref()) {
        Ok(vm) => {
            if let Err(error) = app.emit(VOICE_WAKE_EVENT, vm) {
                tracing::warn!(%error, "voice: the turn models' line could not be announced");
            }
        }
        Err(error) => tracing::warn!(
            message = %error.message,
            "voice: the wake settings could not be read to announce the turn models' line"
        ),
    }
}

/// Both clocks, now. The second is the one that goes on while the device sleeps.
fn now() -> Moment {
    #[cfg(target_vendor = "apple")]
    let clock = rustix::time::ClockId::Monotonic;
    #[cfg(not(target_vendor = "apple"))]
    let clock = rustix::time::ClockId::Boottime;
    Moment {
        wall: SystemTime::now(),
        ticks: Duration::try_from(rustix::time::clock_gettime(clock)).unwrap_or_default(),
    }
}

/// Whether the person is seen to be away this moment, where that ends listening at once: on a Mac. A phone's
/// limit is far longer than the time between two looks.
#[cfg(all(target_os = "macos", not(test)))]
fn is_gone() -> bool {
    !crate::mac_session::is_the_persons()
}

#[cfg(not(any(test, target_os = "macos")))]
fn is_gone() -> bool {
    false
}

#[cfg(test)]
use tests::is_gone;

/// Why nothing is listened for now: the person is away for longer than this device allows.
fn over(voice: &Voice) -> Option<&'static str> {
    let limit = voice.turn.platform().away?;
    voice.away.over(limit.after, now).then_some(limit.says)
}

/// Once the person was away for too long no question is taken any more, and the microphone is let go
/// as soon as no turn needs it: at once, or after the answer that is being read.
fn mind_away(voice: &mut Voice) {
    let over = over(voice);
    voice.turn.shut(over);
    if over.is_some() && voice.turn.armed() && matches!(voice.turn.state(), TurnState::Idle) {
        tracing::info!("voice: the person is away for too long; listening ends");
        arm(voice, None);
    }
}

/// Whether it matters where keeper is: a phrase is armed or a turn runs, keeper is away and is to be seen to
/// come back, or it is back and the phrase is still to be armed.
#[cfg(any(test, target_os = "ios", target_os = "macos"))]
pub fn watched() -> bool {
    if VOICE.get().is_none() {
        return false;
    }
    let voice = voice();
    let rests = matches!(
        voice.turn.state(),
        TurnState::Idle | TurnState::Failed { .. }
    );
    voice.turn.armed() || !rests || voice.away.is_open() || voice.rearms > 0
}

/// The system says where keeper is. Away for too long, a question that is still being heard ends here, as
/// a room that talks on would never end it. Back again, the phrase is armed as its switch says. Voice
/// that nobody has used yet has nothing to end.
#[cfg(any(test, target_os = "ios", target_os = "macos"))]
pub fn seen(screen: Screen) {
    told(|away| away.seen(screen, now()));
}

/// The page says that keeper is back on the screen: nothing is refused any more, until the next look.
#[cfg(any(test, target_os = "ios"))]
pub fn back() {
    told(Away::back);
}

/// Whether it is still to be seen that keeper is back.
#[cfg(any(test, target_os = "ios"))]
pub fn return_is_open() -> bool {
    VOICE.get().is_some() && voice().away.is_open()
}

#[cfg(any(test, target_os = "ios", target_os = "macos"))]
fn told(what: impl FnOnce(&mut Away)) {
    if VOICE.get().is_none() {
        return;
    }
    let mut voice = voice();
    let (was_away, was_open) = (voice.away.is_away(), voice.away.is_open());
    what(&mut voice.away);
    mind_away(&mut voice);
    let hears = matches!(
        voice.turn.state(),
        TurnState::Listening { .. } | TurnState::Finishing { .. }
    );
    if let Some(why) = over(&voice).filter(|_| hears) {
        transition_locked(voice, TurnEvent::Failed(why.to_owned()));
        return;
    }
    // Twice for one return: the system may have refused the microphone at the page's word already.
    let is_back = (was_away && !voice.away.is_away()) || (was_open && !voice.away.is_open());
    voice.rearms = if voice.away.is_away() || voice.turn.armed() {
        0
    } else if is_back {
        REARMS
    } else {
        voice.rearms.saturating_sub(1)
    };
    let again = voice.rearms > 0;
    drop(voice);
    if again {
        voice_rearm();
    }
}

/// Arm or disarm the turn for `wake` and carry the effects out on the port.
/// A port that refuses to open for the phrase is reported through the turn,
/// which releases whatever was half-opened; the choice itself stays
/// recorded.
fn arm(voice: &mut Voice, wake: Option<WakePhrase>) {
    // Whoever asks for it: not while the person is away for too long.
    let wake = wake.filter(|_| over(voice).is_none());
    let effects = voice.turn.set_wake(wake);
    let port = Arc::clone(&voice.port);
    match keeper_recordings::voice::perform(&effects, port.as_ref(), voice.turn.wake(), &mut None) {
        Ok(()) => crate::voice_log::armed(voice.turn.wake()),
        Err(why) => {
            let message = why.message(&port.platform());
            crate::voice_log::record(VoiceEventKind::Refused, Some(message.clone()));
            let recovery = voice.turn.drive(TurnEvent::Failed(message), port.as_ref());
            tracing::warn!(
                ?why,
                ?recovery,
                "voice: the port refused to listen for the phrase"
            );
        }
    }
    after_change(voice, true);
}

/// Set the wake switch, phrase and stop phrase (FR-404, FR-405; Epic 67,
/// AD-208): validate both phrases with `keeper-core` — a refusal carries the
/// sentence saying what to type instead, and nothing is persisted — then
/// persist all three, give the turn its stop phrase and arm or disarm it.
/// Returns what was persisted, so the surface shows what will be listened
/// for.
#[tauri::command]
pub fn voice_wake_set(
    state: State<'_, AppState>,
    enabled: bool,
    phrase: String,
    stop_phrase: String,
) -> Result<VoiceWakeVm, IpcError> {
    let parsed = WakePhrase::parse(&phrase).map_err(|why| refused(why.to_string()))?;
    let stop = WakePhrase::parse_stop(&stop_phrase).map_err(|why| refused(why.to_string()))?;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    registry::set_voice_wake_phrase(&data_dir, phrase.trim()).map_err(to_ipc_error)?;
    registry::set_voice_stop_phrase(&data_dir, stop_phrase.trim()).map_err(to_ipc_error)?;
    registry::set_voice_wake_enabled(&data_dir, enabled).map_err(to_ipc_error)?;
    let mut voice = voice();
    ensure_seeded(&mut voice);
    voice.turn.set_stop(Some(stop));
    arm(&mut voice, enabled.then_some(parsed));
    // The person set the phrases and the switch here, and the phrase was
    // armed from them — turning listening off and on is the remedy the
    // re-arm's failure names, so that failure is over (R387, R410). A synced
    // setting keeper refused is another operation's and stands.
    crate::failure_notice::recovered(FailureOperation::VoiceRearm, None);
    let port = Arc::clone(&voice.port);
    wake_vm(&data_dir, enabled, phrase.trim().to_owned(), port.as_ref())
}

/// Choose where a spoken turn goes (Epic 67, AD-206; AD-384): one of the
/// person's agents as `agent:<agent>` (as `voice_agent_targets` lists it,
/// 108.2), or `None` for nothing chosen. Persisted as given under
/// `voice.target`; where a turn actually goes is
/// `keeper_recordings::voice::target::resolve`'s answer at send time, so an agent
/// no database this device holds names is refused.
/// Returns the wake VM, whose `voice_target` is what was stored.
#[tauri::command]
pub fn voice_target_set(
    state: State<'_, AppState>,
    target: Option<String>,
) -> Result<VoiceWakeVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let chosen = target.as_deref().map(str::trim).filter(|id| !id.is_empty());
    registry::set_voice_target(&data_dir, chosen).map_err(to_ipc_error)?;
    let port = {
        let mut voice = voice();
        ensure_seeded(&mut voice);
        Arc::clone(&voice.port)
    };
    persisted_wake_vm(&data_dir, port.as_ref())
}

/// The one-time notice *Speak to* shows once a choice naming one of the
/// agents' old Matrix rooms was cleared at launch (UX-DR-E108-1); `None`
/// once read, or when none was cleared.
#[tauri::command]
pub fn voice_old_target_notice_get(state: State<'_, AppState>) -> Result<Option<String>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    registry::get_voice_old_target_notice(&data_dir).map_err(to_ipc_error)
}

/// The person read *Speak to*'s notice: it is not shown again.
#[tauri::command]
pub fn voice_old_target_notice_dismiss(state: State<'_, AppState>) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    registry::dismiss_voice_old_target_notice(&data_dir).map_err(to_ipc_error)
}

/// Flip the wake switch (Epic 68, Story 68.4, AD-218): the one command the
/// palette, the native menu, Settings › Voice and the tray call, so every
/// surface is one setting. The rule is the pane's switch's
/// (`voice-wake.tsx`'s `save`), kept here so no surface can skip it:
/// switching ON is a deliberate voice act, so the recogniser and the
/// microphone are asked for by name first ([`voice_authorize`], FR-408);
/// what is written is the person's choice whatever the port answered
/// (AD-190) — a refusal is mirrored through the turn by [`arm`], and the
/// switch stays on because keeper arms the phrase itself once the refusal
/// clears. The phrases are the stored ones, already accepted, and go
/// through [`voice_wake_set`] so the flip is that command's path exactly.
/// Returns the wake VM the surface renders the state from.
#[tauri::command]
pub async fn voice_wake_toggle(state: State<'_, AppState>) -> Result<VoiceWakeVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let enabled = !registry::get_voice_wake_enabled(&data_dir).map_err(to_ipc_error)?;
    if enabled {
        // The verdict is the port's to show beside the switch; the surface
        // re-reads availability after the flip, as the locale picker does.
        if let Some(why) = voice_authorize().await? {
            tracing::info!(?why, "voice: listening switched on under a refusal");
        }
    }
    let phrase = registry::get_voice_wake_phrase(&data_dir).map_err(to_ipc_error)?;
    let stop_phrase = registry::get_voice_stop_phrase(&data_dir).map_err(to_ipc_error)?;
    voice_wake_set(state, enabled, phrase, stop_phrase)
}

/// Whether this build has a voice port at all (AD-179), for the gates that
/// are asked often — the palette per keystroke, the menus per build — and
/// so without the log line [`voice_availability`] writes once per surface
/// mount. The same answer `voice_reach::present` reads: only
/// `Unsupported` is absence; every other refusal is a surface with a
/// sentence.
///
/// On macOS/iOS the compiled platform port is always present (never answers
/// `Unsupported`), and on targets with `AbsentPort` it is always absent —
/// answering without waking the voice worker or blocking menu/palette setup
/// on a synchronous `availability()` probe.
pub fn port_present() -> bool {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    {
        true
    }
    #[cfg(target_os = "android")]
    {
        let port = {
            let mut voice = voice();
            ensure_seeded(&mut voice);
            Arc::clone(&voice.port)
        };
        !matches!(
            port.availability(),
            Err(keeper_recordings::voice::VoiceUnavailable::Unsupported)
        )
    }
    #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
    {
        false
    }
}

/// Choose the recogniser's language (Epic 63): `None` is "choose for me".
/// Persisted as given and handed to the port, which asks
/// `keeper_recordings::voice::locale::choose` whether it can run here — a
/// language that cannot is recorded and refused, never silently replaced
/// by one that can, and the refusal names the ones that can. While the
/// phrase is listening, it is re-armed so the new language takes effect on
/// the next request rather than the next launch; while it was refused, a
/// language that can run here is what clears the refusal, and the phrase
/// is armed again by AD-190's rule ([`rearm_locked`]). Returns the wake VM,
/// whose `locale` is the one now in force.
#[tauri::command]
pub fn voice_locale_set(
    state: State<'_, AppState>,
    locale: Option<String>,
) -> Result<VoiceWakeVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let requested = locale
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned);
    registry::set_voice_locale(&data_dir, requested.as_deref()).map_err(to_ipc_error)?;
    let mut voice = voice();
    ensure_seeded(&mut voice);
    voice.port.set_locale(requested);
    // Only the device held for the phrase is restarted here. Mid-turn the
    // new language reaches the request the turn's own end re-arms; a
    // `set_wake` there would touch nothing but replace the turn's budget,
    // and restart the silence clock of the turn in progress.
    if matches!(voice.turn.state(), TurnState::Idle) && voice.turn.armed() {
        let wake = voice.turn.wake().cloned();
        arm(&mut voice, wake);
    } else {
        rearm_locked(&mut voice, &data_dir)?;
    }
    let enabled = registry::get_voice_wake_enabled(&data_dir).map_err(to_ipc_error)?;
    let phrase = registry::get_voice_wake_phrase(&data_dir).map_err(to_ipc_error)?;
    let port = Arc::clone(&voice.port);
    wake_vm(&data_dir, enabled, phrase, port.as_ref())
}

/// Arm the phrase again from the persisted choice when AD-190's rule says
/// so (Epic 65, Story 65.2): the switch is on, nothing is listening for it,
/// and the port no longer refuses. The three facts are gathered here — the
/// registry's `voice.wake_enabled`, [`Turn::armed`], the port's availability
/// — and `keeper_recordings::voice::should_rearm` decides. Returns whether an arm
/// was run; a refused arm is reported through the turn as ever.
fn rearm_locked(voice: &mut Voice, data_dir: &Path) -> Result<bool, IpcError> {
    if over(voice).is_some() {
        tracing::debug!("voice: not re-arming while the person is away for too long");
        return Ok(false);
    }
    let intent = registry::get_voice_wake_enabled(data_dir).map_err(to_ipc_error)?;
    let armed = voice.turn.armed();
    // Short-circuit before probing `port.availability()`: when wake is off
    // (the default) or already armed, `should_rearm` is always false and we
    // must not probe the OS speech/microphone stack on every window focus.
    if !should_rearm(intent, armed, true) {
        tracing::debug!(intent, armed, "voice: not re-arming");
        return Ok(false);
    }
    let cleared = voice.port.availability().is_ok();
    if !should_rearm(intent, armed, cleared) {
        tracing::debug!(intent, armed, cleared, "voice: not re-arming");
        return Ok(false);
    }
    let phrase = registry::get_voice_wake_phrase(data_dir).map_err(to_ipc_error)?;
    let parsed = WakePhrase::parse(&phrase).map_err(|why| refused(why.to_string()))?;
    tracing::info!("voice: the refusal cleared; arming the phrase again");
    arm(voice, Some(parsed));
    Ok(true)
}

/// The re-arm entry point for what arrives with no `State` in hand: keeper
/// back in front (`lifecycle::came_back` on the phone and the main
/// window's focus on the desktop) and the port's own resume. Never takes the
/// lock on the caller's thread — the port's worker would deadlock on its
/// own `start_listening`, and the event loop should not wait on a probe —
/// so the work is spawned onto the runtime, the way [`deliver`] does.
/// Before [`boot`] there is nothing to read, and nothing happens.
pub fn voice_rearm() {
    tauri::async_runtime::spawn(async {
        let Some(data_dir) = boot_data_dir() else {
            return;
        };
        // Fast path before waking `VOICE` or probing `availability`: when
        // `voice.wake_enabled` is off (default), focus/resume does no voice
        // work at all.
        match registry::get_voice_wake_enabled(&data_dir) {
            Ok(false) => {
                tracing::debug!("voice: wake disabled; skipping re-arm without waking port");
                crate::failure_notice::rearm_finished(Ok(false));
                return;
            }
            Ok(true) => {}
            Err(error) => {
                let ipc = to_ipc_error(error);
                crate::failure_notice::rearm_finished(Err(&ipc.message as &dyn std::fmt::Display));
                return;
            }
        }
        let mut voice = voice();
        ensure_seeded(&mut voice);
        let outcome = rearm_locked(&mut voice, &data_dir);
        // Only a re-arm that armed clears its failure; one that had nothing
        // to do proves nothing (R410).
        crate::failure_notice::rearm_finished(match &outcome {
            Ok(armed) => Ok(*armed),
            Err(error) => Err(&error.message as &dyn std::fmt::Display),
        });
    });
}

/// Ask for the recogniser and the microphone, by name, once, with the reason
/// the plist strings give — on this deliberate act and never at launch
/// (FR-408, AD-171). `None` when both are granted; otherwise why not, in the
/// sentence the surface shows with its remedy. A grant is one of the four
/// things that clear a refusal (AD-190), so it is followed by
/// [`rearm_locked`]: a phrase the person chose while the microphone was
/// not yet allowed is armed here, without the switch being touched.
///
/// `async` on purpose: a sync command runs on the main thread, and the OS
/// draws its permission dialog there — the first-boot hang `lib.rs` records
/// for the notification prompt. `spawn_blocking` keeps the wait off it while
/// the port's worker blocks on the answer. When to ask, and in which order,
/// is `keeper_recordings::voice::authorization`; this is the call site.
#[tauri::command]
pub async fn voice_authorize() -> Result<Option<VoiceUnavailableVm>, IpcError> {
    let consent = platform_consent();
    let verdict = tauri::async_runtime::spawn_blocking(move || {
        keeper_recordings::voice::authorize(consent.as_ref())
    })
    .await
    .map_err(|error| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("the permission request did not finish: {error}"),
        account_id: None,
        retriable: true,
    })?;
    let mut voice = voice();
    ensure_seeded(&mut voice);
    let platform = voice.port.platform();
    if verdict.is_ok() {
        if let Some(data_dir) = voice.data_dir.clone() {
            rearm_locked(&mut voice, &data_dir)?;
        }
    }
    verdict
        .err()
        .as_ref()
        .map(|why| refusal_vm(why, &platform))
        .transpose()
}

/// Story 68.1 (AD-212), the failure shape Epic 67 must not repeat: every
/// control that says "stop" is driven through the shell's own entry points
/// — the button's command, the tray's toggle, the hotkey's and the deep
/// link's talk — against a port that counts `stop_speaking`, so the fact
/// tested is that the synthesiser is told to stop, not that the turn ended.
/// Story 68.3 (AD-214) drives the stream's entry points the same way:
/// `answer_sentence`, `answer_complete`, and the button's stop over them.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use keeper_recordings::voice::away::{LISTENS_AWAY, MAC, PHONE};
    use keeper_recordings::voice::{VoicePlatform, VoiceUnavailable};
    use keeper_recordings::voice_reach::ReachAsk;

    use super::*;

    /// A port that answers every ask, keeps what it was told to say —
    /// `speak:` and `enqueue:` prefixed, so the two calls stay apart — and
    /// counts what it was told to stop, availability probes, and locale sets.
    #[derive(Default)]
    struct CountingPort {
        stopped_speaking: AtomicUsize,
        availability_calls: AtomicUsize,
        locales_set: Mutex<Vec<Option<String>>>,
        spoken: Mutex<Vec<String>>,
        /// Whether it was last told to listen, or to let the microphone go.
        microphone: AtomicBool,
        /// A Mac otherwise.
        is_phone: bool,
        /// How often it still answers that no microphone is there.
        absent: AtomicUsize,
    }

    static GONE: AtomicBool = AtomicBool::new(false);

    pub(super) fn is_gone() -> bool {
        GONE.load(Ordering::SeqCst)
    }

    /// Work that was begun on the runtime is done within a few seconds.
    fn wait(done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("not done in time");
    }

    impl VoicePort for CountingPort {
        fn platform(&self) -> VoicePlatform {
            if self.is_phone {
                VoicePlatform::IOS
            } else {
                VoicePlatform::MACOS
            }
        }
        fn availability(&self) -> Result<(), VoiceUnavailable> {
            self.availability_calls.fetch_add(1, Ordering::SeqCst);
            let less = |left: usize| left.checked_sub(1);
            let absent = self
                .absent
                .try_update(Ordering::SeqCst, Ordering::SeqCst, less);
            match absent {
                Ok(_) => Err(VoiceUnavailable::NoMicrophone),
                Err(_) => Ok(()),
            }
        }
        fn locales(&self) -> locale::DeviceLocales {
            locale::DeviceLocales::default()
        }
        fn set_locale(&self, requested: Option<String>) {
            self.locales_set.lock().expect("lock").push(requested);
        }
        fn start_listening(&self, _wake: Option<&WakePhrase>) -> Result<(), VoiceUnavailable> {
            self.microphone.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn stop_listening(&self) {
            self.microphone.store(false, Ordering::SeqCst);
        }
        fn voices(&self) -> Vec<String> {
            vec!["en-US".to_owned()]
        }
        fn listening(&self) -> String {
            "en-US".to_owned()
        }
        fn detect_language(&self, _text: &str, _constraints: &[String]) -> Option<String> {
            None
        }
        fn speak(&self, text: &str, _language: &str) -> Result<(), VoiceUnavailable> {
            self.spoken
                .lock()
                .expect("lock")
                .push(format!("speak:{text}"));
            Ok(())
        }
        fn enqueue(&self, text: &str, _language: &str) -> Result<(), VoiceUnavailable> {
            self.spoken
                .lock()
                .expect("lock")
                .push(format!("enqueue:{text}"));
            Ok(())
        }
        fn stop_speaking(&self) {
            self.stopped_speaking.fetch_add(1, Ordering::SeqCst);
        }
        fn pause_speaking(&self) {}
        fn continue_speaking(&self) {}
        fn finish_recognition(&self, _finish: u64) {}
    }

    /// Put `port` behind the process-wide state with a fresh, armed turn,
    /// and take it to `Speaking` the way a real turn gets there.
    fn speaking_on(port: Arc<CountingPort>) {
        {
            let mut voice = voice();
            voice.turn = Turn::new(port.platform());
            voice.port = port;
            voice.turn.set_wake(WakePhrase::parse("hey nixie").ok());
        }
        transition(TurnEvent::WakeMatched);
        transition(TurnEvent::FinalHeard("what time is it".to_owned()));
        transition(TurnEvent::AnswerDone("noon".to_owned()));
        assert_eq!(voice().turn.state(), &TurnState::Speaking);
    }

    /// The three entry points, and what each is: the mic button's command
    /// (`voice_stop`), the tray item (`Toggle`), the hotkey and the deep
    /// link (`Talk`) — and, for contrast, the synthesiser's own end, which
    /// stops nothing because nothing is left to stop. One process-wide
    /// turn, so one test drives them in sequence rather than four tests
    /// racing for it.
    #[test]
    fn the_button_the_tray_and_the_hotkey_each_stop_the_voice_once() {
        let controls: [(&str, fn(), usize); 4] = [
            (
                "the mic button",
                || voice_stop().expect("the button's command"),
                1,
            ),
            (
                "the tray item",
                || crate::voice_reach::reach(ReachAsk::Toggle),
                1,
            ),
            (
                "the hotkey / deep link",
                || crate::voice_reach::reach(ReachAsk::Talk),
                1,
            ),
            (
                "the synthesiser's own end",
                || transition(TurnEvent::Silence),
                0,
            ),
        ];
        for (name, press, stops) in controls {
            let port = Arc::new(CountingPort::default());
            speaking_on(Arc::clone(&port));
            press();
            assert_eq!(
                port.stopped_speaking.load(Ordering::SeqCst),
                stops,
                "{name}: how often the synthesiser is told to stop"
            );
            let voice = voice();
            assert_eq!(voice.turn.state(), &TurnState::Idle, "{name} ends the turn");
            assert!(
                voice.turn.microphone_open(),
                "{name}: the phrase is listening again afterwards"
            );
        }
    }

    /// Story 68.3's shell claim: the stream's sentences reach the port as one
    /// `speak` and then `enqueue`s; the close queues the rest and closes the
    /// answer; and a Stop pressed after the first sentence tells the
    /// synthesiser to stop once — which is what drops the queue — so the
    /// second is never spoken and the phrase listens again.
    #[test]
    fn three_chunks_become_two_utterances_and_a_stop_leaves_the_second_unspoken() {
        let port = Arc::new(CountingPort::default());
        {
            let mut voice = voice();
            voice.turn = Turn::new(port.platform());
            voice.port = Arc::clone(&port) as Arc<dyn VoicePort>;
            voice.turn.set_wake(WakePhrase::parse("hey nixie").ok());
        }
        transition(TurnEvent::WakeMatched);
        transition(TurnEvent::FinalHeard("tell me something".to_owned()));
        let question = question_now().expect("the question is out");
        note_sent(question, "nixie");
        note_answer_chunk(question, 2_000);
        // The answer, as a segmenter cuts it: three chunks close two
        // sentences and leave a tail for the close.
        let mut segmenter = keeper_recordings::voice::speech::Segmenter::new();
        for chunk in ["The sky is", " blue. The grass", " is green. And"] {
            for sentence in segmenter.push(chunk) {
                answer_sentence(question, sentence);
            }
        }
        assert_eq!(
            *port.spoken.lock().expect("lock"),
            vec![
                "speak:The sky is blue.".to_owned(),
                "enqueue:The grass is green.".to_owned()
            ]
        );
        assert_eq!(voice().turn.state(), &TurnState::Speaking);
        assert_eq!(port.stopped_speaking.load(Ordering::SeqCst), 0);

        // Stop pressed after the first sentence: the button's command.
        voice_stop().expect("the button's command");
        assert_eq!(port.stopped_speaking.load(Ordering::SeqCst), 1);
        {
            let voice = voice();
            assert_eq!(voice.turn.state(), &TurnState::Idle);
            assert!(voice.turn.microphone_open(), "the phrase listens again");
        }
        // The stream's late close reaches an idle turn: nothing more is said.
        answer_complete(question, segmenter.flush());
        assert_eq!(port.spoken.lock().expect("lock").len(), 2);
        assert_eq!(voice().turn.state(), &TurnState::Idle);
    }

    /// keeper left the screen `ago`.
    fn left(ago: Duration) {
        let mut voice = voice();
        voice.away = Away::default();
        let wall = SystemTime::now() - ago;
        voice.away.seen(Screen::Away, Moment { wall, ..now() });
    }

    /// Asked of the port, which has the microphone: that keeper calls itself idle lets nothing go.
    #[test]
    fn keeper_too_long_off_the_screen_lets_the_microphone_go_and_takes_no_question() {
        let port = Arc::new(CountingPort {
            is_phone: true,
            ..CountingPort::default()
        });
        let open = || port.microphone.load(Ordering::SeqCst);
        let phrase = || WakePhrase::parse("hey nixie").ok();

        // The answer is read to its end, and then nothing listens.
        speaking_on(Arc::clone(&port));
        left(LISTENS_AWAY - Duration::from_secs(30));
        seen(Screen::Away);
        assert!(open() && watched());
        left(LISTENS_AWAY);
        seen(Screen::Between);
        assert_eq!(voice().turn.state(), &TurnState::Speaking);
        assert_eq!(port.stopped_speaking.load(Ordering::SeqCst), 0);
        // Spoken over, it is neither paused nor answered with another question.
        transition(TurnEvent::SpeechDetected("and tomorrow".to_owned()));
        transition(TurnEvent::FinalHeard("and tomorrow".to_owned()));
        assert_eq!(voice().turn.state(), &TurnState::Speaking);
        transition(TurnEvent::Silence);
        assert!(!open() && !voice().turn.armed());
        // Whoever asks, the phrase is not armed until keeper is back, which is still looked for.
        arm(&mut voice(), phrase());
        assert!(!open() && watched());
        seen(Screen::Front);
        arm(&mut voice(), phrase());
        assert!(open());

        // A question that is still being heard ends, however long the room talks on, and says why.
        transition(TurnEvent::WakeMatched);
        transition(TurnEvent::PartialHeard("and then they said".to_owned()));
        left(LISTENS_AWAY);
        seen(Screen::Away);
        let reason = PHONE.says.to_owned();
        assert_eq!(voice().turn.state(), &TurnState::Failed { reason });
        assert!(!open());

        // Back on the screen the button works at once, by the page's word; and if nobody came back, that
        // word gives no more time.
        back();
        seen(Screen::Away);
        assert!(over(&voice()).is_some());
        back();
        // Nothing is armed and no turn runs, and still it is looked for.
        assert!(return_is_open() && watched());
        seen(Screen::Front);
        assert!(!return_is_open());
        // It is looked for a while longer, as the microphone may come late, and not for ever.
        for _ in 0..REARMS {
            assert!(watched());
            seen(Screen::Front);
        }
        assert!(!watched());
        transition(TurnEvent::WakeMatched);
        transition(TurnEvent::FinalHeard("what time is it".to_owned()));
        assert!(matches!(voice().turn.state(), TurnState::Heard { .. }));
        transition(TurnEvent::Abandoned);

        // Heard while nobody looked, the phrase starts nothing and the microphone goes.
        seen(Screen::Front);
        arm(&mut voice(), phrase());
        left(LISTENS_AWAY);
        transition(TurnEvent::PartialHeard("hey nixie".to_owned()));
        assert_eq!(voice().turn.state(), &TurnState::Idle);
        assert!(!open());
    }

    /// On a Mac it is the lock that counts, at once, and nothing else has to be waited for.
    #[test]
    fn a_locked_mac_lets_the_microphone_go_and_an_unlocked_one_may_listen() {
        let port = Arc::new(CountingPort::default());
        let open = || port.microphone.load(Ordering::SeqCst);
        let phrase = || WakePhrase::parse("hey nixie").ok();

        // Read to its end behind the lock, and then nothing listens, whoever asks.
        speaking_on(Arc::clone(&port));
        seen(Screen::Front);
        assert!(open() && watched());
        seen(Screen::Away);
        assert_eq!(voice().turn.state(), &TurnState::Speaking);
        transition(TurnEvent::Silence);
        assert!(!open() && watched());
        arm(&mut voice(), phrase());
        assert!(!open());

        // Unlocked, it may be armed again, and locked while it only listens it stops there and then.
        seen(Screen::Front);
        arm(&mut voice(), phrase());
        assert!(open());
        seen(Screen::Away);
        assert_eq!(voice().turn.state(), &TurnState::Idle);
        assert!(!open());

        // A question that is being said as the screen locks is not sent, and it is told why.
        seen(Screen::Front);
        transition(TurnEvent::WakeMatched);
        transition(TurnEvent::PartialHeard("what time".to_owned()));
        seen(Screen::Away);
        let failed = TurnState::Failed {
            reason: MAC.says.to_owned(),
        };
        assert_eq!(voice().turn.state(), &failed);
        assert!(!open());

        // Nor is one whose last word comes after the lock and before the next look.
        seen(Screen::Front);
        transition(TurnEvent::WakeMatched);
        GONE.store(true, Ordering::SeqCst);
        transition(TurnEvent::FinalHeard("what time is it".to_owned()));
        GONE.store(false, Ordering::SeqCst);
        assert_eq!(voice().turn.state(), &failed);
        assert!(!open());
    }

    /// By the switch and nobody's hand, and also when the microphone wakes later than the person.
    #[test]
    fn an_unlocked_mac_arms_its_phrase_again_once_the_microphone_is_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        registry::set_voice_wake_enabled(dir.path(), true).expect("enable wake");
        registry::set_voice_wake_phrase(dir.path(), "hey nixie").expect("set wake phrase");
        let port = Arc::new(CountingPort::default());
        let open = || port.microphone.load(Ordering::SeqCst);
        speaking_on(Arc::clone(&port));
        voice().data_dir = Some(dir.path().to_path_buf());
        seen(Screen::Away);
        transition(TurnEvent::Silence);
        assert!(!open());

        port.absent.store(2, Ordering::SeqCst);
        for asked in 1..=3 {
            assert!(!open() && watched());
            seen(Screen::Front);
            wait(|| port.availability_calls.load(Ordering::SeqCst) >= asked);
        }
        wait(open);
        assert!(voice().turn.armed());
        // Armed, no look asks for it again.
        seen(Screen::Front);
        assert_eq!(voice().rearms, 0);
    }

    #[test]
    fn lazy_seed_loads_persisted_locale_once_and_rearm_skips_probe_when_unarmed() {
        let dir = tempfile::tempdir().expect("tempdir");
        registry::set_voice_locale(dir.path(), Some("en-US")).expect("set locale");
        registry::set_voice_stop_phrase(dir.path(), "stop").expect("set stop phrase");

        let port = Arc::new(CountingPort::default());
        let mut state = Voice {
            turn: Turn::new(port.platform()),
            port: Arc::clone(&port) as Arc<dyn VoicePort>,
            watcher: None,
            watch_serial: 0,
            clock: TurnClock::default(),
            mark: None,
            sending_mark: None,
            data_dir: Some(dir.path().to_path_buf()),
            app: None,
            seeded: false,
            away: Away::default(),
            rearms: 0,
        };

        // Lazy seed applies persisted locale once and is idempotent.
        seed_from_dir(&mut state, dir.path());
        seed_from_dir(&mut state, dir.path());
        assert_eq!(
            *port.locales_set.lock().expect("lock"),
            vec![Some("en-US".to_owned())]
        );

        // With `voice.wake_enabled` unset/false (default), re-arm skips probing
        // `port.availability()` completely.
        assert!(!rearm_locked(&mut state, dir.path()).expect("rearm disabled"));
        assert_eq!(port.availability_calls.load(Ordering::SeqCst), 0);

        // Once wake is enabled, re-arm probes once and arms the phrase.
        registry::set_voice_wake_enabled(dir.path(), true).expect("enable wake");
        registry::set_voice_wake_phrase(dir.path(), "hey keeper").expect("set wake phrase");
        assert!(rearm_locked(&mut state, dir.path()).expect("rearm enabled"));
        assert_eq!(port.availability_calls.load(Ordering::SeqCst), 1);
        assert!(state.turn.armed());

        // Subsequent focus/resume while already armed skips probing too.
        assert!(!rearm_locked(&mut state, dir.path()).expect("rearm already armed"));
        assert_eq!(port.availability_calls.load(Ordering::SeqCst), 1);
    }
}
