//! A microphone that sends nothing but digital zeros: when a person is told, how often,
//! and how they say that they know.
//!
//! A real microphone in a quiet room still hisses, so exact zeros mean a muted input, a
//! device that is no microphone, or a laptop whose lid is closed. Two talks were lost that
//! way in December 2026, after one notification and an amber line nobody saw.
//!
//! `tools/keeper-rec/Sources/keeper-rec/MicSilence.swift` is the same rule on a Mac, where
//! the recorder is a process of its own. A change here is a change there.

use std::sync::Arc;
use std::time::Duration;

use keeper_recordings::recording::{alarm_of, RecordingEvent, MIC_SILENT_CODE, NOTHING_HEARD_CODE};

/// A microphone that has given no sound at all since it was opened.
pub const FROM_THE_START: Duration = Duration::from_secs(3);
/// The same of one on Bluetooth, which sends zeros while it connects.
pub const FROM_THE_START_BLUETOOTH: Duration = Duration::from_secs(6);
/// One that was heard before, and one that is no device but a program between it and keeper.
/// What takes the noise out of a voice sends exact zeros until somebody speaks and between
/// two sentences, and a person listens for longer than that.
pub const FILTERED: Duration = Duration::from_secs(20);
/// The longest that is ever waited, whatever a microphone has shown of itself.
pub const LONGEST: Duration = Duration::from_secs(120);
/// How often it is said again while it lasts and nobody says that they know.
pub const AGAIN: Duration = Duration::from_secs(120);
/// How much sound makes the microphone count as heard. A click is no voice: it ends no
/// alarm, and takes back no word of the person's. Single words add up, and zeros take away a
/// tenth of the time they last.
pub const HEARD: Duration = Duration::from_millis(500);
/// Zeros that nobody was told of count as lost from this length on. Shorter ones are a pause
/// in somebody's speech.
pub const COUNTS: Duration = Duration::from_secs(20);

/// How long zeros may go on before they are said, for a microphone by its name on the sound
/// server.
pub fn patience(id: &str, was_heard: bool) -> Duration {
    if was_heard {
        FILTERED
    } else if id.starts_with("bluez") {
        FROM_THE_START_BLUETOOTH
    } else if id.starts_with("alsa") {
        FROM_THE_START
    } else {
        FILTERED
    }
}

/// What an input sends, told of each of its buffers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Hearing {
    /// When the zeros that still come began.
    zeros_since: Option<Duration>,
    /// The last sound: when it began, when it was last heard, and how much there was of it.
    run: Option<(Duration, Duration)>,
    amount: Duration,
    /// The last of those that were enough ([`HEARD`]).
    heard: Option<(Duration, Duration)>,
    /// The last zeros that are over and count as lost ([`COUNTS`]): from when to when.
    silence: Option<(Duration, Duration)>,
}

impl Hearing {
    /// One buffer that came at `at` and is so long.
    pub fn hear(&mut self, is_sound: bool, at: Duration, length: Duration) {
        if !is_sound {
            self.zeros_since.get_or_insert(at);
            return;
        }
        if let Some(since) = self.zeros_since.take() {
            if at.saturating_sub(since) >= COUNTS {
                self.silence = Some((since, at));
            }
        }
        let (from, last) = self.run.unwrap_or((at, at));
        let gap = at.saturating_sub(last);
        self.amount = self.amount.saturating_sub(gap.saturating_sub(length) / 10);
        let is_new = gap > HEARD || self.amount.is_zero();
        self.amount = HEARD.min(self.amount + length);
        self.run = Some((if is_new { at } else { from }, at));
        if self.amount >= HEARD {
            self.heard = self.run;
        }
    }

    /// The same on the clock of whoever began `by` before this one.
    pub fn after(self, by: Duration) -> Self {
        let later =
            |span: Option<(Duration, Duration)>| span.map(|(from, to)| (by + from, by + to));
        Self {
            zeros_since: self.zeros_since.map(|at| by + at),
            run: later(self.run),
            amount: self.amount,
            heard: later(self.heard),
            silence: later(self.silence),
        }
    }

    pub fn was_heard(&self) -> bool {
        self.heard.is_some()
    }

    fn last_sound(&self) -> Option<Duration> {
        self.run.map(|(_, last)| last)
    }
}

