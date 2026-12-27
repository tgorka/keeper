//! `keeperd --keep-key [--data-dir <dir>]`: the keeper of the key (D-118,
//! AD-12), this program in a unit of its own (`deploy/linux/keeper-key.service`).
//!
//! It is no service of keeperd's: it takes `key.lock` and not `keeper.lock`,
//! binds `wire/key.sock` and not `wire.sock`, opens no store, reads no setting
//! and starts nothing. What it does is `keeper-key`'s.
//!
//! Nothing starts it yet, and keeperd does not ask it for anything.
//!
//! Exit codes: `0` it was stopped; `75` everything was locked and the key is
//! wiped, or keeperd was of another build while it had none: the unit starts
//! what is installed now (`RestartForceExitStatus=75`); `1`, `2` and `3` as
//! keeperd's own. After those the unit does not start it again.

use std::path::PathBuf;

use keeper_key::{Ended, Place, State};
use keeper_wire::{KeySocket, KeySocketError};
use keeper_wire_api::LockError;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

use super::desktop::{ensure, APP_DATA_DIR};
use super::{EXIT_FAILURE, EXIT_OK, EXIT_PREREQUISITE, EXIT_USAGE};

/// The first argument that makes this program the keeper of the key.
pub(super) const MODE: &str = "--keep-key";

const EXIT_RENEW: u8 = 75;

const USAGE: &str = "usage: keeperd --keep-key [--clean] [--data-dir <dir>]";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    clean: bool,
    data_dir: PathBuf,
}

/// What follows [`MODE`]. No key ever stands on a command line.
fn parse_args(mut rest: impl Iterator<Item = std::ffi::OsString>) -> Result<Args, u8> {
    let usage = || {
        tracing::error!("{USAGE}");
        EXIT_USAGE
    };
    let mut clean = false;
    let mut chosen: Option<PathBuf> = None;
    while let Some(arg) = rest.next() {
        if arg == "--clean" && !clean {
            clean = true;
        } else if arg == "--data-dir" && chosen.is_none() {
            chosen = Some(rest.next().ok_or_else(usage)?.into());
        } else {
            return Err(usage());
        }
    }
    let dir = chosen.or_else(|| dirs::data_dir().map(|base| base.join(APP_DATA_DIR)));
    let data_dir = dir.ok_or_else(|| {
        tracing::error!("this platform names no data directory; pass --data-dir");
        EXIT_FAILURE
    })?;
    Ok(Args { clean, data_dir })
}

/// The unit's own folder (`RuntimeDirectory=`): systemd names it, and several
/// would stand with colons between them. None where nobody made one.
fn runtime_dir(named: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let first = std::env::split_paths(&named?).next()?;
    first.is_absolute().then_some(first)
}

pub(super) fn run() -> u8 {
    // Before any thread exists, and before any key does.
    let notifier = crate::notify::take();
    if let Err(error) = keeper_key::leave_no_dumps() {
        tracing::error!(%error, "this process cannot be kept from leaving dumps");
        return EXIT_FAILURE;
    }
    let args = match parse_args(std::env::args_os().skip(2)) {
        Ok(args) => args,
        Err(code) => return code,
    };
    if args.clean {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        return match runtime {
            Ok(runtime) => runtime.block_on(clean_only(args.data_dir)),
            Err(error) => {
                tracing::error!(%error, "the keeper of the key clean helper did not start");
                EXIT_FAILURE
            }
        };
    }
    if let Err(code) = ensure(&args.data_dir) {
        return code;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => runtime.block_on(keep(args.data_dir, notifier)),
        Err(error) => {
            tracing::error!(%error, "the keeper of the key did not start");
            EXIT_FAILURE
        }
    }
}

async fn clean_only(data_dir: PathBuf) -> u8 {
    match keeper_key::clean_closed_folder(&data_dir).await {
        Ok(false) => EXIT_OK,
        Ok(true) => {
            tracing::info!("bare closed folder cleaned and locked");
            EXIT_OK
        }
        Err(error) => {
            tracing::error!(%error, "bare closed folder cleanup failed");
            EXIT_FAILURE
        }
    }
}

