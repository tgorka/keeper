//! `shell` and `bench`: children of the daemon that adopt the pair end.
//!
//! `shell` calls `probe.decide` over the pair (Local: runs) and over
//! `wire.sock` (Wire: `NOT_FOUND`), shows that its own children inherit
//! nothing, maps a window (a `zenity` child on Linux; the probe draws none),
//! then waits for links the daemon pushes over the pair.
//!
//! `bench` times `probe.ping` round trips over the pair and over `wire.sock`.

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::Door;
use serde_json::{json, Value};
use tokio::signal::unix::{signal, SignalKind};

use crate::handoff::{self, SHELL_FD_VAR};
use crate::pair::PairClient;
use crate::{Args, BoxError};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Shell,
    Bench,
}

pub fn main(args: &Args, mode: Mode) -> Result<ExitCode, BoxError> {
    // First, before any thread or file of our own (handoff's SAFETY).
    let fd = handoff::adopt_shell_fd()?;
    let data_dir = args.required("--data-dir")?.to_owned();
    tracing::info!(
        pid = std::process::id(),
        ppid = rustix::process::getppid().map(|p| p.as_raw_nonzero().get()),
        fd = handoff::number(&fd),
        cloexec = handoff::is_cloexec(&fd),
        env_unset = std::env::var_os(SHELL_FD_VAR).is_none(),
        wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
        display = std::env::var("DISPLAY").unwrap_or_default(),
        "shell adopted its end of the pair"
    );
    let inode = handoff::socket_inode(&fd);
    let number = handoff::number(&fd);
    let stream = std::os::unix::net::UnixStream::from(fd);
    stream.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let stream = tokio::net::UnixStream::from_std(stream)?;
        let (pair, events) = PairClient::new(stream);
        match mode {
            Mode::Shell => shell(&pair, events, Path::new(&data_dir), (number, inode), args).await,
            Mode::Bench => bench(&pair, Path::new(&data_dir)).await,
        }
    })
}

/// One wire call through `door` on a fresh connection.
pub async fn wire_call(data_dir: &Path, who: &str, op: &str, door: Door) -> Result<Value, String> {
    let client = Client::connect(data_dir, who)
        .await
        .map_err(|e| format!("connect: {e}"))?;
    let options = CallOptions {
        door: Some(door),
        ..CallOptions::default()
    };
    let answer = client.call(op, json!({}), options).await;
    client.close().await;
    answer.map_err(|e| {
        format!(
            "{} ({})",
            e.code.as_str(),
            e.reason.unwrap_or_else(|| e.message.clone())
        )
    })
}

