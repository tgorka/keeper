//! One device id when separate processes claim the identity file at once
//! (121.4): the claim's lock is a cross-process lock, not a thread lock. The
//! test re-runs its own binary as the claimants.

use std::path::Path;
use std::process::{Command, Stdio};

use keeper_paths::identity::{claim_device_id, read_device_id, DEVICE_ID_FILE};

const CHILD_DIR: &str = "KEEPER_PATHS_IDENTITY_CHILD_DIR";
const CHILD_ID: &str = "KEEPER_PATHS_IDENTITY_CHILD_ID";
const CHILD_TEST: &str = "identity_processes::a_claimant_process";
const PROCESSES: usize = 8;
const RUNS: usize = 10;

/// The claimant: a no-op unless the parent started it with a directory.
#[test]
fn a_claimant_process() {
    let (Ok(dir), Ok(candidate)) = (std::env::var(CHILD_DIR), std::env::var(CHILD_ID)) else {
        return;
    };
    let id = claim_device_id(Path::new(&dir), &candidate)
        .expect("claim")
        .id;
    println!("claimed={id}");
}

fn claimed_ids(dir: &Path) -> Vec<String> {
    let exe = std::env::current_exe().expect("test binary");
    let children: Vec<_> = (0..PROCESSES)
        .map(|n| {
            Command::new(&exe)
                .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads=1"])
                .env(CHILD_DIR, dir)
                .env(CHILD_ID, format!("01CANDIDATE{n}"))
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn claimant")
        })
        .collect();
    children
        .into_iter()
        .map(|child| {
            let out = child.wait_with_output().expect("claimant");
            assert!(out.status.success(), "a claimant failed");
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|line| {
                    line.split_once("claimed=")
                        .map(|(_, id)| id.trim().to_owned())
                })
                .expect("a claimant printed no id")
        })
        .collect()
}

fn one_id_across_processes(empty_file: bool) {
    for run in 0..RUNS {
        let dir = tempfile::tempdir().expect("dir");
        if empty_file {
            std::fs::write(dir.path().join(DEVICE_ID_FILE), b"").expect("empty file");
        }
        let ids = claimed_ids(dir.path());
        assert!(
            ids.iter().all(|id| *id == ids[0]),
            "run {run}: several ids {ids:?}"
        );
        assert_eq!(
            read_device_id(dir.path()).expect("read"),
            Some(ids[0].clone()),
            "run {run}: the file holds another id"
        );
    }
}

#[test]
fn separate_processes_claiming_at_once_end_on_one_id() {
    one_id_across_processes(false);
}

#[test]
fn separate_processes_recovering_an_empty_file_end_on_one_id() {
    one_id_across_processes(true);
}
