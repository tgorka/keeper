//! After a stop of the system one copy of a domain does not open: until it does, nothing that
//! lies beside it is touched, and then its files are looked at as those of any drive.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_files::after_stop::HeldWhy;
use keeper_files::Target;
use keeper_hq_client::databases;
use serde_json::json;

use crate::ports::open_files_here;
use crate::test_support::{holding_tgdrive_routed, keeperd_over, Discovers, TEST_SERVER};
use crate::tests_search::{entry, Paper, World, DB};
use crate::tests_window::{attach, call, report};

const ZEROED: Paper = ("file3", "root1", "zeroed.md", "Of this its length is left.");
const GONE: Paper = ("file4", "root1", "gone.md", "Of this nothing is left.");
const TYPED: &[u8] = b"typed before the power went, and in the cache alone";

/// How the run of the system before this one ended.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ended {
    /// The power went.
    Cut,
    /// In order.
    Whole,
    /// With a keeper that says nothing of it: this one starts for the first time.
    Older,
}

/// Every file below `dir`, less the lock files, by its path.
fn all_in(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let (mut found, mut left) = (BTreeMap::new(), vec![dir.to_path_buf()]);
    while let Some(at) = left.pop() {
        for item in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let path = item.path();
            match path.is_dir() {
                true => left.push(path),
                false if path.extension().is_some_and(|end| end == "lock") => {}
                false => {
                    let name = path.strip_prefix(dir).unwrap().display().to_string();
                    found.insert(name, std::fs::read(path).unwrap());
                }
            }
        }
    }
    found
}

async fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        if Instant::now() > until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

fn rows(store: &Path, query: &str) -> Vec<String> {
    let store = rusqlite::Connection::open(store).expect("the files store");
    let mut found = store.prepare(query).expect("reads");
    let rows = found.query_map([], |row| row.get(0)).expect("rows");
    rows.map(|row| row.expect("a row")).collect()
}

fn half(copy: &Path) {
    let bytes = std::fs::read(copy).unwrap();
    std::fs::write(copy, &bytes[..bytes.len() / 2 / 4096 * 4096]).unwrap();
}

fn empty(copy: &Path) {
    std::fs::write(copy, b"").unwrap();
}

fn gone(copy: &Path) {
    std::fs::remove_file(copy).unwrap();
}

