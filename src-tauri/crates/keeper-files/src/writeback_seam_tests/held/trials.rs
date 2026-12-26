//! What a reviewer tried, who had not written any of it: ways for something to leave, to be
//! lost, or to be held without a word after the system stopped.

use super::*;

#[test]
fn old_name() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.sql("DELETE FROM seen; DELETE FROM materialized;");
    replace_on_server(&h.world, &id, b"v2");
    h.world
        .server
        .move_entry("owner", &id, &h.world.root, "b.md");
    h.stop();
    h.passes(4);
    assert_eq!(h.sent(), Vec::new());
}

#[test]
fn mine_with_metadata_intact() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    let file = fs::File::options()
        .write(true)
        .open(h.path("a.md"))
        .unwrap();
    let time = file.metadata().unwrap().modified().unwrap();
    fs::write(h.path("a.md"), vec![0; WHOLE.len()]).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    h.stop();
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    assert_eq!(h.choose(None, HeldChoice::Mine), 1);
    h.passes(5);
    assert_eq!(
        h.on_the_drive(&id),
        Some(cid(&vec![0; WHOLE.len()])),
        "{:?}, {:?}",
        h.lines(),
        h.sent()
    );
}

#[test]
fn change_after_offline_new() {
    let mut h = Here::new(false);
    h.offline(true);
    fs::write(h.path("a.md"), WHOLE).unwrap();
    h.passes(3);
    assert!(!h.dev.files.pending().unwrap().is_empty());
    h.cut("a.md", Left::Half);
    h.passes(3);
    h.offline(false);
    h.passes(4);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn change_after_offline_replace() {
    let mut h = Here::new(false);
    let id = h.file("a.md", b"old");
    h.offline(true);
    fs::write(h.path("a.md"), WHOLE).unwrap();
    h.passes(3);
    assert!(!h.dev.files.pending().unwrap().is_empty());
    h.cut("a.md", Left::Half);
    h.passes(3);
    h.offline(false);
    h.passes(4);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "{:?} {:?} {:?}",
        h.sent(),
        h.lines(),
        h.on_the_drive(&id)
    );
}

#[test]
fn restore_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    delete_on_server(&h.world, &id);
    h.passes(3);
    assert!(h.read("a.md").is_none());
    fs::write(h.path("a.md"), WHOLE).unwrap();
    fs::set_permissions(h.path("a.md"), fs::Permissions::from_mode(0o000)).unwrap();
    h.stop();
    h.passes(2);
    fs::set_permissions(h.path("a.md"), fs::Permissions::from_mode(0o600)).unwrap();
    h.passes(4);
    assert_eq!(h.sent(), Vec::new(), "{:?}", h.lines());
}

