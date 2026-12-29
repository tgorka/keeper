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

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

#[test]
fn window_during_look() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    let received = h.world.store.store_bytes_received();
    let f = &h.dev.files;
    let plan = f
        .upload_plan(
            Some(crate::readonly::Writes::Open),
            DRIVE,
            "",
            &[h.path("a.md").display().to_string()],
        )
        .unwrap();
    let answer = f
        .upload_run(
            plan,
            crate::organise::Collide::Replace,
            &mut |_| {},
            &|| false,
        )
        .unwrap();
    let sent = h.world.store.store_bytes_received() - received;
    h.passes(4);
    assert_eq!(
        (sent, h.on_the_drive(&id)),
        (0, Some(cid(WHOLE))),
        "{:?} {:?} {:?}",
        answer.summary,
        h.sent(),
        h.lines()
    );
}

#[test]
fn use_theirs_all_loose() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.file("other.md", WHOLE);
    h.world
        .server
        .move_entry("owner", &id, &h.world.root, "b.md");
    h.passes(2);
    fs::rename(h.path("b.md"), h.path("a.md")).unwrap();
    fs::write(h.path("other.md"), b"different").unwrap();
    h.cut("a.md", Left::Half);
    h.passes(4);
    let lines = h.lines();
    assert!(lines.iter().any(|l| l.why == HeldWhy::Loose), "{lines:?}");
    assert_eq!(h.to_check().len(), 2);
    h.choose(None, HeldChoice::Theirs);
    h.passes(5);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "{lines:?} {:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn send_all_after_theirs() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    for name in ["b.md", "c.md"] {
        h.file(name, WHOLE);
        fs::write(h.path(name), b"another version").unwrap();
    }
    h.cut("a.md", Left::Half);
    h.passes(3);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 1);
    assert_eq!(h.to_check().len(), 2);
    let count = h.choose(None, HeldChoice::Mine);
    h.passes(4);
    assert_eq!(
        (count, h.on_the_drive(&id)),
        (2, Some(cid(WHOLE))),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn queued_create_without_seen() {
    let mut h = Here::new(false);
    h.offline(true);
    fs::write(h.path("a.md"), WHOLE).unwrap();
    let report = h
        .dev
        .files
        .put(&h.path("a.md"), &at("a.md"), &mut |_| {})
        .unwrap();
    assert_eq!(report.outcome, crate::PutOutcome::Queued);
    assert!(h.dev.files.local.seen_in(DRIVE).unwrap().is_empty());
    h.cut("a.md", Left::Half);
    h.offline(false);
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
fn while_cached_behind() {
    let mut h = Here::new(false);
    let behind = another_replica(&h.world);
    let id = h.file("a.md", WHOLE);
    h.dev._replica = behind;
    h.cut("a.md", Left::Half);
    assert!(h.dev.files.entry(&id).unwrap().is_none());
    h.dev.files.write_back(&mut h.wb).unwrap();
    let looking = h.dev.files.local.is_unwalked(DRIVE).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "looking={looking} {:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn retry_first_probe() {
    let mut h = Here::new(false);
    fs::write(h.path("a.md"), b"mine").unwrap();
    h.stop();
    h.world.store.set_target_check(|_| false);
    h.passes(3);
    let held = h.dev.files.held_files(DRIVE).unwrap().unwrap();
    assert!(
        held.looking.as_ref().is_some_and(|s| s.contains("server")) || !held.lines.is_empty(),
        "{held:?}"
    );
}

#[test]
fn adopt_unfinished_binding() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.sql("DELETE FROM meta WHERE key LIKE 'folder_marker:%';");
    h.cut("a.md", Left::Half);
    h.passes(4);
    assert_eq!(
        h.on_the_drive(&id),
        Some(cid(WHOLE)),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn no_drive_in_window() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.dev
        ._replica
        .set_window(&keeper_ports::WindowBase::along(crate::DRIVE_VARIABLE), &[])
        .unwrap();
    h.passes(2);
    assert!(
        h.dev.files.local.is_unwalked(DRIVE).unwrap(),
        "{:?} {:?}",
        h.on_the_drive(&id),
        h.lines()
    );
}

#[test]
fn mine_while_no_space() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.file("twin.md", b"old version");
    h.cut("a.md", Left::Other(b"old version"));
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    h.space.store(0, Ordering::SeqCst);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 1);
    h.passes(2);
    let copy = h.lines();
    assert!(h.read("a.md").is_none(), "{copy:?}");
    let done = h.choose(Some("a.md"), HeldChoice::Mine);
    h.passes(4);
    assert!(
        h.world.live(&id),
        "chosen {done} after {copy:?} {:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn copy_deleted_upstream_after_failed_fetch() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.file("twin.md", b"old version");
    h.cut("a.md", Left::Other(b"old version"));
    h.passes(2);
    h.space.store(0, Ordering::SeqCst);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 1);
    h.passes(2);
    assert!(h.read("a.md").is_none());
    delete_on_server(&h.world, &id);
    h.space.store(u64::MAX, Ordering::SeqCst);
    h.passes(3);
    assert!(h.lines().is_empty(), "{:?}", h.lines());
}

#[test]
fn renamed_into_second_drive() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let second = TempDir::new().unwrap();
    h.dev.files.set_folder("other", second.path()).unwrap();
    h.cut("a.md", Left::Half);
    h.passes(3);
    assert_eq!(h.to_check(), ["a.md"]);
    fs::rename(h.path("a.md"), second.path().join("b.md")).unwrap();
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
fn stray_renamed_into_second_drive() {
    let mut h = Here::new(false);
    h.file("orig.md", WHOLE);
    h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let second = TempDir::new().unwrap();
    h.dev.files.set_folder("other", second.path()).unwrap();
    fs::write(h.path("copy.md"), WHOLE).unwrap();
    h.stop();
    h.passes(3);
    assert_eq!(h.to_check(), ["copy.md"]);
    fs::rename(h.path("copy.md"), second.path().join("moved.md")).unwrap();
    h.passes(4);
    assert_eq!(live_with(&h.world, WHOLE), 1, "{:?}", h.sent());
    let held = h.dev.files.held_files("other").unwrap().unwrap();
    assert_eq!(held.to_check, 1, "{held:?}");
    assert_eq!(held.lines[0].why, HeldWhy::Loose, "{held:?}");
}

#[test]
fn blocked_drive_queue() {
    let mut h = Here::new(false);
    h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let temp = TempDir::new().unwrap();
    h.offline(true);
    for (drive, text) in [(DRIVE, "first"), ("other", "second")] {
        let path = temp.path().join(text);
        fs::write(&path, text).unwrap();
        let target = Target::Path {
            drive: drive.to_owned(),
            path: "a.md".to_owned(),
        };
        assert_eq!(
            h.dev
                .files
                .put(&path, &target, &mut |_| {})
                .unwrap()
                .outcome,
            crate::PutOutcome::Queued
        );
    }
    fs::rename(h.folder.path(), temp.path().join("gone")).unwrap();
    h.stop();
    h.offline(false);
    h.passes(4);
    assert_eq!(
        live_with(&h.world, b"second"),
        1,
        "{:?} {:?}",
        h.sent(),
        h.dev.files.pending()
    );
}

#[test]
fn passless_mine() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    let f = h.opened().without_passes();
    f.on_round().unwrap();
    assert_eq!(h.to_check(), ["a.md"]);
    assert_eq!(
        f.choose_held(DRIVE, Some("a.md"), HeldChoice::Mine, None)
            .unwrap(),
        1
    );
    f.on_round().unwrap();
    f.on_round().unwrap();
    assert_eq!(
        h.on_the_drive(&id),
        Some(cid(&WHOLE[..WHOLE.len() / 2])),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn no_reachable_copy() {
    let mut h = Here::new(false);
    let text = b"not in any drive or history";
    h.world.store.seed(text);
    fs::write(h.path("my.md"), text).unwrap();
    h.file("peer.md", WHOLE);
    h.cut("peer.md", Left::Half);
    h.passes(3);
    let before = h.lines();
    assert_eq!(h.to_check().len(), 2);
    h.choose(None, HeldChoice::Theirs);
    h.passes(4);
    assert!(
        h.read("my.md").is_some() || live_with(&h.world, text) > 0,
        "{before:?} {:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn held_same_stat_deleted_upstream() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    let file = fs::File::options()
        .write(true)
        .open(h.path("a.md"))
        .unwrap();
    let time = file.metadata().unwrap().modified().unwrap();
    let different = vec![b'x'; WHOLE.len()];
    fs::write(h.path("a.md"), &different).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    h.stop();
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    delete_on_server(&h.world, &id);
    h.passes(4);
    assert!(
        h.read("a.md").is_some() || live_with(&h.world, &different) > 0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn pending_new_gone() {
    let mut h = Here::new(false);
    h.offline(true);
    fs::write(h.path("a.md"), WHOLE).unwrap();
    h.passes(3);
    assert!(!h.dev.files.pending().unwrap().is_empty());
    h.cut("a.md", Left::Nothing);
    h.offline(false);
    h.passes(6);
    assert!(h.dev.files.pending().unwrap().is_empty());
    assert!(
        !h.lines()
            .iter()
            .any(|line| line.why == HeldWhy::Missing && line.sentence.contains("fetched")),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[cfg(unix)]
#[test]
fn path_via_folder_alias() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.to_check(), ["a.md"]);
    let alias = TempDir::new().unwrap();
    let dir = alias.path().join("drive");
    std::os::unix::fs::symlink(h.folder.path(), &dir).unwrap();
    let answer = h
        .dev
        .files
        .put(&dir.join("a.md"), &at("other.md"), &mut |_| {});
    assert!(answer.is_err(), "{answer:?} {:?} {:?}", h.sent(), h.lines());
}

#[test]
fn rebound_during_first_walk() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    let new = TempDir::new().unwrap();
    fs::write(new.path().join("a.md"), &WHOLE[..WHOLE.len() / 2]).unwrap();
    h.stop();
    let path = new.path().to_path_buf();
    h.dev.files.seam.after_walk = Some(once(move |files| files.set_folder(DRIVE, &path).unwrap()));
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
fn many_150() {
    let mut h = Here::new(false);
    for i in 0..150 {
        let name = format!("file-{i:03}.md");
        fs::write(h.path(&name), b"same").unwrap();
    }
    h.world.file("in-drive.md", b"same");
    h.stop();
    h.passes(2);
    assert_eq!(h.to_check().len(), 150);
    assert_eq!(h.choose(None, HeldChoice::Theirs), 150);
    assert_eq!(h.choose(None, HeldChoice::Theirs), 0);
    h.passes(2);
    assert!(h.sent().is_empty());
    assert!(h.lines().is_empty());
}

#[test]
fn save_before_recovery_publish() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 1);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 0);
    let root = h.folder.path().to_path_buf();
    let saved = Arc::new(AtomicBool::new(false));
    let wrote = Arc::clone(&saved);
    let clock = Arc::clone(&h.clock);
    let fresh = b"the user's save during recovery";
    // Interleave after the last content check, just as the publisher asks for its timestamp.
    h.dev.files.probes.clock = Arc::new(move || {
        let ready = fs::read_dir(&root).unwrap().flatten().any(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with(".keeper.") && n.ends_with(".tmp")
        });
        if ready && !root.join("a.md").exists() && !wrote.swap(true, Ordering::SeqCst) {
            save_by_rename(&root.join("a.md"), fresh);
        }
        clock.load(Ordering::SeqCst)
    });
    h.passes(4);
    assert!(saved.load(Ordering::SeqCst));
    assert!(
        h.files().iter().any(|(_, b)| b == fresh) || live_with(&h.world, fresh) > 0,
        "{:?} {:?} {:?}",
        h.files(),
        h.sent(),
        h.lines()
    );
}

#[test]
fn mine_twice() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Mine), 1);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Mine), 0);
    h.passes(4);
    assert_eq!(h.on_the_drive(&id), Some(cid(&WHOLE[..WHOLE.len() / 2])));
    assert_eq!(h.sent().len(), 1);
}

