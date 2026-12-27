//! Integration tests for Story 3.1 authenticated migration journal (`journal.rs`).
#![cfg(unix)]

use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use keeper_migrate::journal::{
    decode_and_verify, encode, inspect_prefix, Direction, JournalAuth, JournalError, JournalRecord,
    JournalStore, MigrationState, MountSwitchPhase, PlannedKind, RootRef, StoreJournalEntry,
    StoreStatus, RESERVE_BYTES,
};
use keeper_vault::{Dir, EntryKey, Folders, Platform, Protection, RecoveryKey, Vault};

fn make_vault(base: &Path) -> Vault {
    let env_dir = base.join("env");
    let latch_dir = base.join("latch");
    std::fs::create_dir_all(&env_dir).expect("env dir");
    std::fs::create_dir_all(&latch_dir).expect("latch dir");
    let entry = EntryKey::generate().expect("entry");
    let recovery = RecoveryKey::generate().expect("recovery");
    let mut prot = Protection::new(
        Platform::Linux,
        Folders {
            envelopes: Dir::open(&env_dir).expect("env"),
            latches: Dir::open(&latch_dir).expect("latch"),
        },
    );
    prot.create(&entry, &recovery, false)
        .map_err(|e| e.to_string())
        .expect("vault")
        .vault
}

#[test]
fn full_ad23_state_machine_and_post_live_rollback_refusal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data");
    let vault = make_vault(&dir.path().join("v1"));
    let jkey = vault.journal_key().expect("jkey");
    let store = JournalStore::new(&data);
    let mut lock = store.acquire_run_lock().expect("run lock");

    // Pre-allocate non-sparse 1 MiB headroom at PLANNED.
    store.reserve_room(&mut lock).expect("reserve");
    let reserve_meta = std::fs::metadata(store.reserve_path()).expect("reserve meta");
    let reserve_len = u64::try_from(RESERVE_BYTES).expect("reserve bytes fits u64");
    assert_eq!(reserve_meta.len(), reserve_len);
    assert!(
        reserve_meta.blocks() * 512 >= reserve_len,
        "migration.reserve must occupy real disk blocks (non-sparse)"
    );

    let mut cur = JournalRecord::planned(
        [0x11; 16],
        Direction::Forward,
        None,
        None,
        vec![StoreJournalEntry {
            logical_path: "keeper.db".to_owned(),
            kind: PlannedKind::Database,
            source_fingerprint: None,
            copy_path: None,
            copy_sha256_hex: None,
            old_backup_path: None,
            unsent_digest_hex: None,
            status: StoreStatus::Pending,
        }],
    );

    // Step 1: unkeyed PLANNED on clean unprotected install via `write_initial`.
    store
        .write_initial(&mut lock, &cur, &JournalAuth::UnkeyedPlanned)
        .expect("write initial planned");
    // Second `write_initial` MUST fail with `AlreadyExists` (never clobber an existing journal).
    assert!(matches!(
        store.write_initial(&mut lock, &cur, &JournalAuth::UnkeyedPlanned),
        Err(JournalError::AlreadyExists)
    ));
    let loaded = store
        .load_verified(&JournalAuth::UnkeyedPlanned)
        .expect("load planned");
    assert_eq!(loaded, cur);
    store
        .assert_rollback_allowed(&mut lock, &JournalAuth::UnkeyedPlanned)
        .expect("rollback ok");

    // Step 2: transition Planned (unkeyed) -> Keyed (TargetRoot authenticated).
    let auth = JournalAuth::TargetRoot {
        header: *vault.header(),
        key: &jkey,
    };
    let mut keyed = cur.clone();
    keyed.to_root = Some(RootRef::from_header(vault.header()));
    keyed.state = MigrationState::Keyed;
    store
        .advance(&mut lock, &cur, &keyed, &JournalAuth::UnkeyedPlanned, &auth)
        .expect("advance Planned -> Keyed");
    cur = keyed;

    let sequence = [
        MigrationState::Quiet,
        MigrationState::Copy,
        MigrationState::Verified,
        // Source modified after VERIFIED -> re-copy allowed (AD-23).
        MigrationState::Copy,
        MigrationState::Verified,
        MigrationState::Ready,
        // Source modified after READY -> re-copy allowed (AD-23).
        MigrationState::Copy,
        MigrationState::Verified,
        MigrationState::Ready,
        MigrationState::SwitchingStores { next_index: 0 },
        MigrationState::SwitchingStores { next_index: 1 },
        MigrationState::SwitchingMount {
            phase: MountSwitchPhase::UnmountStaging,
        },
        MigrationState::SwitchingMount {
            phase: MountSwitchPhase::OldAside,
        },
        MigrationState::SwitchingMount {
            phase: MountSwitchPhase::MakeBare,
        },
        MigrationState::SwitchingMount {
            phase: MountSwitchPhase::MountFinal,
        },
        MigrationState::BindingFolders,
        MigrationState::Pairing,
        MigrationState::VerifyLive,
        MigrationState::Live,
        MigrationState::OldRemoved,
    ];

    for next_state in sequence {
        let mut next = cur.clone();
        next.state = next_state.clone();
        store
            .advance(&mut lock, &cur, &next, &auth, &auth)
            .expect("legal advance");
        let verified = store.load_verified(&auth).expect("reload");
        assert_eq!(verified, next);
        if next.state.ordinal() < MigrationState::Live.ordinal() {
            store
                .assert_rollback_allowed(&mut lock, &auth)
                .expect("rollback allowed before LIVE");
        } else {
            assert!(
                matches!(
                    store.assert_rollback_allowed(&mut lock, &auth),
                    Err(JournalError::RollbackRefusedAfterLive)
                ),
                "rollback MUST be refused at {:?}",
                next.state
            );
        }
        cur = next;
    }

    // Illegal transitions refused (skips and regressions).
    for (from, to) in [
        (MigrationState::Planned, MigrationState::Copy),
        (MigrationState::Keyed, MigrationState::Ready),
        (MigrationState::Copy, MigrationState::Ready),
        (MigrationState::Ready, MigrationState::Live),
        (
            MigrationState::SwitchingStores { next_index: 0 },
            MigrationState::SwitchingStores { next_index: 2 },
        ),
        (
            MigrationState::SwitchingMount {
                phase: MountSwitchPhase::UnmountStaging,
            },
            MigrationState::SwitchingMount {
                phase: MountSwitchPhase::MountFinal,
            },
        ),
        (MigrationState::Live, MigrationState::VerifyLive),
        (MigrationState::Live, MigrationState::Ready),
        (MigrationState::OldRemoved, MigrationState::Live),
    ] {
        assert!(
            !from.can_transition_to(&to),
            "illegal transition {from:?} -> {to:?} must be refused"
        );
    }

    store.release_reserve(&mut lock).expect("release");
    assert!(!store.reserve_path().exists());
}