#[test]
fn held_folder_local_rename() {
    let mut h = Here::new(false);
    h.file_in("one", "a.md", WHOLE);
    h.passes(2);
    h.cut("one/a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["one/a.md"]);
    fs::rename(h.path("one"), h.path("two")).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn missing_stale_replica() {
    let mut h = Here::new(false);
    let stale = device(&h.world, TempDir::new().unwrap().path());
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    h.dev._replica = stale._replica;
    h.offline(true);
    h.cut("a.md", Left::Nothing);
    assert!(h.dev.files.entry(&id).unwrap().is_none());
    h.dev.files.write_back(&mut h.wb).unwrap();
    h.offline(false);
    h.passes(4);
    assert!(h.world.live(&id), "{:?} {:?}", h.sent(), h.lines());
}

#[test]
fn hold_pending_never_on_server() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    h.offline(true);
    fs::write(h.path("a.md"), b"version only I have").unwrap();
    h.passes(3);
    assert!(!h.dev.files.pending().unwrap().is_empty());
    fs::copy(h.path("a.md"), h.path("save.md")).unwrap();
    fs::write(h.path("a.md"), b"version two").unwrap();
    // Leave the backup outside the drive until just before the cut.
    let tmp = TempDir::new().unwrap();
    fs::rename(h.path("save.md"), tmp.path().join("save.md")).unwrap();
    h.passes(3);
    fs::rename(tmp.path().join("save.md"), h.path("save.md")).unwrap();
    h.stop();
    h.offline(false);
    h.passes(3);
    h.choose(None, HeldChoice::Theirs);
    h.passes(4);
    assert!(
        h.files()
            .iter()
            .any(|(_, contents)| contents == b"version only I have")
            || live_with(&h.world, b"version only I have") > 0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn unreadable_known() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    fs::set_permissions(h.path("a.md"), fs::Permissions::from_mode(0o000)).unwrap();
    let report = h.pass();
    assert!(
        !h.lines().is_empty() || report.drives.iter().any(|d| !d.problems.is_empty()),
        "no hint {:?}",
        h.lines()
    );
}

#[test]
fn held_rename_one() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    fs::rename(h.path("a.md"), h.path("b.md")).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn reused_name_collision() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    delete_on_server(&h.world, &id);
    let new = h.world.file("a.md", b"the new one");
    h.passes(3);
    h.choose(None, HeldChoice::Theirs);
    h.passes(4);
    assert!(h.world.live(&new), "{:?} {:?}", h.sent(), h.lines());
    assert!(
        h.files()
            .iter()
            .any(|(_, contents)| contents == &WHOLE[..WHOLE.len() / 2])
            || live_with(&h.world, &WHOLE[..WHOLE.len() / 2]) > 0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn empty_missing_stale_replica() {
    let mut h = Here::new(false);
    let stale = device(&h.world, TempDir::new().unwrap().path());
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    h.dev._replica = stale._replica;
    h.offline(true);
    h.cut("a.md", Left::Empty);
    assert!(h.dev.files.entry(&id).unwrap().is_none());
    h.dev.files.write_back(&mut h.wb).unwrap();
    h.offline(false);
    h.passes(4);
    assert!(h.world.live(&id), "{:?} {:?}", h.sent(), h.lines());
}

#[test]
fn theirs_no_space() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    h.space.store(0, Ordering::SeqCst);
    assert_eq!(h.choose(None, HeldChoice::Theirs), 1);
    h.passes(3);
    let after = h.lines();
    h.space.store(u64::MAX, Ordering::SeqCst);
    h.passes(5);
    assert_eq!(
        h.read("a.md").as_deref(),
        Some(WHOLE),
        "{after:?} {:?} {:?} {:?}",
        h.lines(),
        h.files(),
        h.sent()
    );
}

#[test]
fn theirs_reader() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.world.server.set_role("ana", Role::Reader);
    h.dev._replica = FilesReplica::new(Arc::clone(&h.world.server), "ana", "ana.1", Role::Reader);
    for unit in crate::units(DOMAIN, "ana", "ana.1") {
        h.dev._replica.subscribe(unit).unwrap();
    }
    h.dev._replica.pull();
    h.restart();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    assert_eq!(h.choose(None, HeldChoice::Theirs), 1);
    h.passes(5);
    // They may not send a copy: the line stays, and says what they can do.
    let lines = h.lines();
    assert_eq!((lines.len(), lines[0].why), (1, HeldWhy::Copy));
    assert!(lines[0].sentence.contains("move it out of this folder"));
    fs::rename(h.path("a.md"), h.dev._state.path().join("a.md")).unwrap();
    h.passes(3);
    assert_eq!(
        (h.read("a.md").as_deref(), h.lines()),
        (Some(WHOLE), Vec::new())
    );
}

#[test]
fn version_with_concurrent_save() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.choose(None, HeldChoice::Theirs), 1);
    let a = h.path("a.md");
    h.dev.files.seam.place_read = Some(once(move |_| save_by_rename(&a, b"I saved this just now")));
    h.passes(5);
    assert!(
        h.files()
            .iter()
            .any(|(_, contents)| contents == b"I saved this just now")
            || live_with(&h.world, b"I saved this just now") > 0,
        "{:?} {:?} {:?}",
        h.files(),
        h.sent(),
        h.lines()
    );
}

#[test]
fn look_no_progress() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    let slow = AtomicBool::new(false);
    h.dev._replica.listen(move |_, _| {
        if !slow.swap(true, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5100));
        }
        Ok(())
    });
    let _ = h.dev.files.look_after_a_stop().unwrap();
    assert_eq!(
        h.to_check(),
        ["a.md"],
        "unsure: {:?}",
        h.dev.files.local.unsure(DRIVE)
    );
}

#[test]
fn rowless_torn_after_move() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    h.world
        .server
        .move_entry("owner", &id, &h.world.root, "b.md");
    h.passes(2);
    assert_eq!(h.read("b.md").as_deref(), Some(WHOLE));
    fs::rename(h.path("b.md"), h.path("a.md")).unwrap();
    h.cut("a.md", Left::Half);
    h.passes(4);
    assert!(h.sent().is_empty(), "{:?} {:?}", h.sent(), h.lines());
}

#[test]
fn absent_volume_on_quit() {
    for bare in [true, false] {
        let mut h = Here::new(false);
        let id = h.file("a.md", WHOLE);
        h.passes(2);
        let aside = TempDir::new().unwrap();
        let away = aside.path().join("offline");
        fs::rename(h.folder.path(), &away).unwrap();
        if bare {
            fs::create_dir(h.folder.path()).unwrap();
        }
        h.dev.files.end_whole(Duration::from_secs(30));
        if bare {
            fs::remove_dir(h.folder.path()).unwrap();
        }
        fs::remove_file(away.join("a.md")).unwrap();
        fs::rename(&away, h.folder.path()).unwrap();
        h.stop();
        h.passes(3);
        assert!(
            h.world.live(&id),
            "bare {bare} {:?} {:?}",
            h.sent(),
            h.lines()
        );
    }
}

