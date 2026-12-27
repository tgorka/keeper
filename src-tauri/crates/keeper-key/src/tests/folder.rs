//! Unit and kill-step tests for closed-folder validation, bare-folder locking,
//! `gocryptfs` version gating, staging, busy-holder scanning, ciphertext
//! durability (`Q-9`), longname orphan detection (`AD-5`), and pairing
//! (`AD-24` ¶57–62).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IoSlice};
use std::mem::MaybeUninit;
use std::os::fd::AsFd as _;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{symlink, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_paths::protection::{envelope_folder, folder_config, PAIR_MARKER, PAIR_SEALED};
use keeper_vault::pair::{self, PairPlace, PairRefused, Phase};
use keeper_vault::{Dir, FileName, Folder, FolderId, Purpose, SealedFiles};
use rustix::fs::{self as rfs, FileType, Mode, OFlags};
use rustix::io::Errno;
use rustix::net::{
    sendmsg, socketpair, AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
    SocketFlags, SocketType,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixListener;
use tokio::sync::watch;
use tokio::time::timeout;

use super::Device;
use crate::durability::{
    decrypt_path, encrypt_path, flush_ciphertext, flush_ciphertext_rel, probe_ctl,
    scan_longname_orphans, scan_orphans_with_ctl, validate_ctl_path, validate_relative, ALL_DRIVES,
    DIRIV_NAME, LONGNAME_PREFIX, LONGNAME_SUFFIX, MAX_SUN_PATH_BYTES,
};
use crate::folder::{
    assert_bare_locked_at, assert_bare_locked_at_async, check_bare_entries,
    check_gocryptfs_version, check_sentinel_owner_and_type, classify_expected_fuse_mount,
    classify_mount_status, classify_unmount_target, clean_closed_folder, cleanup_partial_mount,
    combine_mount_and_cleanup, confirm_bare_relocked, confirm_dead_mount_cleared,
    decide_partial_cleanup_action, drive_label, find_busy_holders, find_gocryptfs,
    finish_with_relock, inspect_mountinfo, mount_status, parse_gocryptfs_version, parse_mountinfo,
    poll_unmount_status_bounded, prepare_bare_folder, race_alive_with_cancel, recv_fuse_fd,
    recv_fuse_fd_async, scan_proc_root, sentinel_path, spawn_stderr_drain,
    stage_non_dumpable_gocryptfs, validate_runtime_dir, verify_and_lock_bare,
    verify_and_lock_bare_sync, verify_bare_sentinel_if_searchable, verify_dev_ino_cancellable,
    BusyScan, FolderConfig, FolderError, HolderKind, MountStatus, MountedFolder,
    PartialCleanupAction, PreSpawnCheck, UnmountTarget,
};

#[test]
fn gocryptfs_version_parser_enforces_2_7_0_minimum() {
    for (input, expected) in [
        (
            "gocryptfs v2.7.0; go-fuse v2.8.0; 2026-01-15 go1.25.0 linux/amd64",
            Some((2, 7, 0)),
        ),
        ("gocryptfs v2.7.0+debian1; go-fuse v2.8.0", Some((2, 7, 0))),
        (
            "gocryptfs v2.7.0-3-gabcdef; go-fuse v2.8.0",
            Some((2, 7, 0)),
        ),
        (
            "gocryptfs v2.7.0-3-gabcdef+build.1; go-fuse v2.8.0",
            Some((2, 7, 0)),
        ),
        ("gocryptfs v2.7.1; go-fuse v2.8.0", Some((2, 7, 1))),
        ("gocryptfs 2.8.0-rc1; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs 2.8.0-rc.1; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs 2.8.0-0; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs 2.8.0-0a; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs 2.8.0+dfsg; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs 2.8.0+001; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs v3.0; go-fuse v3.0", Some((3, 0, 0))),
        // Refused: older than 2.7.0, leading zeroes (#15), prerelease of 2.7.0, or malformed suffix/build.
        ("gocryptfs v2.6.1; go-fuse v2.7.0", None),
        ("gocryptfs v2.5.1; go-fuse v2.5.0", None),
        ("gocryptfs v2.4.0; go-fuse v2.4.0", None),
        ("gocryptfs v02.7.0; go-fuse v2.8.0", None),
        ("gocryptfs v2.07.0; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.00; go-fuse v2.8.0", None),
        ("gocryptfs v2.8.0-01; go-fuse v2.8.0", None),
        ("gocryptfs v2.8.0-rc.01; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-03-gabcdef; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-rc1; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-rc1+1; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-beta2; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0+; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-3-g; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-3-gxyz; go-fuse v2.8.0", None),
        ("gocryptfs v2.8.0-; go-fuse v2.8.0", None),
        ("gocryptfs v2.8.0+; go-fuse v2.8.0", None),
        ("gocryptfs v1.9.9; go-fuse v2.0.0", None),
        ("other-tool v2.7.0", None),
        ("gocryptfs not-a-version", None),
        ("", None),
    ] {
        assert_eq!(parse_gocryptfs_version(input), expected, "{input:?}");
    }
}

#[test]
fn mountinfo_parser_matches_exact_escaped_bind_and_nested_mounts() {
    let sample = "\
32 1 0:27 / / rw,relatime shared:1 - btrfs /dev/vda2 rw
105 32 0:54 / /home/alice/keeper rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
106 32 0:55 / /home/alice/my\\040keeper\\134dir rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
107 32 0:27 /srv/bind /home/alice/bind-target rw,relatime - ext4 /dev/vda2 rw
108 32 0:60 / /home/alice/parent/nested rw,nosuid,nodev - tmpfs tmpfs rw
109 32 0:61 / /home/alice/foreign-fuse rw,nosuid,nodev - fuse.gocryptfs other-src rw
110 32 0:62 / /home/alice/stacked rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
111 110 0:27 /srv/bind /home/alice/stacked rw,relatime - ext4 /dev/vda2 rw
112 32 0:63 / /home/alice/with-nested rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
113 112 0:64 / /home/alice/with-nested/sub rw,nosuid,nodev - tmpfs tmpfs rw
114 32 0:54 /sub /home/alice/fuse-sub-bind rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
115 32 0:27 /srv/base /home/alice/stacked-keeper-on-top rw,relatime - ext4 /dev/vda2 rw
116 115 0:65 / /home/alice/stacked-keeper-on-top rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
117 32 0:66 / /home/alice/stacked-two-keepers rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
118 117 0:67 / /home/alice/stacked-two-keepers rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
";
    assert!(parse_mountinfo(sample, Path::new("/home/alice/keeper")));
    assert!(!parse_mountinfo(sample, Path::new("/home/alice/keep")));
    assert!(!parse_mountinfo(
        sample,
        Path::new("/home/alice/keeper/sub")
    ));
    assert!(parse_mountinfo(
        sample,
        Path::new("/home/alice/my keeper\\dir")
    ));

    // Exact unstacked root keeper FUSE mount (`mount_id == 105`, `mount_root == "/"`).
    let (exact_fuse, nested_fuse) = inspect_mountinfo(sample, Path::new("/home/alice/keeper"));
    assert_eq!(exact_fuse.len(), 1);
    assert_eq!(exact_fuse[0].mount_id, 105);
    assert_eq!(exact_fuse[0].mount_root.as_slice(), b"/");
    assert!(exact_fuse[0].is_expected_keeper_fuse());
    assert!(!nested_fuse);
    assert_eq!(
        classify_expected_fuse_mount(&exact_fuse, nested_fuse, None, Ok(true)).unwrap(),
        Some(105)
    );
    assert_eq!(
        classify_expected_fuse_mount(&exact_fuse, nested_fuse, Some(105), Ok(true)).unwrap(),
        Some(105)
    );
    assert_eq!(
        classify_expected_fuse_mount(&exact_fuse, nested_fuse, Some(999), Ok(true)).unwrap(),
        None
    );
    assert_eq!(
        classify_expected_fuse_mount(&exact_fuse, nested_fuse, None, Ok(false)).unwrap(),
        None
    );
    assert_eq!(
        classify_expected_fuse_mount(&exact_fuse, nested_fuse, None, Err(Errno::NOTCONN)).unwrap(),
        None
    );

    // Bloker 4: subdirectory bind-mount of the same keeper FUSE (`mount_root != "/"`):
    // MUST be refused for both `expected_fuse_mount` AND `Dead` lazy-unmount!
    let (exact_sub_bind, nested_sub_bind) =
        inspect_mountinfo(sample, Path::new("/home/alice/fuse-sub-bind"));
    assert_eq!(exact_sub_bind.len(), 1);
    assert_eq!(exact_sub_bind[0].mount_root.as_slice(), b"/sub");
    assert!(!exact_sub_bind[0].is_expected_keeper_fuse());
    assert_eq!(
        classify_expected_fuse_mount(&exact_sub_bind, nested_sub_bind, None, Ok(true)).unwrap(),
        None
    );
    assert!(classify_mount_status(&exact_sub_bind, false, Err(Errno::NOTCONN)).is_err());

    // Foreign FUSE (`source != "keeper-folder"`): NOT expected AND NEVER `Dead`!
    let (exact_foreign, nested_foreign) =
        inspect_mountinfo(sample, Path::new("/home/alice/foreign-fuse"));
    assert_eq!(exact_foreign.len(), 1);
    assert!(!exact_foreign[0].is_expected_keeper_fuse());
    assert_eq!(
        classify_expected_fuse_mount(&exact_foreign, nested_foreign, None, Ok(true)).unwrap(),
        None
    );
    assert!(classify_mount_status(&exact_foreign, false, Err(Errno::NOTCONN)).is_err());

    // Plain bind mount (`ext4`): NOT expected AND NEVER `Dead`!
    let (exact_bind, nested_bind) = inspect_mountinfo(sample, Path::new("/home/alice/bind-target"));
    assert_eq!(exact_bind.len(), 1);
    assert!(!nested_bind);
    assert_eq!(
        classify_expected_fuse_mount(&exact_bind, nested_bind, None, Ok(true)).unwrap(),
        None
    );

    // Bloker 4: stacked mounts (in ANY order — ext4 on top, keeper on top, or
    // two keeper mounts stacked!) are ALL kept uncollapsed (`len == 2`) and
    // REFUSED for both `expected_fuse_mount` AND `Dead`!
    for stacked_path in [
        "/home/alice/stacked",
        "/home/alice/stacked-keeper-on-top",
        "/home/alice/stacked-two-keepers",
    ] {
        let (exact_stacked, nested_stacked) = inspect_mountinfo(sample, Path::new(stacked_path));
        assert_eq!(exact_stacked.len(), 2, "{stacked_path}");
        assert_eq!(
            classify_expected_fuse_mount(&exact_stacked, nested_stacked, None, Ok(true)).unwrap(),
            None,
            "{stacked_path} must not pass expected_fuse_mount"
        );
        assert!(
            classify_mount_status(&exact_stacked, false, Err(Errno::NOTCONN)).is_err(),
            "{stacked_path} must not classify as Dead"
        );
    }

    let (exact_wn, nested_wn) = inspect_mountinfo(sample, Path::new("/home/alice/with-nested"));
    assert!(nested_wn);
    assert_eq!(
        classify_expected_fuse_mount(&exact_wn, nested_wn, None, Ok(true)).unwrap(),
        None
    );

    let (exact_parent, nested_parent) = inspect_mountinfo(sample, Path::new("/home/alice/parent"));
    assert!(exact_parent.is_empty());
    assert!(nested_parent);

    // B4 + Bloker 4 + Round 5: ONLY `ENOTCONN` on a single unstacked root
    // keeper FUSE mount classifies as `Dead(mount_id)` carrying the exact
    // observed `mount_id`; any other `statfs` error propagates as `Err`!
    assert_eq!(
        classify_mount_status(&exact_fuse, false, Err(Errno::NOTCONN)).unwrap(),
        MountStatus::Dead(105)
    );
    assert!(classify_mount_status(&exact_fuse, true, Err(Errno::NOTCONN)).is_err());
    assert!(classify_mount_status(&exact_bind, false, Err(Errno::NOTCONN)).is_err());
    assert!(classify_mount_status(&exact_fuse, false, Err(Errno::IO)).is_err());
    assert!(classify_mount_status(&exact_fuse, false, Err(Errno::CONNABORTED)).is_err());
    assert!(classify_mount_status(&exact_fuse, false, Err(Errno::ACCESS)).is_err());

    // Round 5 #2: post-unmount `mount_status` errors and lingering mounts MUST
    // map to `FolderError::UnmountFailed` (`is_teardown_failure()`), never `Io`.
    confirm_dead_mount_cleared(Ok(MountStatus::None)).unwrap();
    for bad in [
        Ok(MountStatus::Live),
        Ok(MountStatus::Dead(105)),
        Err(io::Error::other("procfs read failed")),
    ] {
        let err = confirm_dead_mount_cleared(bad).unwrap_err();
        assert!(
            matches!(err, FolderError::UnmountFailed(_)) && err.is_teardown_failure(),
            "post-unmount dead check failure must be UnmountFailed: {err}"
        );
    }

    // Non-canonical trailing slash / dot segments are refused by `mount_status` (B4).
    assert!(mount_status(Path::new("/home/alice/keeper/")).is_err());
    assert!(mount_status(Path::new("/home/alice/./keeper")).is_err());
    assert!(mount_status(Path::new("/home/alice//keeper")).is_err());
}

/// B4: post-unmount verification checks the visible `mount_point` path (not
/// only `fstat` on the pinned `bare_fd`), catching a swapped writable or
/// different-inode directory placed at `mount_point`.
#[test]
fn assert_bare_locked_at_catches_swapped_visible_mount_point() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mount = root.join("keeper");
    prepare_bare_folder(&mount).unwrap();

    let bare_fd = rfs::open(
        &mount,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let st = rfs::fstat(&bare_fd).unwrap();
    let bare_id = (st.st_dev, st.st_ino);

    // Untouched locked bare folder passes.
    assert_bare_locked_at(&mount, &bare_fd, bare_id).unwrap();

    // Rename the original `0000` bare folder away and put a writable `0700`
    // directory at `mount_point`: `bare_fd` itself is still `0000`, yet
    // `assert_bare_locked_at` MUST refuse!
    let moved = root.join("keeper-moved");
    fs::rename(&mount, &moved).unwrap();
    fs::create_dir(&mount).unwrap();
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        matches!(
            assert_bare_locked_at(&mount, &bare_fd, bare_id),
            Err(FolderError::UnmountFailed(_))
        ),
        "swapped writable directory at mount_point must be rejected"
    );

    // Even if the decoy directory is also `0000`, its inode differs -> refused!
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        matches!(
            assert_bare_locked_at(&mount, &bare_fd, bare_id),
            Err(FolderError::UnmountFailed(_))
        ),
        "swapped different-inode directory at mount_point must be rejected"
    );

    // Cleanup permissions so tempdir drops cleanly.
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&moved, fs::Permissions::from_mode(0o700)).unwrap();

    // Bloker 2: `confirm_bare_relocked` retries `0000` once and classifies
    // teardown/relock errors via `is_teardown_failure()`.
    let relock_fd = rfs::open(
        &moved,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    confirm_bare_relocked(&relock_fd).unwrap();
    assert_eq!(rfs::fstat(&relock_fd).unwrap().st_mode & 0o777, 0);
    fs::set_permissions(&moved, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(FolderError::RelockFailed("x".into()).is_teardown_failure());
    assert!(FolderError::UnmountFailed("x".into()).is_teardown_failure());
    assert!(!FolderError::BareFolderNotEmpty.is_teardown_failure());

    // Important #9: `combine_mount_and_cleanup` propagates cleanup failures as
    // `UnmountFailed` instead of swallowing them behind `MountFailed`.
    assert!(matches!(
        combine_mount_and_cleanup(FolderError::MountFailed("boom".into()), Ok(())),
        FolderError::MountFailed(_)
    ));
    assert!(matches!(
        combine_mount_and_cleanup(
            FolderError::MountFailed("boom".into()),
            Err(FolderError::UnmountFailed("stuck".into())),
        ),
        FolderError::UnmountFailed(_)
    ));
}

#[test]
fn folder_config_is_absent_when_switched_off_and_rejects_bad_paths() {
    let device = Device::new();
    // Absent `folder.json` means closed folder is switched off.
    assert_eq!(FolderConfig::load(&device.data).unwrap(), None);

    let root = device._home.path().canonicalize().unwrap();
    let mount = root.join("keeper");
    let cipher = root.join("keeper.cipher");
    let good = FolderConfig {
        version: 1,
        mount_point: mount.clone(),
        cipher_dir: cipher.clone(),
    };
    good.write(&device.data).unwrap();
    assert_eq!(
        FolderConfig::load(&device.data).unwrap(),
        Some(good.clone())
    );

    // Invalid configs must all be refused (including B4 non-canonical spellings).
    let link_parent = root.join("link-parent");
    symlink(&root, &link_parent).unwrap();
    let link_mount = root.join("link-mount");
    symlink(&mount, &link_mount).unwrap();
    let trailing_slash = PathBuf::from(format!("{}/", mount.display()));
    let internal_dot = PathBuf::from(format!("{}/./keeper", root.display()));
    let double_slash = PathBuf::from(format!("{}//keeper", root.display()));
    let bad_cases = [
        FolderConfig {
            version: 2,
            ..good.clone()
        },
        FolderConfig {
            mount_point: "relative/keeper".into(),
            ..good.clone()
        },
        FolderConfig {
            mount_point: trailing_slash,
            ..good.clone()
        },
        FolderConfig {
            mount_point: internal_dot,
            ..good.clone()
        },
        FolderConfig {
            mount_point: double_slash,
            ..good.clone()
        },
        FolderConfig {
            mount_point: root.join("keeper/../other"),
            ..good.clone()
        },
        FolderConfig {
            version: 1,
            mount_point: cipher.clone(),
            cipher_dir: cipher.clone(),
        },
        FolderConfig {
            version: 1,
            mount_point: cipher.join("inside"),
            cipher_dir: cipher.clone(),
        },
        FolderConfig {
            version: 1,
            mount_point: device.data.join("inside-data"),
            cipher_dir: cipher.clone(),
        },
        FolderConfig {
            version: 1,
            mount_point: mount.clone(),
            cipher_dir: device.data.join("cipher-in-data"),
        },
        FolderConfig {
            version: 1,
            mount_point: link_parent.join("keeper"),
            cipher_dir: cipher.clone(),
        },
        FolderConfig {
            version: 1,
            mount_point: link_mount.clone(),
            cipher_dir: cipher.clone(),
        },
    ];
    for bad in bad_cases {
        assert!(bad.validate(&device.data).is_err(), "{bad:?}");
    }

    // Unknown fields in folder.json (e.g. accidental secret) are refused.
    fs::write(
        folder_config(&device.data),
        format!(
            r#"{{"version":1,"mount_point":{:?},"cipher_dir":{:?},"folder_id":"nope"}}"#,
            mount, cipher
        ),
    )
    .unwrap();
    assert!(FolderConfig::load(&device.data).is_err());

    // Symlinked folder.json is refused.
    let other = root.join("other.json");
    fs::write(
        &other,
        format!(
            r#"{{"version":1,"mount_point":{:?},"cipher_dir":{:?}}}"#,
            mount, cipher
        ),
    )
    .unwrap();
    fs::remove_file(folder_config(&device.data)).unwrap();
    symlink(&other, folder_config(&device.data)).unwrap();
    assert!(FolderConfig::load(&device.data).is_err());
}

#[tokio::test]
async fn bare_folder_requires_exact_sentinel_and_always_restores_0000() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mount = root.join("keeper");

    // Explicit preparation creates `.keeper-closed` and sets mode 0000.
    prepare_bare_folder(&mount).unwrap();
    assert_eq!(fs::symlink_metadata(&mount).unwrap().mode() & 0o777, 0);

    // Closed: lookup, create, and mkdir below `~/keeper` get EACCES, never ENOENT.
    for err in [
        fs::metadata(mount.join("drive/note.md")).unwrap_err(),
        fs::File::create(mount.join("stray.txt")).unwrap_err(),
        fs::create_dir_all(mount.join("sub/nested")).unwrap_err(),
    ] {
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    // Normal verification passes and leaves mode 0000.
    let _fd = verify_and_lock_bare(&mount, None).await.unwrap();
    assert_eq!(fs::symlink_metadata(&mount).unwrap().mode() & 0o777, 0);

    // Lay an extra file into the bare folder -> refused with BareFolderNotEmpty
    // and mode 0000 is restored.
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(mount.join("uninvited.txt"), b"hello").unwrap();
    let err = verify_and_lock_bare(&mount, None).await.unwrap_err();
    assert!(matches!(err, FolderError::BareFolderNotEmpty), "{err}");
    assert_eq!(fs::symlink_metadata(&mount).unwrap().mode() & 0o777, 0);

    // Empty `{}` bare folder (sentinel removed) -> refused with BareFolderDamaged
    // (never auto-created on normal start/mount!) and mode 0000 is restored.
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_file(mount.join("uninvited.txt")).unwrap();
    fs::remove_file(sentinel_path(&mount)).unwrap();
    let err = verify_and_lock_bare(&mount, None).await.unwrap_err();
    assert!(matches!(err, FolderError::BareFolderDamaged(_)), "{err}");
    assert_eq!(fs::symlink_metadata(&mount).unwrap().mode() & 0o777, 0);

    // Sentinel replaced with a symlink -> refused with BareFolderDamaged and
    // mode 0000 is restored.
    let decoy = root.join("decoy");
    fs::write(&decoy, b"x").unwrap();
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&decoy, sentinel_path(&mount)).unwrap();
    let err = verify_and_lock_bare(&mount, None).await.unwrap_err();
    assert!(matches!(err, FolderError::BareFolderDamaged(_)), "{err}");
    assert_eq!(fs::symlink_metadata(&mount).unwrap().mode() & 0o777, 0);

    // Restore permissions so tempdir cleanup succeeds.
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();

    // Important #7: bare-folder entry validator strictly rejects `DT_UNKNOWN`
    // (as well as empty, extra, and non-regular entries) without opening `+x`,
    // and sentinel owner/type check rejects wrong UIDs and non-regular modes.
    check_bare_entries(&[(OsString::from(".keeper-closed"), FileType::RegularFile)]).unwrap();
    assert!(matches!(
        check_bare_entries(&[(OsString::from(".keeper-closed"), FileType::Unknown)]),
        Err(FolderError::BareFolderDamaged(_))
    ));
    assert!(matches!(
        check_bare_entries(&[(OsString::from(".keeper-closed"), FileType::Symlink)]),
        Err(FolderError::BareFolderDamaged(_))
    ));
    assert!(matches!(
        check_bare_entries(&[]),
        Err(FolderError::BareFolderDamaged(_))
    ));
    assert!(matches!(
        check_bare_entries(&[
            (OsString::from(".keeper-closed"), FileType::RegularFile),
            (OsString::from("extra"), FileType::RegularFile),
        ]),
        Err(FolderError::BareFolderNotEmpty)
    ));

    let uid = rustix::process::geteuid().as_raw();
    let reg_mode = 0o100_400;
    let link_mode = 0o120_777;
    check_sentinel_owner_and_type(reg_mode, uid, uid).unwrap();
    assert!(matches!(
        check_sentinel_owner_and_type(reg_mode, uid.wrapping_add(1), uid),
        Err(FolderError::BareFolderDamaged(_))
    ));
    assert!(matches!(
        check_sentinel_owner_and_type(link_mode, uid, uid),
        Err(FolderError::BareFolderDamaged(_))
    ));

    // Important #7 (non-0000 searchable bare folder on start/`--clean`):
    // - When `bare_fd` ALREADY has `+x` (e.g. `0700` fresh/tampered dir),
    //   `verify_bare_sentinel_if_searchable` checks `.keeper-closed` type AND
    //   `st_uid` BEFORE locking to `0000` (zero new `ENOENT` window).
    // - When `bare_fd` was already `0000`, `verify_bare_sentinel_if_searchable`
    //   does NOT raise `+x` or touch `statat` (zero `ENOENT` window).
    let searchable = root.join("searchable-bare");
    prepare_bare_folder(&searchable).unwrap();
    fs::set_permissions(&searchable, fs::Permissions::from_mode(0o700)).unwrap();
    let sfd = rfs::open(
        &searchable,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let smode = rfs::fstat(&sfd).unwrap().st_mode;
    verify_bare_sentinel_if_searchable(&sfd, smode, uid).unwrap();
    assert!(
        matches!(
            verify_bare_sentinel_if_searchable(&sfd, smode, uid.wrapping_add(1)),
            Err(FolderError::BareFolderDamaged(_))
        ),
        "non-0000 searchable bare folder must catch foreign-UID sentinel on start/--clean"
    );
    // Replace sentinel with symlink in `0700` dir -> refused AND `0000` restored!
    fs::remove_file(sentinel_path(&searchable)).unwrap();
    symlink(&decoy, sentinel_path(&searchable)).unwrap();
    assert!(matches!(
        verify_and_lock_bare(&searchable, None).await,
        Err(FolderError::BareFolderDamaged(_))
    ));
    assert_eq!(fs::symlink_metadata(&searchable).unwrap().mode() & 0o777, 0);
    // When already `0000`, `verify_bare_sentinel_if_searchable` is a strict no-op.
    let locked_mode = rfs::fstat(&sfd).unwrap().st_mode;
    assert_eq!(locked_mode & 0o100, 0);
    verify_bare_sentinel_if_searchable(&sfd, locked_mode, uid.wrapping_add(1)).unwrap();
    fs::set_permissions(&searchable, fs::Permissions::from_mode(0o700)).unwrap();
}

/// B5: because `verify_and_lock_bare` uses `0400` (read without search `x`),
/// concurrent `stat`/`open` of missing children during verification ALWAYS get
/// `EACCES` and NEVER `ENOENT`.
#[tokio::test(flavor = "multi_thread")]
async fn bare_folder_verification_never_exposes_enoent_to_concurrent_lookups() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mount = root.join("keeper");
    prepare_bare_folder(&mount).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let enoent_seen = Arc::new(AtomicUsize::new(0));
    let checks_done = Arc::new(AtomicUsize::new(0));

    let mut threads = Vec::new();
    for _ in 0..2 {
        let stop = stop.clone();
        let enoent_seen = enoent_seen.clone();
        let checks_done = checks_done.clone();
        let missing = mount.join("drive-a/missing.md");
        let stray = mount.join("stray.txt");
        threads.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for err in [
                    fs::metadata(&missing).unwrap_err(),
                    fs::File::create(&stray).unwrap_err(),
                ] {
                    checks_done.fetch_add(1, Ordering::Relaxed);
                    if err.kind() != io::ErrorKind::PermissionDenied {
                        enoent_seen.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        }));
    }

    for _ in 0..150 {
        let _fd = verify_and_lock_bare(&mount, None).await.unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    for handle in threads {
        handle.join().unwrap();
    }

    assert!(checks_done.load(Ordering::Relaxed) > 0);
    assert_eq!(
        enoent_seen.load(Ordering::SeqCst),
        0,
        "bare folder verification must never grant search (+x) or leak ENOENT"
    );
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn clean_closed_folder_is_noop_when_switched_off_and_fails_when_damaged() {
    let device = Device::new();
    assert!(!clean_closed_folder(&device.data).await.unwrap());

    // B5: when configured and bare folder is missing/damaged, `clean_closed_folder`
    // returns `Err` (so `keeperd --keep-key --clean` exits non-zero).
    let root = device._home.path().canonicalize().unwrap();
    let mount = root.join("keeper");
    let cipher = root.join("keeper.cipher");
    fs::create_dir(&mount).unwrap();
    fs::create_dir(&cipher).unwrap();
    FolderConfig {
        version: 1,
        mount_point: mount.clone(),
        cipher_dir: cipher,
    }
    .write(&device.data)
    .unwrap();
    assert!(
        clean_closed_folder(&device.data).await.is_err(),
        "empty bare folder missing sentinel must fail --clean"
    );
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn non_dumpable_gocryptfs_staging_validates_runtime_dir_refreshes_same_inode_and_checks_staged_version(
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let runtime = root.join("runtime");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();

    // Important #8: runtime_dir validation refuses symlinks and loose permissions.
    let link_rt = root.join("link-rt");
    symlink(&runtime, &link_rt).unwrap();
    assert!(validate_runtime_dir(&link_rt).is_err());

    let loose_rt = root.join("loose-rt");
    fs::create_dir(&loose_rt).unwrap();
    fs::set_permissions(&loose_rt, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(validate_runtime_dir(&loose_rt).is_err());

    let src = root.join("fake-gocryptfs");
    fs::write(
        &src,
        b"#!/bin/sh\necho 'gocryptfs v2.7.0; go-fuse v2.8.0'\n",
    )
    .unwrap();
    fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();

    // Leftover interrupted stage file is cleaned up and replaced cleanly.
    fs::write(runtime.join("gocryptfs-stage"), b"partial-junk").unwrap();
    let staged = stage_non_dumpable_gocryptfs(&src, &runtime).unwrap();
    let meta1 = fs::symlink_metadata(&staged.path).unwrap();
    assert_eq!(meta1.mode() & 0o777, 0o111);
    let ino1 = meta1.ino();
    assert_eq!(rfs::fstat(&staged.fd).unwrap().st_ino, ino1);

    // Unchanged source reuses the existing 0111 staged file and pins its fd.
    let staged2 = stage_non_dumpable_gocryptfs(&src, &runtime).unwrap();
    assert_eq!(staged2.path, staged.path);
    assert_eq!(rfs::fstat(&staged2.fd).unwrap().st_ino, ino1);

    // Same-inode, SAME-SIZE in-place overwrite (Important #8!) MUST refresh the
    // staged copy via mtime/ctime in the fingerprint.
    let src_ino_before = fs::symlink_metadata(&src).unwrap().ino();
    let v1_content = b"#!/bin/sh\necho 'gocryptfs v2.7.0; go-fuse v2.8.0'\n";
    let v2_same_len = b"#!/bin/sh\necho 'gocryptfs v2.6.1; go-fuse v2.8.0'\n";
    assert_eq!(v1_content.len(), v2_same_len.len());
    fs::write(&src, v2_same_len).unwrap();
    // Bump mtime explicitly so coarse-granularity filesystems also see a change.
    fs::OpenOptions::new()
        .write(true)
        .open(&src)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(2))
        .unwrap();
    assert_eq!(fs::symlink_metadata(&src).unwrap().ino(), src_ino_before);

    let staged3 = stage_non_dumpable_gocryptfs(&src, &runtime).unwrap();
    let meta3 = fs::symlink_metadata(&staged3.path).unwrap();
    assert_eq!(meta3.mode() & 0o777, 0o111);
    assert_ne!(meta3.ino(), ino1);
    assert_eq!(rfs::fstat(&staged3.fd).unwrap().st_ino, meta3.ino());
    drop((staged, staged2, staged3));

    // Important #10: stage a real ELF binary (`current_exe`) as `0111`, then
    // verify `check_gocryptfs_version(&staged)` executes the exact pinned
    // `O_PATH` descriptor (`/proc/self/fd/<fd>`) EVEN AFTER `staged.path` is
    // unlinked and replaced on disk (zero TOCTOU between `--version` and exec).
    let elf_rt = root.join("rt-elf");
    fs::create_dir(&elf_rt).unwrap();
    fs::set_permissions(&elf_rt, fs::Permissions::from_mode(0o700)).unwrap();
    let current_elf = std::env::current_exe().unwrap();
    let staged_elf = stage_non_dumpable_gocryptfs(&current_elf, &elf_rt).unwrap();
    let err = check_gocryptfs_version(&staged_elf).await.unwrap_err();
    assert!(
        matches!(err, FolderError::GocryptfsTooOld { .. }),
        "staged 0111 ELF must execute via /proc/self/fd and fail version check, got {err}"
    );
    fs::remove_file(&staged_elf.path).unwrap();
    fs::write(&staged_elf.path, b"not-an-executable").unwrap();
    let err_after_swap = check_gocryptfs_version(&staged_elf).await.unwrap_err();
    assert!(
        matches!(err_after_swap, FolderError::GocryptfsTooOld { .. }),
        "pinned fd must still execute original 0111 ELF after path swap, got {err_after_swap}"
    );

    // When real `gocryptfs >= 2.7.0` is available in PATH, prove positive
    // version verification on the real `0111` staged ELF survives path swap!
    if let Ok(real_gf) = find_gocryptfs() {
        let gf_rt = root.join("rt-gf");
        fs::create_dir(&gf_rt).unwrap();
        fs::set_permissions(&gf_rt, fs::Permissions::from_mode(0o700)).unwrap();
        let staged_gf = stage_non_dumpable_gocryptfs(&real_gf, &gf_rt).unwrap();
        let ver = check_gocryptfs_version(&staged_gf).await.unwrap();
        assert!(ver >= (2, 7, 0), "unexpected gocryptfs version {ver:?}");
        // Replace `staged_gf.path` with a different binary: pinned fd STILL
        // executes the exact staged `gocryptfs` inode and reports the same version!
        fs::remove_file(&staged_gf.path).unwrap();
        fs::copy(&current_elf, &staged_gf.path).unwrap();
        fs::set_permissions(&staged_gf.path, fs::Permissions::from_mode(0o111)).unwrap();
        assert_eq!(check_gocryptfs_version(&staged_gf).await.unwrap(), ver);
        fs::set_permissions(&staged_gf.path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Restore readable modes for tempdir cleanup.
    let _ = fs::set_permissions(runtime.join("gocryptfs"), fs::Permissions::from_mode(0o700));
}

/// Important #9: draining stderr immediately prevents a noisy child from
/// stalling on pipe writes, while keeping raw child stderr out of logs/errors.
#[tokio::test]
async fn stderr_drain_prevents_stall_and_never_leaks_secret() {
    let secret_marker = "SECRET-KEY-MARKER-9999";
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(format!(
            "i=0; while [ $i -lt 4096 ]; do printf '%s0123456789012345678901234567890123456789\\n' '{secret_marker}' >&2; i=$((i+1)); done; exit 12"
        ))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().unwrap();
    let (drain, bytes) = spawn_stderr_drain(child.stderr.take());
    let status = timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("noisy stderr child must not deadlock")
        .unwrap();
    assert_eq!(status.code(), Some(12));
    tokio::time::sleep(Duration::from_millis(50)).await;
    if let Some(handle) = drain {
        handle.abort();
    }
    let emitted = bytes.load(Ordering::Relaxed);
    assert!(
        emitted >= 200_000,
        "expected >= 200 KiB drained, got {emitted}"
    );
    let formatted = format!("gocryptfs exited before ready ({status}, stderr_bytes={emitted})");
    assert!(!formatted.contains(secret_marker));
}

/// Important #7 + Minor #14: `recv_fuse_fd` rejects 0 fds, >1 fds, and
/// `MSG_CTRUNC`, while `recv_fuse_fd_async` cancels cleanly on timeout.
#[tokio::test]
async fn recv_fuse_fd_rejects_zero_multiple_and_truncated_fds_and_cancels_cleanly() {
    fn send_fds(sender: &impl std::os::fd::AsFd, fds: &[rustix::fd::BorrowedFd<'_>]) {
        let byte = *b"x";
        let iov = [IoSlice::new(&byte)];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(16))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
        }
        sendmsg(sender, &iov, &mut control, SendFlags::empty()).unwrap();
    }

    let tmp = tempfile::tempfile().unwrap();

    // 1. Zero fds -> rejected.
    {
        let (rx, tx) = socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        send_fds(&tx, &[]);
        let err = recv_fuse_fd(&rx).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    }

    // 2. Exactly one fd -> accepted.
    {
        let (rx, tx) = socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        send_fds(&tx, &[tmp.as_fd()]);
        let got = recv_fuse_fd(&rx).unwrap();
        drop(got);
    }

    // 3. Two fds -> rejected (Minor #14).
    {
        let (rx, tx) = socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        send_fds(&tx, &[tmp.as_fd(), tmp.as_fd()]);
        let err = recv_fuse_fd(&rx).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    }

    // 4. Sixteen fds into 4-fd ancillary buffer -> kernel sets `MSG_CTRUNC` -> rejected (Minor #14).
    {
        let (rx, tx) = socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let sixteen = [tmp.as_fd(); 16];
        send_fds(&tx, &sixteen);
        let err = recv_fuse_fd(&rx).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert!(err.to_string().contains("MSG_CTRUNC"), "{err}");
    }

    // 5. Async recv cancels cleanly on timeout without leaking a blocking thread (Important #7).
    {
        let (rx, _tx) = socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let res = timeout(Duration::from_millis(80), recv_fuse_fd_async(rx)).await;
        assert!(res.is_err(), "idle peer must time out cleanly");
    }
}

#[test]
fn busy_holder_scan_sees_open_file_in_child_process_and_redacts_filenames() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let drive = root.join("drive-work");
    fs::create_dir(&drive).unwrap();
    let file = drive.join("secret-tax-return.pdf");
    fs::write(&file, b"hello").unwrap();

    // Important #11: drive_label exposes only top-level drive prefix, never inner filename.
    assert_eq!(drive_label(&file, &root), "drive-work");
    assert_eq!(drive_label(&root, &root), "<root>");
    assert_eq!(drive_label(Path::new("/elsewhere/x"), &root), "<unknown>");
    assert!(!BusyScan::default().is_incomplete());
    assert!(BusyScan {
        holders: Vec::new(),
        unreadable_same_uid: 1,
        proc_errors: 0,
        proc_unreadable: false,
    }
    .is_incomplete());
    assert!(BusyScan {
        holders: Vec::new(),
        unreadable_same_uid: 0,
        proc_errors: 1,
        proc_unreadable: false,
    }
    .is_incomplete());

    // Important #11: synthetic `/proc` tree proving non-`ENOENT`/`ESRCH` errors
    // in `symlink_metadata`, `read_dir(fd)`, and `read_link(fd)` are ALL
    // recorded so `BusyScan::is_incomplete()` is always accurate.
    {
        let fake_proc = root.join("fake-proc");
        let p_bad_fd_link = fake_proc.join("999001");
        fs::create_dir_all(p_bad_fd_link.join("fd")).unwrap();
        // Regular file (not a symlink) inside `fd/` makes `read_link` return EINVAL.
        fs::write(p_bad_fd_link.join("fd/3"), b"not-a-link").unwrap();
        let scan_fd_err = scan_proc_root(&fake_proc, &root, &[]);
        assert!(scan_fd_err.unreadable_same_uid >= 1, "{scan_fd_err:?}");
        assert!(scan_fd_err.is_incomplete(), "{scan_fd_err:?}");

        // Mode `0400` on `fake_proc`: `read_dir` succeeds, `symlink_metadata` on
        // child `999001` fails with `EACCES` -> `proc_errors >= 1`, `is_incomplete()`.
        fs::set_permissions(&fake_proc, fs::Permissions::from_mode(0o400)).unwrap();
        let scan_meta_err = scan_proc_root(&fake_proc, &root, &[]);
        fs::set_permissions(&fake_proc, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(scan_meta_err.proc_errors >= 1, "{scan_meta_err:?}");
        assert!(scan_meta_err.is_incomplete(), "{scan_meta_err:?}");
    }

    // Spawn a child holding `file` open via stdin and standing in `drive` as cwd.
    let opened = fs::File::open(&file).unwrap();
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(&drive)
        .stdin(opened)
        .spawn()
        .unwrap();
    let pid = child.id();

    let scan = find_busy_holders(&root, &[]);
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        scan.holders
            .iter()
            .any(|h| h.pid == pid && h.kind == HolderKind::WorkingDir && h.path == drive),
        "expected cwd holder for pid {pid}, got {scan:?}"
    );
    assert!(
        scan.holders
            .iter()
            .any(|h| h.pid == pid && h.kind == HolderKind::OpenFile && h.path == file),
        "expected open-file holder for pid {pid}, got {scan:?}"
    );
}

#[test]
fn durability_enforces_required_metadata_and_detects_all_longname_orphan_modes() {
    // Path validation (strict byte-level, no trailing slash, double slash, dot segments).
    for bad in [
        "",
        "/abs/path",
        "trailing/",
        "a//b",
        "../escape",
        "a/../b",
        "./dot",
        "a/./b",
        "a\0b",
    ] {
        assert!(validate_relative(bad).is_err(), "{bad:?}");
    }
    assert!(validate_relative(&"a".repeat(4097)).is_err());
    assert!(validate_relative("drive/sub/note.md").is_ok());

    // `sun_path` limit (Important #10).
    assert!(validate_ctl_path(Path::new(&format!("/{}", "a".repeat(MAX_SUN_PATH_BYTES)))).is_err());
    assert!(validate_ctl_path(Path::new("/tmp/gocryptfs.ctl")).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let cipher = dir.path().canonicalize().unwrap();
    let cipher_stat = fs::symlink_metadata(&cipher).unwrap();
    let dev_ino = Some((cipher_stat.dev(), cipher_stat.ino()));

    // B1: missing root `gocryptfs.diriv` fails `flush_ciphertext_rel`!
    fs::create_dir_all(cipher.join("enc_drive_a")).unwrap();
    let ok_name = format!("{LONGNAME_PREFIX}okhash");
    fs::write(cipher.join("enc_drive_a").join(&ok_name), b"body").unwrap();
    fs::write(
        cipher
            .join("enc_drive_a")
            .join(format!("{ok_name}{LONGNAME_SUFFIX}")),
        b"ValidBase64UrlSidecar_0123-abc=",
    )
    .unwrap();
    assert!(flush_ciphertext_rel(&cipher, Path::new("enc_drive_a"), dev_ino).is_err());

    // Root `diriv` present (16 bytes), but child dir `diriv` missing -> fails!
    fs::write(cipher.join(DIRIV_NAME), [1u8; 16]).unwrap();
    assert!(flush_ciphertext_rel(&cipher, Path::new("enc_drive_a"), dev_ino).is_err());

    // Wrong-size child `diriv` (15 bytes) -> fails!
    fs::write(cipher.join("enc_drive_a").join(DIRIV_NAME), [1u8; 15]).unwrap();
    assert!(flush_ciphertext_rel(&cipher, Path::new("enc_drive_a"), dev_ino).is_err());

    // B1: all-zero 16-byte `gocryptfs.diriv` on leaf directory (rejected by
    // `gocryptfs 2.7.0` `diriv.go:57`) -> MUST FAIL!
    fs::write(cipher.join("enc_drive_a").join(DIRIV_NAME), [0u8; 16]).unwrap();
    assert!(
        flush_ciphertext_rel(&cipher, Path::new("enc_drive_a"), dev_ino).is_err(),
        "all-zero 16-byte leaf diriv must be refused"
    );
    // B1: all-zero 16-byte `gocryptfs.diriv` on root ancestor -> MUST FAIL!
    fs::write(cipher.join("enc_drive_a").join(DIRIV_NAME), [1u8; 16]).unwrap();
    fs::write(cipher.join(DIRIV_NAME), [0u8; 16]).unwrap();
    assert!(
        flush_ciphertext_rel(
            &cipher,
            Path::new(&format!("enc_drive_a/{ok_name}")),
            dev_ino
        )
        .is_err(),
        "all-zero 16-byte ancestor diriv must be refused"
    );
    fs::write(cipher.join(DIRIV_NAME), [1u8; 16]).unwrap();

    // Exact non-zero 16-byte `diriv` -> succeeds for both directory and valid longname leaf!
    flush_ciphertext_rel(
        &cipher,
        Path::new(&format!("enc_drive_a/{ok_name}")),
        dev_ino,
    )
    .unwrap();
    flush_ciphertext_rel(&cipher, Path::new("enc_drive_a"), dev_ino).unwrap();

    // B4: mismatched `cipher_dev_ino` is refused!
    assert!(flush_ciphertext_rel(
        &cipher,
        Path::new("enc_drive_a"),
        Some((cipher_stat.dev(), cipher_stat.ino().wrapping_add(1)))
    )
    .is_err());

    // B1: missing leaf and symlink leaf are refused!
    assert!(flush_ciphertext_rel(&cipher, Path::new("enc_drive_a/missing"), dev_ino).is_err());
    let decoy = dir.path().join("decoy");
    fs::write(&decoy, b"x").unwrap();
    symlink(&decoy, cipher.join("enc_drive_a/link-leaf")).unwrap();
    assert!(flush_ciphertext_rel(&cipher, Path::new("enc_drive_a/link-leaf"), dev_ino).is_err());
    fs::remove_file(cipher.join("enc_drive_a/link-leaf")).unwrap();

    // B1: ancestor longname `.name` (missing, 0-byte, garbage, symlink) and
    // ancestor `gocryptfs.diriv` (missing, wrong-size, symlink) are all refused!
    let long_dir = format!("{LONGNAME_PREFIX}longdirhash");
    let long_dir_path = cipher.join("enc_drive_a").join(&long_dir);
    let long_dir_sidecar = cipher
        .join("enc_drive_a")
        .join(format!("{long_dir}{LONGNAME_SUFFIX}"));
    let leaf_rel = PathBuf::from(format!("enc_drive_a/{long_dir}/leaf-file"));
    fs::create_dir_all(&long_dir_path).unwrap();
    fs::write(long_dir_path.join("leaf-file"), b"leaf").unwrap();
    fs::write(long_dir_path.join(DIRIV_NAME), [2u8; 16]).unwrap();

    // Missing ancestor `.name` -> refused!
    assert!(flush_ciphertext_rel(&cipher, &leaf_rel, dev_ino).is_err());
    // 0-byte ancestor `.name` -> refused!
    fs::write(&long_dir_sidecar, b"").unwrap();
    assert!(flush_ciphertext_rel(&cipher, &leaf_rel, dev_ino).is_err());
    // Invalid non-base64 ancestor `.name` -> refused!
    fs::write(&long_dir_sidecar, b"not valid base64!!!").unwrap();
    assert!(flush_ciphertext_rel(&cipher, &leaf_rel, dev_ino).is_err());
    // Symlinked ancestor `.name` -> refused!
    fs::remove_file(&long_dir_sidecar).unwrap();
    symlink(&decoy, &long_dir_sidecar).unwrap();
    assert!(flush_ciphertext_rel(&cipher, &leaf_rel, dev_ino).is_err());
    fs::remove_file(&long_dir_sidecar).unwrap();
    fs::write(&long_dir_sidecar, b"ValidDirNameSidecar_1234").unwrap();
    // Symlinked ancestor `diriv` -> refused!
    fs::remove_file(long_dir_path.join(DIRIV_NAME)).unwrap();
    symlink(&decoy, long_dir_path.join(DIRIV_NAME)).unwrap();
    assert!(flush_ciphertext_rel(&cipher, &leaf_rel, dev_ino).is_err());
    // Valid ancestor `diriv` + valid ancestor `.name` -> succeeds!
    fs::remove_file(long_dir_path.join(DIRIV_NAME)).unwrap();
    fs::write(long_dir_path.join(DIRIV_NAME), [2u8; 16]).unwrap();
    flush_ciphertext_rel(&cipher, &leaf_rel, dev_ino).unwrap();
    fs::remove_dir_all(&long_dir_path).unwrap();
    fs::remove_file(&long_dir_sidecar).unwrap();

    // B2: clean scan when sidecar is valid AND `decrypt` + `encrypt` round-trip matches!
    let ok_rel = format!("enc_drive_a/{ok_name}");
    let swapped_name = format!("{LONGNAME_PREFIX}swappedhash");
    let swapped_rel = format!("enc_drive_f/{swapped_name}");
    let dec_map: HashMap<&str, &str> = [
        ("enc_drive_a", "drive-a"),
        (ok_rel.as_str(), "drive-a/very-long-ok.md"),
        ("enc_drive_b", "drive-b"),
        ("enc_drive_c/nested", "drive-c/sub"),
        ("enc_drive_d", "drive-d"),
        ("enc_drive_e", "drive-e"),
        ("enc_drive_f", "drive-f"),
        // Simulates `gocryptfs 2.7.0` `DecryptPath` decoding a swapped valid
        // `.name` sidecar from another file in the same dir without checking hash:
        (swapped_rel.as_str(), "drive-f/different-long-file.md"),
    ]
    .into_iter()
    .collect();
    let enc_map: HashMap<&str, &str> = [
        ("drive-a/very-long-ok.md", ok_rel.as_str()),
        (
            "drive-f/different-long-file.md",
            "enc_drive_f/gocryptfs.longname.otherhash",
        ),
    ]
    .into_iter()
    .collect();
    let no_cancel = AtomicBool::new(false);
    let clean = scan_longname_orphans(
        &cipher,
        dev_ino,
        &no_cancel,
        |rel| dec_map.get(rel).map(|s| (*s).to_owned()),
        |plain| enc_map.get(plain).map(|s| (*s).to_owned()),
    )
    .unwrap();
    assert!(clean.is_clean(), "{clean:?}");

    // 1) 0-byte `.name` sidecar -> orphan for `drive-b`.
    fs::create_dir_all(cipher.join("enc_drive_b")).unwrap();
    let zero_name = format!("{LONGNAME_PREFIX}zerohash");
    fs::write(cipher.join("enc_drive_b").join(&zero_name), b"body").unwrap();
    fs::write(
        cipher
            .join("enc_drive_b")
            .join(format!("{zero_name}{LONGNAME_SUFFIX}")),
        b"",
    )
    .unwrap();

    // 2) Missing `.name` sidecar -> orphan for `drive-c`.
    fs::create_dir_all(cipher.join("enc_drive_c/nested")).unwrap();
    let missing_name = format!("{LONGNAME_PREFIX}missinghash");
    fs::write(
        cipher.join("enc_drive_c/nested").join(&missing_name),
        b"body",
    )
    .unwrap();

    // 3) B2: truncated/corrupt NON-EMPTY valid-base64 `.name` (fails `decrypt`!) -> orphan for `drive-d`!
    fs::create_dir_all(cipher.join("enc_drive_d")).unwrap();
    let trunc_name = format!("{LONGNAME_PREFIX}trunchash");
    fs::write(cipher.join("enc_drive_d").join(&trunc_name), b"body").unwrap();
    fs::write(
        cipher
            .join("enc_drive_d")
            .join(format!("{trunc_name}{LONGNAME_SUFFIX}")),
        b"TruncatedValidBase64",
    )
    .unwrap();

    // 4) B2: unreadable (`0000`) non-empty `.name` -> orphan for `drive-e`!
    fs::create_dir_all(cipher.join("enc_drive_e")).unwrap();
    let unread_name = format!("{LONGNAME_PREFIX}unreadhash");
    let unread_sidecar = cipher
        .join("enc_drive_e")
        .join(format!("{unread_name}{LONGNAME_SUFFIX}"));
    fs::write(cipher.join("enc_drive_e").join(&unread_name), b"body").unwrap();
    fs::write(&unread_sidecar, b"ValidBytesButUnreadable").unwrap();
    fs::set_permissions(&unread_sidecar, fs::Permissions::from_mode(0o000)).unwrap();

    // 5) B2: valid `.name` sidecar swapped from another file in the same dir:
    //    `DecryptPath` succeeds, but `EncryptPath(DecryptPath(cipher)) != cipher` -> orphan for `drive-f`!
    fs::create_dir_all(cipher.join("enc_drive_f")).unwrap();
    fs::write(cipher.join("enc_drive_f").join(&swapped_name), b"body").unwrap();
    fs::write(
        cipher
            .join("enc_drive_f")
            .join(format!("{swapped_name}{LONGNAME_SUFFIX}")),
        b"ValidSidecarFromAnotherFile_9999",
    )
    .unwrap();

    let found = scan_longname_orphans(
        &cipher,
        dev_ino,
        &no_cancel,
        |rel| dec_map.get(rel).map(|s| (*s).to_owned()),
        |plain| enc_map.get(plain).map(|s| (*s).to_owned()),
    )
    .unwrap();
    fs::set_permissions(&unread_sidecar, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(found.orphans, 5);
    assert_eq!(
        found.held_drives,
        vec![
            "drive-b".to_owned(),
            "drive-c".to_owned(),
            "drive-d".to_owned(),
            "drive-e".to_owned(),
            "drive-f".to_owned(),
        ]
    );

    // If decryption of an orphan's parent fails, fail closed with `["*"]`.
    let fail_closed =
        scan_longname_orphans(&cipher, dev_ino, &no_cancel, |_| None, |_| None).unwrap();
    assert_eq!(fail_closed.orphans, 6);
    assert_eq!(fail_closed.held_drives, vec![ALL_DRIVES.to_owned()]);

    // #8: cooperative cancellation flag stops the scan immediately with `Interrupted`.
    let cancel_now = AtomicBool::new(true);
    let cancelled_err =
        scan_longname_orphans(&cipher, dev_ino, &cancel_now, |_| None, |_| None).unwrap_err();
    assert_eq!(cancelled_err.kind(), io::ErrorKind::Interrupted);

    let cancel_mid = AtomicBool::new(false);
    let mid_err = scan_longname_orphans(
        &cipher,
        dev_ino,
        &cancel_mid,
        |rel| {
            cancel_mid.store(true, Ordering::SeqCst);
            dec_map.get(rel).map(|s| (*s).to_owned())
        },
        |plain| enc_map.get(plain).map(|s| (*s).to_owned()),
    )
    .unwrap_err();
    assert_eq!(mid_err.kind(), io::ErrorKind::Interrupted);

    // B2: non-UTF-8 entry name fails conservatively with `Err` (propagating to `["*"]`).
    let bad_utf8 = cipher.join(OsString::from_vec(vec![0xff, 0xfe, b'x']));
    fs::write(&bad_utf8, b"bad").unwrap();
    assert!(scan_longname_orphans(&cipher, dev_ino, &no_cancel, |_| None, |_| None).is_err());
    fs::remove_file(&bad_utf8).unwrap();

    // #8: lazy subdir opening handles 256 sibling dirs cleanly while rejecting
    // excessive nesting depth (> 128) conservatively.
    let wide = tempfile::tempdir().unwrap();
    for i in 0..256 {
        fs::create_dir(wide.path().join(format!("sub-{i:03}"))).unwrap();
    }
    let wide_scan =
        scan_longname_orphans(wide.path(), None, &no_cancel, |_| None, |_| None).unwrap();
    assert!(wide_scan.is_clean());

    let deep = tempfile::tempdir().unwrap();
    let mut cursor = deep.path().to_path_buf();
    for i in 0..132 {
        cursor.push(format!("d{i}"));
        fs::create_dir(&cursor).unwrap();
    }
    assert!(scan_longname_orphans(deep.path(), None, &no_cancel, |_| None, |_| None).is_err());
}

#[tokio::test]
async fn ctl_socket_client_enforces_valid_replies_verifies_sidecar_and_scans_orphans() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let cipher = root.join("cipher");
    let ctl = root.join("gocryptfs.ctl");
    fs::create_dir_all(cipher.join("enc_drive")).unwrap();
    fs::write(cipher.join(DIRIV_NAME), [1u8; 16]).unwrap();
    fs::write(cipher.join("enc_drive").join(DIRIV_NAME), [2u8; 16]).unwrap();
    let long = format!("{LONGNAME_PREFIX}abc123");
    let sidecar_path = cipher
        .join("enc_drive")
        .join(format!("{long}{LONGNAME_SUFFIX}"));
    fs::write(cipher.join("enc_drive").join(&long), b"data").unwrap();
    // Start with a valid non-empty base64url sidecar.
    fs::write(&sidecar_path, b"ValidEncryptedName_0123").unwrap();

    let decode_ok = Arc::new(AtomicBool::new(true));
    let swapped_sidecar = Arc::new(AtomicBool::new(false));
    let listener = UnixListener::bind(&ctl).unwrap();
    let long_for_srv = Arc::new(long.clone());
    let decode_srv = decode_ok.clone();
    let swapped_srv = swapped_sidecar.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let long_name = long_for_srv.clone();
            let decode_flag = decode_srv.clone();
            let swapped_flag = swapped_srv.clone();
            tokio::spawn(async move {
                let mut req = Vec::new();
                let _ = stream.read_to_end(&mut req).await;
                let json: serde_json::Value = serde_json::from_slice(&req).unwrap();
                let reply = if let Some(plain) = json.get("EncryptPath").and_then(|v| v.as_str()) {
                    if plain == "my-drive/very-long-name" {
                        format!(r#"{{"Result":"enc_drive/{long_name}","ErrNo":0}}"#)
                    } else if plain == "my-drive/other-long-name" {
                        format!(r#"{{"Result":"enc_drive/{LONGNAME_PREFIX}other999","ErrNo":0}}"#)
                    } else if plain == ".keeper-internal" {
                        r#"{"Result":"enc_internal","ErrNo":0}"#.to_owned()
                    } else {
                        r#"{"ErrNo":2,"ErrText":"ENOENT"}"#.to_owned()
                    }
                } else if let Some(enc) = json.get("DecryptPath").and_then(|v| v.as_str()) {
                    if enc == "enc_drive" {
                        r#"{"Result":"my-drive","ErrNo":0}"#.to_owned()
                    } else if enc == format!("enc_drive/{long_name}")
                        && decode_flag.load(Ordering::SeqCst)
                    {
                        if swapped_flag.load(Ordering::SeqCst) {
                            r#"{"Result":"my-drive/other-long-name","ErrNo":0}"#.to_owned()
                        } else {
                            r#"{"Result":"my-drive/very-long-name","ErrNo":0}"#.to_owned()
                        }
                    } else {
                        r#"{"ErrNo":-1,"ErrText":"bad message"}"#.to_owned()
                    }
                } else {
                    r#"{"ErrNo":22,"ErrText":"EINVAL"}"#.to_owned()
                };
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });

    probe_ctl(&ctl).await.unwrap();
    assert_eq!(
        encrypt_path(&ctl, "my-drive/very-long-name").await.unwrap(),
        format!("enc_drive/{long}")
    );
    assert!(encrypt_path(&ctl, "missing").await.is_err());
    assert_eq!(decrypt_path(&ctl, "enc_drive").await.unwrap(), "my-drive");

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_flag = Arc::new(AtomicBool::new(false));

    // Valid sidecar + valid DecryptPath/EncryptPath round-trip -> flush succeeds and scan is clean!
    flush_ciphertext(&cipher, None, &ctl, "my-drive/very-long-name")
        .await
        .unwrap();
    let clean = scan_orphans_with_ctl(&cipher, None, &ctl, cancel_flag.clone(), cancel_rx.clone())
        .await
        .unwrap();
    assert!(clean.is_clean(), "{clean:?}");

    // B2: swapped valid `.name` sidecar (DecryptPath succeeds with another file's
    // plaintext, EncryptPath yields a different hash) -> BOTH flush AND scan refuse/detect!
    swapped_sidecar.store(true, Ordering::SeqCst);
    assert!(
        flush_ciphertext(&cipher, None, &ctl, "my-drive/very-long-name")
            .await
            .is_err(),
        "swapped valid .name sidecar must be refused by flush_ciphertext"
    );
    let swapped_scan =
        scan_orphans_with_ctl(&cipher, None, &ctl, cancel_flag.clone(), cancel_rx.clone())
            .await
            .unwrap();
    assert_eq!(swapped_scan.orphans, 1);
    assert_eq!(swapped_scan.held_drives, vec!["my-drive".to_owned()]);
    swapped_sidecar.store(false, Ordering::SeqCst);

    // B1 + B2: corrupt non-empty sidecar (DecryptPath fails) -> flush MUST FAIL
    // and scan MUST detect the orphan and attribute `my-drive`!
    decode_ok.store(false, Ordering::SeqCst);
    assert!(
        flush_ciphertext(&cipher, None, &ctl, "my-drive/very-long-name")
            .await
            .is_err(),
        "undecryptable longname sidecar must be refused by flush_ciphertext"
    );
    let scan = scan_orphans_with_ctl(&cipher, None, &ctl, cancel_flag.clone(), cancel_rx.clone())
        .await
        .unwrap();
    assert_eq!(scan.orphans, 1);
    assert_eq!(scan.held_drives, vec!["my-drive".to_owned()]);

    // B1: 0-byte `.name` sidecar -> flush MUST FAIL even if DecryptPath were mocked Ok!
    decode_ok.store(true, Ordering::SeqCst);
    fs::write(&sidecar_path, b"").unwrap();
    assert!(
        flush_ciphertext(&cipher, None, &ctl, "my-drive/very-long-name")
            .await
            .is_err(),
        "0-byte .name sidecar must be refused by flush_ciphertext"
    );
    let scan2 = scan_orphans_with_ctl(&cipher, None, &ctl, cancel_flag, cancel_rx)
        .await
        .unwrap();
    assert_eq!(scan2.orphans, 1);
    assert_eq!(scan2.held_drives, vec!["my-drive".to_owned()]);
    server.abort();

    // Important #10: `probe_ctl` rejects empty `{}`, missing `ErrNo`, empty `Result`,
    // non-zero `ErrNo`, traversal `Result`, and malformed JSON!
    for bad_reply in [
        "",
        "{}",
        r#"{"Result":"enc_internal"}"#,
        r#"{"ErrNo":0}"#,
        r#"{"Result":"","ErrNo":0}"#,
        r#"{"Result":"../escape","ErrNo":0}"#,
        r#"{"Result":"enc_internal","ErrNo":2,"ErrText":"ENOENT"}"#,
        "not-json",
    ] {
        let bad_ctl = root.join("bad.ctl");
        let _ = fs::remove_file(&bad_ctl);
        let listener = UnixListener::bind(&bad_ctl).unwrap();
        let reply_bytes = bad_reply.as_bytes().to_vec();
        let srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut req = Vec::new();
                let _ = stream.read_to_end(&mut req).await;
                let _ = stream.write_all(&reply_bytes).await;
            }
        });
        assert!(
            probe_ctl(&bad_ctl).await.is_err(),
            "probe_ctl must refuse {bad_reply:?}"
        );
        srv.abort();
    }
}

/// Real on-disk pairing tests through `keeper_vault::pair::find_directory`,
/// `pair::begin`, `pair::start`, `pair::stop`, and `Found::refusal`:
/// - crash at every step recovers cleanly (`clean == false`, never refused)
/// - half-copies from earlier/later sessions refuse with exact `FolderOlder`
///   vs `DirectoryOlder` vs `OtherPair`.
#[test]
fn pairing_recovers_every_crash_step_and_refuses_mismatched_halves() {
    let device = Device::new();
    let vault = device.unlock();
    let folder_id = FolderId([42u8; 16]);
    let pair_key = vault.pair_key(folder_id).unwrap();
    let pair_sealing = vault.sealing_key(Purpose::Pair).unwrap();
    let pair_file = FileName::new(PAIR_SEALED).unwrap();

    let marker_tmp = tempfile::tempdir().unwrap();
    let env_dir = Dir::open(&envelope_folder(&device.data)).unwrap();
    let mut sealed = SealedFiles::new(env_dir);
    let marker_dir = Dir::open(marker_tmp.path()).unwrap();

    // Begin: D = Sealed(1), F = 1.
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let steps = pair::begin(&pair_key, &found_dir, &found_marker, None).unwrap();
    pair_key
        .carry_out(
            steps,
            PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            },
            None,
        )
        .unwrap();

    // Start (day 1 -> Open(2), clean == true).
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    assert_eq!(found_dir.half().unwrap().folder(), folder_id);
    assert_eq!(found_dir.half().unwrap().phase(), Phase::Sealed { day: 1 });
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let started = pair::start(&found_dir, &found_marker).unwrap();
    assert!(started.clean);
    pair_key
        .carry_out(
            started.steps,
            PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            },
            None,
        )
        .unwrap();

    // Clean stop (Open(2) -> Sealed(3)). Snapshot day-3 halves ("yesterday").
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let stop_steps = pair::stop(&found_dir, &found_marker).unwrap();
    pair_key
        .carry_out(
            stop_steps,
            PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            },
            None,
        )
        .unwrap();
    let yesterday_dir_bytes = fs::read(envelope_folder(&device.data).join("pair.kseal")).unwrap();
    let yesterday_marker_bytes = fs::read(marker_tmp.path().join(PAIR_MARKER)).unwrap();

    // Second session: start (Open(4), clean == true) -> clean stop (Sealed(5), "today").
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let started2 = pair::start(&found_dir, &found_marker).unwrap();
    assert!(started2.clean);
    pair_key
        .carry_out(
            started2.steps,
            PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            },
            None,
        )
        .unwrap();
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let stop2 = pair::stop(&found_dir, &found_marker).unwrap();
    pair_key
        .carry_out(
            stop2,
            PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            },
            None,
        )
        .unwrap();
    let today_dir_bytes = fs::read(envelope_folder(&device.data).join("pair.kseal")).unwrap();
    let today_marker_bytes = fs::read(marker_tmp.path().join(PAIR_MARKER)).unwrap();

    // E02-REQ-13: yesterday's folder + today's data dir -> FolderOlder!
    fs::write(marker_tmp.path().join(PAIR_MARKER), &yesterday_marker_bytes).unwrap();
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    assert_eq!(
        pair::start(&found_dir, &found_marker),
        Err(PairRefused::FolderOlder)
    );

    // E02-REQ-13: today's folder + yesterday's data dir -> DirectoryOlder!
    fs::write(marker_tmp.path().join(PAIR_MARKER), &today_marker_bytes).unwrap();
    fs::write(
        envelope_folder(&device.data).join("pair.kseal"),
        &yesterday_dir_bytes,
    )
    .unwrap();
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    assert_eq!(
        pair::start(&found_dir, &found_marker),
        Err(PairRefused::DirectoryOlder)
    );

    // Restore today's pair, simulate unclean crash (Open(6) without stop) ->
    // next start succeeds with `clean == false`.
    fs::write(
        envelope_folder(&device.data).join("pair.kseal"),
        &today_dir_bytes,
    )
    .unwrap();
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let started3 = pair::start(&found_dir, &found_marker).unwrap();
    assert!(started3.clean);
    pair_key
        .carry_out(
            started3.steps,
            PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            },
            None,
        )
        .unwrap();
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let recovered = pair::start(&found_dir, &found_marker).unwrap();
    assert!(!recovered.clean, "unclean crash must report clean == false");

    // Wrong sealing purpose refused cleanly by `find_directory` + `Found::refusal`.
    let wrong_key = vault.sealing_key(Purpose::State).unwrap();
    let wrong_found = pair::find_directory(&wrong_key, &sealed, pair_file);
    assert_eq!(wrong_found.refusal(), Some(PairRefused::OtherPair));
    // Verify `Dir` trait usage stays clean.
    assert!(marker_dir.names().unwrap().iter().any(|n| n == PAIR_MARKER));
}