#[test]
fn mac_tamper_truncation_foreign_root_and_downgrade_are_all_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let v1 = make_vault(&dir.path().join("v1"));
    let v2 = make_vault(&dir.path().join("v2"));
    let j1 = v1.journal_key().expect("j1");
    let j2 = v2.journal_key().expect("j2");

    let auth1 = JournalAuth::TargetRoot {
        header: *v1.header(),
        key: &j1,
    };
    let auth2 = JournalAuth::TargetRoot {
        header: *v2.header(),
        key: &j2,
    };

    let mut rec = JournalRecord::planned(
        [0x22; 16],
        Direction::Forward,
        None,
        Some(RootRef::from_header(v1.header())),
        Vec::new(),
    );
    rec.state = MigrationState::Keyed;

    let framed = encode(&rec, &auth1).expect("encode");
    let prefix = inspect_prefix(&framed).expect("prefix");
    assert_eq!(prefix.version, 1);
    assert_eq!(prefix.auth_mode, 1);
    assert_eq!(
        decode_and_verify(&framed, &auth1, true).expect("valid"),
        rec
    );

    // 1. Every truncation length fails with TruncatedOrCorrupt.
    for cut in 0..framed.len() {
        let Err(err) = decode_and_verify(&framed[..cut], &auth1, true) else {
            panic!("cut={cut} must fail verification");
        };
        assert!(
            matches!(err, JournalError::TruncatedOrCorrupt),
            "cut={cut} gave unexpected {err:?}"
        );
    }

    // 2. Trailing byte fails with TruncatedOrCorrupt.
    let mut extended = framed.clone();
    extended.push(0x00);
    assert!(matches!(
        decode_and_verify(&extended, &auth1, true),
        Err(JournalError::TruncatedOrCorrupt)
    ));

    // 3. Bit flip in header, payload, and MAC is refused.
    for idx in [0, 4, 5, 10, 56, framed.len() - 40, framed.len() - 1] {
        let mut flipped = framed.clone();
        flipped[idx] ^= 0x01;
        assert!(
            decode_and_verify(&flipped, &auth1, true).is_err(),
            "bit flip at byte {idx} must fail verification"
        );
    }

    // 4. Unknown format version returns UnknownVersion.
    let mut bad_ver = framed.clone();
    bad_ver[4] = 99;
    assert!(matches!(
        decode_and_verify(&bad_ver, &auth1, true),
        Err(JournalError::UnknownVersion(99))
    ));

    // 5. Foreign installation/root key returns ForeignOrTampered.
    assert!(matches!(
        decode_and_verify(&framed, &auth2, true),
        Err(JournalError::ForeignOrTampered)
    ));

    // 6. Unauthenticated downgrade (`auth = 0`) is refused for Keyed, Back, RotateRoot,
    //    AND for Forward+Planned whenever protected evidence exists on disk.
    assert!(matches!(
        encode(&rec, &JournalAuth::UnkeyedPlanned),
        Err(JournalError::UnauthenticatedNotAllowed)
    ));
    let back_planned = JournalRecord::planned(
        [0x33; 16],
        Direction::Back,
        Some(RootRef::from_header(v1.header())),
        None,
        Vec::new(),
    );
    assert!(matches!(
        encode(&back_planned, &JournalAuth::UnkeyedPlanned),
        Err(JournalError::UnauthenticatedNotAllowed)
    ));
    // SourceRoot auth works cleanly for `Back` direction.
    let src_auth = JournalAuth::SourceRoot {
        header: *v1.header(),
        key: &j1,
    };
    let back_framed = encode(&back_planned, &src_auth).expect("encode back");
    assert_eq!(
        decode_and_verify(&back_framed, &src_auth, true).expect("verify back"),
        back_planned
    );

    let fwd_planned =
        JournalRecord::planned([0x44; 16], Direction::Forward, None, None, Vec::new());
    let unkeyed_bytes = encode(&fwd_planned, &JournalAuth::UnkeyedPlanned).expect("encode");
    assert_eq!(
        decode_and_verify(&unkeyed_bytes, &JournalAuth::UnkeyedPlanned, false).expect("clean ok"),
        fwd_planned
    );
    assert!(
        matches!(
            decode_and_verify(&unkeyed_bytes, &JournalAuth::UnkeyedPlanned, true),
            Err(JournalError::UnauthenticatedNotAllowed)
        ),
        "unauthenticated journal must be refused when protected evidence exists"
    );
}

