//! Integration tests for Story 3.1 fail-early preflight and AD-23 space
//! calculator (`preflight.rs`, `space.rs`).
#![cfg(unix)]

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use keeper_migrate::journal::{Direction, JournalStore, RESERVE_BYTES};
use keeper_migrate::preflight::{
    find_mount_fs_type, parse_snapper_date, parse_unencrypted_hibernation, parse_unencrypted_swaps,
    run_preflight_with, run_preflight_with_lock, toml_sets_agents_server_url, EnvironmentProbe,
    HolderKind, HolderScan, PreflightBlocker, PreflightConfig, PreflightWarning, SnapshotBackend,
    SystemEnvironmentProbe,
};
use keeper_migrate::space::{
    calculate_space, calculate_space_with_sealed, rebuildable_webview_patterns, with_ad23_headroom,
    ExtraRoots, SpaceProbe, ONE_GIB, SEALED_OVERHEAD_BYTES, VERIFY_SIDECAR_HEADROOM_BYTES,
};

struct FixedSpaceProbe {
    free_by_root: HashMap<PathBuf, u64>,
    dev_by_root: HashMap<PathBuf, u64>,
    default_free: u64,
}

impl FixedSpaceProbe {
    fn uniform(free: u64) -> Self {
        Self {
            free_by_root: HashMap::new(),
            dev_by_root: HashMap::new(),
            default_free: free,
        }
    }
}

impl SpaceProbe for FixedSpaceProbe {
    fn available_space(&self, path: &Path) -> io::Result<u64> {
        Ok(self
            .free_by_root
            .get(path)
            .copied()
            .unwrap_or(self.default_free))
    }

    fn device_id(&self, path: &Path) -> io::Result<Option<u64>> {
        Ok(Some(self.dev_by_root.get(path).copied().unwrap_or(1)))
    }
}

struct StubEnvProbe {
    holders: HolderScan,
    warnings: Vec<PreflightWarning>,
}

impl EnvironmentProbe for StubEnvProbe {
    fn scan_open_holders(&self, _watch_roots: &[PathBuf], _skip_pids: &[u32]) -> HolderScan {
        self.holders.clone()
    }

    fn collect_warnings(&self, _watch_roots: &[PathBuf]) -> Vec<PreflightWarning> {
        self.warnings.clone()
    }
}

fn write_plain_sqlite_stub(path: &Path, len: usize) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    let mut bytes = vec![0x42_u8; len.max(16)];
    bytes[..16].copy_from_slice(b"SQLite format 3\0");
    std::fs::write(path, bytes).expect("write stub");
}

#[test]
fn unknown_files_and_symlinks_block_with_exact_path_and_zero_copying() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data");

    // Seed known stores plus three illegal entries: root unknown, nested unknown, symlink.
    write_plain_sqlite_stub(&data.join("keeper.db"), 4096);
    std::fs::write(data.join("mystery.bin"), b"unknown").expect("mystery");
    let nested = data.join("hq/servers/s1/tgdrive/surprise.txt");
    std::fs::create_dir_all(nested.parent().expect("nested parent")).expect("nested dir");
    std::fs::write(&nested, b"nope").expect("nested");
    std::os::unix::fs::symlink(data.join("keeper.db"), data.join("link.db")).expect("symlink");

    let cfg = PreflightConfig::new(&data, Direction::Forward);
    let report = run_preflight_with(
        &cfg,
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &StubEnvProbe {
            holders: HolderScan::default(),
            warnings: Vec::new(),
        },
    );

    assert!(!report.may_proceed());
    assert!(report.blockers.contains(&PreflightBlocker::UnknownStore {
        relative_path: "mystery.bin".to_owned(),
    }));
    assert!(report.blockers.contains(&PreflightBlocker::UnknownStore {
        relative_path: "hq/servers/s1/tgdrive/surprise.txt".to_owned(),
    }));
    assert!(report
        .blockers
        .contains(&PreflightBlocker::UnexpectedSymlink {
            relative_path: "link.db".to_owned(),
        }));
    // Zero files copied or staging dirs created on refusal.
    assert!(!data.join("protection").exists());
}

