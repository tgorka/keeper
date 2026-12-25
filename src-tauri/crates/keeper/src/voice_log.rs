//! The voice port's record (Epic 65, Story 65.3, FR-448, FR-449, AD-192):
//! one process-wide [`VoiceEvents`] ring, the call every feeding site makes
//! ([`record`]), and the command the phone reads it through.
//!
//! **No decisions live here.** What is kept, how many, and in what order is
//! [`keeper_recordings::voice::events`]; this module holds the instance and the
//! clock. The ring has its own lock rather than living under `voice_ipc`'s,
//! because the ports feed it from their worker threads — where the turn's
//! lock must never be taken (`voice_ipc`'s module doc) — and a feed is a
//! push behind a mutex nobody holds for longer than that.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_core::vm::{IpcError, VoiceEventVm};
use keeper_recordings::voice::events::{self, VoiceEventKind, VoiceEvents};
use keeper_recordings::voice::timings::{PauseRecord, Spoken, TurnEnd};
use keeper_recordings::voice::{Effect, TurnEvent, TurnState, WakePhrase};

/// The one ring for the process. Every target: a desktop with no port
/// records the turn's transitions and refusals all the same.
static EVENTS: Mutex<VoiceEvents> = Mutex::new(VoiceEvents::new());

/// Now, in milliseconds since the Unix epoch — the clock every row here is
/// stamped with, and the one `voice_ipc` stamps the turn's wait with
/// (AD-215), so the ring and the snapshot never disagree about a moment.
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Record one thing the port did, now. Never blocks on anything but the
/// ring's own lock, so it is safe from the port's worker and from under
/// `voice_ipc`'s lock alike; a poisoned ring is read through, because a
/// diagnostic that refused to record after a panic elsewhere would be the
/// one record nobody could read.
pub fn record(kind: VoiceEventKind, detail: Option<String>) {
    EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(now_ms(), kind, detail);
}

/// What a turn transition amounted to, recorded from `voice_ipc::transition`:
/// the state the turn moved to when it moved — a partial transcript that
/// leaves it in `Listening` is not a move, or the ring would be nothing but
/// partials — with the failure's reason or the final transcript as the
/// detail; the wake match that took an idle turn into `Listening`, since the
/// event the port sent was a transcript and the match is `Turn`'s; the stop
/// match that took a speaking turn straight to `Idle`, with the words that
/// matched (Epic 67, AD-208 — the same reasoning: the port sent a
/// barge-in, `Turn` decided it was the stop phrase, which `table` — the
/// event as the table was handed it — says; since AD-411 also from a
/// paused answer); the manual stop that
/// ended an open turn, with the state it left as the detail (Epic 68,
/// AD-212 — `abandoned: speaking` followed by `turn:idle` is the button,
/// the tray, the hotkey or the deep link cutting an answer, and the
/// `wake_matched` after it is the phrase working again); the answer
/// handed to the synthesiser; and, since Epic 68 (AD-214), every sentence
/// queued behind it with its first words, and the close of the answer —
/// `spoken`, `enqueued`…, `answer_closed`, then the synthesiser's own
/// `turn:idle` is one answer read to its end; `abandoned` in between is
/// the person cutting it.
pub fn transition(
    before: VoiceEventKind,
    event: &TurnEvent,
    table: Option<&TurnEvent>,
    state: &TurnState,
    effects: &[Effect],
) {
    let after = VoiceEventKind::turn(state);
    if before == VoiceEventKind::turn(&TurnState::Idle)
        && matches!(state, TurnState::Listening { .. })
    {
        record(VoiceEventKind::WakeMatched, None);
    }
    if table == Some(&TurnEvent::StopHeard) {
        if let TurnEvent::SpeechDetected(words) | TurnEvent::FinalHeard(words) = event {
            record(VoiceEventKind::StopMatched, Some(words.clone()));
        }
    }
    if matches!(event, TurnEvent::Abandoned) && before != VoiceEventKind::turn(&TurnState::Idle) {
        if let VoiceEventKind::Turn(left) = before {
            record(VoiceEventKind::Abandoned, Some(left.to_owned()));
        }
    }
    if after != before {
        let detail = match state {
            TurnState::Failed { reason } => Some(reason.clone()),
            TurnState::Heard { text } => Some(text.clone()),
            _ => None,
        };
        record(after, detail);
    }
    for effect in effects {
        match effect {
            Effect::Speak(_) => record(VoiceEventKind::Spoken, None),
            Effect::Enqueue(text) => {
                record(VoiceEventKind::Enqueued, Some(events::first_words(text)));
            }
            _ => {}
        }
    }
    // The close of an answer being read: while it goes on playing, or when
    // the close itself ended the turn because the queue had already drained.
    if matches!(event, TurnEvent::AnswerDone(_))
        && (matches!(state, TurnState::Speaking)
            || before == VoiceEventKind::turn(&TurnState::Speaking))
    {
        record(VoiceEventKind::AnswerClosed, None);
    }
}

/// A spoken turn sent its question (AD-411, NFR-114): its clock points go
/// into the ring as a `turn_end` row and, as the same line, into the app log
/// — written while debug mode is on — which is the file a device run is
/// measured from (`keeper_recordings::voice::timings::from_log`). The ring keeps
/// two hundred rows; the log keeps a whole run.
pub fn turn_end(ended: &TurnEnd) {
    tracing::info!(target: "keeper::voice::timings", "{}", ended.log_line());
    record(VoiceEventKind::TurnEnd, Some(ended.detail()));
}

/// The person spoke over an answer and the utterance decided (AD-411,
/// NFR-114): the pause's clock points go into the ring as a `pause` row and,
/// as the same line, into the app log, which a device run is measured from
/// (`keeper_recordings::voice::timings::pauses_from_log`).
pub fn pause(paused: &PauseRecord) {
    tracing::info!(target: "keeper::voice::timings", "{}", paused.log_line());
    record(VoiceEventKind::Pause, Some(paused.detail()));
}

/// An answer's reading ended: how long it was read aloud, pauses excluded,
/// into the app log only — what a run's false onsets are counted per.
pub fn spoken(spoken: &Spoken) {
    tracing::info!(target: "keeper::voice::timings", "{}", spoken.log_line());
}

/// The switch took effect on the port: armed for `wake`, or disarmed when
/// there is none.
pub fn armed(wake: Option<&WakePhrase>) {
    match wake {
        Some(wake) => record(VoiceEventKind::Armed, Some(wake.as_str().to_owned())),
        None => record(VoiceEventKind::Disarmed, None),
    }
}

/// The most recent `limit` events, newest first (FR-449). A view of memory:
/// nothing is read from disk and nothing is sent anywhere.
#[tauri::command]
pub fn voice_events(limit: usize) -> Result<Vec<VoiceEventVm>, IpcError> {
    Ok(EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .newest(limit))
}
