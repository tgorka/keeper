//! What the key costs, on demand and in an optimised build:
//!
//! `cargo nextest run --release -p keeperd --test closed_stores --run-ignored only -E 'test(measure::)' --no-capture`
//!
//! Plain and closed in turns, each in a process of its own.

use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;

use super::stores::{entry, open_replica, say, text, Failure, Home, DB};
use super::{Told, World};

/// Folders of this many files each, so 20,000 in all.
const FOLDERS: u32 = 250;
const FILES: u32 = 80;

fn folder(n: u32) -> u32 {
    100 + n
}

/// A drive of 20,000 files, and what is searched.
pub fn grow(home: &Home) -> Result<(), Failure> {
    let replica = open_replica(home)?;
    replica.mutate(vec![entry(1, 1, "tg", "dir", None)])?;
    for n in 0..FOLDERS {
        let mut rows = vec![entry(folder(n), 1, &format!("folder {n}"), "dir", None)];
        rows.extend((0..FILES).map(|m| {
            let id = 1_000 + n * FILES + m;
            entry(
                id,
                folder(n),
                &format!("note {id}.md"),
                "file",
                Some(&text(id)),
            )
        }));
        replica.mutate(rows)?;
    }
    replica.close();
    replica.join();
    Ok(())
}

fn middle(mut times: Vec<Duration>) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1e6
}

fn timed<T>(
    times: usize,
    mut work: impl FnMut(usize) -> Result<T, Failure>,
) -> Result<f64, Failure> {
    let mut took = Vec::with_capacity(times);
    for n in 0..times {
        let began = Instant::now();
        work(n)?;
        took.push(began.elapsed());
    }
    Ok(middle(took))
}

/// Microseconds, the median of many.
pub fn time(home: &Home) -> Result<(), Failure> {
    let began = Instant::now();
    let replica = open_replica(home)?;
    let open_replica = began.elapsed().as_secs_f64() * 1e6;
    let list = "SELECT id, name, kind, size, mtime_ms FROM files_entries \
                WHERE domain = ?1 AND parent_id = ?2 AND lifecycle = 'live' ORDER BY name_fold";
    let folder = timed(500, |n| {
        let place = u32::try_from(n).unwrap_or(0) % FOLDERS;
        let rows = replica.query(
            list,
            &[json!(DB), json!(format!("01JF{:022}", folder(place)))],
        )?;
        match rows.len() == FILES as usize {
            true => Ok(()),
            false => Err(format!("{} rows", rows.len()).into()),
        }
    })?;
    let words = "SELECT count(*) AS n FROM files_entries WHERE name LIKE ?1";
    let scan = timed(50, |n| {
        Ok(replica.query(words, &[json!(format!("%{n}9.md"))])?)
    })?;
    // A setting is read over a connection of its own.
    let setting = timed(2_000, |_| {
        Ok(keeper_core::registry::get_setting(
            &home.data,
            "wire.enabled",
        )?)
    })?;
    let draft = timed(300, |n| {
        let room = format!("!m{n}:x");
        Ok(keeper_core::registry::set_draft(
            &home.data,
            "a",
            &room,
            "a few words",
            1,
        )?)
    })?;
    let search = super::stores::time_search(home, &replica)?;
    say(
        &json!({"open the replica": open_replica, "a folder of 80": folder,
        "a scan of 20,000 names": scan, "a setting (one connection)": setting,
        "a draft (one connection)": draft, "a search": search})
        .to_string(),
    );
    replica.close();
    replica.join();
    Ok(())
}

/// The peak of this process's memory in KiB, as Linux counts it.
fn peak() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.trim().strip_suffix(" kB")?.trim().parse().ok())
        .unwrap_or(-1)
}

/// One database of 200 MB vacuumed, with SQLite's temporary data in `store`.
pub fn vacuum(home: &Home, store: &str) -> Result<(), Failure> {
    let path = home.data.join("large.db");
    let db = Connection::open(&path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    let there: i64 = db.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
    if there == 0 {
        // 1900 bytes leaves room for two rows on a 4096-byte page even with
        // SQLCipher 4's 80-byte reserve, so plain and closed weigh the same.
        db.execute_batch(
            "CREATE TABLE t (n INTEGER PRIMARY KEY, body BLOB);
             WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 100000)
             INSERT INTO t SELECT n, randomblob(1900) FROM c;",
        )?;
    }
    let db_mb = std::fs::metadata(&path).map_or(0, |m| m.len()) / (1024 * 1024);
    let before = peak();
    if store != "as it is" {
        db.pragma_update(None, "temp_store", store)?;
    }
    let began = Instant::now();
    db.execute_batch("PRAGMA secure_delete = ON; VACUUM;")?;
    say(
        &json!({"temp_store": store, "db, MB": db_mb, "seconds": began.elapsed().as_secs_f64(),
        "peak before, MB": before / 1024, "peak after, MB": peak() / 1024})
        .to_string(),
    );
    Ok(())
}

fn figures(said: Vec<String>) -> String {
    said.into_iter()
        .filter(|line| line.starts_with('{'))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
#[ignore = "a measurement, on demand"]
fn speed() {
    let (plain, closed) = (World::new(), World::new());
    for round in 0..5 {
        for (name, world, first, told) in [
            ("plain ", &plain, Told::Never, Told::Never),
            ("closed", &closed, Told::First, Told::Open),
        ] {
            if round == 0 {
                let began = Instant::now();
                world.run("fill", first);
                println!("{name} first start and filling: {:?}", began.elapsed());
                world.run("grow", told);
            }
            println!("{name} {}", figures(world.run("time", told)));
        }
    }
}

/// Fifteen new databases, no rows but what keeper puts there itself.
#[test]
#[ignore = "a measurement, on demand"]
fn first_start() {
    for _ in 0..5 {
        for (name, told) in [("plain ", Told::Never), ("closed", Told::First)] {
            let world = World::new();
            println!("{name} {}", figures(world.run("begin", told)));
        }
    }
}

#[test]
#[ignore = "a measurement, on demand"]
fn memory_of_a_vacuum() {
    for (name, first, told) in [
        ("plain ", Told::Never, Told::Never),
        // It has no core database, so each process begins anew.
        ("closed", Told::First, Told::First),
    ] {
        let world = World::new();
        world.run("vacuum as it is", first);
        for store in ["FILE", "as it is"] {
            if name == "closed" && store == "FILE" {
                continue;
            }
            println!(
                "{name} {}",
                figures(world.run(&format!("vacuum {store}"), told))
            );
        }
    }
}
