//! Story 123.5 as real processes on real sockets: `keeper-cli` against
//! `keeper-cli serve`, a test composition (keeper's runtime with a fixture
//! module and a fixture stream, served by keeper-wire's own listener) and a
//! scripted listener that speaks `keeper.wire.v1` by hand.
//!
//! - AC1: the fixture module's twelve operations are twelve verbs of the
//!   thin client; a listener with eleven offers eleven.
//! - AC3: the five mode cases, each with its exit code and sentence; no open
//!   under the app's data directory (`strace`, where it is installed).
//! - AC4: `--follow`, one line per event; SIGINT sends `cancel` and the
//!   listener's open-stream count is 0 within a second; no `--follow` is `2`.
//! - AC5: one case per exit code and error class, each with its document.
//! - AC6: drift: one warning and a working call; a refused input names its
//!   field; an operation only the listener holds is a verb and answers.
//! - AC7: no token on the command line or in the output; a thin client runs
//!   with none in its environment.
//! - AC8: `graph decide` as a thin client: `NOT_FOUND`, exit `2`, the class's
//!   sentence.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(target_os = "linux")]

use std::fs;
use std::future::Future;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_app_api::DomainVm;
use keeper_runtime::{app_module, AppInfo, ClosedHost, Runtime, WireDispatcher};
use keeper_runtime_api::{
    Bindings, CallContext, CliHint, Contributions, Door, Effect, ErrorCode, Kind, Listener,
    Manifest, Module, OpError, OperationSpec, ProposalForm, Read, Reply, Scope, Write,
};
use keeper_wire::{Dispatch, Hooks, Limits, Server, Stream};
use keeper_wire_api::{DataLock, Detail, OperationEntry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use super::reaped;
use reaped::Reaped;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const TOKEN: &str = "keeper-test-token-5f3a9c";
const NOT_RUNNING: &str = "keeper is not running, or its wire is off: start keeper and switch the wire on in Settings, or run `keeper-cli serve` on a state of its own";
const WIRE_OFF: &str = "keeper is running here and its wire is off";
const NOT_OURS: &str =
    "This directory was not written by keeper-cli. Use a state directory of keeper-cli's own.";
const DECIDE_ELSEWHERE: &str = "a proposal is decided in keeper's Settings, or, with keeper quit, by a `keeper-cli` state of your own — never over the socket";

// ---------------------------------------------------------------- fixture

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EchoIn {
    /// How many.
    limit: u32,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FailIn {
    /// The error code to answer with.
    code: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoIn {}

fn schema<T: JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

const fn op(
    id: &'static str,
    kind: Kind,
    effect: Effect,
    input: fn() -> schemars::Schema,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "a fixture operation",
        scope: Scope::App,
        private: keeper_runtime_api::Private::CarriesNone,
        proposal: ProposalForm::None,
        input,
        output: schema::<Value>,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &[],
            positional: &[],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// Eleven operations of the runtime; the twelfth, `fixture.ticks`, is the
/// stream [`Composition`] serves beside them.
static FIXTURE_OPS: &[OperationSpec] = &[
    op("fixture.echo", Kind::Query, Effect::Read, schema::<EchoIn>),
    op("fixture.fail", Kind::Query, Effect::Read, schema::<FailIn>),
    op("fixture.slow", Kind::Query, Effect::Read, schema::<NoIn>),
    op(
        "fixture.store",
        Kind::Command,
        Effect::Write,
        schema::<NoIn>,
    ),
    op("fixture.one", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.two", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.three", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.four", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.five", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.six", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.seven", Kind::Query, Effect::Read, schema::<NoIn>),
];

/// The same list without `fixture.store`.
static FIXTURE_OPS_WITHOUT_STORE: &[OperationSpec] = &[
    op("fixture.echo", Kind::Query, Effect::Read, schema::<EchoIn>),
    op("fixture.fail", Kind::Query, Effect::Read, schema::<FailIn>),
    op("fixture.slow", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.one", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.two", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.three", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.four", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.five", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.six", Kind::Query, Effect::Read, schema::<NoIn>),
    op("fixture.seven", Kind::Query, Effect::Read, schema::<NoIn>),
];

struct FixtureModule {
    operations: &'static [OperationSpec],
}

fn code_of(name: &str) -> ErrorCode {
    match name {
        "NOT_FOUND" => ErrorCode::NotFound,
        "INVALID_ARGUMENT" => ErrorCode::InvalidArgument,
        "REFUSED" => ErrorCode::Refused,
        "UNAVAILABLE" => ErrorCode::Unavailable,
        "CONFLICT" => ErrorCode::Conflict,
        "DEADLINE_EXCEEDED" => ErrorCode::DeadlineExceeded,
        "CANCELLED" => ErrorCode::Cancelled,
        "RESOURCE_EXHAUSTED" => ErrorCode::ResourceExhausted,
        _ => ErrorCode::Internal,
    }
}

impl Module for FixtureModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "fixture",
            requires: &[],
            operations: self.operations,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        bindings.read(
            "fixture.echo",
            |_: CallContext<Read>, input: EchoIn| async move {
                Ok(json!({"ok": true, "limit": input.limit}))
            },
        );
        bindings.read(
            "fixture.fail",
            |_: CallContext<Read>, input: FailIn| async move {
                // `not_started`: keeper's own kind for a call cancelled before it ran.
                Err::<Value, _>(OpError::new(code_of(&input.code), "not_started", "fixture"))
            },
        );
        bindings.read("fixture.slow", |_: CallContext<Read>, _: NoIn| async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok(json!({"ok": true}))
        });
        if self.operations.iter().any(|o| o.id == "fixture.store") {
            bindings.write(
                "fixture.store",
                |_: CallContext<Write>, _: NoIn| async move { Ok(json!({"ok": true})) },
            );
        }
        for id in [
            "fixture.one",
            "fixture.two",
            "fixture.three",
            "fixture.four",
            "fixture.five",
            "fixture.six",
            "fixture.seven",
        ] {
            bindings.read(id, |_: CallContext<Read>, _: NoIn| async move {
                Ok(json!({"ok": true}))
            });
        }
    }
}

/// keeper's runtime with the fixture module, and the fixture stream.
struct Composition {
    inner: WireDispatcher,
    stream: bool,
}

const TICKS: &str = "fixture.ticks";

impl Dispatch for Composition {
    fn app_version(&self) -> String {
        self.inner.app_version()
    }
    fn catalogue_digest(&self) -> String {
        self.inner.catalogue_digest()
    }
    fn kind(&self, door: Door, operation: &str) -> Option<Kind> {
        if self.stream && operation == TICKS {
            return Some(Kind::Stream);
        }
        Dispatch::kind(&self.inner, door, operation)
    }
    fn call(
        &self,
        door: Door,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'static>> {
        Dispatch::call(&self.inner, door, call_id, operation, input)
    }
    fn watch(&self, door: Door, operation: &str, input: Value) -> Stream {
        if self.stream && operation == TICKS {
            return Box::pin(futures_util::stream::unfold(0_u64, |n| async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Some((Ok(json!({"tick": n})), n + 1))
            }));
        }
        Dispatch::watch(&self.inner, door, operation, input)
    }
    fn describe(&self, door: Door, detail: Detail) -> Vec<OperationEntry> {
        let mut entries = Dispatch::describe(&self.inner, door, detail);
        if self.stream {
            entries.push(OperationEntry {
                id: TICKS.into(),
                kind: "stream".into(),
                effect: "read".into(),
                summary: "a tick every 100 ms".into(),
                input_schema: Some(json!({"type": "object", "properties": {}})),
                output_schema: None,
                write_as: None,
                page: None,
                hosted: None,
            });
            entries.sort_by(|a, b| a.id.cmp(&b.id));
        }
        entries
    }
}

