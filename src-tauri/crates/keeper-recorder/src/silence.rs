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

use keeper_recordings::recording::{alarm_of, RecordingEvent};

/// A microphone that has given no sound at all since it was opened.
pub const FROM_THE_START: Duration = Duration::from_secs(3);
/// The same of one on Bluetooth, which sends zeros while it connects.
pub const FROM_THE_START_BLUETOOTH: Duration = Duration::from_secs(6);
/// One that was heard before. What takes the noise out of a voice sends exact zeros
/// between two sentences, and a person listens for longer than that.
pub const AFTER_SOUND: Duration = Duration::from_secs(20);
/// How often it is said again while it lasts and nobody says that they know.
pub const AGAIN: Duration = Duration::from_secs(120);

/// How long zeros may go on before they are said.
pub fn patience(was_heard: bool, is_bluetooth: bool) -> Duration {
    match (was_heard, is_bluetooth) {
        (true, _) => AFTER_SOUND,
        (false, true) => FROM_THE_START_BLUETOOTH,
        (false, false) => FROM_THE_START,
    }
}

/// What a look at the microphone has to say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Said {
    /// It is silent, and the person has to hear of it: for the first time, or again.
    Raised,
    /// It sends sound again, after so many seconds.
    Ended { seconds: f64 },
}

/// The alarm of one session, over every microphone it records from.
#[derive(Debug, Default)]
pub struct SilenceAlarm {
    /// When the silence began, and when it was said last. `None` while nothing is said.
    raised: Option<(Duration, Duration)>,
    /// The person knows of this one.
    is_quiet: bool,
}

impl SilenceAlarm {
    /// A look at `now`: `zeros_since` is when the zeros that still come began, `None` when
    /// what came last was sound.
    pub fn look(
        &mut self,
        now: Duration,
        zeros_since: Option<Duration>,
        patience: Duration,
    ) -> Option<Said> {
        let Some(since) = zeros_since else {
            self.is_quiet = false;
            let (began, _) = self.raised.take()?;
            return Some(Said::Ended {
                seconds: now.saturating_sub(began).as_secs_f64(),
            });
        };
        match &mut self.raised {
            None if now.saturating_sub(since) >= patience => {
                self.raised = Some((since, now));
                Some(Said::Raised)
            }
            Some((_, last)) if !self.is_quiet && now.saturating_sub(*last) >= AGAIN => {
                *last = now;
                Some(Said::Raised)
            }
            _ => None,
        }
    }

    /// The person knows, and goes on without the microphone. Until it is heard again.
    pub fn quiet(&mut self) {
        self.is_quiet = self.raised.is_some();
    }

    /// When the silence that is said now began.
    pub fn began(&self) -> Option<Duration> {
        self.raised.map(|(began, _)| began)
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
            RecordingEvent::Warning { code, .. } if alarm_of(code).is_some() => {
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

    /// In whole seconds; `None` where it was heard all along.
    pub fn seconds(&self) -> Option<u64> {
        Some(self.lost_ms.div_ceil(1_000)).filter(|seconds| *seconds > 0)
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

    const fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// The seconds in which something is said, looking once a second.
    fn said(alarm: &mut SilenceAlarm, looks: std::ops::Range<u64>, since: u64) -> Vec<u64> {
        let said = looks.filter(|now| {
            alarm.look(at(*now), Some(at(since)), FROM_THE_START) == Some(Said::Raised)
        });
        said.collect()
    }

    #[test]
    fn zeros_are_said_after_three_seconds_and_every_two_minutes() {
        let mut alarm = SilenceAlarm::default();
        assert_eq!(said(&mut alarm, 0..300, 0), [3, 123, 243]);
        assert_eq!(alarm.began(), Some(at(0)));
    }

    #[test]
    fn it_ends_with_the_first_sound_and_begins_anew() {
        let mut alarm = SilenceAlarm::default();
        assert_eq!(said(&mut alarm, 0..10, 0), [3]);
        let ended = alarm.look(at(12), None, AFTER_SOUND);
        assert_eq!(ended, Some(Said::Ended { seconds: 12.0 }));
        assert_eq!(alarm.look(at(13), None, AFTER_SOUND), None);
        assert_eq!(said(&mut alarm, 20..30, 20), [23]);
    }

    #[test]
    fn a_person_who_knows_hears_no_more_of_that_silence() {
        let mut alarm = SilenceAlarm::default();
        assert_eq!(said(&mut alarm, 0..10, 0), [3]);
        alarm.quiet();
        assert_eq!(said(&mut alarm, 10..900, 0), [] as [u64; 0]);
        // It was heard again, and is lost again: that is news.
        assert!(alarm.look(at(900), None, AFTER_SOUND).is_some());
        assert_eq!(said(&mut alarm, 901..910, 901), [904]);
    }

    #[test]
    fn nobody_can_know_of_a_silence_that_was_not_said() {
        let mut alarm = SilenceAlarm::default();
        alarm.quiet();
        assert_eq!(said(&mut alarm, 0..10, 0), [3]);
    }

    #[test]
    fn a_recording_knows_how_long_nobody_was_heard() {
        let warning = |code: &str| RecordingEvent::Warning {
            code: code.to_owned(),
            message: String::new(),
        };
        let ended = |seconds| RecordingEvent::WarningEnded {
            code: "micSilent".to_owned(),
            message: String::new(),
            seconds,
        };
        let lost = |events: &[(u64, RecordingEvent)]| {
            let mut time = SilentTime::default();
            for (at, event) in events {
                time.hear(event, at * 1_000);
            }
            time.seconds()
        };
        assert_eq!(lost(&[(5, warning("micStalled")), (9, ended(None))]), None);
        // Said again and again, it is one silence, and its recorder knows when it began.
        let said = || (3, warning("micSilent"));
        assert_eq!(
            lost(&[
                said(),
                (123, warning("nothingHeard")),
                (200, ended(Some(200.4)))
            ]),
            Some(201)
        );
        assert_eq!(lost(&[said(), (10, ended(None))]), Some(7));
        assert_eq!(lost(&[said(), (63, RecordingEvent::Stopping)]), Some(60));
        assert_eq!(
            lost(&[
                said(),
                (13, RecordingEvent::Paused),
                (50, warning("micSilent")),
                (55, RecordingEvent::Stopping)
            ]),
            Some(15)
        );
    }

    #[test]
    fn a_microphone_is_waited_for_by_what_it_is() {
        assert_eq!(patience(false, false), at(3));
        assert_eq!(patience(false, true), at(6));
        assert_eq!(patience(true, false), at(20));
        assert_eq!(patience(true, true), at(20));
    }
}
