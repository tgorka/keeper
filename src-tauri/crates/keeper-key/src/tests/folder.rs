//! Unit and kill-step tests for closed-folder validation, bare-folder locking,
//! `gocryptfs` version gating, staging, busy-holder scanning, ciphertext
//! durability (`Q-9`), longname orphan detection (`AD-5`), and pairing
//! (`AD-24` ¶57–62).

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::{symlink, MetadataExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::Arc;

use keeper_paths::protection::{envelope_folder, folder_config, PAIR_MARKER, PAIR_SEALED};
use keeper_vault::pair::{self, PairPlace, PairRefused, Phase};
use keeper_vault::{Dir, FileName, Folder, FolderId, Purpose, SealedFiles};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixListener;

use super::Device;
use crate::durability::{
    decrypt_path, encrypt_path, flush_ciphertext, flush_ciphertext_rel, probe_ctl,
    scan_longname_orphans, scan_orphans_with_ctl, validate_relative, ALL_DRIVES, DIRIV_NAME,
    LONGNAME_PREFIX, LONGNAME_SUFFIX,
};
use crate::folder::{
    clean_closed_folder, find_busy_holders, parse_gocryptfs_version, parse_mountinfo,
    prepare_bare_folder, sentinel_path, stage_non_dumpable_gocryptfs, verify_and_lock_bare,
    FolderConfig, FolderError, HolderKind,
};

#[test]
fn gocryptfs_version_parser_enforces_2_7_0_minimum() {
    for (input, expected) in [
        (
            "gocryptfs v2.7.0; go-fuse v2.8.0; 2026-01-15 go1.25.0 linux/amd64",
            Some((2, 7, 0)),
        ),
        (
            "gocryptfs v2.7.0-3-gabcdef; go-fuse v2.8.0",
            Some((2, 7, 0)),
        ),
        ("gocryptfs v2.7.1; go-fuse v2.8.0", Some((2, 7, 1))),
        ("gocryptfs 2.8.0-rc1; go-fuse v2.8.0", Some((2, 8, 0))),
        ("gocryptfs v3.0; go-fuse v3.0", Some((3, 0, 0))),
        // Refused: older than 2.7.0, prerelease of 2.7.0, or malformed.
        ("gocryptfs v2.6.1; go-fuse v2.7.0", None),
        ("gocryptfs v2.5.1; go-fuse v2.5.0", None),
        ("gocryptfs v2.4.0; go-fuse v2.4.0", None),
        ("gocryptfs v2.7.0-rc1; go-fuse v2.8.0", None),
        ("gocryptfs v2.7.0-beta2; go-fuse v2.8.0", None),
        ("gocryptfs v1.9.9; go-fuse v2.0.0", None),
        ("other-tool v2.7.0", None),
        ("gocryptfs not-a-version", None),
        ("", None),
    ] {
        assert_eq!(parse_gocryptfs_version(input), expected, "{input:?}");
    }
}

#[test]
fn mountinfo_parser_matches_exact_and_escaped_paths() {
    let sample = "\
32 1 0:27 / / rw,relatime shared:1 - btrfs /dev/vda2 rw
105 32 0:54 / /home/alice/keeper rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
106 32 0:55 / /home/alice/my\\040keeper\\134dir rw,nosuid,nodev - fuse.gocryptfs keeper-folder rw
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

    // Invalid configs must all be refused.
    let link_parent = root.join("link-parent");
    symlink(&root, &link_parent).unwrap();
    let link_mount = root.join("link-mount");
    symlink(&mount, &link_mount).unwrap();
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
}

#[tokio::test]
async fn clean_closed_folder_is_noop_when_switched_off() {
    let device = Device::new();
    assert!(!clean_closed_folder(&device.data).await.unwrap());
}

#[test]
fn non_dumpable_gocryptfs_staging_uses_mode_0111_and_refreshes_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    let src = dir.path().join("fake-gocryptfs");
    fs::write(&src, b"v1-binary").unwrap();
    fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();

    let staged = stage_non_dumpable_gocryptfs(&src, &runtime).unwrap();
    let meta1 = fs::symlink_metadata(&staged).unwrap();
    assert_eq!(meta1.mode() & 0o777, 0o111);
    let ino1 = meta1.ino();

    // Unchanged source reuses the existing 0111 staged file.
    let staged2 = stage_non_dumpable_gocryptfs(&src, &runtime).unwrap();
    assert_eq!(staged2, staged);
    assert_eq!(fs::symlink_metadata(&staged2).unwrap().ino(), ino1);

    // Replaced source (new inode) atomically refreshes the 0111 copy.
    let src_new = dir.path().join("fake-gocryptfs.new");
    fs::write(&src_new, b"v2-binary-longer").unwrap();
    fs::set_permissions(&src_new, fs::Permissions::from_mode(0o755)).unwrap();
    fs::rename(&src_new, &src).unwrap();

    let staged3 = stage_non_dumpable_gocryptfs(&src, &runtime).unwrap();
    let meta3 = fs::symlink_metadata(&staged3).unwrap();
    assert_eq!(meta3.mode() & 0o777, 0o111);
    assert_ne!(meta3.ino(), ino1);
    assert_eq!(meta3.len(), b"v2-binary-longer".len() as u64);

    // Restore readable mode for tempdir cleanup.
    fs::set_permissions(&staged3, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn busy_holder_scan_sees_open_file_in_child_process() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("held.txt");
    fs::write(&file, b"hello").unwrap();

    // Spawn a child holding `file` open via stdin and standing in `root` as cwd.
    let opened = fs::File::open(&file).unwrap();
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(&root)
        .stdin(opened)
        .spawn()
        .unwrap();
    let pid = child.id();

    let holders = find_busy_holders(&root, &[]);
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        holders
            .iter()
            .any(|h| h.pid == pid && h.kind == HolderKind::WorkingDir && h.path == root),
        "expected cwd holder for pid {pid}, got {holders:?}"
    );
    assert!(
        holders
            .iter()
            .any(|h| h.pid == pid && h.kind == HolderKind::OpenFile && h.path == file),
        "expected open-file holder for pid {pid}, got {holders:?}"
    );
}