struct Listening {
    server: Server,
}

/// Serve the test composition on `state`'s socket: `operations` of the
/// fixture module (and the stream when `stream`), `digest` in its hello.
fn listen(
    state: &Path,
    operations: &'static [OperationSpec],
    stream: bool,
    digest: &str,
) -> Listening {
    listen_with_app(state, operations, stream, digest, app_module())
}

fn listen_with_app(
    state: &Path,
    operations: &'static [OperationSpec],
    stream: bool,
    digest: &str,
    app: Arc<dyn Module>,
) -> Listening {
    let lock = Arc::new(DataLock::acquire(state, "test composition").expect("lock"));
    let info = AppInfo {
        version: "0.0.0-fixture".into(),
        build: "test".into(),
        snapshot_digest: digest.into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::<DomainVm>::new(),
        reserved_actions: Vec::new(),
    };
    let modules: Vec<Arc<dyn Module>> = vec![app, Arc::new(FixtureModule { operations })];
    let (runtime, _) = Runtime::build(info, modules).expect("the composition starts");
    let inner = runtime.wire_dispatcher(Arc::new(ClosedHost(Listener::App)));
    let dispatch = Arc::new(Composition { inner, stream });
    let server = Server::start(lock, dispatch, Limits::default(), Hooks::default()).expect("serve");
    Listening { server }
}

// ---------------------------------------------------------------- helpers

fn state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("0700");
    fs::write(
        dir.path().join(".keeper-cli"),
        "keeper-cli state directory\n",
    )
    .expect("marker");
    dir
}

fn cli(args: &[&str]) -> Command {
    let mut cmd = crate::own_home::alone(Command::new(BIN));
    cmd.args(args).env_remove("KEEPER_GRAPH_TOKEN");
    cmd
}

/// Run to its end off the async runtime: (code, stdout, stderr).
async fn run(mut cmd: Command) -> (Option<i32>, String, String) {
    let out: Output = tokio::task::spawn_blocking(move || cmd.output().expect("keeper-cli runs"))
        .await
        .expect("join");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn doc(stdout: &str) -> Value {
    let last = stdout.lines().last().unwrap_or_default();
    serde_json::from_str(last).unwrap_or_else(|e| panic!("one JSON line, got {stdout:?}: {e}"))
}

fn state_arg(dir: &Path) -> String {
    dir.to_string_lossy().into_owned()
}

fn spawn_serve(state: &Path) -> (Reaped, String) {
    let mut child = Reaped(
        crate::own_home::alone(Command::new(BIN))
            .args(["--json", "serve", "--state"])
            .arg(state)
            .args([
                "--url",
                "http://127.0.0.1:9/",
                "--database",
                "d1",
                "--actor",
                "a1",
                "--client",
                "c1",
            ])
            .env("KEEPER_GRAPH_TOKEN", TOKEN)
            .stdout(Stdio::piped())
            .spawn()
            .expect("serve"),
    );
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("serving line");
    assert!(line.contains("\"serving\""), "{line}");
    (child, line)
}

fn stop(serve: Reaped) {
    let _ = Command::new("kill")
        .args(["-TERM", &serve.id().to_string()])
        .status();
    drop(serve);
}

/// Hold `<dir>/keeper.lock` exclusively (`flock(2)`, as the app's lock is)
/// until the returned file is dropped. The CLI runs as another process, so
/// this lock is held against it; the descriptor is close-on-exec, so the CLI
/// never inherits it, and this process does not listen.
fn hold_lock(dir: &Path) -> fs::File {
    let lock = dir.join("keeper.lock");
    fs::write(&lock, "").expect("lock file");
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).expect("0600");
    let holder = fs::File::options()
        .read(true)
        .write(true)
        .open(&lock)
        .expect("open lock file");
    holder.try_lock().expect("locked");
    holder
}

// ---------------------------------------------------------------- AC1, AC6

fn verbs_in_help(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
        .filter(|w| w != "help")
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_the_listener_s_twelve_operations_are_twelve_verbs() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listening = listen(dir.path(), FIXTURE_OPS, true, "fixture-digest");
    let (code, help, _) = run(cli(&["fixture", "--help", "--state", &state])).await;
    assert_eq!(code, Some(0), "{help}");
    let mut verbs = verbs_in_help(&help);
    verbs.sort();
    assert_eq!(
        verbs,
        [
            "echo", "fail", "five", "four", "one", "seven", "six", "slow", "store", "three",
            "ticks", "two"
        ],
        "{help}"
    );
    let (_, echo_help, _) = run(cli(&["fixture", "echo", "--help", "--state", &state])).await;
    assert!(echo_help.contains("--limit <LIMIT>"), "{echo_help}");
    assert!(echo_help.contains("How many"), "{echo_help}");
    listening.server.stop().await;

    // The same listener without `fixture.store`: eleven verbs.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listening = listen(
        dir.path(),
        FIXTURE_OPS_WITHOUT_STORE,
        true,
        "fixture-digest",
    );
    let (_, help, _) = run(cli(&["fixture", "--help", "--state", &state])).await;
    let verbs = verbs_in_help(&help);
    assert_eq!(verbs.len(), 11, "{help}");
    assert!(!verbs.contains(&"store".to_owned()), "{help}");
    listening.server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_drift_is_one_warning_and_the_listener_s_list_answers() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listening = listen(dir.path(), FIXTURE_OPS, true, "a-digest-of-another-release");

    // A compatible call succeeds; the differing digest is one warning.
    let (code, out, err) = run(cli(&["--json", "app", "version", "--state", &state])).await;
    assert_eq!(code, Some(0), "{out} {err}");
    assert_eq!(doc(&out)["snapshot_digest"], "a-digest-of-another-release");
    assert_eq!(err.matches("warning:").count(), 1, "{err}");

    // An operation only the listener holds is a verb, and it answers.
    let (code, out, _) = run(cli(&[
        "--json", "fixture", "echo", "--limit", "3", "--state", &state,
    ]))
    .await;
    assert_eq!(
        (code, doc(&out)),
        (Some(0), json!({"ok": true, "limit": 3}))
    );

    // An input the listener's schema refuses: INVALID_ARGUMENT naming the field.
    let (code, out, _) = run(cli(&[
        "--json",
        "fixture",
        "echo",
        "--input",
        r#"{"limit":"x"}"#,
        "--state",
        &state,
    ]))
    .await;
    let answer = doc(&out);
    assert_eq!(code, Some(2), "{out}");
    assert_eq!(answer["error"], "INVALID_ARGUMENT");
    assert_eq!(answer["field"], "/limit", "{answer}");
    listening.server.stop().await;
}