#[test]
fn renamed_folder_with_replaced_torn_file() {
    let mut h = Here::pinned(false);
    let (_dir, id) = h.file_in("box", "a.md", b"version one");
    h.passes(2);
    replace_on_server(&h.world, &id, WHOLE);
    // Simulate a replacement rename landing with torn bytes (new inode) before seen updated.
    save_by_rename(&h.path("box/a.md"), &WHOLE[..WHOLE.len() / 2]);
    h.stop();
    // Rename the folder before the look begins.
    fs::rename(h.path("box"), h.path("box renamed")).unwrap();
    h.passes(4);
    assert_eq!(
        live_with(&h.world, &WHOLE[..WHOLE.len() / 2]),
        0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert!(
        h.to_check().iter().any(|p| p == "box renamed/a.md"),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert_eq!(h.sent(), Vec::new());
}

#[test]
fn renamed_folder_with_queued_create_without_seen() {
    let mut h = Here::pinned(false);
    h.file_in("box", "keep.md", b"keep me here");
    h.passes(2);
    h.offline(true);
    let half = &WHOLE[..WHOLE.len() / 2];
    fs::write(h.path("box/a.md"), WHOLE).unwrap();
    let put = h
        .dev
        .files
        .put(&h.path("box/a.md"), &at("box/a.md"), &mut |_| {})
        .unwrap();
    assert_eq!(put.outcome, crate::PutOutcome::Queued);
    fs::write(h.path("box/a.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("box"), h.path("renamed")).unwrap();
    h.offline(false);
    h.passes(4);
    assert_eq!(
        live_with(&h.world, half),
        0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert!(
        h.to_check().iter().any(|p| p == "renamed/a.md"),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert_eq!(h.sent(), Vec::new());
}

#[test]
fn renamed_folder_keeps_pre_stop_ids_across_pre_walk_actions() {
    let half = &WHOLE[..WHOLE.len() / 2];
    for action in ["mkdir", "pin", "materialize"] {
        let mut h = Here::pinned(false);
        let (_dir, id) = h.file_in("box", "a.md", b"version one");
        h.passes(2);
        replace_on_server(&h.world, &id, WHOLE);
        save_by_rename(&h.path("box/a.md"), half);
        h.stop();
        fs::rename(h.path("box"), h.path("renamed")).unwrap();
        match action {
            "mkdir" => fs::create_dir(h.path("box")).unwrap(),
            "pin" => {
                h.dev._replica.pull();
                h.dev.files.pin(&at("box"), &mut |_| {}).unwrap();
            }
            "materialize" => {
                h.dev._replica.pull();
                h.dev
                    .files
                    .materialize(&at("box/a.md"), &mut |_| {})
                    .unwrap();
            }
            _ => unreachable!(),
        }
        h.passes(4);
        assert_eq!(
            live_with(&h.world, half),
            0,
            "{action}: {:?} {:?}",
            h.sent(),
            h.lines()
        );
        assert!(
            h.to_check().iter().any(|p| p == "renamed/a.md"),
            "{action}: {:?} {:?}",
            h.sent(),
            h.lines()
        );
        assert_eq!(h.sent(), Vec::new(), "{action}");
    }
}

#[test]
fn bulk_choice_rejects_swapped_list_of_same_count() {
    let mut h = Here::pinned(false);
    let b_body = b"second whole file body";
    let c_body = b"third whole file body";
    let in_body = b"incoming whole file body";
    let b_id = h.file("b.md", b_body);
    let c_id = h.file("c.md", c_body);
    let other_root = h.world.server.create_drive("owner", "other");
    let in_size = u64::try_from(in_body.len()).unwrap();
    h.world.server.create_file(
        "owner",
        &other_root,
        "incoming.md",
        &h.world.store.seed(in_body),
        in_size,
    );
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let second = TempDir::new().unwrap();
    h.dev.files.set_folder("other", second.path()).unwrap();
    h.dev
        .files
        .materialize(
            &crate::Target::Path {
                drive: "other".to_owned(),
                path: "incoming.md".to_owned(),
            },
            &mut |_| {},
        )
        .unwrap();
    h.passes(2);
    fs::write(h.path("b.md"), &b_body[..9]).unwrap();
    fs::write(h.path("c.md"), &c_body[..9]).unwrap();
    fs::write(second.path().join("incoming.md"), &in_body[..9]).unwrap();
    h.stop();
    h.passes(3);
    assert_eq!(h.to_check(), ["b.md", "c.md"]);
    let vm = h.dev.files.held_files(DRIVE).unwrap().unwrap();
    let token = vm.choice_token;
    let aside = TempDir::new().unwrap();
    fs::rename(h.path("b.md"), aside.path().join("b.md")).unwrap();
    fs::rename(second.path().join("incoming.md"), h.path("incoming.md")).unwrap();
    h.passes(3);
    assert_eq!(h.to_check(), ["c.md", "incoming.md"]);
    let done = h
        .dev
        .files
        .choose_held(DRIVE, None, HeldChoice::Mine, Some(&token))
        .unwrap();
    h.passes(4);
    assert_eq!(done, 0, "swapped list must be rejected");
    assert_eq!(live_with(&h.world, &in_body[..9]), 0, "{:?}", h.sent());
    assert_eq!(h.on_the_drive(&b_id), Some(cid(b_body)));
    assert_eq!(h.on_the_drive(&c_id), Some(cid(c_body)));
}

#[test]
fn moved_to_second_drive_before_first_walk() {
    let mut h = Here::new(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    h.file("a.md", WHOLE);
    h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let second = TempDir::new().unwrap();
    h.dev.files.set_folder("other", second.path()).unwrap();
    h.passes(2);
    fs::write(h.path("a.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("a.md"), second.path().join("b.md")).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, half),
        0,
        "{:?} {:?}",
        h.sent(),
        h.dev.files.held_files("other").unwrap()
    );
    let other_held = h.dev.files.held_files("other").unwrap();
    assert!(
        other_held
            .as_ref()
            .is_some_and(|vm| vm.lines.iter().any(|l| l.path == "b.md")),
        "{other_held:?}"
    );
}

#[test]
fn copy_moved_to_second_drive_before_next_round() {
    let mut h = Here::new(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    h.file("a.md", WHOLE);
    h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let second = TempDir::new().unwrap();
    h.dev.files.set_folder("other", second.path()).unwrap();
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(3);
    assert_eq!(h.to_check(), ["a.md"]);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 1);
    fs::rename(h.path("a.md"), second.path().join("b.md")).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, half),
        0,
        "{:?} {:?}",
        h.sent(),
        h.dev.files.held_files("other").unwrap()
    );
    assert_eq!(h.read("a.md").as_deref(), Some(WHOLE));
    let other_held = h.dev.files.held_files("other").unwrap();
    assert!(
        other_held
            .as_ref()
            .is_some_and(|vm| vm.lines.iter().any(|l| l.path == "b.md")),
        "{other_held:?}"
    );
}

#[test]
fn moved_to_offline_second_drive_survives_back_confirmation() {
    let mut h = Here::new(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    h.file("a.md", WHOLE);
    h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    let base = TempDir::new().unwrap();
    let second_path = base.path().join("other");
    let offline_path = base.path().join("other-offline");
    fs::create_dir(&second_path).unwrap();
    h.dev.files.set_folder("other", &second_path).unwrap();
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(3);
    assert_eq!(h.to_check(), ["a.md"]);
    fs::rename(h.path("a.md"), second_path.join("b.md")).unwrap();
    fs::rename(&second_path, &offline_path).unwrap();
    h.passes(4);
    assert_eq!(h.read("a.md").as_deref(), Some(WHOLE));
    assert_eq!(h.choose(None, HeldChoice::Read), 1);
    fs::rename(&offline_path, &second_path).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, half),
        0,
        "{:?} {:?}",
        h.sent(),
        h.dev.files.held_files("other").unwrap()
    );
    let other_held = h.dev.files.held_files("other").unwrap();
    assert!(
        other_held
            .as_ref()
            .is_some_and(|vm| vm.lines.iter().any(|l| l.path == "b.md")),
        "{other_held:?}"
    );
}

#[test]
fn moved_out_and_back_after_back_confirmation() {
    let mut h = Here::new(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    h.file("a.md", WHOLE);
    h.passes(2);
    h.cut("a.md", Left::Half);
    h.passes(3);
    assert_eq!(h.to_check(), ["a.md"]);
    let aside = TempDir::new().unwrap();
    let outside = aside.path().join("saved.md");
    fs::rename(h.path("a.md"), &outside).unwrap();
    h.passes(4);
    assert_eq!(h.read("a.md").as_deref(), Some(WHOLE));
    assert_eq!(h.choose(None, HeldChoice::Read), 1);
    fs::rename(&outside, h.path("c.md")).unwrap();
    h.passes(5);
    assert_eq!(
        live_with(&h.world, half),
        0,
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert!(
        h.to_check().iter().any(|p| p == "c.md"),
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
}

#[test]
fn pull_only_keep_fetches_new_file_after_stop() {
    let mut h = Here::new(false);
    h.world.file("a.md", WHOLE);
    h.dev._replica.pull();
    let rule = crate::keep::KeepRule {
        drive: DRIVE.to_owned(),
        folder: h.folder.path().to_path_buf(),
        below: None,
        pins: vec!["**".to_owned()],
    };
    let first = h.dev.files.keep(&rule).unwrap();
    assert_eq!(first.arrived, vec!["a.md".to_owned()]);
    h.stop();
    h.world.file("new.md", b"arrived upstream");
    h.world.file("local.md", b"upstream version");
    fs::write(h.path("local.md"), b"local bytes").unwrap();
    h.dev._replica.pull();
    let before = h.world.server.events().len();
    for _ in 0..3 {
        let _ = h.dev.files.keep(&rule).unwrap();
    }
    assert_eq!(h.read("new.md").as_deref(), Some(&b"arrived upstream"[..]));
    assert_eq!(h.read("local.md").as_deref(), Some(&b"local bytes"[..]));
    assert_eq!(h.world.server.events().len(), before);
}

#[cfg(unix)]
#[test]
fn recovery_publish_without_no_clobber_refuses_unsafe_overwrite() {
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.cut("a.md", Left::Half);
    h.passes(2);
    assert_eq!(h.choose(Some("a.md"), HeldChoice::Theirs), 1);
    // On a volume with neither no-clobber rename nor hard links, recovery publish must not
    // fall back to a racy check-then-rename that could overwrite a concurrent save.
    crate::folder::seam::NO_CLOBBER.with(|on| on.set(true));
    crate::folder::seam::NO_LINK.with(|on| on.set(true));
    h.passes(3);
    crate::folder::seam::NO_CLOBBER.with(|on| on.set(false));
    crate::folder::seam::NO_LINK.with(|on| on.set(false));
    assert!(
        !h.lines().is_empty(),
        "recovery must stay pending rather than publishing non-atomically: {:?}",
        h.files()
    );
    // When hard links work (NO_CLOBBER only), recovery publishes atomically via link+unlink
    // and preserves any fresh save arriving just before publication.
    let fresh = b"saved right before publish";
    let root = h.folder.path().to_path_buf();
    let saved = Arc::new(AtomicBool::new(false));
    let probe_saved = Arc::clone(&saved);
    let clock = Arc::clone(&h.clock);
    h.dev.files.probes.clock = Arc::new(move || {
        let ready = fs::read_dir(&root).unwrap().flatten().any(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with(".keeper.") && n.ends_with(".tmp")
        });
        if ready && !root.join("a.md").exists() && !probe_saved.swap(true, Ordering::SeqCst) {
            save_by_rename(&root.join("a.md"), fresh);
        }
        clock.load(Ordering::SeqCst)
    });
    crate::folder::seam::NO_CLOBBER.with(|on| on.set(true));
    h.passes(4);
    crate::folder::seam::NO_CLOBBER.with(|on| on.set(false));
    assert!(saved.load(Ordering::SeqCst));
    assert!(
        h.files().iter().any(|(_, b)| b == fresh) || live_with(&h.world, fresh) > 0,
        "{:?} {:?}",
        h.files(),
        h.lines()
    );
}

#[test]
fn passless_mine_keeps_hold_when_put_fails() {
    let mut h = Here::pinned(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    h.file_in("box", "a.md", WHOLE);
    h.passes(2);
    fs::write(h.path("box/a.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("box"), h.path("renamed")).unwrap();
    h.passes(4);
    assert!(
        h.to_check().iter().any(|p| p == "renamed/a.md"),
        "{:?}",
        h.lines()
    );
    let alone = h.opened().without_passes();
    let result = alone.choose_held(DRIVE, Some("renamed/a.md"), HeldChoice::Mine, None);
    assert!(result.is_err(), "parent folder does not exist on server");
    assert!(
        h.to_check().iter().any(|p| p == "renamed/a.md"),
        "hold must stay when put fails: {:?}",
        h.lines()
    );
    assert_eq!(h.sent(), Vec::new());
}

#[test]
fn landed_put_waits_for_look_before_removing_mark() {
    use keeper_ports::written::{MarkStays, WrittenMarks};
    use std::sync::atomic::AtomicUsize;

    struct FlakyMarks {
        calls: AtomicUsize,
        fail_call: usize,
        after_stop: AtomicBool,
        post_stop_calls: AtomicUsize,
    }
    impl WrittenMarks for FlakyMarks {
        fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.after_stop.load(Ordering::SeqCst) {
                self.post_stop_calls.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            if n == self.fail_call {
                Err(MarkStays::Waiting)
            } else {
                Ok(())
            }
        }
    }

    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    let marks = Arc::new(FlakyMarks {
        calls: AtomicUsize::new(0),
        fail_call: 1,
        after_stop: AtomicBool::new(false),
        post_stop_calls: AtomicUsize::new(0),
    });
    fs::write(h.path("a.md"), b"updated text for mark").unwrap();
    let with_marks = h
        .opened()
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    let put = with_marks
        .put(&h.path("a.md"), &at("a.md"), &mut |_| {})
        .unwrap();
    assert_eq!(put.outcome, crate::PutOutcome::Sent);
    assert_eq!(h.dev.files.queue.load().unwrap().len(), 1);
    assert!(h.dev.files.queue.load().unwrap()[0].landed);

    h.stop();
    marks.after_stop.store(true, Ordering::SeqCst);
    let after = h
        .opened()
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    assert!(after.local.is_unwalked(DRIVE).unwrap());
    let reports = after.flush().unwrap();
    assert_eq!(reports.len(), 1);
    assert!(
        reports[0].held,
        "landed put must wait behind unwalked gate: {reports:?}"
    );
    assert_eq!(
        marks.post_stop_calls.load(Ordering::SeqCst),
        0,
        "mark must not be removed while drive is unwalked"
    );
}

#[test]
fn renamed_folder_with_held_and_intact_files_moves_whole_folder() {
    let mut h = Here::pinned(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    let (_box_id, _box_file) = h.file_in("box", "a.md", b"version one");
    let (bag_id, bag_held) = h.file_in("bag", "b.md", b"version one");
    let bag_intact = h.world.server.create_file(
        "owner",
        &bag_id,
        "c.md",
        &h.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).unwrap(),
    );
    h.fetch("bag/c.md");
    h.passes(2);
    // Server advances bag/b.md to v2 while disk keeps torn bytes and seen still has v1.
    replace_on_server(&h.world, &bag_held, WHOLE);
    fs::write(h.path("box/a.md"), half).unwrap();
    fs::write(h.path("bag/b.md"), half).unwrap();
    h.stop();
    // Rename box before the look begins, finish look so bag/b.md is Differs, then rename bag
    // right before an on_round() sweep runs (matching the daemon round vs write-back interleaving).
    fs::rename(h.path("box"), h.path("box renamed")).unwrap();
    h.passes(2);
    assert!(h.to_check().iter().any(|p| p == "bag/b.md"));
    fs::rename(h.path("bag"), h.path("bag renamed")).unwrap();
    let _ = h.dev.files.on_round();
    assert!(
        !h.path("bag").exists(),
        "on_round must not recreate renamed folder for held Differs entry"
    );
    h.passes(5);
    assert_eq!(
        h.world.server.entry(&bag_id).unwrap().name,
        "bag renamed",
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert_eq!(
        h.world.server.entry(&bag_intact).unwrap().parent_id,
        bag_id,
        "intact file must stay inside moved bag, not a duplicate folder"
    );
    assert_eq!(h.on_the_drive(&bag_held), Some(cid(WHOLE)));
    assert_eq!(live_with(&h.world, half), 0);
}

#[test]
fn mark_cleanups_wait_for_look_before_removing_mark() {
    use keeper_ports::written::{MarkStays, WrittenMarks};
    use std::sync::Mutex;

    struct RecordingMarks(Mutex<Vec<String>>);
    impl WrittenMarks for RecordingMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.0.lock().unwrap().push(entry_id.to_owned());
            Ok(())
        }
    }

    let mut h = Here::new(false);
    let a = h.file("a.md", WHOLE);
    h.passes(2);
    fs::write(h.path("a.md"), b"second version of a").unwrap();
    let put = h
        .dev
        .files
        .put(&h.path("a.md"), &at("a.md"), &mut |_| {})
        .unwrap();
    assert_eq!(put.outcome, crate::PutOutcome::Accepted);
    let rev_event = h.world.server.events().last().unwrap().0.id.clone();
    // Second drive without a bound folder (never unwalked after a stop).
    let other_root = h.world.server.create_drive("owner", "other");
    let other_file = h.world.server.create_file(
        "owner",
        &other_root,
        "other.md",
        &h.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).unwrap(),
    );
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    h.passes(2);

    // Stage confirmed mark cleanups on both drives, plus an unknown entry id.
    let ob_bound = crate::local::MarkCleanup {
        id: "mc-bound".to_owned(),
        entry_id: a.clone(),
        descriptor: "files.reverse".to_owned(),
        request_id: "req-bound".to_owned(),
        expected_revision: "2".to_owned(),
        confirmed: true,
    };
    let ob_other = crate::local::MarkCleanup {
        id: "mc-other".to_owned(),
        entry_id: other_file.clone(),
        descriptor: "files.reverse".to_owned(),
        request_id: "req-other".to_owned(),
        expected_revision: "1".to_owned(),
        confirmed: true,
    };
    let ob_unknown = crate::local::MarkCleanup {
        id: "mc-unknown".to_owned(),
        entry_id: "missing-entry-id".to_owned(),
        descriptor: "files.reverse".to_owned(),
        request_id: "req-unknown".to_owned(),
        expected_revision: "1".to_owned(),
        confirmed: true,
    };
    h.dev
        .files
        .local
        .stage_mark_cleanups(&[ob_bound, ob_other, ob_unknown])
        .unwrap();

    h.stop();
    let marks = Arc::new(RecordingMarks(Mutex::new(Vec::new())));
    let after = h
        .opened()
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    assert!(after.local.is_unwalked(DRIVE).unwrap());
    assert!(!after.local.is_unwalked("other").unwrap());

    // Calling Files::reverse on the unwalked drive refuses before touching marks.
    let rev_err = after.reverse(&rev_event).unwrap_err();
    assert!(
        matches!(
            rev_err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "reverse must refuse while drive is unwalked: {rev_err:?}"
    );
    assert!(marks.0.lock().unwrap().is_empty());

    // Flushing reconciles the walked/unbound drive without touching the unwalked drive
    // or unknown entry obligations.
    after.flush().unwrap();
    assert_eq!(
        *marks.0.lock().unwrap(),
        vec![other_file],
        "only the non-unwalked drive's cleanup may run before the look ends"
    );
    let remaining: Vec<String> = after
        .mark_cleanups()
        .unwrap()
        .into_iter()
        .map(|ob| ob.id)
        .collect();
    assert_eq!(
        remaining,
        vec!["mc-bound".to_owned(), "mc-unknown".to_owned()]
    );

    // flush_for_sync also keeps the unwalked drive's cleanup untouched.
    marks.0.lock().unwrap().clear();
    after.flush_for_sync(true).unwrap();
    assert!(marks.0.lock().unwrap().is_empty());
    assert_eq!(after.mark_cleanups().unwrap().len(), 2);

    // Pass 1 finishes the look; its pre-look flush_for_sync must still leave marks untouched.
    let mut wb = crate::writeback::WriteBack::new();
    after.write_back(&mut wb).unwrap();
    assert!(!after.local.is_unwalked(DRIVE).unwrap());
    assert!(
        marks.0.lock().unwrap().is_empty(),
        "pre-look flush_for_sync in pass 1 must not remove marks before walk finishes"
    );

    // Once the drive's look has finished, the next pass's flush_for_sync reconciles the rest.
    after.write_back(&mut wb).unwrap();
    let taken = marks.0.lock().unwrap().clone();
    assert!(
        taken.contains(&a),
        "after look finishes, bound drive's mark cleanup must run: {taken:?}"
    );
    assert!(
        taken.contains(&"missing-entry-id".to_owned()),
        "after all drives finish looking, unknown entry cleanup must run: {taken:?}"
    );
    assert!(after.mark_cleanups().unwrap().is_empty());
}

#[test]
fn reverse_and_take_mark_refuse_while_drive_is_unwalked() {
    use keeper_ports::written::{MarkStays, WrittenMarks};
    use std::sync::Mutex;

    struct RecordingMarks(Mutex<Vec<String>>);
    impl WrittenMarks for RecordingMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.0.lock().unwrap().push(entry_id.to_owned());
            Ok(())
        }
    }

    let mut h = Here::new(false);
    // 1. Create event by ana -> reversal plan is Delete (no Replace op).
    fs::write(h.path("created.md"), WHOLE).unwrap();
    let put_create = h
        .dev
        .files
        .put(&h.path("created.md"), &at("created.md"), &mut |_| {})
        .unwrap();
    assert_eq!(put_create.outcome, crate::PutOutcome::Accepted);
    let create_event = h.world.server.events().last().unwrap().0.id.clone();

    // 2. Delete event by ana -> reversal plan is Restore (no Replace op).
    let del_id = h.file("deleted.md", WHOLE);
    h.passes(2);
    h.world.server.delete_entry("ana", &del_id);
    let delete_event = h.world.server.events().last().unwrap().0.id.clone();

    // 3. Replace event by ana -> for reverse_as & take_mark.
    let rep_id = h.file("replaced.md", WHOLE);
    h.passes(2);
    fs::write(h.path("replaced.md"), b"second version of replaced").unwrap();
    let put_rep = h
        .dev
        .files
        .put(&h.path("replaced.md"), &at("replaced.md"), &mut |_| {})
        .unwrap();
    assert_eq!(put_rep.outcome, crate::PutOutcome::Accepted);
    let replace_event = h.world.server.events().last().unwrap().0.id.clone();
    h.dev._replica.pull();

    // Simulate unclean stop with unavailable folder so even passless mode stays unwalked.
    h.stop();
    let hidden_base = TempDir::new().unwrap();
    let hidden = hidden_base.path().join("folder-unavailable");
    fs::rename(h.folder.path(), &hidden).unwrap();

    let marks = Arc::new(RecordingMarks(Mutex::new(Vec::new())));
    let after = h
        .opened()
        .without_passes()
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    let cmds_before = h.world.server.commands();

    let err_create = after.reverse(&create_event).unwrap_err();
    assert!(
        matches!(
            err_create,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "reverse of Create (Delete plan) must refuse while drive is unwalked: {err_create:?}"
    );
    let err_delete = after.reverse(&delete_event).unwrap_err();
    assert!(
        matches!(
            err_delete,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "reverse of Delete (Restore plan) must refuse while drive is unwalked: {err_delete:?}"
    );
    let err_rev_as = after
        .reverse_as(&replace_event, &ulid::Ulid::new().to_string())
        .unwrap_err();
    assert!(
        matches!(
            err_rev_as,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "reverse_as must refuse while drive is unwalked: {err_rev_as:?}"
    );
    let err_mark = after.take_mark(&rep_id).unwrap_err();
    assert!(
        matches!(
            err_mark,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "take_mark must refuse while drive is unwalked: {err_mark:?}"
    );
    assert!(
        marks.0.lock().unwrap().is_empty(),
        "no mark may be taken while drive is unwalked"
    );
    assert_eq!(
        h.world.server.commands(),
        cmds_before,
        "no server command may leave while drive is unwalked"
    );

    fs::rename(&hidden, h.folder.path()).unwrap();
}

#[test]
fn displaced_pre_stop_inode_is_still_held_under_new_name() {
    let half = &WHOLE[..WHOLE.len() / 2];

    // (a) Truncated a.md renamed to b.md and replaced by a fresh post-boot file at a.md before first walk.
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    fs::write(h.path("a.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("a.md"), h.path("b.md")).unwrap();
    save_by_rename(&h.path("a.md"), b"fresh post-boot replacement");
    h.passes(4);
    assert!(
        h.to_check().iter().any(|p| p == "b.md"),
        "displaced pre-stop inode at b.md must be held: {:?} {:?}",
        h.lines(),
        h.sent()
    );
    assert_eq!(live_with(&h.world, half), 0, "{:?}", h.sent());

    // (b) Truncated d.md deleted on server and renamed to e.md before first walk.
    let mut h2 = Here::new(false);
    let d_id = h2.file("d.md", WHOLE);
    h2.passes(2);
    fs::write(h2.path("d.md"), half).unwrap();
    delete_on_server(&h2.world, &d_id);
    h2.stop();
    fs::rename(h2.path("d.md"), h2.path("e.md")).unwrap();
    h2.passes(4);
    assert!(
        h2.to_check().iter().any(|p| p == "e.md"),
        "server-deleted displaced inode at e.md must be held: {:?} {:?}",
        h2.lines(),
        h2.sent()
    );
    assert_eq!(live_with(&h2.world, half), 0, "{:?}", h2.sent());

    // (c) Displaced inode moved to an offline second drive that reconnects after drive 1 finishes walking.
    let mut h3 = Here::new(false);
    h3.file("a.md", WHOLE);
    h3.world.server.create_drive("owner", "other");
    h3.dev._replica.pull();
    h3.dev.files.subscribe_drives().unwrap();
    h3.dev._replica.pull();
    let base = TempDir::new().unwrap();
    let second_path = base.path().join("other");
    let offline_path = base.path().join("other-offline");
    fs::create_dir_all(&second_path).unwrap();
    h3.dev.files.set_folder("other", &second_path).unwrap();
    h3.passes(2);
    fs::write(h3.path("a.md"), half).unwrap();
    h3.stop();
    fs::rename(h3.path("a.md"), second_path.join("b.md")).unwrap();
    save_by_rename(&h3.path("a.md"), b"fresh post-boot replacement");
    fs::rename(&second_path, &offline_path).unwrap();
    h3.passes(4);
    assert_eq!(live_with(&h3.world, half), 0);
    fs::rename(&offline_path, &second_path).unwrap();
    h3.passes(4);
    let other_held = h3.dev.files.held_files("other").unwrap();
    assert!(
        other_held
            .as_ref()
            .is_some_and(|vm| vm.lines.iter().any(|l| l.path == "b.md")),
        "displaced inode reappearing on second drive must be held: {other_held:?}"
    );
    assert_eq!(live_with(&h3.world, half), 0, "{:?}", h3.sent());
}

#[test]
fn direct_put_refuses_unsure_outside_folder_and_copy_in_place() {
    let half = &WHOLE[..WHOLE.len() / 2];

    // (a) Pre-stop unsure file moved outside bound folder before first walk: direct put must refuse.
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    fs::write(h.path("a.md"), half).unwrap();
    h.stop();
    let outside_dir = TempDir::new().unwrap();
    let outside = outside_dir.path().join("escaped.md");
    fs::rename(h.path("a.md"), &outside).unwrap();
    let err = h
        .dev
        .files
        .put(&outside, &at("escaped.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put of unsure inode moved outside folder must be refused: {err:?}"
    );
    assert_eq!(live_with(&h.world, half), 0);

    // (b) After choosing Theirs (HeldWhy::Copy in place), direct put over original must be refused,
    // while send_copy still uploads the conflict copy and recovers the original.
    let mut h2 = Here::new(false);
    let id = h2.file("a.md", WHOLE);
    h2.passes(2);
    h2.cut("a.md", Left::Half);
    h2.offline(true);
    h2.passes(2);
    h2.offline(false);
    h2.passes(2);
    assert!(h2.to_check().iter().any(|p| p == "a.md"));
    h2.offline(true);
    assert_eq!(h2.choose(Some("a.md"), HeldChoice::Theirs), 1);
    h2.offline(false);
    let direct = h2
        .dev
        .files
        .put(&h2.path("a.md"), &at("a.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            direct,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put of HeldWhy::Copy in place must refuse: {direct:?}"
    );
    assert_eq!(
        h2.on_the_drive(&id),
        Some(cid(WHOLE)),
        "original must stay untouched"
    );
    // The drive's own recovery (send_copy) still completes cleanly.
    h2.passes(4);
    assert_eq!(h2.on_the_drive(&id), Some(cid(WHOLE)));
    assert_eq!(h2.read("a.md").as_deref(), Some(WHOLE));
    assert_eq!(live_with(&h2.world, half), 1, "conflict copy uploaded");
}

#[cfg(unix)]
#[test]
fn take_file_refuses_without_atomic_rename_preserving_concurrent_save() {
    use crate::folder::seam::{AFTER_LINK, NO_CLOBBER};
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    // Truncate to empty so look_at_rows invokes take_empty -> take_file.
    h.cut("a.md", Left::Empty);
    let fresh = b"fresh save arriving during take_file";
    let root = h.folder.path().to_path_buf();
    AFTER_LINK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |source: &std::path::Path| {
            let tmp = root.join(".editor.tmp");
            fs::write(&tmp, fresh).unwrap();
            fs::rename(&tmp, source).unwrap();
        }));
    });
    NO_CLOBBER.with(|on| on.set(true));
    h.passes(2);
    NO_CLOBBER.with(|on| on.set(false));
    AFTER_LINK.with(|hook| *hook.borrow_mut() = None);
    // Without atomic rename_no_clobber, take_file must refuse rather than running link+unlink.
    // Either a.md stays empty (held as Differs, never deleted via link+unlink) or fresh survived.
    assert!(
        h.path("a.md").exists(),
        "a.md must not vanish under NO_CLOBBER fallback: {:?}",
        h.files()
    );
    assert!(
        h.to_check().iter().any(|p| p == "a.md") || h.read("a.md").as_deref() == Some(fresh),
        "empty file must stay held when take_file refuses without atomic rename: {:?} {:?}",
        h.lines(),
        h.files()
    );
}

#[test]
fn pull_only_keep_propagates_remote_delete_and_move_after_stop() {
    let mut h = Here::new(false);
    let del_id = h.world.file("clean_del.md", b"delete me upstream");
    let mov_id = h.world.file("clean_move.md", b"move me upstream");
    let edit_id = h.world.file("edited.md", b"keep local edit");
    h.dev._replica.pull();
    let rule = crate::keep::KeepRule {
        drive: DRIVE.to_owned(),
        folder: h.folder.path().to_path_buf(),
        below: None,
        pins: vec!["**".to_owned()],
    };
    let first = h.dev.files.keep(&rule).unwrap();
    assert_eq!(first.arrived.len(), 3);
    h.stop();
    // Locally edit edited.md (must be protected); delete/move clean files upstream.
    fs::write(h.path("edited.md"), b"local unsent changes").unwrap();
    delete_on_server(&h.world, &del_id);
    delete_on_server(&h.world, &edit_id);
    h.world
        .server
        .move_entry("owner", &mov_id, &h.world.root, "moved.md");
    h.dev._replica.pull();
    let before = h.world.server.events().len();
    for _ in 0..2 {
        let _ = h.dev.files.keep(&rule).unwrap();
    }
    assert!(
        !h.path("clean_del.md").exists(),
        "remote deletion of verified clean file must propagate in keep"
    );
    assert!(
        !h.path("clean_move.md").exists(),
        "old path of remotely moved clean file must go in keep"
    );
    assert_eq!(
        h.read("moved.md").as_deref(),
        Some(&b"move me upstream"[..]),
        "remote move of verified clean file must propagate in keep"
    );
    assert_eq!(
        h.read("edited.md").as_deref(),
        Some(&b"local unsent changes"[..]),
        "locally modified file must stay protected from remote deletion"
    );
    assert_eq!(
        h.world.server.events().len(),
        before,
        "pull-only keep must never mutate server"
    );
}

#[test]
fn failed_folder_move_retry_keeps_folder_whole() {
    let mut h = Here::pinned(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    let (bag_id, bag_held) = h.file_in("bag", "b.md", b"version one");
    let bag_intact = h.world.server.create_file(
        "owner",
        &bag_id,
        "c.md",
        &h.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).unwrap(),
    );
    h.fetch("bag/c.md");
    h.passes(2);
    replace_on_server(&h.world, &bag_held, WHOLE);
    fs::write(h.path("bag/b.md"), half).unwrap();
    h.stop();
    h.passes(2);
    assert!(h.to_check().iter().any(|p| p == "bag/b.md"));
    // Rename bag -> bag renamed while offline so structure() fails (sent_ok = false).
    fs::rename(h.path("bag"), h.path("bag renamed")).unwrap();
    h.offline(true);
    h.passes(1);
    // Reconnect and run an edge round BEFORE write-back retries the folder move.
    h.offline(false);
    let _ = h.dev.files.on_round();
    assert!(
        !h.path("bag").exists(),
        "failed folder move must not turn deferred Differs hold into Missing and recreate bag/"
    );
    h.passes(5);
    assert_eq!(
        h.world.server.entry(&bag_id).unwrap().name,
        "bag renamed",
        "{:?} {:?}",
        h.sent(),
        h.lines()
    );
    assert_eq!(
        h.world.server.entry(&bag_intact).unwrap().parent_id,
        bag_id,
        "intact file must stay inside renamed bag"
    );
    assert_eq!(h.on_the_drive(&bag_held), Some(cid(WHOLE)));
    assert_eq!(live_with(&h.world, half), 0);
}

#[test]
fn sync_pins_caches_held_rows_once_per_drive() {
    use crate::local::held::HELD_ROWS_READS;
    let h = Here::pinned(false);
    for i in 0..12 {
        h.world
            .file(&format!("pin-{i:02}.md"), format!("body {i}").as_bytes());
    }
    h.dev._replica.pull();
    HELD_ROWS_READS.with(|n| n.set(0));
    h.dev.files.sync_pins(&mut |_| {}).unwrap();
    let reads = HELD_ROWS_READS.with(|n| n.get());
    assert!(
        reads <= 1,
        "sync_pins must read held_rows at most once per drive, got {reads}"
    );
}

#[test]
fn partially_replicated_reversal_plan_is_refused_while_any_drive_is_unwalked() {
    use keeper_files_api::wire::WireOp;

    let mut h = Here::new(false);
    // Drive B ("other") is not bound (not unwalked); Drive A (DRIVE) will be unwalked.
    let other_root = h.world.server.create_drive("owner", "other");
    let other_file = h.world.server.create_file(
        "owner",
        &other_root,
        "b.md",
        &h.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).unwrap(),
    );
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();
    h.file("a.md", WHOLE);
    h.passes(2);

    // Create an entry on Drive A without pulling it into this replica.
    let unreplicated_dir = h.world.server.mkdir("owner", &h.world.root, "unseen-dir");
    let unreplicated_file = h.world.server.create_file(
        "owner",
        &h.world.root,
        "unseen.md",
        &h.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).unwrap(),
    );

    h.stop();
    assert!(h.dev.files.local.is_unwalked(DRIVE).unwrap());
    assert!(!h.dev.files.local.is_unwalked("other").unwrap());

    // (a) Cross-drive Move: known entry on walked Drive B -> unreplicated parent on unwalked Drive A.
    let move_err = h
        .dev
        .files
        .refuse_if_looking(&[WireOp::Move {
            id: other_file.clone(),
            expected_revision: "1".to_owned(),
            parent_id: unreplicated_dir,
            name: "b.md".to_owned(),
            provenance: None,
        }])
        .unwrap_err();
    assert!(
        matches!(
            move_err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "partially replicated cross-drive Move must be refused: {move_err:?}"
    );

    // (b) Mixed Delete batch: one known on walked Drive B + one unreplicated on unwalked Drive A.
    let del_err = h
        .dev
        .files
        .refuse_if_looking(&[
            WireOp::Delete {
                id: other_file,
                expected_revision: "1".to_owned(),
                provenance: None,
            },
            WireOp::Delete {
                id: unreplicated_file,
                expected_revision: "1".to_owned(),
                provenance: None,
            },
        ])
        .unwrap_err();
    assert!(
        matches!(
            del_err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { ref drive })
                if drive == DRIVE
        ),
        "mixed known/unknown Delete plan must be refused: {del_err:?}"
    );

    // (c) Positive control: Create dir + Create child inside walked Drive B is allowed.
    let new_dir_id = ulid::Ulid::new().to_string();
    let new_file_id = ulid::Ulid::new().to_string();
    h.dev
        .files
        .refuse_if_looking(&[
            WireOp::Create {
                id: new_dir_id.clone(),
                kind: keeper_files_api::rows::Kind::Dir,
                parent_id: Some(other_root),
                name: "sub".to_owned(),
                content_id: None,
                size: None,
                mtime_ms: None,
                mode: None,
                git_mode: None,
                provenance: None,
            },
            WireOp::Create {
                id: new_file_id,
                kind: keeper_files_api::rows::Kind::File,
                parent_id: Some(new_dir_id),
                name: "ok.md".to_owned(),
                content_id: Some(cid(WHOLE)),
                size: Some(u64::try_from(WHOLE.len()).unwrap()),
                mtime_ms: None,
                mode: None,
                git_mode: None,
                provenance: None,
            },
        ])
        .expect("creates anchored in walked drive must be allowed");
}

#[cfg(unix)]
#[test]
fn displaced_inode_survives_unread_mid_look_crash_and_keep_adoption() {
    use std::os::unix::fs::PermissionsExt as _;
    let half = &WHOLE[..WHOLE.len() / 2];

    // (a) Unread (stat error on unreadable parent folder) must preserve old was.inode while
    // sub/ is still unreadable (after unsure is cleared), so moving the torn file out of sub/
    // before chmod 000 still blocks direct put and holds it at b.md without needing sub/ back.
    let mut h = Here::new(false);
    let (_sub, sub_a_id) = h.file_in("sub", "a.md", WHOLE);
    h.passes(2);
    let orig_sub_inode = h.dev.files.local.seen(&sub_a_id).unwrap().unwrap().inode;
    fs::write(h.path("sub/a.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("sub/a.md"), h.path("b.md")).unwrap();
    fs::set_permissions(h.path("sub"), fs::Permissions::from_mode(0o000)).unwrap();
    h.passes(4);
    assert!(
        h.dev.files.local.unsure(DRIVE).unwrap().is_empty(),
        "unsure must have been cleared into Unread"
    );
    assert!(
        h.dev
            .files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.inode == orig_sub_inode),
        "Unread must durably remember displaced was.inode while parent is still unreadable"
    );
    let direct_err = h
        .dev
        .files
        .put(&h.path("b.md"), &at("snuck.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            direct_err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put of displaced Unread inode must refuse while parent is unreadable: {direct_err:?}"
    );
    assert!(
        h.to_check().iter().any(|p| p == "b.md"),
        "displaced inode after Unread must be held at b.md while sub/ stays 000: {:?} {:?}",
        h.lines(),
        h.sent()
    );
    assert_eq!(live_with(&h.world, half), 0, "{:?}", h.sent());
    fs::set_permissions(h.path("sub"), fs::Permissions::from_mode(0o755)).unwrap();

    // (b) Second unclean stop right before note_looks must never leave seen updated to a new
    // inode without durably recording the displaced pre-stop inode in held_id:.
    let mut h2 = Here::new(false);
    let a_id = h2.file("a.md", WHOLE);
    h2.passes(2);
    let orig_inode = h2.dev.files.local.seen(&a_id).unwrap().unwrap().inode;
    fs::write(h2.path("a.md"), half).unwrap();
    h2.stop();
    fs::rename(h2.path("a.md"), h2.path("b.md")).unwrap();
    // Place a byte-identical copy (new inode, pre-boot mtime) at a.md so look_at_rows adopts it.
    save_by_rename(&h2.path("a.md"), WHOLE);
    let old_mtime = rustix::fs::Timestamps {
        last_access: rustix::fs::Timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 0,
        },
        last_modification: rustix::fs::Timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 0,
        },
    };
    let f = fs::OpenOptions::new()
        .write(true)
        .open(h2.path("a.md"))
        .unwrap();
    rustix::fs::futimens(&f, &old_mtime).unwrap();
    drop(f);
    let saw_unpaired_seen = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&saw_unpaired_seen);
    let entry_id = a_id.clone();
    h2.dev.files.seam.before_note_looks = Some(Box::new(move |files| {
        let cur_seen_inode = files
            .local
            .seen(&entry_id)
            .unwrap()
            .map(|s| s.inode)
            .unwrap_or(0);
        let has_orig = files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.inode == orig_inode);
        if cur_seen_inode != orig_inode && !has_orig {
            flag.store(true, Ordering::SeqCst);
        }
    }));
    h2.passes(2);
    assert!(
        !saw_unpaired_seen.load(Ordering::SeqCst),
        "seen must not advance to a new inode before displaced orig_inode is durably remembered"
    );
    assert!(
        h2.to_check().iter().any(|p| p == "b.md"),
        "displaced torn inode must stay held at b.md: {:?} {:?}",
        h2.lines(),
        h2.sent()
    );
    assert_eq!(live_with(&h2.world, half), 0);

    // (c) Pull-only keep adopting a byte-identical replacement with a new inode must still
    // remember the displaced old inode so a later write-back pass holds the renamed torn file.
    let mut h3 = Here::new(false);
    let k_id = h3.world.file("a.md", WHOLE);
    h3.dev._replica.pull();
    let rule = crate::keep::KeepRule {
        drive: DRIVE.to_owned(),
        folder: h3.folder.path().to_path_buf(),
        below: None,
        pins: vec!["**".to_owned()],
    };
    h3.dev.files.keep(&rule).unwrap();
    let old_k_inode = h3.dev.files.local.seen(&k_id).unwrap().unwrap().inode;
    fs::write(h3.path("a.md"), half).unwrap();
    h3.stop();
    fs::rename(h3.path("a.md"), h3.path("b.md")).unwrap();
    save_by_rename(&h3.path("a.md"), WHOLE);
    h3.dev.files.keep(&rule).unwrap();
    assert!(
        h3.dev
            .files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.inode == old_k_inode),
        "keep must record displaced pre-stop inode when adopting byte-identical replacement"
    );
    h3.passes(4);
    assert!(
        h3.to_check().iter().any(|p| p == "b.md"),
        "renamed torn file must be held after keep adoption: {:?} {:?}",
        h3.lines(),
        h3.sent()
    );
    assert_eq!(live_with(&h3.world, half), 0);
}

#[cfg(unix)]
#[test]
fn direct_put_refuses_symlink_to_unsure_or_remembered_file() {
    let half = &WHOLE[..WHOLE.len() / 2];
    let mut h = Here::new(false);
    h.file("a.md", WHOLE);
    h.passes(2);
    fs::write(h.path("a.md"), half).unwrap();
    h.stop();

    let outside_dir = TempDir::new().unwrap();
    let outside = outside_dir.path().join("torn.md");
    let link = outside_dir.path().join("link.md");
    fs::rename(h.path("a.md"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    // 1. Before first walk (inode is in unsure).
    let err_unsure = h
        .dev
        .files
        .put(&link, &at("via_link.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            err_unsure,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put through symlink to unsure file must refuse: {err_unsure:?}"
    );
    assert_eq!(live_with(&h.world, half), 0);

    // 2. After first walk and Back confirmation (only held_id: remains).
    h.passes(4);
    assert_eq!(h.read("a.md").as_deref(), Some(WHOLE));
    assert_eq!(h.choose(None, HeldChoice::Read), 1);
    let err_rem = h
        .dev
        .files
        .put(&link, &at("via_link_after.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            err_rem,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put through symlink to remembered held_id must refuse: {err_rem:?}"
    );
    assert_eq!(live_with(&h.world, half), 0);
}

#[cfg(unix)]
#[test]
fn materialize_into_empty_path_refuses_non_atomic_fallback() {
    use crate::folder::seam::{NO_CLOBBER, NO_LINK};
    let h = Here::new(false);
    let id = h.world.file("fresh.md", WHOLE);
    h.dev._replica.pull();
    NO_CLOBBER.with(|on| on.set(true));
    NO_LINK.with(|on| on.set(true));
    let res = h
        .dev
        .files
        .materialize(&crate::Target::Entry(id), &mut |_| {});
    NO_CLOBBER.with(|on| on.set(false));
    NO_LINK.with(|on| on.set(false));
    assert!(
        res.is_err(),
        "materialize into an empty path must refuse rather than using non-atomic statat+rename_over"
    );
    assert!(!h.path("fresh.md").exists());
}

#[cfg(unix)]
#[test]
fn keep_remote_delete_does_not_unlink_same_size_same_mtime_edit() {
    let mut h = Here::new(false);
    let orig = b"0123456789abcdef";
    let edited = b"FEDCBA9876543210";
    assert_eq!(orig.len(), edited.len());
    let id = h.world.file("same.md", orig);
    h.dev._replica.pull();
    let rule = crate::keep::KeepRule {
        drive: DRIVE.to_owned(),
        folder: h.folder.path().to_path_buf(),
        below: None,
        pins: vec!["**".to_owned()],
    };
    h.dev.files.keep(&rule).unwrap();
    h.stop();
    delete_on_server(&h.world, &id);
    h.dev._replica.pull();

    // Right after reconcile_keep_unsure hashes the batch and clears unsure, simulate an
    // in-place edit with identical byte length and restored mtime before follow_drive runs.
    let target = h.path("same.md");
    let once = Arc::new(AtomicBool::new(false));
    let ran = Arc::clone(&once);
    h.dev.files.seam.after_keep_unsure = Some(Box::new(move |_| {
        if ran.swap(true, Ordering::SeqCst) {
            return;
        }
        use std::io::Write as _;
        use std::os::unix::fs::MetadataExt as _;
        let meta = fs::metadata(&target).unwrap();
        let ts = rustix::fs::Timestamps {
            last_access: rustix::fs::Timespec {
                tv_sec: meta.atime(),
                tv_nsec: meta.atime_nsec(),
            },
            last_modification: rustix::fs::Timespec {
                tv_sec: meta.mtime(),
                tv_nsec: meta.mtime_nsec(),
            },
        };
        let mut f = fs::OpenOptions::new().write(true).open(&target).unwrap();
        f.write_all(edited).unwrap();
        f.sync_data().unwrap();
        rustix::fs::futimens(&f, &ts).unwrap();
    }));

    let _ = h.dev.files.keep(&rule).unwrap();
    assert!(once.load(Ordering::SeqCst));
    assert_eq!(
        h.read("same.md").as_deref(),
        Some(&edited[..]),
        "same-size same-mtime concurrent edit must not be deleted by remote delete in keep"
    );
}

#[cfg(unix)]
#[test]
fn incomplete_disk_scan_does_not_settle_deferred_folder_holds() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut h = Here::pinned(false);
    let half = &WHOLE[..WHOLE.len() / 2];
    let (_bag_id, bag_held) = h.file_in("bag", "b.md", b"version one");
    let (_wrap_id, wrap_held) = h.file_in("wrap", "w.md", b"version one");
    h.passes(2);
    replace_on_server(&h.world, &bag_held, WHOLE);
    replace_on_server(&h.world, &wrap_held, WHOLE);
    fs::write(h.path("bag/b.md"), half).unwrap();
    fs::write(h.path("wrap/w.md"), half).unwrap();
    h.stop();
    h.passes(2);
    assert!(h.to_check().iter().any(|p| p == "bag/b.md"));
    assert!(h.to_check().iter().any(|p| p == "wrap/w.md"));

    // Rename bag -> bag renamed and make wrap/ + a sibling locked/ unreadable so
    // disk.incomplete == true while online (sent_ok stays true).
    fs::rename(h.path("bag"), h.path("bag renamed")).unwrap();
    let locked = h.path("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(h.path("wrap"), fs::Permissions::from_mode(0o000)).unwrap();

    h.passes(1);
    let _ = h.dev.files.on_round();
    let holds_during_incomplete = h.dev.files.local.holds(DRIVE).unwrap();
    let bag_still_differs = holds_during_incomplete
        .iter()
        .any(|hold| hold.file.path == "bag/b.md" && hold.why == HeldWhy::Differs);
    let wrap_still_differs = holds_during_incomplete
        .iter()
        .any(|hold| hold.file.path == "wrap/w.md" && hold.why == HeldWhy::Differs);
    let recreated = h.path("bag").exists();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(h.path("wrap"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir(&locked).unwrap();
    assert!(
        bag_still_differs,
        "incomplete disk scan must keep bag/b.md as Differs, not Missing: {holds_during_incomplete:?}"
    );
    assert!(
        wrap_still_differs,
        "incomplete disk scan must keep unreadable ancestor hold wrap/w.md as Differs: {holds_during_incomplete:?}"
    );
    assert!(
        !recreated,
        "incomplete disk scan must not settle deferred Differs hold into Missing and recreate bag/"
    );

    h.passes(4);
    assert_eq!(h.read("wrap/w.md").as_deref(), Some(half));
    assert_eq!(h.on_the_drive(&bag_held), Some(cid(WHOLE)));
    assert_eq!(h.on_the_drive(&wrap_held), Some(cid(WHOLE)));
    assert_eq!(live_with(&h.world, half), 0);
}

#[test]
fn sync_pins_checks_destination_drive_after_remote_cross_drive_move() {
    let mut h = Here::new(false);
    let a_id = h.world.file("a.md", WHOLE);
    let other_root = h.world.server.create_drive("owner", "other");
    h.dev._replica.pull();
    h.dev.files.subscribe_drives().unwrap();
    h.dev._replica.pull();

    let second = TempDir::new().unwrap();
    h.dev.files.set_folder("other", second.path()).unwrap();
    // Explicitly pin a.md under DRIVE.
    h.dev
        .files
        .pin(&crate::Target::Entry(a_id.clone()), &mut |_| {})
        .unwrap();
    h.passes(2);

    // Stop so both drives are unwalked; walk DRIVE only while "other" stays unwalked
    // (temporarily hide "other" folder during DRIVE's walk, then restore it).
    h.stop();
    let base = TempDir::new().unwrap();
    let hidden = base.path().join("other-hidden");
    fs::rename(second.path(), &hidden).unwrap();
    h.passes(2);
    fs::rename(&hidden, second.path()).unwrap();
    assert!(!h.dev.files.local.is_unwalked(DRIVE).unwrap());
    assert!(h.dev.files.local.is_unwalked("other").unwrap());

    // Remotely move the pinned entry from walked DRIVE onto unwalked "other".
    h.world
        .server
        .move_entry("owner", &a_id, &other_root, "moved.md");
    h.dev._replica.pull();
    h.dev.files.sync_pins(&mut |_| {}).unwrap();
    assert!(
        !second.path().join("moved.md").exists(),
        "sync_pins must check destination drive's unwalked state, not pin's source drive"
    );
}

#[cfg(unix)]
#[test]
fn remembered_holds_are_scoped_by_device_and_clear_only_when_settled() {
    use std::os::unix::fs::PermissionsExt as _;

    let half = &WHOLE[..WHOLE.len() / 2];
    let mut h = Here::new(false);
    let (_sub, sub_id) = h.file_in("sub", "intact.md", WHOLE);
    h.file("a.md", WHOLE);
    h.passes(2);
    let intact_inode = h.dev.files.local.seen(&sub_id).unwrap().unwrap().inode;

    // 1. Unread on an unreadable file (whose parent is searchable so its own per-file dev is
    // known) records a device-scoped wildcard held_id:, and verifying it intact in place once
    // permissions return clears that device-scoped wildcard automatically.
    h.stop();
    fs::set_permissions(h.path("sub/intact.md"), fs::Permissions::from_mode(0o000)).unwrap();
    h.passes(2);
    let real_dev = crate::local::held::dev_of(h.folder.path());
    assert!(
        h.dev
            .files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.inode == intact_inode && rem.dev == real_dev),
        "Unread on a stat-able file must record its known per-file dev in held_id:"
    );
    fs::set_permissions(h.path("sub/intact.md"), fs::Permissions::from_mode(0o644)).unwrap();
    h.passes(4);
    assert!(
        !h.dev
            .files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.inode == intact_inode),
        "verifying an Unread file intact in place must clear its device-scoped wildcard held_id:"
    );

    // 2. Device scoping: a remembered held_id: on a different device must not falsely block a
    // file with the same inode on this device, while a legacy 3-field entry (dev=0) still blocks.
    let outside = TempDir::new().unwrap();
    let other_dev_file = outside.path().join("fresh.md");
    fs::write(&other_dev_file, b"brand new file").unwrap();
    let fresh_sample = keeper_folder::stability::FileSample::of(&other_dev_file)
        .unwrap()
        .unwrap();
    let other_dev = real_dev ^ 0x1000_0001;
    let server = h.dev.files.at.server.clone();
    let domain = h.dev.files.at.domain.clone();
    let store_path = h.dev._state.path().join("files.sqlite");
    {
        let conn = rusqlite::Connection::open(&store_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![
                format!(
                    "held_id:{server}:{domain}:{other_dev}:{}:{}:{}",
                    fresh_sample.inode, fresh_sample.mtime_ns, fresh_sample.size
                ),
                cid(b"brand new file"),
            ],
        )
        .unwrap();
    }
    h.dev
        .files
        .put(&other_dev_file, &at("fresh.md"), &mut |_| {})
        .expect("remembered held_id on a different device must not block put");

    let legacy_file = outside.path().join("legacy.md");
    fs::write(&legacy_file, b"legacy torn").unwrap();
    let old_mtime = rustix::fs::Timestamps {
        last_access: rustix::fs::Timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 0,
        },
        last_modification: rustix::fs::Timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 0,
        },
    };
    let f = fs::OpenOptions::new()
        .write(true)
        .open(&legacy_file)
        .unwrap();
    rustix::fs::futimens(&f, &old_mtime).unwrap();
    drop(f);
    let legacy_sample = keeper_folder::stability::FileSample::of(&legacy_file)
        .unwrap()
        .unwrap();
    {
        let conn = rusqlite::Connection::open(&store_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![
                format!(
                    "held_id:{server}:{domain}:{}:{}:{}",
                    legacy_sample.inode, legacy_sample.mtime_ns, legacy_sample.size
                ),
                cid(b"legacy torn"),
            ],
        )
        .unwrap();
    }
    let legacy_err = h
        .dev
        .files
        .put(&legacy_file, &at("legacy.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            legacy_err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "legacy 3-field held_id must still be parsed and enforced: {legacy_err:?}"
    );

    // 3. Explicit clear_remembered_holds refuses while unwalked or while holds (including Back)
    // remain, then clears everything once the domain is completely settled.
    fs::write(h.path("a.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("a.md"), outside.path().join("moved-a.md")).unwrap();
    let while_unwalked = h.dev.files.clear_remembered_holds().unwrap_err();
    assert!(
        matches!(
            while_unwalked,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { .. })
        ),
        "clear_remembered_holds must refuse while unwalked: {while_unwalked:?}"
    );
    h.passes(4);
    assert_eq!(h.read("a.md").as_deref(), Some(WHOLE));
    let while_back = h.dev.files.clear_remembered_holds().unwrap_err();
    assert!(
        matches!(
            while_back,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "clear_remembered_holds must refuse while Back hold is unread: {while_back:?}"
    );
    assert_eq!(h.choose(None, HeldChoice::Read), 1);
    let cleared = h.dev.files.clear_remembered_holds().unwrap();
    assert!(
        cleared >= 2,
        "expected remembered holds to be cleared: {cleared}"
    );
    assert!(h.dev.files.local.remembered_holds().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn exdev_remote_delete_does_not_unlink_concurrent_save() {
    let mut h = Here::new(false);
    let id = h.file("a.md", WHOLE);
    h.passes(2);
    delete_on_server(&h.world, &id);

    // Force EXDEV when moving a.md into .keeper/ (simulating a nested mount inside the drive).
    let marker = h.folder.path().join(keeper_folder::volume::MARKER_DIR);
    let target = h.path("a.md");
    let fresh = b"fresh user save during exdev delete";
    let fired = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fired);
    h.dev.files.seam.before_exdev_unlink = Some(Box::new(move |_| {
        if !flag.swap(true, Ordering::SeqCst) {
            save_by_rename(&target, fresh);
        }
    }));
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker));
    h.passes(2);
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);

    assert!(fired.load(Ordering::SeqCst), "exdev path must have run");
    assert_eq!(
        h.read("a.md").as_deref(),
        Some(&fresh[..]),
        "concurrent save arriving before exdev unlink must never be deleted"
    );

    // Same-size same-mtime edit arriving before EXDEV isolation must be put back intact.
    let mut h2 = Here::new(false);
    let orig = b"0123456789abcdef";
    let edited = b"FEDCBA9876543210";
    let id2 = h2.file("same.md", orig);
    h2.passes(2);
    delete_on_server(&h2.world, &id2);
    let same_path = h2.path("same.md");
    {
        use std::io::Write as _;
        use std::os::unix::fs::MetadataExt as _;
        let meta = fs::metadata(&same_path).unwrap();
        let ts = rustix::fs::Timestamps {
            last_access: rustix::fs::Timespec {
                tv_sec: meta.atime(),
                tv_nsec: meta.atime_nsec(),
            },
            last_modification: rustix::fs::Timespec {
                tv_sec: meta.mtime(),
                tv_nsec: meta.mtime_nsec(),
            },
        };
        let mut f = fs::OpenOptions::new().write(true).open(&same_path).unwrap();
        f.write_all(edited).unwrap();
        f.sync_data().unwrap();
        rustix::fs::futimens(&f, &ts).unwrap();
    }
    let marker2 = h2.folder.path().join(keeper_folder::volume::MARKER_DIR);
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker2));
    h2.passes(2);
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    assert_eq!(
        h2.read("same.md").as_deref(),
        Some(&edited[..]),
        "same-size same-mtime edit must be restored on EXDEV path rather than deleted"
    );
}

#[cfg(unix)]
#[test]
fn direct_put_refuses_final_symlink_and_swap_during_unmark() {
    use keeper_ports::written::{MarkStays, WrittenMarks};

    let half = &WHOLE[..WHOLE.len() / 2];
    let mut h = Here::new(false);
    let target_id = h.file("target.md", WHOLE);
    h.file("torn.md", WHOLE);
    h.passes(2);
    fs::write(h.path("torn.md"), half).unwrap();
    h.stop();
    h.passes(4);
    assert!(h.to_check().iter().any(|p| p == "torn.md"));

    // (a) A final symlink (even targeting a clean file) must be refused by direct put.
    let outside = TempDir::new().unwrap();
    let benign = outside.path().join("benign.md");
    let link = outside.path().join("link.md");
    fs::write(&benign, b"benign text").unwrap();
    std::os::unix::fs::symlink(&benign, &link).unwrap();
    let link_err = h
        .dev
        .files
        .put(&link, &at("via_benign_link.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(link_err, crate::FilesError::PathRefused(_)),
        "direct put on a final symlink must be refused: {link_err:?}"
    );

    // (b) Flipping an intermediate directory symlink during unmark must not let stage_put
    // open the held file instead of the canonicalized benign file.
    let dir_a = outside.path().join("dir_a");
    let dir_b = outside.path().join("dir_b");
    fs::create_dir(&dir_a).unwrap();
    fs::create_dir(&dir_b).unwrap();
    fs::write(dir_a.join("src.md"), b"clean replacement").unwrap();
    fs::hard_link(h.path("torn.md"), dir_b.join("src.md")).unwrap();
    let alias = outside.path().join("alias");
    std::os::unix::fs::symlink(&dir_a, &alias).unwrap();

    struct FlipDirMark {
        alias: PathBuf,
        to: PathBuf,
    }
    impl WrittenMarks for FlipDirMark {
        fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
            let _ = fs::remove_file(&self.alias);
            std::os::unix::fs::symlink(&self.to, &self.alias).unwrap();
            Ok(())
        }
    }
    let with_flip = h.opened().with_marks(Arc::new(FlipDirMark {
        alias: alias.clone(),
        to: dir_b.clone(),
    }));
    let _ = with_flip.put(
        &alias.join("src.md"),
        &crate::Target::Entry(target_id.clone()),
        &mut |_| {},
    );
    assert_eq!(
        live_with(&h.world, half),
        0,
        "flipping directory symlink during unmark must never upload held bytes"
    );

    // (c) Swapping a held file onto a regular source path during unmark must be caught before upload.
    let regular = outside.path().join("regular.md");
    fs::write(&regular, b"clean again").unwrap();
    let held_src = h.path("torn.md");
    struct SwapFileMark {
        from: PathBuf,
        onto: PathBuf,
    }
    impl WrittenMarks for SwapFileMark {
        fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
            let tmp = self.onto.with_extension("swap");
            fs::hard_link(&self.from, &tmp).unwrap();
            fs::rename(&tmp, &self.onto).unwrap();
            Ok(())
        }
    }
    let with_swap = h.opened().with_marks(Arc::new(SwapFileMark {
        from: held_src,
        onto: regular.clone(),
    }));
    let swap_res = with_swap.put(&regular, &crate::Target::Entry(target_id), &mut |_| {});
    assert!(
        swap_res.is_err()
            || matches!(
                swap_res,
                Ok(ref r) if matches!(r.outcome, crate::PutOutcome::Dropped(_))
            ),
        "swapping held file onto source path during unmark must refuse or drop: {swap_res:?}"
    );
    assert_eq!(
        live_with(&h.world, half),
        0,
        "swapping held file during unmark must never upload held bytes"
    );
}

#[cfg(unix)]
#[test]
fn nested_mount_holds_survive_move_and_direct_put() {
    struct ResetDev;
    impl Drop for ResetDev {
        fn drop(&mut self) {
            crate::local::held::DEV_OVERRIDE.with(|ov| *ov.borrow_mut() = None);
        }
    }

    let half = &WHOLE[..WHOLE.len() / 2];
    let mut h = Here::new(false);
    let (_dir, _a_id) = h.file_in("nested", "a.md", WHOLE);
    let c_id = h.world.server.create_file(
        "owner",
        &_dir,
        "c.md",
        &h.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).unwrap(),
    );
    h.fetch("nested/c.md");
    h.passes(2);

    let root_dev = crate::local::held::dev_of(h.folder.path());
    let nested_dev = root_dev ^ 0x5555_0001;
    let nested_dir = h.path("nested");
    let nested_prefix = nested_dir.canonicalize().unwrap_or(nested_dir.clone());
    let _reset = ResetDev;
    crate::local::held::DEV_OVERRIDE.with(|ov| {
        *ov.borrow_mut() = Some(Box::new(move |p: &Path| {
            let p_real = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            (p.starts_with(&nested_dir) || p_real.starts_with(&nested_prefix)).then_some(nested_dev)
        }));
    });

    // (a) Differs hold on a nested mount moved within the same nested mount must stay blocked
    // in held, held_id:, and direct put.
    fs::write(h.path("nested/a.md"), half).unwrap();
    h.stop();
    h.passes(2);
    assert!(h.to_check().iter().any(|p| p == "nested/a.md"));
    fs::rename(h.path("nested/a.md"), h.path("nested/b.md")).unwrap();

    let put_moved = h
        .dev
        .files
        .put(&h.path("nested/b.md"), &at("direct_a.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            put_moved,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put of moved nested-mount held file must refuse: {put_moved:?}"
    );
    h.passes(4);
    assert!(
        h.to_check().iter().any(|p| p == "nested/b.md"),
        "moved nested-mount held file must be held at nested/b.md: {:?} {:?}",
        h.lines(),
        h.sent()
    );
    assert_eq!(live_with(&h.world, half), 0);

    // (b) Pre-stop unsure file on a nested mount moved before first walk must be refused by
    // direct put (both inside the unwalked drive and outside via unsure_all/held_id:), held
    // at its new name, and keep blocking after Back confirmation.
    let _ = c_id;
    fs::write(h.path("nested/c.md"), half).unwrap();
    h.stop();
    fs::rename(h.path("nested/c.md"), h.path("nested/d.md")).unwrap();
    let put_unsure = h
        .dev
        .files
        .put(&h.path("nested/d.md"), &at("direct_c.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            put_unsure,
            crate::FilesError::Local(
                keeper_files_api::local::LocalRefusal::Looking { .. }
                    | keeper_files_api::local::LocalRefusal::ToCheck { .. }
            )
        ),
        "direct put of moved nested-mount unsure file must refuse: {put_unsure:?}"
    );
    h.passes(4);
    assert!(
        h.to_check().iter().any(|p| p == "nested/d.md"),
        "moved nested-mount pre-stop file must be held at nested/d.md: {:?} {:?}",
        h.lines(),
        h.sent()
    );
    assert_eq!(live_with(&h.world, half), 0);
    // Confirm Back on nested/c.md and verify nested/d.md still refuses direct put via held_id:.
    assert!(h.choose(None, HeldChoice::Read) >= 1);
    let put_after_back = h
        .dev
        .files
        .put(&h.path("nested/d.md"), &at("direct_c2.md"), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(
            put_after_back,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::ToCheck { .. })
        ),
        "direct put of nested-mount held file must keep refusing after Back confirmation: {put_after_back:?}"
    );
    assert_eq!(live_with(&h.world, half), 0);
}

#[cfg(unix)]
#[test]
fn exdev_remote_delete_crash_and_failed_put_back_recover() {
    use std::os::unix::fs::PermissionsExt as _;

    // (a) When EXDEV isolation finds a same-size same-mtime edit and put_back fails because
    // the parent dir is temporarily read-only, the journal must remain in .keeper-sync, the
    // local isolated file must not match is_a_part (.keeper.<ULID>.tmp), and the next pass
    // after restoring permissions must recover the edited bytes intact.
    let mut h = Here::new(false);
    let orig = b"0123456789abcdef";
    let edited = b"FEDCBA9876543210";
    let id = h.file("a.md", orig);
    h.passes(2);
    delete_on_server(&h.world, &id);
    let a_path = h.path("a.md");
    {
        use std::io::Write as _;
        use std::os::unix::fs::MetadataExt as _;
        let meta = fs::metadata(&a_path).unwrap();
        let ts = rustix::fs::Timestamps {
            last_access: rustix::fs::Timespec {
                tv_sec: meta.atime(),
                tv_nsec: meta.atime_nsec(),
            },
            last_modification: rustix::fs::Timespec {
                tv_sec: meta.mtime(),
                tv_nsec: meta.mtime_nsec(),
            },
        };
        let mut f = fs::OpenOptions::new().write(true).open(&a_path).unwrap();
        f.write_all(edited).unwrap();
        f.sync_data().unwrap();
        rustix::fs::futimens(&f, &ts).unwrap();
    }
    let marker = h.folder.path().join(keeper_folder::volume::MARKER_DIR);
    let root_for_hook = h.folder.path().to_path_buf();
    let locked_once = Arc::new(AtomicBool::new(false));
    let locked_flag = Arc::clone(&locked_once);
    h.dev.files.seam.before_exdev_unlink = Some(Box::new(move |_| {
        if !locked_flag.swap(true, Ordering::SeqCst) {
            fs::set_permissions(&root_for_hook, fs::Permissions::from_mode(0o555)).unwrap();
        }
    }));
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker.clone()));
    h.passes(1);
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    h.dev.files.seam.before_exdev_unlink = None;
    fs::set_permissions(h.folder.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(locked_once.load(Ordering::SeqCst));

    let journals: Vec<_> = fs::read_dir(&marker)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("deleted.") && n.ends_with(".json"))
        .collect();
    assert_eq!(
        journals.len(),
        1,
        "failed EXDEV put_back must keep its recovery journal in .keeper-sync: {journals:?}"
    );
    let locals: Vec<_> = fs::read_dir(h.folder.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".keeper."))
        .collect();
    assert!(
        locals.iter().any(|n| n.starts_with(".keeper.rm.")),
        "EXDEV isolated file must live outside is_a_part (.keeper.rm.<ULID>.tmp): {locals:?}"
    );

    // Next pass replays the journal, restores the edited file beside a.md under a conflict-copy
    // name (matching non-EXDEV resolve_one semantics), and uploads the recovered bytes.
    h.passes(4);
    let restored: Vec<_> = fs::read_dir(h.folder.path())
        .unwrap()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| fs::read(e.path()).ok())
        .collect();
    assert!(
        restored.iter().any(|bytes| bytes.as_slice() == edited),
        "replay must restore edited file beside its path after failed EXDEV put_back: {restored:?}"
    );
    assert_eq!(
        live_with(&h.world, edited),
        1,
        "restored edited file must reach the drive"
    );
    let left_locals: Vec<_> = fs::read_dir(h.folder.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".keeper.rm."))
        .collect();
    assert!(
        left_locals.is_empty(),
        "isolated EXDEV file must not stay hidden after replay: {left_locals:?}"
    );
    let left_journals: Vec<_> = fs::read_dir(&marker)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("deleted."))
        .collect();
    assert!(
        left_journals.is_empty(),
        "journal must be removed after successful replay: {left_journals:?}"
    );

    // (b) Crash right after EXDEV isolation (crash_after_move = true) + restart recovery.
    let mut h2 = Here::new(false);
    let b_id = h2.file("b.md", WHOLE);
    h2.passes(2);
    delete_on_server(&h2.world, &b_id);
    let marker2 = h2.folder.path().join(keeper_folder::volume::MARKER_DIR);
    h2.dev
        .files
        .seam
        .crash_after_move
        .store(true, Ordering::SeqCst);
    h2.dev._replica.pull();
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker2.clone()));
    h2.dev.files.follow_remote().expect("follow");
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    h2.dev
        .files
        .seam
        .crash_after_move
        .store(false, Ordering::SeqCst);
    assert!(!h2.path("b.md").exists());
    let crashed_locals: Vec<_> = fs::read_dir(h2.folder.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".keeper.rm."))
        .collect();
    assert_eq!(
        crashed_locals.len(),
        1,
        "crash right after EXDEV isolation must leave .keeper.rm.<id>.tmp on disk: {crashed_locals:?}"
    );
    let crashed_journals: Vec<_> = fs::read_dir(&marker2)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("deleted.") && n.ends_with(".json"))
        .collect();
    assert_eq!(
        crashed_journals.len(),
        1,
        "crash right after EXDEV isolation must leave recovery journal: {crashed_journals:?}"
    );
    h2.passes(3);
    let remaining_locals: Vec<_> = fs::read_dir(h2.folder.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".keeper.rm."))
        .collect();
    assert!(
        remaining_locals.is_empty(),
        "restart replay must clean up intact isolated EXDEV file: {remaining_locals:?}"
    );
    let remaining_journals: Vec<_> = fs::read_dir(&marker2)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("deleted."))
        .collect();
    assert!(remaining_journals.is_empty());
}

