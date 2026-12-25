//! The voice port on macOS (Epic 63, Story 63.4, AD-175; collects DW-219):
//! the thinnest thing over `SFSpeechRecognizer`, `AVAudioEngine` and
//! `AVSpeechSynthesizer` that can carry out what `keeper_core::voice`
//! decides. The second port behind the trait `voice_ios.rs` was the first
//! behind; where the two differ, the difference is named here (AD-175), not
//! discovered by a reader diffing the files.
//!
//! # On the device or not at all (FR-417, NFR-53)
//!
//! Every recognition request sets `requiresOnDeviceRecognition = true`, and
//! [`Worker::availability`] refuses before any request is built when the
//! chosen locale's recogniser cannot work on this Mac. There is no server
//! path in this file: no request without the flag, no retry without it, no
//! fallback. `docs/egress.md` names every destination keeper contacts, and
//! Apple's speech servers are not on it.
//!
//! # Which language
//!
//! On-device recognition exists for a few of `supportedLocales()` — four of
//! sixty-three on the Mac this was measured on, all English, `pl-PL` not
//! among them — so the port does not follow the system locale blindly. It
//! enumerates the supported locales once, classifies each by
//! `supportsOnDeviceRecognition` (0.41 s for all sixty-three, so the answer
//! is cached and refreshed only when the person changes the choice), and
//! hands that list, the system locale and the person's choice
//! (`voice.locale`, via [`VoicePort::set_locale`]) to
//! `keeper_recordings::voice::locale::choose`, which answers the locale to build
//! the recogniser for or the refusal to show. The port decides nothing
//! about the choice; it enumerates and obeys. The OS logs
//! "No Assistant asset for language <id>" once per server-only locale
//! during the enumeration; that is the enumeration working, not a fault.
//!
//! Two absences remain distinct, because the remedies differ (Story 63.3
//! gave the sentences): a locale that `choose` refuses — no recogniser at
//! all, or `supportsOnDeviceRecognition == false`, which is the OS having no
//! on-device asset for the language — is
//! [`VoiceUnavailable::NoOnDeviceRecognition`], naming the locales that
//! can run instead; a recogniser that supports on-device recognition but
//! reports `isAvailable == false` is waiting on Dictation being turned on
//! and its language downloaded under System Settings > Keyboard >
//! Dictation ([`VoiceUnavailable::NoOnDeviceModel`]).
//!
//! # Which voice (Epic 64, Story 64.2, AD-182, AD-188)
//!
//! Recognition and synthesis are different inventories: the same Mac that
//! recognises only English has 180 voices, one of them Polish. So the port
//! never speaks in the default voice. It enumerates the voices' languages
//! once (`AVSpeechSynthesisVoice.speechVoices`, cached beside the locales
//! and refreshed on the same act), detects the answer's dominant language
//! on-device with `NLLanguageRecognizer` constrained to those languages
//! plus the listening one, and `keeper_recordings::voice::speech::choose_voice`
//! answers which language to speak in. The utterance is given
//! `voiceWithLanguage:` for that language explicitly, and a `nil` from it
//! is a refusal, never a fall-through to the default voice. The chosen
//! language and the voice's name are logged at info level, so "utterance
//! voice pl-PL" can be read from the console. No text leaves the device to
//! be classified: `NaturalLanguage` is a system framework with no network
//! path, and `docs/egress.md` gains no destination.
//!
//! # No audio session
//!
//! `AVAudioSession` does not exist on macOS. Everything the iOS port did
//! with it has a named replacement or none:
//!
//! - **Category, activation, ducking:** none. Capture is the engine's input
//!   node and nothing else; keeper does not duck other audio on the Mac.
//! - **Voice processing** is not the session's but the input node's, and
//!   the Mac has it (Epic 68, Story 68.2, AD-213, revising AD-175):
//!   [`start_capture`] enables it before the engine starts, exactly as
//!   the iOS port does. The unit is `kAudioUnitSubType_VoiceProcessingIO`,
//!   whose echo reference on macOS is the output device's mix — Story 22.7
//!   measured the far end dropping ~24 dB on hesperia — so keeper's own
//!   answer is subtracted from what the recogniser hears, and the
//!   microphone stays open while keeper speaks (`MACOS.full_duplex`).
//! - **Barge-in by voice** therefore exists here as on the phone: a
//!   transcript while the `speaking` flag is up is `SpeechDetected` with
//!   its words (a final one `FinalHeard`), and the turn pauses the answer
//!   and decides what the words were (AD-411): the port pauses and continues
//!   the synthesiser when told ([`Worker::pause_speaking`],
//!   [`Worker::continue_speaking`]), keeps the flag up while paused, and
//!   reports each utterance read to its end through the synthesiser's
//!   delegate (`voice_synthesizer`). After an utterance the ears shut for [`TAIL_GATE`], and
//!   what arrives inside the gate is dropped and recorded as
//!   `echo_dropped` with its words (AD-209) — the ring is the measurement
//!   of what this Mac hears of itself.
//! - **Half duplex, for one kind of input.** The unit builds a private
//!   aggregate of the input and output devices, and refuses to sit on an
//!   input that is already an aggregate (BlackHole, Loopback — Story 22.7).
//!   Then the capture is brought up on the plain input node, the refusal
//!   is a `refused` ring row naming the device, and for that capture the
//!   port answers [`VoicePort::half_duplex`] with the device's name, which
//!   core turns into the sentence beside the switch. A transcript while
//!   speaking is then keeper hearing itself, dropped and recorded as
//!   `echo_dropped`, never `SpeechDetected` — the word cannot stop an
//!   answer on such a device; the button, the hotkey and the tray still
//!   do (AD-212). The turn's rule is the platform's and does not change.
//! - **Interruptions:** none are posted. The capture can still die under
//!   the port — `AVAudioEngineConfigurationChangeNotification` when
//!   headphones or a dock change the input, or the engine simply stopping —
//!   and both take the resume path below.
//! - **The microphone grant** is read and asked through `AVAudioApplication`
//!   (`recordPermission`, `requestRecordPermissionWithCompletionHandler:`),
//!   which is macOS 14 and later — the bundle's `minimumSystemVersion` (14,
//!   FluidAudio's floor), so the class is always registered on a Mac keeper
//!   launches on. Were it ever absent, this port reports the grant as denied
//!   and says why at error level rather than failing silently.
//! - **Whether a microphone exists** is the input node's hardware format:
//!   Apple documents a zero sample rate or channel count on
//!   `inputFormatForBus:0` as "input is not enabled" on a Mac with no input
//!   device. That is [`VoiceUnavailable::NoMicrophone`].
//!
//! # One thread owns the frameworks
//!
//! As on iOS: the objc2 bindings are not `Send`, the port must be, so the
//! port is a channel to one worker thread that owns every framework object,
//! and each trait method is a message. Results come back through the
//! [`EventSink`] the port was built with; that sink never touches this
//! thread.
//!
//! # Listening that outlives a request
//!
//! The wake phrase is armed for as long as the person leaves it on, and one
//! `SFSpeechRecognizer` request is not built for that: a task ends on its
//! own after a final result, and a request left running for a long time
//! churns errors. So the **capture** — the engine and its tap — is one
//! long-lived thing, and the **request** is rolled underneath it: the tap
//! appends to whichever request is in [`RequestSlot`] right now, and the
//! worker swaps in a fresh one when core's [`request::rolls`] says so —
//! after [`request::REQUEST_ROLL_AFTER`] at the next quiet moment, at
//! [`request::REQUEST_LONGEST`] regardless — and immediately when a task
//! reports a final result or an error. The microphone never closes for a
//! roll.
//!
//! # A capture that dies is rebuilt, not reported
//!
//! An engine configuration change stops the engine, and so does the system
//! on occasion with no notification at all. A port that reported either as
//! `Failed` would leave the phrase dead after the first pair of headphones.
//! Instead the worker remembers what the turn asked for (`wanted`), tears
//! the dead capture down and rebuilds it — at once for a change, and every
//! [`RESUME_RETRY`] while the request stands if the rebuild is refused. The
//! turn is told nothing: its `Idle { listening_for_wake: true }` is the
//! promise the port is keeping, a few seconds late.
//!
//! # App Nap
//!
//! A listener that is not in front is a candidate for App Nap, which would
//! starve the tap. The worker holds an `NSProcessInfo` activity
//! (`UserInitiatedAllowingIdleSystemSleep`) for exactly as long as a capture
//! is up: it names the reason, it does not keep the Mac awake — a closed
//! lid disconnects the microphone physically and no assertion changes that
//! — and it ends with the capture.
//!
//! # Stale results are not failures
//!
//! Cancelling a recognition task delivers its handler an error. Every
//! request gets a serial, the handler captures it, and a result from a
//! serial that is no longer current is dropped — so a roll and a stop never
//! surface as `Failed`.
//!
//! # Asking (FR-408)
//!
//! [`ConsentPort`] is the second port this type implements: it reads what
//! the OS recorded and shows one dialog at a time. *When* to ask is
//! `keeper_recordings::voice::authorization`; this file never decides it, and
//! [`Worker::availability`] never prompts. The dialogs need the main thread
//! free, so the command that triggers them is `async` and this worker blocks
//! instead.
//!
//! # `unsafe`
//!
//! Every objc2 method on these classes is `unsafe fn`. This file follows the
//! house rule for the shell crate: one `#[allow(unsafe_code)]` function per
//! concern, a `// SAFETY:` comment on each citing the Apple contract it
//! relies on, and a row in the audit inventory in
//! `docs/constraints-and-limitations.md`.
//!
//! # Not compiled where it was written
//!
//! This file was written on a Linux host and gated by the platform-neutral
//! tests only (`keeper-core`'s `voice*` suite and the on-device source scan).
//! Its first compile and first run are on a Mac; the report that shipped it
//! lists both.