// ---------------------------------------------------------------- AC3

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_a_listener_answers_and_a_state_of_our_own_runs_in_process() {
    // 1. `serve` on X: the listener answers (in-process would find its lock
    //    held and exit 3), and the app it shipped with never warns.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let (serve, _) = spawn_serve(dir.path());
    let mut cmd = cli(&["app", "modules", "--json", "--state", &state]);
    cmd.env("KEEPER_CLI_DISPATCHES", "1");
    let (code, out, err) = run(cmd).await;
    assert_eq!(code, Some(0), "{out} {err}");
    assert!(doc(&out)["modules"].is_array(), "{out}");
    assert!(!err.contains("warning"), "{err}");
    assert!(
        !err.contains("keeper-runtime dispatches"),
        "in-process: {err}"
    );
    stop(serve);

    // 2. The marker and nothing listening: in-process (one local dispatch),
    //    under the state's lock.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let mut cmd = cli(&["app", "modules", "--json", "--state", &state]);
    cmd.env("KEEPER_CLI_DISPATCHES", "1");
    let (code, out, err) = run(cmd).await;
    assert_eq!(code, Some(0), "{out} {err}");
    assert!(doc(&out)["modules"].is_array(), "{out}");
    assert!(err.contains("keeper-runtime dispatches: 1"), "{err}");
    assert!(dir.path().join("keeper.lock").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_a_held_lock_with_nothing_listening_is_the_wire_off() {
    // By a process that does not listen.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let holder = hold_lock(dir.path());
    let started = Instant::now();
    let (code, out, _) = run(cli(&["--json", "app", "modules", "--state", &state])).await;
    let waited = started.elapsed();
    drop(holder);
    assert_eq!(code, Some(3), "{out}");
    assert_eq!(doc(&out)["detail"], WIRE_OFF);
    assert!(
        waited >= Duration::from_secs(2),
        "dialled for two seconds: {waited:?}"
    );
    assert!(!dir.path().join("wire").exists());

    // By a second in-process run: a graph sync waiting for an unreachable server.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let mut first = Reaped(
        crate::own_home::alone(Command::new(BIN))
            .args([
                "--json",
                "graph",
                "sync",
                "--wait-secs",
                "6",
                "--state",
                &state,
            ])
            .args([
                "--url",
                "http://127.0.0.1:9/",
                "--database",
                "d1",
                "--actor",
                "a1",
                "--client",
                "c1",
            ])
            .env("KEEPER_GRAPH_TOKEN", TOKEN)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("first run"),
    );
    // Until the first run holds the lock.
    let deadline = Instant::now() + Duration::from_secs(5);
    while DataLock::acquire(dir.path(), "probe").is_ok() {
        assert!(
            Instant::now() < deadline,
            "the first run never took the lock"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (code, out, _) = run(cli(&["--json", "app", "version", "--state", &state])).await;
    let _ = first.kill();
    let _ = first.wait();
    assert_eq!(code, Some(3), "{out}");
    assert_eq!(doc(&out)["detail"], WIRE_OFF);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_the_app_s_layout_without_the_marker_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("0700");
    fs::write(dir.path().join("keeper.db"), b"").expect("keeper.db");
    let before: Vec<_> = fs::read_dir(dir.path())
        .expect("ls")
        .map(|e| e.expect("e").file_name())
        .collect();
    let state = state_arg(dir.path());
    let (code, out, _) = run(cli(&["--json", "app", "modules", "--state", &state])).await;
    assert_eq!(code, Some(3), "{out}");
    assert_eq!(doc(&out)["detail"], NOT_OURS);
    let after: Vec<_> = fs::read_dir(dir.path())
        .expect("ls")
        .map(|e| e.expect("e").file_name())
        .collect();
    assert_eq!(before, after, "nothing was written");
    let (_, human, _) = run(cli(&["app", "modules", "--state", &state])).await;
    assert_eq!(human, NOT_OURS);
}

/// DR-4: a `--state` inside the app's own data directory (here one of its
/// server directories, which holds neither `keeper.db` nor `hq/`) is
/// refused with exit 3, and neither the marker nor `keeper.lock` is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_a_state_in_the_app_s_data_directory_is_refused() {
    // The app's folders below it leave a socket's path no room for macOS' long temporary one.
    let home = tempfile::tempdir_in("/tmp").expect("tempdir");
    let server = home.path().join("data/dev.tgorka.keeper/hq/servers/srv");
    fs::create_dir_all(&server).expect("app layout");
    let state = state_arg(&server);
    for argv in [
        vec!["--json", "app", "modules", "--state", &state],
        vec![
            "--json",
            "serve",
            "--state",
            &state,
            "--url",
            "http://127.0.0.1:9/",
            "--database",
            "d1",
            "--actor",
            "a1",
            "--client",
            "c1",
        ],
    ] {
        let mut cmd = cli(&argv);
        cmd.env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path().join("data"));
        let (code, out, _) = run(cmd).await;
        assert_eq!(code, Some(3), "{argv:?}: {out}");
        assert_eq!(doc(&out)["detail"], NOT_OURS, "{argv:?}");
        assert_eq!(
            fs::read_dir(&server).expect("ls").count(),
            0,
            "{argv:?}: nothing was written"
        );
    }
}

fn strace_installed() -> bool {
    Command::new("strace")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// One run with no `--state`, the platform's data directory under `home`:
/// (code, stdout, elapsed, opens under the app's directory or `None`
/// without strace).
fn no_state_run(home: &Path, app: &Path) -> (Option<i32>, String, Duration, Option<Vec<String>>) {
    let trace = home.join(format!("trace-{}", std::process::id()));
    let traced = strace_installed();
    let mut cmd = if traced {
        let mut c = crate::own_home::alone(Command::new("strace"));
        c.args(["-f", "-qq", "-e", "trace=open,openat,openat2", "-o"])
            .arg(&trace)
            .arg(BIN);
        c
    } else {
        crate::own_home::alone(Command::new(BIN))
    };
    cmd.args(["--json", "app", "modules"])
        .env("XDG_DATA_HOME", home)
        .env_remove("KEEPER_GRAPH_TOKEN");
    let started = Instant::now();
    let out = cmd.output().expect("runs");
    let elapsed = started.elapsed();
    let opens = traced.then(|| {
        let text = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&trace);
        let app = app.to_string_lossy().into_owned();
        text.lines()
            .filter(|l| l.contains(&app))
            .map(str::to_owned)
            .collect()
    });
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        elapsed,
        opens,
    )
}

