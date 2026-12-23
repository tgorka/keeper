//! keeper's messages end to end (companion E05): the real `keeper-core`, with
//! two or three people signed in, against a real Matrix homeserver (Synapse).
//!
//! `scripts/messages-e2e.sh` builds this and runs it in its sandbox; anywhere
//! else it refuses ([`world::World::enter`]). Each step says what it saw, and
//! the first thing that is not so ends the run and says what was there instead.
//!
//!     messages_e2e --synapse <its folder> --port <port> [--answers <times>]
//!                  [--kept yes]
//!
//! What stands in for something: a bridge ([`homeserver::Homeserver::by_hand`]
//! writes its state and speaks for its people, as a bridge does through the same
//! server), the secret store (kept in memory, across a restart of keeper too),
//! and the page, whose place this takes: it opens views, presses Send and reads
//! what they draw. The server, the encryption, the send queue, the sync and, for a
//! program's draft, `keeperd` and `keeper-cli` are the real ones.
#![cfg_attr(not(target_os = "linux"), allow(unused))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(target_os = "linux")]
mod homeserver;
#[cfg(target_os = "linux")]
mod person;
#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
mod steps;
#[cfg(target_os = "linux")]
mod upgrade;
/// The companion run's: one stand-in for keeper's window serves both.
#[cfg(target_os = "linux")]
#[path = "../companion_e2e/window.rs"]
mod window;
#[cfg(target_os = "linux")]
mod world;

#[cfg(target_os = "linux")]
fn main() {
    let mut asked = steps::Asked::default();
    let mut kept = false;
    let mut given = std::env::args().skip(1).peekable();
    if given.next_if(|first| first == "--window").is_some() && given.peek().is_none() {
        // keeperd started this as keeper's window.
        return window::run();
    }
    while let Some(name) = given.next() {
        let value = given.next().unwrap_or_default();
        match name.as_str() {
            "--synapse" => asked.synapse = value.into(),
            "--port" => asked.port = value.parse().unwrap_or(0),
            "--answers" => asked.answers = value.parse().unwrap_or(0),
            "--kept" => kept = value == "yes",
            _ => refuse(&format!("unknown argument: {name}")),
        }
    }
    match world::World::enter(kept && upgrade::again()) {
        Ok(world) if kept => upgrade::run(&world, &asked),
        Ok(world) => steps::run(&world, &asked),
        Err(why) => refuse(&why),
    }
}

#[cfg(target_os = "linux")]
fn refuse(why: &str) -> ! {
    eprintln!("refusing to run: {why}");
    std::process::exit(2);
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("the messages' end-to-end run is Linux's: it needs bubblewrap");
    std::process::exit(2);
}