/// The power went, and what the disk has of the copy is a half, nothing, or its `-wal` alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_cut_nothing_beside_a_copy_that_does_not_open_is_touched_until_it_does() {
    until_it_opens(Ended::Cut, &[(half, false), (empty, true), (gone, true)]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_an_orderly_end_nothing_beside_a_copy_that_does_not_open_is_touched_until_it_does() {
    until_it_opens(Ended::Whole, &[(half, false), (gone, true)]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_an_update_nothing_beside_a_copy_that_does_not_open_is_touched_until_it_does() {
    until_it_opens(Ended::Older, &[(half, false), (gone, true)]).await;
}

/// One way a copy fails to open, paired with whether a `-wal` stays beside it.
type Damage = (fn(&Path), bool);

/// The system `ended`, and but for an orderly end that took one file's text and another file with
/// it; the copy has one of the `damages`, with its `-wal` still there or not. While it does not
/// open, the save that waits, its bytes and every file in the folder stay as they are, nothing is
/// to check, and nobody can choose anything. Once it is whole again the look goes over them.
async fn until_it_opens(ended: Ended, damages: &[Damage]) {
    let wal = |copy: &Path| format!("{}-wal", copy.display());
    for &(damage, leaves_a_wal) in damages {
        let what = format!("{ended:?}, a -wal: {leaves_a_wal}");
        let more = [ZEROED, GONE]
            .map(|(id, parent, name, text)| (entry(id, parent, name, Some(text)), text));
        let world = World::with(&more).await;
        let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER);
        let server = server.unwrap().unwrap();
        let (dir, folder) = (world.dir.path(), world.dir.path().join("tg"));
        let state = databases::files_state(dir, &server, DB, "ana");
        let (store, queue) = (state.join("files.sqlite"), state.join("files-queue.json"));
        let seen = || {
            rows(
                &store,
                "SELECT path || content_id || mtime_ns FROM seen ORDER BY path",
            )
        };
        assert!(eventually(|| seen().len() == 4).await, "{what}");

        let files = open_files_here(&world.hq, DB).expect("opens");
        let body = files.stage_bytes(TYPED).expect("staged");
        let typed = Target::Path {
            drive: "tg".to_owned(),
            path: "typed.md".to_owned(),
        };
        files.put(&body, &typed, &mut |_| {}).expect("it waits");
        drop(files);
        drop(world.keeperd.stop().await);

        // The next run of the system.
        let ends = rows(&store, "SELECT value FROM meta WHERE key = 'ended_whole'");
        assert_eq!(ends.len(), 1, "keeperd ended in order: {what}");
        let run = rusqlite::Connection::open(&store).unwrap();
        run.execute_batch(match ended {
            Ended::Cut => {
                "UPDATE meta SET value = 'earlier' WHERE key = 'run'; \
                 DELETE FROM meta WHERE key = 'ended_whole';"
            }
            Ended::Whole => "UPDATE meta SET value = 'earlier' WHERE key = 'run';",
            Ended::Older => {
                "DELETE FROM meta WHERE key IN ('run', 'ended_whole'); PRAGMA user_version = 2;"
            }
        })
        .unwrap();
        drop(run);
        if ended != Ended::Whole {
            std::fs::write(folder.join("zeroed.md"), vec![0; ZEROED.3.len()]).unwrap();
            std::fs::remove_file(folder.join("gone.md")).unwrap();
        }
        let beside = || {
            let cached = all_in(&state.join("cache"));
            (
                all_in(&folder),
                cached,
                std::fs::read(&queue).unwrap(),
                seen(),
            )
        };
        let before = beside();
        assert!(before.1.values().any(|bytes| bytes == TYPED), "{what}");

        let (whole, copy) = (Arc::new(Mutex::new(Vec::new())), Mutex::new(None));
        let damaged = |at: &Path| {
            *whole.lock().unwrap() = std::fs::read(at).unwrap();
            damage(at);
            if leaves_a_wal {
                std::fs::write(wal(at), "commits").unwrap();
            }
            *copy.lock().unwrap() = Some(at.to_path_buf());
        };
        let hq = holding_tgdrive_routed(dir, damaged, Discovers::of_beside(DB, "team")).await;
        let keeperd = keeperd_over(dir, Arc::clone(&hq), &[]).await;
        let window = attach(&keeperd, report()).await;
        for _ in 0..4 {
            assert!(hq.unopened(DB).is_some(), "{what}");
            let overview = call(&window, "files_sync_overview", json!({})).await;
            let overview = overview.expect("it is told");
            let domains = overview["domains"].as_array().expect("domains");
            let domain = domains.iter().find(|domain| domain["domain"] == DB);
            let domain = domain.expect("listed");
            let error = domain["error"].as_str().expect("why");
            assert!(
                error.ends_with("1 save of a file waits beside it."),
                "{error}"
            );
            assert_eq!(domain["drives"], json!([]), "no card, so nothing to check");
            for choice in ["mine", "theirs"] {
                let all = json!({"domain": DB, "drive": "tg", "path": null, "choice": choice, "token": null});
                let chosen = call(&window, "files_held_choose", all).await;
                assert!(chosen.is_err(), "{what}: {chosen:?}");
            }
            keeperd.drives().wake(DB);
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        assert_eq!(beside(), before, "{what}");
        assert_eq!(rows(&store, "SELECT path FROM held"), [""; 0], "{what}");

        // Somebody puts the whole copy back, and keeper opens it by itself.
        let copy = copy.lock().unwrap().take().expect("a copy");
        let _ = std::fs::remove_file(wal(&copy));
        std::fs::write(&copy, whole.lock().unwrap().as_slice()).unwrap();
        let opens = || hq.unopened(DB).is_none() && hq.domain_link(DB).is_some();
        assert!(eventually(opens).await, "{what}");
        let held = || {
            let files = open_files_here(&hq, DB).ok()?;
            let held = files.held_files("tg").ok()?;
            let lines = held.map(|held| held.lines).unwrap_or_default();
            let of = lines.into_iter().map(|line| (line.path, line.why));
            Some(of.collect::<Vec<_>>())
        };
        let wanted = match ended {
            Ended::Whole => Vec::new(),
            _ => vec![
                ("zeroed.md".to_owned(), HeldWhy::Differs),
                ("gone.md".to_owned(), HeldWhy::Missing),
            ],
        };
        let is_so = || {
            held().is_some_and(|held| {
                held.len() == wanted.len() && wanted.iter().all(|one| held.contains(one))
            })
        };
        assert!(eventually(is_so).await, "{what}: {:?}", held());
        for _ in 0..3 {
            keeperd.drives().wake(DB);
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        assert!(is_so(), "{what}: {:?}", held());
        let after = beside();
        assert_eq!((&after.0, &after.1), (&before.0, &before.1), "{what}");
        let waits = open_files_here(&hq, DB)
            .expect("opens")
            .pending()
            .expect("reads");
        assert_eq!(waits.len(), 1, "the save alone, and no deletion: {what}");
        assert_eq!(after.2, before.2, "{what}");
        drop(window);
        drop(keeperd.stop().await);
    }
}
