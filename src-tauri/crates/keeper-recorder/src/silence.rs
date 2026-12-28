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
pub const LONGEST: Duration = Duration::from_secs(300);
/// How often it is said again while it lasts and nobody says that they know.
pub const AGAIN: Duration = Duration::from_secs(120);
/// How long sound has to go on before the microphone counts as heard. A click is no voice:
/// it ends no alarm, and takes back no word of the person's.
pub const HEARD: Duration = Duration::from_millis(500);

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
    /// The last run of sound: when it began, and when it was last heard.
    run: Option<(Duration, Duration)>,
    /// The last of those that went on for [`HEARD`].
    heard: Option<(Duration, Duration)>,
}

impl Hearing {
    pub fn hear(&mut self, is_sound: bool, at: Duration) {
        if !is_sound {
            self.zeros_since.get_or_insert(at);
            return;
        }
        self.zeros_since = None;
        let from = match self.run {
            Some((from, last)) if at.saturating_sub(last) <= HEARD => from,
            _ => at,
        };
        self.run = Some((from, at));
        if at.saturating_sub(from) >= HEARD {
            self.heard = self.run;
        }
    }

    /// The same on the clock of whoever began `by` before this one.
    pub fn after(self, by: Duration) -> Self {
        let later = |run: Option<(Duration, Duration)>| run.map(|(from, to)| (by + from, by + to));
        Self {
            zeros_since: self.zeros_since.map(|at| by + at),
            run: later(self.run),
            heard: later(self.heard),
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
    /// Whether its end shows what the microphone is like. Not where another one took over.
    teaches: bool,
}

/// The alarm of one session, over every microphone it records from.
#[derive(Debug, Default)]
pub struct SilenceAlarm {
    standing: Option<Standing>,
    /// The person knows, and goes on without the microphone. Until it is heard again, and
    /// over a pause too: nothing was heard in one.
    is_known: bool,
    /// The microphone in use, and twice the longest silence of it that ended by itself: a
    /// noise gate, or a person who mutes themselves while others speak. It is waited for
    /// that long, so that nobody is called at every pause of theirs.
    microphone: String,
    learned: Duration,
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
            if let Some(standing) = &mut self.standing {
                standing.teaches = false;
            }
        }
        if let Some((from, last)) = voice.heard {
            if self.standing.is_none_or(|standing| last > standing.began) {
                self.is_known = false;
                if let Some(standing) = self.standing.take() {
                    let lasted = from.saturating_sub(standing.began);
                    if standing.teaches {
                        self.learned = self.learned.max(2 * lasted).min(LONGEST);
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
        let began = voice.zeros_since?;
        let patience = patience(id, voice.was_heard()).max(self.learned);
        if now.saturating_sub(began) < patience {
            return None;
        }
        let loss = Loss::since(began, computer);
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

    /// Nothing is recorded now, so nothing is lost, and whoever shows the alarm drops it.
    pub fn pause(&mut self) {
        self.standing = None;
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
    /// When the silence that goes on was said, in epoch milliseconds.
    since_ms: Option<u64>,
    lost_ms: u64,
}

impl SilentTime {
    /// Fold one accepted event in.
    pub fn hear(&mut self, event: &RecordingEvent, now_ms: u64) {
        match event {
            RecordingEvent::Warning { code, .. } | RecordingEvent::WarningChanged { code, .. }
                if alarm_of(code).is_some() =>
            {
                self.since_ms.get_or_insert(now_ms);
            }
            RecordingEvent::WarningEnded { seconds, .. } => {
                let Some(since) = self.since_ms.take() else {
                    return;
                };
                // The recorder counts from the first zero, not from when it was said.
                let lost = seconds.map_or_else(
                    || now_ms.saturating_sub(since),
                    |seconds| Duration::from_secs_f64(seconds.min(1e9)).as_millis() as u64,
                );
                self.lost_ms = self.lost_ms.saturating_add(lost);
            }
            // Whoever stops or pauses it ends the silence with it.
            RecordingEvent::Paused | RecordingEvent::Stopping | RecordingEvent::Failed { .. } => {
                if let Some(since) = self.since_ms.take() {
                    self.lost_ms = self.lost_ms.saturating_add(now_ms.saturating_sub(since));
                }
            }
            _ => {}
        }
    }

    /// In whole seconds at the session's end; `None` where it was heard all along. A silence
    /// that goes on is counted up to `now_ms`: a recorder that died said no end of it.
    pub fn seconds(&self, now_ms: u64) -> Option<u64> {
        let still = self
            .since_ms
            .map_or(0, |since| now_ms.saturating_sub(since));
        let lost = self.lost_ms.saturating_add(still);
        Some(lost.div_ceil(1_000)).filter(|seconds| *seconds > 0)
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
                    self.voice.hear(is_sound, at);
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
        bench.voice.hear(true, at(0));
        assert_eq!(bench.silent(1..10), [4]);
        assert!(bench.alarm.quiet().is_some());
        bench.voice.hear(true, at(10));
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
        bench.alarm.pause();
        bench.voice = Hearing::default();
        assert_eq!(bench.send(false, 1_000..1_900), [(1_003, known)]);

        // It was heard again, and is lost again: that is news.
        assert_eq!(bench.send(true, 1_900..1_901).len(), 1);
        assert_eq!(bench.alarm.quiet(), None);
        assert_eq!(bench.silent(1_901..2_300).len(), 1);
    }

    #[test]
    fn a_pause_in_which_the_person_speaks_first_takes_their_word_back() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(bench.silent(0..10), [3]);
        assert!(bench.alarm.quiet().is_some());
        bench.alarm.pause();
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
        assert_eq!(called, [21], "once, and no more");
        // Longer than any before it is news, and nobody waits for more than five minutes.
        assert_eq!(bench.silent(601..1_200)[0], 601 + 118);
        bench.send(true, 1_200..1_201);
        assert_eq!(bench.silent(1_201..1_600), [1_501]);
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
    fn what_is_lost_is_said_as_it_is_now() {
        let mut bench = Bench::new(DEVICE);
        assert_eq!(
            bench.send(false, 0..8),
            [(3, Said::Raised(Loss::Everything))]
        );
        // The meeting begins: only the voice is missing. Nobody is called for that.
        bench.computer.hear(true, at(8));
        let voice = |is_known| Said::Changed {
            loss: Loss::Voice,
            is_known,
        };
        assert_eq!(bench.send(false, 8..100), [(9, voice(false))]);
        assert_eq!(bench.alarm.quiet(), Some(voice(true)));

        let mut bench = Bench::new(DEVICE);
        bench.computer.hear(true, at(2));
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
        let ended = |seconds| RecordingEvent::WarningEnded {
            code: MIC_SILENT_CODE.to_owned(),
            message: String::new(),
            seconds,
        };
        let known = || RecordingEvent::WarningChanged {
            code: MIC_SILENT_CODE.to_owned(),
            message: String::new(),
            quiet: true,
        };
        let lost = |events: &[(u64, RecordingEvent)]| {
            let mut time = SilentTime::default();
            for (at, event) in events {
                time.hear(event, at * 1_000);
            }
            time.seconds(300_000)
        };
        assert_eq!(lost(&[(5, warning("micStalled")), (9, ended(None))]), None);
        // Said again and again, it is one silence, and its recorder knows when it began.
        let said = || (3, warning(MIC_SILENT_CODE));
        assert_eq!(
            lost(&[
                said(),
                (9, known()),
                (123, warning(NOTHING_HEARD_CODE)),
                (200, ended(Some(200.4)))
            ]),
            Some(201)
        );
        assert_eq!(lost(&[said(), (10, ended(None))]), Some(7));
        assert_eq!(lost(&[said(), (63, RecordingEvent::Stopping)]), Some(60));
        // A recorder that died said no end of it.
        assert_eq!(lost(&[said()]), Some(297));
        // What a person knows of is lost all the same.
        assert_eq!(
            lost(&[
                said(),
                (13, RecordingEvent::Paused),
                (50, known()),
                (55, RecordingEvent::Stopping)
            ]),
            Some(15)
        );
    }
}