#[test]
fn second_cut_before_initial_walk() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    replace_on_server(&h.world, &id, b"newer");
    h.fetch("a.md");
    h.world
        .server
        .move_entry("owner", &id, &h.world.root, "b.md");
    h.passes(2);
    assert_eq!(h.read("b.md").as_deref(), Some(&b"newer"[..]));
    fs::remove_file(h.path("b.md")).unwrap();
    fs::write(h.path("a.md"), WHOLE).unwrap();
    h.stop();
    // Start and quit before performing any write-back.
    h.dev.files.end_whole(Duration::from_secs(30));
    h.stop();
    h.passes(4);
    assert_eq!(h.sent(), Vec::new(), "{:?}", h.lines());
}

#[test]
fn first_look_direct_proposal() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    assert!(h
        .dev
        .files
        .put(&h.path("a.md"), &at("a.md"), &mut |_| {})
        .is_err());
    assert!(h
        .dev
        .files
        .operation(&Change::Put {
            file: h.path("a.md"),
            target: at("a.md")
        })
        .is_err());
}

#[test]
fn cli_first_look_lost_row() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.sql("DELETE FROM seen; DELETE FROM materialized;");
    h.cut("a.md", Left::Half);
    h.dev.files.on_round().unwrap();
    assert!(
        h.dev
            .files
            .put(&h.path("a.md"), &at("a.md"), &mut |_| {})
            .is_err(),
        "{:?}",
        h.sent()
    );
}

#[test]
fn removing_folder_loses_file() {
    let mut h = Here::new(false);
    fs::create_dir(h.path("extra")).unwrap();
    h.stop();
    h.passes(2);
    assert_eq!(h.to_check(), ["extra"]);
    fs::rename(h.path("extra"), h.path("previous")).unwrap();
    fs::create_dir(h.path("extra")).unwrap();
    fs::write(h.path("extra/.keeper.plan.tmp.md"), WHOLE).unwrap();
    h.choose(Some("extra"), HeldChoice::Theirs);
    assert_eq!(h.read("extra/.keeper.plan.tmp.md").as_deref(), Some(WHOLE));
}

#[test]
fn recovered_cut_with_missing_marker_on_phone() {
    let mut h = Here::new(true);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    let keeper = h.path(keeper_folder::volume::MARKER_DIR);
    fs::remove_dir_all(keeper).unwrap();
    h.dev.files.set_folder(DRIVE, h.folder.path()).unwrap();
    h.passes(5);
    assert!(
        h.sent().is_empty(),
        "{:?} {:?} {:?}",
        h.sent(),
        h.lines(),
        h.on_the_drive(&id)
    );
}

#[test]
fn held_while_offline_fails_fetch() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.cut("a.md", Left::Nothing);
    h.offline(true);
    h.passes(2);
    fs::write(h.path("a.md"), b"my version").unwrap();
    h.passes(3);
    h.offline(false);
    h.passes(4);
    assert_eq!(
        h.on_the_drive(&id),
        Some(cid(b"my version")),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn held_two_lookers() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Empty);
    h.passes(2);
    assert_eq!(h.back(), ["a.md"]);
    h.cut("a.md", Left::Nothing);
    let second = h.opened();
    second.write_back(&mut wb()).unwrap();
    h.passes(3);
    assert!(h.sent().is_empty(), "{:?} {:?}", h.sent(), h.lines());
}

#[test]
#[ignore = "measures"]
fn scale_100k_rows_only() {
    let h = Here::new(false);
    h.file("template.md", WHOLE);
    let path = h.dev._state.path().join("files.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    let triggers: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type='trigger'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for name in triggers {
        conn.execute_batch(&format!("DROP TRIGGER {name}")).unwrap();
    }
    conn.execute_batch("BEGIN;
        DROP TABLE held; DROP TABLE unsure; DROP TABLE unwalked;
        DELETE FROM meta WHERE key IN ('run','ended_whole');
        PRAGMA user_version=2;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<99999)
        INSERT INTO seen SELECT server,domain,printf('%026d',i),drive,printf('report-%06d.md',i),content_id,size_bytes,mtime_ns,inode FROM n CROSS JOIN (SELECT * FROM seen WHERE path='template.md') AS s;
        INSERT INTO materialized SELECT server,domain,entry_id,drive,content_id,'rev',1,1,1,0,0,NULL,size_bytes,NULL,NULL FROM seen WHERE path<>'template.md';
        COMMIT; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    drop(conn);
    let start = std::time::Instant::now();
    let store = crate::local::store::LocalStore::open(&path, "http://stand-in", DOMAIN).unwrap();
    let migration = start.elapsed();
    let start = std::time::Instant::now();
    assert_eq!(store.unsure(DRIVE).unwrap().len(), 100000);
    let read = start.elapsed();
    let start = std::time::Instant::now();
    let _ = h.dev.files.look_after_a_stop().unwrap();
    let look = start.elapsed();
    println!("100k SQLite rows, 1 real file and 99999 absent paths with no replica entry. Upgrade and first open {migration:?}, read unsure {read:?}, one look {look:?}, {} remain.\n",store.unsure(DRIVE).unwrap().len());
}

