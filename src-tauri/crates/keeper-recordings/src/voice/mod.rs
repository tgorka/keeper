//! Voice (Epic 62, Stories 62.4–62.6): a turn you can speak, decided here.
//!
//! A **turn** is: the phrase is heard, the microphone opens, what was said
//! becomes text, the text goes to the agent as an ordinary message, the answer
//! streams back, the answer is spoken. The state machine over those steps is
//! [`turn::advance`]; the phrase that starts it is [`phrase::WakePhrase`]; and
//! [`Turn`] is the driver the shell holds — it applies events, matches the
//! phrase while idle, and turns the machine's [`Effect`]s into calls on a
//! [`VoicePort`].
//!
//! Everything that touches CoreAudio or the Speech framework is a port
//! implementation in the `keeper` shell (`voice_ios.rs`). This module names
//! no Apple symbol and links no Apple crate: it is tested on the dev host
//! against a fake port, which is the only way any of it gets tested at all
//! (AD-55/AD-56 — the shell is a call site and decides nothing).
//!
//! # What the port never does
//!
//! Recognition happens **on the device or not at all** (FR-402, NFR-50). The
//! language it runs in is [`locale::choose`]'s answer — the person's choice
//! when it can run here, otherwise a refusal that names what can — and a
//! port whose on-device model is missing answers
//! [`VoiceUnavailable::NoOnDeviceModel`] with the locale, so the surface
//! tells the person which language to download. There is no server path to
//! fall back to, here or in the port, because `docs/egress.md` names every
//! destination keeper contacts and Apple's speech servers are not on it.
//!
//! # What armed listening is, and what it costs
//!
//! iOS does not let an app *start* recording from the background, so the
//! phrase is armed by a deliberate act with keeper in front (FR-405: off
//! until chosen). A session armed that way keeps running when another app
//! comes in front or the screen locks, because the shell declares the audio
//! background mode and records in the play-and-record category. What that
//! costs — the microphone indicator, the battery — is said once, in
//! [`platform::VoicePlatform::limits`], beside the switch (FR-406) - per
//! platform, because what takes the microphone away has a name and it is not
//! the same name on a Mac as on a phone.

pub mod android;
pub mod authorization;
pub mod away;
pub mod backchannel;
pub mod banner;
pub mod end_of_turn;
pub mod events;
pub mod island;
pub mod level;
pub mod locale;
pub mod phrase;
pub mod platform;
pub mod request;
pub mod segments;
pub mod speech;
pub mod target;
pub mod timings;
pub mod turn;
pub mod turn_models;

use std::sync::Arc;

pub use authorization::{authorize, next_ask, Ask, Consent, ConsentPort, Permission};
pub use phrase::{PhraseRefused, WakePhrase};
pub use platform::VoicePlatform;
pub use turn::{
    advance, may_record, restarts_budget, silence_budget, Effect, TurnEvent, TurnState,
    END_OF_UTTERANCE_PAUSE, FINAL_WORDS_WAIT, NOTHING_HEARD_TIMEOUT, PAUSE_DECISION_WAIT,
};

use keeper_core::vm::{VoiceStateVm, VoiceUnavailableVm};

pub use keeper_core::registry::{DEFAULT_STOP_PHRASE, DEFAULT_WAKE_PHRASE};

/// Why the port cannot listen or speak right now.
///
/// Each variant is a cause; the sentence the surface shows is
/// [`VoiceUnavailable::message`], written once per cause with the
/// platform's nouns filled in from a [`VoicePlatform`] (Story 63.3): the
/// same cause reads "this phone … Settings > keeper" on iOS and "this Mac …
/// System Settings > Privacy & Security > Microphone" on macOS, and no
/// sentence exists twice. `NoOnDeviceModel` names the locale so the person
/// knows which language to download, and says why keeper will not simply
/// use the network instead.
///
/// `NoOnDeviceRecognition` is its neighbour and stays distinct from it: the
/// recogniser for that locale reports `supportsOnDeviceRecognition == false`,
/// which is the OS saying it has no on-device asset for the language ("No
/// Assistant asset for language pl-PL" in its own log). Adding the language
/// to the system's dictation languages may make one available — the
/// evidence does not say it always does, so the sentence says "may" — and
/// the other way out is to choose a language this device can already run,
/// which the refusal carries and names ([`locale::choose`]).
///
/// `NoRecognizer` is the one that must not be confused with any other. A
/// build whose Xcode project does not link `Speech.framework` still compiles
/// and still ships every `voice_*` command, because objc2 reaches
/// `SFSpeechRecognizer` by name at run time and nothing in the link line
/// demands the framework; the class is simply never registered. Such a
/// build once reported `Unsupported` — the desktop's sentence — and voice
/// looked configured and inert with nothing anyone could act on. So the
/// port names the missing class as a defect of the build, in words that
/// cannot be mistaken for a permission or a language download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceUnavailable {
    /// The person has not allowed the microphone or speech recognition, or
    /// the device restricts them.
    NotAuthorized,
    /// The recogniser exists for the locale and can run on the device, but
    /// its model is not available right now, and keeper refuses the server
    /// fallback.
    NoOnDeviceModel {
        /// The locale identifier the recogniser was asked for (e.g. `pl-PL`).
        locale: String,
    },
    /// The recogniser for the locale reports no on-device recognition
    /// (`supportsOnDeviceRecognition == false`), or the locale is not one
    /// the framework lists at all, and keeper refuses the server fallback.
    /// Carries what can run instead.
    NoOnDeviceRecognition {
        /// The locale identifier that was asked for, in canonical form
        /// (e.g. `pl-PL`).
        locale: String,
        /// Every locale this device can run on its own, in the port's
        /// sorted order; empty when none can.
        on_device: Vec<String>,
    },
    /// The device has no audio input route.
    NoMicrophone,
    /// `SFSpeechRecognizer` is not registered in this process: the build
    /// was linked without `Speech.framework`. A defect of the build, not of
    /// the device, its settings or its languages.
    NoRecognizer,
    /// The answer is in a language this device has no synthesiser voice
    /// for (Epic 64, AD-182), so it stays on the screen: a voice of another
    /// language reading it is the failure the epic opens with, never a
    /// fallback. Carries the language as [`speech::choose_voice`] named it.
    NoVoice {
        /// The detected language, as the detector spelled it (`pl`).
        language: String,
    },
    /// This system is older than the first version whose on-device
    /// recogniser can listen to keeper's own echo-cancelled capture (Epic
    /// 98, story 98.4: Android 13, `android::VOICE_FROM_API`). Nothing in
    /// keeper's settings changes that, and keeper will not listen through
    /// a recogniser that might use a server instead.
    SystemTooOld {
        /// The first system version that can, as a person names it
        /// (`Android 13`).
        needs: String,
    },
    /// The port has not read the device yet (Epic 98, story 98.4: Android's
    /// facts come from the Kotlin half a moment after launch, and again
    /// after a read that failed). Not an answer: the shell keeps the
    /// question unanswered and asks again ([`VoiceUnavailable::answered`]),
    /// so no voice surface is drawn or erased on it (AD-179).
    NotReadYet,
    /// keeper is behind another app (Epic 98, story 98.4): Android gives an
    /// app with no microphone foreground service only silence there, so
    /// nothing is heard or read aloud until keeper is back in front
    /// ([`android::LEFT_THE_FRONT`]).
    LeftTheFront,
    /// This build has no voice port.
    Unsupported,
}

