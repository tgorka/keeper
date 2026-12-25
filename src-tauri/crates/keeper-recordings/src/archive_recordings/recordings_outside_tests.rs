//! Recordings another program made, from the folder to the row a person sees
//! (graph-modules E13 S1, D-66).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use keeper_files_api::recording::identity;
use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::TempDir;

use super::{ensure_recordings_schema, rebuild_from_disk, KnownRoot, RebuildRequest};
use crate::archive_recordings::recordings_fts::{
    ensure_recordings_fts, search_recording_vms, session_note_targets, RecordingFilter,
};
use crate::recording::removal::{remove, session_folder, RemovalRefusal};
use crate::recording::SessionManifest;
use crate::transcription::media::session_media;
use keeper_core::vm::{RecordingHitVm, RecordingSearchVm};

const ID: &str = "0192f0c4-6b1e-7d2a-9c3b-5e8f1a2b3c4d";
/// `2026-10-20T14:03:07.480+02:00`.
const HEARD_MS: i64 = 1_792_497_787_480;

fn document() -> Value {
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

/// [`document`] with these keys as they are given.
fn with(changes: Value) -> Value {
    let mut one = document();
    for (key, value) in changes.as_object().expect("keys") {
        one[key] = value.clone();
    }
    one
}

/// One recordings folder of a drive, or a plain one, and the index over it.
struct Shelf {
    dir: TempDir,
    root: KnownRoot,
    index: Connection,
}

impl Shelf {
    fn of(root_kind: &str, profile_id: Option<&str>) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let index = Connection::open_in_memory().expect("an index");
        ensure_recordings_schema(&index).expect("schema");
        ensure_recordings_fts(&index).expect("search");
        Self {
            root: KnownRoot {
                root: dir.path().to_path_buf(),
                root_kind: root_kind.to_owned(),
                profile_id: profile_id.map(str::to_owned),
            },
            dir,
            index,
        }
    }

    fn drive() -> Self {
        Self::of("profile", Some("alpha"))
    }

    /// A folder as its source leaves it: the audio, then the document.
    fn put(&self, relative: &str, document: &Value) -> PathBuf {
        let folder = self.dir.path().join(relative);
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("audio.mp3"), b"sound").expect("audio");
        std::fs::write(folder.join("recording.json"), document.to_string()).expect("document");
        folder
    }

    fn read(&self) -> usize {
        let request = RebuildRequest::new(
            self.dir.path(),
            &self.root.root_kind,
            self.root.profile_id.as_deref(),
        )
        .beside([self.root.clone()]);
        let outcome = rebuild_from_disk(&self.index, &request).expect("rebuild");
        assert_eq!(outcome.written, outcome.found.len(), "each id once");
        outcome.written
    }

    fn search(&self, query: &str) -> RecordingSearchVm {
        let filter = RecordingFilter {
            query: query.to_owned(),
            ..RecordingFilter::default()
        };
        search_recording_vms(&self.index, &filter, std::slice::from_ref(&self.root))
            .expect("search")
    }

    fn rows(&self) -> Vec<RecordingHitVm> {
        self.read();
        self.search("").rows
    }

    fn row(&self) -> RecordingHitVm {
        let mut rows = self.rows();
        assert_eq!(rows.len(), 1);
        rows.remove(0)
    }
}

fn changed_at(folder: &Path, ms: u64) {
    std::fs::File::options()
        .write(true)
        .open(folder.join("recording.json"))
        .expect("open")
        .set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .expect("set the time");
}

/// What `run` logs, as text.
fn logged(run: impl FnOnce()) -> String {
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("kept").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let kept = Kept::default();
    let writer = kept.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, run);
    let bytes = kept.0.lock().expect("kept").clone();
    String::from_utf8(bytes).expect("text")
}

/// E13-REQ-01.
#[test]
fn a_folder_with_its_document_and_audio_is_one_row_that_plays() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2026/2026-10-20 1403 omi", &document());
    let row = shelf.row();
    assert_eq!(row.session_id, identity("omi", ID));
    assert_eq!(row.relative_path, "2026/2026-10-20 1403 omi");
    assert_eq!(
        row.playable_path.as_deref(),
        folder.join("audio.mp3").to_str()
    );
    assert_eq!(row.total_bytes, 5);

    // The player has it as it has any other, and a note finds its files.
    let session = SessionManifest::load(&folder).expect("a session");
    let drives = [("alpha".to_owned(), shelf.dir.path().to_path_buf())];
    let media = session_media(&folder, &session, &drives, None);
    assert_eq!(media.parts.len(), 1);
    assert!(media.parts[0].here && media.parts[0].screen.is_some());
    assert!((media.parts[0].duration - 2_327.64).abs() < 1e-9);
    let targets = session_note_targets(
        &shelf.index,
        &row.session_id,
        std::slice::from_ref(&shelf.root),
    )
    .expect("asked")
    .expect("known");
    assert_eq!(targets.len(), 3, "the folder and its two files");
    assert!(row.transcribable);
    assert_eq!((row.transcript, row.transcription_failed), (None, None));
}