#[test]
fn ac3_no_state_and_nothing_listening_is_one_answer_opening_nothing() {
    let home = tempfile::tempdir().expect("home");
    let app = home.path().join("dev.tgorka.keeper");
    fs::create_dir(&app).expect("app dir");
    fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).expect("0700");
    fs::write(app.join("keeper.db"), b"").expect("the app's data");

    let holder = hold_lock(&app);
    let held = no_state_run(home.path(), &app);
    drop(holder);
    fs::remove_file(app.join("keeper.lock")).expect("lock file");
    let free = no_state_run(home.path(), &app);

    for (code, stdout, elapsed, opens) in [&held, &free] {
        assert_eq!(*code, Some(3), "{stdout}");
        assert_eq!(doc(stdout)["detail"], NOT_RUNNING);
        assert!(*elapsed >= Duration::from_secs(2), "{elapsed:?}");
        if let Some(opens) = opens {
            assert!(
                opens.is_empty(),
                "opened under the app's directory: {opens:?}"
            );
        }
    }
    assert_eq!(held.1, free.1, "byte-identical");
    if held.3.is_none() {
        eprintln!("strace is not installed here: the no-open leg was not traced");
    }
    let names: Vec<_> = fs::read_dir(&app)
        .expect("ls")
        .map(|e| e.expect("e").file_name())
        .collect();
    assert_eq!(
        names,
        ["keeper.db"],
        "nothing was written under the app's directory"
    );
}

// ---------------------------------------------------------------- AC4

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_follow_prints_each_event_and_sigint_ends_the_stream() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listening = listen(dir.path(), FIXTURE_OPS, true, "fixture-digest");

    let (code, out, _) = run(cli(&["--json", "fixture", "ticks", "--state", &state])).await;
    assert_eq!(code, Some(2), "{out}");
    assert_eq!(doc(&out)["error"], "usage");

    let mut child = Reaped(
        crate::own_home::alone(Command::new(BIN))
            .args(["--json", "fixture", "ticks", "--follow", "--state", &state])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("follow"),
    );
    let stdout = child.stdout.take().expect("stdout");
    let lines = tokio::task::spawn_blocking(move || {
        let mut reader = BufReader::new(stdout);
        let mut got = Vec::new();
        let mut stamps = Vec::new();
        for _ in 0..3 {
            let mut line = String::new();
            reader.read_line(&mut line).expect("event");
            stamps.push(Instant::now());
            got.push(line);
        }
        (got, stamps)
    })
    .await
    .expect("join");
    let (got, stamps) = lines;
    for (i, line) in got.iter().enumerate() {
        assert_eq!(
            serde_json::from_str::<Value>(line).expect("json"),
            json!({"tick": i})
        );
    }
    // As they come, not at the end: ~100 ms apart.
    assert!(stamps[2].duration_since(stamps[0]) >= Duration::from_millis(150));
    assert_eq!(listening.server.open_streams(), 1);

    let _ = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    let sent = Instant::now();
    while listening.server.open_streams() != 0 {
        assert!(
            sent.elapsed() < Duration::from_secs(1),
            "the stream is still open"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let status = tokio::task::spawn_blocking(move || child.wait().expect("wait"))
        .await
        .expect("join");
    assert_eq!(status.code(), Some(0));
    listening.server.stop().await;
}

// ---------------------------------------------------------------- scripted

/// A listener speaking `keeper.wire.v1` by hand on `state`'s socket. `script`
/// gets each line the client sends, and the writer.
async fn scripted<F, Fut>(state: &Path, script: F) -> tokio::task::JoinHandle<Vec<Value>>
where
    F: FnOnce(tokio::net::UnixStream) -> Fut + Send + 'static,
    Fut: Future<Output = Vec<Value>> + Send,
{
    let wire = state.join("wire");
    fs::create_dir(&wire).expect("wire/");
    fs::set_permissions(&wire, fs::Permissions::from_mode(0o700)).expect("0700");
    let listener = tokio::net::UnixListener::bind(wire.join("wire.sock")).expect("bind");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        script(stream).await
    })
}

fn hello() -> Value {
    json!({"type": "hello", "wire": "keeper.wire.v1", "app_version": "x",
           "catalogue_digest": "scripted", "max_line_bytes": 4_194_304, "max_in_flight": 64})
}

fn described(call_id: &Value, kind: &str) -> Value {
    json!({"type": "reply", "call_id": call_id, "output": {
        "envelope": "keeper.wire.v1", "app_version": "x", "catalogue_digest": "scripted",
        "operations": [{"id": "fixture.op", "kind": kind, "effect": "read", "summary": "s",
                        "input_schema": {"type": "object", "properties": {}}}]}})
}

async fn send(w: &mut tokio::net::unix::OwnedWriteHalf, frame: &Value) {
    let mut bytes = serde_json::to_vec(frame).expect("json");
    bytes.push(b'\n');
    w.write_all(&bytes).await.expect("write");
}

/// Read client frames until one of `kind`, answering `describe` on the way.
async fn until(
    r: &mut tokio::io::Lines<tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>>,
    w: &mut tokio::net::unix::OwnedWriteHalf,
    seen: &mut Vec<Value>,
    kind: &str,
    op_kind: &str,
) -> Option<Value> {
    while let Some(line) = r.next_line().await.expect("read") {
        let frame: Value = serde_json::from_str(&line).expect("frame");
        seen.push(frame.clone());
        match frame["type"].as_str() {
            Some("hello") => send(w, &hello()).await,
            Some("describe") => send(w, &described(&frame["call_id"], op_kind)).await,
            Some(t) if t == kind => return Some(frame),
            _ => {}
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_sigint_sends_cancel_for_the_stream_before_the_connection_ends() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listener = scripted(dir.path(), |stream| async move {
        let (r, mut w) = stream.into_split();
        let mut r = tokio::io::BufReader::new(r).lines();
        let mut seen = Vec::new();
        let watch = until(&mut r, &mut w, &mut seen, "watch", "stream")
            .await
            .expect("watch");
        let event =
            json!({"type": "event", "call_id": watch["call_id"], "seq": 1, "output": {"n": 1}});
        send(&mut w, &event).await;
        // Everything else the client says, until it ends the connection.
        while let Some(line) = r.next_line().await.expect("read") {
            seen.push(serde_json::from_str(&line).expect("frame"));
        }
        seen
    })
    .await;
    let mut child = Reaped(
        crate::own_home::alone(Command::new(BIN))
            .args(["--json", "fixture", "op", "--follow", "--state", &state])
            .stdout(Stdio::piped())
            .spawn()
            .expect("follow"),
    );
    let stdout = child.stdout.take().expect("stdout");
    let line = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).expect("event");
        line
    })
    .await
    .expect("join");
    assert_eq!(
        serde_json::from_str::<Value>(&line).expect("json"),
        json!({"n": 1})
    );
    let _ = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    let seen = tokio::time::timeout(Duration::from_secs(5), listener)
        .await
        .expect("the connection ended")
        .expect("script");
    let watch = seen.iter().find(|f| f["type"] == "watch").expect("watch");
    let last = seen.last().expect("frames");
    assert_eq!(last["type"], "cancel", "{seen:?}");
    assert_eq!(last["call_id"], watch["call_id"]);
    let status = tokio::task::spawn_blocking(move || child.wait().expect("wait"))
        .await
        .expect("join");
    assert_eq!(status.code(), Some(0));
}