#![cfg(target_os = "macos")]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use keeper_recordings::voice::events::VoiceEventKind;
use keeper_recordings::voice::level::{self, Meter};
use keeper_recordings::voice::locale::{self, DeviceLocales};
use keeper_recordings::voice::request::{self, RequestAge};
use keeper_recordings::voice::{
    Ask, Consent, ConsentPort, EventSink, Permission, TurnEvent, VoicePlatform, VoicePort,
    VoiceUnavailable, WakePhrase,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::AnyThread;
use objc2_avf_audio::{
    AVAudioApplication, AVAudioApplicationRecordPermission, AVAudioEngine,
    AVAudioEngineConfigurationChangeNotification, AVAudioPCMBuffer, AVAudioTime, AVSpeechBoundary,
    AVSpeechSynthesisVoice, AVSpeechSynthesizer, AVSpeechUtterance,
};
use objc2_foundation::{
    NSActivityOptions, NSArray, NSError, NSLocale, NSNotification, NSNotificationCenter,
    NSProcessInfo, NSString,
};
use objc2_natural_language::NLLanguageRecognizer;
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask,
    SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
};

/// How often the worker looks at the synthesiser and the capture, and the
/// longest a `stop`/`speak` message waits behind one look.
const SPEAK_POLL: Duration = Duration::from_millis(250);

/// How long after `speakUtterance` the synthesiser is given to report
/// `isSpeaking` before its silence counts as the utterance ending — the
/// queue-to-speaking gap on a cold voice.
const SPEAK_GRACE: Duration = Duration::from_millis(500);

/// How long after an utterance ends the port keeps its ears shut (Epic 67,
/// AD-209; on the Mac since Epic 68, AD-213): every transcript that arrives
/// inside the gate is dropped and recorded as `echo_dropped` with its
/// words, and the turn is told `Silence` only once the gate has passed.
/// Voice processing subtracts the output from the input; it does not
/// cancel it (Apple engineer, forum 665706). The number is the iOS port's
/// — a 2026 field report's ~800 ms — and this Mac's `echo_dropped` rows are
/// what say whether the Mac needs it.
const TAIL_GATE: Duration = Duration::from_millis(800);

/// `kAudioObjectSystemObject`: the CoreAudio object that answers which
/// device is the default input.
const AUDIO_OBJECT_SYSTEM: u32 = 1;
/// `kAudioHardwarePropertyDefaultInputDevice` (`'dIn '`).
const DEFAULT_INPUT_DEVICE: u32 = u32::from_be_bytes(*b"dIn ");
/// `kAudioObjectPropertyName` (`'lnam'`): a device's name as the person sees
/// it in Sound settings — "MacBook Pro Microphone", "BlackHole 2ch".
const OBJECT_NAME: u32 = u32::from_be_bytes(*b"lnam");
/// `kAudioObjectPropertyScopeGlobal` (`'glob'`).
const SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
/// `kAudioObjectPropertyElementMain`.
const ELEMENT_MAIN: u32 = 0;

/// Frames per tap buffer: ~21 ms at the 48 kHz most Mac inputs run at,
/// ~64 ms at 16 kHz. The recogniser takes whatever the input node's format
/// is; the request resamples.
const TAP_FRAMES: u32 = 1024;

/// How often a capture the system took away is tried again while the turn
/// still wants it.
const RESUME_RETRY: Duration = Duration::from_secs(5);

/// Fresh requests that may fail to start in a row before the port stops
/// trying and tells the turn — bounded so a broken recogniser is a sentence,
/// not a loop.
const ROLL_FAILURES_TOLERATED: u32 = 3;

/// The reason the App Nap assertion names; visible in Activity Monitor's
/// "Preventing App Nap" column.
const ACTIVITY_REASON: &str = "keeper is listening for the wake phrase";

/// What the command layer asks the worker to do.
enum Command {
    Availability(SyncSender<Result<(), VoiceUnavailable>>),
    Locales(SyncSender<DeviceLocales>),
    /// The person's choice of locale; `None` is "choose for me".
    SetLocale(Option<String>),
    Consent(SyncSender<Result<Consent, VoiceUnavailable>>),
    Ask {
        ask: Ask,
        reply: SyncSender<Permission>,
    },
    Start {
        hints: Vec<String>,
        reply: SyncSender<Result<(), VoiceUnavailable>>,
    },
    Stop,
    /// The languages this Mac has synthesiser voices for.
    Voices(SyncSender<Vec<String>>),
    /// The locale recognition runs in, for the voice an answer defaults to.
    Listening(SyncSender<String>),
    /// The dominant language of a text, from among `constraints`.
    Detect {
        text: String,
        constraints: Vec<String>,
        reply: SyncSender<Option<String>>,
    },
    Speak {
        text: String,
        language: String,
        reply: SyncSender<Result<(), VoiceUnavailable>>,
    },
    /// A further utterance behind the one out now, on the same synthesiser
    /// (Epic 68, AD-214): no roll, no flag — those happened once, at
    /// `Speak`.
    Enqueue {
        text: String,
        language: String,
        reply: SyncSender<Result<(), VoiceUnavailable>>,
    },
    StopSpeaking,
    /// The turn's `PauseSpeaking` (AD-411), answered once the synthesiser
    /// paused.
    PauseSpeaking(SyncSender<()>),
    /// The turn's `ContinueSpeaking`, answered once it resumed.
    ContinueSpeaking(SyncSender<()>),
    /// The turn's `FinishRecognition` (AD-411): the request's audio ends, so
    /// its task delivers the final words.
    FinishRecognition(u64),
    /// The input device voice processing was refused on for the capture up
    /// now, if any (AD-213).
    HalfDuplex(SyncSender<Option<String>>),
    /// Something that happened to the capture or a request, reported by an
    /// observer or a result handler, to be acted on from the worker's own
    /// thread.
    Audio(AudioNotice),
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioNotice {
    /// `AVAudioEngineConfigurationChangeNotification`: the engine stopped
    /// because its I/O changed (a device, a format).
    EngineChanged,
    /// The recognition task with this serial ended — a final result, or an
    /// error.
    RequestEnded { serial: u64 },
}

/// The macOS [`VoicePort`] and [`ConsentPort`]: a sender to the worker
/// thread.
pub struct MacVoicePort {
    commands: Sender<Command>,
}

impl MacVoicePort {
    /// Start the worker thread and hand it `sink`.
    pub fn new(sink: EventSink) -> Self {
        let (commands, inbox) = mpsc::channel();
        let worker_commands = commands.clone();
        let spawned = std::thread::Builder::new()
            .name("keeper-voice".to_owned())
            .spawn(move || Worker::new(sink, worker_commands).run(inbox));
        if let Err(error) = spawned {
            // The port still exists; every message will find the receiver
            // gone and answer `Unsupported` through `ask`.
            tracing::error!(%error, "voice: could not start the worker thread");
        }
        Self { commands }
    }

    /// Send a request that expects an answer and wait for it; `None` when
    /// the worker is gone.
    fn ask<T>(&self, build: impl FnOnce(SyncSender<T>) -> Command) -> Option<T> {
        let (reply, answer) = mpsc::sync_channel(1);
        if self.commands.send(build(reply)).is_err() {
            tracing::error!("voice: the worker thread is gone");
            return None;
        }
        answer.recv().ok().or_else(|| {
            tracing::error!("voice: the worker thread dropped a reply");
            None
        })
    }

    /// Send a request that expects no answer.
    fn tell(&self, command: Command) {
        if self.commands.send(command).is_err() {
            tracing::error!("voice: the worker thread is gone");
        }
    }
}

impl VoicePort for MacVoicePort {
    fn platform(&self) -> VoicePlatform {
        VoicePlatform::MACOS
    }

    fn availability(&self) -> Result<(), VoiceUnavailable> {
        self.ask(Command::Availability)
            .unwrap_or(Err(VoiceUnavailable::Unsupported))
    }

    fn locales(&self) -> DeviceLocales {
        self.ask(Command::Locales).unwrap_or_default()
    }

    fn set_locale(&self, requested: Option<String>) {
        self.tell(Command::SetLocale(requested));
    }

    fn start_listening(&self, wake: Option<&WakePhrase>) -> Result<(), VoiceUnavailable> {
        let hints = wake
            .map(|w| w.words().map(str::to_owned).collect())
            .unwrap_or_default();
        self.ask(|reply| Command::Start { hints, reply })
            .unwrap_or(Err(VoiceUnavailable::Unsupported))
    }

    fn stop_listening(&self) {
        self.tell(Command::Stop);
    }

    fn voices(&self) -> Vec<String> {
        self.ask(Command::Voices).unwrap_or_default()
    }

    fn listening(&self) -> String {
        self.ask(Command::Listening).unwrap_or_default()
    }

    fn detect_language(&self, text: &str, constraints: &[String]) -> Option<String> {
        let text = text.to_owned();
        let constraints = constraints.to_vec();
        self.ask(|reply| Command::Detect {
            text,
            constraints,
            reply,
        })
        .flatten()
    }

    fn speak(&self, text: &str, language: &str) -> Result<(), VoiceUnavailable> {
        let text = text.to_owned();
        let language = language.to_owned();
        self.ask(|reply| Command::Speak {
            text,
            language,
            reply,
        })
        .unwrap_or(Err(VoiceUnavailable::Unsupported))
    }

    fn enqueue(&self, text: &str, language: &str) -> Result<(), VoiceUnavailable> {
        let text = text.to_owned();
        let language = language.to_owned();
        self.ask(|reply| Command::Enqueue {
            text,
            language,
            reply,
        })
        .unwrap_or(Err(VoiceUnavailable::Unsupported))
    }

    fn stop_speaking(&self) {
        self.tell(Command::StopSpeaking);
    }

    fn pause_speaking(&self) {
        let _ = self.ask(Command::PauseSpeaking);
    }

    fn continue_speaking(&self) {
        let _ = self.ask(Command::ContinueSpeaking);
    }

    fn finish_recognition(&self, finish: u64) {
        self.tell(Command::FinishRecognition(finish));
    }

