//! Recording and transcription tests over a `keeper-files` drive folder.

use std::fs;
use std::slice;

use keeper_files::recordings::PAGE;
use keeper_files_api::roles::{DeviceUse, RECORDINGS};
use keeper_recordings::archive_recordings::open_recordings_archive_db as open_archive_db;
use keeper_recordings::archive_recordings::recordings::rebuild_from_disk;
use keeper_recordings::archive_recordings::recordings_fts::search_recording_vms;
use keeper_recordings::archive_recordings::{
    search_recordings, KnownRoot, RebuildRequest, RecordingFilter,
};
use keeper_recordings::recording::{
    CaptureTarget, ManifestStatus, SegmentEntry, SessionDevices, SessionManifest, SessionMeta,
};
use keeper_recordings::transcription::{wav_bytes, Bank, Naming, SampleSource, VoiceSample};
use tempfile::TempDir;

use crate::files_drives::tests::{device, device_using, wb, World, DRIVE};
use crate::transcribe_ipc::{drive_for_path, execute_plan, voices_drives_of_held};

#[test]
fn s1194_ac4_archive_db_lists_a_session_on_a_second_device_with_default_pins_only() {
    let world = World::new();
    let recorder = device_using(
        &world,
        "ana.1",
        Some(DeviceUse {
            records: true,
            transcribes: true,
        }),
    );
    let viewer = device(&world, "ana.2", true);

    let session_rel = "recordings/2026-12-01 call";
    let session_dir = recorder.path(session_rel);
    let session_id = "01DEVICE000000000000000000-01SESSION00000000000000000";
    let mut manifest = SessionManifest::create_with_meta(
        session_dir.clone(),
        CaptureTarget::audio_only(),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        Some(SessionMeta {
            session_id: Some(session_id.to_owned()),
            title: Some("Design sync".to_owned()),
            ..SessionMeta::default()
        }),
        Some("2026-12-01T10:00:00Z".to_owned()),
    )
    .expect("create session manifest");

    let seg_bytes = vec![3u8; 70_000];
    fs::write(session_dir.join("audio-0000.m4a"), &seg_bytes).expect("write segment");
    manifest.record_segment(SegmentEntry {
        index: 0,
        file: "audio-0000.m4a".to_owned(),
        bytes: seg_bytes.len() as u64,
        track: "audio".to_owned(),
        pts_start: None,
        pts_end: None,
    });
    manifest.set_status(ManifestStatus::Finalized);
    manifest.set_ended_at("2026-12-01T10:15:00Z".to_owned());
    manifest.write().expect("write finalized manifest");

    recorder.pass(&mut wb());
    viewer.follow();

    assert!(
        viewer
            .path("recordings/2026-12-01 call/manifest.json")
            .is_file(),
        "default pins bring manifest.json to the second device"
    );
    assert!(
        !viewer
            .path("recordings/2026-12-01 call/audio-0000.m4a")
            .exists(),
        "default pins leave the segment unpinned on the second device"
    );
    assert!(
        viewer
            .files
            .in_drive(DRIVE, "recordings/2026-12-01 call/audio-0000.m4a")
            .expect("in_drive"),
        "the absent segment is still known to the drive manifest"
    );

    let archive_dir = TempDir::new().expect("archive dir");
    let conn = open_archive_db(archive_dir.path()).expect("open archive.db");
    let recordings_root = keeper_paths::lexical_join(
        &viewer.held.folder,
        viewer.held.roles.get(RECORDINGS).expect("recordings role"),
    )
    .expect("recordings root");
    let profile_id = viewer.held.id();
    let outcome = rebuild_from_disk(
        &conn,
        &RebuildRequest::new(recordings_root, "profile", Some(profile_id.as_str())),
    )
    .expect("rebuild archive.db");
    assert_eq!(
        outcome.written, 1,
        "archive.db must index the session from its synced manifest"
    );
    assert_eq!(outcome.found, vec![session_id.to_owned()]);

    let hits = search_recordings(&conn, &RecordingFilter::default()).expect("list recordings");
    assert_eq!(
        hits.len(),
        1,
        "archive.db must list the session even though its segment is absent"
    );
    assert_eq!(hits[0].session_id, session_id);
    assert_eq!(hits[0].relative_path, "2026-12-01 call");
    assert_eq!(hits[0].root_kind, "profile");
    assert_eq!(hits[0].profile_id.as_deref(), Some(profile_id.as_str()));
    assert_eq!(hits[0].title.as_deref(), Some("Design sync"));
}