/// E13-REQ-02: nothing is taken from the files' dates or the folder's name.
#[test]
fn its_time_length_device_and_source_are_the_documents() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2024/2024-01-01 0000 something", &document());
    // A day after it was heard.
    changed_at(&folder, u64::try_from(HEARD_MS).expect("ms") + 86_400_000);
    let row = shelf.row();
    assert_eq!(row.started_ts, Some(HEARD_MS));
    assert_eq!(row.duration_ms, Some(2_327_640));
    assert_eq!(row.title, None);
    let outside = row.outside.expect("from elsewhere");
    assert_eq!(outside.source, "omi");
    assert_eq!(outside.device.as_deref(), Some("Omi"));
    assert_eq!((outside.time_uncertain, outside.here), (false, true));
}

/// The same moment, said by a clock in UTC, and a key only its runner knows.
#[test]
fn a_copy_from_a_clock_in_utc_is_listed_at_the_same_moment() {
    let shelf = Shelf::drive();
    shelf.put(
        "2026/2026-10-20 1203 omi-cloud",
        &with(json!({
            "source": "omi-cloud",
            "recorded_at": "2026-10-20T12:03:07.480+00:00",
            "ended_at": "2026-10-20T12:41:55.120+00:00",
            "time_quality": "uncertain",
            "audio_sha256": "ab".repeat(32),
        })),
    );
    let row = shelf.row();
    assert_eq!(row.started_ts, Some(HEARD_MS));
    let outside = row.outside.expect("from elsewhere");
    assert_eq!(outside.source, "omi-cloud");
    assert!(outside.time_uncertain);
}

/// E13-REQ-03: no document, another schema, and a folder still being made.
#[test]
fn a_folder_that_is_no_recording_yet_has_no_row() {
    let shelf = Shelf::drive();
    let unfinished = shelf.put("2026/2026-10-20 1403 omi", &document());
    std::fs::remove_file(unfinished.join("recording.json")).expect("remove");
    shelf.put(
        "2026/2026-10-21 1403 omi",
        &with(json!({ "schema": "keeper.recording.v2" })),
    );
    // A stopped run can leave a whole recording under its hidden name.
    shelf.put(&format!(".building-{ID}"), &document());
    shelf.put(&format!("2026/.building-{ID}"), &document());
    assert_eq!(shelf.read(), 0);

    // The document is the last file written.
    std::fs::write(unfinished.join("recording.json"), document().to_string()).expect("write");
    assert_eq!(shelf.read(), 1);
}

/// E13-REQ-03: the drive holds the audio, this device not yet.
#[test]
fn audio_that_is_not_downloaded_is_said_to_be_on_the_server() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2026/2026-10-20 1403 omi", &document());
    std::fs::remove_file(folder.join("audio.mp3")).expect("remove");
    let row = shelf.row();
    assert_eq!(row.duration_ms, Some(2_327_640));
    assert_eq!(row.playable_path, None);
    assert!(!row.outside.expect("from elsewhere").here);
    // It arrives, and the row says so before the index is read again.
    std::fs::write(folder.join("audio.mp3"), b"sound").expect("audio");
    let row = shelf.search("").rows.remove(0);
    assert!(row.playable_path.is_some() && row.outside.expect("from elsewhere").here);
    assert_eq!(row.total_bytes, 5);
}

/// A plain folder has no server that could hold the rest.
#[test]
fn a_document_without_audio_in_a_plain_folder_is_no_recording() {
    let shelf = Shelf::of("folder", None);
    let folder = shelf.put("2026/2026-10-20 1403 omi", &document());
    assert_eq!(shelf.rows().len(), 1);
    std::fs::remove_file(folder.join("audio.mp3")).expect("remove");
    // Between two readings the row is there, and names no server.
    let row = shelf.search("").rows.remove(0);
    assert!(row.playable_path.is_none() && row.outside.expect("from elsewhere").here);
    shelf.put(
        "2026/2026-10-21 0900 omi",
        &with(json!({ "source_id": "b" })),
    );
    assert_eq!(shelf.row().session_id, identity("omi", "b"));
}

/// INV-2: whichever folder the walk meets first, and the log names both.
#[test]
fn two_folders_of_one_recording_are_one_row_of_the_higher_revision() {
    for (first, second) in [(1, 2), (2, 1)] {
        let shelf = Shelf::drive();
        for (name, revision) in [("a", first), ("b", second)] {
            let folder = shelf.put(
                &format!("2026/{name}"),
                &with(json!({ "revision": revision, "duration_ms": revision * 1_000 })),
            );
            // The lower revision is the one that was touched last.
            changed_at(&folder, 1_000_000 - revision * 1_000);
        }
        let log = logged(|| {
            shelf.read();
        });
        let row = shelf.row();
        let kept = if first == 2 { "2026/a" } else { "2026/b" };
        assert_eq!(row.relative_path, kept);
        assert_eq!(row.duration_ms, Some(2_000));
        assert_eq!(row.outside.expect("from elsewhere").revision, 2);
        assert_eq!(shelf.search("").total, 1);
        assert!(log.contains("2026/a") && log.contains("2026/b"), "{log}");
    }
}

