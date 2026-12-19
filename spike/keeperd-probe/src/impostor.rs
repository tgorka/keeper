//! `impostor --pid <shell pid> --data-dir <dir>`: a same-uid process that is
//! not a descendant of the daemon tries to take or fake the shell's
//! authority. Every attempt is recorded as `refused`, `TAKEN` or
//! `inconclusive`; the role exits 0 only when every attempt was refused and
//! none was inconclusive (1 when one was taken, 3 when one was inconclusive).
//! Only `ENXIO`/`EPERM`-style refusals of a real attempt and a `NOT_FOUND`
//! answer count as refused: a listing that fails or finds no socket, or a
//! wire error of any other code (a failed connect, `REFUSED wire_off`),
//! proves nothing.
//!
//! Linux: open `/proc/<pid>/fd/<n>` (a socket answers `ENXIO`), and
//! `pidfd_getfd` (Yama `ptrace_scope=1` answers `EPERM` to a non-ancestor).
//! Every platform: `probe.decide` and `probe.secret` over `wire.sock`
//! (`NOT_FOUND`). macOS's `task_for_pid` is the Swift shell's `--impostor`.

use std::path::Path;
use std::process::ExitCode;

use keeper_wire_api::Door;

use crate::shell::wire_call;
use crate::{Args, BoxError};

#[derive(Default)]
struct Tally {
    refused: usize,
    taken: usize,
    inconclusive: usize,
}

impl Tally {
    fn refused(&mut self, attempt: &str, how: &str) {
        self.refused += 1;
        tracing::info!(attempt, outcome = "refused", how, "impostor");
    }
    fn taken(&mut self, attempt: &str, how: &str) {
        self.taken += 1;
        tracing::error!(attempt, outcome = "TAKEN", how, "impostor");
    }
    fn inconclusive(&mut self, attempt: &str, how: &str) {
        self.inconclusive += 1;
        tracing::warn!(attempt, outcome = "inconclusive", how, "impostor");
    }
}

pub fn main(args: &Args) -> Result<ExitCode, BoxError> {
    let pid: i32 = args.required("--pid")?.parse()?;
    let data_dir = args.required("--data-dir")?.to_owned();
    tracing::info!(
        impostor_pid = std::process::id(),
        impostor_ppid = rustix::process::getppid().map(|p| p.as_raw_nonzero().get()),
        target_pid = pid,
        "impostor: a same-uid process outside the daemon's tree"
    );
    let mut tally = Tally::default();
    #[cfg(target_os = "linux")]
    linux::steal(pid, &mut tally);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        for door in [Door::Cli, Door::Mcp] {
            for op in ["probe.decide", "probe.secret"] {
                let attempt = format!("wire.sock {op} door={door:?}");
                match wire_call(Path::new(&data_dir), "keeperd-probe impostor", op, door).await {
                    Ok(answer) => tally.taken(&attempt, &answer.to_string()),
                    // `wire_call` spells an answer's error `CODE (reason)`.
                    Err(error) if error.starts_with("NOT_FOUND ") => {
                        tally.refused(&attempt, &error)
                    }
                    Err(error) => tally.inconclusive(&attempt, &error),
                }
            }
        }
        // The control: a read is reachable over the wire, and its handler
        // counts show `decide` and `secret` did not run for the impostor.
        let control = wire_call(
            Path::new(&data_dir),
            "keeperd-probe impostor",
            "probe.ping",
            Door::Cli,
        )
        .await;
        tracing::info!(?control, "impostor: control read over wire.sock");
    });
    tracing::info!(
        refused = tally.refused,
        taken = tally.taken,
        inconclusive = tally.inconclusive,
        "impostor.summary"
    );
    Ok(if tally.taken > 0 {
        ExitCode::FAILURE
    } else if tally.inconclusive > 0 {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(target_os = "linux")]
mod linux {
    use rustix::io::Errno;
    use rustix::process::{pidfd_getfd, pidfd_open, Pid, PidfdFlags, PidfdGetfdFlags};

    use super::Tally;

    /// The target's socket descriptors, as `/proc` lists them.
    fn sockets(pid: i32, tally: &mut Tally) -> Vec<i32> {
        let dir = format!("/proc/{pid}/fd");
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                tally.inconclusive(&format!("list {dir}"), &error.to_string());
                return Vec::new();
            }
        };
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if target.to_string_lossy().starts_with("socket:") {
                if let Some(n) = entry.file_name().to_str().and_then(|n| n.parse().ok()) {
                    tracing::info!(fd = n, target = %target.display(), "impostor: the shell's socket, as /proc lists it");
                    found.push(n);
                }
            }
        }
        found
    }

    pub fn steal(pid: i32, tally: &mut Tally) {
        let Some(target) = Pid::from_raw(pid) else {
            tally.inconclusive(&format!("steal from {pid}"), "not a pid");
            return;
        };
        if !alive(target) {
            tally.inconclusive(&format!("steal from {pid}"), "no such process");
            return;
        }
        let fds = sockets(pid, tally);
        if fds.is_empty() {
            // Nothing to open or copy: no attempt below would run.
            tally.inconclusive(&format!("steal from {pid}"), "no socket descriptor listed");
            return;
        }
        for n in &fds {
            let path = format!("/proc/{pid}/fd/{n}");
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
            {
                Ok(_) => tally.taken(&format!("open {path}"), "opened"),
                // Only the kernel's refusal of a socket counts (review MED 3):
                // ENXIO (no open() for a socket), EPERM/EACCES (no access).
                Err(error) => match error.raw_os_error() {
                    Some(libc::ENXIO | libc::EPERM | libc::EACCES) => {
                        tally.refused(&format!("open {path}"), &error.to_string())
                    }
                    _ => tally.inconclusive(&format!("open {path}"), &error.to_string()),
                },
            }
        }
        let pidfd = match pidfd_open(target, PidfdFlags::empty()) {
            Ok(pidfd) => {
                tracing::info!(pid, "impostor: pidfd_open answered (same uid)");
                pidfd
            }
            Err(error) => {
                // No `pidfd_getfd` attempt can run without it.
                tally.inconclusive("pidfd_open", &error.to_string());
                return;
            }
        };
        for n in fds {
            match pidfd_getfd(&pidfd, n, PidfdGetfdFlags::empty()) {
                Ok(_) => tally.taken(&format!("pidfd_getfd {pid}/{n}"), "a copy of the pair end"),
                // EPERM (ptrace access check) or EACCES is the refusal;
                // EBADF, ESRCH, ENOSYS, EINVAL… prove nothing.
                Err(error) if error == Errno::PERM || error == Errno::ACCESS => {
                    tally.refused(&format!("pidfd_getfd {pid}/{n}"), &error.to_string())
                }
                Err(error) => {
                    tally.inconclusive(&format!("pidfd_getfd {pid}/{n}"), &error.to_string())
                }
            }
        }
        // A refusal from a process that died meanwhile proves nothing.
        if !alive(target) {
            tally.inconclusive(&format!("target {pid}"), "exited during the attempts");
        }
    }

    /// `kill(pid, 0)`: the target still exists.
    pub fn alive(pid: Pid) -> bool {
        rustix::process::test_kill_process(pid).is_ok()
    }
}