/// graph-modules E13 S1: another program puts two folders into the drive, one of
/// them not finished. A second device, which keeps no audio, has one row, with the
/// time and the source of the document.
#[test]
fn a_recording_from_elsewhere_reaches_a_second_device_as_one_row() {
    let world = World::new();
    let laptop = device(&world, "ana.1", false);
    let viewer = device(&world, "ana.2", true);
    let finished = "recordings/2026/2026-10-20 1403 omi";
    let unfinished = "recordings/2026/2026-10-20 1510 omi";
    for folder in [finished, unfinished] {
        fs::create_dir_all(laptop.path(folder)).expect("folder");
        fs::write(laptop.path(folder).join("audio.mp3"), vec![3u8; 70_000]).expect("audio");
    }
    let document = serde_json::json!({
        "schema": "keeper.recording.v1",
        "source": "omi",
        "source_id": "0192f0c4-6b1e-7d2a-9c3b-5e8f1a2b3c4d",
        "revision": 1,
        "audio": "audio.mp3",
        "recorded_at": "2026-10-20T14:03:07.480+02:00",
        "ended_at": "2026-10-20T14:41:55.120+02:00",
        "duration_ms": 2_327_640,
        "time_quality": "good",
        "device": { "name": "Omi", "model": "Omi CV 1" },
        "overlaps": [],
    });
    let written = laptop.path(finished).join("recording.json");
    fs::write(&written, document.to_string()).expect("document");
    laptop.pass(&mut wb());
    viewer.follow();
    assert!(viewer.path(finished).join("recording.json").is_file());
    assert!(!viewer.path(finished).join("audio.mp3").exists());

    let archive_dir = TempDir::new().expect("archive dir");
    let conn = open_archive_db(archive_dir.path()).expect("open archive.db");
    let root = KnownRoot {
        root: viewer.path("recordings"),
        root_kind: "profile".to_owned(),
        profile_id: Some(viewer.held.id()),
    };
    let request = RebuildRequest::new(&root.root, "profile", root.profile_id.as_deref());
    rebuild_from_disk(&conn, &request).expect("rebuild archive.db");
    let listed = search_recording_vms(&conn, &RecordingFilter::default(), &[root])
        .expect("list recordings")
        .rows;
    assert_eq!(listed.len(), 1);
    let heard_ms = 1_792_497_787_480;
    assert_eq!(listed[0].started_ts, Some(heard_ms));
    assert_eq!(listed[0].duration_ms, Some(2_327_640));
    assert_eq!(listed[0].playable_path, None);
    let outside = listed[0].outside.as_ref().expect("from elsewhere");
    assert_eq!((outside.source.as_str(), outside.here), ("omi", false));

    // The stone, which reads the drive's rows, has the same one by the same id.
    let drives = viewer.files.recordings_in_drives(PAGE).expect("read");
    let [row] = &drives[0].recordings[..] else {
        panic!("one recording: {drives:?}");
    };
    assert_eq!(row.session_id.as_ref(), Some(&listed[0].session_id));
    assert_eq!(row.recorded_at.as_deref(), document["recorded_at"].as_str());
    assert_eq!((row.outside.as_ref(), row.here), (Some(outside), false));
}

#[test]
fn s1194_ac5_confirming_a_speaker_writes_the_bank_on_the_pinned_subtree() {
    let world = World::new();
    world.file("70-comms/voices/bank.json", b"{}");

    let transcribing = DeviceUse {
        records: false,
        transcribes: true,
    };
    let plain = device(&world, "ana.1", true);
    let t1 = device_using(&world, "ana.2", Some(transcribing));
    let t2 = device_using(&world, "ana.3", Some(transcribing));

    assert!(
        t1.path("70-comms/voices/bank.json").is_file(),
        "transcribing device pins the voices role subtree"
    );
    assert!(
        !plain.path("70-comms/voices/bank.json").exists(),
        "default-pins device without transcribes does not pin the voices subtree"
    );

    let transcript_path = t1.path("recordings/s1/transcript.json");
    let drive_t1 = drive_for_path(
        voices_drives_of_held(slice::from_ref(&t1.held)),
        &transcript_path,
    )
    .expect("held keeper-files drive with voices role resolves as a voices drive");
    assert_eq!(drive_t1.profile_id, t1.held.id());
    assert_eq!(
        drive_t1.root,
        t1.path("70-comms/voices"),
        "bank root resolves to the drive's voices role subtree"
    );

    let model = "wespeaker";
    let sample = VoiceSample {
        wav: wav_bytes(&[0.1; 1600]),
        embedding: Some(vec![1.0, 0.0, 0.0]),
        source: SampleSource {
            transcript: "recordings/s1/transcript.json".to_owned(),
            start: 1.0,
            end: 4.0,
        },
    };
    let confirmation = Bank::load(&drive_t1.root)
        .plan_confirmation(Naming::New("Ada".to_owned()), Some(sample), model, false)
        .expect("plan speaker confirmation");
    assert!(
        confirmation.left_out.is_empty(),
        "speaker confirmation must not leave out the sample: {:?}",
        confirmation.left_out
    );
    assert!(
        !confirmation.plan.writes.is_empty(),
        "confirming a speaker produces bank writes"
    );

    execute_plan(&drive_t1.root, &confirmation.plan).expect("execute bank plan");
    let person_rel = format!("70-comms/voices/people/{}.json", confirmation.person.id);
    assert!(
        t1.path(&person_rel).is_file(),
        "person file is written under the pinned voices subtree"
    );

    t1.pass(&mut wb());
    t2.follow();
    plain.follow();

    let drive_t2 = drive_for_path(
        voices_drives_of_held(slice::from_ref(&t2.held)),
        &t2.path("recordings/s1/transcript.json"),
    )
    .expect("second transcribing device resolves its held voices drive");
    let bank_t2 = Bank::load(&drive_t2.root);
    let arrived = bank_t2
        .person(&confirmation.person.id)
        .expect("confirmed speaker reaches the second transcribing device's bank");
    assert_eq!(arrived.name, "Ada");
    assert_eq!(
        bank_t2.sample_facts(&confirmation.person.id, model),
        (1, true),
        "clip and embedding reach the second transcribing device's bank"
    );
    assert!(
        !plain.path(&person_rel).exists(),
        "non-transcribing device still does not pin the voices bank"
    );
}