    fn half_duplex(&self) -> Option<String> {
        self.ask(Command::HalfDuplex).flatten()
    }
}

impl ConsentPort for MacVoicePort {
    fn consent(&self) -> Result<Consent, VoiceUnavailable> {
        self.ask(Command::Consent)
            .unwrap_or(Err(VoiceUnavailable::Unsupported))
    }

    fn ask(&self, ask: Ask) -> Permission {
        // A worker that cannot answer has not asked, and the decision layer
        // treats an answer that is not `Granted` as the refusal it is.
        MacVoicePort::ask(self, |reply| Command::Ask { ask, reply }).unwrap_or(Permission::Denied)
    }
}

/// The request the tap feeds right now. Swapped by the worker on a roll;
/// read by the tap on the audio thread.
type RequestSlot = Mutex<Option<Retained<SFSpeechAudioBufferRecognitionRequest>>>;

/// The long-lived half of listening: the engine capturing into whichever
/// request the slot holds. Outlives every request; dropped only by
/// [`Worker::end_capture`].
struct Capture {
    engine: Retained<AVAudioEngine>,
    slot: Arc<RequestSlot>,
    /// Kept so the block outlives the tap it is installed as.
    _tap: RcBlock<dyn Fn(std::ptr::NonNull<AVAudioPCMBuffer>, std::ptr::NonNull<AVAudioTime>)>,
    /// The configuration-change observer for this engine, removed with it.
    change_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    /// The App Nap assertion, ended with the capture.
    activity: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    /// The input device voice processing was refused on, when it was
    /// (AD-213): this capture is on the plain input node and hears keeper's
    /// own answer. `None` when the unit is on and the Mac is full duplex.
    half_duplex: Option<String>,
}

/// One recognition request and the task answering it. Rolled by
/// [`Worker::roll_request`]; the capture underneath it stays.
struct Recognition {
    /// Held so the task's recogniser outlives the task.
    _recognizer: Retained<SFSpeechRecognizer>,
    request: Retained<SFSpeechAudioBufferRecognitionRequest>,
    task: Retained<SFSpeechRecognitionTask>,
    serial: u64,
    started: Instant,
    /// Milliseconds since the worker's epoch of the last non-empty
    /// transcript, written by the result handler.
    last_heard: Arc<AtomicU64>,
}

/// The worker: owns every framework object, runs on its own thread.
struct Worker {
    sink: EventSink,
    /// The worker's own inbox, for observers and handlers to post notices.
    commands: Sender<Command>,
    epoch: Instant,
    /// What the turn asked for: `Some(hints)` from `start_listening` until
    /// `stop_listening`. The capture follows it, late if the system made it.
    wanted: Option<Vec<String>>,
    capture: Option<Capture>,
    recognition: Option<Recognition>,
    synthesizer: Option<Retained<AVSpeechSynthesizer>>,
    /// The synthesiser's delegate, held because the property is weak.
    delegate: Option<Retained<crate::voice_synthesizer::SpeechDelegate>>,
    /// Whether the turn paused the answer: the flag stays up, and the end
    /// of the answer is not looked for until it continues.
    paused: bool,
    /// The serial of the current request; handlers from older serials are
    /// stale and dropped.
    current: Arc<AtomicU64>,
    /// Whether an utterance is out: raised at `speakUtterance`, dropped
    /// when it ends or is stopped. Read by the result handler on the
    /// recogniser's thread, so a transcript that arrives while it is up is
    /// barge-in and not the person's next question (AD-208, AD-213).
    speaking: Arc<AtomicBool>,
    /// When the current utterance was handed to the synthesiser; `None`
    /// while not speaking.
    speaking_since: Option<Instant>,
    /// Milliseconds since `epoch` until which a transcript is the tail of
    /// keeper's own utterance and dropped (AD-209); read by the result
    /// handler.
    gate_until: Arc<AtomicU64>,
    /// The `Silence` owed to the turn for an utterance that ended on its
    /// own, reported once the gate has passed; `None` when none is owed.
    silence_due: Option<Instant>,
    /// When the current request's audio was ended for its final words;
    /// `None` while it is still fed. [`request::rolls`] reads it.
    finishing: Option<Instant>,
    /// When the system took the capture away, for the retry clock; `None`
    /// while capturing or not wanted.
    suspended: Option<Instant>,
    /// Fresh requests that failed to start since the last that worked.
    failed_starts: u32,
    /// The person's choice of locale (`voice.locale`); `None` is
    /// "choose for me". Handed to `locale::choose` with `locales`.
    requested: Option<String>,
    /// The enumeration of `supportedLocales()` by on-device support, filled
    /// on first need and refreshed on `SetLocale` — a deliberate act, and
    /// the moment a language the person just added to Dictation would be
    /// looked for. Never per probe: it costs 0.41 s.
    locales: Option<DeviceLocales>,
    /// The languages of `AVSpeechSynthesisVoice.speechVoices()`, each once,
    /// sorted; filled on first need and refreshed with `locales`, so a
    /// voice downloaded while keeper runs is seen once the person touches
    /// the language choice (Epic 64).
    voices: Option<Vec<String>>,
}

impl Worker {
    fn new(sink: EventSink, commands: Sender<Command>) -> Self {
        Self {
            sink,
            commands,
            epoch: Instant::now(),
            wanted: None,
            capture: None,
            recognition: None,
            synthesizer: None,
            delegate: None,
            paused: false,
            current: Arc::new(AtomicU64::new(0)),
            speaking: Arc::new(AtomicBool::new(false)),
            speaking_since: None,
            gate_until: Arc::new(AtomicU64::new(0)),
            silence_due: None,
            finishing: None,
            suspended: None,
            failed_starts: 0,
            requested: None,
            locales: None,
            voices: None,
        }
    }

    fn is_idle(&self) -> bool {
        self.wanted.is_none()
            && self.capture.is_none()
            && self.recognition.is_none()
            && self.speaking_since.is_none()
            && self.silence_due.is_none()
            && !self.speaking.load(Ordering::SeqCst)
    }

    /// The loop: serve commands, and between them keep the capture alive
    /// and watch the synthesiser.
    fn run(mut self, inbox: Receiver<Command>) {
        loop {
            let next = if self.is_idle() {
                inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                inbox.recv_timeout(SPEAK_POLL)
            };
            match next {
                Ok(Command::Availability(reply)) => {
                    let _ = reply.send(self.availability());
                }
                Ok(Command::Locales(reply)) => {
                    let _ = reply.send(self.locales().clone());
                }
                Ok(Command::SetLocale(requested)) => {
                    tracing::info!(?requested, "voice: locale choice set; re-enumerating");
                    self.requested = requested;
                    self.locales = None;
                    self.voices = None;
                }
                Ok(Command::Voices(reply)) => {
                    let _ = reply.send(self.voices().clone());
                }
                Ok(Command::Listening(reply)) => {
                    let _ = reply.send(self.listening());
                }
                Ok(Command::Detect {
                    text,
                    constraints,
                    reply,
                }) => {
                    let _ = reply.send(detect_language(&text, &constraints));
                }
                Ok(Command::Consent(reply)) => {
                    let _ = reply.send(recognizer_class().map(|()| Consent {
                        speech: speech_consent(),
                        microphone: microphone_consent(),
                    }));
                }
                Ok(Command::Ask { ask, reply }) => {
                    let answer = match ask {
                        Ask::Speech => ask_speech(),
                        Ask::Microphone => ask_microphone(),
                    };
                    let _ = reply.send(answer);
                }
                Ok(Command::Start { hints, reply }) => {
                    let _ = reply.send(self.start(hints));
                }
                Ok(Command::Stop) => self.stop(),
                Ok(Command::Speak {
                    text,
                    language,
                    reply,
                }) => {
                    let _ = reply.send(self.speak(&text, &language));
                }
                Ok(Command::Enqueue {
                    text,
                    language,
                    reply,
                }) => {
                    let _ = reply.send(self.enqueue(&text, &language));
                }
                Ok(Command::StopSpeaking) => self.stop_speaking(),
                Ok(Command::PauseSpeaking(reply)) => {
                    self.pause_speaking();
                    let _ = reply.send(());
                }
                Ok(Command::ContinueSpeaking(reply)) => {
                    self.continue_speaking();
                    let _ = reply.send(());
                }
                Ok(Command::FinishRecognition(finish)) => self.finish_recognition(finish),
                Ok(Command::HalfDuplex(reply)) => {
                    let _ = reply.send(self.capture.as_ref().and_then(|c| c.half_duplex.clone()));
                }
                Ok(Command::Audio(notice)) => self.on_audio(notice),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.stop();
                    return;
                }
            }
            self.tick();
        }
    }

    /// Start (or, while already capturing, restart on a fresh request)
    /// listening for `hints`.
    ///
    /// An engine that will not start right now — the input device is
    /// changing under it — is not a refusal: the request is recorded and
    /// the capture arrives on the retry clock. Only what the person must
    /// act on (authorisation, a missing model, no microphone at all) is
    /// refused.
    fn start(&mut self, hints: Vec<String>) -> Result<(), VoiceUnavailable> {
        self.availability()?;
        self.wanted = Some(hints);
        self.failed_starts = 0;
        match self.arm() {
            Ok(()) => Ok(()),
            Err(error) => {
                tracing::warn!(%error, "voice: the capture did not start; will retry");
                crate::voice_log::record(VoiceEventKind::Refused, Some(error.clone()));
                self.suspend();
                Ok(())
            }
        }
    }

    /// What this Mac knows about locales, from the cache or by enumerating
    /// once. A build without the recogniser class enumerates nothing and
    /// reports the system locale only; `availability` names that defect
    /// itself.
    fn locales(&mut self) -> &DeviceLocales {
        self.locales.get_or_insert_with(|| {
            let on_device = match recognizer_class() {
                Ok(()) => on_device_locales(),
                Err(_) => Vec::new(),
            };
            let locales = DeviceLocales {
                system: system_locale(),
                on_device,
            };
            tracing::info!(
                system = %locales.system,
                on_device = ?locales.on_device,
                "voice: on-device locales enumerated"
            );
            locales
        })
    }

