//! The real worker for this crate's tests, as shipped: `cargo build --profile
//! graph-worker -p keeper-graph-query --bins`.
//!
//! nextest runs each test in a process of its own, and each of them asks cargo
//! for the worker. On macOS cargo removes a program it has built already and
//! copies it to its place again, every time, so that for a moment there is
//! none, or a part of one. A test therefore has cargo work while no other test
//! does, and runs a copy of the worker which cargo knows nothing of.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use sha2::{Digest, Sha256};

use crate::runtime::{Runtime, VerifiedWorker};

/// The worker, and the digest of its bytes, which is its name too.
static WORKER: LazyLock<(PathBuf, String)> = LazyLock::new(|| {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the workspace");
    let places = workspace.join("target/graph-worker");
    let kept = places.join("for-tests");
    std::fs::create_dir_all(&kept).expect("a folder");
    let turn = std::fs::File::create(kept.join("turn")).expect("a lock");
    // Given back when this process has its worker, or ends.
    turn.lock().expect("one at a time");

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = std::process::Command::new(cargo)
        .args(["build", "--quiet", "--profile", "graph-worker"])
        .args(["-p", "keeper-graph-query", "--bins", "--manifest-path"])
        .arg(workspace.join("Cargo.toml"))
        .status()
        .expect("cargo runs");
    assert!(status.success(), "the graph worker builds");

    // Copied first and read then: the name says what is in the copy, and the
    // copy is there by that name whole or not at all.
    let copy = kept.join("copy");
    std::fs::copy(places.join("keeper-graph-query"), &copy).expect("worker bytes");
    let digest: String = Sha256::digest(std::fs::read(&copy).expect("the copy"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let own = kept.join(&digest);
    if own.exists() {
        std::fs::remove_file(&copy).expect("one is enough");
    } else {
        std::fs::rename(&copy, &own).expect("a name of its own");
    }
    (own, digest)
});

/// The worker in a runtime of its own.
pub(crate) fn worker() -> Arc<Runtime> {
    let (path, digest) = &*WORKER;
    // The worker corroborates `no_new_privs` itself (its execution-class
    // check), so the spawning test thread carries it, as agentd's do.
    #[cfg(target_os = "linux")]
    rustix::thread::set_no_new_privs(true).expect("no_new_privs");
    Arc::new(Runtime::for_tests(
        VerifiedWorker::open(path, Some(digest)).expect("verified worker"),
    ))
}