#[test]
fn clean_editor_settle_move_delete() {
    let mut h = Here::new(false);
    let id = h.file("note.md", WHOLE);
    let moved = h.file("old.md", b"move");
    let gone = h.file("gone.md", b"delete");
    h.passes(2);
    h.dev.files.end_whole(Duration::from_secs(30));
    h.stop();
    assert!(h.dev.files.local.unsure(DRIVE).unwrap().is_empty());
    let new = b"editor save";
    crate::editor::wrote(h.folder.path(), "note.md", WHOLE, new);
    save_by_rename(&h.path("note.md"), new);
    fs::rename(h.path("old.md"), h.path("new.md")).unwrap();
    fs::remove_file(h.path("gone.md")).unwrap();
    let first = h.dev.files.write_back(&mut h.wb).unwrap();
    assert!(first
        .drive(DRIVE)
        .unwrap()
        .settling
        .iter()
        .any(|p| p == "note.md"));
    h.clock.fetch_add(4999, Ordering::SeqCst);
    h.dev.files.write_back(&mut h.wb).unwrap();
    assert_eq!(h.on_the_drive(&id), Some(cid(WHOLE)));
    h.clock.fetch_add(1, Ordering::SeqCst);
    h.dev.files.write_back(&mut h.wb).unwrap();
    assert_eq!(h.on_the_drive(&id), Some(cid(new)));
    h.passes(2);
    assert_eq!(h.world.server.entry(&moved).unwrap().name, "new.md");
    assert!(!h.world.live(&gone));
    assert!(h.lines().is_empty());
}

#[test]
fn case_only_rollback() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    h.world
        .server
        .move_entry("owner", &id, &h.world.root, "A.md");
    replace_on_server(&h.world, &id, b"version two");
    h.passes(2);
    h.fetch("A.md");
    assert_eq!(h.read("A.md").as_deref(), Some(&b"version two"[..]));
    assert!(h.read("a.md").is_none());
    fs::remove_file(h.path("A.md")).unwrap();
    fs::write(h.path("a.md"), WHOLE).unwrap();
    h.stop();
    // The desktop write-back worker starts immediately. The first round is 30 s later.
    for _ in 0..4 {
        h.clock.fetch_add(6000, Ordering::SeqCst);
        h.dev.files.write_back(&mut h.wb).unwrap();
    }
    assert!(
        h.sent().is_empty(),
        "{:?} {:?} {:?}",
        h.sent(),
        h.lines(),
        h.on_the_drive(&id)
    );
}

#[test]
fn stray_mine_with_unreadable_peer() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = Here::new(false);
    h.file("unreadable.md", WHOLE);
    h.passes(2);
    fs::write(h.path("mycopy.md"), WHOLE).unwrap();
    fs::set_permissions(h.path("unreadable.md"), fs::Permissions::from_mode(0o000)).unwrap();
    h.stop();
    h.passes(2);
    assert_eq!(h.to_check(), ["mycopy.md"]);
    assert_eq!(h.choose(Some("mycopy.md"), HeldChoice::Mine), 1);
    h.passes(4);
    assert_eq!(
        live_with(&h.world, WHOLE),
        2,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn first_fetch_interrupted_again() {
    let mut h = Here::new(false);
    let id = h.world.file("a.md", WHOLE);
    h.dev._replica.pull();
    h.world.store.set_reachable(false);
    assert!(h.dev.files.materialize(&at("a.md"), &mut |_| {}).is_err());
    h.world.store.set_reachable(true);
    fs::write(h.path("a.md"), b"").unwrap();
    h.stop();
    h.passes(5);
    assert_eq!(h.on_the_drive(&id), Some(cid(WHOLE)));
    assert!(
        h.read("a.md").is_some() || !h.lines().is_empty(),
        "{:?} {:?}",
        h.dev.files.local.row(&id),
        h.sent()
    );
}

#[test]
fn older_keeper_while_held() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    // Simulate an older binary's update of the seen row using the original SQL.
    h.sql("INSERT OR REPLACE INTO seen SELECT * FROM seen");
    h.restart();
    assert_eq!(h.to_check(), ["a.md"]);
}
