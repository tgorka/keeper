//! A recording made by another program, as one of keeper's sessions (D-66).
//!
//! A folder with a `recording.json` and no `manifest.json` is read here into the
//! same [`SessionManifest`] keeper's own folders are read into, so the list, the
//! search, the player and the removal know one kind of session. The format is
//! [`keeper_files_api::recording`]'s; this module reads the folder.
//!
//! keeper writes one thing into such a folder's document: the title a person
//! gives it. It never writes a `manifest.json` there, which would make the folder
//! a recording of its own.

use std::io::Read as _;
use std::path::Path;

use keeper_files_api::recording::{
    parse, with_title, OutsideRecording, OutsideRecordingVm, Parsed, DOCUMENT, MAX_DOCUMENT,
};

use super::{
    manifest_io, CaptureTarget, ManifestStatus, SegmentEntry, SessionDevices, SessionManifest,
    SessionMeta, MANIFEST_VERSION,
};
use keeper_core::error::RecordingError;

/// What makes a session one from elsewhere, beside what every session has.
#[derive(Debug, Clone, PartialEq)]
pub struct Outside {
    pub recording: OutsideRecording,
    /// Its audio is a file in the folder. A drive brings the document to a device
    /// before the audio.
    pub audio_here: bool,
}

impl Outside {
    pub fn vm(&self) -> OutsideRecordingVm {
        self.recording.vm(self.audio_here)
    }
}

/// The document's bytes; `None` where there is none, or one too long to be one.
fn document(folder: &Path) -> Result<Option<Vec<u8>>, RecordingError> {
    let path = folder.join(DOCUMENT);
    // A folder or a pipe of that name is no document, and a link's is not here.
    match std::fs::symlink_metadata(&path) {
        Ok(there) if there.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(manifest_io("read recording document", &error)),
    }
    let file = std::fs::File::open(path)
        .map_err(|error| manifest_io("read recording document", &error))?;
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| manifest_io("read recording document", &error))?;
    let fits = u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_DOCUMENT);
    Ok(fits.then_some(bytes))
}

/// The session in `folder`, which has no `manifest.json`. `None`: it holds no
/// recording by this rule. An error: it cannot be told whether it does.
pub fn read(folder: &Path) -> Result<Option<SessionManifest>, RecordingError> {
    let Some(bytes) = document(folder)? else {
        return Ok(None);
    };
    match parse(&bytes) {
        Parsed::Recording(recording) => Ok(Some(session(*recording, folder))),
        Parsed::Other => Ok(None),
        Parsed::Unreadable => Err(RecordingError::ManifestIo(
            "parse recording document: no JSON".to_owned(),
        )),
    }
}

fn session(recording: OutsideRecording, folder: &Path) -> SessionManifest {
    // The file itself and never a link: what a link names is not in this folder.
    let audio = std::fs::symlink_metadata(folder.join(&recording.audio))
        .ok()
        .filter(std::fs::Metadata::is_file);
    #[allow(clippy::cast_precision_loss)]
    let seconds = recording.duration_ms as f64 / 1000.0;
    SessionManifest {
        version: MANIFEST_VERSION,
        session: folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        status: ManifestStatus::Finalized,
        capture_target: CaptureTarget::audio_only(),
        // Which tracks a recorder of keeper's own made: none did.
        devices: SessionDevices {
            system_audio: false,
            microphone: false,
            camera: false,
        },
        segments: vec![SegmentEntry {
            index: 0,
            file: recording.audio.clone(),
            bytes: audio.as_ref().map_or(0, std::fs::Metadata::len),
            track: "audio".to_owned(),
            pts_start: Some(0.0),
            pts_end: Some(seconds),
        }],
        meta: Some(SessionMeta {
            session_id: Some(recording.id()),
            title: recording.title.clone(),
            ..SessionMeta::default()
        }),
        started_at: Some(recording.recorded_at.clone()),
        ended_at: Some(recording.ended_at.clone()),
        microphone_silent_seconds: None,
        outside: Some(Box::new(Outside {
            recording,
            audio_here: audio.is_some(),
        })),
        folder: folder.to_path_buf(),
    }
}