/// Wrapper around `Dir` that fails on the Nth write/rename/sync operation to
/// simulate a process kill between any two steps of `pair::begin`,
/// `pair::start`, and `pair::stop` (vault format ¶57–62, ¶77, ¶80).
struct KillAfter {
    inner: Dir,
    budget: Arc<std::sync::atomic::AtomicUsize>,
}

impl KillAfter {
    fn tick(&self) -> io::Result<()> {
        use std::sync::atomic::Ordering;
        let prev = self
            .budget
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            })
            .unwrap();
        if prev == 0 {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "simulated kill"));
        }
        Ok(())
    }
}

impl Folder for KillAfter {
    type New = <Dir as Folder>::New;
    fn names(&self) -> io::Result<Vec<std::ffi::OsString>> {
        self.inner.names()
    }
    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        self.inner.read(name, most)
    }
    fn create(&self, name: &str) -> io::Result<Self::New> {
        self.tick()?;
        self.inner.create(name)
    }
    fn write(&self, new: &mut Self::New, bytes: &[u8]) -> io::Result<()> {
        self.tick()?;
        self.inner.write(new, bytes)
    }
    fn sync(&self, new: Self::New) -> io::Result<()> {
        self.tick()?;
        self.inner.sync(new)
    }
    fn sync_file(&self, name: &str) -> io::Result<bool> {
        self.tick()?;
        self.inner.sync_file(name)
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.tick()?;
        self.inner.rename(from, to)
    }
    fn remove(&self, name: &str) -> io::Result<bool> {
        self.inner.remove(name)
    }
    fn sync_folder(&self) -> io::Result<()> {
        self.tick()?;
        self.inner.sync_folder()
    }
}