/// What the recording loses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// The person's voice; the computer is heard.
    Voice,
    /// Any sound at all.
    Everything,
}

impl Loss {
    /// What is lost from `since` on. A computer that nobody listens to is not in the
    /// recording either.
    fn since(since: Duration, computer: Option<&Hearing>) -> Self {
        let last = computer.and_then(Hearing::last_sound);
        if last.is_some_and(|at| at >= since) {
            Self::Voice
        } else {
            Self::Everything
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Voice => MIC_SILENT_CODE,
            Self::Everything => NOTHING_HEARD_CODE,
        }
    }
}

/// What a look at the microphone has to say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Said {
    /// It is silent, and the person has to hear of it: for the first time, or again.
    Raised(Loss),
    /// It is, and what is shown of that changes. Nobody is called for it.
    Changed { loss: Loss, is_known: bool },
    /// It sends sound again, after so many seconds.
    Ended { seconds: f64 },
}

/// A silence the person was told of.
#[derive(Debug, Clone, Copy)]
struct Standing {
    began: Duration,
    last_said: Duration,
    loss: Loss,
    /// Whether its end may show what the microphone is like. Not where another one took over.
    teaches: bool,
}

/// The alarm of one session, over every microphone it records from.
#[derive(Debug, Default)]
pub struct SilenceAlarm {
    standing: Option<Standing>,
    /// The person knows, and goes on without the microphone. Until it is heard again, and
    /// over a pause too: nothing was heard in one.
    is_known: bool,
    /// The microphone in use, and twice the longest silence of it that says what it is like:
    /// a noise gate, or a person who mutes themselves while others speak. It is waited for
    /// that long, so that nobody is called at every pause of theirs. One the person knew of
    /// says that, or the second that ended. The first may as well be a loss that they heard
    /// of here and mended, and the next one like it.
    microphone: String,
    learned: Duration,
    has_ended: bool,
    /// When the present run was looked at first.
    run_from: Option<Duration>,
    /// The zeros that are over and counted, and until when they were.
    lost: Duration,
    counted: Duration,
    /// When the zeros began that go on and that nobody was told of.
    unsaid: Option<Duration>,
}

impl SilenceAlarm {
    /// A look at `now` at what the microphone called `id` has sent since it was opened, and
    /// the computer, where it is recorded.
    pub fn look(
        &mut self,
        now: Duration,
        id: &str,
        voice: &Hearing,
        computer: Option<&Hearing>,
    ) -> Option<Said> {
        if self.microphone != id {
            id.clone_into(&mut self.microphone);
            self.learned = Duration::ZERO;
            self.has_ended = false;
            if let Some(standing) = &mut self.standing {
                standing.teaches = false;
            }
        }
        if let Some((from, last)) = voice.heard {
            if self.standing.is_none_or(|standing| last > standing.began) {
                let was_known = std::mem::take(&mut self.is_known);
                if let Some(standing) = self.standing.take() {
                    let lasted = from.saturating_sub(standing.began);
                    self.count(standing.began, from);
                    if standing.teaches {
                        if was_known || self.has_ended {
                            self.learned = self.learned.max(2 * lasted).min(LONGEST);
                        }
                        self.has_ended = true;
                    }
                    let seconds = lasted.as_secs_f64();
                    return Some(Said::Ended { seconds });
                }
            }
        }
        if let Some(standing) = &mut self.standing {
            if !self.is_known && now.saturating_sub(standing.last_said) >= AGAIN {
                standing.loss = Loss::since(standing.last_said, computer);
                standing.last_said = now;
                return Some(Said::Raised(standing.loss));
            }
            // The computer plays after all: only the voice is missing.
            if standing.loss == Loss::Everything
                && Loss::since(standing.last_said, computer) == Loss::Voice
            {
                standing.loss = Loss::Voice;
                return Some(self.shown(Loss::Voice));
            }
            return None;
        }
        if let Some((from, to)) = voice.silence {
            self.count(from, to);
        }
        self.unsaid = voice.zeros_since;
        let began = voice.zeros_since?;
        // A click begins the wait anew, because a quiet room through a poor microphone looks
        // the same. But not for ever: what was learned is for one that is heard.
        let run_from = *self.run_from.get_or_insert(now);
        let last_heard = voice.heard.map_or(run_from, |(_, last)| last);
        let is_unheard = now.saturating_sub(last_heard) >= LONGEST;
        let learned = if is_unheard {
            Duration::ZERO
        } else {
            self.learned
        };
        let patience = patience(id, voice.was_heard()).max(learned);
        if now.saturating_sub(began) < patience {
            return None;
        }
        let loss = Loss::since(began, computer);
        self.unsaid = None;
        self.standing = Some(Standing {
            began,
            last_said: now,
            loss,
            teaches: true,
        });
        Some(if self.is_known {
            self.shown(loss)
        } else {
            Said::Raised(loss)
        })
    }