#[test]
fn space_calculator_counts_convertible_and_excludes_derived_and_rebuildable_webview() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let drive = dir.path().join("drive_a");
    let recordings = dir.path().join("recordings_ext");
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&drive).expect("drive");
    std::fs::create_dir_all(&recordings).expect("recordings");

    // Confirm Q4 = A: exactly 5 rebuildable WebView entries exist in manifest.
    let rebuildable_wv = rebuildable_webview_patterns();
    assert_eq!(rebuildable_wv.len(), 5);
    for expected in [
        "WebKitCache/",
        "CacheStorage/",
        "resourcemonitorthrottler/",
        "icondatabase/",
        "hsts-storage.sqlite",
    ] {
        assert!(rebuildable_wv.contains(expected), "missing {expected}");
    }

    // Convertible databases: keeper.db (10_000) + keeper.db-wal (2_000) + archive.db (8_000).
    write_plain_sqlite_stub(&data.join("keeper.db"), 10_000);
    std::fs::write(data.join("keeper.db-wal"), vec![1_u8; 2_000]).expect("wal");
    write_plain_sqlite_stub(&data.join("archive.db"), 8_000);

    // Derived databases (MUST BE EXCLUDED): *.search (50_000) and private.db (40_000).
    write_plain_sqlite_stub(&data.join("hq/servers/s1/tgdrive/ana.search"), 50_000);
    write_plain_sqlite_stub(&data.join("private.db"), 40_000);
    // Derived projection (MUST BE EXCLUDED): 30_000.
    write_plain_sqlite_stub(
        &data.join("hq/servers/s1/tgdrive/ana.projection/gen1.db"),
        30_000,
    );

    // Sealed file: config.json (100 bytes + 89 overhead).
    std::fs::write(data.join("config.json"), vec![b'x'; 100]).expect("config");

    // Named vs unnamed cache bodies in `files/cache/sha256/`.
    let files_dir = data.join("hq/servers/s1/tgdrive/ana.files");
    let named_hex = "a".repeat(64);
    let unnamed_hex = "b".repeat(64);
    std::fs::create_dir_all(files_dir.join("cache/sha256/aa")).expect("cache aa");
    std::fs::create_dir_all(files_dir.join("cache/sha256/bb")).expect("cache bb");
    std::fs::write(
        files_dir.join("cache/sha256/aa").join(&named_hex),
        vec![1_u8; 5_000],
    )
    .expect("named");
    std::fs::write(
        files_dir.join("cache/sha256/bb").join(&unnamed_hex),
        vec![2_u8; 99_000],
    )
    .expect("unnamed");
    let queue_json = format!(r#"[{{"content_id":"sha256:{named_hex}"}}]"#);
    std::fs::write(files_dir.join("files-queue.json"), &queue_json).expect("queue");

    // WebView: non-rebuildable `localstorage/` (3_000) counted; all 5 rebuildable (70_000) excluded!
    std::fs::create_dir_all(data.join("localstorage")).expect("ls");
    std::fs::write(data.join("localstorage/data.bin"), vec![3_u8; 3_000]).expect("ls data");
    for (rel, sz) in [
        ("WebKitCache/big.bin", 20_000_usize),
        ("CacheStorage/big.bin", 20_000),
        ("resourcemonitorthrottler/r.bin", 10_000),
        ("icondatabase/i.bin", 10_000),
        ("hsts-storage.sqlite", 10_000),
    ] {
        let p = data.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(p, vec![4_u8; sz]).expect("wv rebuildable");
    }

    // Bound drive: user note (7_000) counted; derived `.keeper/search.db` (60_000) and
    // `zone/.keeper/agents.db` (25_000) excluded!
    std::fs::write(drive.join("note.md"), vec![b'n'; 7_000]).expect("note");
    write_plain_sqlite_stub(&drive.join(".keeper/search.db"), 60_000);
    write_plain_sqlite_stub(&drive.join("zone/.keeper/agents.db"), 25_000);

    // External recordings: 4_000 counted.
    std::fs::write(recordings.join("clip.wav"), vec![5_u8; 4_000]).expect("rec");

    let extra = ExtraRoots {
        closed_folder_target: None,
        drive_folders: vec![drive],
        recording_dirs: vec![recordings],
    };

    let breakdown = calculate_space(
        &data,
        Direction::Forward,
        &extra,
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
    )
    .expect("calc");

    assert_eq!(breakdown.database_bytes, 10_000 + 2_000 + 8_000);
    assert_eq!(breakdown.largest_database_bytes, 12_000);
    assert_eq!(
        breakdown.verify_scratch_bytes,
        12_000 * 2 + VERIFY_SIDECAR_HEADROOM_BYTES
    );
    assert_eq!(
        breakdown.sealed_bytes,
        (100 + SEALED_OVERHEAD_BYTES) + (queue_json.len() as u64 + SEALED_OVERHEAD_BYTES)
    );
    assert_eq!(breakdown.named_cache_bytes, 5_000);
    assert_eq!(breakdown.skipped_unnamed_cache_bytes, 99_000);
    assert_eq!(breakdown.webview_bytes, 3_000);
    assert_eq!(breakdown.drive_bytes, 7_000);
    assert_eq!(breakdown.recording_bytes, 4_000);
    assert_eq!(
        breakdown.skipped_derived_bytes,
        50_000 + 40_000 + 30_000 + 70_000 + 60_000 + 25_000
    );

    let expected_needed = with_ad23_headroom(breakdown.total_base_bytes)
        + breakdown.largest_database_bytes
        + breakdown.verify_scratch_bytes
        + u64::try_from(RESERVE_BYTES).expect("reserve bytes fits u64");
    assert_eq!(breakdown.total_needed_bytes, expected_needed);

    // Boundary check: `needed - 1` fails with shortfall == 1; `needed` passes!
    let mut cfg = PreflightConfig::new(&data, Direction::Forward);
    cfg.extra_roots = extra;
    let env = StubEnvProbe {
        holders: HolderScan::default(),
        warnings: Vec::new(),
    };
    let short = run_preflight_with(&cfg, &FixedSpaceProbe::uniform(expected_needed - 1), &env);
    assert!(!short.may_proceed());
    assert!(short.blockers.iter().any(|b| matches!(
        b,
        PreflightBlocker::InsufficientSpace {
            shortfall_bytes: 1,
            ..
        }
    )));

    let exact = run_preflight_with(&cfg, &FixedSpaceProbe::uniform(expected_needed), &env);
    assert!(
        exact.may_proceed(),
        "exact needed bytes must pass: {:?}",
        exact.blockers
    );
    assert_eq!(
        exact.inventory.convertible_databases,
        vec!["archive.db", "keeper.db"]
    );
    assert_eq!(
        exact.inventory.skipped_derived_databases,
        vec!["hq/servers/s1/tgdrive/ana.search", "private.db"]
    );
}

