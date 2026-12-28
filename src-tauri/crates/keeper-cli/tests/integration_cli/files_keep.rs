//! `keeper-cli files keep` and `files get` as a server and a dev container
//! run them (story 119.6): the real binary over a seeded replica and the
//! testkit's store stand-in, which counts every `GET` by object.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use keeper_ports::{Link, Replica, ReplicaSpec, RowOp, StoreSlot};
use keeper_replica::SyncularReplica;
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::reaped;
use reaped::Reaped;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const EVENT_ID: &str = "01J00000000000000000000099";
const ROOT: &str = "01J00000000000000000000001";
const DOCS: &str = "01J00000000000000000000002";
const LOGS_ROOT: &str = "01J00000000000000000000003";
/// The size floor the tests keep under: tgdrive's 262 144 B, scaled down.
const BELOW: u64 = 1_000;

fn pattern_bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| b'a' + ((i.wrapping_mul(31).wrapping_add(usize::from(seed))) % 26) as u8)
        .collect()
}

fn content_id(bytes: &[u8]) -> String {
    let mut out = String::from("sha256:");
    for byte in Sha256::digest(bytes) {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn upsert(table: &str, value: Value) -> RowOp {
    let mut values: serde_json::Map<String, Value> =
        serde_json::from_value(value).expect("row object");
    values.insert("author_actor".into(), json!("ana"));
    values.insert("author_client".into(), json!("ana.1"));
    RowOp::Upsert {
        table: table.into(),
        values,
        base_version: None,
    }
}

fn entry(id: &str, drive_key: &str, parent: &str, name: &str, file: Option<&[u8]>) -> RowOp {
    let (kind, cid, size) = match file {
        Some(bytes) => ("file", json!(content_id(bytes)), json!(bytes.len() as u64)),
        None => ("dir", Value::Null, Value::Null),
    };
    upsert(
        "files_entries",
        json!({
            "id": id,
            "domain": "alpha",
            "drive_key": drive_key,
            "parent_id": parent,
            "name": name,
            "name_fold": name.to_lowercase(),
            "kind": kind,
            "content_id": cid,
            "size": size,
            "media_type": Value::Null,
            "mtime_ms": Value::Null,
            "mode": "normal",
            "revision": "1",
            "lifecycle": "live",
            "created_event_id": EVENT_ID,
            "updated_event_id": EVENT_ID,
            "updated_seq": "1",
        }),
    )
}

fn file_id(n: usize) -> String {
    format!("01J{:023}", 10 + n)
}

/// Write `ops` into the replica at `state`, as rows that arrived: nothing of
/// them waits to be sent.
fn write_rows(state: &Path, url: &str, ops: Vec<RowOp>) {
    commit_rows(state, url, ops);
    let conn = rusqlite::Connection::open(state.join("alpha.sqlite")).expect("open sqlite");
    conn.execute("DELETE FROM _syncular_outbox", [])
        .expect("clear the outbox");
}

/// Commit `ops` into the replica at `state`: they wait in its outbox.
fn commit_rows(state: &Path, url: &str, ops: Vec<RowOp>) {
    std::fs::create_dir_all(state).expect("state dir");
    let replica = SyncularReplica::open(ReplicaSpec {
        database: "alpha".into(),
        path: state.join("alpha.sqlite"),
        client_id: Some("ana.1".into()),
        link: Some(Link {
            base_url: format!("{}/alpha", url.trim_end_matches('/')),
            token: "seed".into(),
            store: StoreSlot::default(),
        }),
        units: keeper_files::units("alpha", "ana", "ana.1"),
        watch_presence: None,
    })
    .expect("open replica");
    replica.mutate(ops).expect("seed rows");
    Replica::close(&replica);
    Replica::join(&replica);
}

/// Drive `notes` (and the reserved `.keeper-logs` beside it, holding one
/// file) with `Docs/<name>` for each file, every body seeded in the store.
fn seed(state: &Path, store: &StandIn, files: &[(&str, &[u8])], log: &[u8]) {
    let drives = json!([
        {"name": ".keeper-logs", "root_id": LOGS_ROOT},
        {"name": "notes", "root_id": ROOT},
    ])
    .to_string();
    let mut ops = vec![
        upsert(
            "files_head",
            json!({"id": "alpha", "domain": "alpha", "seq": "3", "event_id": EVENT_ID,
                   "digest": "d", "drives": drives}),
        ),
        entry(ROOT, "alpha/notes", ROOT, "notes", None),
        entry(DOCS, "alpha/notes", ROOT, "Docs", None),
        entry(
            LOGS_ROOT,
            "alpha/.keeper-logs",
            LOGS_ROOT,
            ".keeper-logs",
            None,
        ),
        entry(
            "01J00000000000000000000004",
            "alpha/.keeper-logs",
            LOGS_ROOT,
            "device.log",
            Some(log),
        ),
    ];
    store.seed(log);
    for (n, (name, bytes)) in files.iter().enumerate() {
        store.seed(bytes);
        ops.push(entry(&file_id(n), "alpha/notes", DOCS, name, Some(bytes)));
    }
    write_rows(state, &store.server_url(), ops);
}

/// A token file at `dir/token` holding the stand-in's token, at `mode`.
fn token_file(dir: &Path, store: &StandIn, mode: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("token");
    std::fs::write(&path, format!("{}\n", store.token())).expect("write token");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    path
}

fn files_cmd(state: &Path, store: &StandIn, token: &Path) -> Command {
    let mut cmd = crate::own_home::alone(Command::new(BIN));
    cmd.args(["files", "--json", "--state"])
        .arg(state)
        .args([
            "--url",
            &store.server_url(),
            "--database",
            "alpha",
            "--actor",
            "ana",
            "--client",
            "ana.1",
            "--wait-ms",
            "300",
            "--token-file",
        ])
        .arg(token)
        .env_remove("KEEPER_FILES_TOKEN");
    cmd
}

fn keep_cmd(state: &Path, store: &StandIn, token: &Path, folder: &Path) -> Command {
    let mut cmd = files_cmd(state, store, token);
    cmd.args(["keep", "--drive", "notes", "--folder"])
        .arg(folder)
        .args([
            "--below",
            &BELOW.to_string(),
            "--pin",
            "*.md",
            "--pin",
            "*.txt",
        ]);
    cmd
}

fn once(state: &Path, store: &StandIn, token: &Path, folder: &Path) -> (Value, Output) {
    let output = keep_cmd(state, store, token, folder)
        .arg("--once")
        .output()
        .expect("run keep");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let answer: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "keep printed no JSON ({e}): {stdout:?} stderr={:?}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (answer, output)
}

/// Every regular file under `folder` but keeper's own (`.keeper-sync`), by
/// drive path, with its bytes.
fn regular_files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir).expect("read dir") {
            let item = item.expect("dir entry");
            let path = item.path();
            let rel = path
                .strip_prefix(folder)
                .expect("under folder")
                .to_string_lossy()
                .into_owned();
            if rel == ".keeper-sync" {
                continue;
            }
            let kind = item.file_type().expect("file type");
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                found.push((rel, std::fs::read(&path).expect("read file")));
            }
        }
    }
    found.sort();
    found
}