    /// The locale to build the recogniser for, or the refusal — core's
    /// answer over the person's choice and this Mac's enumeration.
    fn chosen(&mut self) -> Result<String, VoiceUnavailable> {
        let requested = self.requested.clone();
        let locales = self.locales();
        locale::choose(requested.as_deref(), &locales.system, &locales.on_device)
    }

    /// The locale recognition runs in, as the surface shows it — core's
    /// `in_force` over the same inputs as [`Worker::chosen`], so a refused
    /// choice still names the language the person chose rather than
    /// nothing (Epic 64: the language an answer is spoken in when its own
    /// cannot be told).
    fn listening(&mut self) -> String {
        let requested = self.requested.clone();
        let locales = self.locales();
        locale::in_force(requested.as_deref(), &locales.system, &locales.on_device)
    }

    /// The languages this Mac has voices for, from the cache or by
    /// enumerating once.
    fn voices(&mut self) -> &Vec<String> {
        self.voices.get_or_insert_with(|| {
            let voices = voice_languages();
            tracing::info!(
                count = voices.len(),
                languages = ?voices,
                "voice: synthesiser voice languages enumerated"
            );
            voices
        })
    }

    /// Whether listening and speaking can work right now (FR-417).
    ///
    /// Order: the recogniser class itself, then authorisation (the
    /// recogniser's, then the microphone's), then an input device, then the
    /// chosen locale — `keeper_recordings::voice::locale::choose` over the cache —
    /// and a recogniser for it that can work on this Mac now. The
    /// microphone grant is read before the engine is touched, so a refused
    /// grant never opens the input device. `NotDetermined` is
    /// `NotAuthorized`: this function never prompts — asking is
    /// [`ConsentPort`]'s, decided by `keeper_recordings::voice::authorization`
    /// (FR-408).
    fn availability(&mut self) -> Result<(), VoiceUnavailable> {
        recognizer_class()?;
        if speech_authorization() != SFSpeechRecognizerAuthorizationStatus::Authorized {
            return Err(VoiceUnavailable::NotAuthorized);
        }
        if microphone_consent() != Permission::Granted {
            return Err(VoiceUnavailable::NotAuthorized);
        }
        if !input_present() {
            return Err(VoiceUnavailable::NoMicrophone);
        }
        let chosen = self.chosen()?;
        match recognizer_for(&locale_named(&chosen)) {
            Recognizer::Ready(_) => Ok(()),
            Recognizer::NoModel => Err(VoiceUnavailable::NoOnDeviceModel { locale: chosen }),
            Recognizer::Absent | Recognizer::ServerOnly => {
                // The cache said this locale could run and the framework
                // now says otherwise: the enumeration is stale. Refresh it
                // and refuse with what is true now.
                self.locales = None;
                let on_device = self.locales().on_device.clone();
                Err(VoiceUnavailable::NoOnDeviceRecognition {
                    locale: chosen,
                    on_device,
                })
            }
        }
    }

    /// Bring the capture up if it is down, then roll to a fresh request.
    fn arm(&mut self) -> Result<(), String> {
        if self.capture.is_none() {
            self.capture = Some(start_capture(&self.commands, Arc::clone(&self.sink))?);
        }
        self.roll_request()
    }

    /// Note that the capture is gone and the retry clock runs.
    fn suspend(&mut self) {
        self.end_recognition();
        self.end_capture();
        self.suspended = Some(Instant::now());
    }

    /// End recognition and stop capture. Nothing else to let go of: there
    /// is no session on this platform. An utterance still out when the turn
    /// releases the device is over as far as the turn is concerned
    /// (AD-212): the flag comes down and the tail gate opens here too, so
    /// the next request after a re-arm does not classify the person's
    /// first words — "stop", the phrase — as barge-in against a voice the
    /// turn already left. The synthesiser itself is not touched: every arm
    /// that releases the device while `Speaking` sends `StopSpeaking` first.
    fn stop(&mut self) {
        self.wanted = None;
        self.suspended = None;
        self.end_recognition();
        self.end_capture();
        if self.speaking.load(Ordering::SeqCst) {
            self.speech_over();
        }
    }

    fn end_recognition(&mut self) {
        // Bump the serial first so the cancelled task's error is stale on
        // arrival.
        self.current.fetch_add(1, Ordering::SeqCst);
        self.finishing = None;
        if let Some(recognition) = self.recognition.take() {
            end_request(&recognition);
        }
    }

    /// The turn's `FinishRecognition`: the tap stops feeding the request and
    /// its audio ends, so the task answers with its final transcript, which
    /// the result handler delivers as `FinalHeard` and which rolls the
    /// request. Not cancelled — that would drop the words — and rolled
    /// anyway once [`request::rolls`] says the wait has passed without
    /// them. The turn hears that `endAudio` ran, and when — the same moment
    /// the roll's wait runs from — or that there was nothing to end. The
    /// capture stays up.
    fn finish_recognition(&mut self, finish: u64) {
        let (Some(recognition), Some(capture)) = (&self.recognition, &self.capture) else {
            (self.sink)(TurnEvent::NothingToFinish(finish));
            return;
        };
        capture
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        finish_request(recognition);
        self.finishing = Some(Instant::now());
        (self.sink)(TurnEvent::AudioEnded {
            finish,
            at_ms: crate::voice_log::now_ms(),
        });
    }

    fn end_capture(&mut self) {
        if let Some(capture) = self.capture.take() {
            stop_capture(&capture);
        }
    }

    /// Replace the current request with a fresh one on the same capture.
    fn roll_request(&mut self) -> Result<(), String> {
        self.end_recognition();
        let chosen = self
            .chosen()
            .map_err(|why| why.message(&VoicePlatform::MACOS))?;
        let Some(capture) = &self.capture else {
            return Err("no capture to roll on".to_owned());
        };
        let hints = self.wanted.clone().unwrap_or_default();
        let serial = self.current.load(Ordering::SeqCst);
        let last_heard = Arc::new(AtomicU64::new(self.millis()));
        let handler = self.result_handler(serial, Arc::clone(&last_heard));
        match start_request(
            &locale_named(&chosen),
            &hints,
            &handler,
            &capture.slot,
            serial,
            last_heard,
        ) {
            Ok(recognition) => {
                crate::voice_log::record(VoiceEventKind::Rolled, None);
                self.recognition = Some(recognition);
                self.failed_starts = 0;
                Ok(())
            }
            Err(error) => {
                self.failed_starts += 1;
                Err(error)
            }
        }
    }

    /// Read `text` aloud in the voice for `language` — core's choice over
    /// this Mac's inventory (Epic 64, AD-182). The microphone stays open
    /// (AD-213), so recognition rolls to a fresh request first, so that the
    /// first transcript to arrive is the person and not the tail of what
    /// they said before; nothing ducks, there is no session to duck with.
    /// A language the framework answers no voice for is refused before
    /// anything rolls: the default voice would be the wrong language.
    fn speak(&mut self, text: &str, language: &str) -> Result<(), VoiceUnavailable> {
        let voice = self.voice_for(language)?;
        if self.capture.is_some() {
            if let Err(error) = self.roll_request() {
                tracing::warn!(%error, "voice: could not roll the request before speaking");
            }
        }
        let synthesizer = self.synthesizer();
        // A new utterance: whatever the last one still owed is moot.
        self.paused = false;
        self.silence_due = None;
        self.speaking.store(true, Ordering::SeqCst);
        self.speaking_since = Some(Instant::now());
        speak_text(&synthesizer, text, &voice);
        Ok(())
    }

    /// A further sentence of the same answer (Epic 68, AD-214): one more
    /// `speakUtterance` on the live synthesiser, whose own queue plays it
    /// after the one out now. No roll and no flag — the answer's barge-in
    /// request was opened at `Speak` and a roll here would lose whatever
    /// the person has begun saying into it. `isSpeaking` stays true across
    /// the queue, so [`Worker::watch_speech_end`] does not end the turn
    /// between two sentences; a stop clears the queue with the utterance.
    fn enqueue(&mut self, text: &str, language: &str) -> Result<(), VoiceUnavailable> {
        let voice = self.voice_for(language)?;
        let synthesizer = self.synthesizer();
        self.silence_due = None;
        if self.speaking_since.is_none() {
            // The queue had drained before this sentence arrived: it is a
            // fresh utterance as far as the grace clock is concerned.
            self.speaking.store(true, Ordering::SeqCst);
            self.speaking_since = Some(Instant::now());
        }
        speak_text(&synthesizer, text, &voice);
        if self.paused {
            // The turn paused the answer and keeps its queue (AD-411): on a
            // synthesiser that had nothing left to pause, the utterance just
            // queued would play at once, over the person.
            crate::voice_synthesizer::pause_speech(&synthesizer);
        }
        Ok(())
    }

    /// The voice for `language`, or the refusal that names it.
    fn voice_for(
        &self,
        language: &str,
    ) -> Result<Retained<AVSpeechSynthesisVoice>, VoiceUnavailable> {
        let Some(voice) = voice_for_language(language) else {
            tracing::warn!(
                language,
                "voice: no synthesiser voice for the chosen language"
            );
            return Err(VoiceUnavailable::NoVoice {
                language: language.to_owned(),
            });
        };
        tracing::info!(
            language,
            voice = %voice_name(&voice),
            "voice: utterance voice chosen"
        );
        Ok(voice)
    }

    /// The synthesiser, made on first use with its delegate, which reports
    /// every utterance read to its end to the turn as `SentenceSpoken`.
    fn synthesizer(&mut self) -> Retained<AVSpeechSynthesizer> {
        if let Some(synthesizer) = &self.synthesizer {
            return synthesizer.clone();
        }
        let synthesizer = new_synthesizer();
        self.delegate = Some(crate::voice_synthesizer::with_delegate(
            &synthesizer,
            Arc::clone(&self.sink),
        ));
        self.synthesizer = Some(synthesizer.clone());
        synthesizer
    }