#[test]
fn real_second_process_holding_file_and_flock_blocks_with_program_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data");
    let db_path = data.join("keeper.db");
    let lock_path = data.join("keeper.lock");
    write_plain_sqlite_stub(&db_path, 4096);
    std::fs::write(&lock_path, "holder-demo, pid 999999\n").expect("lock file");

    // Spawn a real second OS process that opens `keeper.db` AND holds an
    // exclusive flock on `keeper.lock` until killed.
    let mut child = Command::new("python3")
        .arg("-c")
        .arg(
            "import fcntl, sys, time; \
             f1 = open(sys.argv[1], 'rb'); \
             f2 = open(sys.argv[2], 'r+b'); \
             fcntl.flock(f2.fileno(), fcntl.LOCK_EX); \
             print('READY', flush=True); \
             time.sleep(60)",
        )
        .arg(&db_path)
        .arg(&lock_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn python3 holder");

    // Wait for READY line so fd and flock are guaranteed held.
    {
        use std::io::BufRead as _;
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = io::BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read ready");
        assert_eq!(line.trim(), "READY");
    }

    let child_pid = child.id();
    let cfg = PreflightConfig::new(&data, Direction::Forward);
    let report = run_preflight_with(
        &cfg,
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &SystemEnvironmentProbe,
    );

    let _ = child.kill();
    let _ = child.wait();

    assert!(!report.may_proceed(), "open holder must block preflight");
    let has_flock_blocker = report.blockers.iter().any(|b| {
        matches!(
            b,
            PreflightBlocker::StoreHeldOpen(h)
                if h.kind == HolderKind::FileLock && h.path == lock_path
        )
    });
    assert!(
        has_flock_blocker,
        "expected FileLock blocker in {:?}",
        report.blockers
    );

    #[cfg(target_os = "linux")]
    {
        let has_proc_blocker = report.blockers.iter().any(|b| {
            matches!(
                b,
                PreflightBlocker::StoreHeldOpen(h)
                    if h.kind == HolderKind::OpenFile
                        && h.pid == Some(child_pid)
                        && !h.program.is_empty()
            )
        });
        assert!(
            has_proc_blocker,
            "expected /proc OpenFile blocker for pid {child_pid} in {:?}",
            report.blockers
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = child_pid;

    // Re-running preflight after holder exits:
    // - On Linux: no `StoreHeldOpen` (neither `FileLock` nor `/proc` `OpenFile`)
    //   may remain; if the host container has no non-dumpable same-UID daemons
    //   then `may_proceed()` is true, otherwise fail-closed `HolderScanIncomplete`
    //   is the sole remaining blocker.
    // - On non-Linux: `SystemEnvironmentProbe` must fail closed with
    //   `HolderScanIncomplete`.
    let _ = Duration::from_millis(0);
    let clean_report = run_preflight_with(
        &cfg,
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &SystemEnvironmentProbe,
    );
    #[cfg(target_os = "linux")]
    {
        assert!(
            !clean_report
                .blockers
                .iter()
                .any(|b| matches!(b, PreflightBlocker::StoreHeldOpen(_))),
            "after holder exits, no StoreHeldOpen blocker may remain: {:?}",
            clean_report.blockers
        );
        let baseline_incomplete = SystemEnvironmentProbe
            .scan_open_holders(std::slice::from_ref(&data), &[])
            .is_incomplete();
        if baseline_incomplete {
            assert!(
                clean_report
                    .blockers
                    .iter()
                    .all(|b| matches!(b, PreflightBlocker::HolderScanIncomplete { .. })),
                "only HolderScanIncomplete may remain on a host with non-dumpable same-UID procs: {:?}",
                clean_report.blockers
            );
        } else {
            assert!(
                clean_report.may_proceed(),
                "after holder exits, preflight should succeed: {:?}",
                clean_report.blockers
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    assert!(
        clean_report
            .blockers
            .iter()
            .any(|b| matches!(b, PreflightBlocker::HolderScanIncomplete { .. })),
        "non-Linux SystemEnvironmentProbe must fail closed: {:?}",
        clean_report.blockers
    );
}

#[test]
fn older_keeper_checks_and_warning_vs_blocker_separation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let user_keeper = dir.path().join("dot_keeper");
    let old_bin_dir = dir.path().join("bins");
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&user_keeper).expect("dot_keeper");
    std::fs::create_dir_all(old_bin_dir.join("before-0.9")).expect("before dir");
    write_plain_sqlite_stub(&data.join("keeper.db"), 4096);
    std::fs::write(
        user_keeper.join("local.toml"),
        "[agents]\nserver_url = \"http://127.0.0.1:4000\"\n",
    )
    .expect("toml");

    assert!(toml_sets_agents_server_url(
        "agents.server_url = \"https://a\""
    ));
    assert!(toml_sets_agents_server_url(
        "[agents]\nserver_url = \"https://a\""
    ));
    assert!(!toml_sets_agents_server_url(
        "[other]\nserver_url = \"https://a\""
    ));
    assert!(!toml_sets_agents_server_url(
        "# agents.server_url = \"https://a\""
    ));

    let mut cfg = PreflightConfig::new(&data, Direction::Forward);
    cfg.user_keeper_dir = Some(user_keeper);
    cfg.older_build_dirs = vec![old_bin_dir];

    let warnings = vec![
        PreflightWarning::OldSnapshots {
            backend: SnapshotBackend::Btrfs,
            count: 3,
            latest_label: Some("2026-10-01 12:00:00".to_owned()),
            root: PathBuf::from("/home"),
        },
        PreflightWarning::UnencryptedSwap {
            devices: vec!["/dev/nvme0n1p3".to_owned()],
        },
        PreflightWarning::UnencryptedHibernation {
            resume_target: "/dev/nvme0n1p3".to_owned(),
        },
    ];
    let env = StubEnvProbe {
        holders: HolderScan::default(),
        warnings: warnings.clone(),
    };

    let blocked = run_preflight_with(&cfg, &FixedSpaceProbe::uniform(100 * ONE_GIB), &env);
    assert!(!blocked.may_proceed());
    assert_eq!(
        blocked
            .blockers
            .iter()
            .filter(|b| matches!(b, PreflightBlocker::OlderKeeperCanStart { .. }))
            .count(),
        2
    );
    assert_eq!(blocked.warnings, warnings);

    // Clearing the older-keeper hazards leaves ONLY warnings -> `may_proceed() == true`!
    cfg.user_keeper_dir = None;
    cfg.older_build_dirs.clear();
    let allowed = run_preflight_with(&cfg, &FixedSpaceProbe::uniform(100 * ONE_GIB), &env);
    assert!(allowed.may_proceed(), "warnings must never block preflight");
    assert_eq!(allowed.warnings, warnings);

    // Pure Linux system-warning parsers.
    let swaps = "\
Filename\tType\tSize\tUsed\tPriority
/dev/zram0\tpartition\t4194300\t0\t100
/dev/dm-1\tpartition\t8388604\t0\t-2
/swapfile\tfile\t2097148\t0\t-3
";
    let plain_swaps = parse_unencrypted_swaps(swaps, |dev| dev == "/dev/dm-1");
    assert_eq!(plain_swaps, vec!["/swapfile"]);

    assert_eq!(
        parse_unencrypted_hibernation(
            "freeze mem disk",
            "[platform] shutdown reboot",
            "BOOT_IMAGE=/vmlinuz resume=/dev/nvme0n1p3 quiet",
            |_| false,
        ),
        Some("/dev/nvme0n1p3".to_owned())
    );
    assert_eq!(
        parse_unencrypted_hibernation(
            "freeze mem disk",
            "[disabled]",
            "resume=/dev/nvme0n1p3",
            |_| false,
        ),
        None
    );
    assert_eq!(
        parse_unencrypted_hibernation("freeze mem disk", "[platform]", "resume=/dev/dm-2", |d| d
            == "/dev/dm-2",),
        None
    );

    let mountinfo = "\
22 1 0:21 / / rw,relatime - ext4 /dev/sda1 rw
55 22 0:34 /@home /home rw,relatime - btrfs /dev/sda2 rw
77 55 0:35 / /home/my\\040user rw,relatime - zfs tank/home rw
";
    assert_eq!(
        find_mount_fs_type(mountinfo, Path::new("/home/my user/keeper")),
        Some((PathBuf::from("/home/my user"), "zfs".to_owned()))
    );
    assert_eq!(
        find_mount_fs_type(mountinfo, Path::new("/home/other/keeper")),
        Some((PathBuf::from("/home"), "btrfs".to_owned()))
    );
    assert_eq!(
        parse_snapper_date("<snapshot><date>2026-12-01 09:30:00</date></snapshot>"),
        Some("2026-12-01 09:30:00".to_owned())
    );
}

#[test]
fn sealed_trees_orphaned_sidecars_unknown_sdk_files_and_unreadable_roots_handled_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data");

    // 1. Managed Close::Sealed trees (`*.settings/` and `*.files/plans/`) MUST appear
    //    in inventory.sealed_files and in space.sealed_bytes, and `*.files/laid-by/`
    //    MUST appear in inventory.folder_entries and in space.other_folder_bytes.
    let settings_file = data.join("hq/servers/s1/tgdrive/ana.settings/theme.json");
    let plan_file = data.join("hq/servers/s1/tgdrive/ana.files/plans/p1.plan.json");
    let laid_queue =
        data.join("hq/servers/s1/tgdrive/ana.files/laid-by/0123456789abcdef/files-queue.json");
    let laid_body =
        data.join("hq/servers/s1/tgdrive/ana.files/laid-by/0123456789abcdef/cache/sha256/deadbeef");
    std::fs::create_dir_all(settings_file.parent().expect("settings parent"))
        .expect("settings dir");
    std::fs::create_dir_all(plan_file.parent().expect("plan parent")).expect("plans dir");
    std::fs::create_dir_all(laid_body.parent().expect("laid body parent")).expect("laid dir");
    std::fs::write(&settings_file, b"{\"theme\":\"dark\"}").expect("settings file");
    std::fs::write(&plan_file, b"{\"plan\":1}").expect("plan file");
    std::fs::write(&laid_queue, b"[]").expect("laid queue");
    std::fs::write(&laid_body, b"unsent-body").expect("laid body");

    let env = StubEnvProbe {
        holders: HolderScan::default(),
        warnings: Vec::new(),
    };
    let clean_cfg = PreflightConfig::new(&data, Direction::Forward);
    let clean = run_preflight_with(&clean_cfg, &FixedSpaceProbe::uniform(100 * ONE_GIB), &env);
    assert!(clean.may_proceed(), "expected clean: {:?}", clean.blockers);
    assert!(clean
        .inventory
        .sealed_files
        .contains(&"hq/servers/s1/tgdrive/ana.settings/theme.json".to_owned()));
    assert!(clean
        .inventory
        .sealed_files
        .contains(&"hq/servers/s1/tgdrive/ana.files/plans/p1.plan.json".to_owned()));
    assert!(clean
        .inventory
        .folder_entries
        .contains(&"hq/servers/s1/tgdrive/ana.files/laid-by".to_owned()));
    assert_eq!(clean.space.other_folder_bytes, 2 + 11);
    assert_eq!(
        clean.space.sealed_bytes,
        (16 + SEALED_OVERHEAD_BYTES) + (10 + SEALED_OVERHEAD_BYTES)
    );

    // 2. Orphaned `-wal` sidecar without owning DB blocks fail-closed.
    std::fs::write(data.join("keeper.db-wal"), b"orphan").expect("orphan wal");
    // 3. Unknown file inside `accounts/*/sdk/` blocks fail-closed.
    let sdk_stray = data.join("accounts/acc1/sdk/unexpected.txt");
    std::fs::create_dir_all(sdk_stray.parent().expect("sdk parent")).expect("sdk dir");
    std::fs::write(&sdk_stray, b"stray").expect("stray");
    // 4. Missing external drive root blocks fail-closed instead of being skipped.
    let mut bad_cfg = PreflightConfig::new(&data, Direction::Forward);
    bad_cfg
        .extra_roots
        .drive_folders
        .push(dir.path().join("missing_drive"));

    let blocked = run_preflight_with(&bad_cfg, &FixedSpaceProbe::uniform(100 * ONE_GIB), &env);
    assert!(!blocked.may_proceed());
    assert!(blocked
        .blockers
        .contains(&PreflightBlocker::OrphanedSidecar {
            relative_path: "keeper.db-wal".to_owned(),
        }));
    assert!(blocked.blockers.contains(&PreflightBlocker::UnknownStore {
        relative_path: "accounts/acc1/sdk/unexpected.txt".to_owned(),
    }));
    assert!(blocked
        .blockers
        .iter()
        .any(|b| matches!(b, PreflightBlocker::UnreadablePath { path, .. } if path.ends_with("missing_drive"))));
}

#[test]
fn reverse_and_rotate_space_accounts_for_kseal_files_and_sealed_queues() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let files_dir = data.join("hq/servers/s1/tgdrive/ana.files");
    let hex_a = "a".repeat(64);
    let hex_b = "b".repeat(64);
    std::fs::create_dir_all(files_dir.join("cache/sha256/aa")).expect("aa");
    std::fs::create_dir_all(files_dir.join("cache/sha256/bb")).expect("bb");
    std::fs::write(
        files_dir.join("cache/sha256/aa").join(&hex_a),
        vec![1_u8; 4_000],
    )
    .expect("a");
    std::fs::write(
        files_dir.join("cache/sha256/bb").join(&hex_b),
        vec![2_u8; 9_000],
    )
    .expect("b");
    std::fs::write(files_dir.join("files-queue.json.kseal"), vec![3_u8; 200]).expect("q kseal");
    std::fs::write(data.join("config.json.kseal"), vec![4_u8; 300]).expect("cfg kseal");

    let extra = ExtraRoots::default();
    // Without a sealing decoder, `.kseal` queue conservatively counts BOTH cache bodies.
    let conservative = calculate_space(
        &data,
        Direction::Back,
        &extra,
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
    )
    .expect("conservative");
    assert_eq!(conservative.named_cache_bytes, 4_000 + 9_000);
    assert_eq!(conservative.skipped_unnamed_cache_bytes, 0);
    assert_eq!(
        conservative.sealed_bytes,
        (200 - SEALED_OVERHEAD_BYTES) + (300 - SEALED_OVERHEAD_BYTES)
    );

    // With a sealing decoder, only the named cache digest `hex_a` is counted.
    let decoded_json = format!(r#"[{{"content_id":"sha256:{hex_a}"}}]"#).into_bytes();
    let reader = move |_p: &Path| Ok(decoded_json.clone());
    let decoded = calculate_space_with_sealed(
        &data,
        Direction::RotateRoot,
        &extra,
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        Some(&reader),
    )
    .expect("decoded");
    assert_eq!(decoded.named_cache_bytes, 4_000);
    assert_eq!(decoded.skipped_unnamed_cache_bytes, 9_000);
    assert_eq!(decoded.sealed_bytes, 200 + 300);
}

#[test]
fn preflight_recognizes_own_migration_run_lock_and_blocks_foreign_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&other).expect("other");
    write_plain_sqlite_stub(&data.join("keeper.db"), 4096);

    let store = JournalStore::new(&data);
    let own_lock = store.acquire_run_lock().expect("own lock");
    let other_lock = JournalStore::new(&other)
        .acquire_run_lock()
        .expect("other lock");

    let cfg = PreflightConfig::new(&data, Direction::Forward);
    let env = StubEnvProbe {
        holders: HolderScan::default(),
        warnings: Vec::new(),
    };

    // Without passing our own lock, preflight sees `protection/migration.lock` as held!
    let without_lock = run_preflight_with(&cfg, &FixedSpaceProbe::uniform(100 * ONE_GIB), &env);
    assert!(
        without_lock.blockers.iter().any(|b| matches!(
            b,
            PreflightBlocker::StoreHeldOpen(h) if h.kind == HolderKind::FileLock
        )),
        "held migration.lock must block when caller did not supply its guard: {:?}",
        without_lock.blockers
    );

    // Passing a lock from another `data_dir` must STILL block!
    let with_wrong_lock = run_preflight_with_lock(
        &cfg,
        Some(&other_lock),
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &env,
    );
    assert!(!with_wrong_lock.may_proceed());

    // Passing our own matching `MigrationRunLock` avoids false-positive on `migration.lock`.
    let with_own_lock = run_preflight_with_lock(
        &cfg,
        Some(&own_lock),
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &env,
    );
    assert!(
        with_own_lock.may_proceed(),
        "own migration.lock should not block preflight: {:?}",
        with_own_lock.blockers
    );

    // If `migration.lock` is unlinked and recreated by another holder while
    // `own_lock` is still open on the old inode, `own_lock` MUST NOT bypass
    // `flock` probing on the new live lock file!
    std::fs::remove_file(store.lock_path()).expect("unlink migration.lock");
    let replacement_lock = store.acquire_run_lock().expect("replacement lock");
    let with_stale_lock = run_preflight_with_lock(
        &cfg,
        Some(&own_lock),
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &env,
    );
    assert!(
        with_stale_lock.blockers.iter().any(|b| matches!(
            b,
            PreflightBlocker::StoreHeldOpen(h) if h.kind == HolderKind::FileLock
        )),
        "stale unlinked lock guard MUST NOT hide a new holder's migration.lock: {:?}",
        with_stale_lock.blockers
    );

    // Meanwhile passing the new live `replacement_lock` succeeds.
    let with_replacement = run_preflight_with_lock(
        &cfg,
        Some(&replacement_lock),
        &FixedSpaceProbe::uniform(100 * ONE_GIB),
        &env,
    );
    assert!(
        with_replacement.may_proceed(),
        "live replacement lock must pass preflight: {:?}",
        with_replacement.blockers
    );
}

