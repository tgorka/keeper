//! Pause/resume control and live loudness metering for audio recording sessions.

use std::sync::{Arc, Mutex};

use keeper_core::vm::RecordingClockVm;
use tokio::sync::{mpsc, oneshot};

/// What the person asks of a live recording, each answered once it is done.
#[derive(Debug)]
pub enum PauseCommand {
    /// Close what is being recorded and stop hearing. Paused already is done already.
    Pause(oneshot::Sender<Result<(), String>>),
    /// Hear again, in the same session. Recording already is done already.
    Resume(oneshot::Sender<Result<(), String>>),
}

/// The recorder's end of a [`PauseControl`].
pub type PauseRequests = mpsc::UnboundedReceiver<PauseCommand>;

/// How loud a recording is now: written by its recorder, read with each snapshot.
#[derive(Debug, Clone, Default)]
pub struct Loudness(Arc<Mutex<Meter>>);

#[derive(Debug, Default)]
struct Meter {
    level: Option<f64>,
    /// How loud the room is when nobody speaks, in decibels.
    quiet: Option<f64>,
}

impl Loudness {
    /// Nothing below this many decibels is told from silence.
    const FAINTEST: f64 = -60.0;
    /// The loudest a room may be and still count as quiet. A laptop's microphone turned
    /// up hisses at 30 below full scale; music that never pauses is not a quiet room.
    const LOUDEST_QUIET: f64 = -30.0;
    /// How fast the room is taken to have got louder, in decibels a reading: one in a
    /// second. A breath between two sentences sets it right again.
    const CREEP: f64 = 0.1;

    /// What is heard has this loudness, in decibels below full scale (0). They are even
    /// steps to an ear, so the level is they, from the room at its quietest up to all a
    /// file can hold: silence is near 0 and speech around the middle, whatever the
    /// microphone's gain is.
    pub fn hear(&self, decibels: f64) {
        let heard = decibels.clamp(Self::FAINTEST, 0.0);
        let mut meter = self.meter();
        let quiet = meter
            .quiet
            .map_or(heard, |quiet| heard.min(quiet + Self::CREEP))
            .min(Self::LOUDEST_QUIET);
        meter.quiet = Some(quiet);
        meter.level = Some(((heard - quiet) / -quiet).clamp(0.0, 1.0));
    }

    /// Nothing is listened to now.
    pub fn hush(&self) {
        self.meter().level = None;
    }

    /// Current normalized loudness (`0.0..=1.0`), or `None` when hushed or unheard.
    pub fn now(&self) -> Option<f64> {
        self.meter().level
    }

    fn meter(&self) -> std::sync::MutexGuard<'_, Meter> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// How a session that can pause is asked to, and how loud it is. A session without one
/// is recorded elsewhere (a Mac's sidecar): it cannot pause and does not say.
#[derive(Debug, Clone)]
pub struct PauseControl {
    requests: mpsc::UnboundedSender<PauseCommand>,
    loudness: Loudness,
}

impl PauseControl {
    /// Create a paired control handle and recorder-side receiver.
    pub fn new() -> (Self, PauseRequests) {
        let (requests, asked) = mpsc::unbounded_channel();
        let loudness = Loudness::default();
        (Self { requests, loudness }, asked)
    }

    /// Where the recorder says how loud it is.
    pub fn loudness(&self) -> Loudness {
        self.loudness.clone()
    }

    /// Fill in how loud it is as the clock is read: only while something is recorded.
    pub fn read_level(&self, clock: &mut RecordingClockVm) {
        clock.level = clock
            .running_since_epoch_ms
            .and_then(|_| self.loudness.now());
    }

    /// Ask the recorder to pause capture and close the current segment.
    pub async fn pause(&self) -> Result<(), String> {
        self.ask(PauseCommand::Pause).await
    }

    /// Ask the recorder to resume capture into the next segment.
    pub async fn resume(&self) -> Result<(), String> {
        self.ask(PauseCommand::Resume).await
    }

    async fn ask(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), String>>) -> PauseCommand,
    ) -> Result<(), String> {
        const ENDED: &str = "This recording has ended";
        let (done, answer) = oneshot::channel();
        self.requests
            .send(command(done))
            .map_err(|_| ENDED.to_owned())?;
        answer.await.unwrap_or_else(|_| Err(ENDED.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_tells_silence_from_speech_whatever_the_gain_and_only_while_it_records() {
        let (control, _requests) = PauseControl::new();
        let loudness = control.loudness();
        let level = |running: Option<u64>| {
            let mut clock = RecordingClockVm {
                recorded_ms: 0,
                running_since_epoch_ms: running,
                can_pause: true,
                level: Some(0.9),
            };
            control.read_level(&mut clock);
            clock.level
        };
        assert_eq!(level(Some(1)), None, "nothing was heard yet");
        let after = |heard: &[f64]| {
            heard.iter().for_each(|decibels| loudness.hear(*decibels));
            level(Some(1)).expect("a level")
        };
        // A good microphone in a quiet room, and somebody who speaks in it.
        assert_eq!(after(&[f64::NEG_INFINITY]), 0.0);
        assert_eq!(after(&[-55.0; 100]), 0.0);
        let speech = after(&[-26.0; 10]);
        assert!((0.45..0.6).contains(&speech), "{speech}");
        assert_eq!(after(&[0.0]), 1.0);
        // One turned up until it hisses: that is what silence is there.
        let hiss = after(&[-28.5; 400]);
        assert!(hiss < 0.06, "{hiss}");
        let speech = after(&[-12.0; 10]);
        assert!((0.5..0.7).contains(&speech), "{speech}");
        // Music that never pauses does not come to be read as silence.
        let music = after(&[-12.0; 1_000]);
        assert!(music > 0.5, "{music}");
        assert_eq!(level(None), None, "a paused recording is not loud");
        loudness.hush();
        assert_eq!(level(Some(1)), None);
    }

    #[tokio::test]
    async fn a_request_to_an_ended_session_is_a_sentence() {
        let (control, requests) = PauseControl::new();
        drop(requests);
        assert_eq!(
            control.pause().await,
            Err("This recording has ended".to_owned())
        );
        let (control, mut requests) = PauseControl::new();
        let (answer, ()) = tokio::join!(control.resume(), async {
            // The session ends with the request in its hands.
            drop(requests.recv().await);
        });
        assert_eq!(answer, Err("This recording has ended".to_owned()));
    }
}