#[test]
fn missing_journal_beside_encrypted_store_or_artifacts_refuses_new_run() {
    // 1. Clean plain install passes Forward check.
    let clean = tempfile::tempdir().expect("tempdir");
    let clean_data = clean.path().join("data");
    std::fs::create_dir_all(&clean_data).expect("data");
    std::fs::write(
        clean_data.join("keeper.db"),
        b"SQLite format 3\0rest_of_plain_db",
    )
    .expect("plain db");
    JournalStore::new(&clean_data)
        .check_absent_journal_for_new_run(Direction::Forward)
        .expect("clean plain data dir allowed");

    // 2. Encrypted (non-plain) keeper.db beside missing journal -> refused!
    let enc = tempfile::tempdir().expect("tempdir");
    let enc_data = enc.path().join("data");
    std::fs::create_dir_all(&enc_data).expect("data");
    std::fs::write(enc_data.join("keeper.db"), [0xAA_u8; 4096]).expect("enc db");
    assert!(matches!(
        JournalStore::new(&enc_data).check_absent_journal_for_new_run(Direction::Forward),
        Err(JournalError::MissingBesideEncryptedStores { .. })
    ));

    // 3. `.kseal` file beside missing journal -> refused!
    let kseal = tempfile::tempdir().expect("tempdir");
    let kseal_data = kseal.path().join("data");
    std::fs::create_dir_all(&kseal_data).expect("data");
    std::fs::write(kseal_data.join("config.json.kseal"), b"KSEA...").expect("kseal");
    assert!(matches!(
        JournalStore::new(&kseal_data).check_absent_journal_for_new_run(Direction::Forward),
        Err(JournalError::MissingBesideEncryptedStores { .. })
    ));

    // 4. Leftover staging artifact beside missing journal -> refused for Forward AND Back!
    let stage = tempfile::tempdir().expect("tempdir");
    let stage_data = stage.path().join("data");
    std::fs::create_dir_all(stage_data.join("protection")).expect("prot");
    std::fs::write(stage_data.join("protection/envelope"), b"KENV").expect("env");
    std::fs::write(stage_data.join("keeper.db.enc-new-1234"), [0xBB_u8; 64]).expect("stage");
    assert!(matches!(
        JournalStore::new(&stage_data).check_absent_journal_for_new_run(Direction::Back),
        Err(JournalError::MissingBesideEncryptedStores { .. })
    ));

    // 5. Mixed plain DB beside envelope -> refused for RotateRoot!
    let mixed = tempfile::tempdir().expect("tempdir");
    let mixed_data = mixed.path().join("data");
    std::fs::create_dir_all(mixed_data.join("protection")).expect("prot");
    std::fs::write(mixed_data.join("protection/envelope"), b"KENV").expect("env");
    std::fs::write(mixed_data.join("keeper.db"), b"SQLite format 3\0plain").expect("plain");
    assert!(matches!(
        JournalStore::new(&mixed_data).check_absent_journal_for_new_run(Direction::RotateRoot),
        Err(JournalError::MissingBesideEncryptedStores { .. })
    ));
}