#[test]
fn preflight_classifies_a2ui_store_schema_copies_and_cookies_without_blockers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path();
    std::fs::create_dir_all(data_dir.join("a2ui")).expect("a2ui dir");
    std::fs::create_dir_all(data_dir.join("localstorage")).expect("localstorage dir");
    write_plain_sqlite_stub(&data_dir.join("a2ui/a2ui.db"), 4096);
    std::fs::write(data_dir.join("a2ui/a2ui.db-wal"), b"wal").expect("a2ui.db-wal");
    std::fs::write(data_dir.join("a2ui/a2ui.db-shm"), b"shm").expect("a2ui.db-shm");
    std::fs::write(data_dir.join("a2ui/a2ui.db.v8"), b"SQLite format 3\0").expect("v8 copy");
    std::fs::write(data_dir.join("a2ui/a2ui.db.v8.part"), b"part").expect("v8 part");
    std::fs::write(
        data_dir.join("a2ui/a2ui.db.v8.part-journal"),
        b"part-journal",
    )
    .expect("v8 part-journal");
    std::fs::write(data_dir.join("cookies"), b"keeper_a2ui_save_place=[]").expect("cookies");

    let cfg = PreflightConfig::new(data_dir, Direction::Forward);
    let env = StubEnvProbe {
        holders: HolderScan::default(),
        warnings: Vec::new(),
    };
    let report = run_preflight_with(&cfg, &FixedSpaceProbe::uniform(100 * ONE_GIB), &env);
    assert!(
        report.may_proceed(),
        "D-118 preflight must accept a2ui.db, schema-step copies, cookies, and localstorage: {:?}",
        report.blockers
    );
    assert!(
        report
            .inventory
            .convertible_databases
            .contains(&"a2ui/a2ui.db".to_owned()),
        "{:?}",
        report.inventory.convertible_databases
    );
    for expected in [
        "a2ui/a2ui.db.v8",
        "a2ui/a2ui.db.v8.part",
        "a2ui/a2ui.db.v8.part-journal",
        "cookies",
        "localstorage",
    ] {
        assert!(
            report
                .inventory
                .folder_entries
                .contains(&expected.to_owned()),
            "missing {expected} in {:?}",
            report.inventory.folder_entries
        );
    }
}
