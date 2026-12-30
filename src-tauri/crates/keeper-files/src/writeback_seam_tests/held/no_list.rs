//! Post-stop recovery (`after_stop.rs`) when a drive's file list is revoked or
//! still arriving in parts: never mis-hold, wipe `seen`/`materialized`, clear
//! `unwalked`, abort with `FilesError::Row`, or delete local files/folders
//! until the list is whole.

use super::*;

fn drive_unit() -> keeper_ports::Unit {
    keeper_ports::Unit::of(
        crate::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    )
}

/// Revoked and partial drive lists keep an unwalked drive out of `may_walk` /
/// `may_look_on`, bail out of `look_at_rows` even with `awaited` puts and
/// active `flights` whose parent folder is absent from a partial list, and
/// resume cleanly once the list is whole.
#[test]
fn post_stop_revoked_and_partial_list_hold_look_and_flights_until_whole() {
    let mut here = Here::new(false);
    let a_id = here.file("a.md", WHOLE);
    let (sub_id, _b_id) = here.file_in("sub", "b.md", WHOLE);
    let fly_id = here.world.server.create_file(
        "owner",
        &sub_id,
        "fly.md",
        &here.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).expect("len"),
    );
    here.passes(2);

    // Record a first-time in-flight fetch for `sub/fly.md` (no `seen` row).
    here.sql(&format!(
        "INSERT INTO materialized(server, domain, entry_id, drive, content_id, revision, at_ms, fetch_tmp, fetch_done) \
         VALUES ('http://stand-in', '{DOMAIN}', '{fly_id}', '{DRIVE}', '{}', '1', 1, '.keeper.part', 0)",
        cid(WHOLE)
    ));

    // Queue a local new file offline so post-stop look also sees an `awaited` row.
    here.offline(true);
    fs::write(here.path("awaited.md"), b"queued before stop").expect("write awaited");
    here.pass();
    here.pass();
    here.offline(false);

    here.stop();
    let unit = drive_unit();

    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("unwalked"));
    assert!(!here
        .dev
        .files
        .local_store()
        .unsure(DRIVE)
        .expect("unsure")
        .is_empty());
    assert!(!here
        .dev
        .files
        .local_store()
        .flights(DRIVE)
        .expect("flights")
        .is_empty());
    assert!(!here.dev.files.pending().expect("pending").is_empty());

    // 1. Revoked drive list: not caught up, cannot walk, look bails without clearing state.
    here.dev._replica.revoke(unit.clone());
    here.dev._replica.alter("DELETE FROM files_entries");
    assert!(!here.dev.files.may_walk(DRIVE).expect("may_walk revoked"));
    assert!(!here.dev.files.may_look_on().expect("may_look_on revoked"));
    here.dev.files.on_round().expect("on_round while revoked");
    here.clock.fetch_add(6_000, Ordering::SeqCst);
    here.dev
        .files
        .write_back(&mut here.wb)
        .expect("write_back while revoked");

    assert!(
        here.wb.is_looking(),
        "unwalked revoked drive stays in looked_at"
    );
    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("still unwalked"));
    assert!(
        !here
            .dev
            .files
            .local_store()
            .unsure(DRIVE)
            .expect("unsure intact")
            .is_empty(),
        "unsure rows must not be cleared while revoked"
    );
    assert!(
        here.dev
            .files
            .local_store()
            .seen(&a_id)
            .expect("seen a")
            .is_some(),
        "seen row must not be wiped while revoked"
    );
    assert!(here.to_check().is_empty(), "zero false holds while revoked");
    assert!(here.sent().is_empty(), "zero ops sent while revoked");
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
    assert_eq!(
        here.read("awaited.md").as_deref(),
        Some(&b"queued before stop"[..])
    );

    // 2. Partial list: `sub` dir and `a.md` absent while `fly_id` row exists.
    //    Unguarded `flights` -> `path_of` would abort with `FilesError::Row`,
    //    and `entries_by_ids` would misclassify `a.md` as unknown.
    here.dev
        ._replica
        .subscribe(unit.clone())
        .expect("resubscribe");
    here.dev._replica.pull();
    here.dev._replica.come_in_parts(&unit, false);
    here.dev._replica.alter(&format!(
        "DELETE FROM files_entries WHERE id IN ('{sub_id}', '{a_id}')"
    ));
    assert!(!here.dev.files.may_walk(DRIVE).expect("may_walk partial"));
    assert!(!here.dev.files.may_look_on().expect("may_look_on partial"));
    here.dev.files.on_round().expect("on_round while partial");
    here.clock.fetch_add(6_000, Ordering::SeqCst);
    here.dev
        .files
        .write_back(&mut here.wb)
        .expect("write_back while partial");

    assert!(
        here.wb.is_looking(),
        "unwalked partial drive stays in looked_at"
    );
    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("still unwalked"));
    assert!(here
        .dev
        .files
        .local_store()
        .seen(&a_id)
        .expect("seen a")
        .is_some());
    assert!(here.to_check().is_empty(), "zero false holds while partial");
    assert!(here.sent().is_empty(), "zero ops sent while partial");

    // 3. Restoring the whole list lets post-stop recovery finish cleanly.
    here.dev._replica.come_in_parts(&unit, true);
    here.dev._replica.pull();
    assert!(here.dev.files.may_look_on().expect("may_look_on whole"));
    here.passes(4);
    assert!(!here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("walked"));
    assert!(here.to_check().is_empty());
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
}

