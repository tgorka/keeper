//! The companion end to end (companion E01 S9): the real T3 Code server with a
//! stand-in agent, the real `keeperd` with a drive it may write, and the
//! person's part of it through the dispatch keeper's window uses.
//!
//! `scripts/companion-e2e.sh` builds this and runs it in its sandbox; anywhere
//! else it refuses ([`world::World::enter`]). Each step says what it saw and
//! the first thing that is not so ends the run.
//!
//!     companion_e2e --server <t3> --port <port> --agent <stub-acp-agent.mjs> [--window-program <keeper>]
//!
//! What stands in for something: T3's agent (no model is reached), keeper-hq
//! ([`drive`]: one route, and a replica seeded as keeperd's own tests seed
//! it), the secret store (a debug build's file), and keeper's window, whose
//! place [`window`] takes on the pair keeperd made. T3, keeperd, keeper-cli
//! and the companion window's process are the real ones.
#![cfg_attr(not(target_os = "linux"), allow(unused))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(target_os = "linux")]
mod drive;
#[cfg(target_os = "linux")]
mod keeper;
#[cfg(target_os = "linux")]
mod steps;
#[cfg(target_os = "linux")]
mod t3;
#[cfg(target_os = "linux")]
mod view;
#[cfg(target_os = "linux")]
mod window;
#[cfg(target_os = "linux")]
mod world;

#[cfg(target_os = "linux")]
fn main() {
    let mut given = std::env::args().skip(1).peekable();
    if given.next_if(|first| first == "--window").is_some() && given.peek().is_none() {
        // keeperd started this as keeper's window.
        return window::run();
    }
    let mut asked = steps::Asked::default();
    while let Some(name) = given.next() {
        let value = given.next().unwrap_or_default();
        match name.as_str() {
            "--server" => asked.server = value.into(),
            "--port" => asked.port = value.parse().unwrap_or(0),
            "--agent" => asked.agent = value.into(),
            "--window-program" => asked.window = Some(value.into()),
            _ => {
                eprintln!("unknown argument: {name}");
                std::process::exit(2);
            }
        }
    }
    if let Err(why) = steps::run(&asked) {
        eprintln!("refusing to run: {why}");
        std::process::exit(2);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("the companion's end-to-end run is Linux's: it needs bubblewrap");
    std::process::exit(2);
}