// ---------------------------------------------------------------- AC5

/// Each code and class: (arguments, code, error, detail).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_one_case_per_exit_code_and_error_class() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listening = listen(dir.path(), FIXTURE_OPS, true, "fixture-digest");
    let fail = |code: &str| {
        vec![
            "fixture".to_owned(),
            "fail".into(),
            "--code".into(),
            code.into(),
        ]
    };
    let cases: Vec<(Vec<String>, i32, &str, Option<&str>)> = vec![
        (
            vec![
                "fixture".into(),
                "echo".into(),
                "--limit".into(),
                "1".into(),
            ],
            0,
            "",
            None,
        ),
        (
            fail("UNAVAILABLE"),
            1,
            "UNAVAILABLE",
            Some("not available now"),
        ),
        (
            fail("CONFLICT"),
            1,
            "CONFLICT",
            Some("a precondition moved"),
        ),
        (fail("RESOURCE_EXHAUSTED"), 1, "RESOURCE_EXHAUSTED", None),
        (fail("INTERNAL"), 1, "INTERNAL", Some("keeper failed")),
        (
            vec![
                "fixture".into(),
                "slow".into(),
                "--deadline".into(),
                "0.5".into(),
            ],
            1,
            "DEADLINE_EXCEEDED",
            None,
        ),
        (fail("INVALID_ARGUMENT"), 2, "INVALID_ARGUMENT", None),
        (
            fail("NOT_FOUND"),
            2,
            "NOT_FOUND",
            Some("no such operation, domain or entity"),
        ),
        (
            vec![
                "fixture".into(),
                "one".into(),
                "--url".into(),
                "http://x/".into(),
            ],
            2,
            "flag_refused",
            None,
        ),
        (vec!["fixture".into(), "ticks".into()], 2, "usage", None),
        (fail("REFUSED"), 3, "REFUSED", None),
        (
            vec!["fixture".into(), "store".into()],
            3,
            "REFUSED",
            Some("this device's wire does not accept changes"),
        ),
        (
            fail("CANCELLED"),
            4,
            "CANCELLED",
            Some("cancelled; nothing was done"),
        ),
    ];
    for (args, code, error, detail) in cases {
        let mut argv = vec!["--json".to_owned()];
        argv.extend(args.clone());
        argv.extend(["--state".to_owned(), state.clone()]);
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let (got, out, err) = run(cli(&refs)).await;
        assert_eq!(got, Some(code), "{args:?}: {out} {err}");
        let answer = doc(&out);
        if code == 0 {
            assert_eq!(answer["ok"], true, "{args:?}");
            continue;
        }
        assert_eq!(answer["ok"], false, "{args:?}: {answer}");
        assert_eq!(answer["error"], error, "{args:?}: {answer}");
        assert!(answer["detail"].is_string(), "{args:?}: {answer}");
        if let Some(detail) = detail {
            assert_eq!(answer["detail"], detail, "{args:?}: {answer}");
        }
    }
    listening.server.stop().await;

    // The prerequisites: the wire off, no listener and no state of its own,
    // `wire_dir_unsafe`, `wire_path_too_long` (the others are AC3's).
    let dir = state_dir();
    let wire = dir.path().join("wire");
    fs::create_dir(&wire).expect("wire/");
    fs::set_permissions(&wire, fs::Permissions::from_mode(0o755)).expect("0755");
    let (code, out, _) = run(cli(&[
        "--json",
        "app",
        "version",
        "--state",
        &state_arg(dir.path()),
    ]))
    .await;
    assert_eq!(
        (code, doc(&out)["error"].clone()),
        (Some(3), json!("wire_dir_unsafe")),
        "{out}"
    );

    let base = tempfile::tempdir().expect("base");
    let long = base.path().join("x".repeat(100));
    fs::create_dir(&long).expect("long");
    fs::set_permissions(&long, fs::Permissions::from_mode(0o700)).expect("0700");
    let (code, out, _) = run(cli(&[
        "--json",
        "app",
        "version",
        "--state",
        &state_arg(&long),
    ]))
    .await;
    assert_eq!(
        (code, doc(&out)["error"].clone()),
        (Some(3), json!("wire_path_too_long")),
        "{out}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_no_shared_envelope_version_is_exit_2() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let _listener = scripted(dir.path(), |stream| async move {
        let (r, mut w) = stream.into_split();
        let mut r = tokio::io::BufReader::new(r).lines();
        let _ = r.next_line().await;
        // keeper-wire's own close for it: `INVALID_ARGUMENT` naming `/wire`.
        let close = json!({"type": "close", "wire": ["keeper.wire.v9"], "error": {
            "code": "INVALID_ARGUMENT", "message": "no envelope version in common", "retryable": false,
            "field": "/wire", "reason": "version"}});
        send(&mut w, &close).await;
        Vec::new()
    })
    .await;
    let (code, out, _) = run(cli(&["--json", "app", "version", "--state", &state])).await;
    let answer = doc(&out);
    assert_eq!(code, Some(2), "{out}");
    assert_eq!(answer["error"], "INVALID_ARGUMENT");
    assert_eq!(answer["detail"], "no envelope version in common");
    assert_eq!(answer["field"], "/wire");
}