/// Writes the title of `session` into its document, which is read again first:
/// its source may have written a newer one, and every other key stays. Anything
/// else a person can say of a session has no place in it, and is refused rather
/// than lost.
pub(super) fn write(session: &SessionManifest) -> Result<(), RecordingError> {
    let meta = session.meta.clone().unwrap_or_default();
    let only_a_title = SessionMeta {
        session_id: meta.session_id.clone(),
        title: meta.title.clone(),
        ..SessionMeta::default()
    };
    if meta != only_a_title {
        return Err(RecordingError::ManifestIo(
            "a recording made elsewhere takes a title and nothing more".to_owned(),
        ));
    }
    let bytes = document(&session.folder)?
        .and_then(|bytes| with_title(&bytes, meta.title.as_deref()))
        .ok_or_else(|| {
            RecordingError::ManifestIo("the recording document is gone or is none".to_owned())
        })?;
    super::write_beside(&session.folder, DOCUMENT, &bytes)
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::recording::SessionMetaInput;

    const ID: &str = "0192f0c4-6b1e-7d2a-9c3b-5e8f1a2b3c4d";

    fn folder(document: &Value, audio: Option<&[u8]>) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a folder");
        std::fs::write(folder.path().join(DOCUMENT), document.to_string()).expect("document");
        if let Some(bytes) = audio {
            std::fs::write(folder.path().join("audio.mp3"), bytes).expect("audio");
        }
        folder
    }

    fn example() -> Value {
        json!({
            "schema": "keeper.recording.v1",
            "source": "omi",
            "source_id": ID,
            "revision": 1,
            "audio": "audio.mp3",
            "recorded_at": "2026-10-20T14:03:07.480+02:00",
            "ended_at": "2026-10-20T14:41:55.120+02:00",
            "duration_ms": 2_327_640,
            "time_quality": "good",
            "device": { "name": "Omi", "model": "Omi CV 1" },
            "overlaps": [],
        })
    }

    /// E13-REQ-01: the folder is one finished session with one audio file.
    #[test]
    fn a_folder_with_its_document_and_its_audio_is_one_session() {
        let at = folder(&example(), Some(b"sound"));
        let session = SessionManifest::load(at.path()).expect("a session");
        assert_eq!(session.status, ManifestStatus::Finalized);
        assert_eq!(session.segments.len(), 1);
        assert_eq!(
            (session.segments[0].file.as_str(), session.segments[0].bytes),
            ("audio.mp3", 5)
        );
        assert_eq!(
            session.meta.as_ref().and_then(|m| m.session_id.as_deref()),
            Some(format!("outside.omi.{ID}").as_str())
        );
        assert!(session.outside().expect("from elsewhere").audio_here);
    }

    #[test]
    fn a_folder_with_a_manifest_is_never_read_by_this_rule() {
        let at = folder(&example(), Some(b"sound"));
        let own = tempfile::tempdir().expect("a folder");
        let own = SessionManifest::create(
            own.path().join("own"),
            CaptureTarget::audio_only(),
            SessionDevices {
                system_audio: false,
                microphone: true,
                camera: false,
            },
        )
        .expect("own");
        std::fs::copy(
            own.folder().join("manifest.json"),
            at.path().join("manifest.json"),
        )
        .expect("copy");
        let read = SessionManifest::load(at.path()).expect("keeper's own");
        assert!(read.outside().is_none() && read.segments.is_empty());
        // And one that is broken stays broken: the document does not stand in.
        std::fs::write(at.path().join("manifest.json"), "{").expect("break");
        assert!(SessionManifest::load(at.path()).is_err());
    }

    /// E13-REQ-03: what is no recording, and what cannot be told.
    #[test]
    fn a_folder_without_a_document_of_this_schema_is_no_session() {
        let mut other = example();
        other["schema"] = json!("keeper.recording.v2");
        let at = folder(&other, Some(b"sound"));
        assert!(matches!(read(at.path()), Ok(None)));
        assert!(SessionManifest::load(at.path()).is_err());
        std::fs::write(at.path().join(DOCUMENT), "{\"schema\"").expect("torn");
        assert!(read(at.path()).is_err());
        let long = usize::try_from(MAX_DOCUMENT).expect("fits") + 1;
        std::fs::write(at.path().join(DOCUMENT), vec![b' '; long]).expect("long");
        assert!(matches!(read(at.path()), Ok(None)));
        std::fs::remove_file(at.path().join(DOCUMENT)).expect("remove");
        assert!(matches!(read(at.path()), Ok(None)));
        std::fs::create_dir(at.path().join(DOCUMENT)).expect("a folder of that name");
        assert!(matches!(read(at.path()), Ok(None)));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_no_audio_in_this_folder() {
        let at = folder(&example(), None);
        let elsewhere = at.path().join("elsewhere");
        std::fs::write(&elsewhere, b"sound").expect("write");
        std::os::unix::fs::symlink(&elsewhere, at.path().join("audio.mp3")).expect("link");
        let session = SessionManifest::load(at.path()).expect("a session");
        assert!(!session.outside().expect("from elsewhere").audio_here);
    }

    /// A title goes into the document, beside what others wrote there; the folder
    /// gets no manifest.
    #[test]
    fn a_title_keeps_every_other_key() {
        let mut document = example();
        document["audio_sha256"] = json!("ab".repeat(32));
        let at = folder(&document, Some(b"sound"));
        let mut session = SessionManifest::load(at.path()).expect("a session");
        session.retitle(Some("Harbor walk".to_owned()));
        // Its source wrote a newer revision meanwhile.
        document["revision"] = json!(2);
        std::fs::write(at.path().join(DOCUMENT), document.to_string()).expect("revise");
        session.write().expect("write");

        let text = std::fs::read(at.path().join(DOCUMENT)).expect("document");
        let mut now: Value = serde_json::from_slice(&text).expect("json");
        assert_eq!(
            now.as_object_mut().and_then(|now| now.remove("title")),
            Some(json!("Harbor walk"))
        );
        assert_eq!(now, document);
        let mut names: Vec<_> = std::fs::read_dir(at.path())
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["audio.mp3", DOCUMENT]);
        let title = |at: &Path| SessionManifest::load(at).expect("load").meta?.title;
        assert_eq!(title(at.path()).as_deref(), Some("Harbor walk"));

        session.retitle(None);
        session.write().expect("clear");
        assert_eq!(title(at.path()), None);
    }

    /// What the document has no place for is refused, and nothing is written.
    #[test]
    fn details_the_document_cannot_hold_are_refused() {
        let at = folder(&example(), Some(b"sound"));
        let mut session = SessionManifest::load(at.path()).expect("a session");
        session.edit_details(&SessionMetaInput {
            participants: Some("Ada"),
            ..SessionMetaInput::default()
        });
        assert!(session.write().is_err());
        let text = std::fs::read(at.path().join(DOCUMENT)).expect("document");
        assert_eq!(serde_json::from_slice::<Value>(&text).ok(), Some(example()));
    }
}