#[test]
fn durability_validates_paths_flushes_ciphertext_and_detects_longname_orphans() {
    // Path validation
    assert!(validate_relative("").is_err());
    assert!(validate_relative("/abs/path").is_err());
    assert!(validate_relative("../escape").is_err());
    assert!(validate_relative("a/../b").is_err());
    assert!(validate_relative("./dot").is_err());
    assert!(validate_relative("a\0b").is_err());
    assert!(validate_relative(&"a".repeat(4097)).is_err());
    assert!(validate_relative("drive/sub/note.md").is_ok());

    // Ciphertext layout with:
    // - intact longname in `enc_drive_a`
    // - 0-byte `.name` (Q-9 exact power-cut failure!) in `enc_drive_b`
    // - missing `.name` in `enc_drive_c/nested`
    let dir = tempfile::tempdir().unwrap();
    let cipher = dir.path().canonicalize().unwrap();
    fs::create_dir_all(cipher.join("enc_drive_a")).unwrap();
    fs::write(cipher.join("enc_drive_a").join(DIRIV_NAME), [1u8; 16]).unwrap();
    let ok_name = format!("{LONGNAME_PREFIX}okhash");
    fs::write(cipher.join("enc_drive_a").join(&ok_name), b"body").unwrap();
    fs::write(
        cipher
            .join("enc_drive_a")
            .join(format!("{ok_name}{LONGNAME_SUFFIX}")),
        b"encrypted-name-bytes",
    )
    .unwrap();

    // Flush succeeds on both longname file and directory with `gocryptfs.diriv`,
    // and also traverses ancestor `gocryptfs.diriv` and ancestor longname `.name`
    // sidecars (refusing a symlinked ancestor `gocryptfs.diriv` or `.name`).
    flush_ciphertext_rel(&cipher, Path::new(&format!("enc_drive_a/{ok_name}"))).unwrap();
    flush_ciphertext_rel(&cipher, Path::new("enc_drive_a")).unwrap();
    let long_dir = format!("{LONGNAME_PREFIX}longdirhash");
    fs::create_dir_all(cipher.join("enc_drive_a").join(&long_dir)).unwrap();
    fs::write(
        cipher.join("enc_drive_a").join(&long_dir).join("leaf-file"),
        b"leaf",
    )
    .unwrap();
    let decoy = dir.path().join("decoy");
    fs::write(&decoy, b"x").unwrap();
    symlink(
        &decoy,
        cipher
            .join("enc_drive_a")
            .join(format!("{long_dir}{LONGNAME_SUFFIX}")),
    )
    .unwrap();
    assert!(flush_ciphertext_rel(
        &cipher,
        Path::new(&format!("enc_drive_a/{long_dir}/leaf-file"))
    )
    .is_err());
    fs::remove_file(
        cipher
            .join("enc_drive_a")
            .join(format!("{long_dir}{LONGNAME_SUFFIX}")),
    )
    .unwrap();
    fs::write(
        cipher
            .join("enc_drive_a")
            .join(format!("{long_dir}{LONGNAME_SUFFIX}")),
        b"encrypted-dir-name",
    )
    .unwrap();
    symlink(
        &decoy,
        cipher.join("enc_drive_a").join(&long_dir).join(DIRIV_NAME),
    )
    .unwrap();
    assert!(flush_ciphertext_rel(
        &cipher,
        Path::new(&format!("enc_drive_a/{long_dir}/leaf-file"))
    )
    .is_err());
    fs::remove_file(cipher.join("enc_drive_a").join(&long_dir).join(DIRIV_NAME)).unwrap();
    fs::write(
        cipher.join("enc_drive_a").join(&long_dir).join(DIRIV_NAME),
        [2u8; 16],
    )
    .unwrap();
    flush_ciphertext_rel(
        &cipher,
        Path::new(&format!("enc_drive_a/{long_dir}/leaf-file")),
    )
    .unwrap();
    fs::remove_dir_all(cipher.join("enc_drive_a").join(&long_dir)).unwrap();
    fs::remove_file(
        cipher
            .join("enc_drive_a")
            .join(format!("{long_dir}{LONGNAME_SUFFIX}")),
    )
    .unwrap();

    // Clean scan when every `.name` is present and non-empty.
    let map: HashMap<&str, &str> = [
        ("enc_drive_a", "drive-a"),
        ("enc_drive_b", "drive-b"),
        ("enc_drive_c/nested", "drive-c/sub"),
    ]
    .into_iter()
    .collect();
    let clean =
        scan_longname_orphans(&cipher, |rel| map.get(rel).map(|s| (*s).to_owned())).unwrap();
    assert!(clean.is_clean(), "{clean:?}");

    // 0-byte `.name` sidecar -> orphan detected for `drive-b`.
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

    // Missing `.name` sidecar -> orphan detected for `drive-c`.
    fs::create_dir_all(cipher.join("enc_drive_c/nested")).unwrap();
    let missing_name = format!("{LONGNAME_PREFIX}missinghash");
    fs::write(
        cipher.join("enc_drive_c/nested").join(&missing_name),
        b"body",
    )
    .unwrap();

    let found =
        scan_longname_orphans(&cipher, |rel| map.get(rel).map(|s| (*s).to_owned())).unwrap();
    assert_eq!(found.orphans, 2);
    assert_eq!(
        found.held_drives,
        vec!["drive-b".to_owned(), "drive-c".to_owned()]
    );

    // If decryption of an orphan's parent fails, fail closed with `["*"]`.
    let fail_closed = scan_longname_orphans(&cipher, |_| None).unwrap();
    assert_eq!(fail_closed.orphans, 2);
    assert_eq!(fail_closed.held_drives, vec![ALL_DRIVES.to_owned()]);
}