#[cfg(unix)]
#[test]
fn put_refuses_absent_source_before_unmark_and_sends_the_queued_text_alone() {
    use keeper_ports::written::{MarkStays, WrittenMarks};

    let half = &WHOLE[..WHOLE.len() / 2];
    let mut h = Here::new(false);
    let target_id = h.file("target.md", WHOLE);
    h.file("torn.md", WHOLE);
    h.passes(2);
    fs::write(h.path("torn.md"), half).unwrap();
    h.stop();
    h.passes(4);
    assert!(h.to_check().iter().any(|p| p == "torn.md"));

    // (a) An initially absent source path must fail BEFORE unmark, so a file created at that
    // path during unmark can never reach stage_put.
    let outside = TempDir::new().unwrap();
    let late = outside.path().join("late.md");
    let unmark_ran = Arc::new(AtomicBool::new(false));
    struct CreateLateMark {
        from: PathBuf,
        late: PathBuf,
        ran: Arc<AtomicBool>,
    }
    impl WrittenMarks for CreateLateMark {
        fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
            if !self.ran.swap(true, Ordering::SeqCst) {
                fs::hard_link(&self.from, &self.late).unwrap();
            }
            Ok(())
        }
    }
    let with_late = h.opened().with_marks(Arc::new(CreateLateMark {
        from: h.path("torn.md"),
        late: late.clone(),
        ran: Arc::clone(&unmark_ran),
    }));
    let err = with_late
        .put(&late, &crate::Target::Entry(target_id), &mut |_| {})
        .unwrap_err();
    assert!(
        !unmark_ran.load(Ordering::SeqCst),
        "absent source must fail before calling unmark: {err:?}"
    );
    assert_eq!(
        live_with(&h.world, half),
        0,
        "absent source appearing during unmark must never upload held bytes"
    );

    // (b) What was queued is a text: another file of that text at the place sends it, as one
    // whose disk or inode has another number since a start does; another text is not sent.
    let body = b"queued bytes";
    for (name, then, sent) in [
        ("same", &body[..], crate::PutOutcome::Accepted),
        (
            "other",
            &b"another text"[..],
            crate::PutOutcome::Dropped(crate::Dropped::SourceChanged),
        ),
    ] {
        let queued_src = outside.path().join(name);
        fs::write(&queued_src, body).unwrap();
        h.offline(true);
        let to = at(&format!("{name}.md"));
        let queued = h.dev.files.put(&queued_src, &to, &mut |_| {}).unwrap();
        assert_eq!(queued.outcome, crate::PutOutcome::Queued);
        assert_eq!(h.dev.files.pending().unwrap().len(), 1);
        save_by_rename(&queued_src, then);
        h.offline(false);
        let flushed = h.dev.files.flush().unwrap();
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].outcome, sent, "{name}: {flushed:?}");
        assert_eq!(live_with(&h.world, body), 1, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn cross_volume_same_inode_wildcard_and_dev_zero_release_do_not_bleed() {
    struct ResetDev;
    impl Drop for ResetDev {
        fn drop(&mut self) {
            crate::local::held::DEV_OVERRIDE.with(|ov| *ov.borrow_mut() = None);
        }
    }

    let mut h = Here::new(false);
    let a_id = h.file("a.md", WHOLE);
    h.passes(2);
    let seen_a = h.dev.files.local.seen(&a_id).unwrap().unwrap();
    let shared_inode = seen_a.inode;
    assert_ne!(shared_inode, 0);

    let root_dev = crate::local::held::dev_of(h.folder.path());
    let dev_b = root_dev ^ 0x2222_0002;
    let folder_b = h.folder.path().to_path_buf();
    let folder_b_real = folder_b.canonicalize().unwrap_or(folder_b.clone());
    let _reset = ResetDev;
    crate::local::held::DEV_OVERRIDE.with(|ov| {
        *ov.borrow_mut() = Some(Box::new(move |p: &Path| {
            let p_real = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            (p.starts_with(&folder_b) || p_real.starts_with(&folder_b_real)).then_some(dev_b)
        }));
    });

    // (a) Volume A recorded an unscoped wildcard (0, shared_inode, 0, 0) (e.g. from an
    // unreadable directory). Verifying clean a.md with the same inode number on Volume B
    // (dev_b) must NOT delete Volume A's (0, shared_inode, 0, 0) entry.
    h.stop();
    let server = h.dev.files.at.server.clone();
    let domain = h.dev.files.at.domain.clone();
    let store_path = h.dev._state.path().join("files.sqlite");
    {
        let conn = rusqlite::Connection::open(&store_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![
                format!("held_id:{server}:{domain}:0:{shared_inode}:0:0"),
                "sha256:volume-a-wild",
            ],
        )
        .unwrap();
    }
    h.passes(4);
    assert!(
        h.dev
            .files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.dev == 0 && rem.inode == shared_inode),
        "verifying clean inode N on volume B must not delete unscoped (0, N, 0, 0) from volume A"
    );

    // (b) Releasing a held note with unknown device (dev == 0) must NOT delete a known
    // device-scoped entry (dev_b, shared_inode, ...) belonging to volume B.
    {
        let conn = rusqlite::Connection::open(&store_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![
                format!(
                    "held_id:{server}:{domain}:{dev_b}:{shared_inode}:{}:{}",
                    seen_a.mtime_ns, seen_a.size
                ),
                seen_a.content_id.as_str(),
            ],
        )
        .unwrap();
    }
    h.dev.files.local.release_held_note(&seen_a, 0).unwrap();
    assert!(
        h.dev
            .files
            .local
            .remembered_holds()
            .unwrap()
            .iter()
            .any(|rem| rem.dev == dev_b && rem.inode == shared_inode),
        "dev == 0 release must not delete known device-scoped held_id: on volume B"
    );
}