/// A connection that ends before the answer is `UNAVAILABLE`, retryable,
/// with the call's id as `request_id`, exit 1 — also when the listener ends
/// it with `close` `INVALID_ARGUMENT` while a command is in flight (H6).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_a_connection_that_ends_before_the_answer_is_unavailable() {
    for close in [false, true] {
        let dir = state_dir();
        let state = state_arg(dir.path());
        let listener = scripted(dir.path(), move |stream| async move {
            let (r, mut w) = stream.into_split();
            let mut r = tokio::io::BufReader::new(r).lines();
            let mut seen = Vec::new();
            let _call = until(&mut r, &mut w, &mut seen, "call", "command").await.expect("call");
            if close {
                let frame = json!({"type": "close", "wire": ["keeper.wire.v1"], "error": {
                    "code": "INVALID_ARGUMENT", "message": "the line is not a frame of keeper.wire.v1",
                    "retryable": false, "field": "/type"}});
                send(&mut w, &frame).await;
            }
            seen
        })
        .await;
        let (code, out, _) = run(cli(&["--json", "fixture", "op", "--state", &state])).await;
        let seen = listener.await.expect("script");
        let call = seen.iter().find(|f| f["type"] == "call").expect("call");
        let answer = doc(&out);
        assert_eq!(code, Some(1), "close={close}: {out}");
        assert_eq!(answer["error"], "UNAVAILABLE", "{answer}");
        assert_eq!(answer["retryable"], true, "{answer}");
        assert_eq!(answer["request_id"], call["call_id"], "{answer}");
    }
}

// ---------------------------------------------------------------- AC7, AC8

fn cmdline(pid: u32) -> String {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|b| String::from_utf8_lossy(&b).replace('\0', " "))
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac7_no_token_on_the_command_line_or_in_the_output() {
    // In-process: the token comes from the environment only.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let mut child = Reaped(
        crate::own_home::alone(Command::new(BIN))
            .args([
                "--json",
                "graph",
                "sync",
                "--wait-secs",
                "2",
                "--state",
                &state,
            ])
            .args([
                "--url",
                "http://127.0.0.1:9/",
                "--database",
                "d1",
                "--actor",
                "a1",
                "--client",
                "c1",
            ])
            .env("KEEPER_GRAPH_TOKEN", TOKEN)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("in-process"),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let args = cmdline(child.id());
    let _ = child.kill();
    let out = tokio::task::spawn_blocking(move || {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        use std::io::Read as _;
        if let Some(mut o) = child.stdout.take() {
            let _ = o.read_to_end(&mut stdout);
        }
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_end(&mut stderr);
        }
        let _ = child.wait();
        (stdout, stderr)
    })
    .await
    .expect("join");
    assert!(args.contains("graph sync"), "{args}");
    assert!(!args.contains(TOKEN), "{args}");
    assert!(!String::from_utf8_lossy(&out.0).contains(TOKEN));
    assert!(!String::from_utf8_lossy(&out.1).contains(TOKEN));

    // A thin client: an empty environment but PATH, following a stream.
    let dir = state_dir();
    let state = state_arg(dir.path());
    let listening = listen(dir.path(), FIXTURE_OPS, true, "fixture-digest");
    let mut child = Reaped(
        crate::own_home::alone(Command::new(BIN))
            .args(["--json", "fixture", "ticks", "--follow", "--state", &state])
            .env_clear()
            .envs(crate::own_home::vars())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdout(Stdio::piped())
            .spawn()
            .expect("thin"),
    );
    let stdout = child.stdout.take().expect("stdout");
    let first = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).expect("event");
        line
    })
    .await
    .expect("join");
    assert_eq!(
        serde_json::from_str::<Value>(&first).expect("json"),
        json!({"tick": 0})
    );
    let args = cmdline(child.id());
    let environ = fs::read(format!("/proc/{}/environ", child.id())).unwrap_or_default();
    assert!(!args.contains(TOKEN), "{args}");
    assert!(!String::from_utf8_lossy(&environ).contains("KEEPER_GRAPH_TOKEN"));
    let _ = child.kill();
    let _ = child.wait();
    listening.server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac8_graph_decide_as_a_thin_client_is_not_found_with_the_class_sentence() {
    let dir = state_dir();
    let state = state_arg(dir.path());
    let payload: PathBuf = dir.path().join("decide.json");
    fs::write(
        &payload,
        r#"{"proposal_id":"01JE0000000000000000000002","verdict":"approve"}"#,
    )
    .expect("payload");
    let (serve, _) = spawn_serve(dir.path());
    let payload = payload.to_string_lossy().into_owned();
    let (code, out, _) = run(cli(&[
        "--json", "graph", "decide", &payload, "--state", &state,
    ]))
    .await;
    let answer = doc(&out);
    assert_eq!(code, Some(2), "{out}");
    assert_eq!(answer["error"], "NOT_FOUND");
    assert_eq!(answer["detail"], DECIDE_ELSEWHERE);
    let (code, human, _) = run(cli(&["graph", "decide", &payload, "--state", &state])).await;
    assert_eq!(code, Some(2));
    assert_eq!(human, format!("Failed: NOT_FOUND ({DECIDE_ELSEWHERE})."));
    // D-97: the removal of old versions is started nowhere but in keeper's window,
    // so its sentence sends nobody to a state of their own.
    let start = r#"{"target":{"server":"https://hq.example","domain":"d1"},"setting":{"keep_days":90,"scope":"media"}}"#;
    let (code, out, _) = run(cli(&[
        "--json",
        "files",
        "start-removal",
        "--input",
        start,
        "--state",
        &state,
    ]))
    .await;
    let answer = doc(&out);
    assert_eq!(code, Some(2), "{out}");
    assert_eq!(answer["error"], "NOT_FOUND");
    let sentence = answer["detail"].as_str().expect("a sentence");
    assert!(sentence.contains("keeper's own window"), "{sentence}");
    assert!(!sentence.contains("keeper-cli"), "{sentence}");
    // graph-modules E06 S6: nor does it export a collection.
    let out = dir.path().join("out");
    fs::create_dir(&out).expect("a folder");
    let folder = out.to_string_lossy().into_owned();
    let (code, said, _) = run(cli(&[
        "--json",
        "graph",
        "export",
        "01JE0000000000000000000001",
        &folder,
        "--state",
        &state,
    ]))
    .await;
    assert_eq!((code, &doc(&said)["error"]), (Some(2), &json!("NOT_FOUND")));
    assert_eq!(fs::read_dir(&out).expect("list").count(), 0);
    // A thin client refuses 113.5's arguments that name a server, an actor
    // or a client.
    let (code, out, _) = run(cli(&[
        "--json", "graph", "status", "--actor", "a1", "--state", &state,
    ]))
    .await;
    assert_eq!(
        (code, doc(&out)["error"].clone()),
        (Some(2), json!("flag_refused"))
    );
    stop(serve);
}

/// The facts of a keeper at rest.
fn at_rest() -> keeper_app_api::CloseBlockers {
    keeper_app_api::CloseBlockers {
        recording: Some(false),
        device_fetch: Some(false),
        unsaved_files: Some(0),
        unsaved_drafts: Some(0),
        transcription: Some(false),
        uploads: Some(0),
    }
}

