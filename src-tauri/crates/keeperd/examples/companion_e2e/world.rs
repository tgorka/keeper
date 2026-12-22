//! Where the run may be, what it may touch, and what it says.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// The port the person's own T3 Code listens on: never used here.
const PERSONS_PORT: u16 = 3773;
/// The home `probe/sandbox.sh` gives what runs in it, and its host's name.
const HOME: &str = "/home/user";
const HOST: &str = "probe-host";

/// The sandbox, laid out.
pub struct World {
    pub home: PathBuf,
    /// T3's own home: never `~/.t3`.
    pub t3_home: PathBuf,
    /// The folder of the project conversations are begun in.
    pub project: PathBuf,
    /// The drive's folder.
    pub drive: PathBuf,
    /// keeper's data directory, where `keeperd --service` puts it by itself.
    pub data: PathBuf,
    /// keeper's secret store: a debug build's file.
    pub secrets: PathBuf,
    pub logs: PathBuf,
    pub t3: PathBuf,
    pub t3_port: u16,
    pub bin: PathBuf,
}

fn listed(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Whether this process has a loopback of its own and nothing listens on it:
/// told from the kernel's lists, so nothing is ever connected to.
fn alone_on_the_network() -> bool {
    let links = listed("/proc/net/dev");
    let mut names = links
        .lines()
        .skip(2)
        .filter_map(|line| line.split(':').next());
    let listens = |table: &str| {
        listed(table)
            .lines()
            .skip(1)
            .any(|row| row.split_whitespace().nth(3) == Some("0A"))
    };
    names.all(|name| name.trim() == "lo") && !listens("/proc/net/tcp") && !listens("/proc/net/tcp6")
}

impl World {
    /// The sandbox this process stands in, or why it must not run.
    pub fn enter(t3: &Path, t3_port: u16) -> Result<Self, String> {
        if std::env::var("KEEPER_COMPANION_E2E").as_deref() != Ok("sandbox") {
            return Err("scripts/companion-e2e.sh runs this, in its sandbox".to_owned());
        }
        if std::env::var("HOME").as_deref() != Ok(HOME)
            || listed("/proc/sys/kernel/hostname").trim() != HOST
        {
            return Err("this is not the sandbox's home".to_owned());
        }
        if !alone_on_the_network() {
            return Err("this network is not the sandbox's own".to_owned());
        }
        if t3_port == PERSONS_PORT {
            return Err(format!("port {PERSONS_PORT} is the person's own server's"));
        }
        let home = PathBuf::from(HOME);
        for own in [".t3", "keeper", ".local"] {
            if home.join(own).exists() {
                return Err(format!(
                    "~/{own} is there already: a person's home, or an old run"
                ));
            }
        }
        let world = Self {
            t3_home: home.join("t3-home"),
            project: home.join("work/harbor"),
            drive: home.join("drives/files"),
            data: home.join(".local/share/dev.tgorka.keeper"),
            secrets: home.join("secrets.json"),
            logs: home.join("logs"),
            bin: home.join("bin"),
            t3: t3.to_owned(),
            t3_port,
            home,
        };
        for made in [
            &world.t3_home,
            &world.project,
            &world.drive,
            &world.logs,
            &world.data,
        ] {
            std::fs::create_dir_all(made).map_err(|error| error.to_string())?;
            private(made);
        }
        Ok(world)
    }

    /// `program` with nothing of this process's environment but who and where
    /// the sandbox's person is, and `path` as its `PATH`.
    pub fn command(&self, program: &Path, path: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("USER", "user")
            .env("LOGNAME", "user")
            .env("LANG", "C.UTF-8")
            .env("PATH", path)
            .current_dir(&self.home);
        command
    }

    /// Every regular file below `at`.
    pub fn files(at: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let Ok(entries) = std::fs::read_dir(at) else {
            return found;
        };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => found.extend(Self::files(&entry.path())),
                Ok(kind) if kind.is_file() => found.push(entry.path()),
                _ => {}
            }
        }
        found.sort();
        found
    }
}

/// Only its owner may enter `folder`, and nobody else may change what is in it.
pub fn private(folder: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
}

/// What the run found, said as it goes: every line is also kept in the log.
pub struct Report {
    log: std::fs::File,
    steps: Vec<Step>,
}

struct Step {
    name: String,
    checks: u32,
    timings: Vec<(String, Duration)>,
}

impl Report {
    pub fn new(world: &World) -> Self {
        Self {
            log: std::fs::File::create(world.logs.join("companion-e2e.log")).expect("the log"),
            steps: Vec::new(),
        }
    }

    pub fn say(&mut self, line: &str) {
        println!("{line}");
        let _ = writeln!(self.log, "{line}");
    }

    pub fn step(&mut self, name: &str) {
        self.say(&format!("\n== {name}"));
        self.steps.push(Step {
            name: name.to_owned(),
            checks: 0,
            timings: Vec::new(),
        });
    }

    /// `what` holds, or the run ends here.
    #[track_caller]
    pub fn holds(&mut self, what: &str, held: bool) {
        assert!(held, "WRONG: {what}");
        self.say(&format!("  ok  {what}"));
        if let Some(step) = self.steps.last_mut() {
            step.checks += 1;
        }
    }

    /// `what` took `took`, which may be `most`.
    #[track_caller]
    pub fn took(&mut self, what: &str, took: Duration, most: Duration) {
        assert!(took <= most, "SLOW: {what}: {took:?}, not within {most:?}");
        self.say(&format!("  ok  {what} ({} ms)", took.as_millis()));
        if let Some(step) = self.steps.last_mut() {
            step.checks += 1;
            step.timings.push((what.to_owned(), took));
        }
    }

    /// The table, and `report.json` beside the log.
    pub fn end(&mut self, world: &World) {
        self.say("\n== all steps passed");
        let steps: Vec<Value> = self
            .steps
            .iter()
            .map(|step| {
                let timings: Vec<Value> = step
                    .timings
                    .iter()
                    .map(|(what, took)| {
                        json!({"what": what, "ms": u64::try_from(took.as_millis()).unwrap_or(u64::MAX)})
                    })
                    .collect();
                json!({"step": step.name, "checks": step.checks, "timings": timings})
            })
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "steps": steps })).expect("json");
        std::fs::write(world.logs.join("report.json"), text).expect("the report");
    }
}

/// What `look` finds within `within`, and how long it took; `None` when it
/// finds nothing.
pub fn within<T>(within: Duration, mut look: impl FnMut() -> Option<T>) -> Option<(T, Duration)> {
    let from = Instant::now();
    loop {
        if let Some(found) = look() {
            return Some((found, from.elapsed()));
        }
        if from.elapsed() > within {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