async fn shell(
    pair: &PairClient,
    mut events: tokio::sync::mpsc::UnboundedReceiver<Value>,
    data_dir: &Path,
    (number, inode): (i32, Option<u64>),
    args: &Args,
) -> Result<ExitCode, BoxError> {
    // E02-REQ-01: the person's authority over the pair.
    for op in ["probe.ping", "probe.decide", "probe.secret"] {
        let answer = pair.call(op, json!({})).await;
        let local = answer
            .as_ref()
            .is_ok_and(|v| v.get("caller").and_then(Value::as_str) == Some("local"));
        tracing::info!(
            channel = "pair",
            operation = op,
            ?answer,
            local,
            "shell call over the pair"
        );
    }
    // INV-3: the same calls over wire.sock, through both doors.
    for door in [Door::Cli, Door::Mcp] {
        for op in ["probe.decide", "probe.secret"] {
            let answer = wire_call(data_dir, "keeperd-probe shell", op, door).await;
            tracing::info!(
                channel = "wire.sock",
                ?door,
                operation = op,
                ?answer,
                "shell call over wire.sock"
            );
        }
    }
    let counts = pair.call("probe.ping", json!({})).await;
    tracing::info!(
        ?counts,
        "handler counts after the wire attempts (decide and secret ran once each, over the pair)"
    );

    // E02-REQ-01: a child of the shell inherits neither the fd nor its number.
    let script = format!(
        "if [ -e /dev/fd/{n} ]; then echo fd{n}=open; else echo fd{n}=closed; fi; echo {var}=${{{var}-unset}}",
        n = number,
        var = SHELL_FD_VAR
    );
    let out = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(&script)
        .output()
        .await?;
    tracing::info!(
        child_sees = %String::from_utf8_lossy(&out.stdout).trim().replace('\n', " "),
        "a child of the shell checked for the pair"
    );

    let mut window = if args.flag("--no-window") {
        None
    } else {
        let child = tokio::process::Command::new(args.value("--window-cmd").unwrap_or("zenity"))
            .args([
                "--info",
                "--title=keeper-spike-d21",
                "--text=keeper-spike-d21: a shell started by keeperd-probe",
            ])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id();
        tokio::time::sleep(Duration::from_millis(300)).await;
        tracing::info!(
            window_pid = pid,
            inherits_pair = ?pid.zip(inode).and_then(|(p, i)| holds_socket(p, i)),
            "the shell's window child started"
        );
        Some(child)
    };
    tracing::info!(
        pid = std::process::id(),
        "shell.ready: waiting for links over the pair"
    );

    let mut term = signal(SignalKind::terminate())?;
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(event) => tracing::info!(%event, "link delivered to the shell over its pair"),
                None => { tracing::info!("the daemon closed the pair"); break; }
            },
            _ = term.recv() => { tracing::info!("shell: SIGTERM"); break; }
        }
    }
    if let Some(window) = window.as_mut() {
        let _ = window.start_kill();
    }
    Ok(ExitCode::SUCCESS)
}

/// Whether process `pid` holds the socket of inode `inode` (Linux:
/// `/proc/<pid>/fd`); `None` where that cannot be read.
fn holds_socket(pid: u32, inode: u64) -> Option<bool> {
    let wanted = format!("socket:[{inode}]");
    let entries = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    Some(entries.flatten().any(|entry| {
        std::fs::read_link(entry.path()).is_ok_and(|target| target.as_os_str() == wanted.as_str())
    }))
}

fn stats(mut micros: Vec<u64>) -> Value {
    micros.sort_unstable();
    let at = |q: usize| micros.get(micros.len() * q / 100).copied().unwrap_or(0);
    let mean = micros.iter().sum::<u64>() / micros.len().max(1) as u64;
    json!({"n": micros.len(), "p50_us": at(50), "p95_us": at(95), "p99_us": at(99),
           "max_us": micros.last().copied().unwrap_or(0), "mean_us": mean})
}

const ROUNDS: usize = 1000;
const WARMUP: usize = 50;

async fn bench(pair: &PairClient, data_dir: &Path) -> Result<ExitCode, BoxError> {
    for _ in 0..WARMUP {
        pair.call("probe.ping", json!({}))
            .await
            .map_err(|e| e.to_string())?;
    }
    let mut over_pair = Vec::with_capacity(ROUNDS);
    for n in 0..ROUNDS {
        let started = Instant::now();
        pair.call("probe.ping", json!({"n": n}))
            .await
            .map_err(|e| e.to_string())?;
        over_pair.push(started.elapsed().as_micros() as u64);
    }
    let started = Instant::now();
    let client = Client::connect(data_dir, "keeperd-probe bench").await?;
    let connect_us = started.elapsed().as_micros() as u64;
    for _ in 0..WARMUP {
        client
            .call("probe.ping", json!({}), CallOptions::default())
            .await
            .map_err(|e| e.message)?;
    }
    let mut over_wire = Vec::with_capacity(ROUNDS);
    for n in 0..ROUNDS {
        let started = Instant::now();
        client
            .call("probe.ping", json!({"n": n}), CallOptions::default())
            .await
            .map_err(|e| e.message)?;
        over_wire.push(started.elapsed().as_micros() as u64);
    }
    client.close().await;
    tracing::info!(
        pair = %stats(over_pair),
        wire = %stats(over_wire),
        wire_connect_hello_us = connect_us,
        "bench: probe.ping round trips (shell -> daemon -> shell)"
    );
    Ok(ExitCode::SUCCESS)
}