impl VoiceUnavailable {
    /// The sentence the surface shows, with `platform`'s nouns in it.
    ///
    /// Every hole is one of [`VoicePlatform`]'s fields; the words around the
    /// holes are the same on every platform. `NoRecognizer` names the kind
    /// of device only to say that no device of that kind is at fault — the
    /// defect is the build's — and `Unsupported` has nothing to name.
    pub fn message(&self, platform: &VoicePlatform) -> String {
        let VoicePlatform {
            noun,
            allow,
            download,
            voice_download,
            ..
        } = platform;
        match self {
            Self::NotAuthorized => format!(
                "keeper is not allowed to use the microphone or speech recognition on this {noun} — {allow}"
            ),
            Self::NoOnDeviceModel { locale } => format!(
                "on-device speech recognition for {locale} is not on this {noun} — {download}; keeper never sends your voice to a server"
            ),
            Self::NoOnDeviceRecognition { locale, on_device } if on_device.is_empty() => format!(
                "this {noun} has no on-device speech recognition for {locale} or for any other language, and keeper never sends your voice to a server — {download}, which may add it"
            ),
            Self::NoOnDeviceRecognition { locale, on_device } => format!(
                "this {noun} has no on-device speech recognition for {locale}, and keeper never sends your voice to a server — {download}, which may add it, or choose a language this {noun} can already run on its own: {}",
                on_device.join(", ")
            ),
            Self::NoMicrophone => "no microphone is available on this device".to_owned(),
            Self::NoVoice { language } => format!(
                "this {noun} has no voice for {}, so the answer stays on the screen instead of being read aloud — {voice_download}",
                speech::describe(language)
            ),
            Self::NoRecognizer => format!(
                "this build of keeper was made without Apple's Speech framework, so it cannot recognise speech on any {noun} — no setting or language download changes that; install a build whose Xcode project links Speech.framework"
            ),
            Self::SystemTooOld { needs } => format!(
                "listening needs {needs} or later, and this {noun} runs an older version — keeper never sends your voice to a server instead"
            ),
            Self::NotReadYet => format!(
                "keeper is still reading what this {noun} can do for voice; it answers in a moment"
            ),
            Self::LeftTheFront => android::LEFT_THE_FRONT.to_owned(),
            Self::Unsupported => "voice is not available in this build".to_owned(),
        }
    }

    /// Whether this is an answer at all. [`VoiceUnavailable::NotReadYet`]
    /// is not: a surface asking now is told to ask again, rather than shown
    /// a refusal or — worse — `Unsupported`'s absence (AD-179).
    pub fn answered(&self) -> bool {
        !matches!(self, Self::NotReadYet)
    }

    /// The refusal as the surface receives it: the kind, the locale where
    /// there is one, and [`VoiceUnavailable::message`].
    pub fn vm(&self, platform: &VoicePlatform) -> VoiceUnavailableVm {
        let message = self.message(platform);
        match self {
            Self::NotAuthorized => VoiceUnavailableVm::NotAuthorized { message },
            Self::NoOnDeviceModel { locale } => VoiceUnavailableVm::NoOnDeviceModel {
                locale: locale.clone(),
                message,
            },
            Self::NoOnDeviceRecognition { locale, .. } => {
                VoiceUnavailableVm::NoOnDeviceRecognition {
                    locale: locale.clone(),
                    message,
                }
            }
            Self::NoMicrophone => VoiceUnavailableVm::NoMicrophone { message },
            Self::NoVoice { language } => VoiceUnavailableVm::NoVoice {
                language: language.clone(),
                message,
            },
            Self::NoRecognizer => VoiceUnavailableVm::NoRecognizer { message },
            Self::SystemTooOld { needs } => VoiceUnavailableVm::SystemTooOld {
                needs: needs.clone(),
                message,
            },
            Self::NotReadYet => VoiceUnavailableVm::NotReadYet { message },
            Self::LeftTheFront => VoiceUnavailableVm::LeftTheFront { message },
            Self::Unsupported => VoiceUnavailableVm::Unsupported { message },
        }
    }
}