async fn keep(data_dir: PathBuf, notifier: Option<crate::notify::Notifier>) -> u8 {
    let (Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        tracing::error!("the keeper of the key could not install its signal handlers");
        return EXIT_FAILURE;
    };
    let holder = format!("keeperd {MODE}, pid {}", std::process::id());
    let socket = match KeySocket::bind(&data_dir, &holder) {
        Ok(socket) => socket,
        Err(error) => {
            tracing::error!("{error}");
            return match error {
                KeySocketError::Lock(LockError::Io { .. }) | KeySocketError::Bind { .. } => {
                    EXIT_FAILURE
                }
                KeySocketError::Lock(_) | KeySocketError::Place(_) => EXIT_PREREQUISITE,
            };
        }
    };
    tracing::info!(socket = %socket.socket().display(), "the key's line is listening");
    let tell = |state: &str| {
        if let Some(notifier) = &notifier {
            notifier.notify(state);
        }
    };
    let (streams, connected) = mpsc::channel(1);
    let accepts = async {
        loop {
            // Whoever took them is gone: there is nobody to accept for.
            if streams.send(socket.accept().await).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let stop = async {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        tell("STOPPING=1");
    };
    let place = Place {
        data_dir: data_dir.clone(),
        build: option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned(),
        runtime_dir: runtime_dir(std::env::var_os("RUNTIME_DIRECTORY")),
    };
    let mut ready = false;
    let status = |state: &State| {
        let said = match state {
            State::Locked => "locked",
            State::Open { .. } => "open",
            State::Closing { .. } => "closing",
            State::Shutting { .. } => "shutting",
        };
        if !ready {
            ready = true;
            tell(&format!("READY=1\nSTATUS={said}"));
        } else {
            tell(&format!("STATUS={said}"));
        }
    };
    let ended = tokio::select! {
        ended = keeper_key::keep(place, connected, stop, status) => ended,
        () = accepts => return EXIT_FAILURE,
    };
    match ended {
        Ok(Ended::Stopped) => EXIT_OK,
        Ok(Ended::Renew) => EXIT_RENEW,
        Err(error) => {
            tracing::error!("{error}");
            EXIT_FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const UNIT: &str = include_str!("../../../../deploy/linux/keeper-key.service");
    const KEEPERD: &str = include_str!("../../../../deploy/linux/keeperd.service");

    fn says(unit: &str, line: &str) -> bool {
        unit.lines().any(|found| found == line)
    }

    #[test]
    fn the_unit_is_the_design() {
        for line in [
            "Type=notify",
            "NotifyAccess=main",
            &format!("ExecStart=/usr/bin/keeperd {MODE}"),
            &format!("ExecStopPost=/usr/bin/keeperd {MODE} --clean"),
            "Environment=GOTRACEBACK=none",
            // Dead it stays away; after a full lock it is started anew.
            "Restart=no",
            &format!("RestartForceExitStatus={EXIT_RENEW}"),
            &format!("SuccessExitStatus={EXIT_RENEW}"),
            "StartLimitIntervalSec=0",
            // An install never restarts it.
            "X-RestartIfChanged=false",
            "X-StopIfChanged=false",
            "X-SwitchMethod=keep-old",
            // What it renewed itself for is known to the one that follows.
            "RuntimeDirectory=keeper-key",
            "RuntimeDirectoryMode=0700",
            "RuntimeDirectoryPreserve=restart",
            // The key reaches no disk.
            "LimitCORE=0",
            "MemorySwapMax=0",
            "TimeoutStopSec=45",
        ] {
            assert!(says(UNIT, line), "{line}");
        }
    }

    /// INV-2: nothing starts it, and keeperd's unit neither wants it nor ends
    /// with it.
    #[test]
    fn nothing_starts_it() {
        let lines = || UNIT.lines().filter(|line| !line.starts_with('#'));
        for word in ["[Install]", "WantedBy=", "RequiredBy=", "Also=", "PartOf="] {
            assert!(!lines().any(|line| line.contains(word)), "{word}");
        }
        for word in ["Wants=", "Requires=", "BindsTo=", "Requisite=", "Upholds="] {
            let named = KEEPERD
                .lines()
                .any(|line| line.starts_with(word) && line.contains("keeper-key"));
            assert!(!named, "{word}");
        }
    }

    #[test]
    fn the_runtime_folder_is_the_one_systemd_names() {
        let named = |text: &str| runtime_dir(Some(text.into()));
        assert_eq!(
            named("/run/user/1/keeper-key"),
            Some("/run/user/1/keeper-key".into())
        );
        assert_eq!(named("/run/a:/run/b"), Some("/run/a".into()));
        assert_eq!(
            [runtime_dir(None), named(""), named("here")],
            [None, None, None]
        );
    }

    #[test]
    fn the_command_line_names_a_directory_and_nothing_else() {
        let read = |words: &[&str]| parse_args(words.iter().map(|word| (*word).into()));
        assert_eq!(
            read(&["--data-dir", "/d"]),
            Ok(Args {
                clean: false,
                data_dir: "/d".into()
            })
        );
        assert_eq!(
            read(&["--clean", "--data-dir", "/d"]),
            Ok(Args {
                clean: true,
                data_dir: "/d".into()
            })
        );
        for wrong in [
            &["--data-dir"][..],
            &["--data-dir", "/d", "x"],
            &["--clean", "--clean"],
            &["--key", "x"],
            &["--service"],
        ] {
            assert_eq!(read(wrong), Err(EXIT_USAGE), "{wrong:?}");
        }
    }

    #[tokio::test]
    async fn clean_only_exits_ok_when_off_and_nonzero_on_damaged_bare_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(data.join("protection")).unwrap();

        // Switched off (no folder.json): EXIT_OK.
        assert_eq!(clean_only(data.clone()).await, EXIT_OK);

        // Configured with an empty bare folder (missing `.keeper-closed`): EXIT_FAILURE.
        let mount = root.join("keeper");
        let cipher = root.join("keeper.cipher");
        std::fs::create_dir(&mount).unwrap();
        std::fs::create_dir(&cipher).unwrap();
        keeper_key::FolderConfig {
            version: 1,
            mount_point: mount.clone(),
            cipher_dir: cipher,
        }
        .write(&data)
        .unwrap();
        assert_eq!(clean_only(data.clone()).await, EXIT_FAILURE);

        // Prepare sentinel properly -> EXIT_OK.
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&mount, std::fs::Permissions::from_mode(0o700)).unwrap();
        keeper_key::prepare_bare_folder(&mount).unwrap();
        assert_eq!(clean_only(data).await, EXIT_OK);
        std::fs::set_permissions(&mount, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}
