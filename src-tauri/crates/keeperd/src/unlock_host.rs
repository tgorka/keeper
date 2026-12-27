//! `keeperd`'s host for the standalone unlock window (`unlock_mode`) on Linux
//! (`E02-REQ-23..26`, `AD-12`, `AD-13`).
//!
//! Responsibilities:
//! - Handle `open_window` while `LockedHeadless` is serving by spawning at most
//!   one `keeper` process in `unlock_mode` (or focusing the active one), with
//!   check, spawn, and publish serialized under a single `tokio::sync::Mutex`
//!   and non-blocking `try_send` under the lock (deadlock-free).
//! - Lend a fresh `keeper-key` connection (`keeper_key::lend`) so `K` travels
//!   directly from `unlock_mode` to `keeper-key` without ever entering `keeperd`.
//! - Probe `wire/key.sock` on `RetryService` (Screen 07) WITHOUT ever starting
//!   `keeper-key.service` (binding Q1 Option B).
//! - Re-inspect disk read-only on `CheckAgain` without mutating a single byte.
//! - Bind `fresh_unlock = true` strictly to an explicit
//!   `UnlockToCtrl::KeyAccepted { attempt_id }` from the active child matching
//!   the child id, a fresh unconsumed `attempt_id`, and the current locked
//!   line `epoch` (invalidated before waiting for child exit, on disconnect, on
//!   failure, and on `close_all`).
//! - Forward `Opened`, `Failed`, `Focus`, and `Close` over a cancel-safe
//!   non-secret control channel (`CtrlReader` + `send_ctrl`).

use std::os::fd::{AsFd as _, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keeper_daemon::{LockedOpenWindow, LockedState, ShellStarter};
use keeper_key::{
    send_ctrl_timeout, CtrlReader, CtrlToUnlock, UnlockDiag, UnlockToCtrl,
    DEFAULT_CTRL_WRITE_TIMEOUT,
};
use keeper_runtime_api::{BoxFuture, Reply};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex, Notify};

/// Read-only inspection callback returning `(LockedState, UnlockDiag)`.
pub(crate) type DiagInspector = Arc<dyn Fn(&Path) -> (LockedState, UnlockDiag) + Send + Sync>;

/// Acknowledgement sender used when `UnlockHost` wakes `serve_protected` to
/// reconnect `Line` before lending a fresh `keeper-key` fd. Replies `true` ONLY
/// when `serve_protected` holds a live, tracked `Line` in `State::Locked`.
pub(crate) type RetryLineMsg = oneshot::Sender<bool>;

/// Maximum time `keeperd` waits for an active unlock child's
/// `UnlockToCtrl::KeyAccepted` confirmation once `keeper-key` opens (guards the
/// benign race where `Line::opens()` wakes milliseconds before the control
/// socket frame arrives).
const ACCEPTED_WAIT: Duration = Duration::from_secs(2);

/// Maximum time `RetryService` / `CheckAgain` waits for `serve_protected` to
/// connect its own `Line` before lending a `keeper-key` socket to `unlock_mode`.
const RETRY_SYNC_WAIT: Duration = Duration::from_secs(1);

/// Default grace period for an unlock child to exit on any termination path
/// before `keeperd` sends `SIGKILL` and reaps it.
const DEFAULT_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

