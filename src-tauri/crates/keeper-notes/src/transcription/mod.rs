//! Pure transcript data structures, word joining, and markdown rendering
//! shared between `keeper-notes` (media blocks) and `keeper-core`
//! (on-device transcription pipeline).

pub mod model;
pub mod render;
pub mod words;

pub use model::{
    AppliedTerm, Candidate, ClipRef, EngineStamp, MatchStatus, PartTrack, SourceKind, SourcePart,
    Speaker, TrackOrigin, Transcript, TranscriptFormatError, TranscriptSource,
    TranscriptionLanguage, Utterance, SELF_SPEAKER_ID, TRANSCRIPT_VERSION,
};
pub use words::{AsrToken, Word};