    fn stop_speaking(&mut self) {
        if let Some(synthesizer) = &self.synthesizer {
            stop_speech(synthesizer);
        }
        self.paused = false;
        self.speech_over();
    }

    /// The turn's `PauseSpeaking` (AD-411): the synthesiser pauses
    /// mid-word with its queue kept, and the `speaking` flag stays up, so
    /// what the person goes on saying is still `SpeechDetected` on the same
    /// request. No `Silence` is owed while paused: an answer that ran out
    /// as the pause landed is reported once it continues.
    fn pause_speaking(&mut self) {
        if let Some(synthesizer) = &self.synthesizer {
            crate::voice_synthesizer::pause_speech(synthesizer);
        }
        self.paused = true;
        self.silence_due = None;
    }

    /// The turn's `ContinueSpeaking`: a fresh request first, so the next
    /// utterance over the answer is heard on its own (Q11), then the
    /// synthesiser goes on. The grace clock starts again, so an answer with
    /// nothing left to read ends through [`Worker::watch_speech_end`] as
    /// any other does.
    fn continue_speaking(&mut self) {
        if self.capture.is_some() {
            if let Err(error) = self.roll_request() {
                tracing::warn!(%error, "voice: could not roll the request before continuing");
            }
        }
        if let Some(synthesizer) = &self.synthesizer {
            crate::voice_synthesizer::continue_speech(synthesizer);
        }
        self.paused = false;
        self.silence_due = None;
        self.speaking.store(true, Ordering::SeqCst);
        self.speaking_since = Some(Instant::now());
    }

    /// The utterance is over, one way or another: the ears shut for
    /// [`TAIL_GATE`] (AD-209) — before the flag comes down, so no transcript
    /// slips between the two as a `PartialHeard` — then flag down. Nothing
    /// to un-duck: there is no session on this platform.
    fn speech_over(&mut self) {
        let gate_ms = u64::try_from(TAIL_GATE.as_millis()).unwrap_or(u64::MAX);
        self.gate_until
            .store(self.millis().saturating_add(gate_ms), Ordering::SeqCst);
        self.speaking.store(false, Ordering::SeqCst);
        self.speaking_since = None;
        self.silence_due = None;
    }

    /// Between commands: the retry clock, the roll clock, the synthesiser,
    /// the gate.
    fn tick(&mut self) {
        if self.wanted.is_some() {
            if let Some(since) = self.suspended {
                if since.elapsed() >= RESUME_RETRY {
                    self.resume();
                }
            } else if self
                .capture
                .as_ref()
                .is_some_and(|c| !engine_running(&c.engine))
            {
                // Stopped without a word from the system.
                tracing::info!("voice: the engine stopped on its own; resuming");
                crate::voice_log::record(
                    VoiceEventKind::Resumed,
                    Some("the engine stopped on its own".to_owned()),
                );
                self.resume();
            } else if self.roll_due() {
                if let Err(error) = self.roll_request() {
                    self.roll_failed(error);
                }
            }
        }
        self.watch_speech_end();
        self.settle_silence();
    }

    /// The `Silence` owed for an utterance that ended on its own is
    /// reported once its gate has passed (AD-209): the turn's end re-arms
    /// the phrase on a fresh request, and that request must not open on
    /// the tail of the answer.
    fn settle_silence(&mut self) {
        if self.silence_due.is_some_and(|due| Instant::now() >= due) {
            self.silence_due = None;
            (self.sink)(TurnEvent::Silence);
        }
    }

    /// Whether the current request is replaced now: core's
    /// [`request::rolls`] over its age, its quiet and its finishing.
    fn roll_due(&self) -> bool {
        let Some(recognition) = &self.recognition else {
            return self.capture.is_some();
        };
        let quiet_for = Duration::from_millis(
            self.millis()
                .saturating_sub(recognition.last_heard.load(Ordering::SeqCst)),
        );
        request::rolls(RequestAge {
            age: recognition.started.elapsed(),
            quiet_for,
            finishing_for: self.finishing.map(|since| since.elapsed()),
        })
    }

    /// Rebuild the capture after it died; on refusal, wait for the next
    /// tick of the retry clock.
    fn resume(&mut self) {
        self.end_recognition();
        self.end_capture();
        match self.arm() {
            Ok(()) => {
                if self.suspended.take().is_some() {
                    tracing::info!("voice: listening resumed");
                    crate::voice_log::record(VoiceEventKind::Resumed, None);
                }
            }
            Err(error) => {
                tracing::debug!(%error, "voice: not yet; will retry");
                self.end_capture();
                self.suspended = Some(Instant::now());
            }
        }
    }

    /// A fresh request would not start. Bounded: after enough in a row the
    /// turn is told and the port stops wanting.
    fn roll_failed(&mut self, error: String) {
        if self.failed_starts >= ROLL_FAILURES_TOLERATED {
            tracing::warn!(%error, "voice: recognition keeps failing to start");
            crate::voice_log::record(VoiceEventKind::Refused, Some(error.clone()));
            self.stop();
            (self.sink)(TurnEvent::Failed(error));
        } else {
            tracing::debug!(%error, "voice: recognition did not restart; retrying");
            self.suspend();
        }
    }

    /// What happened, acted on here rather than in the observer.
    fn on_audio(&mut self, notice: AudioNotice) {
        tracing::debug!(?notice, "voice: audio notice");
        match notice {
            AudioNotice::EngineChanged => {
                if self.wanted.is_some() && self.suspended.is_none() {
                    self.resume();
                }
            }
            AudioNotice::RequestEnded { serial } => {
                let current = self
                    .recognition
                    .as_ref()
                    .is_some_and(|r| r.serial == serial);
                if current && self.wanted.is_some() && self.suspended.is_none() {
                    if let Err(error) = self.roll_request() {
                        self.roll_failed(error);
                    }
                }
            }
        }
    }

    /// While an utterance is out, notice it ending; the turn hears of it
    /// once, after the gate ([`Worker::settle_silence`]). `isSpeaking` is
    /// true while any utterance is queued, so a queued answer (AD-214)
    /// ends here once, at its last sentence.
    fn watch_speech_end(&mut self) {
        let Some(since) = self.speaking_since else {
            return;
        };
        if self.paused {
            return;
        }
        if since.elapsed() < SPEAK_GRACE {
            return;
        }
        let still = self
            .synthesizer
            .as_ref()
            .is_some_and(|synthesizer| is_speaking(synthesizer));
        if !still {
            self.speech_over();
            self.silence_due = Some(Instant::now() + TAIL_GATE);
        }
    }

    fn millis(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// The block the recogniser calls with each result. Captures the serial
    /// it belongs to, the current-serial cell, the speaking flag, the gate,
    /// whether this capture is full duplex, the sink and the worker's inbox
    /// — all `Send`, none of them a framework object.
    ///
    /// A transcript while the flag is up is barge-in, with its words (the
    /// turn tells the stop phrase from a question, AD-208) — on a capture
    /// with voice processing. On the half-duplex capture (voice processing
    /// refused, AD-213) it is keeper hearing its own answer: dropped and
    /// recorded as `echo_dropped`, so the answer does not stop itself. A
    /// transcript inside the gate after an utterance is the port hearing
    /// its own tail, or a person talking into it; either way it is dropped
    /// and recorded with its words (AD-209), so the ring on hardware is the
    /// measurement.
    fn result_handler(
        &self,
        serial: u64,
        last_heard: Arc<AtomicU64>,
    ) -> RcBlock<dyn Fn(*mut SFSpeechRecognitionResult, *mut NSError)> {
        let current = Arc::clone(&self.current);
        let speaking = Arc::clone(&self.speaking);
        let gate_until = Arc::clone(&self.gate_until);
        let full_duplex = self
            .capture
            .as_ref()
            .is_some_and(|capture| capture.half_duplex.is_none());
        let sink = Arc::clone(&self.sink);
        let commands = self.commands.clone();
        let epoch = self.epoch;
        RcBlock::new(
            move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                if current.load(Ordering::SeqCst) != serial {
                    return;
                }
                match read_result(result, error) {
                    Ok(Some((text, is_final))) => {
                        let now = u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
                        let heard_something = !text.trim().is_empty();
                        if heard_something {
                            last_heard.store(now, Ordering::SeqCst);
                        }
                        if speaking.load(Ordering::SeqCst) {
                            if heard_something && full_duplex && is_final {
                                sink(TurnEvent::FinalHeard(text));
                            } else if heard_something && full_duplex {
                                sink(TurnEvent::SpeechDetected(text));
                            } else if heard_something {
                                tracing::info!(%text, "voice: transcript while speaking on a half-duplex capture dropped");
                                crate::voice_log::record(VoiceEventKind::EchoDropped, Some(text));
                            }
                        } else if now < gate_until.load(Ordering::SeqCst) {
                            if heard_something {
                                tracing::info!(%text, "voice: transcript inside the tail gate dropped");
                                crate::voice_log::record(VoiceEventKind::EchoDropped, Some(text));
                            }
                        } else if is_final {
                            sink(TurnEvent::FinalHeard(text));
                        } else {
                            sink(TurnEvent::PartialHeard(text));
                        }
                        if is_final {
                            let _ =
                                commands.send(Command::Audio(AudioNotice::RequestEnded { serial }));
                        }
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        // A task's own end is the port's to survive, not the
                        // turn's to fail on: roll, and only a roll that keeps
                        // failing reaches the sink.
                        tracing::debug!(%reason, "voice: the recognition task ended");
                        let _ = commands.send(Command::Audio(AudioNotice::RequestEnded { serial }));
                    }
                }
            },
        )
    }
}