fn nothing_waits() -> keeper_app_api::WaitingChanges {
    keeper_app_api::WaitingChanges {
        files: Some(0),
        folders: Some(0),
        graph: Some(0),
        jobs: Some(0),
        outbox: Some(0),
        live_drafts: Some(0),
    }
}

async fn safe_to_close(state: &Path, more: &[&str]) -> (Option<i32>, String, String) {
    let state = state_arg(state);
    let mut args = vec!["app", "safe-to-close", "--state", &state];
    args.extend(more);
    run(cli(&args)).await
}

/// Every kind of work has a code of its own, whatever else is there; what is not known is never
/// taken for nothing; and only a keeper of which all is known, and nothing is there, ends with 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn safe_to_close_ends_with_the_code_of_each_kind_of_work() {
    use keeper_app_api::{CloseBlockers, SafeToCloseVm, WaitingChanges};
    let dir = state_dir();
    let answer = Arc::new(std::sync::Mutex::new(SafeToCloseVm::default()));
    let now = Arc::clone(&answer);
    let app = keeper_runtime::desktop_app_module(
        None,
        Arc::new(|| None),
        Some(Arc::new(move || {
            Box::pin(std::future::ready(now.lock().unwrap().clone()))
        })),
    );
    let listening = listen_with_app(dir.path(), FIXTURE_OPS, false, "test", app);

    let rest = at_rest;
    let quiet = || Some(vec![nothing_waits()]);
    let waits = |change: fn(&mut WaitingChanges)| {
        let mut domain = nothing_waits();
        change(&mut domain);
        // The second domain's, so that no one looks at the first alone.
        Some(vec![nothing_waits(), domain])
    };
    let blocks = |change: fn(&mut CloseBlockers)| {
        let mut blocks = rest();
        change(&mut blocks);
        blocks
    };
    let cases = [
        ("at rest", rest(), quiet(), 0, "safe"),
        ("no domain here", rest(), Some(vec![]), 0, "safe"),
        (
            "recording",
            blocks(|b| b.recording = Some(true)),
            quiet(),
            10,
            "blocked",
        ),
        (
            "device",
            blocks(|b| b.device_fetch = Some(true)),
            quiet(),
            11,
            "blocked",
        ),
        (
            "file text",
            blocks(|b| b.unsaved_files = Some(2)),
            quiet(),
            12,
            "blocked",
        ),
        (
            "draft text",
            blocks(|b| b.unsaved_drafts = Some(1)),
            quiet(),
            12,
            "blocked",
        ),
        (
            "transcription",
            blocks(|b| b.transcription = Some(true)),
            quiet(),
            13,
            "blocked",
        ),
        (
            "upload",
            blocks(|b| b.uploads = Some(1)),
            quiet(),
            14,
            "blocked",
        ),
        (
            "file change",
            rest(),
            waits(|w| w.files = Some(1)),
            15,
            "blocked",
        ),
        (
            "folder change",
            rest(),
            waits(|w| w.folders = Some(1)),
            15,
            "blocked",
        ),
        (
            "graph change",
            rest(),
            waits(|w| w.graph = Some(1)),
            15,
            "blocked",
        ),
        ("job", rest(), waits(|w| w.jobs = Some(1)), 15, "blocked"),
        (
            "commit",
            rest(),
            waits(|w| w.outbox = Some(1)),
            15,
            "blocked",
        ),
        (
            "live draft",
            rest(),
            waits(|w| w.live_drafts = Some(1)),
            15,
            "blocked",
        ),
        // The first kind is the answer, and one that is known decides.
        (
            "all of it",
            CloseBlockers {
                recording: Some(true),
                device_fetch: Some(true),
                unsaved_files: Some(1),
                unsaved_drafts: Some(1),
                transcription: Some(true),
                uploads: Some(1),
            },
            waits(|w| w.files = Some(1)),
            10,
            "blocked",
        ),
        // 13 and 14 promise that nothing is lost for good, 15 that nothing is cut either: whoever
        // may pass over one of them has to hear that the rest is unknown.
        (
            "transcription, words unknown",
            blocks(|b| {
                b.transcription = Some(true);
                b.unsaved_drafts = None;
            }),
            quiet(),
            3,
            "unknown",
        ),
        (
            "upload, device unknown",
            blocks(|b| {
                b.uploads = Some(1);
                b.device_fetch = None;
            }),
            quiet(),
            3,
            "unknown",
        ),
        (
            "transcription, uploads and domains unknown",
            blocks(|b| {
                b.transcription = Some(true);
                b.uploads = None;
            }),
            None,
            13,
            "blocked",
        ),
        (
            "text, and the rest unknown",
            CloseBlockers {
                unsaved_drafts: Some(1),
                ..CloseBlockers::default()
            },
            None,
            12,
            "blocked",
        ),
        (
            "recording unknown",
            blocks(|b| b.recording = None),
            quiet(),
            3,
            "unknown",
        ),
        (
            "device unknown",
            blocks(|b| b.device_fetch = None),
            quiet(),
            3,
            "unknown",
        ),
        (
            "files unknown",
            blocks(|b| b.unsaved_files = None),
            quiet(),
            3,
            "unknown",
        ),
        (
            "drafts unknown",
            blocks(|b| b.unsaved_drafts = None),
            quiet(),
            3,
            "unknown",
        ),
        (
            "transcription unknown",
            blocks(|b| b.transcription = None),
            quiet(),
            3,
            "unknown",
        ),
        (
            "uploads unknown",
            blocks(|b| b.uploads = None),
            quiet(),
            3,
            "unknown",
        ),
        (
            "a queue unread",
            rest(),
            waits(|w| w.files = None),
            3,
            "unknown",
        ),
        ("domains unknown", rest(), None, 3, "unknown"),
        (
            "a change waits, recording unknown",
            blocks(|b| b.recording = None),
            waits(|w| w.files = Some(1)),
            3,
            "unknown",
        ),
    ];
    let mut wrong = Vec::new();
    for (case, blocks, waits, code, status) in cases {
        *answer.lock().unwrap() = SafeToCloseVm::new(blocks, waits);
        let (got, out, err) = safe_to_close(dir.path(), &["--json"]).await;
        if got != Some(code) || doc(&out)["status"] != status {
            wrong.push(format!("{case}: {got:?} {out}{err}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // The shape, and the words: kinds and counts.
    *answer.lock().unwrap() = SafeToCloseVm::new(
        blocks(|b| {
            b.unsaved_files = Some(2);
            b.uploads = None;
        }),
        waits(|w| w.files = Some(3)),
    );
    let (_, out, _) = safe_to_close(dir.path(), &["--json"]).await;
    let nothing = json!({"files":0,"folders":0,"graph":0,"jobs":0,"outbox":0,"live_drafts":0});
    assert_eq!(
        doc(&out),
        json!({"status":"blocked",
            "blocks":{"recording":false,"device_fetch":false,"unsaved_files":2,"unsaved_drafts":0,
                "transcription":false,"uploads":null},
            "waits":[nothing, {"files":3,"folders":0,"graph":0,"jobs":0,"outbox":0,"live_drafts":0}]})
    );
    let (code, words, _) = safe_to_close(dir.path(), &[]).await;
    assert_eq!(code, Some(12));
    assert_eq!(
        words.trim_end().lines().collect::<Vec<_>>(),
        [
            "Do not close keeper now.",
            "Text that is not safe on this disk: files 2.",
            "Changes not sent yet (one can be in two counts): file changes 3.",
            "Unknown: uploads.",
        ]
    );
    // Closing keeper costs nothing then, and nobody is told not to.
    *answer.lock().unwrap() = SafeToCloseVm::new(rest(), waits(|w| w.files = Some(3)));
    let (code, words, _) = safe_to_close(dir.path(), &[]).await;
    assert_eq!(code, Some(15));
    assert_eq!(
        words.trim_end().lines().collect::<Vec<_>>(),
        [
            "Nothing is lost if keeper is closed now, but changes wait to be sent. They are on this \
             disk, and go after its next start.",
            "Changes not sent yet (one can be in two counts): file changes 3.",
        ]
    );
    // An older keeper-cli makes its verbs from this list, and ends with 0 whatever they answer.
    let client = keeper_wire_api::client::Client::connect(dir.path(), "older")
        .await
        .unwrap();
    let listed = client
        .describe(keeper_wire_api::Describe {
            detail: Some(Detail::Full),
            door: Some(keeper_wire_api::Door::Cli),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(!listed.operations.is_empty());
    assert!(!listed
        .operations
        .iter()
        .any(|op| op.id == "app.safe_to_close"));
    drop(client);

    // A listener that says "safe" of facts that are not does not decide.
    *answer.lock().unwrap() = SafeToCloseVm {
        status: keeper_app_api::CloseStatus::Safe,
        blocks: blocks(|b| b.recording = Some(true)),
        waits: quiet(),
    };
    assert_eq!(safe_to_close(dir.path(), &[]).await.0, Some(3));
    drop(listening);
}

/// No keeper, one whose socket is off, one that says nothing and one too old for the question:
/// it cannot be told, and nothing is made or taken to find out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn safe_to_close_cannot_tell_where_no_keeper_answers() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let nothing = json!({"status":"unknown",
        "blocks":{"recording":null,"device_fetch":null,"unsaved_files":null,"unsaved_drafts":null,
            "transcription":null,"uploads":null},
        "waits":null});
    let mut nobody = cli(&["app", "safe-to-close", "--json"]);
    nobody.env("XDG_DATA_HOME", dir.path());
    let (code, out, _) = run(nobody).await;
    assert_eq!((code, doc(&out)), (Some(3), nothing.clone()));
    let (code, out, _) = safe_to_close(dir.path(), &["--json"]).await;
    assert_eq!((code, doc(&out)), (Some(3), nothing.clone()));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    // It runs, and its socket is off. Both locks stay as they were.
    let service = DataLock::acquire(dir.path(), "service").unwrap();
    let window = DataLock::acquire_shell(dir.path(), "window").unwrap();
    let (code, words, _) = safe_to_close(dir.path(), &[]).await;
    assert_eq!(code, Some(3));
    assert!(words.starts_with("Cannot tell"), "{words}");
    drop((service, window));
    for (file, holder) in [("keeper.lock", "service\n"), ("shell.lock", "window\n")] {
        assert_eq!(fs::read_to_string(dir.path().join(file)).unwrap(), holder);
    }

    // It listens and never answers.
    let silent = state_dir();
    let hangs = scripted(silent.path(), |stream| async move {
        let _held = stream;
        std::future::pending().await
    })
    .await;
    let before = Instant::now();
    let (code, out, _) = safe_to_close(silent.path(), &["--json", "--deadline", "1"]).await;
    assert_eq!((code, doc(&out)), (Some(3), nothing));
    assert!(before.elapsed() < Duration::from_secs(5));
    hangs.abort();
}

/// A keeper that says it is shut has nothing open. It ends with the code every command ends with
/// then, and is asked nothing more; one that answers no question now cannot be judged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn safe_to_close_knows_a_keeper_that_is_locked() {
    for (state, code, status) in [
        ("locked", 5, "locked"),
        ("recovery", 6, "recovery"),
        ("launcher", 3, "unknown"),
        ("closing", 3, "unknown"),
    ] {
        let dir = state_dir();
        let listener = scripted(dir.path(), move |stream| async move {
            let (r, mut w) = stream.into_split();
            let mut r = tokio::io::BufReader::new(r).lines();
            let mut seen = Vec::new();
            while let Some(line) = r.next_line().await.expect("read") {
                seen.push(serde_json::from_str(&line).expect("frame"));
                let mut hello = hello();
                hello["state"] = json!(state);
                send(&mut w, &hello).await;
            }
            seen
        })
        .await;
        let (got, out, _) = safe_to_close(dir.path(), &["--json"]).await;
        assert_eq!(got, Some(code), "{state}: {out}");
        assert_eq!(doc(&out)["status"], status, "{state}");
        assert!(doc(&out)["blocks"]["recording"].is_null(), "{state}");
        assert_eq!(listener.await.unwrap().len(), 1, "{state}: only its hello");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn safe_to_close_does_not_echo_an_older_listeners_error() {
    for (error, code) in [("NOT_FOUND", 3), ("UNAVAILABLE", 5)] {
        let dir = state_dir();
        let listener = scripted(dir.path(), move |stream| async move {
            let (r, mut w) = stream.into_split();
            let mut r = tokio::io::BufReader::new(r).lines();
            let mut seen = Vec::new();
            let call = until(&mut r, &mut w, &mut seen, "call", "query")
                .await
                .expect("call");
            assert_eq!(call["operation"], "app.safe_to_close");
            assert_eq!(call["input"], json!({}));
            // It was locked just now, or it knows no such question.
            let reason = (error == "UNAVAILABLE").then_some("locked");
            let reply = json!({"type":"reply","call_id":call["call_id"],"error":{
                "code":error,"message":"private detail","reason":reason,"retryable":false}});
            send(&mut w, &reply).await;
            seen
        })
        .await;
        let (got, out, err) = safe_to_close(dir.path(), &[]).await;
        assert_eq!(got, Some(code), "{out}");
        assert!(!out.contains("private") && !err.contains("private"));
        assert_eq!(listener.await.unwrap().len(), 2, "only hello and one call");
    }
}