    /// The person knows, and goes on without the microphone. What is shown of it is said
    /// back: it may have been said once more while they pressed.
    pub fn quiet(&mut self) -> Option<Said> {
        let loss = self.standing?.loss;
        self.is_known = true;
        Some(self.shown(loss))
    }

    /// Nothing is recorded from `now` on, so nothing is lost, and whoever shows the alarm
    /// drops it.
    pub fn pause(&mut self, now: Duration) {
        self.lost = self.silent_so_far(now);
        self.counted = now;
        self.standing = None;
        self.unsaid = None;
        self.run_from = None;
    }

    /// For how long of the session so far the microphone sent nothing.
    pub fn silent_so_far(&self, now: Duration) -> Duration {
        let goes_on = match (&self.standing, self.unsaid) {
            (Some(standing), _) => now.saturating_sub(standing.began),
            (None, Some(since)) if now.saturating_sub(since) >= COUNTS => now.saturating_sub(since),
            _ => Duration::ZERO,
        };
        self.lost + goes_on
    }

    /// Zeros that are over, once.
    fn count(&mut self, from: Duration, to: Duration) {
        if from >= self.counted {
            self.lost += to.saturating_sub(from);
            self.counted = to;
        }
    }

    fn shown(&self, loss: Loss) -> Said {
        Said::Changed {
            loss,
            is_known: self.is_known,
        }
    }
}

/// "12 seconds", "1 minute", "115 minutes".
pub fn how_long(seconds: f64) -> String {
    let some = |count: f64, one: &str| match count {
        1.0 => format!("1 {one}"),
        _ => format!("{count:.0} {one}s"),
    };
    match seconds.round().max(1.0) {
        whole if whole < 60.0 => some(whole, "second"),
        _ => some((seconds / 60.0).round(), "minute"),
    }
}

/// How long the microphone of a session was silent, by what its recorder said: what the
/// finished recording says of itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct SilentTime {
    /// What the recorder counted, and when it said so, in epoch milliseconds.
    seconds: f64,
    said_ms: u64,
    /// The silence goes on: until the recorder says more, it is as long as that ago.
    goes_on: bool,
}

impl SilentTime {
    /// Fold one accepted event in.
    pub fn hear(&mut self, event: &RecordingEvent, now_ms: u64) {
        match event {
            RecordingEvent::SilentSoFar { seconds } => {
                self.seconds = *seconds;
                self.said_ms = now_ms;
            }
            RecordingEvent::Warning { code, .. } | RecordingEvent::WarningChanged { code, .. }
                if alarm_of(code).is_some() && !self.goes_on =>
            {
                self.goes_on = true;
                self.said_ms = now_ms;
            }
            RecordingEvent::WarningEnded { .. } => self.goes_on = false,
            // Whoever stops or pauses it ends the silence with it, and so does a recorder
            // that dies and says no end of it.
            RecordingEvent::Paused | RecordingEvent::Stopping | RecordingEvent::Failed { .. } => {
                self.seconds = self.until(now_ms);
                self.goes_on = false;
            }
            _ => {}
        }
    }

    fn until(&self, now_ms: u64) -> f64 {
        let more = if self.goes_on {
            Duration::from_millis(now_ms.saturating_sub(self.said_ms)).as_secs_f64()
        } else {
            0.0
        };
        self.seconds + more
    }

    /// In whole seconds at the session's end; `None` where it was heard all along.
    pub fn seconds(&self, now_ms: u64) -> Option<u64> {
        let whole = Duration::try_from_secs_f64(self.until(now_ms)).ok()?;
        Some(whole.as_millis().div_ceil(1_000) as u64).filter(|seconds| *seconds > 0)
    }
}

