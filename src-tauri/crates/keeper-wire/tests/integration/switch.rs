//! Story 123.3 switch tests: debug-only override (AC13), stop latency on
//! switch-off, and compose refusal; 123.4-AC7: switching off ends a stream
//! and a call in flight. Companion E04 S4: a socket with a window answers
//! `open_window` while the switch is on.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_runtime::{app_module, AppInfo, Runtime};
use keeper_runtime_api::{BoxFuture, Reply};
use keeper_wire::{follow_switch, Dispatch, Launcher, Limits, DEBUG_ON_VAR};
use keeper_wire_api::client::Client;
use keeper_wire_api::{socket_path, Code, DataLock};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

fn test_info() -> AppInfo {
    AppInfo {
        version: "0.12.0".to_owned(),
        build: "switch-test".to_owned(),
        snapshot_digest: "deadbeef".to_owned(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

fn workspace_target_dir(cargo: &str, manifest_path: &Path) -> PathBuf {
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
        ])
        .arg(manifest_path)
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse cargo metadata JSON");
    PathBuf::from(
        metadata["target_directory"]
            .as_str()
            .expect("target_directory in cargo metadata"),
    )
}

#[test]
fn ac13_only_a_debug_build_serves_with_the_override() {
    let cargo = env!("CARGO");
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let target_dir = workspace_target_dir(cargo, &manifest_path);

    for (profile, release, expect_socket) in [("debug", false, true), ("release", true, false)] {
        let mut build = Command::new(cargo);
        build
            .args([
                "build",
                "--example",
                "switch_probe",
                "-p",
                "keeper-wire",
                "--manifest-path",
            ])
            .arg(&manifest_path);
        if release {
            build.arg("--release");
        }
        let status = build.status().expect("run cargo build for switch_probe");
        assert!(
            status.success(),
            "cargo build --example switch_probe ({profile}) failed: {status}"
        );

        let bin = target_dir
            .join(profile)
            .join("examples")
            .join("switch_probe");
        assert!(bin.is_file(), "expected built binary at {}", bin.display());

        let dir = common::data_dir();
        let sock = socket_path(dir.path());

        let mut child = Command::new(&bin)
            .arg(dir.path())
            .arg("2000")
            .env(DEBUG_ON_VAR, "1")
            .spawn()
            .expect("spawn switch_probe");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut appeared = false;
        while Instant::now() < deadline {
            if sock.exists() {
                appeared = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        let exit = child.wait().expect("wait for switch_probe");
        assert!(
            exit.success(),
            "switch_probe ({profile}) exited with {exit}"
        );
        assert_eq!(
            appeared, expect_socket,
            "profile={profile}: expected socket appeared={expect_socket}, got {appeared}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switch_off_stops_within_a_second() {
    let dir = common::data_dir();
    let sock = socket_path(dir.path());
    let lock = Arc::new(DataLock::acquire(dir.path(), "switch-test").expect("acquire lock"));

    let (runtime, _local) = Runtime::build(test_info(), vec![app_module()]).expect("build runtime");
    let dispatcher: Arc<dyn Dispatch> = Arc::new(runtime.wire_dispatcher(Arc::new(
        keeper_runtime::ClosedHost(keeper_runtime_api::Listener::App),
    )));

    let enabled = Arc::new(AtomicBool::new(false));
    let (quit_tx, quit_rx) = watch::channel(false);

    let enabled_for_task = Arc::clone(&enabled);
    let task = tokio::spawn(async move {
        follow_switch(
            lock,
            move || enabled_for_task.load(Ordering::SeqCst),
            move || Ok(Arc::clone(&dispatcher)),
            None,
            Limits::default(),
            quit_rx,
        )
        .await;
    });

    enabled.store(true, Ordering::SeqCst);
    assert!(
        common::eventually(Duration::from_secs(1), || sock.exists()).await,
        "socket did not appear within 1s of switch on"
    );

    let stream = UnixStream::connect(&sock)
        .await
        .expect("connect client to wire.sock");

    let off_at = Instant::now();
    enabled.store(false, Ordering::SeqCst);

    assert!(
        common::eventually(Duration::from_millis(1200), || !sock.exists()).await,
        "socket path still existed {:?} after switch off",
        off_at.elapsed()
    );
    assert!(
        off_at.elapsed() <= Duration::from_millis(1200),
        "socket path disappeared after {:?} (> 1.2s)",
        off_at.elapsed()
    );

    let remaining = Duration::from_millis(1200).saturating_sub(off_at.elapsed());
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let read = tokio::time::timeout(remaining, reader.read_until(b'\n', &mut line))
        .await
        .expect("connected stream did not read EOF or close frame within 1.2s of switch off");
    match read {
        Ok(0) | Err(_) => {}
        Ok(_) => {
            let frame: serde_json::Value =
                serde_json::from_slice(&line).expect("close frame must be valid JSON");
            assert_eq!(frame["type"], "close", "expected close frame, got {frame}");
        }
    }

    let _ = quit_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("follow_switch did not stop on quit")
        .expect("follow_switch task panicked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switch_compose_refusal_warns_and_serves_nothing() {
    let dir = common::data_dir();
    let sock = socket_path(dir.path());
    let lock = Arc::new(DataLock::acquire(dir.path(), "switch-refuse-test").expect("acquire lock"));
    let (quit_tx, quit_rx) = watch::channel(false);

    let task = tokio::spawn(async move {
        follow_switch(
            lock,
            || true,
            || Err("no".to_owned()),
            None,
            Limits::default(),
            quit_rx,
        )
        .await;
    });

    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        !sock.exists(),
        "socket should not exist after compose refusal"
    );

    let _ = quit_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("follow_switch did not stop on quit")
        .expect("follow_switch task panicked");
}

/// 123.4-AC7: with a stream open and a call in flight on one connection,
/// switching off ends both within a second, with exactly one `close` frame
/// and nothing after it, and the socket file is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_off_ends_a_stream_and_a_call_in_flight() {
    let dir = common::data_dir();
    let sock = socket_path(dir.path());
    let lock = Arc::new(DataLock::acquire(dir.path(), "switch-test").expect("acquire lock"));
    let fixture = common::Fixture::new(1);
    let dispatcher: Arc<dyn Dispatch> = Arc::new(common::FixtureDispatch(Arc::clone(&fixture)));

    let enabled = Arc::new(AtomicBool::new(true));
    let (quit_tx, quit_rx) = watch::channel(false);
    let enabled_for_task = Arc::clone(&enabled);
    let task = tokio::spawn(async move {
        follow_switch(
            lock,
            move || enabled_for_task.load(Ordering::SeqCst),
            move || Ok(Arc::clone(&dispatcher)),
            None,
            Limits::default(),
            quit_rx,
        )
        .await;
    });
    assert!(
        common::eventually(Duration::from_secs(1), || sock.exists()).await,
        "socket did not appear"
    );

    let mut raw = common::Raw::connect(&sock).await;
    raw.hello().await;
    let stream_id = common::id();
    raw.watch(&stream_id, "fx.stream_held", serde_json::json!({}))
        .await;
    let first = raw.frame().await.expect("the stream's first event");
    assert_eq!(first["type"], "event", "{first}");
    let call_id = common::id();
    raw.call(&call_id, "fx.held", serde_json::json!({"n": 1}))
        .await;
    assert!(
        common::eventually(Duration::from_secs(1), || {
            common::Counts::get(&fixture.counts.calls) >= 2
        })
        .await,
        "the call did not reach its handler"
    );

    let off_at = Instant::now();
    enabled.store(false, Ordering::SeqCst);
    let frames = tokio::time::timeout(Duration::from_millis(1200), raw.until_closed())
        .await
        .expect("the connection did not end within a second of the switch");
    assert!(off_at.elapsed() <= Duration::from_millis(1200));
    let closes: Vec<_> = frames.iter().filter(|f| f["type"] == "close").collect();
    assert_eq!(closes.len(), 1, "exactly one close frame: {frames:?}");
    assert_eq!(
        frames.last().map(|f| f["type"].clone()),
        Some(serde_json::json!("close")),
        "nothing after the close frame: {frames:?}"
    );
    assert!(
        common::eventually(Duration::from_millis(1200), || !sock.exists()).await,
        "the socket file is still there"
    );
    assert!(off_at.elapsed() <= Duration::from_millis(1500));

    let _ = quit_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("follow_switch did not stop on quit")
        .expect("follow_switch task panicked");
}

/// A window that records the links it was asked to open.
#[derive(Default)]
struct Window(Mutex<Vec<Option<String>>>);

impl Launcher for Window {
    fn app_version(&self) -> String {
        "0.0.0-window".to_owned()
    }
    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        self.0.lock().unwrap().push(link);
        Box::pin(std::future::ready(Ok(
            serde_json::json!({"window": "focused"}),
        )))
    }
}

/// Companion E04 S4, E04-REQ-05: with a window the socket answers
/// `open_window` beside its catalogue while the switch is on; a connection
/// the switch-off ended opens nothing, and nobody is there to connect to.
/// With no window the frame is an unknown type, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_is_opened_while_the_switch_is_on() {
    const LINK: &str = "keeper://view/journey";
    for with_window in [true, false] {
        let dir = common::data_dir();
        let sock = socket_path(dir.path());
        let lock = Arc::new(DataLock::acquire(dir.path(), "switch-test").expect("acquire lock"));
        let fixture = common::Fixture::new(1);
        let dispatcher: Arc<dyn Dispatch> = Arc::new(common::FixtureDispatch(fixture));
        let window = Arc::new(Window::default());
        let launcher = with_window.then(|| Arc::clone(&window) as Arc<dyn Launcher>);
        let enabled = Arc::new(AtomicBool::new(true));
        let on = Arc::clone(&enabled);
        let (quit_tx, quit_rx) = watch::channel(false);
        let task = tokio::spawn(follow_switch(
            lock,
            move || on.load(Ordering::SeqCst),
            move || Ok(Arc::clone(&dispatcher)),
            launcher,
            Limits::default(),
            quit_rx,
        ));
        assert!(
            common::eventually(Duration::from_secs(1), || sock.exists()).await,
            "socket did not appear"
        );
        let client = Client::connect(dir.path(), "switch-test").await.unwrap();
        assert!(!client
            .describe(Default::default())
            .await
            .unwrap()
            .operations
            .is_empty());
        let answer = client.open_window(Some(LINK.to_owned())).await;
        let asked = std::mem::take(&mut *window.0.lock().unwrap());
        if with_window {
            assert_eq!(answer.unwrap(), serde_json::json!({"window": "focused"}));
            assert_eq!(asked, [Some(LINK.to_owned())]);
        } else {
            let refused = answer.unwrap_err();
            assert_eq!(refused.code, Code::InvalidArgument);
            assert_eq!(refused.field.as_deref(), Some("/type"));
        }

        enabled.store(false, Ordering::SeqCst);
        assert!(
            common::eventually(Duration::from_millis(1200), || {
                !sock.exists() && client.is_closed()
            })
            .await,
            "the switch-off left the socket or the connection"
        );
        let refused = client.open_window(Some(LINK.to_owned())).await.unwrap_err();
        assert_eq!(refused.code, Code::Unavailable);
        assert!(Client::connect(dir.path(), "switch-test").await.is_err());
        assert_eq!(*window.0.lock().unwrap(), []);

        let _ = quit_tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("follow_switch did not stop on quit")
            .expect("follow_switch task panicked");
    }
}