/// Where a port delivers what it heard.
///
/// The port calls it from whatever thread the recogniser or synthesiser
/// answers on; the shell's sink hands the event to [`Turn::drive`] on its own
/// terms. A port never holds the turn's lock.
pub type EventSink = Arc<dyn Fn(TurnEvent) + Send + Sync>;

/// The impure half. iOS implements it over `SFSpeechRecognizer`,
/// `AVAudioEngine` and `AVSpeechSynthesizer`; tests implement it over a fake.
/// `keeper-core` never touches CoreAudio.
///
/// A port names the platform it runs on ([`VoicePort::platform`]), and that
/// is required rather than defaulted: a default would be a platform nobody
/// named, and the whole of Story 63.3 is that the differences between the
/// platforms are named, not discovered (AD-175). The two locale methods are
/// required for the same reason: a port that defaulted to "no locale can
/// run here" or that silently ignored the person's choice would be a port
/// nobody noticed was wrong.
///
/// A port reports back through the [`EventSink`] it was constructed with:
/// [`TurnEvent::PartialHeard`] and [`TurnEvent::FinalHeard`] from
/// recognition, [`TurnEvent::SpeechDetected`] with the transcript while it
/// is speaking or paused (and [`TurnEvent::FinalHeard`] for a final one),
/// [`TurnEvent::SentenceSpoken`] each time the synthesiser reads an
/// utterance to its end, [`TurnEvent::Silence`] when the answer it was
/// speaking ends — never while paused — and [`TurnEvent::Failed`] when the
/// OS fails it. It never emits `WakeMatched` or `StopHeard` — matching is
/// [`Turn`]'s — and never runs a silence clock; that is the shell's,
/// budgeted by [`silence_budget`].
pub trait VoicePort: Send + Sync {
    /// The platform this port runs on: the nouns its refusals name and
    /// whether the OS keeps its own voice out of the transcript.
    fn platform(&self) -> VoicePlatform;

    /// Whether listening and speaking can work right now, and if not, why.
    fn availability(&self) -> Result<(), VoiceUnavailable>;

    /// The locales this device can recognise on its own, and the system's,
    /// as the OS spells them ([`locale::DeviceLocales`]). Enumerating them
    /// means constructing one recogniser per supported locale — measured
    /// at 0.41 s for 63 on a Mac — so a port answers from a cache it fills
    /// once, not per probe.
    fn locales(&self) -> locale::DeviceLocales;

    /// Record the person's choice of locale (`voice.locale`; `None` is
    /// "choose for me"). The port hands it to [`locale::choose`] with its
    /// own enumeration before every availability probe and every request,
    /// and builds the recogniser for the answer; it decides nothing itself.
    fn set_locale(&self, requested: Option<String>);

    /// Open the microphone and start (or restart) recognition on a fresh
    /// request. `wake` is a vocabulary hint for the recogniser — the phrase's
    /// words are what it should expect to hear — never a mode: the port
    /// transcribes, and the turn decides what a transcript means.
    fn start_listening(&self, wake: Option<&WakePhrase>) -> Result<(), VoiceUnavailable>;

    /// End recognition and let the microphone and the audio session go.
    /// Idempotent.
    fn stop_listening(&self);

    /// The languages this device has a synthesiser voice for, as the
    /// framework spells them (`pl-PL`, `en-US`), each once, sorted.
    /// Enumerating the voices is a framework call the port caches the way
    /// it caches [`VoicePort::locales`], refreshed on the same deliberate
    /// act, so a voice downloaded while keeper runs is seen the next time
    /// the language is chosen.
    fn voices(&self) -> Vec<String>;

    /// The locale recognition runs in — [`locale::in_force`]'s answer over
    /// the person's choice and this device's enumeration. The language a
    /// spoken turn was asked in, and the one its answer is spoken in when
    /// the text's own language cannot be told ([`speech::choose_voice`]).
    fn listening(&self) -> String;

    /// The dominant language of `text`, from among `constraints` (language
    /// subtags, `pl`, `en`), or `None` when the detector cannot tell.
    /// On-device or not at all (AD-188): the port never sends the text
    /// anywhere to have it classified. A port with no detector answers
    /// `None`, which [`speech::choose_voice`] reads as "the listening
    /// language".
    fn detect_language(&self, text: &str, constraints: &[String]) -> Option<String>;

    /// Read `text` aloud in the voice for `language` — one of
    /// [`VoicePort::voices`], chosen by [`speech::choose_voice`]. A port
    /// whose framework answers no voice for it refuses with
    /// [`VoiceUnavailable::NoVoice`] rather than reading in the default
    /// voice (AD-27): a mismatched voice is the exact failure Epic 64 opens
    /// with. Whether the microphone is open meanwhile is the turn's decision
    /// ([`may_record`]): on a full-duplex platform it stays open for
    /// barge-in; on a half-duplex one the turn released it first.
    fn speak(&self, text: &str, language: &str) -> Result<(), VoiceUnavailable>;

    /// Read `text` aloud after what is being read (Epic 68, AD-214): queued
    /// on the same synthesiser as the running utterance, in the voice for
    /// `language`, spoken in its turn. Nothing else changes for it — no roll
    /// of the recogniser, no ducking, no new flag: those happened once at
    /// [`VoicePort::speak`] and hold for the answer. `stop_speaking` drops
    /// the queue with the utterance. While paused
    /// ([`VoicePort::pause_speaking`]) a queued sentence waits for
    /// [`VoicePort::continue_speaking`] even when nothing was left to pause.
    /// Refuses the way `speak` does.
    fn enqueue(&self, text: &str, language: &str) -> Result<(), VoiceUnavailable>;

    /// Stop reading aloud immediately, queued utterances included.
    /// Idempotent.
    fn stop_speaking(&self);