/// Revocation firing inside `look_at_rows` right before `note_looks` commits
/// bails cleanly without wiping `seen`, clearing `unsure`, or recording holds.
#[test]
fn mid_look_revocation_before_note_looks_commits_nothing() {
    let mut here = Here::new(false);
    let a_id = here.file("a.md", WHOLE);
    here.passes(2);
    here.stop();

    let unit = drive_unit();
    let rep = Arc::clone(&here.dev._replica);
    let unit_hook = unit.clone();
    here.dev.files.seam.before_note_looks = Some(Box::new(move |_| {
        rep.revoke(unit_hook.clone());
        rep.alter("DELETE FROM files_entries");
    }));

    let looked = here.dev.files.look_after_a_stop().expect("look");
    assert_eq!(looked, Some(false));
    assert!(
        here.dev
            .files
            .local_store()
            .unsure(DRIVE)
            .expect("unsure")
            .iter()
            .any(|row| row.entry_id == a_id),
        "unsure must remain intact when revoked before note_looks"
    );
    assert!(here
        .dev
        .files
        .local_store()
        .seen(&a_id)
        .expect("seen")
        .is_some());
    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("unwalked"));
    assert!(here.to_check().is_empty());

    // Once the list returns whole, recovery completes cleanly.
    here.dev.files.seam.before_note_looks = None;
    here.dev._replica.subscribe(unit).expect("resubscribe");
    here.passes(3);
    assert!(!here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("walked"));
    assert_eq!(here.read("a.md").as_deref(), Some(WHOLE));
}

/// Revocation during `walk()` (`after_walk`) or inside `hold_strays` right
/// before `finish_walk` (`before_finish_walk`) leaves the drive unwalked,
/// commits zero holds, sends nothing, and does not pollute `judged`.
#[test]
fn mid_walk_and_mid_hold_strays_revocation_keeps_drive_unwalked_and_commits_no_holds() {
    let mut here = Here::new(false);
    let _a_id = here.file("a.md", WHOLE);
    here.passes(2);

    // Pre-stop stray empty file, bare folder, and non-empty file (judged `Goes`).
    fs::write(here.path("stray.md"), b"").expect("stray");
    fs::create_dir_all(here.path("extra_dir")).expect("extra_dir");
    fs::write(here.path("fresh.md"), b"new file written before stop").expect("fresh");
    here.stop();

    // Finish the row look while whole so `may_walk` is true while `is_unwalked` stays true.
    here.dev.files.look_after_a_stop().expect("look");
    assert!(here
        .dev
        .files
        .local_store()
        .unsure(DRIVE)
        .expect("unsure")
        .is_empty());
    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("unwalked"));

    let unit = drive_unit();

    // Subcase A: revoked right after `walk()`, before `follow_renamed`/`scan`/`hold_strays`.
    let rep = Arc::clone(&here.dev._replica);
    let unit_walk = unit.clone();
    here.dev.files.seam.after_walk = Some(Box::new(move |_| {
        rep.revoke(unit_walk.clone());
        rep.alter("DELETE FROM files_entries");
    }));
    here.clock.fetch_add(6_000, Ordering::SeqCst);
    here.dev
        .files
        .write_back(&mut here.wb)
        .expect("after_walk revoked");
    assert!(here.wb.is_looking());
    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("still unwalked"));
    assert!(
        here.to_check().is_empty(),
        "zero holds committed on after_walk revocation"
    );
    assert!(
        here.sent().is_empty(),
        "zero ops sent on after_walk revocation"
    );

    // Restore whole list and test Subcase B: partial arrival right before `finish_walk`.
    here.dev.files.seam.after_walk = None;
    here.dev
        ._replica
        .subscribe(unit.clone())
        .expect("resubscribe");
    here.dev._replica.pull();

    let rep = Arc::clone(&here.dev._replica);
    let unit_finish = unit.clone();
    here.dev.files.seam.before_finish_walk = Some(Box::new(move |_| {
        rep.come_in_parts(&unit_finish, false);
        rep.alter("DELETE FROM files_entries WHERE kind = 'file'");
    }));
    here.clock.fetch_add(6_000, Ordering::SeqCst);
    here.dev
        .files
        .write_back(&mut here.wb)
        .expect("before_finish_walk partial");
    assert!(here.wb.is_looking());
    assert!(here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("still unwalked"));
    assert!(
        here.to_check().is_empty(),
        "zero holds committed when list becomes partial before finish_walk"
    );
    assert!(here.sent().is_empty(), "zero ops sent before finish_walk");

    // Restore whole list and clear hook: next pass completes the walk and holds strays.
    here.dev.files.seam.before_finish_walk = None;
    here.dev._replica.come_in_parts(&unit, true);
    here.dev._replica.pull();
    here.passes(3);
    assert!(!here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("walked"));
    let held = here.to_check();
    assert!(
        held.iter().any(|p| p == "extra_dir"),
        "expected extra_dir held, got {held:?}"
    );
    assert!(
        held.iter().any(|p| p == "stray.md"),
        "expected stray.md held, got {held:?}"
    );
}