#[tokio::test]
async fn ctl_socket_client_encrypts_decrypts_flushes_and_scans_orphans() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let cipher = root.join("cipher");
    let ctl = root.join("gocryptfs.ctl");
    fs::create_dir_all(cipher.join("enc_drive")).unwrap();
    let long = format!("{LONGNAME_PREFIX}abc123");
    fs::write(cipher.join("enc_drive").join(&long), b"data").unwrap();
    // 0-byte sidecar simulates power-cut orphan.
    fs::write(
        cipher
            .join("enc_drive")
            .join(format!("{long}{LONGNAME_SUFFIX}")),
        b"",
    )
    .unwrap();

    let listener = UnixListener::bind(&ctl).unwrap();
    let long_for_srv = Arc::new(long.clone());
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let long_name = long_for_srv.clone();
            tokio::spawn(async move {
                let mut req = Vec::new();
                let _ = stream.read_to_end(&mut req).await;
                let json: serde_json::Value = serde_json::from_slice(&req).unwrap();
                let reply = if let Some(plain) = json.get("EncryptPath").and_then(|v| v.as_str()) {
                    if plain == "my-drive/very-long-name" {
                        format!(r#"{{"Result":"enc_drive/{long_name}","ErrNo":0}}"#)
                    } else if plain == ".keeper-internal" {
                        r#"{"Result":"enc_internal","ErrNo":0}"#.to_owned()
                    } else {
                        r#"{"ErrNo":2,"ErrText":"ENOENT"}"#.to_owned()
                    }
                } else if let Some(enc) = json.get("DecryptPath").and_then(|v| v.as_str()) {
                    if enc == "enc_drive" {
                        r#"{"Result":"my-drive","ErrNo":0}"#.to_owned()
                    } else {
                        r#"{"ErrNo":2,"ErrText":"ENOENT"}"#.to_owned()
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
    flush_ciphertext(&cipher, &ctl, "my-drive/very-long-name")
        .await
        .unwrap();
    let scan = scan_orphans_with_ctl(&cipher, &ctl).await.unwrap();
    assert_eq!(scan.orphans, 1);
    assert_eq!(scan.held_drives, vec!["my-drive".to_owned()]);

    server.abort();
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
