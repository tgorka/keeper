//! 114.5's `accounts domains --data-dir <device dir> --url <server>`, run as
//! the binary, on a device's data directory (`hq/` and `keeper.db` in it):
//! the generated verb reads the kept view in-process, claims nothing, takes no
//! lock and prints the whole view model (story 123.7, review H1).
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use keeper_accounts::{DomainsState, DomainsVm, Unsent};
use keeper_accounts_api::discovery::DomainEntry;
use keeper_accounts_api::DomainKind;
use keeper_ports::server::ServerUrl;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const URL: &str = "https://hq.example.org";

fn entry(name: &str, kind: DomainKind) -> DomainEntry {
    DomainEntry {
        name: name.to_owned(),
        mount: format!("/{name}"),
        kind,
        display_name: name.to_owned(),
        replaced_repository: None,
        graph_root: None,
        files_writes: None,
        store: None,
    }
}

/// A device's data directory as the app leaves it: its database, and the
/// view kept under `hq/servers/<server>/`, with a group and the general
/// domain listed and one domain left.
fn device_dir() -> (tempfile::TempDir, Value) {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("keeper.db"), b"").expect("keeper.db");
    let mut view = DomainsVm {
        state: DomainsState::Current,
        ..DomainsVm::default()
    };
    view.discovered(
        &[
            entry("tgdrive", DomainKind::Personal),
            entry("crew", DomainKind::Group),
            entry("general", DomainKind::General),
        ],
        42,
    );
    view.leave(
        "scratch",
        Unsent {
            outbox: 2,
            graph_intents: 1,
            unreadable: false,
        },
        43,
    );
    let server = ServerUrl::parse(URL).expect("parses").expect("an address");
    let path = keeper_accounts::kept_view_path(dir.path(), &server);
    fs::create_dir_all(path.parent().expect("parent")).expect("hq/servers/…");
    fs::write(&path, serde_json::to_vec(&view).expect("json")).expect("kept view");
    let want = serde_json::to_value(&view).expect("json");
    (dir, want)
}

/// Every entry under `dir`, with its size: what a read must leave as it was.
fn tree(dir: &Path) -> BTreeMap<PathBuf, u64> {
    let mut found = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in fs::read_dir(&at).expect("read_dir") {
            let entry = entry.expect("entry");
            let meta = entry.metadata().expect("metadata");
            if meta.is_dir() {
                stack.push(entry.path());
            }
            found.insert(entry.path(), meta.len());
        }
    }
    found
}

fn accounts(dir: &Path, url: &str) -> (Option<i32>, String, String) {
    let out = Command::new(BIN)
        .args(["accounts", "domains", "--json", "--data-dir"])
        .arg(dir)
        .args(["--url", url])
        .env_remove("KEEPER_GRAPH_TOKEN")
        .output()
        .expect("keeper-cli runs");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Hold `<dir>/keeper.lock` from another process, as a running app does.
fn hold_lock(dir: &Path) -> Child {
    let lock = dir.join("keeper.lock");
    fs::write(&lock, "").expect("lock file");
    let mut holder = Command::new("flock")
        .arg("-x")
        .arg(&lock)
        .args(["-c", "echo locked; read _"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("flock");
    let mut line = String::new();
    BufReader::new(holder.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("locked");
    assert_eq!(line.trim(), "locked");
    holder
}

#[test]
fn the_114_5_argv_reads_a_device_s_kept_view_and_touches_nothing() {
    let (dir, want) = device_dir();
    let before = tree(dir.path());

    // e114-e.sh's form: the whole view model, one JSON line, exit 0.
    let (code, out, err) = accounts(dir.path(), URL);
    assert_eq!(code, Some(0), "{out} {err}");
    let printed: Value = serde_json::from_str(&out).expect("one JSON line");
    assert_eq!(printed, want);
    let kinds: Vec<&str> = printed["domains"]
        .as_array()
        .expect("domains")
        .iter()
        .map(|d| d["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(kinds, ["personal", "group", "general"]);
    assert_eq!(printed["left"][0]["name"], "scratch");
    // Nothing claimed, locked or opened: no marker, no lock file, no replica.
    assert_eq!(tree(dir.path()), before, "the read wrote into the device");

    // While the app holds the device's lock, the read still answers.
    let mut holder = hold_lock(dir.path());
    let (code, out, err) = accounts(dir.path(), URL);
    drop(holder.stdin.take());
    let _ = holder.wait();
    assert_eq!(code, Some(0), "{out} {err}");
    assert_eq!(serde_json::from_str::<Value>(&out).expect("json"), want);

    // 114.5's exit codes: no view for that server 3, not an address 2.
    let (code, out, _) = accounts(dir.path(), "https://other.example.org");
    assert_eq!(code, Some(3), "{out}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).expect("json")["error"],
        "no_view"
    );
    let (code, out, _) = accounts(dir.path(), "not an address");
    assert_eq!(code, Some(2), "{out}");
    assert!(!dir.path().join(".keeper-cli").exists());
}