// ---------------------------------------------------------------------------
// The FFI, one function per concern.
// ---------------------------------------------------------------------------

/// Whether `SFSpeechRecognizer` is registered in this process at all.
///
/// objc2 reaches the class by name at run time, and the Speech framework
/// reaches the link line only through `objc2-speech`'s `#[link]` attribute
/// on an empty extern block. rustc links the macOS binary itself, so that
/// attribute is expected to hold — but a build in which it does not would
/// still ship every `voice_*` command and abort the worker with "class not
/// found" on the first call below this one. The check is first on every
/// path that touches the class, and the refusal is the build's, said once
/// at error level so the log names it even before a surface asks.
fn recognizer_class() -> Result<(), VoiceUnavailable> {
    if AnyClass::get(c"SFSpeechRecognizer").is_some() {
        return Ok(());
    }
    tracing::error!(
        "voice: SFSpeechRecognizer is not registered — this build was linked without Speech.framework"
    );
    Err(VoiceUnavailable::NoRecognizer)
}

/// `SFSpeechRecognizer.authorizationStatus`.
#[allow(unsafe_code)]
fn speech_authorization() -> SFSpeechRecognizerAuthorizationStatus {
    // SAFETY: `+[SFSpeechRecognizer authorizationStatus]` is a class method
    // that reads the app's recorded authorisation and returns an enum; it
    // takes no arguments, touches no caller-owned memory, and Apple documents
    // it as callable from any thread. It never prompts.
    unsafe { SFSpeechRecognizer::authorizationStatus() }
}

/// The recogniser's recorded permission, as the decision layer reads it.
fn speech_consent() -> Permission {
    match speech_authorization() {
        SFSpeechRecognizerAuthorizationStatus::NotDetermined => Permission::NotDetermined,
        SFSpeechRecognizerAuthorizationStatus::Authorized => Permission::Granted,
        _ => Permission::Denied,
    }
}

/// Whether `AVAudioApplication` — the class that reads and asks for the
/// microphone grant on macOS 14 and later — is registered in this process.
///
/// On macOS 11–13 it is not, and the crates this build carries have no other
/// reader of the grant. That is a limit of this port, said at error level
/// once per ask so a log reader on an older Mac finds the cause, and shown
/// to the person as `NotAuthorized` because nothing else is true: keeper
/// cannot know it is allowed, so it does not record.
fn audio_application_class() -> bool {
    if AnyClass::get(c"AVAudioApplication").is_some() {
        return true;
    }
    tracing::error!(
        "voice: AVAudioApplication is not registered — reading the microphone grant needs macOS 14 or later; voice is not available on this Mac"
    );
    false
}

/// The microphone's recorded permission, as the decision layer reads it.
///
/// `AVAudioApplication.recordPermission` is the macOS reader; there is no
/// `AVAudioSession` here. Denied where the class is absent (see
/// [`audio_application_class`]).
#[allow(unsafe_code)]
fn microphone_consent() -> Permission {
    if !audio_application_class() {
        return Permission::Denied;
    }
    // SAFETY: `+[AVAudioApplication sharedInstance]` returns the process
    // singleton, retained here for the call's duration, and
    // `recordPermission` is a read-only property Apple documents as
    // returning the recorded state without prompting. The class was
    // confirmed registered just above.
    let application = unsafe { AVAudioApplication::sharedInstance() };
    match unsafe { application.recordPermission() } {
        AVAudioApplicationRecordPermission::Undetermined => Permission::NotDetermined,
        AVAudioApplicationRecordPermission::Granted => Permission::Granted,
        _ => Permission::Denied,
    }
}

/// `+[SFSpeechRecognizer requestAuthorization:]`: the recogniser's dialog,
/// shown once by the OS, waited for here (FR-408).
#[allow(unsafe_code)]
fn ask_speech() -> Permission {
    // SAFETY: a class method taking a completion block, which Apple documents
    // as executing asynchronously and calling the handler exactly once "at
    // some point later" on an unspecified queue — never on the caller, which
    // is why this blocks a worker and not the main thread. The block is
    // copied by the call and captures only a `SyncSender`. Apple's stated
    // precondition — `NSSpeechRecognitionUsageDescription` present, or the
    // app is terminated — is met by `crates/keeper/Info.plist`.
    let (reply, answer) = mpsc::sync_channel::<SFSpeechRecognizerAuthorizationStatus>(1);
    let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
        let _ = reply.send(status);
    });
    unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
    match answer.recv() {
        Ok(SFSpeechRecognizerAuthorizationStatus::Authorized) => Permission::Granted,
        Ok(SFSpeechRecognizerAuthorizationStatus::NotDetermined) => Permission::NotDetermined,
        Ok(_) => Permission::Denied,
        Err(_) => {
            tracing::error!("voice: the recogniser's authorisation handler never answered");
            Permission::Denied
        }
    }
}

/// `+[AVAudioApplication requestRecordPermissionWithCompletionHandler:]`:
/// the microphone's dialog, shown once by the OS, waited for here (FR-408).
/// Denied without a dialog where the class is absent (macOS 11–13).
#[allow(unsafe_code)]
fn ask_microphone() -> Permission {
    if !audio_application_class() {
        return Permission::Denied;
    }
    // SAFETY: a class method taking a completion block Apple documents as
    // "called immediately if permission has already been granted or
    // denied", otherwise once the dialog is dismissed, on an unspecified
    // thread — so a blocking wait here is off the main thread by
    // construction. The block is copied by the call and captures only a
    // `SyncSender`. `NSMicrophoneUsageDescription` is in
    // `crates/keeper/Info.plist`.
    let (reply, answer) = mpsc::sync_channel::<bool>(1);
    let handler = RcBlock::new(move |granted: Bool| {
        let _ = reply.send(granted.as_bool());
    });
    unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&handler) };
    match answer.recv() {
        Ok(true) => Permission::Granted,
        Ok(false) => Permission::Denied,
        Err(_) => {
            tracing::error!("voice: the microphone's permission handler never answered");
            Permission::Denied
        }
    }
}

/// Whether this Mac has an audio input device right now.
///
/// Apple's `AVAudioEngine.inputNode` documentation: check the input node's
/// input (hardware) format for a non-zero sample rate and channel count to
/// see whether input is enabled — a Mac with no microphone reports zeros.
/// The engine built here is discarded; nothing is started, and the read is
/// made only after the grant was confirmed, so it never opens the device.
#[allow(unsafe_code)]
fn input_present() -> bool {
    // SAFETY: a fresh engine, its input node (created on demand and owned by
    // the engine) and a read-only format property on bus 0, the only input
    // bus. Every object is retained for the duration of the call and dropped
    // with it; nothing is started or installed.
    let engine = unsafe { AVAudioEngine::new() };
    let input = unsafe { engine.inputNode() };
    let format = unsafe { input.inputFormatForBus(0) };
    let sample_rate = unsafe { format.sampleRate() };
    let channels = unsafe { format.channelCount() };
    sample_rate > 0.0 && channels > 0
}

/// What the framework has for a locale.
enum Recognizer {
    /// No recogniser at all: the locale is not in `supportedLocales`.
    Absent,
    /// A recogniser that reports `supportsOnDeviceRecognition == false`:
    /// the OS has no on-device asset for the language. Adding the language
    /// under System Settings > Keyboard > Dictation may change that; the
    /// enumeration is refreshed when the person changes the choice.
    ServerOnly,
    /// A recogniser that can run on this Mac but is not available right
    /// now (`isAvailable == false`): Dictation is off, or its language is
    /// not downloaded.
    NoModel,
    /// A recogniser that can work now, without the network.
    Ready(Retained<SFSpeechRecognizer>),
}

/// The system locale as the OS spells it (`en_US`, an underscore — the
/// framework's own list says `en-US`; `keeper_recordings::voice::locale`
/// normalises the two before comparing them).
fn system_locale() -> String {
    NSLocale::currentLocale().localeIdentifier().to_string()
}

/// An `NSLocale` for an identifier from the enumeration or the setting.
/// `+[NSLocale localeWithLocaleIdentifier:]` accepts both separators.
fn locale_named(identifier: &str) -> Retained<NSLocale> {
    NSLocale::localeWithLocaleIdentifier(&NSString::from_str(identifier))
}

/// Every locale in `supportedLocales()` whose recogniser can run on this
/// Mac, as the framework spells them, sorted by identifier. A locale whose
/// model is merely not downloaded yet (`isAvailable == false`) is in the
/// list: it can run here, and `availability` names the download.
///
/// Constructs one recogniser per supported locale — 0.41 s for 63 on the
/// Mac this was measured on — so the caller caches the answer.
#[allow(unsafe_code)]
fn on_device_locales() -> Vec<String> {
    // SAFETY: `+[SFSpeechRecognizer supportedLocales]` returns a set the
    // binding retains; `allObjects` copies it into an array the binding
    // also retains, and `to_vec` retains each element before the array is
    // released. Neither prompts nor touches the network: Apple documents
    // the set as static — the locales the keyboard's dictation supports.
    // Classifying each is `recognizer_for`, whose contract is its own.
    let supported = unsafe { SFSpeechRecognizer::supportedLocales() };
    let mut locales: Vec<String> = supported
        .allObjects()
        .to_vec()
        .iter()
        .filter(|locale| {
            matches!(
                recognizer_for(locale),
                Recognizer::Ready(_) | Recognizer::NoModel
            )
        })
        .map(|locale| locale.localeIdentifier().to_string())
        .collect();
    locales.sort_unstable();
    locales
}

