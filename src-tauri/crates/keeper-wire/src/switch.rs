//! The switch (story 123.3, NFR-E123-1, DR-1): a composition root serves the
//! socket while its switch is on and stops within a second of it going off.
//! The switch is the root's to read (the app: `wire.enabled` from its
//! settings table, never a synced file; a debug build may also be switched on
//! by [`debug_override`]). The lock is taken before the switch is first read
//! and is held whether the socket is on or off.

use std::sync::Arc;
use std::time::Duration;

use keeper_wire_api::DataLock;
use tokio::sync::watch;

use crate::{Dispatch, Hooks, Launcher, Limits, Server, WindowOpens};

/// How often [`follow_switch`] reads the switch.
pub const SWITCH_POLL: Duration = Duration::from_millis(200);

/// The debug-build override's variable.
pub const DEBUG_ON_VAR: &str = "KEEPER_WIRE_DEBUG_ON";

/// Whether `KEEPER_WIRE_DEBUG_ON=1` switches the socket on. Read only in a
/// debug build; a release build answers `false` whatever the environment.
#[must_use]
pub fn debug_override() -> bool {
    #[cfg(debug_assertions)]
    {
        std::env::var_os(DEBUG_ON_VAR).is_some_and(|value| value == "1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// Serve `<data dir>/wire/wire.sock` while `on()` answers `true`, read every
/// [`SWITCH_POLL`]; stop it within a second of `on()` turning `false`, and
/// when `quit` turns `true` (then return). At each switch-on, `compose` builds
/// what the socket dispatches to (the root subscribes its listed domains
/// there); a refusal is logged once per switch-on and asked again at the next
/// read. With a `launcher` (the app's own window) the socket answers
/// `open_window` too, while it serves; with none it does not know the frame.
/// Must run inside a tokio runtime.
pub async fn follow_switch<On, Compose>(
    lock: Arc<DataLock>,
    on: On,
    compose: Compose,
    launcher: Option<Arc<dyn Launcher>>,
    limits: Limits,
    quit: watch::Receiver<bool>,
) where
    On: Fn() -> bool,
    Compose: Fn() -> Result<Arc<dyn Dispatch>, String>,
{
    follow_switch_with_opens(lock, on, compose, launcher, limits, None, quit).await;
}

/// [`follow_switch`] sharing `opens` with `window.show` (CV/AD-7).
pub async fn follow_switch_with_opens<On, Compose>(
    lock: Arc<DataLock>,
    on: On,
    compose: Compose,
    launcher: Option<Arc<dyn Launcher>>,
    limits: Limits,
    opens: Option<WindowOpens>,
    mut quit: watch::Receiver<bool>,
) where
    On: Fn() -> bool,
    Compose: Fn() -> Result<Arc<dyn Dispatch>, String>,
{
    let mut serving: Option<Server> = None;
    let mut warned = false;
    loop {
        if *quit.borrow() {
            break;
        }
        if on() {
            if serving.is_none() {
                let started = compose().and_then(|dispatch| {
                    let (lock, limits) = (Arc::clone(&lock), limits.clone());
                    match launcher.clone() {
                        Some(launcher) => Server::start_daemon_with_opens(
                            lock,
                            launcher,
                            Some(dispatch),
                            limits,
                            Hooks::default(),
                            opens.clone(),
                        ),
                        None => Server::start(lock, dispatch, limits, Hooks::default()),
                    }
                    .map_err(|error| error.to_string())
                });
                match started {
                    Ok(server) => {
                        serving = Some(server);
                        warned = false;
                    }
                    Err(error) if !warned => {
                        tracing::warn!(%error, "keeper's socket is switched on but did not start");
                        warned = true;
                    }
                    Err(_) => {}
                }
            }
        } else {
            warned = false;
            if let Some(server) = serving.take() {
                server.stop().await;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(SWITCH_POLL) => {}
            changed = quit.changed() => {
                // A dropped sender is a quit too.
                if changed.is_err() {
                    break;
                }
            }
        }
    }
    if let Some(server) = serving.take() {
        server.stop().await;
    }
}

/// `keeperd`'s switch (KD/AD-17, E02-REQ-25): read `on()` every
/// [`SWITCH_POLL`]; at each switch-on serve the catalogue `compose` builds,
/// at each switch-off the launcher alone, until `quit` turns `true`. The
/// socket stays bound throughout: stopping it is [`crate::Server::drain`]'s.
/// A refused composition is logged once per switch-on and asked again at
/// the next read. Must run inside a tokio runtime.
pub async fn follow_switch_daemon<On, Compose>(
    switch: crate::Switch,
    on: On,
    compose: Compose,
    quit: watch::Receiver<bool>,
) where
    On: Fn() -> bool,
    Compose: Fn() -> Result<Arc<dyn Dispatch>, String>,
{
    // No change signal: a sender kept alive here never sends, so only the
    // poll wakes the loop.
    let (_never, changed) = watch::channel(0_u64);
    follow_switch_daemon_on(switch, on, compose, quit, changed, SWITCH_POLL).await;
}

/// [`follow_switch_daemon`] woken by `changed` (the settings store's own
/// writes, story E02 S3) and otherwise only every `fallback`, so an idle
/// `keeperd` does not wake five times a second to read a switch nothing
/// moved. A closed `changed` leaves the fallback alone.
pub async fn follow_switch_daemon_on<On, Compose>(
    switch: crate::Switch,
    on: On,
    compose: Compose,
    mut quit: watch::Receiver<bool>,
    mut changed: watch::Receiver<u64>,
    fallback: Duration,
) where
    On: Fn() -> bool,
    Compose: Fn() -> Result<Arc<dyn Dispatch>, String>,
{
    let mut warned = false;
    let mut signalled = true;
    loop {
        if *quit.borrow() {
            break;
        }
        if on() {
            if !switch.serves_catalogue() {
                match compose() {
                    Ok(dispatch) => {
                        switch.serve_catalogue(dispatch);
                        warned = false;
                        tracing::info!(target: "keeper::daemon", "keeper's wire is switched on");
                    }
                    Err(error) if !warned => {
                        tracing::warn!(%error, "keeper's wire is switched on but its catalogue did not start");
                        warned = true;
                    }
                    Err(_) => {}
                }
            }
        } else {
            warned = false;
            if switch.serves_catalogue() {
                switch.serve_launcher();
                tracing::info!(target: "keeper::daemon", "keeper's wire is switched off");
            }
        }
        tokio::select! {
            () = tokio::time::sleep(fallback) => {}
            stopped = quit.changed() => {
                if stopped.is_err() {
                    break;
                }
            }
            moved = changed.changed(), if signalled => {
                if moved.is_err() {
                    signalled = false;
                }
            }
        }
    }
}
