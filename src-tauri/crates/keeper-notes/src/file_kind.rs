//! File-kind classification by extension (Story 42.4, Story 43.5, FR-150, AD-73).
//!
//! One vocabulary shared by the notes surface, media blocks, embeds, recordings
//! index, and custom asset protocols.

use std::path::Path;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What one recording/note target is (Story 42.4, FR-142; widened by Story
/// 43.5, FR-150, AD-73).
///
/// **One vocabulary, because there is one question.** A surface holding a
/// target asks *what is this file and how should it be shown*, and every
/// answer keeper has — offer Preview, put a `<video>` in the note, put an
/// `<img>` there, serve the bytes over `keeper-recording://` — is a reading of
/// that one answer. Story 42.4 could answer it with `video` versus everything
/// else because the only consumer was a Preview item. Story 43.5 renders four
/// different elements, and the alternative to widening this was each surface
/// growing a private extension table: three tables that drift, so a file plays
/// in the note and offers no Preview in the panel.
///
/// Decided by extension in exactly one place — [`kind_for_file_name`] — and
/// never by reading the file. See that function for why sniffing is the wrong
/// cost.
///
/// The order below is the vocabulary from most specific claim to least: the
/// three kinds keeper renders inline, then the two it can only act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum RecordingNoteTargetKind {
    /// A file a `<video>` can play, and the one kind Preview is offered for.
    Video,
    /// A file an `<img>` can show.
    Image,
    /// A file an `<audio>` can play.
    Audio,
    /// Any file keeper does not render inline: the session's `manifest.json`, a
    /// PDF, an archive, a `.partial` from a rotation in flight, an
    /// extensionless dotfile. Reveal and Copy path, and nothing that claims to
    /// play it.
    ///
    /// Named for what keeper is claiming — that it is a file — and not for what
    /// it might contain. It is the catch-all, so an extension nobody
    /// anticipated is an attachment with working actions rather than a broken
    /// player: Story 42.6's rule that a dead player is worse than a plain link,
    /// applied to every file the tables above do not name.
    File,
    /// The session folder itself — the target of the note's `recording:` line.
    /// Never produced by extension: the caller knows a directory when it lists
    /// one.
    Folder,
}

/// The extensions a `<video>` is offered for: what the recorder writes video
/// into (`.mov`, Story 20.1) and the containers a synced recordings folder
/// plausibly already holds beside it.
///
/// Public because the shell serves exactly these over `keeper-recording://`
/// and the files tab types its listing with the same vocabulary (Story 43.5,
/// Story 43.8). A second table anywhere is a table that drifts.
pub const VIDEO_EXTENSIONS: [&str; 4] = ["mov", "mp4", "m4v", "webm"];

/// The extensions an `<img>` is offered for (Story 43.5).
///
/// SVG is here rather than under [`RecordingNoteTargetKind::File`] because
/// an inline `<img src>` cannot run script from one, and the shell serves it
/// with `nosniff` under the app's CSP — the same reading `keeper-note://`
/// already takes of a vault's own SVG.
pub const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "svg"];

/// The extensions an `<audio>` is offered for (Story 43.5).
pub const AUDIO_EXTENSIONS: [&str; 6] = ["mp3", "m4a", "wav", "ogg", "oga", "flac"];

/// What a file of this name is, decided by its extension alone (Story 43.5,
/// FR-150, AD-73).
///
/// **By extension, and deliberately not by reading the file.** Targets are
/// composed for every file in a session folder at once, so sniffing each one's
/// header would turn opening a note into a burst of reads on what may be a
/// network share — and the cost of being wrong is an element that shows
/// nothing, not a lost byte.
///
/// **Case-insensitively**, because a file copied in from another machine may be
/// `.MOV`, and a player that is absent for the same video under a different
/// spelling reads as a bug.
///
/// **The last extension decides**, which is what `Path::extension` means:
/// `clip.mov.bak` is a backup and not a video, and a note that put a `<video>`
/// on it would show a broken player for a file nothing can play.
///
/// A name with no extension at all — `Makefile`, `manifest`, a dotfile — is a
/// [`RecordingNoteTargetKind::File`], never a guess. So is every extension
/// not named above: the catch-all is what makes an unanticipated file an
/// attachment with working actions instead of a dead player.
///
/// Never returns [`RecordingNoteTargetKind::Folder`]. A directory is known from
/// the dirent that listed it, not from its name — `2026.08` is a folder and
/// `notes.zip` is not, and no extension table can tell them apart.
pub fn kind_for_file_name(name: &str) -> RecordingNoteTargetKind {
    let Some(extension) = Path::new(name).extension().and_then(|ext| ext.to_str()) else {
        return RecordingNoteTargetKind::File;
    };
    let listed = |table: &[&str]| {
        table
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    };
    if listed(&VIDEO_EXTENSIONS) {
        RecordingNoteTargetKind::Video
    } else if listed(&IMAGE_EXTENSIONS) {
        RecordingNoteTargetKind::Image
    } else if listed(&AUDIO_EXTENSIONS) {
        RecordingNoteTargetKind::Audio
    } else {
        RecordingNoteTargetKind::File
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_extension_classifies_case_insensitively() {
        for ext in VIDEO_EXTENSIONS {
            assert_eq!(
                kind_for_file_name(&format!("a.{ext}")),
                RecordingNoteTargetKind::Video
            );
            assert_eq!(
                kind_for_file_name(&format!("a.{}", ext.to_uppercase())),
                RecordingNoteTargetKind::Video
            );
        }
        for ext in IMAGE_EXTENSIONS {
            assert_eq!(
                kind_for_file_name(&format!("a.{ext}")),
                RecordingNoteTargetKind::Image
            );
        }
        for ext in AUDIO_EXTENSIONS {
            assert_eq!(
                kind_for_file_name(&format!("a.{ext}")),
                RecordingNoteTargetKind::Audio
            );
        }
        assert_eq!(
            kind_for_file_name("clip.mov.bak"),
            RecordingNoteTargetKind::File
        );
        assert_eq!(
            kind_for_file_name("Makefile"),
            RecordingNoteTargetKind::File
        );
    }
}
