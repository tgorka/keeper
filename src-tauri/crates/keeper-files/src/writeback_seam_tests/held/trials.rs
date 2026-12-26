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