    /// Pause reading aloud immediately, mid-word, keeping the utterance and
    /// the queue (AD-411). While paused the port reports no
    /// [`TurnEvent::Silence`]: an answer that ran out as the pause landed is
    /// reported once [`VoicePort::continue_speaking`] finds nothing left to
    /// read. Recognition goes on as it was. Returns once the synthesiser
    /// has paused. Idempotent.
    fn pause_speaking(&self);

    /// Go on reading from where [`VoicePort::pause_speaking`] stopped, after
    /// starting a fresh recognition request, so the next utterance over the
    /// answer is not read with the one just decided. With nothing left to
    /// read, the answer's end is reported as [`TurnEvent::Silence`] as
    /// ever. Returns once the synthesiser has resumed.
    fn continue_speaking(&self);

    /// Tell the recogniser the audio of this utterance has ended, so it
    /// delivers the final transcript of what it already heard as
    /// [`TurnEvent::FinalHeard`] (AD-411). The request stops receiving
    /// audio, and its task is not cancelled; the microphone stays open.
    /// Once `endAudio` has actually run the port delivers
    /// [`TurnEvent::AudioEnded`] with `finish` and that moment, or
    /// [`TurnEvent::NothingToFinish`] when it had no request to end — the
    /// turn decides what either means. The port starts a fresh request
    /// when [`request::rolls`] says so. A port with no recogniser has
    /// nothing to finish. Idempotent.
    fn finish_recognition(&self, finish: u64);

    /// The name of the input device this port could not get voice
    /// processing on for the capture it has up — the Mac's fact for
    /// `VoicePlatform::half_duplex_sentence` (AD-213). `None` on every port
    /// that keeps its own voice out, and on every port whose platform has
    /// no such refusal.
    fn half_duplex(&self) -> Option<String> {
        None
    }
}

/// The turn the shell holds: the machine's state plus the wake and stop
/// phrases, and the four rules that sit between an event and the table.
///
/// **Matching**: while `Idle` with a phrase set, a transcript that contains
/// the phrase becomes [`TurnEvent::WakeMatched`]; every other transcript in
/// `Idle` is noise and is ignored. **Stopping** (AD-208): while `Speaking`
/// with a stop phrase set, a barge-in whose words contain it becomes
/// [`TurnEvent::StopHeard`] and ends the turn; any other barge-in keeps
/// FR-403's shape and asks a new question; the same holds while `Paused`.
/// **Pausing** (AD-411): while `Paused`, what the person said is
/// [`backchannel`]'s to decide in the language recognition runs in — the
/// recogniser's final words, or the decision window's
/// [`TurnEvent::Silence`], settle it; the voice activity model's speech end
/// settles a short wordless one at once — and the table is handed the
/// verdict as [`TurnEvent::Resolved`]. **Re-arming**: when a turn ends
/// — on its own (silence, an empty transcript, an empty answer, the spoken
/// answer ending) or because the person stopped it, by the button or by the
/// word — and a phrase is set, the microphone is released for the turn
/// (NFR-51) and opened again for the phrase, because the switch is a
/// standing choice and a stop ends *this turn*, not the listening (Story
/// 62.5: someone driving cannot come back to re-arm it). Only a failure
/// leaves the device released: a port that refused to open would refuse
/// again, and re-arming would be a loop — it is tried again by
/// [`should_rearm`] once the refusal has cleared, not before. The switch,
/// not a stop, is what turns listening off. **Half-duplex** (AD-175): where
/// [`may_record`] says the device may not be open in the state the table
/// moved to, the turn does not open it and releases it if it was — before
/// the `Speak`, so the port never records its own answer. On iOS the rule
/// allows every state the table opens the device in, so nothing there
/// changes. **Level** (Story 64.3, AD-186): a [`TurnEvent::Level`] is not a
/// transition. It is recorded while the device is open for a turn —
/// `Listening`, `Finishing` and `Heard` — and cleared when the turn moves anywhere else,
/// so a snapshot never carries a level from a microphone that is closed.
/// **Closing** (Epic 68, AD-214): the table ends `Speaking` on the
/// synthesiser's [`TurnEvent::Silence`], but while the answer is still
/// arriving a queue that drained faster than the stream is not the end —
/// that `Silence` is swallowed, and the turn stays `Speaking` for the next
/// sentence. Once [`TurnEvent::AnswerDone`] has closed the answer, the next
/// `Silence` ends the turn; and an `AnswerDone` with nothing left to say,
/// arriving after the queue already drained, ends it at once, since no
/// `Silence` is coming. **The wait** (AD-215): the shell stamps when the
/// request left and when its first token came ([`Turn::note_sent`],
/// [`Turn::note_first_token`]) — the clock is the shell's, the arithmetic
/// and what the snapshot says are here.
#[derive(Debug)]
pub struct Turn {
    platform: VoicePlatform,
    state: TurnState,
    wake: Option<WakePhrase>,
    /// The word that ends an answer (AD-208). Recorded, never armed: it is
    /// matched on the barge-in transcript the port already delivers.
    stop: Option<WakePhrase>,
    /// Whether the last effect touching the device opened it. What the
    /// surface's "listening for the phrase" indicator reads.
    microphone_open: bool,
    /// The last level the port reported while `Listening`, `Finishing` or `Heard`;
    /// `None` before the first reading and in every other state.
    level: Option<f32>,
    /// The answer being read aloud, as a stream (AD-214).
    answer: Answer,
    /// The request out right now (AD-215): whom it went to and when, and
    /// when its first token came. `None` outside `Sending`/`Speaking`.
    sent: Option<Sent>,
    /// How long the last answer's first token took, kept across turns for
    /// the "first word after" line; `None` until a turn has answered.
    last_wait_ms: Option<i64>,
    /// The question whose answer this turn is waiting for or reading, by
    /// generation; `None` when no answer is this turn's. A new one is
    /// allocated with each [`Effect::SendText`], before the shell does
    /// anything with the text, so a send still on its way for an earlier
    /// question — abandoned, or replaced by a barge-in — can never move
    /// this one ([`Turn::owns_answer`]).
    question: Option<u64>,
    /// The last generation handed out.
    questions: u64,
    /// The language recognition runs in (a subtag, `en`), asked of the port
    /// by [`Turn::drive`] once as the answer pauses: the backchannel list's
    /// key while the pause is decided.
    language: String,
    /// The event the table was handed for the last move, after the
    /// driver's matching ([`Turn::table_event`]).
    table_event: Option<TurnEvent>,
    /// Bumped by every move that starts the silence budget afresh
    /// ([`restarts_budget`]): a timer stamped with an older one is spent.
    budget: u64,
    /// Why no question is taken now ([`Turn::shut`]).
    shut: Option<&'static str>,
}

