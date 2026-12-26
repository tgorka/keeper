//! Stands in for keeperd where the keeper of the key is tried on a machine with
//! systemd (`nix/tests/key-keeper.nix`): the main process of a unit named
//! `keeperd.service`, and the program that asks a person for the key. It is part
//! of no build of keeper's, and every key it makes is made up.
//!
//! - `stand_in make <data dir> <entry file>` protects a new data directory and
//!   writes the key of its password entry into the file.
//! - `stand_in keeperd <data dir> <entry file>` holds the line, says what it
//!   hears, and saves and closes at once when it is told to. SIGUSR1: a person
//!   unlocks, in a process of its own. SIGUSR2: lock by hand.
//! - `stand_in hand <data dir> <entry file>` is that process: the connection
//!   that was lent is its standard input.
//! - `stand_in root <data dir> <entry file>` says the root key itself, so that a
//!   test can look for it where it must not be.

#[cfg(target_os = "linux")]
fn main() {
    let code = linux::run();
    std::process::exit(code);
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use std::error::Error;
    use std::os::fd::{AsFd as _, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use keeper_key::{lend, Handing, Line, LineError, Lost, Reason, Seen, State};
    use keeper_paths::protection::{envelope_folder, latch_folder};
    use keeper_vault::{
        Dir, EntryKey, Folders, KeyName, PersonKey, Platform, Protection, RecoveryKey, Vault,
    };
    use tokio::process::Command;
    use tokio::signal::unix::{signal, SignalKind};

    type Done<T> = Result<T, Box<dyn Error>>;

    fn protection(data: &Path) -> Done<Protection<Dir, Dir>> {
        let folders = Folders {
            envelopes: Dir::open(&envelope_folder(data))?,
            latches: Dir::open(&latch_folder(data)?)?,
        };
        Ok(Protection::new(Platform::Linux, folders))
    }

    fn make(data: &Path, entry_file: &Path) -> Done<()> {
        use std::os::unix::fs::DirBuilderExt as _;
        for folder in [envelope_folder(data), latch_folder(data)?] {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(folder)?;
        }
        let (entry, recovery) = (EntryKey::generate()?, RecoveryKey::generate()?);
        protection(data)?.create(&entry, &recovery, false)?;
        std::fs::write(entry_file, entry.text().as_bytes())?;
        Ok(())
    }

    fn unlock(data: &Path, entry_file: &Path) -> Done<Vault> {
        let entry = EntryKey::read(&std::fs::read_to_string(entry_file)?)?;
        Ok(protection(data)?.unlock(&PersonKey::Entry(&entry))?.vault)
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn build() -> String {
        std::env::var("STAND_IN_BUILD")
            .unwrap_or_else(|_| option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned())
    }

    async fn hand(data: &Path, entry_file: &Path) -> Done<()> {
        let lent: OwnedFd = std::io::stdin().as_fd().try_clone_to_owned()?;
        let mut handing = Handing::over(UnixStream::from(lent), &build()).await?;
        let vault = unlock(data, entry_file)?;
        handing.give(vault.hand_over()).await?;
        Ok(())
    }

    /// The holder may be starting still, or anew after a full lock.
    async fn reach(socket: &Path) -> Result<Line, LineError> {
        let build = build();
        let mut tries = 0;
        loop {
            match Line::connect(socket, &build).await {
                Err(LineError::Io(_)) if tries < 20 => tries += 1,
                reached => return reached,
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn works(line: &Line, data: &Path, entry_file: &Path) -> Done<()> {
        let mut unlocks = signal(SignalKind::user_defined1())?;
        let mut locks = signal(SignalKind::user_defined2())?;
        let mut seen = line.seen();
        loop {
            let now = *seen.borrow_and_update();
            println!("heard {now:?}");
            match now {
                Seen::State(State::Open { .. }) => {
                    // The same key gives the same proof, and the proof no key.
                    let key = line.key(KeyName::Journal).await?.journal();
                    let proof = key.ok_or("no such key")?.mac(b"stand-in")?;
                    println!("proof {}", hex(&proof[..8]));
                }
                // Ahead of the limit there is time to come back.
                Seen::State(State::Closing { reason, .. }) if reason != Reason::Deadline => {
                    line.settled().await?;
                }
                Seen::State(State::Shutting { .. }) => {
                    println!("closed every store");
                    line.closed().await?;
                }
                _ => {}
            }
            tokio::select! {
                changed = seen.changed() => changed?,
                _ = unlocks.recv() => {
                    let lent = lend(&socket(data))?;
                    let output = Command::new(std::env::current_exe()?)
                        .arg("hand")
                        .args([data, entry_file])
                        .stdin(OwnedFd::from(lent))
                        .output()
                        .await?;
                    print!("{}", String::from_utf8_lossy(&output.stdout));
                    println!("unlocked: {}", output.status.success());
                }
                _ = locks.recv() => line.lock_by_hand().await?,
            }
        }
    }

    fn socket(data: &Path) -> PathBuf {
        data.join("wire/key.sock")
    }

    async fn keeperd(data: &Path, entry_file: &Path) -> Done<()> {
        println!("started");
        let line = reach(&socket(data)).await?;
        // From the first word on: a holder without a key says so and stays.
        let mut seen = line.seen();
        let ends = async {
            let mut had = false;
            loop {
                match *seen.borrow_and_update() {
                    Seen::Ended(lost) => return lost,
                    Seen::State(State::Locked) if had => return Lost::Locked,
                    Seen::State(State::Locked) => {}
                    Seen::State(_) => had = true,
                }
                if seen.changed().await.is_err() {
                    return Lost::Line;
                }
            }
        };
        tokio::select! {
            biased;
            lost = ends => println!("locked at once: {lost:?}"),
            worked = works(&line, data, entry_file) => worked?,
        }
        Ok(())
    }

    pub fn run() -> i32 {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let [what, data, entry_file] = args.as_slice() else {
            eprintln!("usage: stand_in make|keeperd|hand|root <data dir> <entry file>");
            return 2;
        };
        let (data, entry_file) = (Path::new(data), Path::new(entry_file));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let done = match (what.to_str(), runtime) {
            (Some("make"), _) => make(data, entry_file),
            (Some("root"), _) => unlock(data, entry_file)
                .map(|vault| println!("{}", hex(vault.hand_over().expose()))),
            (Some("keeperd"), Ok(runtime)) => runtime.block_on(keeperd(data, entry_file)),
            (Some("hand"), Ok(runtime)) => runtime.block_on(hand(data, entry_file)),
            _ => Err("nothing to do".into()),
        };
        match done {
            Ok(()) => 0,
            Err(error) => {
                println!("ended: {error}");
                1
            }
        }
    }
}
