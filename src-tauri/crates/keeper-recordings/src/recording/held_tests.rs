//! Whoever takes a session into the hand has it alone, or has nothing: tried with a
//! recorder that is a process of its own.

use super::tests::{
    a_session_with_partials, flushed_segment_bytes, fresh_temp_dir, no_folder_is_active,
    test_manifest, MEANWHILE,
};
use super::*;

/// The id that is meant, the claim, the lock and the quiet of the files: a look goes on
/// only where it has all of them, and what it cannot find out is no leave.
#[test]
fn a_look_holds_the_session_it_means_or_nothing() {
    use crate::session_lock::SessionLock;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::{Command, Stdio};
    const ID: &str = "device-session";
    let base = fresh_temp_dir("held");
    let locks = Locks::within(base.join("locks"));
    std::fs::create_dir_all(base.join("locks")).expect("locks");
    let folder = a_session_with_partials(&base);
    let before = || {
        let mut all: Vec<_> = names_in(&folder)
            .expect("listed")
            .into_iter()
            .map(|name| {
                (
                    name.clone(),
                    std::fs::read(folder.join(name)).expect("read"),
                )
            })
            .collect();
        all.sort();
        all
    };
    let untouched = before();
    let look_in = |folder: &Path, outlives: bool| {
        super::finish_unfinished_session(
            folder,
            ID,
            Asked {
                locks: &locks,
                records: &no_folder_is_active,
                outlives,
                device: None,
            },
        )
    };

    // A child has the lock, and the file of it cannot even be opened.
    let at = locks.of(ID).expect("a plain name");
    let lock = SessionLock::take(&at).expect("free");
    let spawn = || Command::new("cat").stdin(Stdio::piped()).spawn();
    let mut recorder = lock.hand_over(spawn).expect("handed over").expect("begun");
    drop(lock);
    assert_eq!(look_in(&folder, false), Unfinished::Live);
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o000)).expect("closed");
    assert_eq!(look_in(&folder, false), Unfinished::Live);
    assert_eq!(before(), untouched);
    drop(recorder.stdin.take());
    recorder.wait().expect("ended");
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600)).expect("opened");

    // While one look holds it, another gets nothing.
    let asked = Asked {
        locks: &locks,
        records: &no_folder_is_active,
        outlives: false,
        device: None,
    };
    let held = HeldSession::open(&folder, Some(ID), &Writer::Ask(asked)).expect("free");
    assert!(matches!(
        SessionLock::take_there(&at),
        crate::session_lock::Taken::Held
    ));
    assert_eq!(look_in(&folder, false), Unfinished::Live);
    drop(held);

    // Somebody moves the folder and puts another session there, between the question
    // and the claim.
    let (moved, there) = (base.join("moved"), folder.clone());
    let aside = moved.clone();
    MEANWHILE.set(Some(Box::new(move || {
        std::fs::rename(&there, &aside).expect("moved");
        let mut other = test_manifest(there.clone());
        other.meta = Some(SessionMeta {
            session_id: Some("another".to_owned()),
            ..SessionMeta::default()
        });
        other.write().expect("another");
        std::fs::write(
            there.join("screen-0000.mov.partial"),
            flushed_segment_bytes(),
        )
        .expect("its partial");
    })));
    assert_eq!(look_in(&folder, false), Unfinished::Missing);
    assert!(folder.join("screen-0000.mov.partial").is_file());
    assert_eq!(
        SessionManifest::load(&folder).expect("manifest").status,
        ManifestStatus::Recording
    );

    // One without a lock, where its recorder may outlive keeper: not before its files
    // are quiet.
    std::fs::remove_file(&at).expect("an older keeper made none");
    assert_eq!(look_in(&moved, true), Unfinished::Live);
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(601);
    for name in [
        "screen-0000.mov",
        "screen-0001.mov.partial",
        "screen-0002.mov.partial",
    ] {
        let file = std::fs::File::options().append(true).open(moved.join(name));
        file.expect("there").set_modified(long_ago).expect("aged");
    }
    assert_eq!(look_in(&moved, true), Unfinished::Finished);

    // One that says itself that it has none is waited for everywhere.
    let mut other = SessionManifest::load(&folder).expect("manifest");
    other.meta = Some(SessionMeta {
        session_id: Some(ID.to_owned()),
        unlocked: true,
        ..SessionMeta::default()
    });
    other.write().expect("written");
    assert_eq!(look_in(&folder, false), Unfinished::Live);
    let _ = std::fs::remove_dir_all(&base);
}

/// The Mac records into the drive, and its manifest is here before any sound of it. No lock
/// of it is here either, and nothing changes: to this machine it looks forgotten.
#[test]
fn a_session_that_another_machine_records_is_left_to_it() {
    let base = tempfile::tempdir().expect("place");
    let made_by = |device: &str, name: &str| {
        let mut manifest = SessionManifest::create(
            base.path().join(name),
            CaptureTarget::audio_only(),
            SessionDevices {
                system_audio: true,
                microphone: true,
                camera: false,
            },
        )
        .expect("session folder");
        manifest.meta = Some(SessionMeta {
            session_id: Some(format!("{device}-01JZZZZZZZZZZZZZZZZZZZZZZZ")),
            ..SessionMeta::default()
        });
        manifest.write().expect("written");
        manifest.folder().to_path_buf()
    };
    let (mine, theirs) = (made_by("HERE", "mine"), made_by("MAC", "theirs"));
    let before = std::fs::read(theirs.join("manifest.json")).expect("read");
    for outlives in [false, true] {
        let asked = Asked {
            locks: &Locks::within(base.path().join("locks")),
            records: &|_| false,
            outlives,
            device: Some("HERE"),
        };
        let found = recover_orphaned_sessions(base.path(), asked);
        assert!(!found.finished.contains(&theirs));
        assert!(found.live.is_empty() && found.hindered.is_empty());
        assert_eq!(
            std::fs::read(theirs.join("manifest.json")).expect("read"),
            before
        );
    }
    let mine = SessionManifest::load(&mine).expect("manifest");
    assert_ne!(
        mine.status,
        ManifestStatus::Recording,
        "its own is finished"
    );
}
