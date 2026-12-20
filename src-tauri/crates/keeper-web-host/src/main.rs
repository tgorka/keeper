//! `keeper-web-host`, keeper's native-messaging host (KD/AD-6, story E04 S1):
//! the program Chromium or Google Chrome starts when keeper's extension calls
//! `chrome.runtime.connectNative("dev.tgorka.keeper")`.
//!
//! It admits one caller, the pinned extension: its first argument must be
//! `chrome-extension://<pinned id>/` (`keeper_wire_api::browser::origin`),
//! or it exits 2 before it dials anything. It then dials
//! `<data dir>/wire/wire.sock` as any client does — the data directory's and
//! the listener's checks, `hello` — and carries the browser's
//! length-prefixed JSON messages to keeper as `keeper.wire.v1` lines of the
//! Web door (`"door":"web"`), and keeper's lines back, split into numbered
//! parts when one is longer than the browser takes. It holds no rule, store
//! or credential: keeper's dispatcher decides everything (KD/AD-10).
//!
//! Its stdout carries protocol bytes only; everything it says goes to stderr
//! through `tracing` (`RUST_LOG`, default `info`), which the browser keeps in
//! its own log.
//!
//! Exit codes: `0` the browser or keeper ended the conversation; `1` keeper
//! is not running, a message was not a frame, or the host failed; `2` the
//! caller is not keeper's extension.

use std::process::ExitCode;

/// The browser or keeper ended the conversation.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
const EXIT_OK: u8 = 0;
/// keeper is not running, a message was not a frame, or the host failed.
const EXIT_FAILURE: u8 = 1;
/// The caller is not keeper's extension.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
const EXIT_ORIGIN: u8 = 2;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod host;

fn log() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}

fn main() -> ExitCode {
    log();
    ExitCode::from(run())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn run() -> u8 {
    tracing::error!("keeper-web-host runs on macOS and Linux only");
    EXIT_FAILURE
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run() -> u8 {
    host::run()
}