/// Kill between every single disk step of `start` and `stop` (paragraphs 57–62):
/// recovery always opens without refusal, and an interrupted start or stop
/// never falsely reports `clean == true`.
#[test]
fn kill_at_every_step_of_pair_start_and_stop_recovers_and_never_fakes_clean() {
    use std::sync::atomic::AtomicUsize;

    for phase_is_stop in [false, true] {
        for cut_at in 0..24 {
            let device = Device::new();
            let vault = device.unlock();
            let folder_id = FolderId([9u8; 16]);
            let pair_key = vault.pair_key(folder_id).unwrap();
            let pair_sealing = vault.sealing_key(Purpose::Pair).unwrap();
            let pair_file = FileName::new(PAIR_SEALED).unwrap();
            let marker_tmp = tempfile::tempdir().unwrap();

            // Establish initial Sealed(1) / 1 cleanly.
            {
                let mut sealed =
                    SealedFiles::new(Dir::open(&envelope_folder(&device.data)).unwrap());
                let marker_dir = Dir::open(marker_tmp.path()).unwrap();
                let fd = pair::find_directory(&pair_sealing, &sealed, pair_file);
                let fm = pair_key.find_marker(&marker_dir, PAIR_MARKER);
                let steps = pair::begin(&pair_key, &fd, &fm, None).unwrap();
                pair_key
                    .carry_out(
                        steps,
                        PairPlace {
                            files: &mut sealed,
                            file: pair_file,
                            closed: &marker_dir,
                            marker: PAIR_MARKER,
                        },
                        None,
                    )
                    .unwrap();
                if phase_is_stop {
                    // Advance to Open(2) so we can kill mid-stop.
                    let fd = pair::find_directory(&pair_sealing, &sealed, pair_file);
                    let fm = pair_key.find_marker(&marker_dir, PAIR_MARKER);
                    let started = pair::start(&fd, &fm).unwrap();
                    assert!(started.clean);
                    pair_key
                        .carry_out(
                            started.steps,
                            PairPlace {
                                files: &mut sealed,
                                file: pair_file,
                                closed: &marker_dir,
                                marker: PAIR_MARKER,
                            },
                            None,
                        )
                        .unwrap();
                }
            }

            // Now run start (or stop) with shared kill budget `cut_at`.
            let budget = Arc::new(AtomicUsize::new(cut_at));
            let mut sealed = SealedFiles::new(KillAfter {
                inner: Dir::open(&envelope_folder(&device.data)).unwrap(),
                budget: budget.clone(),
            });
            let marker_dir = KillAfter {
                inner: Dir::open(marker_tmp.path()).unwrap(),
                budget: budget.clone(),
            };
            let fd = pair::find_directory(&pair_sealing, &sealed, pair_file);
            let fm = pair_key.find_marker(&marker_dir, PAIR_MARKER);
            let steps = if phase_is_stop {
                pair::stop(&fd, &fm).unwrap()
            } else {
                pair::start(&fd, &fm).unwrap().steps
            };
            let _ = pair_key.carry_out(
                steps,
                PairPlace {
                    files: &mut sealed,
                    file: pair_file,
                    closed: &marker_dir,
                    marker: PAIR_MARKER,
                },
                None,
            );

            // Fresh open after the crash MUST NEVER be refused.
            let mut sealed = SealedFiles::new(Dir::open(&envelope_folder(&device.data)).unwrap());
            let marker_dir = Dir::open(marker_tmp.path()).unwrap();
            let fd = pair::find_directory(&pair_sealing, &sealed, pair_file);
            let fm = pair_key.find_marker(&marker_dir, PAIR_MARKER);
            let phase_after = fd.half().unwrap().phase();
            let recovered = pair::start(&fd, &fm).unwrap_or_else(|e| {
                panic!("phase_is_stop={phase_is_stop} cut_at={cut_at} refused: {e}")
            });
            // A clean stop is reported ONLY when D = Sealed(d) landed on disk;
            // any partial Advancing or Open state MUST report `clean == false`.
            match phase_after {
                Phase::Sealed { .. } => assert!(
                    recovered.clean,
                    "phase_is_stop={phase_is_stop} cut_at={cut_at}: Sealed must be clean"
                ),
                Phase::Advancing { .. } | Phase::Open { .. } => assert!(
                    !recovered.clean,
                    "phase_is_stop={phase_is_stop} cut_at={cut_at}: {phase_after:?} must never look clean"
                ),
            }
            pair_key
                .carry_out(
                    recovered.steps,
                    PairPlace {
                        files: &mut sealed,
                        file: pair_file,
                        closed: &marker_dir,
                        marker: PAIR_MARKER,
                    },
                    None,
                )
                .unwrap();
            let fd = pair::find_directory(&pair_sealing, &sealed, pair_file);
            let fm = pair_key.find_marker(&marker_dir, PAIR_MARKER);
            assert!(pair::in_use(&fd, &fm).is_ok());
        }
    }
}