/// `mend_after_a_stop` (`send_copies` and `fetch_missing`) skips drives while
/// their file list is partial or revoked, never deleting local files on a
/// half-list `!lies_at`, never aborting on `listed` `FilesError::Row`, and
/// never dropping `Copy`/`Missing` holds until the list is whole.
#[test]
fn send_copies_and_fetch_missing_skip_drive_on_half_or_revoked_list() {
    let mut here = Here::new(false);
    let (sub_id, copy_id) = here.file_in("sub", "copy_me.md", WHOLE);
    let miss_id = here.world.server.create_file(
        "owner",
        &sub_id,
        "miss_me.md",
        &here.world.store.seed(WHOLE),
        u64::try_from(WHOLE.len()).expect("len"),
    );
    here.fetch("sub/miss_me.md");
    // Seed the torn bytes in another live entry on the drive so `lives()` would
    // consider `copy_me.md` safe to unlink if `send_copies` ran on a half-list.
    let torn = b"local torn bytes after stop";
    let _dup_id = here.world.file("elsewhere.md", torn);
    here.passes(2);

    fs::write(here.path("sub/copy_me.md"), torn).expect("tear copy_me");
    fs::remove_file(here.path("sub/miss_me.md")).expect("remove miss_me");
    here.stop();

    // Complete row look and first walk without running `mend_after_a_stop`.
    here.dev.files.look_after_a_stop().expect("look");
    here.clock.fetch_add(6_000, Ordering::SeqCst);
    here.dev.files.write_back(&mut here.wb).expect("walk");
    assert!(!here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("walked"));

    // Choose Theirs on `sub/copy_me.md` -> becomes `HeldWhy::Copy` waiting on `send_copies`.
    assert_eq!(here.choose(Some("sub/copy_me.md"), HeldChoice::Theirs), 1);
    let holds = here.dev.files.local_store().holds(DRIVE).expect("holds");
    assert!(holds
        .iter()
        .any(|h| h.file.path == "sub/copy_me.md" && h.why == HeldWhy::Copy));
    assert!(holds
        .iter()
        .any(|h| h.file.path == "sub/miss_me.md" && h.why == HeldWhy::Missing));

    let unit = drive_unit();

    // 1. Half-list: parent dir `sub` missing while file rows exist (`lies_at` false, `listed` Row error).
    here.dev._replica.come_in_parts(&unit, false);
    here.dev
        ._replica
        .alter(&format!("DELETE FROM files_entries WHERE id = '{sub_id}'"));
    here.dev
        .files
        .mend_after_a_stop()
        .expect("mend skips partial list");
    assert_eq!(
        here.read("sub/copy_me.md").as_deref(),
        Some(&torn[..]),
        "half-list must not delete local Copy file"
    );
    let holds = here
        .dev
        .files
        .local_store()
        .holds(DRIVE)
        .expect("holds partial");
    assert!(holds
        .iter()
        .any(|h| h.file.path == "sub/copy_me.md" && h.why == HeldWhy::Copy));
    assert!(holds
        .iter()
        .any(|h| h.file.path == "sub/miss_me.md" && h.why == HeldWhy::Missing));
    assert!(here
        .dev
        .files
        .local_store()
        .seen(&copy_id)
        .expect("seen copy")
        .is_some());
    assert!(here
        .dev
        .files
        .local_store()
        .seen(&miss_id)
        .expect("seen miss")
        .is_some());
    assert!(here.sent().is_empty());

    // 2. Revoked list: `mend_after_a_stop` also leaves local files and holds untouched.
    here.dev._replica.revoke(unit.clone());
    here.dev._replica.alter("DELETE FROM files_entries");
    here.dev
        .files
        .mend_after_a_stop()
        .expect("mend skips revoked list");
    assert_eq!(here.read("sub/copy_me.md").as_deref(), Some(&torn[..]));
    let holds = here
        .dev
        .files
        .local_store()
        .holds(DRIVE)
        .expect("holds revoked");
    assert!(holds
        .iter()
        .any(|h| h.file.path == "sub/copy_me.md" && h.why == HeldWhy::Copy));
    assert!(holds
        .iter()
        .any(|h| h.file.path == "sub/miss_me.md" && h.why == HeldWhy::Missing));

    // 3. Restoring the whole list lets `mend_after_a_stop` finish both holds.
    here.dev
        ._replica
        .subscribe(unit.clone())
        .expect("resubscribe");
    here.dev._replica.come_in_parts(&unit, true);
    here.dev._replica.pull();
    here.dev.files.mend_after_a_stop().expect("mend whole");
    assert_eq!(here.read("sub/copy_me.md").as_deref(), Some(WHOLE));
    assert_eq!(here.read("sub/miss_me.md").as_deref(), Some(WHOLE));
    assert_eq!(here.back(), vec!["sub/miss_me.md"]);
}

