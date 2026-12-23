//! Where the run may be, what it says, and the logs keeper writes meanwhile.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{EnvFilter, Layer as _};

/// The home `keeper-t3/probe/sandbox.sh` gives what runs in it, and its host's
/// name.
const HOME: &str = "/home/user";
const HOST: &str = "probe-host";

/// The sandbox, laid out.
pub struct World {
    /// The server's folder.
    pub server: PathBuf,
    /// keeper's programs, as the script built them.
    pub bin: PathBuf,
    /// Each person has a home in here.
    pub people: PathBuf,
    pub logs: PathBuf,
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

/// The log a person's keeper keeps by itself.
pub const KEEPER_LOG: &str = "keeper.log";
/// The same at keeper's most talkative.
pub const TRACE_LOG: &str = "keeper-trace.log";

impl World {
    /// The sandbox this process stands in, or why it must not run.
    pub fn enter() -> Result<Self, String> {
        if std::env::var("KEEPER_MESSAGES_E2E").as_deref() != Ok("sandbox") {
            return Err("scripts/messages-e2e.sh runs this, in its sandbox".to_owned());
        }
        if std::env::var("HOME").as_deref() != Ok(HOME)
            || listed("/proc/sys/kernel/hostname").trim() != HOST
        {
            return Err("this is not the sandbox's home".to_owned());
        }
        if !alone_on_the_network() {
            return Err("this network is not the sandbox's own".to_owned());
        }
        let home = Path::new(HOME);
        for own in ["server", "people", "logs", ".local", ".config"] {
            if home.join(own).exists() {
                return Err(format!(
                    "~/{own} is there already: a person's home, or an old run"
                ));
            }
        }
        let world = Self {
            server: home.join("server"),
            bin: home.join("bin"),
            people: home.join("people"),
            logs: home.join("logs"),
        };
        for made in [&world.server, &world.people, &world.logs] {
            std::fs::create_dir_all(made).map_err(|error| error.to_string())?;
        }
        world.keep_logs().map_err(|error| error.to_string())?;
        Ok(world)
    }

    /// Everybody's keeper is in this process, so its lines are in one log: at the
    /// level a person's keeper has, and at the most talkative.
    fn keep_logs(&self) -> std::io::Result<()> {
        let file = |name: &str| std::fs::File::create(self.logs.join(name));
        let written = |file: std::fs::File, filter: &str| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .with_filter(EnvFilter::new(filter))
                .boxed()
        };
        let own = keeper_logfile::default_filter("info");
        let logs = tracing_subscriber::registry().with(vec![
            written(file(KEEPER_LOG)?, &own),
            written(file(TRACE_LOG)?, &format!("{own},keeper_core=trace")),
        ]);
        tracing::subscriber::set_global_default(logs)
            .map_err(|error| std::io::Error::other(error.to_string()))
    }
}

/// Every regular file below `at`.
pub fn files(at: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => found.extend(files(&entry.path())),
            Ok(kind) if kind.is_file() => found.push(entry.path()),
            _ => {}
        }
    }
    found.sort();
    found
}

/// Where `words` stand, byte for byte, in the files below `at`.
pub fn found_in(at: &Path, words: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let all = if at.is_dir() {
        files(at)
    } else {
        vec![at.to_owned()]
    };
    for file in all {
        let held = std::fs::read(&file).unwrap_or_default();
        for word in words {
            if holds(&held, word) {
                found.push(format!("{word:?} in {}", file.display()));
            }
        }
    }
    found
}

fn holds(held: &[u8], word: &str) -> bool {
    let word = word.as_bytes();
    !word.is_empty() && held.windows(word.len()).any(|at| at == word)
}

/// What the run found, said as it goes: every line is also kept in the log.
pub struct Report {
    log: std::fs::File,
    at: PathBuf,
    steps: Vec<Step>,
    /// What is known not to hold yet, and did not.
    faults: Vec<String>,
    /// Whether a known fault ends the run like any other.
    strict: bool,
}

struct Step {
    name: String,
    begun: Instant,
    checks: u32,
    timings: Vec<(String, Duration)>,
}

fn ms(took: Duration) -> u64 {
    u64::try_from(took.as_millis()).unwrap_or(u64::MAX)
}

impl Report {
    pub fn new(world: &World, strict: bool) -> Self {
        let log = world.logs.join("messages-e2e.log");
        Self {
            log: std::fs::File::create(log).expect("the log"),
            at: world.logs.join("report.json"),
            steps: Vec::new(),
            faults: Vec::new(),
            strict,
        }
    }