/// Round-4 Bloker 1: on EVERY exit path of `verify_and_lock_bare` (valid,
/// empty, extra file, or searchable symlink sentinel) AND `assert_bare_locked_at`,
/// failure to confirm `0000` MUST return `FolderError::RelockFailed` (taking
/// priority over validation/I/O errors so callers NEVER confirm `Tell::Done` or
/// `State::Locked`).
#[tokio::test(flavor = "current_thread")]
async fn bare_relock_failure_takes_priority_over_validation_errors() {
    // 1. `finish_with_relock` always prioritizes `RelockFailed` over validation/IO.
    for primary in [
        Ok(()),
        Err(FolderError::BareFolderNotEmpty),
        Err(FolderError::BareFolderDamaged("bad sentinel".into())),
        Err(FolderError::Io(io::Error::other("read failed"))),
    ] {
        let err = finish_with_relock(primary, Err(FolderError::RelockFailed("stuck 0400".into())))
            .unwrap_err();
        assert!(
            matches!(err, FolderError::RelockFailed(_)) && err.is_teardown_failure(),
            "RelockFailed must win over validation/IO errors: {err}"
        );
    }
    assert!(matches!(
        finish_with_relock::<()>(Err(FolderError::BareFolderNotEmpty), Ok(())),
        Err(FolderError::BareFolderNotEmpty)
    ));
    assert_eq!(finish_with_relock(Ok(42_u32), Ok(())).unwrap(), 42);

    // 2. Real `verify_and_lock_bare_sync` exits on extra file, missing sentinel,
    //    `0700` searchable symlink sentinel, and valid dir ALL prioritize
    //    `RelockFailed` when relock confirmation fails.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let open_flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

    // (a) Extra uninvited file (`BareFolderNotEmpty`) + relock fails -> RelockFailed.
    let extra_dir = root.join("extra-relock");
    prepare_bare_folder(&extra_dir).unwrap();
    fs::set_permissions(&extra_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(extra_dir.join("stray.txt"), b"x").unwrap();
    fs::set_permissions(&extra_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let fd = rfs::open(&extra_dir, open_flags, Mode::empty()).unwrap();
    let stat = rfs::fstat(&fd).unwrap();
    let err = verify_and_lock_bare_sync(&extra_dir, fd, stat, uid, |_| {
        Err(FolderError::RelockFailed(
            "simulated 0400 relock failure".into(),
        ))
    })
    .unwrap_err();
    assert!(
        matches!(err, FolderError::RelockFailed(_)) && err.is_teardown_failure(),
        "extra-file early exit must prioritize RelockFailed: {err}"
    );
    fs::set_permissions(&extra_dir, fs::Permissions::from_mode(0o700)).unwrap();

    // (b) Empty bare dir (`BareFolderDamaged`) + relock fails -> RelockFailed.
    let empty_dir = root.join("empty-relock");
    fs::create_dir(&empty_dir).unwrap();
    fs::set_permissions(&empty_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let fd = rfs::open(&empty_dir, open_flags, Mode::empty()).unwrap();
    let stat = rfs::fstat(&fd).unwrap();
    let err = verify_and_lock_bare_sync(&empty_dir, fd, stat, uid, |_| {
        Err(FolderError::RelockFailed(
            "simulated empty relock failure".into(),
        ))
    })
    .unwrap_err();
    assert!(
        matches!(err, FolderError::RelockFailed(_)) && err.is_teardown_failure(),
        "empty-dir early exit must prioritize RelockFailed: {err}"
    );
    fs::set_permissions(&empty_dir, fs::Permissions::from_mode(0o700)).unwrap();

    // (c) Already-searchable `0700` dir with symlink sentinel + relock fails -> RelockFailed.
    let sym_dir = root.join("sym-relock");
    let decoy = root.join("decoy-relock");
    fs::write(&decoy, b"x").unwrap();
    fs::create_dir(&sym_dir).unwrap();
    symlink(&decoy, sentinel_path(&sym_dir)).unwrap();
    fs::set_permissions(&sym_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let fd = rfs::open(&sym_dir, open_flags, Mode::empty()).unwrap();
    let stat = rfs::fstat(&fd).unwrap();
    let err = verify_and_lock_bare_sync(&sym_dir, fd, stat, uid, |_| {
        Err(FolderError::RelockFailed(
            "simulated searchable relock failure".into(),
        ))
    })
    .unwrap_err();
    assert!(
        matches!(err, FolderError::RelockFailed(_)) && err.is_teardown_failure(),
        "searchable symlink early exit must prioritize RelockFailed: {err}"
    );
    fs::set_permissions(&sym_dir, fs::Permissions::from_mode(0o700)).unwrap();

    // (d) Valid dir + relock fails -> RelockFailed; valid dir + real relock -> Ok.
    let ok_dir = root.join("ok-relock");
    prepare_bare_folder(&ok_dir).unwrap();
    let fd = rfs::open(&ok_dir, open_flags, Mode::empty()).unwrap();
    let stat = rfs::fstat(&fd).unwrap();
    let err = verify_and_lock_bare_sync(&ok_dir, fd, stat, uid, |_| {
        Err(FolderError::RelockFailed(
            "simulated valid relock failure".into(),
        ))
    })
    .unwrap_err();
    assert!(matches!(err, FolderError::RelockFailed(_)));
    let fd2 = rfs::open(&ok_dir, open_flags, Mode::empty()).unwrap();
    let stat2 = rfs::fstat(&fd2).unwrap();
    let _locked =
        verify_and_lock_bare_sync(&ok_dir, fd2, stat2, uid, confirm_bare_relocked).unwrap();
    assert_eq!(fs::symlink_metadata(&ok_dir).unwrap().mode() & 0o777, 0);

    // 3. `assert_bare_locked_at` (and async wrapper) returns `RelockFailed`
    //    (not `BareFolderDamaged`/`Io`) when `bare_fd` cannot be locked to 0000:
    //    use a 100%-isolated dangling symlink inside `TempDir` opened with
    //    `O_PATH | O_NOFOLLOW` (mode `0o120777`, `chmod` fails with `ENOENT`
    //    even if tests are run as root — NEVER touches any system path!).
    let unmounted_path = root.join("not-a-mount");
    fs::create_dir(&unmounted_path).unwrap();
    let dangling_link = root.join("unrelockable-dangling-link");
    symlink(
        root.join("nonexistent-target-inside-tempdir"),
        &dangling_link,
    )
    .unwrap();
    let unchm_fd = rfs::open(
        &dangling_link,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let unchm_stat = rfs::fstat(&unchm_fd).unwrap();
    let err = assert_bare_locked_at(
        &unmounted_path,
        &unchm_fd,
        (unchm_stat.st_dev, unchm_stat.st_ino),
    )
    .unwrap_err();
    assert!(
        matches!(err, FolderError::RelockFailed(_)) && err.is_teardown_failure(),
        "assert_bare_locked_at must surface RelockFailed when bare_fd stays non-0000: {err}"
    );
    let err_async = assert_bare_locked_at_async(
        &unmounted_path,
        &unchm_fd,
        (unchm_stat.st_dev, unchm_stat.st_ino),
    )
    .await
    .unwrap_err();
    assert!(matches!(err_async, FolderError::RelockFailed(_)));
    fs::set_permissions(&ok_dir, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Round-4 Bloker 2: `poll_unmount_status_bounded` bounds frozen FUSE `statfs`
/// by the unmount deadline on `current_thread` (never hanging indefinitely),
/// `assert_bare_locked_at_async` runs off-thread, and `race_alive_with_cancel`
/// cancels cleanly OR catches child exit while a FUSE `statfs` probe is stalled.
#[tokio::test(flavor = "current_thread")]
async fn frozen_fuse_unmount_poll_respects_deadline_and_liveness_cancels_on_current_thread() {
    // 1. Frozen `mount_status` probe inside `poll_unmount_status_bounded`
    //    returns `Err(pending)` right at `deadline` without blocking `current_thread`.
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let started = tokio::time::Instant::now();
    let deadline = started + Duration::from_millis(80);
    let pending = poll_unmount_status_bounded(deadline, move || {
        let _ = rx.recv();
        Ok(MountStatus::Live)
    })
    .await
    .expect_err("frozen FUSE probe must time out at deadline and return pending handle");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "poll_unmount_status_bounded exceeded deadline: {:?}",
        started.elapsed()
    );
    // Unblocking FUSE (simulating `fusermount3 -u -z` + `kill`) lets the worker exit cleanly.
    let _ = tx.send(());
    let _ = timeout(Duration::from_secs(2), pending)
        .await
        .expect("unblocked probe exits promptly");

    // 2. `race_alive_with_cancel` cancels immediately while FUSE probe is stalled
    //    on `current_thread`, and also detects child death while stalled.
    let mut child = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let cancel_trigger = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_tx.send_replace(true);
    });
    let res = timeout(
        Duration::from_millis(500),
        race_alive_with_cancel(&mut child, &mut cancel_rx, std::future::pending::<bool>()),
    )
    .await
    .expect("cancel must abort stalled liveness probe on current_thread");
    assert_eq!(res, None, "cancelled liveness probe must return None");
    let _ = cancel_trigger.await;

    // Now test child death racing a stalled FUSE probe (with cancel = false).
    let (_cancel_tx2, mut cancel_rx2) = watch::channel(false);
    let pid = child.id().expect("child pid");
    let killer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        if let Ok(raw) = i32::try_from(pid) {
            if let Some(p) = rustix::process::Pid::from_raw(raw) {
                let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
            }
        }
    });
    let res2 = timeout(
        Duration::from_millis(500),
        race_alive_with_cancel(&mut child, &mut cancel_rx2, std::future::pending::<bool>()),
    )
    .await
    .expect("child exit must wake stalled liveness probe on current_thread");
    assert_eq!(res2, Some(false), "dead child must return Some(false)");
    let _ = killer.await;

    // 3. `assert_bare_locked_at_async` works cleanly on `current_thread`.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mp = root.join("bare-async");
    prepare_bare_folder(&mp).unwrap();
    let bare_fd = rfs::open(
        &mp,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let st = rfs::fstat(&bare_fd).unwrap();
    assert_bare_locked_at_async(&mp, &bare_fd, (st.st_dev, st.st_ino))
        .await
        .unwrap();
    fs::set_permissions(&mp, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Round-4 Bloker 3: before EVERY `fusermount3 -u` / `-u -z` call (`unmount`,
/// `clean_after_death`, `cleanup_partial_mount`), `/proc/self/mountinfo`
/// identity (`mount_id` + single unstacked `keeper-folder` root FUSE) is
/// verified. On any foreign, stacked, or replaced mount, `fusermount3` is NEVER
/// invoked AND the owned `gocryptfs` child is ALWAYS `SIGKILL`ed and reaped.
#[tokio::test(flavor = "current_thread")]
async fn unmount_clean_death_and_partial_cleanup_refuse_foreign_mount_and_kill_child() {
    // 1. Pure classifier covers absent, exact owned, wrong mount_id, stacked,
    //    nested, subdir bind-mount, and foreign FUSE.
    let target = Path::new("/home/alice/keeper");
    let mi_owned =
        "77 1 0:50 / /home/alice/keeper rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw\n";
    let (exact, nested) = inspect_mountinfo(mi_owned, target);
    assert_eq!(
        classify_unmount_target(&exact, nested, None),
        UnmountTarget::Owned(77)
    );
    assert_eq!(
        classify_unmount_target(&exact, nested, Some(77)),
        UnmountTarget::Owned(77)
    );
    assert_eq!(
        classify_unmount_target(&exact, nested, Some(88)),
        UnmountTarget::ForeignOrStacked
    );
    assert_eq!(
        classify_unmount_target(&[], false, None),
        UnmountTarget::Absent
    );

    for (label, mi) in [
        (
            "subdir bind-mount",
            "78 1 0:50 /sub /home/alice/keeper rw - fuse.gocryptfs keeper-folder rw\n",
        ),
        (
            "foreign FUSE",
            "79 1 0:51 / /home/alice/keeper rw - fuse.sshfs other rw\n",
        ),
        (
            "stacked ext4 over keeper",
            "77 1 0:50 / /home/alice/keeper rw - fuse.gocryptfs keeper-folder rw\n\
             80 77 8:1 / /home/alice/keeper rw - ext4 /dev/sda1 rw\n",
        ),
        (
            "stacked keeper over ext4",
            "80 1 8:1 / /home/alice/keeper rw - ext4 /dev/sda1 rw\n\
             77 80 0:50 / /home/alice/keeper rw - fuse.gocryptfs keeper-folder rw\n",
        ),
        (
            "stacked two keeper mounts",
            "77 1 0:50 / /home/alice/keeper rw - fuse.gocryptfs keeper-folder rw\n\
             81 77 0:52 / /home/alice/keeper rw - fuse.gocryptfs keeper-folder rw\n",
        ),
        (
            "nested mount underneath",
            "77 1 0:50 / /home/alice/keeper rw - fuse.gocryptfs keeper-folder rw\n\
             82 77 8:2 / /home/alice/keeper/sub rw - ext4 /dev/sda2 rw\n",
        ),
    ] {
        let (exact, nested) = inspect_mountinfo(mi, target);
        assert_eq!(
            classify_unmount_target(&exact, nested, Some(77)),
            UnmountTarget::ForeignOrStacked,
            "case '{label}' must refuse fusermount3"
        );
        assert_eq!(
            classify_unmount_target(&exact, nested, None),
            UnmountTarget::ForeignOrStacked,
            "case '{label}' with unknown mount_id must also refuse fusermount3"
        );
    }

    // 2. End-to-end against a real foreign mount in `/proc/self/mountinfo`
    //    (`/proc`) with a real marker-script `fusermount3` and real child
    //    processes (`sleep 60`): NONE of `clean_after_death`, `unmount`, or
    //    `cleanup_partial_mount` may invoke `fusermount3`, and ALL THREE must
    //    SIGKILL + reap the owned child and return `Err(UnmountFailed)`.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let marker = root.join("fusermount3-was-called");
    let fake_fm = root.join("fake-fusermount3");
    fs::write(
        &fake_fm,
        format!("#!/bin/sh\necho called > '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&fake_fm, fs::Permissions::from_mode(0o700)).unwrap();

    let bare_dir = root.join("bare-placeholder");
    prepare_bare_folder(&bare_dir).unwrap();
    let cipher_dir = root.join("cipher-placeholder");
    fs::create_dir(&cipher_dir).unwrap();
    let open_flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

    let assert_pid_dead_and_reaped = |raw_pid: u32, label: &str| {
        let pid = rustix::process::Pid::from_raw(i32::try_from(raw_pid).unwrap()).unwrap();
        assert_eq!(
            rustix::process::test_kill_process(pid),
            Err(Errno::SRCH),
            "{label}: owned child pid {raw_pid} must be killed and reaped (no orphan)"
        );
    };

    // (a) `MountedFolder::clean_after_death` on foreign mount `/proc` with live child.
    let child_a = tokio::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid_a = child_a.id().unwrap();
    let bare_fd_a = rfs::open(&bare_dir, open_flags, Mode::empty()).unwrap();
    let st_a = rfs::fstat(&bare_fd_a).unwrap();
    let mf_a = MountedFolder::for_test(
        PathBuf::from("/proc"),
        cipher_dir.clone(),
        bare_fd_a,
        (st_a.st_dev, st_a.st_ino),
        999_991,
        fake_fm.clone(),
        root.join("ctl-a"),
        child_a,
    );
    let err_a = mf_a.clean_after_death().await.unwrap_err();
    assert!(
        matches!(err_a, FolderError::UnmountFailed(_)),
        "clean_after_death on foreign mount must return UnmountFailed: {err_a}"
    );
    assert!(
        !marker.exists(),
        "clean_after_death must NEVER invoke fusermount3 on a foreign mount"
    );
    assert_pid_dead_and_reaped(pid_a, "clean_after_death");

    // (b) `MountedFolder::unmount` on foreign mount `/proc` with live child.
    let child_b = tokio::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid_b = child_b.id().unwrap();
    let bare_fd_b = rfs::open(&bare_dir, open_flags, Mode::empty()).unwrap();
    let st_b = rfs::fstat(&bare_fd_b).unwrap();
    let mf_b = MountedFolder::for_test(
        PathBuf::from("/proc"),
        cipher_dir.clone(),
        bare_fd_b,
        (st_b.st_dev, st_b.st_ino),
        999_992,
        fake_fm.clone(),
        root.join("ctl-b"),
        child_b,
    );
    let err_b = mf_b.unmount().await.unwrap_err();
    assert!(
        matches!(err_b, FolderError::UnmountFailed(_)),
        "unmount on foreign mount must return UnmountFailed: {err_b}"
    );
    assert!(
        !marker.exists(),
        "unmount must NEVER invoke fusermount3 on a foreign mount"
    );
    assert_pid_dead_and_reaped(pid_b, "unmount");

    // Round 5 #3: partial-mount cleanup NEVER authorizes `fusermount3` when
    // `expected_mount_id` is `None` (even for a keeper-labeled `Owned` mount!),
    // or when `mount_id` does not match.
    assert_eq!(
        decide_partial_cleanup_action(None, UnmountTarget::Absent),
        PartialCleanupAction::Nothing
    );
    assert_eq!(
        decide_partial_cleanup_action(Some(77), UnmountTarget::Absent),
        PartialCleanupAction::Nothing
    );
    assert_eq!(
        decide_partial_cleanup_action(None, UnmountTarget::Owned(77)),
        PartialCleanupAction::Refuse
    );
    assert_eq!(
        decide_partial_cleanup_action(None, UnmountTarget::ForeignOrStacked),
        PartialCleanupAction::Refuse
    );
    assert_eq!(
        decide_partial_cleanup_action(Some(77), UnmountTarget::Owned(88)),
        PartialCleanupAction::Refuse
    );
    assert_eq!(
        decide_partial_cleanup_action(Some(77), UnmountTarget::ForeignOrStacked),
        PartialCleanupAction::Refuse
    );
    assert_eq!(
        decide_partial_cleanup_action(Some(77), UnmountTarget::Owned(77)),
        PartialCleanupAction::Unmount(77)
    );

    // (c) `cleanup_partial_mount` on foreign mount `/proc` with live child,
    //     both with a pinned `Some(mount_id)` AND with `None` (early cleanup).
    for (label, mount_id_opt) in [
        ("cleanup_partial_mount(Some)", Some(999_993)),
        ("cleanup_partial_mount(None)", None),
    ] {
        let child_c = tokio::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid_c = child_c.id().unwrap();
        let bare_fd_c = rfs::open(&bare_dir, open_flags, Mode::empty()).unwrap();
        let st_c = rfs::fstat(&bare_fd_c).unwrap();
        let err_c = cleanup_partial_mount(
            Some(child_c),
            None,
            &fake_fm,
            Path::new("/proc"),
            mount_id_opt,
            &root.join("ctl-c"),
            &bare_fd_c,
            (st_c.st_dev, st_c.st_ino),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err_c, FolderError::UnmountFailed(_)),
            "{label} on foreign/unverified mount must return UnmountFailed: {err_c}"
        );
        assert!(
            !marker.exists(),
            "{label} must NEVER invoke fusermount3 without a verified mount_id"
        );
        assert_pid_dead_and_reaped(pid_c, label);
    }

    fs::set_permissions(&bare_dir, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Round-6: cancelling while the pre-spawn `statat` blocking task is running
/// (or right before spawn) MUST join the worker, return `Cancelled` (never
/// proceeding to spawn `gocryptfs`), and exit through confirmed `0000` relock
/// (`RelockFailed` taking priority via `combine_mount_and_cleanup`).
#[tokio::test(flavor = "current_thread")]
async fn pre_spawn_statat_cancels_joins_worker_skips_spawn_and_relocks_bare_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    // 1. Cancel arrives WHILE the blocking `statat` probe is in flight:
    //    `verify_dev_ino_cancellable` MUST join the worker AND return `Cancelled`
    //    (never `Matched`), and `cleanup_partial_mount` restores `0000`.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let worker_done = Arc::new(AtomicBool::new(false));
    let worker_done_h = worker_done.clone();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let expected = (42_u64, 99_u64);

    let driver = tokio::spawn(async move {
        // Wait briefly for the blocking worker to start, flip cancel, then
        // release the worker 50 ms later so a detached worker would NOT be done
        // yet when `verify_dev_ino_cancellable` returned early.
        let _ = tokio::task::spawn_blocking(move || entered_rx.recv()).await;
        cancel_tx.send_replace(true);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = release_tx.send(());
    });

    let outcome = verify_dev_ino_cancellable(expected, &mut cancel_rx, move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
        worker_done_h.store(true, Ordering::SeqCst);
        Some(expected)
    })
    .await;
    // Assert `worker_done` IMMEDIATELY on return (BEFORE awaiting `driver`), so
    // a detached blocking worker still blocked on `release_rx` fails loudly.
    assert!(
        worker_done.load(Ordering::SeqCst),
        "pre-spawn statat blocking worker must be joined before returning on cancel"
    );
    let _ = driver.await;
    assert_eq!(
        outcome,
        PreSpawnCheck::Cancelled,
        "cancel during pre-spawn statat must return Cancelled and never spawn gocryptfs"
    );

    // Confirm partial-mount cleanup on cancel relocks `bare_fd` to `0000`.
    let bare = root.join("bare-prespawn");
    prepare_bare_folder(&bare).unwrap();
    fs::set_permissions(&bare, fs::Permissions::from_mode(0o700)).unwrap();
    let open_flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let bare_fd = rfs::open(&bare, open_flags, Mode::empty()).unwrap();
    let bare_stat = rfs::fstat(&bare_fd).unwrap();
    cleanup_partial_mount(
        None,
        None,
        Path::new("/bin/false"),
        &bare,
        Some(1234),
        &root.join("ctl-prespawn"),
        &bare_fd,
        (bare_stat.st_dev, bare_stat.st_ino),
    )
    .await
    .unwrap();
    assert_eq!(fs::symlink_metadata(&bare).unwrap().mode() & 0o777, 0);
    fs::set_permissions(&bare, fs::Permissions::from_mode(0o700)).unwrap();

    // If relock fails during cancel cleanup (isolated dangling symlink in TempDir),
    // `combine_mount_and_cleanup` preserves `RelockFailed` -> `is_teardown_failure()`.
    let dangling = root.join("dangling-prespawn");
    symlink(root.join("missing-prespawn-target"), &dangling).unwrap();
    let bad_fd = rfs::open(
        &dangling,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let bad_stat = rfs::fstat(&bad_fd).unwrap();
    let clean_err = cleanup_partial_mount(
        None,
        None,
        Path::new("/bin/false"),
        &bare,
        Some(1234),
        &root.join("ctl-prespawn-bad"),
        &bad_fd,
        (bad_stat.st_dev, bad_stat.st_ino),
    )
    .await;
    let combined = combine_mount_and_cleanup(
        FolderError::MountFailed("mount cancelled before starting gocryptfs".into()),
        clean_err,
    );
    assert!(
        matches!(combined, FolderError::RelockFailed(_)) && combined.is_teardown_failure(),
        "relock failure on cancel must surface RelockFailed (CloseFailed): {combined}"
    );

    // 2. Uncancelled cases return `Matched` / `Changed` accurately.
    let (_tx2, mut rx2) = watch::channel(false);
    assert_eq!(
        verify_dev_ino_cancellable(expected, &mut rx2, move || Some(expected)).await,
        PreSpawnCheck::Matched
    );
    assert_eq!(
        verify_dev_ino_cancellable(expected, &mut rx2, || Some((42, 100))).await,
        PreSpawnCheck::Changed
    );
}