/// What the driver knows about the answer's stream that the table does not.
#[derive(Debug, Default)]
struct Answer {
    /// `AnswerDone` has arrived: nothing more will be queued.
    closed: bool,
    /// The synthesiser reported `Silence` since the last utterance was
    /// handed to it, so nothing is playing and no `Silence` is owed.
    drained: bool,
    /// The language the first sentence was spoken in — the answer's choice,
    /// kept for every later sentence unless one is confidently another.
    language: Option<String>,
}

/// One request, stamped by the shell (AD-215).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    /// The agent's display name, for "Waiting for nixie".
    agent: String,
    /// When the request left, milliseconds since the Unix epoch.
    at_ms: i64,
    /// When the first token came, or `None` while the model is thinking.
    first_token_ms: Option<i64>,
}

impl Turn {
    /// An idle turn with no phrase, on `platform` — the port's own answer,
    /// [`VoicePort::platform`].
    pub fn new(platform: VoicePlatform) -> Self {
        Self {
            platform,
            state: TurnState::Idle,
            wake: None,
            stop: None,
            microphone_open: false,
            level: None,
            answer: Answer::default(),
            sent: None,
            last_wait_ms: None,
            question: None,
            questions: 0,
            budget: 0,
            language: String::new(),
            table_event: None,
            shut: None,
        }
    }

    /// The platform this turn's refusals and its half-duplex rule are for.
    pub fn platform(&self) -> &VoicePlatform {
        &self.platform
    }

    /// Where the turn is.
    pub fn state(&self) -> &TurnState {
        &self.state
    }

    /// The silence budget the turn is spending now. The shell stamps its
    /// timer with this, and feeds [`TurnEvent::Silence`] only if it is
    /// still the budget when the timer fires — checked under the same lock
    /// as the move it then makes, so a budget a later move replaced (a
    /// `Listening` pause overtaken by `Finishing`) can never end the turn.
    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// The phrase set, if any.
    pub fn wake(&self) -> Option<&WakePhrase> {
        self.wake.as_ref()
    }

    /// The stop phrase set, if any.
    pub fn stop_phrase(&self) -> Option<&WakePhrase> {
        self.stop.as_ref()
    }

    /// Set or clear the stop phrase (AD-208). No effects: the word is
    /// matched on transcripts the device already delivers while speaking,
    /// so nothing opens or closes for it. `None` means any barge-in asks a
    /// question, as before Epic 67.
    pub fn set_stop(&mut self, stop: Option<WakePhrase>) {
        self.stop = stop;
    }

    /// Whether the microphone is open right now, per the effects handed out.
    pub fn microphone_open(&self) -> bool {
        self.microphone_open
    }

    /// The input level the snapshot carries: the port's last reading while
    /// the device is open for a turn, `None` before the first and elsewhere.
    pub fn level(&self) -> Option<f32> {
        self.level
    }

    /// Whether a send made now belongs to this turn — the turn heard
    /// something and is waiting for the answer to speak (Epic 64, AD-182).
    /// The same predicate the surface applies before it reads an answer
    /// aloud, so the instruction on the request and the voice on the answer
    /// are decided by one rule.
    pub fn awaiting_send(&self) -> bool {
        matches!(
            self.state,
            TurnState::Heard { .. } | TurnState::Sending { .. }
        )
    }

    /// The question this turn's answer belongs to now, if any: the shell
    /// takes it with the text of an [`Effect::SendText`] and hands it back
    /// with everything the send reports.
    pub fn question(&self) -> Option<u64> {
        self.question
    }

    /// Whether what a send for `question` reports is this turn's to act on:
    /// `question` is the one the turn is waiting for, or reading aloud while
    /// the rest streams (Epic 68, AD-214). An earlier question's send — the
    /// person stopped it, or asked again — moves nothing, whichever order
    /// the two sends finish in.
    pub fn owns_answer(&self, question: u64) -> bool {
        self.question == Some(question) && (self.awaiting_send() || self.reading())
    }

    /// Whether an answer is being read: spoken, or paused while the person
    /// speaks over it.
    fn reading(&self) -> bool {
        matches!(self.state, TurnState::Speaking | TurnState::Paused { .. })
    }

    /// The event the table was handed for the last move, after the
    /// driver's matching — a transcript that matched the stop phrase is
    /// [`TurnEvent::StopHeard`], a pause's decision is
    /// [`TurnEvent::Resolved`]. `None` before the first and after a
    /// [`TurnEvent::Level`] or [`TurnEvent::SentenceSpoken`]. For the
    /// shell's record of the move.
    pub fn table_event(&self) -> Option<&TurnEvent> {
        self.table_event.as_ref()
    }

    /// The request for what the turn heard has left (AD-215): to `agent`, at
    /// `at_ms` on the shell's clock. Only a turn waiting for an answer is
    /// stamped; a typed message leaving while no turn runs is nothing here.
    pub fn note_sent(&mut self, agent: String, at_ms: i64) {
        if self.awaiting_send() {
            self.sent = Some(Sent {
                agent,
                at_ms,
                first_token_ms: None,
            });
        }
    }