fn paths(found: &[(String, Vec<u8>)]) -> BTreeSet<String> {
    found.iter().map(|(path, _)| path.clone()).collect()
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    folder: PathBuf,
    store: StandIn,
    token: PathBuf,
}

fn fixture(files: &[(&str, &[u8])]) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let state = root.join("state");
    let store = StandIn::start("alpha");
    seed(&state, &store, files, b"the device log, never kept");
    let token = token_file(&root, &store, 0o600);
    Fixture {
        folder: root.join("folder"),
        _dir: dir,
        root,
        state,
        store,
        token,
    }
}

/// 119.6-AC1 and AC8 (the device log): the folder holds exactly the files
/// the rule selects, each hashing to its id; nothing else is fetched, and
/// nothing of the device-log drive is held.
#[test]
fn keep_holds_exactly_the_rule_set_and_fetches_nothing_else() {
    let small = pattern_bytes(600, 1);
    let big_md = pattern_bytes(5_000, 2);
    let big_txt = pattern_bytes(3_000, 3);
    let big_bin = pattern_bytes(4_000, 4);
    let edge = pattern_bytes(BELOW as usize, 5);
    let f = fixture(&[
        ("small.bin", &small),
        ("notes.md", &big_md),
        ("long.txt", &big_txt),
        ("video.bin", &big_bin),
        ("edge.bin", &edge),
    ]);

    let (answer, output) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(output.status.code(), Some(0), "keep failed: {answer}");
    assert_eq!(answer["ok"], true);

    let found = regular_files(&f.folder);
    let expected: BTreeSet<String> = ["Docs/small.bin", "Docs/notes.md", "Docs/long.txt"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(paths(&found), expected, "the folder is not the rule's set");
    for (path, bytes) in &found {
        let seeded = match path.as_str() {
            "Docs/small.bin" => &small,
            "Docs/notes.md" => &big_md,
            _ => &big_txt,
        };
        assert_eq!(content_id(bytes), content_id(seeded), "{path}");
        assert_eq!(bytes.len(), seeded.len(), "{path}");
    }
    for bytes in [&small, &big_md, &big_txt] {
        assert_eq!(f.store.gets_of(&content_id(bytes)), 1);
    }
    // Not selected (the floor is strict: a file of exactly BELOW bytes is
    // not below it), never fetched.
    for bytes in [&big_bin, &edge] {
        assert_eq!(f.store.gets_of(&content_id(bytes)), 0);
    }
    assert_eq!(
        f.store.gets_of(&content_id(b"the device log, never kept")),
        0,
        "the device log's file was fetched"
    );

    // A second pass fetches nothing more.
    let before = f.store.store_gets();
    let (again, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(again["ok"], true);
    assert_eq!(f.store.store_gets(), before);
    assert_eq!(again["arrived"], json!([]));

    // The device log is refused as the drive to keep.
    let refused = files_cmd(&f.state, &f.store, &f.token)
        .args(["keep", "--drive", ".keeper-logs", "--folder"])
        .arg(f.root.join("logs"))
        .arg("--once")
        .output()
        .expect("run keep of the log");
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(!f.root.join("logs").join(".keeper-logs").exists());
}

/// 119.6-AC8: a labelled entry the rule selects is neither pinned nor
/// fetched and is listed as left out, in the report and in one `anomaly:`
/// line; the other selected files are pinned. A private note is left out
/// silently and never written to the folder.
#[test]
fn a_labelled_entry_is_left_out_and_never_fetched() {
    let labelled = pattern_bytes(500, 7);
    let plain = pattern_bytes(2_500, 8);
    let secret = b"Private note #private\n".to_vec();
    let f = fixture(&[
        ("graph.bin", &labelled),
        ("plain.md", &plain),
        ("secret.md", &secret),
    ]);
    write_rows(
        &f.state,
        &f.store.server_url(),
        vec![upsert(
            "files_entry_sources",
            json!({"id": file_id(0), "domain": "alpha", "revision": "1",
                   "sources": "[\"research\"]"}),
        )],
    );

    let (answer, output) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(output.status.code(), Some(0), "keep failed: {answer}");
    assert_eq!(answer["left_out"], json!(["Docs/graph.bin"]));
    assert_eq!(
        paths(&regular_files(&f.folder)),
        BTreeSet::from(["Docs/plain.md".to_owned()])
    );
    assert_eq!(f.store.gets_of(&content_id(&labelled)), 0);
    assert!(
        !f.store
            .grant_requests()
            .iter()
            .any(|request| request.contains("upload-grant")),
        "keep asked for an upload grant"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("anomaly:") && line.contains("left out"))
        .collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    assert!(lines[0].contains("Docs/graph.bin"), "{stderr}");
}

/// 119.6-AC5: a file written into the folder is never queued or uploaded
/// and is named as a local edit; when its path changes upstream, both
/// versions are on disk, the local one under 119.3's conflict name.
#[test]
fn a_local_edit_is_never_uploaded_and_is_kept_beside_an_upstream_change() {
    let original = pattern_bytes(2_000, 11);
    let f = fixture(&[("draft.md", &original)]);
    let (first, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(first["ok"], true, "{first}");

    let held = f.folder.join("Docs/draft.md");
    let edit = b"written on the server, never to be uploaded".to_vec();
    std::fs::write(&held, &edit).expect("edit");
    std::fs::write(f.folder.join("Docs/new.md"), b"a new file here").expect("new file");

    let (answer, output) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["local_edits"], json!(["Docs/draft.md"]));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("anomaly:") && line.contains("Docs/draft.md")),
        "{stderr}"
    );
    assert_eq!(std::fs::read(&held).expect("kept"), edit);

    // Upstream changes the same path.
    let upstream = pattern_bytes(2_200, 12);
    f.store.seed(&upstream);
    let mut changed = entry(
        &file_id(0),
        "alpha/notes",
        DOCS,
        "draft.md",
        Some(&upstream),
    );
    if let RowOp::Upsert { values, .. } = &mut changed {
        values.insert("revision".into(), json!("2"));
    }
    write_rows(&f.state, &f.store.server_url(), vec![changed]);

    let (after, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(after["ok"], true, "{after}");
    let copies = after["conflict_copies"].as_array().expect("copies");
    assert_eq!(copies.len(), 1, "{after}");
    let copy = copies[0].as_str().expect("copy path");
    assert!(
        copy.starts_with("Docs/draft") && copy != "Docs/draft.md",
        "{copy}"
    );
    assert_eq!(std::fs::read(f.folder.join(copy)).expect("copy"), edit);
    assert_eq!(std::fs::read(&held).expect("upstream"), upstream);

    // Nothing was ever uploaded or queued.
    assert_eq!(f.store.store_bytes_received(), 0);
    assert!(!f
        .store
        .grant_requests()
        .iter()
        .any(|request| request.contains("upload-grant") || request.contains("/plans")));
    let queue = std::fs::read_to_string(f.state.join("files-queue.json")).unwrap_or_default();
    assert!(
        !queue.contains("draft") && !queue.contains("new.md"),
        "{queue}"
    );
}

/// 119.6-AC9: stopped, the folder renamed to another root, started there:
/// adopted with no fetch, only the changed file re-hashed and handled as a
/// local edit; and back the same way. A file fetched by a pass is read once
/// more by a pass at least `RACY_MS` (2 s) after it arrived; from then on its
/// record vouches for it (review R6).
#[test]
fn a_folder_moved_to_another_root_is_adopted_without_a_fetch_and_back() {
    let a = pattern_bytes(700, 21);
    let b = pattern_bytes(2_000, 22);
    let c = pattern_bytes(3_000, 23);
    let f = fixture(&[("a.bin", &a), ("b.md", &b), ("c.txt", &c)]);
    let (first, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(
        first["arrived"].as_array().map(Vec::len),
        Some(3),
        "{first}"
    );
    let gets = f.store.store_gets();
    std::thread::sleep(Duration::from_millis(2_200));
    let (settle, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(
        settle["rehashed"].as_array().map(Vec::len),
        Some(3),
        "{settle}"
    );
    assert_eq!(settle["local_edits"], json!([]), "{settle}");

    let moved = f.root.join("moved");
    std::fs::rename(&f.folder, &moved).expect("move the folder");
    // Changed while stopped, at the same size.
    let mut edited = std::fs::read(moved.join("Docs/b.md")).expect("read b");
    edited[0] ^= 0xff;
    std::fs::write(moved.join("Docs/b.md"), &edited).expect("edit b");

    let (there, _) = once(&f.state, &f.store, &f.token, &moved);
    assert_eq!(there["ok"], true, "{there}");
    assert_eq!(there["relocated"], true, "{there}");
    assert_eq!(there["rehashed"], json!(["Docs/b.md"]));
    assert_eq!(there["local_edits"], json!(["Docs/b.md"]));
    assert_eq!(f.store.store_gets(), gets, "the move fetched");
    assert_eq!(std::fs::read(moved.join("Docs/b.md")).expect("b"), edited);

    std::fs::rename(&moved, &f.folder).expect("move it back");
    let (back, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(back["ok"], true, "{back}");
    assert_eq!(back["relocated"], true, "{back}");
    assert_eq!(back["local_edits"], json!(["Docs/b.md"]));
    assert_eq!(f.store.store_gets(), gets, "the move back fetched");
    assert_eq!(std::fs::read(f.folder.join("Docs/a.bin")).expect("a"), a);
}

/// 119.6-AC4: killed with `SIGKILL` during the first materialisation and
/// started again, it finishes, and no completed file is fetched twice.
#[test]
fn a_killed_first_materialisation_restarts_without_refetching_a_completed_file() {
    let bodies: Vec<Vec<u8>> = (0..6).map(|n| pattern_bytes(40_000, 30 + n)).collect();
    let names: Vec<String> = (0..6).map(|n| format!("f{n}.bin")).collect();
    let files: Vec<(&str, &[u8])> = names
        .iter()
        .zip(&bodies)
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let f = fixture(&files);

    f.store.throttle(Some((4_096, Duration::from_millis(20))));
    let mut child = Reaped(
        keep_cmd(&f.state, &f.store, &f.token, &f.folder)
            .args(["--pin", "*.bin", "--once"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn keep"),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while f.store.store_bytes_served() < 100_000 {
        assert!(Instant::now() < deadline, "no progress");
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().expect("SIGKILL");
    let _ = child.wait();
    f.store.throttle(None);

    let completed: Vec<&Vec<u8>> = bodies
        .iter()
        .zip(&names)
        .filter(|(bytes, name)| {
            std::fs::read(f.folder.join("Docs").join(name)).is_ok_and(|held| &held == *bytes)
        })
        .map(|(bytes, _)| bytes)
        .collect();
    assert!(!completed.is_empty(), "nothing completed before the kill");
    assert!(
        completed.len() < bodies.len(),
        "everything completed before the kill"
    );

    let output = keep_cmd(&f.state, &f.store, &f.token, &f.folder)
        .args(["--pin", "*.bin", "--once"])
        .output()
        .expect("run keep");
    let answer: Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).expect("keep JSON");
    assert_eq!(output.status.code(), Some(0), "{answer}");
    for (bytes, name) in bodies.iter().zip(&names) {
        let held = std::fs::read(f.folder.join("Docs").join(name)).expect("held");
        assert_eq!(content_id(&held), content_id(bytes), "{name}");
    }
    for bytes in completed {
        assert_eq!(
            f.store.gets_of(&content_id(bytes)),
            1,
            "a completed file was fetched twice"
        );
    }
}

/// 119.6-AC7: a token file its group or others may read is refused at
/// start; the running process's command line and its output hold no token.
#[test]
fn a_readable_token_file_is_refused_and_no_token_is_shown() {
    let f = fixture(&[("a.md", b"hello")]);
    let open_token = token_file(&f.root, &f.store, 0o640);
    let refused = keep_cmd(&f.state, &f.store, &open_token, &f.folder)
        .arg("--once")
        .output()
        .expect("run keep");
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let said = String::from_utf8_lossy(&refused.stdout);
    assert!(said.contains("0640"), "{said}");
    assert!(!said.contains(f.store.token()), "{said}");
    assert!(!f.folder.exists(), "a refused start wrote the folder");
    let _ = token_file(&f.root, &f.store, 0o600);

    // A running keep (no --once): its command line and everything it says.
    let mut child = Reaped(
        keep_cmd(&f.state, &f.store, &f.token, &f.folder)
            .args(["--interval-ms", "200"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn keep"),
    );
    // The file becomes visible before keep prints the completed pass. Wait
    // for that report before stopping the child and retain its entire output.
    let mut out = BufReader::new(child.stdout.take().expect("piped stdout"));
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = String::new();
        while out.read_line(&mut said).expect("read report") != 0 {
            if said.contains("\"ok\":true") {
                break;
            }
        }
        let _ = send.send((out, said));
    });
    let (mut out, mut said) = receive
        .recv_timeout(Duration::from_secs(30))
        .expect("keep never reported a completed pass");
    assert!(f.folder.join("Docs/a.md").exists(), "keep never kept a.md");
    let ps = Command::new("ps")
        .args(["-ww", "-o", "args=", "-p", &child.id().to_string()])
        .output()
        .expect("ps");
    let args = String::from_utf8_lossy(&ps.stdout);
    assert!(args.contains("keep"), "ps did not show the process: {args}");
    assert!(
        !args.contains(f.store.token()),
        "the token is on the command line"
    );
    child.kill().expect("stop keep");
    let _ = child.wait();
    out.read_to_string(&mut said)
        .expect("read remaining stdout");
    if let Some(mut err) = child.stderr.take() {
        err.read_to_string(&mut said).expect("read stderr");
    }
    assert!(said.contains("\"ok\":true"), "{said}");
    assert!(!said.contains(f.store.token()), "the token was printed");
}

/// 119.6-AC6 (the client's half): `files get` prints the cached file's path
/// alone, its bytes hash to the content id, and a labelled entry is reported
/// as left out (the server's `files.labelled`), with nothing fetched.
#[test]
fn get_prints_the_cached_path_and_reports_a_labelled_entry_left_out() {
    let body = pattern_bytes(50_000, 41);
    let labelled = pattern_bytes(5_000, 42);
    let secret = b"Private note #private\n";
    let f = fixture(&[
        ("big.bin", &body),
        ("graph.bin", &labelled),
        ("secret.md", secret),
    ]);
    f.store.label(&content_id(&labelled));

    let mut get = files_cmd(&f.state, &f.store, &f.token);
    get.args(["get", "--drive", "notes", "Docs/big.bin"]);
    // The human answer: the path alone, as `lfs-object` printed one.
    let args: Vec<_> = get
        .get_args()
        .filter(|arg| *arg != "--json")
        .map(ToOwned::to_owned)
        .collect();
    let printed = crate::own_home::alone(Command::new(BIN))
        .args(&args)
        .output()
        .expect("run get");
    assert_eq!(printed.status.code(), Some(0), "{printed:?}");
    let path = String::from_utf8(printed.stdout).expect("utf-8");
    let path = Path::new(path.trim_end_matches('\n'));
    assert!(path.starts_with(&f.state), "{}", path.display());
    assert_eq!(
        content_id(&std::fs::read(path).expect("cached")),
        content_id(&body)
    );

    let left = files_cmd(&f.state, &f.store, &f.token)
        .args(["get", "--drive", "notes", "Docs/graph.bin"])
        .output()
        .expect("run get of the labelled entry");
    assert_eq!(left.status.code(), Some(2), "{left:?}");
    let answer: Value =
        serde_json::from_str(String::from_utf8_lossy(&left.stdout).trim()).expect("json");
    assert_eq!(answer["code"], "left_out", "{answer}");
    assert_eq!(answer["detail"]["path"], "Docs/graph.bin", "{answer}");
    assert_eq!(f.store.gets_of(&content_id(&labelled)), 0);

    let priv_out = files_cmd(&f.state, &f.store, &f.token)
        .args(["get", "--drive", "notes", "Docs/secret.md"])
        .output()
        .expect("run get of the private note");
    assert_ne!(priv_out.status.code(), Some(0), "{priv_out:?}");
    let priv_answer: Value =
        serde_json::from_str(String::from_utf8_lossy(&priv_out.stdout).trim()).expect("json");
    assert_eq!(priv_answer["code"], "private", "{priv_answer}");
}

/// The labelled-entry source row for file `n`.
fn labelled_row(n: usize) -> RowOp {
    upsert(
        "files_entry_sources",
        json!({"id": file_id(n), "domain": "alpha", "revision": "1",
               "sources": "[\"research\"]"}),
    )
}

/// 119.6 review R2: entries labelled after they arrived leave the served
/// folder, edited or not; a local edit is kept (never destroyed) in keeper's
/// own `.keeper-sync/left-out` and named.
#[test]
fn s1196_r2_files_labelled_after_they_arrived_leave_the_folder_and_an_edit_is_kept() {
    let plain = pattern_bytes(1_500, 51);
    let draft = pattern_bytes(1_600, 52);
    let f = fixture(&[("plain.md", &plain), ("draft.md", &draft)]);
    let (first, _) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(
        first["arrived"].as_array().map(Vec::len),
        Some(2),
        "{first}"
    );
    let edit = b"edited on the server before the label arrived".to_vec();
    std::fs::write(f.folder.join("Docs/draft.md"), &edit).expect("edit");

    write_rows(
        &f.state,
        &f.store.server_url(),
        vec![labelled_row(0), labelled_row(1)],
    );
    let (answer, output) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(output.status.code(), Some(0), "{answer}");
    assert!(
        regular_files(&f.folder).is_empty(),
        "labelled bytes stay in the served folder: {answer}"
    );
    assert_eq!(answer["local_edits"], json!(["Docs/draft.md"]), "{answer}");
    assert!(
        answer["kept_aside"]
            .as_array()
            .is_some_and(|kept| kept.contains(&json!("Docs/draft.md"))),
        "{answer}"
    );
    // The bodies there, beside the state and outside the served tree
    // (M-714-2); each has its note (`<id>.json`) beside it.
    assert!(
        !f.folder.join(".keeper-sync/left-out").exists()
            || std::fs::read_dir(f.folder.join(".keeper-sync/left-out"))
                .expect("list")
                .next()
                .is_none(),
        "labelled bytes kept inside the served tree"
    );
    let left = f.state.join("left-out");
    let kept: Vec<Vec<u8>> = std::fs::read_dir(&left)
        .expect("left-out")
        .map(|item| item.expect("item").path())
        .filter(|path| path.extension().is_none())
        .map(|path| std::fs::read(path).expect("read"))
        .collect();
    assert!(kept.contains(&edit), "the local edit was not kept");
    // keeper's own unedited bytes are removed only when the `/proc` walk
    // answers `Closed`; under process churn it may answer `Unknown`, and then
    // they are kept aside, never lost (the removal itself is proved with an
    // injected probe in keeper-files' writeback seam tests). Either way they
    // are not a local edit.
    let plain_kept = answer["kept_aside"]
        .as_array()
        .is_some_and(|kept| kept.contains(&json!("Docs/plain.md")));
    if !plain_kept {
        assert_eq!(answer["removed"], json!(["Docs/plain.md"]), "{answer}");
    }
    assert_eq!(kept.len(), 1 + usize::from(plain_kept), "{answer}");
}

/// 119.6 review R5: the token file is opened once, never through a link: a
/// symlink to a `0600` token file is refused and nothing is fetched.
#[test]
fn s1196_r5_a_token_file_reached_through_a_link_is_refused() {
    let f = fixture(&[("a.md", b"hello")]);
    let link = f.root.join("token-link");
    std::os::unix::fs::symlink(&f.token, &link).expect("symlink");
    let refused = keep_cmd(&f.state, &f.store, &link, &f.folder)
        .arg("--once")
        .output()
        .expect("run keep");
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let said = String::from_utf8_lossy(&refused.stdout);
    assert!(!said.contains(f.store.token()), "{said}");
    assert!(!f.folder.exists(), "a refused start wrote the folder");
    assert_eq!(f.store.store_gets(), 0);
}

/// 119.6 review R8: a state whose replica holds unsent commits is refused
/// before any request: keep never sends anything.
#[test]
fn s1196_r8_a_state_with_unsent_commits_is_refused_before_any_request() {
    let f = fixture(&[("a.md", b"hello")]);
    commit_rows(
        &f.state,
        &f.store.server_url(),
        vec![entry(
            &file_id(9),
            "alpha/notes",
            DOCS,
            "late.md",
            Some(b"x"),
        )],
    );
    // The seeding replica's own requests are not keep's.
    let before = f.store.grant_requests().len();
    let (answer, output) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(output.status.code(), Some(2), "{answer}");
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|said| said.contains("unsent")),
        "{answer}"
    );
    assert_eq!(
        f.store.grant_requests().len(),
        before,
        "keep made a request: {:?}",
        f.store.grant_requests()
    );
    assert_eq!(f.store.store_gets(), 0);
    assert!(!f.folder.exists(), "a refused start wrote the folder");
}

/// 119.6 review R9: started while the server cannot be reached, keep
/// fetches the selected file once it can, without a restart.
#[test]
fn s1196_r9_an_offline_start_fetches_once_the_server_answers() {
    let body = pattern_bytes(1_200, 61);
    let f = fixture(&[("late.md", &body)]);
    f.store.set_reachable(false);
    let mut child = Reaped(
        keep_cmd(&f.state, &f.store, &f.token, &f.folder)
            .args(["--interval-ms", "200"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn keep"),
    );
    let held = f.folder.join("Docs/late.md");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f.folder.join(".keeper-sync").exists() {
        assert!(Instant::now() < deadline, "keep never made a pass");
        assert!(child.try_wait().expect("wait").is_none(), "keep exited");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(!held.exists());
    f.store.set_reachable(true);
    while !held.exists() {
        assert!(
            Instant::now() < deadline,
            "the file never arrived after the server answered"
        );
        assert!(child.try_wait().expect("wait").is_none(), "keep exited");
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().expect("stop keep");
    let _ = child.wait();
    assert_eq!(std::fs::read(&held).expect("held"), body);
}

/// A folder whose node has the mark, as the graph's rows say it.
fn marked(folder: &str) -> Vec<RowOp> {
    let (node, tag) = (file_id(900), file_id(901));
    vec![
        upsert(
            "kg_nodes",
            json!({"id": node, "graph": "alpha", "kind": "Collection", "title": "Docs",
                "description": Value::Null, "properties": "{}", "lifecycle": "active",
                "revision": "1", "lifecycle_revision": "1", "created_event_id": EVENT_ID,
                "updated_event_id": EVENT_ID}),
        ),
        // The one table whose rows name no author.
        RowOp::Upsert {
            table: "kg_file_refs".into(),
            values: serde_json::from_value(json!({"entry_id": folder, "graph": "alpha",
                "node_id": node, "node_kind": "Collection"}))
            .expect("row object"),
            base_version: None,
        },
        upsert(
            "kg_tags",
            json!({"id": tag, "graph": "alpha", "text": "private", "revision": "1",
                "created_event_id": EVENT_ID, "updated_event_id": EVENT_ID}),
        ),
        upsert(
            "kg_node_tags",
            json!({"id": format!("{node}/{tag}"), "graph": "alpha", "node_id": node,
                "tag_id": tag, "created_event_id": EVENT_ID}),
        ),
    ]
}

/// A file that was kept and became private since leaves the folder, for its text lies open there to
/// every program, and nothing says so: no list, no line of the log, also not by the name it had.
#[test]
fn a_kept_file_that_became_private_leaves_the_folder_and_is_named_nowhere() {
    let (plain, draft, gone) = (
        b"plain words".as_slice(),
        b"a draft".as_slice(),
        b"gone".as_slice(),
    );
    let f = fixture(&[("plain.md", plain), ("draft.md", draft), ("gone.md", gone)]);
    let (first, output) = once(&f.state, &f.store, &f.token, &f.folder);
    assert_eq!(output.status.code(), Some(0), "{first}");
    assert_eq!(regular_files(&f.folder).len(), 3, "{first}");
    let edit = b"edited here before it was marked".to_vec();
    std::fs::write(f.folder.join("Docs/draft.md"), &edit).expect("edit");
    std::fs::remove_file(f.folder.join("Docs/gone.md")).expect("remove");

    let mut rows = marked(DOCS);
    // One of them was renamed at the server as well: it lies here under the name it had.
    rows.push(entry(
        &file_id(0),
        "alpha/notes",
        DOCS,
        "elsewhere.md",
        Some(plain),
    ));
    write_rows(&f.state, &f.store.server_url(), rows);
    for asked in ["as it becomes private", "and again"] {
        let (answer, output) = once(&f.state, &f.store, &f.token, &f.folder);
        assert_eq!(output.status.code(), Some(0), "{asked}: {answer}");
        let said = format!("{answer}{}", String::from_utf8_lossy(&output.stderr));
        for name in ["plain", "draft", "gone", "elsewhere"] {
            assert!(!said.contains(name), "{asked}: {name} in {said}");
        }
        assert!(regular_files(&f.folder).is_empty(), "{asked}: {said}");
    }
    // What was written here is nobody else's to lose.
    let left = std::fs::read_dir(f.state.join("left-out")).expect("left-out");
    let mut kept = left.map(|item| std::fs::read(item.expect("item").path()).expect("read"));
    assert!(
        kept.any(|bytes| bytes == edit),
        "the local edit was not kept"
    );
}