    pub fn say(&mut self, line: &str) {
        println!("{line}");
        let _ = writeln!(self.log, "{line}");
    }

    pub fn step(&mut self, name: &str) {
        self.over();
        self.say(&format!("\n== {name}"));
        self.steps.push(Step {
            name: name.to_owned(),
            begun: Instant::now(),
            checks: 0,
            timings: Vec::new(),
        });
    }

    fn over(&mut self) {
        if let Some(step) = self.steps.last_mut() {
            let took = step.begun.elapsed();
            step.timings.push(("the whole step".to_owned(), took));
        }
    }

    /// `what` holds, or the run ends here and says what was `seen` instead.
    #[track_caller]
    pub fn holds(&mut self, what: &str, held: bool, seen: impl std::fmt::Debug) {
        assert!(held, "WRONG: {what}\n  seen: {seen:#?}");
        self.say(&format!("  ok  {what}"));
        if let Some(step) = self.steps.last_mut() {
            step.checks += 1;
        }
    }

    /// [`Self::holds`] for what is looked at many times: only a wrong one is said.
    #[track_caller]
    pub fn quietly(&mut self, what: &str, held: bool, seen: impl std::fmt::Debug) {
        assert!(held, "WRONG: {what}\n  seen: {seen:#?}");
    }

    /// `seen` is `wanted`, or the run ends here.
    #[track_caller]
    pub fn is<T: PartialEq<W> + std::fmt::Debug, W: std::fmt::Debug>(
        &mut self,
        what: &str,
        seen: T,
        wanted: W,
    ) {
        assert!(
            seen == wanted,
            "WRONG: {what}\n  seen:   {seen:#?}\n  wanted: {wanted:#?}"
        );
        self.holds(what, true, ());
    }

    /// `what` should hold and is known not to, until `until` is done: the run goes on
    /// and says so, with what was `seen`, here and at its end. A strict run ends here.
    #[track_caller]
    pub fn should_hold(&mut self, what: &str, until: &str, held: bool, seen: impl std::fmt::Debug) {
        if held {
            self.say(&format!("  ok  {what} (known not to: that can go)"));
            return;
        }
        assert!(
            !self.strict,
            "WRONG, until {until}: {what}\n  seen: {seen:#?}"
        );
        self.say(&format!(
            "  !!  KNOWN FAULT, until {until}: not so: {what}\n{seen:#?}"
        ));
        self.faults.push(format!("{what} (until {until})"));
    }

    /// `what` took this long.
    pub fn took(&mut self, what: &str, took: Duration) {
        self.say(&format!("  ..  {what}: {} ms", took.as_millis()));
        if let Some(step) = self.steps.last_mut() {
            step.timings.push((what.to_owned(), took));
        }
    }

    /// The whole of it in `report.json`, beside the log.
    pub fn end(&mut self) {
        self.over();
        self.say("\n== all steps passed");
        for fault in self.faults.clone() {
            self.say(&format!("  but a known fault: {fault}"));
        }
        let steps: Vec<Value> = self
            .steps
            .iter()
            .map(|step| {
                let timings = step.timings.iter();
                let timings: Vec<Value> = timings
                    .map(|(what, took)| json!({"what": what, "ms": ms(*took)}))
                    .collect();
                json!({"step": step.name, "checks": step.checks, "timings": timings})
            })
            .collect();
        let lines: Vec<String> = steps
            .iter()
            .map(|step| {
                let whole = step["timings"].as_array().and_then(|all| all.last());
                let whole = whole.map_or(&Value::Null, |whole| &whole["ms"]);
                format!(
                    "  {:>6} ms  {:>3} checks  {}",
                    whole, step["checks"], step["step"]
                )
            })
            .collect();
        for line in lines {
            self.say(&line);
        }
        let text =
            serde_json::to_string_pretty(&json!({ "steps": steps, "known_faults": self.faults }))
                .expect("json");
        std::fs::write(&self.at, text).expect("the report");
    }
}

/// How long something is waited for that another machine would bring in a second:
/// this one may be building something else.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// What `look` finds, and how long it took. When it finds nothing in time the run
/// ends and says what there was instead, as `else_seen` tells it.
#[track_caller]
pub fn until<T>(
    what: &str,
    mut look: impl FnMut() -> Option<T>,
    else_seen: impl FnOnce() -> String,
) -> (T, Duration) {
    let from = Instant::now();
    loop {
        if let Some(found) = look() {
            return (found, from.elapsed());
        }
        if from.elapsed() > PATIENCE {
            panic!("NEVER: {what}\n  seen: {}", else_seen());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
