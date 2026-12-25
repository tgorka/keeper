//! `daemon`: keeper's real `Runtime` with the probe module behind the real
//! `keeper_wire::Server`, plus one shell started with one end of a
//! `UnixStream::pair()` (KD/AD-7). The listener is `Listener::App` under a
//! closed policy; `Listener::Daemon` is E02 S2's.

use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use keeper_runtime::{app_module, AppInfo, ClosedHost, Runtime};
use keeper_runtime_api::{Listener, Module, WireHost};
use keeper_wire::{Hooks, Limits, Server};
use keeper_wire_api::DataLock;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::broadcast;

use command_fds::CommandFdExt as _;

use crate::handoff::{self, SHELL_FD_VAR};
use crate::probe::{Counts, ProbeModule};
use crate::{pair, Args, BoxError, DATA_VAR};

/// The shell the daemon starts.
struct ChildSpec {
    exe: PathBuf,
    args: Vec<String>,
}

pub fn main(args: &Args) -> Result<ExitCode, BoxError> {
    let data_dir = PathBuf::from(args.required("--data-dir")?);
    prepare_data_dir(&data_dir)?;
    let child = match (args.value("--child"), args.value("--child-exe")) {
        // A role of this binary: the installed executable, never a path a
        // caller names (KD/AD-7).
        (Some(role), _) => ChildSpec {
            exe: std::env::current_exe()?,
            args: [
                role.to_owned(),
                "--data-dir".into(),
                data_dir.display().to_string(),
            ]
            .into_iter()
            .chain(args.values("--child-arg"))
            .collect(),
        },
        // The macOS shell bundle's executable, from the LaunchAgent's plist.
        (None, Some(exe)) => ChildSpec {
            exe: PathBuf::from(exe),
            args: args.values("--child-arg"),
        },
        (None, None) => return Err("daemon needs --child <role> or --child-exe <path>".into()),
    };
    let exit_with_child = args.flag("--exit-with-child");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(data_dir, child, exit_with_child))
}

fn prepare_data_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

async fn run(
    data_dir: PathBuf,
    child: ChildSpec,
    exit_with_child: bool,
) -> Result<ExitCode, BoxError> {
    let counts = Arc::new(Counts::default());
    let (links, _) = broadcast::channel(16);
    let info = AppInfo {
        version: "0.0.0-probe".into(),
        build: "spike-d21".into(),
        snapshot_digest: "probe".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let modules: Vec<Arc<dyn Module>> = vec![
        app_module(),
        Arc::new(ProbeModule {
            counts: Arc::clone(&counts),
            links: links.clone(),
        }),
    ];
    let (runtime, local) = Runtime::build(info, modules)?;
    let lock = Arc::new(DataLock::acquire(&data_dir, "keeperd-probe")?);
    let host: Arc<dyn WireHost> = Arc::new(ClosedHost(Listener::App));
    let server = Server::start(
        Arc::clone(&lock),
        Arc::new(runtime.wire_dispatcher(host)),
        Limits::default(),
        Hooks::default(),
    )?;
    tracing::info!(
        pid = std::process::id(),
        socket = %server.socket().display(),
        "daemon.ready: runtime built, keeper.lock held, wire.sock listening"
    );

    // The pair: both ends stay close-on-exec in this process for their whole
    // life. `command-fds`' `preserved_fds` clears `FD_CLOEXEC` on the shell's
    // end inside the forked child only, at the end's own number, so no other
    // spawn racing on another runtime thread inherits it (review HIGH 1), and
    // std's exec-error channel can never take that number, because the
    // command keeps the end open until it is dropped (re-review MED A: a
    // fixed child fd 3 could be the channel's write end).
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
    let theirs = std::os::fd::OwnedFd::from(theirs);
    let fd = theirs.as_raw_fd();
    let mut command = tokio::process::Command::new(&child.exe);
    command
        .args(&child.args)
        .env(SHELL_FD_VAR, fd.to_string())
        .env(DATA_VAR, &data_dir)
        .kill_on_drop(true);
    command.preserved_fds(vec![theirs]);
    let started = std::time::Instant::now();
    let mut shell = command.spawn()?;
    let spawn_us = started.elapsed().as_micros() as u64;
    // Read, not assumed (re-review LOW C): the parent's copy, still owned by
    // `command`, is close-on-exec after the spawn.
    let parent_cloexec = handoff::cloexec_of_raw(fd);
    // `command` owns the parent's copy of the shell's end: drop it now, so
    // the daemon keeps no copy (and the pair closes when the shell exits).
    drop(command);
    tracing::info!(
        shell_pid = shell.id(),
        fd,
        parent_cloexec = ?parent_cloexec,
        exe = %child.exe.display(),
        spawn_us,
        "daemon started the shell with one end of a socket pair"
    );
    ours.set_nonblocking(true)?;
    let ours = tokio::net::UnixStream::from_std(ours)?;
    let pair_task = tokio::spawn(pair::serve(ours, local.clone(), links.subscribe()));

    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut shell_running = true;
    loop {
        tokio::select! {
            status = shell.wait(), if shell_running => {
                shell_running = false;
                tracing::info!(status = ?status.ok(), "the shell exited");
                if exit_with_child {
                    break;
                }
                tracing::info!("daemon keeps serving wire.sock with no shell attached");
            }
            _ = term.recv() => { tracing::info!("SIGTERM"); break; }
            _ = int.recv() => { tracing::info!("SIGINT"); break; }
        }
    }
    if shell_running {
        // SIGTERM first, so the shell's own cleanup runs; SIGKILL after 3 s.
        if let Some(pid) = shell
            .id()
            .and_then(|id| rustix::process::Pid::from_raw(id as i32))
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        if tokio::time::timeout(std::time::Duration::from_secs(3), shell.wait())
            .await
            .is_err()
        {
            tracing::warn!("the shell ignored SIGTERM for 3 s: SIGKILL");
            let _ = shell.start_kill();
            let _ = shell.wait().await;
        }
    }
    pair_task.abort();
    tracing::info!(
        handler_counts = %counts.snapshot(),
        wire_handler_calls = runtime.wire_handler_calls(),
        local_dispatches = local.dispatches(),
        "daemon.summary"
    );
    server.stop().await;
    drop(lock);
    Ok(ExitCode::SUCCESS)
}