    /// The first token of the answer came `after_ms` after the request left
    /// (AD-215) — the stream's own measurement, the same number the row's
    /// `ttft_ms` carries, so the line and the caption never disagree. Only
    /// the first is kept; a request never stamped is not measured. Returns
    /// whether this was the first, for the ring.
    pub fn note_first_token(&mut self, after_ms: i64) -> bool {
        match &mut self.sent {
            Some(sent) if sent.first_token_ms.is_none() => {
                sent.first_token_ms = Some(sent.at_ms.saturating_add(after_ms));
                self.last_wait_ms = Some(after_ms);
                true
            }
            _ => false,
        }
    }

    /// Whether the answer being read has finished arriving (AD-214) — for
    /// the log, which records the close once.
    pub fn answer_closed(&self) -> bool {
        self.reading() && self.answer.closed
    }

    /// Whether the standing choice is in force (Epic 65, AD-190): a phrase
    /// is set and either the device is open for it, or a turn is running,
    /// which re-arms it on its own end. False with no phrase, and false in
    /// `Idle` or `Failed` with the device released — the two states a port's
    /// refusal leaves behind, and the only ones [`should_rearm`] acts in.
    pub fn armed(&self) -> bool {
        self.wake.is_some()
            && (self.microphone_open
                || !matches!(self.state, TurnState::Idle | TurnState::Failed { .. }))
    }

    /// Set or clear the wake phrase.
    ///
    /// While `Idle` the device follows the phrase — set opens it, clear
    /// releases it — because a phrase nobody is listening for is a switch
    /// that does nothing (AD-27). `Failed` is the same resting place with a
    /// reason attached (the device is already released), so it follows the
    /// phrase too and moves to `Idle`: that is how a refusal at arming is
    /// tried again once it clears (AD-190), and how turning the switch off
    /// takes the stale reason with it. Mid-turn the phrase is only recorded;
    /// the turn's own end decides whether to re-arm. Either way the silence
    /// budget starts afresh: the shell arms its timer again after every set.
    pub fn set_wake(&mut self, wake: Option<WakePhrase>) -> Vec<Effect> {
        self.wake = wake;
        self.budget = self.budget.wrapping_add(1);
        let effects = if matches!(self.state, TurnState::Idle | TurnState::Failed { .. }) {
            self.state = TurnState::Idle;
            if self.wake.is_some() {
                vec![Effect::OpenMicrophone]
            } else {
                vec![Effect::ReleaseMicrophone]
            }
        } else {
            Vec::new()
        };
        self.note_device(&effects);
        effects
    }

    /// Take no phrase and no question from now on, for `reason`, or take them again (`None`). The answer
    /// being read is read to its end, whatever is said over it but the stop phrase, and then the device
    /// stays released. A question begun before ends the turn on `reason` and is not sent.
    pub fn shut(&mut self, reason: Option<&'static str>) {
        self.shut = reason;
    }