/// The recogniser for `locale`, classified for the four absences Story 63.4
/// names.
#[allow(unsafe_code)]
fn recognizer_for(locale: &NSLocale) -> Recognizer {
    // SAFETY: `-[SFSpeechRecognizer initWithLocale:]` consumes the fresh
    // allocation and returns nil when the locale has no recogniser, which
    // objc2 surfaces as `None`. `supportsOnDeviceRecognition` and
    // `isAvailable` are read-only properties on the retained object. None
    // prompts or touches the network: Apple documents the first property as
    // the precondition a request's `requiresOnDeviceRecognition` needs to be
    // honoured, and the second as whether the recogniser can be used now.
    let Some(recognizer) =
        (unsafe { SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), locale) })
    else {
        return Recognizer::Absent;
    };
    if !unsafe { recognizer.supportsOnDeviceRecognition() } {
        return Recognizer::ServerOnly;
    }
    if !unsafe { recognizer.isAvailable() } {
        return Recognizer::NoModel;
    }
    Recognizer::Ready(recognizer)
}

/// Start capturing into whatever request the slot holds, and hold the App
/// Nap assertion for as long as the capture stands.
///
/// The engine is built new per capture rather than kept: a fresh one is
/// always stopped and carries no tap from a previous input device. Voice
/// processing is enabled on the input node before the engine starts,
/// exactly as on the phone (AD-213): the unit subtracts the output
/// device's mix from the microphone, so the capture may stay up while
/// keeper speaks. The unit binds its reference at init and does not follow
/// an output-device change mid-utterance (Story 22.7); the
/// configuration-change notification rebuilds the capture, and with it the
/// reference. A refusal — the unit will not sit on an aggregate input
/// device such as BlackHole or Loopback, because it builds one itself — is
/// not a failed capture: a second, plain engine is built on the same
/// input, the refusal is recorded with the device's name, and the capture
/// carries that name as its `half_duplex` fact. The tap reads the slot on
/// every buffer, so a request can be rolled underneath it without touching
/// the engine.
///
/// The tap also meters (Story 64.3, AD-186): the RMS of channel 0 of each
/// buffer goes to a `keeper_recordings::voice::level::Meter`, and only the
/// readings its limiter lets through — at most ~25 a second, only while
/// the level moves — reach `sink` as [`TurnEvent::Level`]. The recogniser
/// still receives every buffer, untouched, before the meter looks at it.
/// With voice processing on, the input node's format is the unit's: mono
/// at the device's native rate (Story 22.7); the request resamples.
#[allow(unsafe_code)]
// The slot crosses to the audio thread inside a block, which Rust cannot see
// and clippy therefore flags; the SAFETY comment below is the argument.
#[allow(clippy::arc_with_non_send_sync)]
fn start_capture(commands: &Sender<Command>, sink: EventSink) -> Result<Capture, String> {
    // SAFETY: every object below is freshly allocated or retained here and
    // outlives every call made on it. `setVoiceProcessingEnabled:error:` is
    // called on a fresh, stopped engine's input node before `prepare` and
    // `startAndReturnError:`, which Apple requires; an engine it was refused
    // on is dropped whole and a new one built, so no node is used after a
    // failed reconfiguration. The tap block is copied by
    // `installTapOnBus:…` and also kept in `Capture` so it cannot be freed
    // while installed; on each call it locks the slot and appends the buffer
    // to the request there, which Apple's SpeakToMe sample does from the
    // same thread the tap runs on, and the buffer pointer is non-null for
    // the duration of the tap call by that method's contract. The slot's
    // mutex is the only thing shared between the audio thread and the
    // worker, and Objective-C retain/release is thread-safe, so the swap
    // under the lock is sound. The configuration-change observer is
    // registered for this engine only and removed in `stop_capture`; its
    // block captures a `Sender` and reads nothing from the notification.
    // Failures surface as `NSError`. `beginActivityWithOptions:reason:` is
    // a safe binding; its token is retained in `Capture` and handed back to
    // `endActivity:` in `stop_capture`. The meter reads the buffer after the
    // append: `floatChannelData` is null when the format is not float (the
    // tap is installed with the input node's own format, which is float on
    // every Mac input and on the voice-processing unit, but the null is
    // checked rather than assumed); when non-null it points at
    // `stride`-interleaved samples of which `frameLength * stride` are
    // valid for the duration of the tap call, so the slice built over them
    // is read only inside the call and never stored. The meter's mutex is
    // touched by the audio thread alone; the sink is `Send + Sync` by its
    // type. `sampleRate` is a read-only property of the retained format,
    // read once here; the end-of-turn ear copies the same slice into a
    // buffer it already owns and keeps no pointer into it.
    let engine = unsafe { AVAudioEngine::new() };
    let input = unsafe { engine.inputNode() };
    let (engine, input, half_duplex) = match unsafe { input.setVoiceProcessingEnabled_error(true) }
    {
        Ok(()) => (engine, input, None),
        Err(error) => {
            let device = default_input_device_name()
                .unwrap_or_else(|| "the current input device".to_owned());
            let why = error.localizedDescription().to_string();
            tracing::warn!(
                device,
                %why,
                "voice: voice processing refused on the input; listening half duplex"
            );
            crate::voice_log::record(
                VoiceEventKind::Refused,
                Some(format!(
                    "voice processing refused on {device}: {why}; listening half duplex"
                )),
            );
            let plain = unsafe { AVAudioEngine::new() };
            let plain_input = unsafe { plain.inputNode() };
            (plain, plain_input, Some(device))
        }
    };
    let format = unsafe { input.outputFormatForBus(0) };
    // The tap's rate, for the end-of-turn listener's resampler.
    let rate = unsafe { format.sampleRate() } as u32;
    // A new capture: the end-of-turn listener starts afresh on it.
    crate::voice_turn_models::ear().interrupt();

    let slot: Arc<RequestSlot> = Arc::new(Mutex::new(None));
    let fed = Arc::clone(&slot);
    let meter = Mutex::new(Meter::new());
    let epoch = Instant::now();
    let tap = RcBlock::new(
        move |buffer: std::ptr::NonNull<AVAudioPCMBuffer>,
              _when: std::ptr::NonNull<AVAudioTime>| {
            let request = fed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(request) = request.as_ref() {
                unsafe { request.appendAudioPCMBuffer(buffer.as_ref()) };
            }
            drop(request);
            let buffer = unsafe { buffer.as_ref() };
            let channels = unsafe { buffer.floatChannelData() };
            if channels.is_null() {
                return;
            }
            let frames = unsafe { buffer.frameLength() } as usize;
            let stride = unsafe { buffer.stride() }.max(1);
            let samples =
                unsafe { std::slice::from_raw_parts((*channels).as_ptr(), frames * stride) };
            let rms = level::rms(samples.iter().copied().step_by(stride));
            let reading = meter
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .feed(rms, epoch.elapsed());
            if let Some(level) = reading {
                sink(TurnEvent::Level(level));
            }
            // The end-of-turn models' copy (AD-411): into a pooled buffer,
            // or dropped — never an allocation or a wait on this thread.
            crate::voice_turn_models::ear().hear(
                samples.iter().copied().step_by(stride),
                rate,
                crate::voice_log::now_ms(),
            );
        },
    );
    unsafe {
        input.installTapOnBus_bufferSize_format_block(
            0,
            TAP_FRAMES,
            Some(&*format),
            RcBlock::as_ptr(&tap),
        )
    };
    unsafe { engine.prepare() };
    if let Err(error) = unsafe { engine.startAndReturnError() } {
        unsafe { input.removeTapOnBus(0) };
        return Err(error.localizedDescription().to_string());
    }

    let inbox = commands.clone();
    let on_change = RcBlock::new(move |_note: std::ptr::NonNull<NSNotification>| {
        let _ = inbox.send(Command::Audio(AudioNotice::EngineChanged));
    });
    let change_observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(AVAudioEngineConfigurationChangeNotification),
            Some(&engine),
            None,
            &on_change,
        )
    };
    let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str(ACTIVITY_REASON),
    );
    Ok(Capture {
        engine,
        slot,
        _tap: tap,
        change_observer,
        activity,
        half_duplex,
    })
}

/// `AudioObjectPropertyAddress`, as CoreAudio lays it out.
#[repr(C)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

// CoreAudio's one property reader, for the name of the input device voice
// processing was refused on: the sentence beside the switch names the
// device (AD-213), and `AVAudioEngine` has no spelling of it. (A plain
// comment: rustdoc has no page for an extern block, and a `///` here is an
// error under `-D warnings`.)
#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

/// The default input device's name as Sound settings show it ("MacBook Pro
/// Microphone", "BlackHole 2ch"), or `None` when CoreAudio has no default
/// input or will not name it. Read only after voice processing was refused,
/// for the refusal's sentence; never on the capture path that worked.
#[allow(unsafe_code)]
fn default_input_device_name() -> Option<String> {
    // SAFETY: `AudioObjectGetPropertyData` is called with the address, size
    // and out-pointer shapes its header documents: the default-input query
    // fills one `AudioDeviceID` (u32) into `device`, and the name query fills
    // one `CFStringRef` into `name`, which the caller owns (+1) and which is
    // toll-free bridged to `NSString`, so `Retained::from_raw` takes that
    // ownership and releases it once. Each call's `size` is the exact size
    // of its out value, and a non-zero status leaves the out value unread.
    let mut device: u32 = 0;
    let mut size = u32::try_from(std::mem::size_of::<u32>()).ok()?;
    let address = AudioObjectPropertyAddress {
        selector: DEFAULT_INPUT_DEVICE,
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    };
    let status = unsafe {
        AudioObjectGetPropertyData(
            AUDIO_OBJECT_SYSTEM,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            (&mut device as *mut u32).cast(),
        )
    };
    if status != 0 || device == 0 {
        return None;
    }
    let mut name: *mut NSString = std::ptr::null_mut();
    let mut size = u32::try_from(std::mem::size_of::<*mut NSString>()).ok()?;
    let address = AudioObjectPropertyAddress {
        selector: OBJECT_NAME,
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    };
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            (&mut name as *mut *mut NSString).cast(),
        )
    };
    if status != 0 || name.is_null() {
        return None;
    }
    let name = unsafe { Retained::from_raw(name) }?;
    Some(name.to_string())
}