/// `take_away` (`take_folders`) never deletes an empty folder when the drive's
/// file list is partial or revoked, so a drive-owned folder that is missing
/// from a half/gone list stays intact on disk.
#[test]
fn take_away_refuses_to_remove_drive_owned_folder_when_list_is_partial_or_revoked() {
    let mut here = Here::new(false);
    let _a_id = here.file("a.md", WHOLE);
    here.passes(2);

    fs::create_dir_all(here.path("keepdir")).expect("mkdir keepdir");
    here.stop();
    here.passes(3);
    assert!(!here
        .dev
        .files
        .local_store()
        .is_unwalked(DRIVE)
        .expect("walked"));
    assert_eq!(here.to_check(), vec!["keepdir"]);

    // Another device creates `keepdir` on the drive so the drive owns it.
    let _keepdir_id = here
        .world
        .server
        .mkdir("owner", &here.world.root, "keepdir");
    let unit = drive_unit();

    // Partial list (folder not yet present in `files_entries`): must not remove `keepdir`.
    here.dev._replica.come_in_parts(&unit, false);
    assert_eq!(here.choose(Some("keepdir"), HeldChoice::Theirs), 0);
    assert!(
        here.path("keepdir").is_dir(),
        "partial list must not remove drive-owned empty folder"
    );
    assert_eq!(here.to_check(), vec!["keepdir"]);

    // Revoked list: must not remove `keepdir`.
    here.dev._replica.revoke(unit.clone());
    here.dev._replica.alter("DELETE FROM files_entries");
    assert_eq!(here.choose(Some("keepdir"), HeldChoice::Theirs), 0);
    assert!(
        here.path("keepdir").is_dir(),
        "revoked list must not remove drive-owned empty folder"
    );
    assert_eq!(here.to_check(), vec!["keepdir"]);

    // Whole list: `keepdir` resolves on the drive, so `take_away` still keeps it.
    here.dev
        ._replica
        .subscribe(unit.clone())
        .expect("resubscribe");
    here.dev._replica.come_in_parts(&unit, true);
    here.dev._replica.pull();
    assert_eq!(here.choose(Some("keepdir"), HeldChoice::Theirs), 0);
    assert!(here.path("keepdir").is_dir());
}

/// Revocation firing inside `look_at_rows` right at `seam.found` (after
/// `entries_by_ids`, before `is_anothers` / `take_empty`) bails before
/// unlinking a 0-byte file on disk.
#[test]
fn mid_look_revocation_at_found_does_not_unlink_zero_byte_file() {
    let mut here = Here::new(false);
    let a_id = here.file("a.md", WHOLE);
    here.passes(2);
    fs::write(here.path("a.md"), b"").expect("truncate to zero bytes");
    here.stop();

    let unit = drive_unit();
    let rep = Arc::clone(&here.dev._replica);
    here.dev.files.seam.found = Some(Box::new(move |_| {
        rep.revoke(unit.clone());
        rep.alter("DELETE FROM files_entries");
    }));

    let looked = here.dev.files.look_after_a_stop().expect("look");
    assert_eq!(looked, Some(false));
    assert!(
        here.path("a.md").is_file(),
        "0-byte file must not be unlinked by take_empty after mid-look revocation"
    );
    assert!(here
        .dev
        .files
        .local_store()
        .seen(&a_id)
        .expect("seen")
        .is_some());
    assert!(here.to_check().is_empty());
}