#[test]
fn of_one_revision_the_newer_document_counts() {
    for (a, b, kept) in [
        (2_000, 1_000, "2026/a"),
        (1_000, 2_000, "2026/b"),
        (5, 5, "2026/a"),
    ] {
        let shelf = Shelf::drive();
        changed_at(&shelf.put("2026/a", &document()), a);
        changed_at(&shelf.put("2026/b", &document()), b);
        assert_eq!(shelf.row().relative_path, kept);
        // And it stays the same one at the next reading.
        assert_eq!(shelf.row().relative_path, kept);
    }
}

/// The same under two roots, in either order of reading them.
#[test]
fn of_two_drives_with_one_recording_the_higher_revision_counts() {
    for alpha_first in [true, false] {
        let alpha = Shelf::drive();
        let beta = Shelf::of("profile", Some("beta"));
        changed_at(
            &alpha.put("2026/one", &with(json!({ "revision": 2 }))),
            1_000,
        );
        changed_at(&beta.put("2026/one", &document()), 9_000);
        let roots = [alpha.root.clone(), beta.root.clone()];
        for _ in 0..2 {
            let mut order = [&roots[0], &roots[1]];
            if !alpha_first {
                order.reverse();
            }
            for at in order {
                let request =
                    RebuildRequest::new(&at.root, &at.root_kind, at.profile_id.as_deref())
                        .beside(roots.clone());
                rebuild_from_disk(&alpha.index, &request).expect("rebuild");
            }
        }
        let rows = search_recording_vms(&alpha.index, &RecordingFilter::default(), &roots)
            .expect("search")
            .rows;
        assert_eq!(rows.len(), 1);
        assert!(Path::new(&rows[0].absolute_path).starts_with(&alpha.root.root));
    }
}

/// A corrected revision comes into the same folder: the document says so.
#[test]
fn a_new_revision_in_its_folder_is_read_again() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2026/one", &document());
    assert_eq!(shelf.row().duration_ms, Some(2_327_640));
    // The new audio stands beside the old document for a moment.
    std::fs::write(folder.join("audio.mp3"), b"longer sound").expect("audio");
    assert_eq!(shelf.row().duration_ms, Some(2_327_640));
    let revised = with(json!({ "revision": 2, "duration_ms": 3_000_000 }));
    std::fs::write(folder.join("recording.json"), revised.to_string()).expect("revise");
    let row = shelf.row();
    assert_eq!((row.duration_ms, row.total_bytes), (Some(3_000_000), 12));
    assert_eq!(row.outside.expect("from elsewhere").revision, 2);
}

/// A document that cannot be read says nothing of what is gone.
#[test]
fn a_torn_document_keeps_the_rows_there_are() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2026/one", &document());
    shelf.put("2026/two", &with(json!({ "source_id": "b" })));
    assert_eq!(shelf.rows().len(), 2);
    std::fs::write(folder.join("recording.json"), "{\"schema\"").expect("tear");
    assert_eq!(shelf.rows().len(), 2);
    // One that is whole and says it is something else is no recording any more.
    std::fs::write(folder.join("recording.json"), "{}").expect("empty");
    assert_eq!(shelf.row().session_id, identity("omi", "b"));
}

#[test]
fn it_is_found_by_its_source_its_device_and_the_title_a_person_gave_it() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2026/one", &with(json!({ "source": "omi-cloud" })));
    shelf.read();
    assert_eq!(shelf.search("omi-cloud").total, 1);
    assert_eq!(shelf.search("Omi").total, 1);
    assert_eq!(shelf.search("harbor").total, 0);
    let mut session = SessionManifest::load(&folder).expect("a session");
    session.retitle(Some("Harbor walk".to_owned()));
    session.write().expect("write");
    assert_eq!(shelf.row().title.as_deref(), Some("Harbor walk"));
    assert_eq!(shelf.search("harbor").total, 1);
}

/// The removal finds its folder as it finds any, and refuses another one's.
#[test]
fn it_is_removed_with_its_folder() {
    let shelf = Shelf::drive();
    let folder = shelf.put("2026/one", &document());
    let id = shelf.row().session_id;
    let roots = std::slice::from_ref(&shelf.root);
    let other = with(json!({ "source_id": "another" }));
    std::fs::write(folder.join("recording.json"), other.to_string()).expect("write");
    assert!(session_folder(&shelf.index, &id, roots).is_err());
    shelf.put("2026/one", &document());
    // While the drive alone has the audio, it would stay there with nothing to name it.
    std::fs::remove_file(folder.join("audio.mp3")).expect("remove");
    assert_eq!(
        session_folder(&shelf.index, &id, roots),
        Err(RemovalRefusal::AudioElsewhere)
    );
    shelf.put("2026/one", &document());
    let found = session_folder(&shelf.index, &id, roots).expect("found");
    assert_eq!(remove(&found).expect("removed").files, 2);
    assert!(!folder.exists());
}