/// Tear one capture down: observer off, tap off, engine stopped, slot
/// emptied, App Nap assertion ended.
#[allow(unsafe_code)]
fn stop_capture(capture: &Capture) {
    // SAFETY: the objects are the retained ones `start_capture` built;
    // `removeObserver:` takes the token that registration returned,
    // `removeTapOnBus:` and `stop` are documented as safe while the engine
    // runs and harmless when it does not, and `endActivity:` takes the
    // token `beginActivityWithOptions:reason:` returned, once.
    forget_observer(&capture.change_observer);
    let input = unsafe { capture.engine.inputNode() };
    unsafe { input.removeTapOnBus(0) };
    unsafe { capture.engine.stop() };
    *capture
        .slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    unsafe { NSProcessInfo::processInfo().endActivity(&capture.activity) };
}

/// `AVAudioEngine.isRunning`.
#[allow(unsafe_code)]
fn engine_running(engine: &AVAudioEngine) -> bool {
    // SAFETY: a read-only property on the retained engine.
    unsafe { engine.isRunning() }
}

/// Start a fresh on-device recognition request on `slot` for `locale` —
/// the one `keeper_recordings::voice::locale::choose` answered, never the
/// system's — and the task that answers it through `handler`.
#[allow(unsafe_code)]
fn start_request(
    locale: &NSLocale,
    hints: &[String],
    handler: &RcBlock<dyn Fn(*mut SFSpeechRecognitionResult, *mut NSError)>,
    slot: &RequestSlot,
    serial: u64,
    last_heard: Arc<AtomicU64>,
) -> Result<Recognition, String> {
    // SAFETY: the request is freshly allocated and retained by the slot and
    // the returned `Recognition`; `requiresOnDeviceRecognition` is set before
    // the task is created, and the recogniser's `supportsOnDeviceRecognition`
    // was checked first, which is the precondition Apple names for the flag
    // to be honoured. The handler block is copied by the call. Placing the
    // request in the slot before the task exists means the first buffers
    // reach it, which Apple permits (audio may be appended before the task
    // starts).
    let Recognizer::Ready(recognizer) = recognizer_for(locale) else {
        return Err(format!(
            "no on-device recogniser for {}",
            locale.localeIdentifier()
        ));
    };
    let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
    unsafe { request.setRequiresOnDeviceRecognition(true) };
    unsafe { request.setShouldReportPartialResults(true) };
    if !hints.is_empty() {
        let strings: Vec<Retained<NSString>> =
            hints.iter().map(|hint| NSString::from_str(hint)).collect();
        unsafe { request.setContextualStrings(&NSArray::from_retained_slice(&strings)) };
    }
    *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(request.clone());
    let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, handler) };
    Ok(Recognition {
        _recognizer: recognizer,
        request,
        task,
        serial,
        started: Instant::now(),
        last_heard,
    })
}

/// End one request: audio ended, task cancelled. The capture stays.
#[allow(unsafe_code)]
fn end_request(recognition: &Recognition) {
    // SAFETY: the retained objects `start_request` built; `endAudio` and
    // `cancel` are idempotent. The cancelled task's handler receives an
    // error whose serial is stale by then.
    unsafe { recognition.request.endAudio() };
    unsafe { recognition.task.cancel() };
}

/// End one request's audio for its final words (AD-411): `endAudio` alone,
/// so the task finishes what it heard instead of being cancelled.
#[allow(unsafe_code)]
fn finish_request(recognition: &Recognition) {
    // SAFETY: the retained request `start_request` built, still held by the
    // worker's `Recognition`; `endAudio` is idempotent and only tells the
    // request no more audio is coming. The tap no longer appends to it: the
    // worker took it out of the slot first.
    unsafe { recognition.request.endAudio() };
}

/// Read one recogniser callback: `Ok(Some((text, is_final)))`, `Ok(None)` for
/// a callback with nothing in it, `Err(reason)` for an error.
#[allow(unsafe_code)]
fn read_result(
    result: *mut SFSpeechRecognitionResult,
    error: *mut NSError,
) -> Result<Option<(String, bool)>, String> {
    // SAFETY: Apple's contract for `resultHandler` is that each pointer is
    // either nil or a valid object for the duration of the call; both are
    // null-checked and only read, never retained past the call.
    if let Some(error) = unsafe { error.as_ref() } {
        return Err(error.localizedDescription().to_string());
    }
    let Some(result) = (unsafe { result.as_ref() }) else {
        return Ok(None);
    };
    let text = unsafe { result.bestTranscription() };
    let text = unsafe { text.formattedString() }.to_string();
    let is_final = unsafe { result.isFinal() };
    Ok(Some((text, is_final)))
}

/// `-[NSNotificationCenter removeObserver:]` for one registration token.
#[allow(unsafe_code)]
fn forget_observer(observer: &ProtocolObject<dyn NSObjectProtocol>) {
    // SAFETY: the token is the one registration returned, still retained by
    // the caller for this call; removing it twice is harmless.
    let center = NSNotificationCenter::defaultCenter();
    let object: &AnyObject = observer.as_ref();
    unsafe { center.removeObserver(object) };
}

/// `[[AVSpeechSynthesizer alloc] init]`.
#[allow(unsafe_code)]
fn new_synthesizer() -> Retained<AVSpeechSynthesizer> {
    // SAFETY: a plain allocation with no arguments.
    unsafe { AVSpeechSynthesizer::new() }
}

/// The languages of every installed voice (`+[AVSpeechSynthesisVoice
/// speechVoices]`), as the framework spells them (`pl-PL`), each once,
/// sorted. 180 voices on the Mac this was measured on, one Polish; the
/// caller caches the answer.
#[allow(unsafe_code)]
fn voice_languages() -> Vec<String> {
    // SAFETY: `speechVoices` returns an array the binding retains, and
    // `language` is a read-only property on each retained voice. Neither
    // prompts nor touches the network: the list is the voices installed on
    // this Mac.
    let voices = unsafe { AVSpeechSynthesisVoice::speechVoices() };
    let mut languages: Vec<String> = voices
        .to_vec()
        .iter()
        .map(|voice| unsafe { voice.language() }.to_string())
        .collect();
    languages.sort_unstable();
    languages.dedup();
    languages
}

/// `+[AVSpeechSynthesisVoice voiceWithLanguage:]` for `language`: the
/// system's default voice for that language, or `None` when it has none —
/// which the caller refuses rather than letting the utterance take the
/// default voice of another language.
#[allow(unsafe_code)]
fn voice_for_language(language: &str) -> Option<Retained<AVSpeechSynthesisVoice>> {
    // SAFETY: a class method taking a BCP-47 string; it answers nil for a
    // language with no voice, which objc2 surfaces as `None`. It neither
    // prompts nor touches the network.
    unsafe { AVSpeechSynthesisVoice::voiceWithLanguage(Some(&NSString::from_str(language))) }
}

/// The voice's `name`, for the log line that says which voice spoke.
#[allow(unsafe_code)]
fn voice_name(voice: &AVSpeechSynthesisVoice) -> String {
    // SAFETY: a read-only property on the retained voice.
    unsafe { voice.name() }.to_string()
}

/// The dominant language of `text` by `NLLanguageRecognizer`, constrained
/// to `constraints` (language subtags, `pl`, `en`), or `None` when the
/// recogniser cannot tell. On-device: `NaturalLanguage` has no network
/// path, and no text leaves this Mac to be classified (AD-188).
#[allow(unsafe_code)]
fn detect_language(text: &str, constraints: &[String]) -> Option<String> {
    if constraints.is_empty() {
        return None;
    }
    // SAFETY: a plain allocation; `setLanguageConstraints:` copies the
    // array of language strings; `processString:` reads the string and
    // `dominantLanguage` answers a retained string or nil. All are
    // documented on the object itself, and none prompt or touch the
    // network.
    let recognizer = unsafe { NLLanguageRecognizer::new() };
    let languages: Vec<Retained<NSString>> = constraints
        .iter()
        .map(|language| NSString::from_str(language))
        .collect();
    unsafe { recognizer.setLanguageConstraints(&NSArray::from_retained_slice(&languages)) };
    unsafe { recognizer.processString(&NSString::from_str(text)) };
    let dominant = unsafe { recognizer.dominantLanguage() }?.to_string();
    // `NLLanguageUndetermined` is spelled `und`; the binding may hand it
    // over rather than nil, and it means the same thing.
    (dominant != "und" && !dominant.is_empty()).then_some(dominant)
}

/// `speakUtterance:` with `voice` set on the utterance explicitly (Epic
/// 64, AD-182) — never the default voice, which is the language of the
/// system and not necessarily of the text.
#[allow(unsafe_code)]
fn speak_text(synthesizer: &AVSpeechSynthesizer, text: &str, voice: &AVSpeechSynthesisVoice) {
    // SAFETY: the utterance is freshly allocated from a Rust string and
    // retained across the call; `setVoice:` retains the voice on it;
    // `speakUtterance:` copies what it needs and queues it. All are
    // documented as callable from any thread.
    let utterance = unsafe {
        AVSpeechUtterance::initWithString(AVSpeechUtterance::alloc(), &NSString::from_str(text))
    };
    unsafe { utterance.setVoice(Some(voice)) };
    unsafe { synthesizer.speakUtterance(&utterance) };
}

/// `stopSpeakingAtBoundary:AVSpeechBoundaryImmediate` — mid-word, which is
/// what a stop means.
#[allow(unsafe_code)]
fn stop_speech(synthesizer: &AVSpeechSynthesizer) {
    // SAFETY: a documented enum value on the retained synthesiser; returns
    // whether anything was stopped, which is not needed.
    let _ = unsafe { synthesizer.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate) };
}

/// `isSpeaking`: true while an utterance is queued or sounding.
#[allow(unsafe_code)]
fn is_speaking(synthesizer: &AVSpeechSynthesizer) -> bool {
    // SAFETY: a read-only property on the retained synthesiser.
    unsafe { synthesizer.isSpeaking() }
}