    /// Apply `event` and return what the shell must do, in order.
    ///
    /// A [`TurnEvent::Level`] never reaches the table: it is recorded for
    /// the snapshot where the device is open for a turn and dropped
    /// elsewhere, with no effects either way.
    pub fn apply(&mut self, event: TurnEvent) -> Vec<Effect> {
        self.table_event = None;
        if let TurnEvent::Level(level) = event {
            if self.meters() {
                self.level = Some(level.clamp(0.0, 1.0));
            }
            return Vec::new();
        }
        if event == TurnEvent::SentenceSpoken {
            return Vec::new();
        }
        let event = match (&self.state, &self.wake, &self.stop, &event) {
            (
                TurnState::Idle,
                Some(wake),
                _,
                TurnEvent::PartialHeard(t) | TurnEvent::FinalHeard(t),
            ) if self.shut.is_none() && wake.matches(t) => TurnEvent::WakeMatched,
            (
                TurnState::Speaking | TurnState::Paused { .. },
                _,
                Some(stop),
                TurnEvent::SpeechDetected(t) | TurnEvent::FinalHeard(t),
            ) if stop.matches(t) => TurnEvent::StopHeard,
            _ => event,
        };
        // Shut, the answer is read on whatever is said over it, and one that was paused already goes on
        // at the next word of it: a room that talks on would hold it for ever.
        let shut = self.shut.is_some();
        let event = match (&self.state, event) {
            (TurnState::Speaking, TurnEvent::SpeechDetected(_) | TurnEvent::FinalHeard(_))
                if shut =>
            {
                return Vec::new();
            }
            (TurnState::Paused { .. }, TurnEvent::SpeechDetected(_) | TurnEvent::FinalHeard(_))
                if shut =>
            {
                TurnEvent::Resolved(backchannel::Utterance::FalseOnset)
            }
            (_, event) => event,
        };
        // AD-411, pausing: the utterance is decided here, in the language
        // recognition runs in, and the table is handed the verdict.
        let event = match (&self.state, event) {
            (TurnState::Paused { heard, speech_ms }, TurnEvent::FinalHeard(text)) => {
                let words = if text.trim().is_empty() { heard } else { &text };
                TurnEvent::Resolved(backchannel::settle(words, *speech_ms, &self.language))
            }
            (TurnState::Paused { heard, speech_ms }, TurnEvent::Silence) => {
                TurnEvent::Resolved(backchannel::settle(heard, *speech_ms, &self.language))
            }
            (TurnState::Paused { heard, .. }, TurnEvent::SpeechEnded { speech_ms }) => {
                match backchannel::at_speech_end(heard, speech_ms) {
                    Some(utterance) => TurnEvent::Resolved(utterance),
                    None => TurnEvent::SpeechEnded { speech_ms },
                }
            }
            (_, event) => event,
        };
        let event = match event {
            TurnEvent::Resolved(backchannel::Utterance::Question(_)) if shut => {
                TurnEvent::Resolved(backchannel::Utterance::FalseOnset)
            }
            event => event,
        };
        // AD-214, closing: the synthesiser's end is the turn's end only once
        // the answer is closed; before that the queue merely ran dry.
        let event = match (&self.state, event) {
            (TurnState::Speaking, TurnEvent::Silence) if !self.answer.closed => {
                self.answer.drained = true;
                return Vec::new();
            }
            (TurnState::Speaking, TurnEvent::AnswerDone(rest))
                if rest.trim().is_empty() && self.answer.drained =>
            {
                TurnEvent::Silence
            }
            (_, event) => event,
        };
        let closes = matches!(event, TurnEvent::AnswerDone(_));
        let turn_ended = matches!(
            event,
            TurnEvent::Silence
                | TurnEvent::FinalHeard(_)
                | TurnEvent::AnswerDone(_)
                | TurnEvent::Abandoned
                | TurnEvent::StopHeard
                | TurnEvent::Resolved(_)
        );
        self.table_event = Some(event.clone());
        let before = std::mem::take(&mut self.state);
        let restart_from = before.clone();
        let (mut next, mut effects) = advance(before, event);
        let sends = |effect: &Effect| matches!(effect, Effect::SendText(_));
        if let Some(reason) = self.shut.filter(|_| effects.iter().any(sends)) {
            effects.retain(|effect| !sends(effect));
            effects.push(Effect::ReleaseMicrophone);
            next = TurnState::Failed {
                reason: reason.to_owned(),
            };
        }
        if restarts_budget(&restart_from, &next) {
            self.budget = self.budget.wrapping_add(1);
        }
        if matches!(next, TurnState::Idle)
            && turn_ended
            && self.wake.is_some()
            && !shut
            && effects.contains(&Effect::ReleaseMicrophone)
        {
            effects.push(Effect::OpenMicrophone);
        }
        if !may_record(&self.platform, &next) && device_after(self.microphone_open, &effects) {
            // AD-175: the table would leave the device open in a state this
            // platform may not record in. Do not open it, and close it if it
            // is open — first, so it is closed before the `Speak`.
            effects.retain(|effect| *effect != Effect::OpenMicrophone);
            if self.microphone_open {
                effects.insert(0, Effect::ReleaseMicrophone);
            }
        }
        if matches!(next, TurnState::Paused { .. }) && !device_after(self.microphone_open, &effects)
        {
            // A pause is decided by what the person says, so the device
            // listens — on a half-duplex platform it was released for the
            // speech, and the answer is silent now.
            effects.push(Effect::OpenMicrophone);
        }
        if effects
            .iter()
            .any(|effect| matches!(effect, Effect::Speak(_)))
        {
            self.answer = Answer::default();
        }
        if closes {
            self.answer.closed = true;
        }
        if effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::Speak(_) | Effect::Enqueue(_) | Effect::ContinueSpeaking
            )
        }) {
            // A resumed answer owes its end again: the port reports it once
            // it finds nothing left to read.
            self.answer.drained = false;
        }
        if !matches!(next, TurnState::Speaking | TurnState::Paused { .. }) {
            self.answer = Answer::default();
        }
        if matches!(
            next,
            TurnState::Idle | TurnState::Listening { .. } | TurnState::Failed { .. }
        ) {
            self.sent = None;
        }
        if effects
            .iter()
            .any(|effect| matches!(effect, Effect::SendText(_)))
        {
            self.questions += 1;
            self.question = Some(self.questions);
        } else if !matches!(
            next,
            TurnState::Heard { .. }
                | TurnState::Sending { .. }
                | TurnState::Speaking
                | TurnState::Paused { .. }
        ) {
            self.question = None;
        }
        self.state = next;
        if !self.meters() {
            self.level = None;
        }
        self.note_device(&effects);
        debug_assert!(
            !self.microphone_open || may_record(&self.platform, &self.state),
            "the device is open in a state the platform may not record in"
        );
        effects
    }

    /// Apply `event`, carry out the effects on `port`, and if the port refuses
    /// one, fail the turn — which releases the device — and carry that out
    /// too. Returns every effect that was attempted, for the caller's log.
    ///
    /// The port's platform is asked again here while the turn rests (`Idle`
    /// or `Failed`): on Android whether the device has an echo canceller is
    /// read from the device after the turn was made (Epic 98, story 98.4;
    /// [`VoicePlatform::android`]), and a turn must take it up before its
    /// next question. Never mid-turn, so a turn's half-duplex rule does not
    /// change under a microphone it already opened.
    pub fn drive(&mut self, event: TurnEvent, port: &dyn VoicePort) -> Vec<Effect> {
        if matches!(self.state, TurnState::Idle | TurnState::Failed { .. }) {
            self.platform = port.platform();
        }
        let was_paused = matches!(self.state, TurnState::Paused { .. });
        let mut effects = self.apply(event);
        if let Err(why) = perform(
            &effects,
            port,
            self.wake.as_ref(),
            &mut self.answer.language,
        ) {
            let recovery = self.apply(TurnEvent::Failed(why.message(&self.platform)));
            // A failed release cannot fail: `stop_*` are infallible.
            let _ = perform(
                &recovery,
                port,
                self.wake.as_ref(),
                &mut self.answer.language,
            );
            effects.extend(recovery);
        }
        // Asked once per pause, not per event heard over it: the port's
        // answer is a round trip to its worker under the voice lock.
        if !was_paused && matches!(self.state, TurnState::Paused { .. }) {
            self.language = locale::language(&port.listening());
        }
        effects
    }

    /// The surface's snapshot of this turn.
    pub fn vm(&self) -> VoiceStateVm {
        match &self.state {
            TurnState::Idle => VoiceStateVm::Idle {
                wake: self.wake.as_ref().map(|w| w.as_str().to_owned()),
                listening_for_wake: self.wake.is_some() && self.microphone_open,
                last_wait_ms: self.last_wait_ms,
            },
            // The surface draws the wait for the last words as listening: the
            // microphone is still open and the words are still the partials.
            TurnState::Listening { heard } | TurnState::Finishing { heard, .. } => {
                VoiceStateVm::Listening {
                    heard: heard.clone(),
                    level: self.level,
                }
            }
            TurnState::Heard { text } => VoiceStateVm::Heard {
                text: text.clone(),
                level: self.level,
            },
            TurnState::Sending { answering } => VoiceStateVm::Sending {
                answering: *answering,
                agent: self.sent.as_ref().map(|sent| sent.agent.clone()),
                sent_at_ms: self.sent.as_ref().map(|sent| sent.at_ms),
                first_token_ms: self.sent.as_ref().and_then(|sent| sent.first_token_ms),
            },
            // A paused answer is drawn as speaking (Q11): it resumes or
            // stops within a second, and no surface has a word for between.
            TurnState::Speaking | TurnState::Paused { .. } => VoiceStateVm::Speaking,
            TurnState::Failed { reason } => VoiceStateVm::Failed {
                reason: reason.clone(),
            },
        }
    }

    /// Whether the state is one whose snapshot carries a level: the device
    /// is open for a turn, not merely for the phrase.
    fn meters(&self) -> bool {
        matches!(
            self.state,
            TurnState::Listening { .. } | TurnState::Finishing { .. } | TurnState::Heard { .. }
        )
    }

    fn note_device(&mut self, effects: &[Effect]) {
        self.microphone_open = device_after(self.microphone_open, effects);
    }
}

