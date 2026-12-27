//! Stands in for keeperd where the keeper of the key is tried on a machine with
//! systemd (`nix/tests/key-keeper.nix`): the main process of a unit named
//! `keeperd.service`, and the program that asks a person for the key. It is part
//! of no build of keeper's, and every key it makes is made up.
//!
//! - `stand_in make <data dir> <entry file>` protects a new data directory and
//!   writes the key of its password entry into the file.
//! - `stand_in make-folder <data dir> <entry file> <mount> <cipher>` initializes
//!   a synthetic `gocryptfs` folder, prepares its bare mount point (`.keeper-closed`
//!   + mode `0000`), runs `pair::begin`, and writes `protection/folder.json`.
//! - `stand_in keeperd <data dir> <entry file>` holds the line, says what it
//!   hears, and saves and closes at once when it is told to. SIGUSR1: a person
//!   unlocks, in a process of its own. SIGUSR2: lock by hand. SIGHUP: flush
//!   ciphertext path written in `<data dir>/stand-in-flush`.
//! - `stand_in hand <data dir> <entry file>` is that process: the connection
//!   that was lent is its standard input.
//! - `stand_in root <data dir> <entry file>` says the root key itself, so that a
//!   test can look for it where it must not be.
//! - `stand_in folder-pass <data dir> <entry file>` prints the folder password
//!   line (base64url) so the `INV-3` disk/memory scan can search for it too.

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
    use std::os::unix::fs::DirBuilderExt as _;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::Duration;

    use keeper_key::{
        lend, prepare_bare_folder, FolderConfig, Handing, Line, LineError, Lost, Reason, Seen,
        State,
    };
    use keeper_paths::protection::{
        envelope_folder, hidden_dir, latch_folder, PAIR_MARKER, PAIR_SEALED,
    };
    use keeper_vault::pair::{self, PairPlace};
    use keeper_vault::{
        Dir, EntryKey, FileName, FolderId, Folders, KeyName, PersonKey, Platform, Protection,
        Purpose, Random as _, RecoveryKey, SealedFiles, SystemRandom, Vault,
    };
    use tokio::io::AsyncWriteExt as _;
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
        for folder in [envelope_folder(data), latch_folder(data)?] {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(folder)?;
        }
        let (entry, recovery) = (EntryKey::generate()?, RecoveryKey::generate()?);
        protection(data)?.create(&entry, &recovery, false)?;
        std::fs::write(entry_file, entry.text().as_bytes())?;
        Ok(())
    }

    /// Initializes a synthetic `gocryptfs` ciphertext directory, prepares the
    /// bare mount point (`.keeper-closed` + `0000`), runs `pair::begin` to
    /// write `D = Sealed(1)` and `F = 1`, and writes `protection/folder.json`.
    async fn make_folder(
        data: &Path,
        entry_file: &Path,
        mount_point: &Path,
        cipher_dir: &Path,
    ) -> Done<()> {
        let vault = unlock(data, entry_file)?;
        let mut id = [0u8; 16];
        SystemRandom.fill(&mut id)?;
        let folder_id = FolderId(id);
        let password = vault.folder_password(folder_id)?;
        let pair_key = vault.pair_key(folder_id)?;

        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(cipher_dir)?;

        // Initialize ciphertext dir with `gocryptfs -init -q -scryptn 10`.
        // Sending two lines in one write works whether gocryptfs reads once or twice.
        let mut init = Command::new("gocryptfs")
            .args(["-init", "-q", "-scryptn", "10"])
            .arg(cipher_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        {
            let mut stdin = init.stdin.take().ok_or("no stdin")?;
            let line = password.line();
            let mut both = zeroize::Zeroizing::new(String::with_capacity(line.len() * 2));
            both.push_str(&line);
            both.push_str(&line);
            stdin.write_all(both.as_bytes()).await?;
            stdin.flush().await?;
        }
        let init_out = init.wait_with_output().await?;
        if !init_out.status.success() {
            return Err(format!(
                "gocryptfs -init failed: {}",
                String::from_utf8_lossy(&init_out.stderr)
            )
            .into());
        }

        // Mount into a temporary directory to create `.keeper-internal/pair` via `pair::begin`.
        // Use Stdio::null() for stdout/stderr so the backgrounded gocryptfs daemon
        // does not hold a pipe open across `wait()`.
        let staging = tempfile::tempdir()?;
        let mut mount = Command::new("gocryptfs")
            .args(["-q", "-nosyslog"])
            .arg(cipher_dir)
            .arg(staging.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        {
            let mut stdin = mount.stdin.take().ok_or("no stdin")?;
            let line = password.line();
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
        }
        let mount_status = mount.wait().await?;
        if !mount_status.success() {
            return Err(format!("gocryptfs temp mount failed: {mount_status}").into());
        }

        let init_pair = (|| -> Done<()> {
            let internal = hidden_dir(staging.path());
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true).mode(0o700).create(&internal)?;
            let env_dir = Dir::open(&envelope_folder(data))?;
            let mut sealed = SealedFiles::new(env_dir);
            let marker_dir = Dir::open(&internal)?;
            let pair_file = FileName::new(PAIR_SEALED)?;
            let found_dir = pair_key.find_directory(&sealed, pair_file);
            let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
            let steps = pair::begin(&pair_key, &found_dir, &found_marker, None)?;
            pair_key.carry_out(
                steps,
                PairPlace {
                    files: &mut sealed,
                    file: pair_file,
                    closed: &marker_dir,
                    marker: PAIR_MARKER,
                },
                None,
            )?;
            Ok(())
        })();

        let umount = Command::new("fusermount3")
            .args(["-u", "--"])
            .arg(staging.path())
            .status()
            .await?;
        init_pair?;
        if !umount.success() {
            return Err("fusermount3 -u failed on temp mount".into());
        }

        prepare_bare_folder(mount_point)?;
        let cfg = FolderConfig {
            version: 1,
            mount_point: mount_point.to_path_buf(),
            cipher_dir: cipher_dir.to_path_buf(),
        };
        cfg.write(data)?;
        Ok(())
    }

    fn folder_pass(data: &Path, entry_file: &Path) -> Done<()> {
        let vault = unlock(data, entry_file)?;
        let env_dir = Dir::open(&envelope_folder(data))?;
        let sealed = SealedFiles::new(env_dir);
        let pair_file = FileName::new(PAIR_SEALED)?;
        let key = vault.sealing_key(Purpose::Pair)?;
        let dir = pair::find_directory(&key, &sealed, pair_file)
            .half()
            .copied()
            .ok_or("no pair.kseal")?;
        let pass = vault.folder_password(dir.folder())?;
        print!("{}", pass.line().as_str());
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
        let mut flushes = signal(SignalKind::hangup())?;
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
                    if let Ok(orphans) = line.unclean_orphans().await {
                        println!("orphans: {}", orphans.join(","));
                    }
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
                _ = flushes.recv() => {
                    let req = data.join("stand-in-flush");
                    if let Ok(rel) = std::fs::read_to_string(&req) {
                        let rel = rel.trim();
                        match line.flush_ciphertext(rel).await {
                            Ok(()) => println!("flushed {rel}: ok"),
                            Err(err) => println!("flushed {rel}: err {err}"),
                        }
                    }
                }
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
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let done = match (
            args.first().and_then(|s| s.to_str()),
            args.as_slice(),
            runtime,
        ) {
            (Some("make"), [_, data, entry_file], _) => {
                make(Path::new(data), Path::new(entry_file))
            }
            (Some("make-folder"), [_, data, entry_file, mount, cipher], Ok(runtime)) => runtime
                .block_on(make_folder(
                    Path::new(data),
                    Path::new(entry_file),
                    Path::new(mount),
                    Path::new(cipher),
                )),
            (Some("root"), [_, data, entry_file], _) => {
                unlock(Path::new(data), Path::new(entry_file))
                    .map(|vault| println!("{}", hex(vault.hand_over().expose())))
            }
            (Some("folder-pass"), [_, data, entry_file], _) => {
                folder_pass(Path::new(data), Path::new(entry_file))
            }
            (Some("keeperd"), [_, data, entry_file], Ok(runtime)) => {
                runtime.block_on(keeperd(Path::new(data), Path::new(entry_file)))
            }
            (Some("hand"), [_, data, entry_file], Ok(runtime)) => {
                runtime.block_on(hand(Path::new(data), Path::new(entry_file)))
            }
            _ => {
                eprintln!(
                    "usage: stand_in make|make-folder|keeperd|hand|root|folder-pass <args...>"
                );
                return 2;
            }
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