#[cfg(unix)]
#[test]
fn exdev_staging_cleanup_dir_sync_and_conservative_replay_keep_journal() {
    use std::os::unix::fs::PermissionsExt as _;

    struct ResetDev;
    impl Drop for ResetDev {
        fn drop(&mut self) {
            crate::local::held::DEV_OVERRIDE.with(|ov| *ov.borrow_mut() = None);
            crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
        }
    }
    let _reset = ResetDev;

    // (a) EXDEV unlink must fsync the file's own parent directory BEFORE removing the journal
    // from .keeper-sync.
    let mut h = Here::new(false);
    let (_sub_dir, a_id) = h.file_in("sub", "a.md", WHOLE);
    h.passes(2);
    delete_on_server(&h.world, &a_id);
    let marker = h.folder.path().join(keeper_folder::volume::MARKER_DIR);
    let sub_path = h.path("sub");
    crate::folder::seam::DIR_SYNCS.with(|syncs| syncs.borrow_mut().clear());
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker.clone()));
    h.passes(2);
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    let syncs: Vec<PathBuf> = crate::folder::seam::DIR_SYNCS.with(|s| s.borrow().clone());
    let sub_idx = syncs.iter().position(|p| p == &sub_path);
    let last_marker_idx = syncs.iter().rposition(|p| p == &marker);
    assert!(
        matches!((sub_idx, last_marker_idx), (Some(s), Some(m)) if s < m),
        "EXDEV unlink must fsync parent directory ({}) before final journal removal sync ({}): {syncs:?}",
        sub_path.display(),
        marker.display()
    );

    // (b) Interrupted journal staging files must never be published into the drive folder as
    // conflict copies, and journal.<id>.tmp is cleaned up quietly.
    let stray_old = format!("deleted.{}.json.tmp", ulid::Ulid::new());
    let stray_new = format!("journal.{}.tmp", ulid::Ulid::new());
    fs::write(marker.join(&stray_old), b"{\"partial\":true}").unwrap();
    fs::write(marker.join(&stray_new), b"{\"partial\":true}").unwrap();
    h.passes(2);
    let published: Vec<_> = h.files();
    assert!(
        published.is_empty(),
        "staging files in .keeper-sync must never be published into drive folder: {published:?}"
    );
    assert!(
        !marker.join(&stray_new).exists(),
        "abandoned journal.<id>.tmp must be cleaned up"
    );

    // (c) Conservative replay: missing parent directory, mismatched mounted volume dev, and
    // transient journal read errors must ALL retain the recovery journal until conditions
    // recover, then fsync the parent directory before removing the journal.
    let mut h2 = Here::new(false);
    let (_sub2, b_id) = h2.file_in("sub", "b.md", WHOLE);
    h2.passes(2);
    delete_on_server(&h2.world, &b_id);
    let marker2 = h2.folder.path().join(keeper_folder::volume::MARKER_DIR);
    let sub2_path = h2.path("sub");
    let sub2_real = sub2_path.canonicalize().unwrap_or(sub2_path.clone());
    h2.dev
        .files
        .seam
        .crash_after_move
        .store(true, Ordering::SeqCst);
    h2.dev._replica.pull();
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker2.clone()));
    h2.dev.files.follow_remote().expect("follow");
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    h2.dev
        .files
        .seam
        .crash_after_move
        .store(false, Ordering::SeqCst);

    let list_journals = |m: &Path| -> Vec<String> {
        fs::read_dir(m)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("deleted.") && n.ends_with(".json"))
            .collect()
    };
    let initial_journals = list_journals(&marker2);
    assert_eq!(initial_journals.len(), 1);
    let journal_path = marker2.join(&initial_journals[0]);

    // (c1) Parent directory temporarily absent.
    let sub2_aside = h2.folder.path().join(".sub_absent");
    fs::rename(&sub2_path, &sub2_aside).unwrap();
    h2.passes(2);
    assert_eq!(
        list_journals(&marker2).len(),
        1,
        "missing parent directory during EXDEV replay must keep recovery journal"
    );

    // (c2) Empty mountpoint on a different volume device id (simulated unmounted nested volume).
    fs::create_dir(&sub2_path).unwrap();
    let real_dev = crate::local::held::dev_of(&sub2_path);
    let unmounted_dev = real_dev ^ 0x3333_0003;
    let sub2_match = sub2_path.clone();
    let sub2_real_match = sub2_real.clone();
    crate::local::held::DEV_OVERRIDE.with(|ov| {
        *ov.borrow_mut() = Some(Box::new(move |p: &Path| {
            let p_real = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            (p == sub2_match || p_real == sub2_real_match).then_some(unmounted_dev)
        }));
    });
    h2.passes(2);
    crate::local::held::DEV_OVERRIDE.with(|ov| *ov.borrow_mut() = None);
    fs::remove_dir(&sub2_path).unwrap();
    fs::rename(&sub2_aside, &sub2_path).unwrap();
    assert_eq!(
        list_journals(&marker2).len(),
        1,
        "unmounted volume (dev mismatch) during EXDEV replay must keep recovery journal"
    );

    // (c3) Transient I/O error reading journal file.
    fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o000)).unwrap();
    h2.passes(2);
    fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        list_journals(&marker2).len(),
        1,
        "unreadable journal file during replay must be kept rather than deleted"
    );

    // Once parent, volume, and journal are all readable again, replay cleans up and fsyncs sub/.
    crate::folder::seam::DIR_SYNCS.with(|syncs| syncs.borrow_mut().clear());
    h2.passes(3);
    assert!(list_journals(&marker2).is_empty());
    let left_locals: Vec<_> = fs::read_dir(&sub2_path)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".keeper.rm."))
        .collect();
    assert!(left_locals.is_empty());
    let replay_syncs: Vec<PathBuf> = crate::folder::seam::DIR_SYNCS.with(|s| s.borrow().clone());
    let r_sub_idx = replay_syncs.iter().position(|p| p == &sub2_path);
    let r_marker_idx = replay_syncs.iter().rposition(|p| p == &marker2);
    assert!(
        matches!((r_sub_idx, r_marker_idx), (Some(s), Some(m)) if s < m),
        "EXDEV replay must fsync parent directory before removing journal: {replay_syncs:?}"
    );

    // (d) On Unix, EXDEV remote delete must fail closed BEFORE isolating the file if `dir.id()`
    // reports dev == 0 (unknown volume device id).
    let mut h3 = Here::new(false);
    let (_sub3, c_id) = h3.file_in("sub", "c.md", WHOLE);
    h3.passes(2);
    delete_on_server(&h3.world, &c_id);
    let marker3 = h3.folder.path().join(keeper_folder::volume::MARKER_DIR);
    let sub3_path = h3.path("sub");
    let sub3_real = sub3_path.canonicalize().unwrap_or(sub3_path.clone());
    let sub3_match = sub3_path.clone();
    let sub3_real_match = sub3_real.clone();
    crate::local::held::DEV_OVERRIDE.with(|ov| {
        *ov.borrow_mut() = Some(Box::new(move |p: &Path| {
            let p_real = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            (p == sub3_match || p_real == sub3_real_match).then_some(0)
        }));
    });
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(marker3.clone()));
    h3.passes(2);
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    crate::local::held::DEV_OVERRIDE.with(|ov| *ov.borrow_mut() = None);
    assert_eq!(
        h3.read("sub/c.md").as_deref(),
        Some(WHOLE),
        "EXDEV delete with dev == 0 must fail closed before isolating file"
    );
    let isolated_on_zero: Vec<_> = fs::read_dir(&sub3_path)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".keeper.rm."))
        .collect();
    assert!(
        isolated_on_zero.is_empty(),
        "no .keeper.rm.* file may be created without non-zero local_dev: {isolated_on_zero:?}"
    );

    // (e) Legacy EXDEV journal without `local_dev` must be retained on Unix when `.keeper.rm.*`
    // returns ENOENT (ambiguous between completed delete and unmounted empty mountpoint).
    let legacy_id = ulid::Ulid::new();
    let legacy_journal = marker3.join(format!("deleted.{legacy_id}.json"));
    let legacy_json = serde_json::json!({
        "entry_id": c_id,
        "drive": DRIVE,
        "generation": h3.dev.files.local.folder_generation(DRIVE).unwrap().unwrap(),
        "path": "sub/c.md",
        "content_id": cid(WHOLE),
        "size": WHOLE.len(),
        "mtime_ns": "0",
        "inode": 1,
        "local_aside": format!(".keeper.rm.{legacy_id}.tmp"),
    });
    fs::write(&legacy_journal, serde_json::to_vec(&legacy_json).unwrap()).unwrap();
    h3.passes(2);
    assert!(
        legacy_journal.exists(),
        "legacy EXDEV journal without local_dev must be retained on ENOENT on Unix"
    );
}

