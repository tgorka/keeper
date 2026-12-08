//! One device id per install (121.4): keeper-settings' `device_id` and
//! keeper-sync's first `device` row, started together on a barrier, end on
//! the same id, and the identity file holds it. Also when an older build left
//! the file empty (a crash between its create and its write).

use std::sync::{Arc, Barrier};
use std::thread;

use keeper_settings::identity::{device_id, IDENTITY_FILE};

fn one_id_per_race(runs: usize, empty_file: bool) {
    for run in 0..runs {
        let dir = tempfile::tempdir().expect("dir");
        let conn = keeper_sync::db::open(dir.path()).expect("sync.db");
        if empty_file {
            std::fs::write(dir.path().join(IDENTITY_FILE), b"").expect("empty file");
        }
        let start = Arc::new(Barrier::new(2));
        let settings = {
            let (start, dir) = (Arc::clone(&start), dir.path().to_owned());
            thread::spawn(move || {
                start.wait();
                device_id(&dir).expect("settings id")
            })
        };
        start.wait();
        let sync_id = keeper_sync::db::device_identity(&conn, "host")
            .expect("sync id")
            .id;
        let settings_id = settings.join().expect("settings thread");
        let file = std::fs::read_to_string(dir.path().join(IDENTITY_FILE)).expect("file");
        assert_eq!(settings_id, sync_id, "run {run}: two ids");
        assert_eq!(file, sync_id, "run {run}: the file holds another id");
        // A later launch reads the same id on both sides.
        assert_eq!(device_id(dir.path()).expect("relaunch"), sync_id);
        assert_eq!(
            keeper_sync::db::device_identity(&conn, "host")
                .expect("relaunch")
                .id,
            sync_id
        );
    }
}

#[test]
fn a_first_launch_race_ends_on_one_id() {
    one_id_per_race(100, false);
}

#[test]
fn recovering_an_empty_identity_file_ends_on_one_id() {
    one_id_per_race(100, true);
}
