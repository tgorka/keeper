//! Pure transcript data structures, word joining, and markdown rendering
//! shared between `keeper-notes` (media blocks), `keeper-core` (view models),
//! and `keeper-recordings` (on-device transcription pipeline).

pub mod model;
pub mod render;
pub mod words;

pub use model::{
    AppliedTerm, Candidate, ClipRef, EngineStamp, MatchStatus, PartTrack, SourceKind, SourcePart,
    Speaker, TrackOrigin, Transcript, TranscriptFormatError, TranscriptSource,
    TranscriptionLanguage, Utterance, SELF_SPEAKER_ID, TRANSCRIPT_VERSION,
};
pub use words::{AsrToken, Word};

/// What AVFoundation decodes. WebM, Matroska, Ogg and Opus are left out: the
/// engine cannot read them, so offering them would only fail.
const MEDIA_EXTENSIONS: [&str; 11] = [
    "mov", "mp4", "m4a", "mp3", "wav", "aac", "flac", "m4v", "caf", "aiff", "aif",
];

/// Whether `name`'s extension is one of the audio/video formats transcription reads.
pub fn is_media_file(name: &str) -> bool {
    std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            MEDIA_EXTENSIONS
                .iter()
                .any(|known| words::same_folded(known, extension))
        })
}