#[cfg(unix)]
#[test]
fn queued_replace_validates_source_before_unmark_and_post_upload_errors_fail_closed() {
    use std::os::unix::fs::PermissionsExt as _;

    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, SignedUrl, StagedPut, UploadTarget,
        Uploaded,
    };
    use keeper_ports::written::{MarkStays, WrittenMarks};
    use keeper_ports::ReplicaError;

    struct CountMarks {
        called: Arc<AtomicBool>,
    }
    impl WrittenMarks for CountMarks {
        fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
            self.called.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    type CapturedHandoff = Arc<std::sync::Mutex<Option<(PathBuf, Vec<u8>)>>>;

    struct LockDirAfterUpload {
        inner: Arc<dyn ScopedFileTransfer>,
        dir_to_lock: PathBuf,
        armed: Arc<AtomicBool>,
        captured_handoff: CapturedHandoff,
    }
    impl ScopedFileTransfer for LockDirAfterUpload {
        fn stage_put(
            &self,
            file: &Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            let res = self
                .inner
                .stage_put(file, media_type, target, handoff, progress);
            if res.is_ok() && self.armed.swap(false, Ordering::SeqCst) {
                if let Some(path) = handoff {
                    if let Ok(bytes) = fs::read(path) {
                        *self.captured_handoff.lock().unwrap() = Some((path.to_path_buf(), bytes));
                    }
                }
                fs::set_permissions(&self.dir_to_lock, fs::Permissions::from_mode(0o000)).unwrap();
            }
            res
        }

        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn recover_put(
            &self,
            handoff: &Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.inner.recover_put(handoff, content_id, size)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            let res = self
                .inner
                .upload_proposal(file, media_type, target, progress);
            if res.is_ok() && self.armed.swap(false, Ordering::SeqCst) {
                fs::set_permissions(&self.dir_to_lock, fs::Permissions::from_mode(0o000)).unwrap();
            }
            res
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    // (a) Queued Replace whose Source was swapped before flush must NOT call unmark_for before
    // verifying the source file.
    let mut h = Here::new(false);
    let target_id = h.file("a.md", WHOLE);
    h.passes(2);
    let outside = TempDir::new().unwrap();
    let src = outside.path().join("replacement.md");
    let body = b"queued replacement bytes";
    fs::write(&src, body).unwrap();
    h.offline(true);
    let queued = h
        .dev
        .files
        .put(&src, &crate::Target::Entry(target_id), &mut |_| {})
        .unwrap();
    assert_eq!(queued.outcome, crate::PutOutcome::Queued);
    save_by_rename(&src, b"another text");
    h.offline(false);
    let unmark_called = Arc::new(AtomicBool::new(false));
    let with_marks = h.opened().with_marks(Arc::new(CountMarks {
        called: Arc::clone(&unmark_called),
    }));
    let flushed = with_marks.flush().unwrap();
    assert_eq!(flushed.len(), 1);
    assert_eq!(
        flushed[0].outcome,
        crate::PutOutcome::Dropped(crate::Dropped::SourceChanged)
    );
    assert!(
        !unmark_called.load(Ordering::SeqCst),
        "queued Replace must verify Source before calling unmark_for"
    );

    // (b) Post-stage_put symlink_metadata PermissionDenied in put.rs::commit must fail closed.
    let locked_dir = outside.path().join("locked_put");
    fs::create_dir(&locked_dir).unwrap();
    let queued_src = locked_dir.join("q.md");
    let q_body = b"queued body locked after stage";
    fs::write(&queued_src, q_body).unwrap();
    h.offline(true);
    let queued2 = h
        .dev
        .files
        .put(&queued_src, &at("q_out.md"), &mut |_| {})
        .unwrap();
    assert_eq!(queued2.outcome, crate::PutOutcome::Queued);
    h.offline(false);

    let state = h.dev._state.path().to_path_buf();
    let armed_put = Arc::new(AtomicBool::new(true));
    let captured_handoff = Arc::new(std::sync::Mutex::new(None));
    let wrapped_put: Arc<dyn ScopedFileTransfer> = Arc::new(LockDirAfterUpload {
        inner: transfer(&h.world, &state),
        dir_to_lock: locked_dir.clone(),
        armed: Arc::clone(&armed_put),
        captured_handoff: Arc::clone(&captured_handoff),
    });
    let files_put = Files::new(
        "http://stand-in",
        h.dev._replica.source(DOMAIN),
        Some(wrapped_put),
        &Layout::under(&state),
    )
    .unwrap()
    .with_receipt_wait(Duration::from_millis(500));
    crate::folder::seam::DIR_SYNCS.with(|syncs| syncs.borrow_mut().clear());
    let flush_res = files_put.flush();
    assert!(
        !armed_put.load(Ordering::SeqCst),
        "stage_put hook must have fired"
    );
    assert!(
        matches!(flush_res, Err(crate::FilesError::Storage(_))),
        "PermissionDenied from post-stage_put symlink_metadata must fail closed: {flush_res:?}"
    );
    assert_eq!(live_with(&h.world, q_body), 0);
    let release_syncs: Vec<PathBuf> = crate::folder::seam::DIR_SYNCS.with(|s| s.borrow().clone());
    assert!(
        release_syncs.iter().any(|p| p == &state),
        "release_handoff must fsync the handoff parent directory ({}): {release_syncs:?}",
        state.display()
    );

    // Even if the handoff receipt survived on disk (simulated power-loss resurrection or
    // failed unlink), a second flush while the source directory is STILL locked must NOT
    // promote the unverified staged handoff receipt without re-verifying the source.
    let (handoff_path, handoff_bytes) = captured_handoff
        .lock()
        .unwrap()
        .clone()
        .expect("stage_put wrote a handoff receipt");
    fs::write(&handoff_path, &handoff_bytes).unwrap();
    let second_flush_res = files_put.flush();
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(second_flush_res, Err(crate::FilesError::Storage(_))),
        "second flush with surviving handoff while source stays unreadable must not promote: {second_flush_res:?}"
    );
    assert_eq!(
        live_with(&h.world, q_body),
        0,
        "surviving handoff must not have been committed on second flush"
    );

    // Restore normal flush of q_body (with clean surviving handoff removed) so FIFO
    // stays clean and q_body commits cleanly once unlocked.
    let _ = fs::remove_file(&handoff_path);
    let third_flush = files_put.flush().expect("flush after unlock");
    assert_eq!(third_flush.len(), 1);
    assert_eq!(third_flush[0].outcome, crate::PutOutcome::Accepted);
    assert_eq!(live_with(&h.world, q_body), 1);

    // A surviving handoff goes on, though another file of that text lies at the place by now.
    let swapped_dir2 = outside.path().join("swapped_handoff2");
    fs::create_dir(&swapped_dir2).unwrap();
    let swapped_src2 = swapped_dir2.join("s2.md");
    let s2_body = b"second body swapped under handoff";
    fs::write(&swapped_src2, s2_body).unwrap();
    h.offline(true);
    let queued_s2 = h
        .dev
        .files
        .put(&swapped_src2, &at("s2_out.md"), &mut |_| {})
        .unwrap();
    assert_eq!(queued_s2.outcome, crate::PutOutcome::Queued);
    h.offline(false);
    let armed_s2 = Arc::new(AtomicBool::new(true));
    let cap_s2 = Arc::new(std::sync::Mutex::new(None));
    let wrapped_s2: Arc<dyn ScopedFileTransfer> = Arc::new(LockDirAfterUpload {
        inner: transfer(&h.world, &state),
        dir_to_lock: swapped_dir2.clone(),
        armed: Arc::clone(&armed_s2),
        captured_handoff: Arc::clone(&cap_s2),
    });
    let files_s2 = Files::new(
        "http://stand-in",
        h.dev._replica.source(DOMAIN),
        Some(wrapped_s2),
        &Layout::under(&state),
    )
    .unwrap()
    .with_receipt_wait(Duration::from_millis(500));
    let err_s2 = files_s2.flush();
    fs::set_permissions(&swapped_dir2, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(err_s2, Err(crate::FilesError::Storage(_))));
    let (s2_handoff_path, s2_handoff_bytes) = cap_s2
        .lock()
        .unwrap()
        .clone()
        .expect("stage_put wrote s2 handoff receipt");
    fs::write(&s2_handoff_path, &s2_handoff_bytes).unwrap();
    save_by_rename(&swapped_src2, s2_body);
    let sent_s2 = files_s2.flush().expect("flush swapped surviving handoff");
    assert_eq!(sent_s2.len(), 1);
    assert_eq!(sent_s2[0].outcome, crate::PutOutcome::Accepted);
    assert!(!s2_handoff_path.exists());
    assert_eq!(live_with(&h.world, s2_body), 1);

    // (c) Post-upload_proposal symlink_metadata PermissionDenied in review.rs::operation must fail
    // closed rather than returning WireOp.
    let prop_dir = outside.path().join("locked_prop");
    fs::create_dir(&prop_dir).unwrap();
    let prop_src = prop_dir.join("p.md");
    fs::write(&prop_src, b"proposal bytes").unwrap();
    let armed_prop = Arc::new(AtomicBool::new(true));
    let wrapped_prop: Arc<dyn ScopedFileTransfer> = Arc::new(LockDirAfterUpload {
        inner: transfer(&h.world, &state),
        dir_to_lock: prop_dir.clone(),
        armed: Arc::clone(&armed_prop),
        captured_handoff: Arc::new(std::sync::Mutex::new(None)),
    });
    let files_prop = Files::new(
        "http://stand-in",
        h.dev._replica.source(DOMAIN),
        Some(wrapped_prop),
        &Layout::under(&state),
    )
    .unwrap();
    let op_res = files_prop.operation(&Change::Put {
        file: prop_src,
        target: at("prop_out.md"),
    });
    fs::set_permissions(&prop_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !armed_prop.load(Ordering::SeqCst),
        "upload_proposal hook must have fired"
    );
    assert!(
        matches!(op_res, Err(crate::FilesError::Storage(_))),
        "PermissionDenied from post-upload_proposal symlink_metadata must fail closed: {op_res:?}"
    );
}

#[test]
fn private_holds_filtered_before_counts_token_truncation_and_choose() {
    use std::collections::HashMap;

    struct MapTexts(HashMap<String, Vec<u8>>);
    impl keeper_private::Texts for MapTexts {
        fn here(&self, _: keeper_private::At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
        fn fetch(
            &self,
            _: keeper_private::At<'_>,
            content: &str,
            _: u64,
            _: u64,
        ) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
    }

    let mut h = Here::pinned(false);
    let mut texts: HashMap<String, Vec<u8>> = HashMap::new();

    // Seed 205 private files sorting alphabetically before visible files (exceeding the 200-line
    // display cap), 1 unread file (absent from `texts`), 5 visible files, and 1 visible missing.
    let priv_count = 205usize;
    let vis_count = 5usize;
    let mut priv_names = Vec::with_capacity(priv_count);
    for i in 0..priv_count {
        let name = format!("p-{i:03}.md");
        let bytes = format!("---\ntags: [private]\n---\nsecret {i}\n").into_bytes();
        let id_str = cid(&bytes);
        texts.insert(id_str, bytes.clone());
        h.world.file(&name, &bytes);
        priv_names.push(name);
    }
    let unread_bytes = b"not cached anywhere for private door\n".to_vec();
    h.world.file("p-unread.md", &unread_bytes);

    let mut vis_names = Vec::with_capacity(vis_count);
    for i in 0..vis_count {
        let name = format!("z-vis-{i}.md");
        let bytes = format!("public original {i}\n").into_bytes();
        texts.insert(cid(&bytes), bytes.clone());
        h.world.file(&name, &bytes);
        vis_names.push(name);
    }
    let missing_bytes = b"public missing original\n".to_vec();
    texts.insert(cid(&missing_bytes), missing_bytes.clone());
    h.world.file("z-vis-missing.md", &missing_bytes);
    let former_bytes = b"former public deleted before stop\n".to_vec();
    texts.insert(cid(&former_bytes), former_bytes.clone());
    let former_id = h.world.file("z-loose-private.md", &former_bytes);

    // Pull and materialize all files, then delete `z-loose-private.md` on the drive so a local
    // file written at that path before the stop is held as `Loose` with private-only local bytes.
    h.passes(2);
    h.world.server.delete_entry("owner", &former_id);
    h.passes(2);

    // Damage files on disk BEFORE the simulated unclean stop so their ctimes precede the next
    // boot and post-stop look holds every one of them.
    let first_priv_bytes = b"---\ntags: [private]\n---\nsecret 0\n";
    for (i, name) in priv_names.iter().enumerate() {
        fs::write(
            h.path(name),
            format!("---\ntags: [private]\n---\nchanged {i}\n"),
        )
        .unwrap();
    }
    fs::write(h.path("p-unread.md"), b"changed unread local copy\n").unwrap();
    for (i, name) in vis_names.iter().enumerate() {
        fs::write(h.path(name), format!("public changed {i}\n")).unwrap();
    }
    // Truncate visible missing file so post-stop look removes and re-fetches it as Back.
    fs::write(h.path("z-vis-missing.md"), b"").unwrap();
    // Stray file carrying private manifest bytes (`Known::InDrive` -> HeldWhy::Stray).
    fs::write(h.path("z-stray-private.md"), first_priv_bytes).unwrap();
    // Local-only Loose file carrying `#private` bytes unknown to the manifest or `private.db`.
    fs::write(h.path("z-loose-private.md"), b"local #private loose note\n").unwrap();

    h.stop();

    // Wait for look and recovery to finish across all files.
    h.passes(4);

    // Unfiltered view sees all 213 to-check holds (205 private + 1 unread + 5 visible + 1 stray +
    // 1 loose) plus 1 visible Back.
    let raw_held = h.dev.files.held_files(DRIVE).unwrap().expect("raw held");
    assert_eq!(
        raw_held.to_check as usize,
        priv_count + 1 + vis_count + 2,
        "unfiltered view must still hold all to-check files: {raw_held:?}"
    );
    assert_eq!(raw_held.back, 1);

    let door = keeper_private::Door::new(None, Arc::new(MapTexts(texts)));
    let limited = h.opened().without_passes().behind(&door);

    // 1. Both held_files() and drive_card().held filter hidden holds BEFORE counts,
    // choice_token, and LINES (200) truncation.
    let held = limited.held_files(DRIVE).unwrap().expect("visible held");
    let card_held = limited
        .drive_card(DRIVE)
        .unwrap()
        .held
        .expect("card visible held");
    assert_eq!(held, card_held);
    assert_eq!(
        held.to_check as usize, vis_count,
        "private/unread/stray-private/loose-private holds must not be counted in to_check: {held:?}"
    );
    assert_eq!(held.missing, 0);
    assert_eq!(held.back, 1);
    assert_eq!(held.unread, 0);
    assert_eq!(held.coming, 0);
    let shown_paths: Vec<&str> = held.lines.iter().map(|l| l.path.as_str()).collect();
    for name in &vis_names {
        assert!(
            shown_paths.contains(&name.as_str()),
            "visible hold {name} past >200 private holds must appear on first page: {shown_paths:?}"
        );
    }
    assert!(shown_paths.contains(&"z-vis-missing.md"));
    assert!(
        !shown_paths.iter().any(|p| p.starts_with("p-")
            || *p == "z-stray-private.md"
            || *p == "z-loose-private.md"),
        "hidden paths leaked into held.lines: {shown_paths:?}"
    );
    assert_ne!(
        held.choice_token, raw_held.choice_token,
        "filtered choice_token must exclude private holds"
    );

    // 2. Named choose_held refuses private, unread, stray-private, and loose-private targets
    // without mutating.
    for hidden_path in [
        "p-000.md",
        "p-unread.md",
        "z-stray-private.md",
        "z-loose-private.md",
    ] {
        let res = limited.choose_held(DRIVE, Some(hidden_path), HeldChoice::Theirs, None);
        assert!(
            matches!(res, Err(crate::FilesError::Private)),
            "named choose_held on hidden {hidden_path} must be refused with Private, got {res:?}"
        );
    }
    assert!(
        h.path("z-stray-private.md").exists(),
        "refused stray-private file must remain on disk"
    );
    assert!(
        h.path("z-loose-private.md").exists(),
        "refused loose-private file must remain on disk"
    );

    // 3. Bulk choose_held with filtered choice_token updates ONLY visible holds and leaves all
    // hidden holds untouched.
    let chosen = limited
        .choose_held(DRIVE, None, HeldChoice::Theirs, Some(&held.choice_token))
        .expect("bulk choose on visible holds");
    assert_eq!(
        chosen as usize, vis_count,
        "bulk choose must count and mutate ONLY the visible holds"
    );
    let raw_after = h.dev.files.local.holds(DRIVE).unwrap();
    for hold in &raw_after {
        if hold.file.path.starts_with("p-") {
            assert_eq!(
                hold.why,
                HeldWhy::Differs,
                "private/unread hold {} must stay Differs",
                hold.file.path
            );
        } else if hold.file.path == "z-stray-private.md" {
            assert_eq!(
                hold.why,
                HeldWhy::Stray,
                "stray-private hold must stay Stray"
            );
        } else if hold.file.path == "z-loose-private.md" {
            assert_eq!(
                hold.why,
                HeldWhy::Loose,
                "loose-private hold must stay Loose"
            );
        } else if hold.file.path.starts_with("z-vis-") && hold.file.path != "z-vis-missing.md" {
            assert_eq!(
                hold.why,
                HeldWhy::Copy,
                "visible hold {} must advance to Copy",
                hold.file.path
            );
        }
    }
    assert!(
        h.path("z-stray-private.md").exists(),
        "bulk choose must not remove stray-private file"
    );
    assert!(
        h.path("z-loose-private.md").exists(),
        "bulk choose must not remove loose-private file"
    );
}

#[test]
fn private_edge_holds_and_looking_fail_closed_behind_door() {
    use std::collections::HashMap;

    struct MapTexts(HashMap<String, Vec<u8>>);
    impl keeper_private::Texts for MapTexts {
        fn here(&self, _: keeper_private::At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
        fn fetch(
            &self,
            _: keeper_private::At<'_>,
            content: &str,
            _: u64,
            _: u64,
        ) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
    }

    // Part 1: 0-byte stray .md removed or symlinked, Copy hold with failed identity/sample,
    // and HeldWhy::Unread on a non-taggable filename must all be hidden and refused behind a door.
    let mut h = Here::pinned(false);
    let mut texts: HashMap<String, Vec<u8>> = HashMap::new();

    let vis_bytes = b"visible original\n".to_vec();
    texts.insert(cid(&vis_bytes), vis_bytes.clone());
    h.world.file("z-vis-open.md", &vis_bytes);

    let copy_bad_bytes = b"copy bad original\n".to_vec();
    texts.insert(cid(&copy_bad_bytes), copy_bad_bytes.clone());
    let copy_bad_id = h.world.file("z-copy-bad.md", &copy_bad_bytes);

    let copy_gone_bytes = b"copy gone original\n".to_vec();
    texts.insert(cid(&copy_gone_bytes), copy_gone_bytes.clone());
    let copy_gone_id = h.world.file("z-copy-gone.md", &copy_gone_bytes);

    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png".to_vec();
    let png_id = h.world.file("photo.png", &png_bytes);

    h.passes(2);

    // Modify files before simulated stop so post-stop look holds them.
    fs::write(h.path("z-vis-open.md"), b"visible changed\n").unwrap();
    fs::write(h.path("z-copy-bad.md"), b"copy bad changed\n").unwrap();
    fs::write(h.path("z-copy-gone.md"), b"copy gone changed\n").unwrap();
    fs::write(h.path("z-empty-removed.md"), b"").unwrap();
    fs::write(h.path("z-empty-symlink.md"), b"").unwrap();
    h.stop();
    h.passes(4);

    // Move z-copy-bad.md and z-copy-gone.md to HeldWhy::Copy (without running a round that
    // sends them yet), then break their on-disk identity / remove the file.
    h.dev
        .files
        .choose_held(DRIVE, Some("z-copy-bad.md"), HeldChoice::Theirs, None)
        .unwrap();
    h.dev
        .files
        .choose_held(DRIVE, Some("z-copy-gone.md"), HeldChoice::Theirs, None)
        .unwrap();
    fs::write(
        h.path("z-copy-bad.md"),
        b"---\ntags: [private]\n---\nnow private\n",
    )
    .unwrap();
    fs::remove_file(h.path("z-copy-gone.md")).unwrap();

    // Remove the 0-byte stray .md and replace the second 0-byte stray .md with a symlink.
    fs::remove_file(h.path("z-empty-removed.md")).unwrap();
    #[cfg(unix)]
    {
        fs::remove_file(h.path("z-empty-symlink.md")).unwrap();
        std::os::unix::fs::symlink(h.path("z-vis-open.md"), h.path("z-empty-symlink.md")).unwrap();
    }
    #[cfg(not(unix))]
    {
        fs::remove_file(h.path("z-empty-symlink.md")).unwrap();
    }

    // Seed a HeldWhy::Unread row for the known non-taggable filename `photo.png`.
    h.sql(&format!(
        "INSERT OR REPLACE INTO held \
         (server, domain, drive, path, entry_id, why, content_id, size_bytes, mtime_ns, inode, failed) \
         VALUES ('http://stand-in', '{DOMAIN}', '{DRIVE}', 'photo.png', '{png_id}', '\"unread\"', '12345', 16, '1', '1', NULL)"
    ));
    let _ = (copy_bad_id, copy_gone_id);

    let door = keeper_private::Door::new(None, Arc::new(MapTexts(texts.clone())));
    let limited = h.opened().without_passes().behind(&door);

    let held = limited.held_files(DRIVE).unwrap().expect("visible held");
    assert_eq!(
        held.to_check, 1,
        "only z-vis-open.md should be counted in to_check: {held:?}"
    );
    assert_eq!(
        held.coming, 0,
        "Copy holds with failed identity/sample must not be counted in coming: {held:?}"
    );
    assert_eq!(
        held.missing, 0,
        "Copy holds with failed identity/sample must not be reclassified to missing: {held:?}"
    );
    assert_eq!(
        held.unread, 0,
        "HeldWhy::Unread must be excluded behind a door even for non-taggable filenames: {held:?}"
    );
    let shown: Vec<&str> = held.lines.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(shown, vec!["z-vis-open.md"], "unexpected lines: {held:?}");

    for hidden_path in [
        "z-empty-removed.md",
        "z-empty-symlink.md",
        "z-copy-bad.md",
        "z-copy-gone.md",
        "photo.png",
    ] {
        let res = limited.choose_held(DRIVE, Some(hidden_path), HeldChoice::Theirs, None);
        assert!(
            matches!(res, Err(crate::FilesError::Private)),
            "named choose_held on {hidden_path} must refuse with Private, got {res:?}"
        );
    }

    // Part 2: Formerly public .md now tagged private solely on disk must be excluded from
    // `looking` (`unsure` count) behind a door.
    let mut h2 = Here::pinned(false);
    let mut texts2: HashMap<String, Vec<u8>> = HashMap::new();
    let open_a = b"still public content\n".to_vec();
    let open_b = b"formerly public content\n".to_vec();
    texts2.insert(cid(&open_a), open_a.clone());
    texts2.insert(cid(&open_b), open_b.clone());
    h2.world.file("pub-still-open.md", &open_a);
    h2.world.file("pub-now-priv.md", &open_b);
    h2.passes(2);

    // Overwrite `pub-now-priv.md` with private content solely on disk before the stop.
    fs::write(
        h2.path("pub-now-priv.md"),
        b"---\ntags: [private]\n---\nprivate only on disk\n",
    )
    .unwrap();
    h2.stop();

    // Before passes run, both files sit in `unsure`.
    let raw_looking = h2
        .dev
        .files
        .held_files(DRIVE)
        .unwrap()
        .expect("raw looking")
        .looking
        .expect("raw looking text");
    assert!(
        raw_looking.contains("2 files are left."),
        "unfiltered looking should see both unsure files: {raw_looking}"
    );

    let door2 = keeper_private::Door::new(None, Arc::new(MapTexts(texts2)));
    let limited2 = h2.opened().without_passes().behind(&door2);
    let limited_looking = limited2
        .held_files(DRIVE)
        .unwrap()
        .expect("limited looking")
        .looking
        .expect("limited looking text");
    assert!(
        limited_looking.contains("1 file is left."),
        "formerly public .md tagged private on disk must not be counted in looking: {limited_looking}"
    );
}

#[test]
fn non_taggable_symlink_fails_closed_in_card_stats_and_holds() {
    use std::collections::HashMap;

    struct MapTexts(HashMap<String, Vec<u8>>);
    impl keeper_private::Texts for MapTexts {
        fn here(&self, _: keeper_private::At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
        fn fetch(
            &self,
            _: keeper_private::At<'_>,
            content: &str,
            _: u64,
            _: u64,
        ) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
    }

    let mut h = Here::pinned(false);
    let good_bytes = b"\x89PNG\r\n\x1a\ngood-image-bytes".to_vec();
    let photo_bytes = b"\x89PNG\r\n\x1a\nphoto-image-bytes".to_vec();
    let pin_only_bytes = b"\x89PNG\r\n\x1a\npin-only-image".to_vec();

    let good_id = h.world.file("good.png", &good_bytes);
    let photo_id = h.world.file("photo.png", &photo_bytes);
    let pin_only_id = h.world.file("pin-only.png", &pin_only_bytes);
    h.passes(2);

    // Pin all three explicitly so `pins` table holds each non-taggable entry.
    for id in [&good_id, &photo_id, &pin_only_id] {
        h.sql(&format!(
            "INSERT OR REPLACE INTO pins (server, domain, entry_id, drive, at_ms) \
             VALUES ('http://stand-in', '{DOMAIN}', '{id}', '{DRIVE}', 1000)"
        ));
    }

    // Modify both `good.png` and `photo.png` before a simulated stop so post-stop look holds both
    // as `Differs`.
    fs::write(h.path("good.png"), b"\x89PNG\r\n\x1a\ngood-modified").unwrap();
    fs::write(h.path("photo.png"), b"\x89PNG\r\n\x1a\nphoto-modified").unwrap();
    h.stop();
    h.passes(4);

    // Remove `pin-only.png` from `materialized` after passes finish so it exercises the
    // non-materialized present-pin branch in `visible_drive_card_stats`.
    h.sql(&format!(
        "DELETE FROM materialized WHERE entry_id = '{pin_only_id}'"
    ));

    // Replace non-taggable `photo.png` and `pin-only.png` with symlinks on Unix (or remove
    // `photo.png` and replace `pin-only.png` with a present non-regular directory on non-Unix).
    #[cfg(unix)]
    {
        fs::remove_file(h.path("photo.png")).unwrap();
        std::os::unix::fs::symlink(h.path("good.png"), h.path("photo.png")).unwrap();
        fs::remove_file(h.path("pin-only.png")).unwrap();
        std::os::unix::fs::symlink(h.path("good.png"), h.path("pin-only.png")).unwrap();
    }
    #[cfg(not(unix))]
    {
        fs::remove_file(h.path("photo.png")).unwrap();
        fs::remove_file(h.path("pin-only.png")).unwrap();
        fs::create_dir(h.path("pin-only.png")).unwrap();
    }

    let door = keeper_private::Door::new(None, Arc::new(MapTexts(HashMap::new())));
    let limited = h.opened().without_passes().behind(&door);

    let card = limited.drive_card(DRIVE).expect("drive_card");
    assert_eq!(
        card.materialized, 1,
        "symlinked non-taggable photo.png must be excluded from materialized count: {card:?}"
    );
    assert_eq!(
        card.materialized_bytes,
        good_bytes.len() as u64,
        "symlinked non-taggable photo.png must be excluded from materialized_bytes: {card:?}"
    );
    assert_eq!(
        card.pinned, 1,
        "symlinked non-taggable pins must be excluded from pinned count: {card:?}"
    );

    let held = card.held.expect("held");
    assert_eq!(
        held.to_check, 1,
        "symlinked non-taggable photo.png must be excluded from to_check: {held:?}"
    );
    let shown: Vec<&str> = held.lines.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(shown, vec!["good.png"], "unexpected held lines: {held:?}");

    let res = limited.choose_held(DRIVE, Some("photo.png"), HeldChoice::Theirs, None);
    assert!(
        matches!(res, Err(crate::FilesError::Private)),
        "named choose_held on symlinked non-taggable photo.png must refuse with Private, got {res:?}"
    );
}

#[test]
fn missing_hold_reappearing_as_symlink_or_private_is_hidden_behind_door() {
    use std::collections::HashMap;

    struct MapTexts(HashMap<String, Vec<u8>>);
    impl keeper_private::Texts for MapTexts {
        fn here(&self, _: keeper_private::At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
        fn fetch(
            &self,
            _: keeper_private::At<'_>,
            content: &str,
            _: u64,
            _: u64,
        ) -> Option<Vec<u8>> {
            self.0.get(content).cloned()
        }
    }

    let mut h = Here::pinned(false);
    let mut texts: HashMap<String, Vec<u8>> = HashMap::new();

    let absent_bytes = b"open absent original\n".to_vec();
    let priv_bytes = b"open before missing private\n".to_vec();
    let sym_bytes = b"open before missing symlink\n".to_vec();
    let target_bytes = b"ordinary target\n".to_vec();
    for b in [&absent_bytes, &priv_bytes, &sym_bytes, &target_bytes] {
        texts.insert(cid(b), b.clone());
    }
    h.world.file("z-missing-absent.md", &absent_bytes);
    h.world.file("z-missing-priv.md", &priv_bytes);
    h.world.file("z-missing-symlink.md", &sym_bytes);
    h.world.file("target.md", &target_bytes);
    h.passes(2);

    // Remove all three before a simulated stop while offline so post-stop look records all three
    // as `HeldWhy::Missing` (not fetched back yet).
    fs::remove_file(h.path("z-missing-absent.md")).unwrap();
    fs::remove_file(h.path("z-missing-priv.md")).unwrap();
    fs::remove_file(h.path("z-missing-symlink.md")).unwrap();
    h.stop();
    h.offline(true);
    h.passes(4);

    // Confirm all three are indeed `HeldWhy::Missing` in the unrestricted view.
    let raw_held = h.dev.files.held_files(DRIVE).unwrap().expect("raw held");
    let raw_missing: Vec<&str> = raw_held
        .lines
        .iter()
        .filter(|line| line.why == HeldWhy::Missing)
        .map(|line| line.path.as_str())
        .collect();
    assert_eq!(
        raw_missing,
        vec![
            "z-missing-absent.md",
            "z-missing-priv.md",
            "z-missing-symlink.md"
        ],
        "expected three Missing holds before reappearance: {raw_held:?}"
    );

    // Before the next walk, `z-missing-priv.md` reappears on disk as a `#private` file and
    // `z-missing-symlink.md` reappears as a symlink (or directory on non-Unix); `z-missing-absent.md`
    // stays truly absent.
    fs::write(
        h.path("z-missing-priv.md"),
        b"---\ntags: [private]\n---\nreappeared private\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(h.path("target.md"), h.path("z-missing-symlink.md")).unwrap();
    #[cfg(not(unix))]
    fs::create_dir(h.path("z-missing-symlink.md")).unwrap();

    let door = keeper_private::Door::new(None, Arc::new(MapTexts(texts)));
    let limited = h.opened().without_passes().behind(&door);

    let held = limited.held_files(DRIVE).unwrap().expect("limited held");
    assert_eq!(
        held.missing, 1,
        "reappeared symlink/private Missing holds must be excluded: {held:?}"
    );
    let shown: Vec<&str> = held.lines.iter().map(|line| line.path.as_str()).collect();
    assert_eq!(
        shown,
        vec!["z-missing-absent.md"],
        "only truly absent Missing hold should remain visible: {held:?}"
    );

    for hidden in ["z-missing-priv.md", "z-missing-symlink.md"] {
        let res = limited.choose_held(DRIVE, Some(hidden), HeldChoice::Theirs, None);
        assert!(
            matches!(res, Err(crate::FilesError::Private)),
            "named choose_held on reappeared {hidden} must refuse with Private, got {res:?}"
        );
    }
}