struct ActiveUnlock {
    id: u64,
    epoch: u64,
    last_attempt_id: u64,
    tx: mpsc::Sender<(CtrlToUnlock, Option<OwnedFd>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AcceptedUnlock {
    child_id: u64,
    attempt_id: u64,
    epoch: u64,
}

/// Manages the lifecycle of at most one standalone unlock window while
/// `keeperd` is serving `LockedHeadless`.
pub(crate) struct UnlockHost {
    data_dir: PathBuf,
    key_socket: PathBuf,
    starter: Option<ShellStarter>,
    inspect: DiagInspector,
    retry_line: mpsc::Sender<RetryLineMsg>,
    next_id: AtomicU64,
    /// Monotonic epoch bumped whenever `serve_protected` establishes a fresh
    /// `Locked` `Line` or invalidates an attempt (rollback / close_all).
    locked_epoch: AtomicU64,
    /// Serializes active-window check, child spawn, and handle publication so
    /// two concurrent `open_window` calls can never launch two unlock windows.
    /// No channel `.await` ever runs while this mutex is held.
    active: AsyncMutex<Option<ActiveUnlock>>,
    /// Explicit `(child_id, attempt_id, epoch)` confirmation received from an
    /// unlock child whose `P`/`R` was accepted by `keeper-key`.
    accepted: Mutex<Option<AcceptedUnlock>>,
    /// Last `(child_id, attempt_id)` already consumed so the same attempt can
    /// never grant `fresh_unlock` twice.
    consumed: Mutex<Option<(u64, u64)>>,
    accepted_notify: Notify,
    pending_link: Mutex<Option<String>>,
    /// Bound for every `send_ctrl_timeout` and outbound channel send.
    write_timeout: Duration,
    /// Bound for `child.wait()` before `kill()` + reap on ALL termination paths.
    exit_timeout: Duration,
    /// Tracked unlock driver tasks so `close_all()` / shutdown awaits bounded
    /// kill+reap of every unlock child before `keeperd` tears down Tokio.
    drivers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl UnlockHost {
    pub(crate) fn new(
        data_dir: PathBuf,
        inspect: DiagInspector,
        retry_line: mpsc::Sender<RetryLineMsg>,
    ) -> Arc<Self> {
        let starter = match ShellStarter::installed() {
            Ok(starter) => Some(starter),
            Err(error) => {
                tracing::warn!(
                    target: "keeper::daemon",
                    %error,
                    "keeperd found no keeper executable for the unlock window"
                );
                None
            }
        };
        Self::with_timeouts(
            data_dir,
            starter,
            inspect,
            retry_line,
            DEFAULT_CTRL_WRITE_TIMEOUT,
            DEFAULT_EXIT_TIMEOUT,
        )
    }

    fn with_timeouts(
        data_dir: PathBuf,
        starter: Option<ShellStarter>,
        inspect: DiagInspector,
        retry_line: mpsc::Sender<RetryLineMsg>,
        write_timeout: Duration,
        exit_timeout: Duration,
    ) -> Arc<Self> {
        let key_socket = keeper_wire_api::place::key_socket_path(&data_dir);
        Arc::new(Self {
            data_dir,
            key_socket,
            starter,
            inspect,
            retry_line,
            next_id: AtomicU64::new(1),
            locked_epoch: AtomicU64::new(1),
            active: AsyncMutex::new(None),
            accepted: Mutex::new(None),
            consumed: Mutex::new(None),
            accepted_notify: Notify::new(),
            pending_link: Mutex::new(None),
            write_timeout,
            exit_timeout,
            drivers: Mutex::new(Vec::new()),
        })
    }

    /// Advance the locked-line epoch whenever `serve_protected` connects a
    /// closed `keeper-key` line or invalidates a prior attempt, clearing any
    /// unconsumed `KeyAccepted` confirmation from an earlier epoch.
    pub(crate) fn begin_locked_epoch(&self) -> u64 {
        let next = self.locked_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.clear_all_accepted();
        next
    }

    pub(crate) fn current_epoch(&self) -> u64 {
        self.locked_epoch.load(Ordering::Acquire)
    }

    /// Build the [`LockedOpenWindow`] callback passed to
    /// [`keeper_daemon::LockedHeadless::start_with_open_window`].
    pub(crate) fn open_window_handler(self: &Arc<Self>) -> LockedOpenWindow {
        let host = Arc::clone(self);
        Arc::new(move |link: Option<String>| -> BoxFuture<'static, Reply> {
            let host = Arc::clone(&host);
            Box::pin(async move { host.handle_open_window(link).await })
        })
    }

    async fn handle_open_window(self: &Arc<Self>, link: Option<String>) -> Reply {
        if let Some(link) = link {
            *self
                .pending_link
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(link);
        }
        // Synchronize with `serve_protected` BEFORE checking/spawning so if
        // `keeper-key` started since `keeperd` launched, `serve_protected`
        // connects its `Line` and advances `locked_epoch` first, and confirms
        // it holds a live `State::Locked` line before we lend a `key_fd`.
        let line_ready = self.sync_line_reconnect().await;

        // Hold `self.active` across check, spawn, and publish so concurrent
        // `open_window` calls can never start two unlock processes. Only
        // non-blocking `try_send` runs under this mutex (deadlock-free).
        let mut active = self.active.lock().await;
        if let Some(entry) = active.as_ref() {
            match entry.tx.try_send((CtrlToUnlock::Focus, None)) {
                Ok(()) | Err(TrySendError::Full(_)) => {
                    return Ok(serde_json::json!({"window": "focused"}));
                }
                Err(TrySendError::Closed(_)) => {
                    let stale_id = entry.id;
                    *active = None;
                    self.clear_accepted_for(stale_id);
                }
            }
        }

        let (locked_state, disk_diag) = (self.inspect)(&self.data_dir);
        let Some(starter) = self.starter.clone() else {
            return Err(locked_fallback_error(locked_state));
        };

        let (initial_diag, key_fd) = self.probe_for_state(disk_diag, line_ready);
        let has_key_line = key_fd.is_some();

        let started = match starter.start_unlock(key_fd) {
            Ok(started) => started,
            Err(error) => {
                tracing::warn!(
                    target: "keeper::daemon",
                    %error,
                    "keeperd could not start keeper's unlock window"
                );
                return Err(locked_fallback_error(locked_state));
            }
        };

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let epoch = self.current_epoch();
        let (tx, rx) = mpsc::channel(8);
        let _ = tx.try_send((
            CtrlToUnlock::State {
                diag: initial_diag,
                has_key_line,
            },
            None,
        ));

        self.clear_all_accepted();
        *active = Some(ActiveUnlock {
            id,
            epoch,
            last_attempt_id: 0,
            tx,
        });

        let host = Arc::clone(self);
        let driver = tokio::spawn(async move {
            host.drive_child(id, started, rx).await;
        });
        {
            let mut drivers = self.drivers.lock().unwrap_or_else(PoisonError::into_inner);
            drivers.retain(|handle| !handle.is_finished());
            drivers.push(driver);
        }
        drop(active);

        Ok(serde_json::json!({"window": "started"}))
    }

    /// Probe `wire/key.sock` ONLY (never runs `systemctl` — Q1 Option B) when
    /// disk state is `Ready` AND `serve_protected` confirmed it holds a live,
    /// tracked `Line` in `State::Locked`.
    fn probe_for_state(
        &self,
        disk_diag: UnlockDiag,
        line_ready: bool,
    ) -> (UnlockDiag, Option<OwnedFd>) {
        if disk_diag != UnlockDiag::Ready {
            return (disk_diag, None);
        }
        if !line_ready {
            return (UnlockDiag::ServiceUnavailable, None);
        }
        match keeper_key::lend(&self.key_socket) {
            Ok(stream) => (UnlockDiag::Ready, Some(OwnedFd::from(stream))),
            Err(error) => {
                tracing::info!(
                    target: "keeper::daemon",
                    %error,
                    "keeper-key socket unavailable; unlock window will show service-unavailable screen"
                );
                (UnlockDiag::ServiceUnavailable, None)
            }
        }
    }

    async fn sync_line_reconnect(&self) -> bool {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self.retry_line.try_send(ack_tx).is_err() {
            return false;
        }
        matches!(
            tokio::time::timeout(RETRY_SYNC_WAIT, ack_rx).await,
            Ok(Ok(true))
        )
    }

    async fn drive_child(
        self: Arc<Self>,
        id: u64,
        mut started: keeper_daemon::start::StartedUnlock,
        mut outbound: mpsc::Receiver<(CtrlToUnlock, Option<OwnedFd>)>,
    ) {
        let mut ctrl_reader = CtrlReader::default();
        loop {
            tokio::select! {
                maybe_out = outbound.recv() => {
                    let Some((msg, opt_fd)) = maybe_out else {
                        break;
                    };
                    let terminal = matches!(msg, CtrlToUnlock::Opened | CtrlToUnlock::Close);
                    if let Err(error) = send_ctrl_timeout(
                        &started.ctrl,
                        &msg,
                        opt_fd.as_ref().map(|fd| fd.as_fd()),
                        self.write_timeout,
                    )
                    .await
                    {
                        tracing::debug!(target: "keeper::daemon", %error, "unlock control write ended");
                        break;
                    }
                    if terminal {
                        break;
                    }
                }
                inbound = ctrl_reader.recv::<UnlockToCtrl>(&started.ctrl) => {
                    match inbound {
                        Ok(Some((UnlockToCtrl::RetryService, _)))
                        | Ok(Some((UnlockToCtrl::CheckAgain, _))) => {
                            // Strictly probe `wire/key.sock` and re-inspect disk read-only;
                            // NEVER start `keeper-key.service` (Q1 Option B).
                            // Wait briefly for `serve_protected` to connect its `Line`
                            // before lending `key_fd` so `serve_protected` observes
                            // `State::Locked` before `unlock_mode` can send `K`.
                            let line_ready = self.sync_line_reconnect().await;
                            let (_locked_state, disk_diag) = (self.inspect)(&self.data_dir);
                            let (diag, opt_fd) = self.probe_for_state(disk_diag, line_ready);
                            let has_key_line = opt_fd.is_some();
                            if diag == UnlockDiag::Ready && has_key_line {
                                let epoch = self.current_epoch();
                                let mut slot = self.active.lock().await;
                                if let Some(entry) = slot.as_mut() {
                                    if entry.id == id {
                                        entry.epoch = epoch;
                                    }
                                }
                            }
                            let msg = CtrlToUnlock::State { diag, has_key_line };
                            if let Err(error) = send_ctrl_timeout(
                                &started.ctrl,
                                &msg,
                                opt_fd.as_ref().map(|fd| fd.as_fd()),
                                self.write_timeout,
                            )
                            .await
                            {
                                tracing::debug!(target: "keeper::daemon", %error, "unlock control reply failed");
                                break;
                            }
                        }
                        Ok(Some((UnlockToCtrl::KeyAccepted { attempt_id }, _))) => {
                            if attempt_id == 0 {
                                continue;
                            }
                            let current_epoch = self.current_epoch();
                            let valid = {
                                let mut slot = self.active.lock().await;
                                if let Some(entry) = slot.as_mut() {
                                    if entry.id == id
                                        && entry.epoch == current_epoch
                                        && attempt_id > entry.last_attempt_id
                                    {
                                        entry.last_attempt_id = attempt_id;
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            };
                            if valid {
                                let already_consumed = self
                                    .consumed
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .is_some_and(|pair| pair == (id, attempt_id));
                                if !already_consumed {
                                    *self
                                        .accepted
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner) = Some(AcceptedUnlock {
                                        child_id: id,
                                        attempt_id,
                                        epoch: current_epoch,
                                    });
                                    self.accepted_notify.notify_waiters();
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            tracing::debug!(target: "keeper::daemon", %error, "unlock control read ended");
                            break;
                        }
                    }
                }
            }
        }
        // Close the receiver and socket and invalidate active/accepted state
        // BEFORE awaiting child exit so no concurrent `Focus` can queue against
        // a dying child and no stale `KeyAccepted` can survive into the next open.
        drop(outbound);
        drop(started.ctrl);
        {
            let mut slot = self.active.lock().await;
            if slot.as_ref().is_some_and(|entry| entry.id == id) {
                *slot = None;
            }
        }
        self.clear_accepted_for(id);

        // Apply the bounded wait -> kill -> reap deadline on ALL termination
        // paths (normal Opened/Close, EOF, read error, write error/timeout,
        // and shutdown) so no stalled helper can ever hang or outlive `keeperd`.
        if tokio::time::timeout(self.exit_timeout, started.child.wait())
            .await
            .is_err()
        {
            tracing::warn!(
                target: "keeper::daemon",
                timeout_ms = self.exit_timeout.as_millis(),
                "unlock window did not exit within grace deadline; terminating it"
            );
            let _ = started.child.kill().await;
            let _ = started.child.wait().await;
        }
    }

    fn clear_accepted_for(&self, id: u64) {
        let mut slot = self.accepted.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some_and(|acc| acc.child_id == id) {
            *slot = None;
        }
        drop(slot);
        self.accepted_notify.notify_waiters();
    }

    fn clear_all_accepted(&self) {
        *self.accepted.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.accepted_notify.notify_waiters();
    }

    /// Consume the fresh-unlock continuation token ONLY when the currently
    /// active unlock child explicitly confirmed `UnlockToCtrl::KeyAccepted` for
    /// a fresh `attempt_id` belonging to `expected_epoch`. Never grants
    /// `fresh_unlock = true` for an idle unlock window or an external/reconnected
    /// `keeper-key` open.
    pub(crate) async fn take_triggered_if_accepted(
        &self,
        expected_epoch: u64,
    ) -> Option<Option<String>> {
        let active_id = {
            let slot = self.active.lock().await;
            match slot.as_ref() {
                Some(entry) if entry.epoch == expected_epoch => Some(entry.id),
                Some(_) => None,
                None => return None,
            }
        };
        let Some(active_id) = active_id else {
            self.close_all().await;
            return None;
        };
        let deadline = tokio::time::Instant::now() + ACCEPTED_WAIT;
        loop {
            let notified = self.accepted_notify.notified();
            {
                let mut accepted = self.accepted.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(acc) = *accepted {
                    if acc.child_id == active_id
                        && acc.epoch == expected_epoch
                        && acc.attempt_id > 0
                    {
                        *accepted = None;
                        drop(accepted);
                        let mut consumed =
                            self.consumed.lock().unwrap_or_else(PoisonError::into_inner);
                        if *consumed == Some((acc.child_id, acc.attempt_id)) {
                            return None;
                        }
                        *consumed = Some((acc.child_id, acc.attempt_id));
                        drop(consumed);
                        let link = self
                            .pending_link
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .take();
                        return Some(link);
                    }
                }
            }
            let still_active = self
                .active
                .lock()
                .await
                .as_ref()
                .is_some_and(|entry| entry.id == active_id && entry.epoch == expected_epoch);
            if !still_active {
                return None;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                self.clear_accepted_for(active_id);
                // `keeper-key` opened without this unlock window confirming P/R;
                // close the stale unlock window cleanly without spawning an unlocked shell.
                self.close_all().await;
                return None;
            }
        }
    }

    /// Tell the active unlock window that `keeperd` opened its stores and
    /// started the real `keeper` window, so it exits 0 cleanly.
    pub(crate) async fn send_opened(&self) {
        self.clear_all_accepted();
        let tx = self
            .active
            .lock()
            .await
            .as_ref()
            .map(|entry| entry.tx.clone());
        if let Some(tx) = tx {
            let _ = tokio::time::timeout(self.write_timeout, tx.send((CtrlToUnlock::Opened, None)))
                .await;
        }
    }

    /// Tell the active unlock window that `keeperd` failed after `keeper-key`
    /// opened (called ONLY after atomic rollback has confirmed `State::Locked`,
    /// or when the continuation window failed to spawn / rollback failed).
    pub(crate) async fn send_failed(&self, diag: UnlockDiag) {
        self.begin_locked_epoch();
        let tx = self
            .active
            .lock()
            .await
            .as_ref()
            .map(|entry| entry.tx.clone());
        if let Some(tx) = tx {
            let _ = tokio::time::timeout(
                self.write_timeout,
                tx.send((CtrlToUnlock::Failed { diag }, None)),
            )
            .await;
        }
    }

    /// Close any active unlock window cleanly during shutdown or external open
    /// and await bounded kill+reap of every tracked unlock driver before
    /// returning (so no helper process can outlive `keeperd`).
    pub(crate) async fn close_all(&self) {
        self.begin_locked_epoch();
        let (entry, handles) = {
            let mut active = self.active.lock().await;
            let entry = active.take();
            let mut drivers = self.drivers.lock().unwrap_or_else(PoisonError::into_inner);
            let handles = std::mem::take(&mut *drivers);
            (entry, handles)
        };
        if let Some(entry) = entry {
            let _ = tokio::time::timeout(
                self.write_timeout,
                entry.tx.send((CtrlToUnlock::Close, None)),
            )
            .await;
            drop(entry.tx);
        }
        for handle in handles {
            let _ = handle.await;
        }
    }
}

fn locked_fallback_error(state: LockedState) -> keeper_runtime_api::OpError {
    match state {
        LockedState::Locked => keeper_daemon::shell::device_locked(),
        LockedState::Recovery => keeper_daemon::shell::device_recovery(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn test_host(
        dir: &Path,
        starter: Option<ShellStarter>,
        write_timeout: Duration,
        exit_timeout: Duration,
    ) -> (Arc<UnlockHost>, mpsc::Receiver<RetryLineMsg>) {
        let (retry_tx, retry_rx) = mpsc::channel(4);
        let inspect: DiagInspector = Arc::new(|_| (LockedState::Locked, UnlockDiag::Ready));
        let host = UnlockHost::with_timeouts(
            dir.to_path_buf(),
            starter,
            inspect,
            retry_tx,
            write_timeout,
            exit_timeout,
        );
        (host, retry_rx)
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn starter_for_script(script: &Path) -> ShellStarter {
        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = std::env::var_os("KEEPER_SHELL_BIN");
        std::env::set_var("KEEPER_SHELL_BIN", script);
        let starter = ShellStarter::installed().expect("debug ShellStarter from KEEPER_SHELL_BIN");
        match prev {
            Some(val) => std::env::set_var("KEEPER_SHELL_BIN", val),
            None => std::env::remove_var("KEEPER_SHELL_BIN"),
        }
        starter
    }

    /// Blocker 1a: if an unlock child closes its control socket (EOF) while
    /// staying alive, `drive_child` must still kill and reap it within the
    /// bounded grace deadline instead of awaiting `child.wait()` forever.
    #[tokio::test]
    async fn eof_while_child_stays_alive_kills_and_reaps_within_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = write_script(
            dir.path(),
            "eof-stay-alive.sh",
            &format!(
                "#!/usr/bin/env bash\n\
                 echo $$ > '{}'\n\
                 eval \"exec $KEEPER_UNLOCK_CTRL_FD>&-\"\n\
                 exec sleep 30\n",
                pid_file.display()
            ),
        );
        let starter = starter_for_script(&script);
        let (host, mut retry_rx) = test_host(
            dir.path(),
            Some(starter),
            Duration::from_millis(200),
            Duration::from_millis(250),
        );
        let retry_task = tokio::spawn(async move {
            while let Some(ack) = retry_rx.recv().await {
                let _ = ack.send(false);
            }
        });

        let started_at = tokio::time::Instant::now();
        let reply = host.handle_open_window(None).await.unwrap();
        assert_eq!(reply, serde_json::json!({"window": "started"}));

        // Wait until the driver task finishes (must happen promptly via kill+reap,
        // NOT waiting 30s for `sleep 30`).
        let handle = {
            let mut drivers = host.drivers.lock().unwrap();
            assert_eq!(drivers.len(), 1);
            drivers.pop().unwrap()
        };
        tokio::time::timeout(Duration::from_secs(3), handle)
            .await
            .expect("EOF child must be killed and reaped within deadline")
            .expect("driver task did not panic");

        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("child recorded its pid")
            .trim()
            .parse()
            .unwrap();
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "child {pid} must be dead and reaped after EOF deadline"
        );
        assert!(
            started_at.elapsed() < Duration::from_secs(3),
            "bounded EOF reap took too long: {:?}",
            started_at.elapsed()
        );
        retry_task.abort();
    }

    /// Blocker 1b: if a stalled child leaves its control socket full and never
    /// reads, `send_ctrl_timeout` must fail within `write_timeout` and proceed
    /// straight into bounded kill+reap.
    #[tokio::test]
    async fn blocked_control_write_times_out_and_reaps_child() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(
            dir.path(),
            "stall-no-read.sh",
            "#!/usr/bin/env bash\nexec sleep 30\n",
        );
        let starter = starter_for_script(&script);
        let started = starter.start_unlock(None).unwrap();
        let pid = started.child.id().expect("child pid");

        // Saturate the control socket send buffer completely via direct
        // non-blocking kernel writes (4 KiB -> 64 B -> 1 B) before handing
        // `started` to `drive_child` so Tokio's cached readiness flag cannot
        // mask remaining partial space and `CtrlToUnlock::State` blocks immediately.
        for chunk in [&[0x42u8; 4096][..], &[0x42u8; 64][..], &[0x42u8; 1][..]] {
            loop {
                match rustix::io::write(started.ctrl.as_fd(), chunk) {
                    Ok(0) => panic!("unexpected zero write"),
                    Ok(_) => continue,
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(err) => panic!("unexpected write error: {err}"),
                }
            }
        }

        let (host, _retry_rx) = test_host(
            dir.path(),
            None,
            Duration::from_millis(150),
            Duration::from_millis(200),
        );
        let (tx, rx) = mpsc::channel(4);
        tx.try_send((
            CtrlToUnlock::State {
                diag: UnlockDiag::ServiceUnavailable,
                has_key_line: false,
            },
            None,
        ))
        .unwrap();

        let started_at = tokio::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(3),
            Arc::clone(&host).drive_child(1, started, rx),
        )
        .await
        .expect("blocked control write must time out and reap child");

        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "stalled child {pid} must be dead and reaped after write timeout"
        );
        assert!(
            started_at.elapsed() < Duration::from_secs(3),
            "bounded blocked-write reap took too long: {:?}",
            started_at.elapsed()
        );
        drop(tx);
    }

    /// Blocker 1c: `close_all()` (called by `keeperd` shutdown) must await
    /// bounded termination and reaping of the unlock helper BEFORE returning,
    /// so no stalled child can outlive `keeperd`.
    #[tokio::test]
    async fn close_all_awaits_helper_kill_and_reap() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("stubborn.pid");
        // Ignore control close and sleep 30s so only bounded SIGKILL+reap ends it.
        let script = write_script(
            dir.path(),
            "stubborn-child.sh",
            &format!(
                "#!/usr/bin/env bash\n\
                 trap '' TERM\n\
                 echo $$ > '{}'\n\
                 exec sleep 30\n",
                pid_file.display()
            ),
        );
        let starter = starter_for_script(&script);
        let (host, mut retry_rx) = test_host(
            dir.path(),
            Some(starter),
            Duration::from_millis(200),
            Duration::from_millis(250),
        );
        let retry_task = tokio::spawn(async move {
            while let Some(ack) = retry_rx.recv().await {
                let _ = ack.send(false);
            }
        });

        let reply = host.handle_open_window(None).await.unwrap();
        assert_eq!(reply, serde_json::json!({"window": "started"}));

        // Wait until the helper has started and recorded its PID.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let pid: u32 = loop {
            if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                if let Ok(parsed) = raw.trim().parse::<u32>() {
                    break parsed;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "stubborn helper did not start"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(Path::new(&format!("/proc/{pid}")).exists());

        // `close_all()` must NOT return until the child is dead AND reaped!
        let started_at = tokio::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(3), host.close_all())
            .await
            .expect("close_all must complete within bounded kill+reap deadline");
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "child {pid} was still alive or unreaped when close_all() returned"
        );
        assert!(
            started_at.elapsed() >= Duration::from_millis(200)
                && started_at.elapsed() < Duration::from_secs(3),
            "unexpected close_all elapsed: {:?}",
            started_at.elapsed()
        );
        retry_task.abort();
    }
}
