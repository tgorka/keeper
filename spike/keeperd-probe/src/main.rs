//! keeperd-probe: spike D2.1 (E02 S1) of KD/AD-7. Throwaway; nothing ships.
//!
//! Roles:
//! - `daemon --data-dir D (--child ROLE | --child-exe PATH [--child-arg A]…) [--exit-with-child]`
//! - `shell --data-dir D [--no-window] [--window-cmd PATH]` (started by `daemon` with `KEEPER_SHELL_FD`)
//! - `bench --data-dir D` (started by `daemon` with `KEEPER_SHELL_FD`)
//! - `launch --data-dir D URL` (a deep link's launcher: `wire.sock` only)
//! - `impostor --pid SHELL_PID --data-dir D`

mod daemon;
mod handoff;
mod impostor;
mod pair;
mod probe;
mod shell;
mod spawncheck;

use std::io::IsTerminal as _;
use std::path::PathBuf;
use std::process::ExitCode;

use keeper_wire_api::client::{CallOptions, Client};
use serde_json::json;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The data directory, as the daemon tells its child.
pub const DATA_VAR: &str = "KEEPER_PROBE_DATA";

/// `--name value` options, `--flag`s and trailing positionals.
pub struct Args(Vec<String>);

impl Args {
    pub fn value(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .position(|a| a == name)
            .and_then(|i| self.0.get(i + 1))
            .map(String::as_str)
    }

    pub fn required(&self, name: &str) -> Result<&str, BoxError> {
        self.value(name)
            .ok_or_else(|| format!("missing {name}").into())
    }

    pub fn values(&self, name: &str) -> Vec<String> {
        self.0
            .windows(2)
            .filter(|w| w[0] == name)
            .map(|w| w[1].clone())
            .collect()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.0.iter().any(|a| a == name)
    }

    pub fn last(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("KEEPER_PROBE_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
}

/// A deep link's launcher path (KD/AD-7): it dials `wire.sock`, sends the
/// link as `probe.link` (a catalogue `read`, the probe's stand-in for
/// KD/AD-17's `open_window` envelope frame, which no door reaches), and
/// exits. It never receives a `Local` channel.
fn launch(args: &Args) -> Result<ExitCode, BoxError> {
    let data_dir = args
        .value("--data-dir")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(DATA_VAR).map(PathBuf::from))
        .ok_or("launch needs --data-dir")?;
    let url = args.last().ok_or("launch needs a URL")?.to_owned();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let started = std::time::Instant::now();
        let client = match Client::connect(&data_dir, "keeperd-probe launch").await {
            Ok(client) => client,
            Err(error) => {
                // keeper proper starts keeperd here and retries for 5 s (KD/AD-7).
                tracing::warn!(%error, "launch: no daemon answers on wire.sock");
                return Ok(ExitCode::from(3));
            }
        };
        let answer = client
            .call("probe.link", json!({"url": url}), CallOptions::default())
            .await;
        client.close().await;
        tracing::info!(
            launcher_pid = std::process::id(),
            %url,
            ?answer,
            elapsed_us = started.elapsed().as_micros() as u64,
            "launch: link sent over wire.sock"
        );
        Ok(if answer.is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    })
}

fn main() -> ExitCode {
    init_tracing();
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        tracing::error!("usage: keeperd-probe daemon|shell|bench|launch|impostor|spawn-check …");
        return ExitCode::from(2);
    }
    let role = argv.remove(0);
    let args = Args(argv);
    let result = match role.as_str() {
        "daemon" => daemon::main(&args),
        "shell" => shell::main(&args, shell::Mode::Shell),
        "bench" => shell::main(&args, shell::Mode::Bench),
        "launch" => launch(&args),
        "impostor" => impostor::main(&args),
        "spawn-check" => spawncheck::main(),
        other => Err(format!("unknown role {other}").into()),
    };
    match result {
        Ok(code) => code,
        Err(error) => {
            tracing::error!(%role, %error, "keeperd-probe failed");
            ExitCode::from(2)
        }
    }
}