#[test]
fn hard_linked_reserve_refused_without_mutating_live_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("protection")).expect("prot");

    let live_db = data.join("keeper.db");
    let sentinel = b"SQLite format 3\0LIVE_DB_BYTES_MUST_NOT_BE_TRUNCATED";
    std::fs::write(&live_db, sentinel).expect("seed live db");

    // Hostile hard-link `protection/migration.reserve` -> `keeper.db`.
    let store = JournalStore::new(&data);
    let mut lock = store.acquire_run_lock().expect("run lock");
    std::fs::hard_link(&live_db, store.reserve_path()).expect("hard link reserve");

    assert!(
        matches!(
            store.reserve_room(&mut lock),
            Err(JournalError::UnsafeReserveFile { .. })
        ),
        "reserve_room MUST refuse hard-linked migration.reserve"
    );
    assert_eq!(
        std::fs::read(&live_db).expect("read live db"),
        sentinel,
        "live database must not lose a single byte"
    );
    assert!(
        matches!(
            store.release_reserve(&mut lock),
            Err(JournalError::UnsafeReserveFile { .. })
        ),
        "release_reserve MUST refuse unlinking hard-linked migration.reserve"
    );
    assert_eq!(std::fs::read(&live_db).expect("read live db"), sentinel);
}

#[test]
fn run_lock_blocks_concurrent_migration_run_and_rejects_mismatched_store() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_a = dir.path().join("data_a");
    let data_b = dir.path().join("data_b");
    std::fs::create_dir_all(&data_a).expect("data_a");
    std::fs::create_dir_all(&data_b).expect("data_b");
    let store_a = JournalStore::new(&data_a);
    let store_b = JournalStore::new(&data_b);

    let mut lock_a = store_a.acquire_run_lock().expect("first lock");
    assert!(matches!(
        store_a.acquire_run_lock(),
        Err(JournalError::AlreadyRunning)
    ));

    // Using `lock_a` against `store_b` MUST fail with `MismatchedLock` across
    // every lock-gated mutation (write_initial, reserve_room, release_reserve).
    let rec = JournalRecord::planned([0x55; 16], Direction::Forward, None, None, Vec::new());
    assert!(matches!(
        store_b.write_initial(&mut lock_a, &rec, &JournalAuth::UnkeyedPlanned),
        Err(JournalError::MismatchedLock { .. })
    ));
    assert!(matches!(
        store_b.reserve_room(&mut lock_a),
        Err(JournalError::MismatchedLock { .. })
    ));
    assert!(matches!(
        store_b.release_reserve(&mut lock_a),
        Err(JournalError::MismatchedLock { .. })
    ));

    // Unlinking and recreating `migration.lock` while holding `lock_a` MUST
    // invalidate `lock_a` by `(dev, ino)` identity!
    std::fs::remove_file(store_a.lock_path()).expect("unlink lock");
    let mut lock_replacement = store_a
        .acquire_run_lock()
        .expect("replacement lock on fresh inode");
    assert!(
        matches!(
            store_a.write_initial(&mut lock_a, &rec, &JournalAuth::UnkeyedPlanned),
            Err(JournalError::MismatchedLock { .. })
        ),
        "stale unlinked lock must fail write_initial with MismatchedLock"
    );
    assert!(
        matches!(
            store_a.reserve_room(&mut lock_a),
            Err(JournalError::MismatchedLock { .. })
        ),
        "stale unlinked lock must fail reserve_room with MismatchedLock"
    );
    assert!(
        matches!(
            store_a.release_reserve(&mut lock_a),
            Err(JournalError::MismatchedLock { .. })
        ),
        "stale unlinked lock must fail release_reserve with MismatchedLock"
    );
    // Replacement lock on the live inode works cleanly.
    store_a
        .reserve_room(&mut lock_replacement)
        .expect("replacement reserve");
    store_a
        .release_reserve(&mut lock_replacement)
        .expect("replacement release");

    drop(lock_a);
    drop(lock_replacement);
    let _lock_a2 = store_a.acquire_run_lock().expect("re-acquire after drop");
}