/// How a person says to a running recorder that they know ([`SilenceAlarm::quiet`]).
#[derive(Debug, Clone, Default)]
pub struct QuietAlarm(Arc<tokio::sync::Notify>);

impl QuietAlarm {
    pub fn ask(&self) {
        self.0.notify_one();
    }

    /// Resolves once for each time it was asked.
    pub async fn asked(&self) {
        self.0.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "alsa_input.usb-Mic";
    const CLICK: Duration = Duration::from_millis(10);

    const fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// A microphone and the alarm over it, with a buffer each tenth of a second and a look
    /// each second, as the recorder has them.
    struct Bench {
        id: &'static str,
        alarm: SilenceAlarm,
        voice: Hearing,
        computer: Hearing,
    }

    impl Bench {
        fn new(id: &'static str) -> Self {
            Self {
                id,
                alarm: SilenceAlarm::default(),
                voice: Hearing::default(),
                computer: Hearing::default(),
            }
        }

        fn send(&mut self, is_sound: bool, seconds: std::ops::Range<u64>) -> Vec<(u64, Said)> {
            let mut said = Vec::new();
            for second in seconds {
                for tenth in 0..10 {
                    let at = at(second) + Duration::from_millis(100 * tenth);
                    self.voice.hear(is_sound, at, Duration::from_millis(100));
                }
                let now = second + 1;
                let one = self
                    .alarm
                    .look(at(now), self.id, &self.voice, Some(&self.computer));
                said.extend(one.map(|one| (now, one)));
            }
            said
        }

        /// The seconds of a silence in which the person is called.
        fn silent(&mut self, seconds: std::ops::Range<u64>) -> Vec<u64> {
            let said = self.send(false, seconds).into_iter();
            said.filter_map(|(now, one)| matches!(one, Said::Raised(_)).then_some(now))
                .collect()
        }
    }

    #[test]
    fn zeros_are_said_after_three_seconds_and_every_two_minutes() {
        assert_eq!(Bench::new(DEVICE).silent(0..300), [3, 123, 243]);
        assert_eq!(Bench::new("bluez_input.Buds").silent(0..100), [6]);
        // A program between the microphone and keeper: nobody has spoken yet.
        assert_eq!(Bench::new("rnnoise_source").silent(0..100), [20]);
    }

    #[test]
    fn it_ends_with_the_sound_and_begins_anew() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.silent(0..10), [3]);
        assert_eq!(
            bench.send(true, 10..20),
            [(11, Said::Ended { seconds: 10.0 })]
        );
        assert_eq!(bench.silent(20..60), [40]);
    }

    #[test]
    fn a_click_is_no_voice() {
        // As it opens it is not having been heard, and later it ends nothing.
        let mut bench = Bench::new(DEVICE);
        bench.voice.hear(true, at(0), CLICK);
        assert_eq!(bench.silent(1..10), [4]);
        assert!(bench.alarm.quiet().is_some());
        bench.voice.hear(true, at(10), CLICK);
        assert_eq!(bench.send(false, 11..900), []);
    }

    #[test]
    fn a_person_who_knows_hears_no_more_of_that_silence() {
        let mut bench = Bench::new(DEVICE);
        let known = Said::Changed {
            loss: Loss::Everything,
            is_known: true,
        };
        assert_eq!(bench.silent(0..10), [3]);
        assert_eq!(bench.alarm.quiet(), Some(known));
        assert_eq!(bench.silent(10..900), [] as [u64; 0]);

        // Nothing is heard in a pause: they know still, and it is shown and not called out.
        bench.alarm.pause(at(900));
        bench.voice = Hearing::default();
        assert_eq!(bench.send(false, 1_000..1_900), [(1_003, known)]);

        // It was heard again, and is lost again: that is news.
        assert_eq!(bench.send(true, 1_900..1_901).len(), 1);
        assert_eq!(bench.alarm.quiet(), None);
        assert_eq!(bench.silent(1_901..2_100), [2_021]);
    }

    #[test]
    fn a_pause_in_which_the_person_speaks_first_takes_their_word_back() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.silent(0..10), [3]);
        assert!(bench.alarm.quiet().is_some());
        bench.alarm.pause(at(10));
        bench.voice = Hearing::default();
        assert_eq!(bench.send(true, 20..30), []);
        assert_eq!(bench.silent(30..60), [50]);
    }

    #[test]
    fn a_microphone_that_falls_silent_between_words_is_learned() {
        // Somebody listens, and says a word each minute into a microphone with a noise gate.
        let mut bench = Bench::new(DEVICE);
        bench.send(true, 0..1);
        let mut called = Vec::new();
        for minute in 0..10 {
            let from = minute * 60 + 1;
            called.extend(bench.silent(from..from + 59));
            bench.send(true, from + 59..from + 60);
        }
        assert_eq!(called, [21, 81], "and no more: the first may be a loss");
        // Longer than any before it is news, and nobody waits for more than two minutes.
        assert_eq!(bench.silent(601..1_200)[0], 601 + 118);
        bench.send(true, 1_200..1_201);
        assert_eq!(bench.silent(1_201..1_600)[0], 1_321);
        // Another microphone has shown nothing of itself, and the loss is the same.
        bench.id = "alsa_input.pci-Mic";
        bench.voice = Hearing::default();
        assert_eq!(
            bench.send(true, 1_600..1_601),
            [(1_601, Said::Ended { seconds: 399.0 })]
        );
        assert_eq!(bench.silent(1_601..1_700), [1_621]);
    }

    #[test]
    fn one_word_of_the_person_is_enough_to_learn_from() {
        let mut bench = Bench::new(DEVICE);
        bench.send(true, 0..1);
        assert_eq!(bench.silent(1..60), [21]);
        assert!(bench.alarm.quiet().is_some());
        bench.send(true, 60..61);
        assert_eq!(bench.silent(61..120), [] as [u64; 0]);
    }

    #[test]
    fn a_loss_that_the_person_mended_teaches_nothing() {
        // Muted from the start, they hear of it, unmute, and lose it again much later.
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.silent(0..150), [3, 123]);
        bench.send(true, 150..2_400);
        assert_eq!(bench.silent(2_400..2_430), [2_420]);
    }

    #[test]
    fn single_words_add_up_and_clicks_do_not() {
        // When sound of `word` hundredths of a second, each `every` of them, ends an alarm.
        let ends = |word: u64, every: u64| {
            let mut bench = Bench::new(DEVICE);
            assert_eq!(bench.silent(0..10), [3]);
            (10..130).find(|second| {
                for tick in 0..100 {
                    let now = at(*second) + Duration::from_millis(10 * tick);
                    let is_sound = ((second - 10) * 100 + tick) % every < word;
                    bench.voice.hear(is_sound, now, CLICK);
                }
                let said = bench.alarm.look(at(second + 1), DEVICE, &bench.voice, None);
                matches!(said, Some(Said::Ended { .. }))
            })
        };
        assert!(ends(40, 100).is_some_and(|second| second < 13));
        assert!(ends(40, 200).is_some_and(|second| second < 15));
        assert!(ends(50, 300).is_some_and(|second| second < 15));
        assert_eq!(ends(1, 25), None);
    }

    #[test]
    fn a_click_does_not_hold_up_an_alarm_for_ever() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.silent(0..100), [3]);
        assert!(bench.alarm.quiet().is_some());
        bench.send(true, 100..101);
        // Two minutes were learned. It is dead now, and clicks each hundred seconds.
        assert_eq!(bench.silent(101..200), [] as [u64; 0]);
        bench.voice.hear(true, at(200), CLICK);
        assert_eq!(bench.silent(201..300)[0], 221);

        // Nor after a pause, in which a new run begins that has not heard anything.
        bench.alarm.quiet();
        bench.alarm.pause(at(300));
        bench.voice = Hearing::default();
        bench.send(true, 300..301);
        bench.alarm.pause(at(301));
        bench.voice = Hearing::default();
        let mut called = Vec::new();
        for minute in 0..5 {
            let from = 400 + 60 * minute;
            called.extend(bench.silent(from..from + 60));
            bench.voice.hear(true, at(from + 60), CLICK);
        }
        assert_eq!(called.first(), Some(&523));
    }

    #[test]
    fn half_a_second_of_sound_is_enough() {
        let mut hearing = Hearing::default();
        for tenth in 0..5 {
            assert!(!hearing.was_heard());
            let length = Duration::from_millis(100);
            hearing.hear(true, tenth * length, length);
        }
        assert!(hearing.was_heard());
    }

    #[test]
    fn the_silent_time_counts_from_its_first_zero_and_what_nobody_was_told_of() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.silent(0..150), [3, 123]);
        assert_eq!(bench.alarm.silent_so_far(at(150)), at(150));
        assert!(bench.alarm.quiet().is_some());
        bench.send(true, 150..1_000);
        assert_eq!(bench.alarm.silent_so_far(at(1_000)), at(150));
        // It is waited for now, and stops before anybody is told.
        assert_eq!(bench.silent(1_000..1_090), [] as [u64; 0]);
        assert_eq!(bench.alarm.silent_so_far(at(1_090)), at(240));
        bench.send(true, 1_090..2_000);
        assert_eq!(bench.alarm.silent_so_far(at(2_000)), at(240));
        // A pause in somebody's speech is no loss, and one of the recording neither.
        assert_eq!(bench.silent(2_000..2_019), [] as [u64; 0]);
        assert_eq!(bench.alarm.silent_so_far(at(2_019)), at(240));
        bench.silent(2_019..2_050);
        bench.alarm.pause(at(2_050));
        assert_eq!(bench.alarm.silent_so_far(at(3_000)), at(290));
    }

    #[test]
    fn what_is_lost_is_said_as_it_is_now() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(
            bench.send(false, 0..8),
            [(3, Said::Raised(Loss::Everything))]
        );
        // The meeting begins: only the voice is missing. Nobody is called for that.
        bench.computer.hear(true, at(8), CLICK);
        let voice = |is_known| Said::Changed {
            loss: Loss::Voice,
            is_known,
        };
        assert_eq!(bench.send(false, 8..100), [(9, voice(false))]);
        assert_eq!(bench.alarm.quiet(), Some(voice(true)));

        let mut bench = Bench::new(DEVICE);
        bench.computer.hear(true, at(2), CLICK);
        assert_eq!(
            bench.send(false, 0..300),
            [
                (3, Said::Raised(Loss::Voice)),
                (123, Said::Raised(Loss::Everything)),
                (243, Said::Raised(Loss::Everything)),
            ]
        );
    }

    #[test]
    fn nobody_can_know_of_a_silence_that_was_not_said() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.alarm.quiet(), None);
        assert_eq!(bench.silent(0..10), [3]);
    }

    #[test]
    fn how_long_is_said_as_a_person_would() {
        assert_eq!(how_long(0.4), "1 second");
        assert_eq!(how_long(12.2), "12 seconds");
        assert_eq!(how_long(61.0), "1 minute");
        assert_eq!(how_long(6_893.0), "115 minutes");
    }

    #[test]
    fn a_recording_knows_how_long_nobody_was_heard() {
        let warning = |code: &str| RecordingEvent::Warning {
            code: code.to_owned(),
            message: String::new(),
        };
        let ended = || RecordingEvent::WarningEnded {
            code: MIC_SILENT_CODE.to_owned(),
            message: String::new(),
        };
        let known = || RecordingEvent::WarningChanged {
            code: MIC_SILENT_CODE.to_owned(),
            message: String::new(),
            quiet: true,
        };
        let counted = |seconds| RecordingEvent::SilentSoFar { seconds };
        let lost = |events: &[(u64, RecordingEvent)]| {
            let mut time = SilentTime::default();
            for (at, event) in events {
                time.hear(event, at * 1_000);
            }
            time.seconds(300_000)
        };
        assert_eq!(lost(&[(5, warning("micStalled")), (9, ended())]), None);
        // Its recorder counts, from the first zero on.
        let silent = || [(3, counted(3.0)), (3, warning(MIC_SILENT_CODE))];
        let then = |more: &[(u64, RecordingEvent)]| lost(&[&silent(), more].concat());
        assert_eq!(then(&[(200, counted(200.4)), (200, ended())]), Some(201));
        assert_eq!(then(&[(200, known()), (210, ended())]), Some(3));
        // One that is stopped says the count after it, one that dies says none.
        assert_eq!(then(&[(63, RecordingEvent::Stopping)]), Some(63));
        assert_eq!(
            then(&[(63, RecordingEvent::Stopping), (63, counted(62.5))]),
            Some(63)
        );
        assert_eq!(then(&[]), Some(300));
        // Nobody was told of these.
        assert_eq!(
            lost(&[(200, RecordingEvent::Stopping), (200, counted(90.0))]),
            Some(90)
        );
    }
}