/// Whether the device is open once `effects` have been carried out, given
/// that it is `open` now.
fn device_after(open: bool, effects: &[Effect]) -> bool {
    effects.iter().fold(open, |open, effect| match effect {
        Effect::OpenMicrophone => true,
        Effect::ReleaseMicrophone => false,
        _ => open,
    })
}

/// Carry out `effects` on `port`, in order, stopping at the first refusal.
///
/// [`Effect::SendText`] is not a port call: the text reaches the conversation
/// through the state the shell streams (`VoiceStateVm::Heard`), so here it is
/// nothing to do. [`Effect::Speak`] is where the voice is chosen (AD-182,
/// AD-183): the port supplies its inventory, the listening locale and the
/// text's detected language, [`speech::choose_voice`] decides, and the port
/// is told which language to speak in; the choice is kept in `language` as
/// the answer's. [`Effect::Enqueue`] speaks in that language unless the
/// sentence's own detection is confident ([`speech::confident`]) — a
/// sentence long enough for the detector to be sure of, in which case the
/// voice follows it (AD-214). Releases and stops are infallible by the
/// port's contract, so the only errors are an `OpenMicrophone`, a `Speak` or
/// an `Enqueue` the device refused — including a language it has no voice
/// for.
pub fn perform(
    effects: &[Effect],
    port: &dyn VoicePort,
    wake: Option<&WakePhrase>,
    language: &mut Option<String>,
) -> Result<(), VoiceUnavailable> {
    for effect in effects {
        match effect {
            Effect::OpenMicrophone => port.start_listening(wake)?,
            Effect::ReleaseMicrophone => port.stop_listening(),
            Effect::SendText(_) => {}
            Effect::Speak(text) => {
                let chosen = voice_for(port, text, None)?;
                port.speak(text, &chosen)?;
                *language = Some(chosen);
            }
            Effect::Enqueue(text) => {
                let chosen = voice_for(port, text, language.as_deref())?;
                port.enqueue(text, &chosen)?;
                // A confident switch is the answer's choice from here on:
                // the short sentences after it follow it, not the first.
                *language = Some(chosen);
            }
            Effect::StopSpeaking => port.stop_speaking(),
            Effect::PauseSpeaking => port.pause_speaking(),
            Effect::ContinueSpeaking => port.continue_speaking(),
            Effect::FinishRecognition(finish) => port.finish_recognition(*finish),
        }
    }
    Ok(())
}

/// The language to read `text` in on `port`: the answer's `first` choice,
/// kept unless the detector is confident the sentence is another language;
/// with no first choice yet, [`speech::choose_voice`] over the detection.
fn voice_for(
    port: &dyn VoicePort,
    text: &str,
    first: Option<&str>,
) -> Result<String, VoiceUnavailable> {
    let voices = port.voices();
    let listening = port.listening();
    let detected = port.detect_language(text, &speech::constraints(&listening, &voices));
    match first {
        Some(first) => match speech::confident(detected.as_deref(), text) {
            Some(sure) => speech::choose_voice(Some(sure), &listening, &voices),
            None => Ok(first.to_owned()),
        },
        None => speech::choose_voice(detected.as_deref(), &listening, &voices),
    }
}

/// Whether keeper arms the phrase again without being asked (Epic 65,
/// Story 65.2, AD-190).
///
/// `voice.wake_enabled` is the person's `intent`, persisted as chosen even
/// when the port refused at arming time. A refusal is shown, not saved as
/// "no" — so when it clears (a grant, a language change, keeper back in
/// front, the port's own resume) the shell asks this and re-runs the arm.
/// Three facts, one answer: never with the intent off — that is the one
/// "no" the person did say — never while [`Turn::armed`] already holds, and
/// never while the port still refuses, because a refusal re-tried on every
/// foreground would be the loop the turn's own re-arm rule avoids.
pub fn should_rearm(intent: bool, armed: bool, refusal_cleared: bool) -> bool {
    intent && !armed && refusal_cleared
}
