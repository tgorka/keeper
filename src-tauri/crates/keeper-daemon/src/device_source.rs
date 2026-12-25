//! A recording device another program serves (`docs/device-source.md`).
//!
//! keeper speaks to no such device itself. Where a file on this computer names a
//! program for one ([`FILE`]), keeper starts it when the person asks and, while
//! they switched that on, once an interval; the program puts finished
//! recordings (D-66) into a drive's recordings folder, and keeper writes each
//! one's page. Without the file there is no such device, and nothing runs.
//!
//! - **One run at a time**, whoever asked.
//! - **Everything it knows is this computer's**: the file, the switch and the
//!   last run leave it with no drive and no server.
//! - **A page is written once.** One a person deleted is not made again.
//! - **A failure waits longer each time**, up to the interval itself
//!   ([`wait_ms`]): what is out of reach is not looked for without end.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use keeper_files_api::recording::{parse, OutsideRecording, Parsed, DOCUMENT, MAX_DOCUMENT};
use keeper_notes::frontmatter::{FieldValue, Frontmatter};
use keeper_notes::recording_note::{compose, SessionFacts};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::watch;
use ts_rs::TS;

/// The definition, in keeper's data directory.
pub const FILE: &str = "device-source.json";
/// keeper's own notes of it, and the folder the program keeps its state in.
const FOLDER: &str = "device-source";
const VERSION: u32 = 1;
/// The shortest interval a definition may ask for.
const LEAST_MINUTES: u32 = 15;
/// How long the first failure in a row waits.
const RETRY_MS: i64 = 15 * 60 * 1_000;
/// A program that says nothing for this long is stopped.
const SILENT: Duration = Duration::from_secs(15 * 60);
/// How long a program told to stop may take to put away what it has.
const STOPPING: Duration = Duration::from_secs(30);

/// What the file says. A key this keeper does not know refuses it: it may say
/// what must not be passed over.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    version: u32,
    /// What a person calls the device.
    name: String,
    /// The program, by its whole path.
    program: PathBuf,
    /// The file that tells the program which device: keeper hands the path on
    /// and never reads it.
    device: PathBuf,
    /// The drive's folder on this computer.
    drive: PathBuf,
    /// The recordings folder in it.
    recordings: String,
    /// The device's page in the drive, on whose node it is shown.
    page: String,
    /// `source` of the recordings it makes.
    source: String,
    every_minutes: u32,
    /// Whether a run may take recordings off the device. Without it a run only
    /// looks how much is there.
    #[serde(default)]
    take: bool,
}

impl Definition {
    /// `Ok(None)`: there is no such file. An error is a sentence for the person.
    fn read(data: &Path) -> Result<Option<Self>, String> {
        let bytes = match std::fs::read(data.join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                tracing::warn!(%error, "the device's definition was not read");
                return Err("Its definition on this computer cannot be read.".to_owned());
            }
        };
        let read: Self = serde_json::from_slice(&bytes).map_err(|error| {
            tracing::warn!(line = error.line(), "the device's definition is none");
            "Its definition on this computer is not one this keeper understands.".to_owned()
        })?;
        let plain = |path: &str| {
            !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
        };
        let sound = read.version == VERSION
            && read.program.is_absolute()
            && read.device.is_absolute()
            && read.drive.is_absolute()
            && plain(&read.recordings)
            && plain(&read.page)
            && !read.source.is_empty()
            && !read.name.is_empty()
            && read.every_minutes >= LEAST_MINUTES;
        if !sound {
            return Err("Its definition on this computer is not complete.".to_owned());
        }
        Ok(Some(read))
    }

    fn every_ms(&self) -> i64 {
        i64::from(self.every_minutes) * 60_000
    }

    fn into(&self) -> PathBuf {
        self.drive.join(&self.recordings)
    }
}

/// How the last run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DeviceRunEnd {
    /// It brought recordings, or there was nothing new.
    Done,
    /// It only looked: the definition lets it take nothing off the device.
    Looked,
    /// Some came and are kept; the rest comes next time.
    Partly,
    Failed,
}

/// The last run, for its row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceRunVm {
    #[ts(type = "number")]
    pub ended_ms: i64,
    pub end: DeviceRunEnd,
    pub recordings: u32,
    /// One sentence for the person.
    pub sentence: String,
}

/// What a run that is under way does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceProgressVm {
    pub words: String,
    /// 0 to 100, once it is known how much there is.
    pub percent: Option<u8>,
}

/// The device, for the map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceSourceVm {
    pub name: String,
    /// Its page's path in its drive.
    pub page: String,
    pub automatic: bool,
    pub every_minutes: u32,
    pub running: Option<DeviceProgressVm>,
    pub last: Option<DeviceRunVm>,
    /// When the next run by itself is due; `null` while automatic is off.
    #[ts(type = "number | null")]
    pub next_ms: Option<i64>,
    pub battery_pct: Option<u8>,
    #[ts(type = "number | null")]
    pub battery_ms: Option<i64>,
}

/// The device of this computer, if a file defines one, or why it cannot be shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceSourceAnswerVm {
    pub device: Option<DeviceSourceVm>,
    pub problem: Option<String>,
}

/// What keeper keeps of it between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    automatic: bool,
    last: Option<DeviceRunVm>,
    /// Failures in a row.
    failures: u32,
    battery: Option<(u8, i64)>,
    /// The recordings that have or had their page.
    paged: BTreeSet<String>,
}

/// How long after a run that left `failures` in a row the next one is due.
fn wait_ms(every_ms: i64, failures: u32) -> i64 {
    match failures {
        0 => every_ms,
        n => (RETRY_MS << (n - 1).min(10)).min(every_ms),
    }
}

impl Notes {
    fn next_ms(&self, every_ms: i64, now_ms: i64) -> Option<i64> {
        let due = match &self.last {
            _ if !self.automatic => return None,
            None => now_ms,
            Some(last) => last
                .ended_ms
                .saturating_add(wait_ms(every_ms, self.failures)),
        };
        // A clock that was set back must not hold it off for longer than a wait.
        Some(due.min(now_ms.saturating_add(every_ms)))
    }
}

/// One line of the program, as far as keeper reads it. Any other is passed over.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Line {
    Phase {
        phase: String,
    },
    Progress {
        bytes_done: u64,
        bytes_total: Option<u64>,
    },
    Look {
        device: Looked,
    },
    Done {
        outcome: String,
        #[serde(default)]
        battery_pct: Option<u8>,
        #[serde(default)]
        lost_overwritten: Option<u64>,
    },
    Failed {
        code: String,
        #[serde(default)]
        waiting: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Looked {
    #[serde(default)]
    battery_pct: Option<u8>,
    #[serde(default)]
    stored_minutes: Option<u64>,
}

/// Why nothing came, for a person; `waiting`: what came stands on this computer.
fn why(name: &str, code: &str, waiting: bool) -> String {
    let said = match code {
        "not_reachable" => {
            format!("{name} did not answer. It is out of reach, or another app is connected to it.")
        }
        "bluetooth" => "Bluetooth is off, or keeper may not use it.".to_owned(),
        "not_supported" => format!("This model or firmware of {name} is not known."),
        "disk_full" => format!("Too little free space here. Nothing was taken off {name}."),
        "storage_unwritable" => {
            format!("keeper cannot write here. Nothing was taken off {name}.")
        }
        "folder_missing" if waiting => {
            "The recordings are on this computer, but not in your drive yet.".to_owned()
        }
        "folder_missing" => {
            format!("The recordings folder is not there. Nothing was taken off {name}.")
        }
        "cancelled" => "It was stopped.".to_owned(),
        _ => format!("The connection to {name} failed."),
    };
    if waiting && code != "folder_missing" {
        format!("{said} What came is on this computer and goes to your drive next time.")
    } else {
        said
    }
}

fn phase_words(name: &str, phase: &str) -> String {
    match phase {
        "downloading" => format!("Copying from {name}"),
        "saving" | "finishing" => "Saving".to_owned(),
        _ => format!("Connecting to {name}"),
    }
}

/// The device of one data directory.
pub struct DeviceSource {
    data: PathBuf,
    held: Mutex<Notes>,
    running: Mutex<Option<DeviceProgressVm>>,
    /// Held by the run under way.
    one: Arc<tokio::sync::Mutex<()>>,
    changed: watch::Sender<u64>,
    quit: watch::Receiver<bool>,
    now: fn() -> i64,
}

fn lock<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

static HERE: OnceLock<Arc<DeviceSource>> = OnceLock::new();

/// The device of this process' data directory; `None` before [`follow`], and in
/// a process that does not hold the directory.
#[must_use]
pub fn here() -> Option<Arc<DeviceSource>> {
    HERE.get().cloned()
}

/// Hold the device of `data` and run it by itself while that is on, until
/// `quit`: the holder of the data directory calls this once.
pub async fn follow(data: PathBuf, quit: watch::Receiver<bool>) {
    let source = Arc::clone(HERE.get_or_init(|| DeviceSource::new(data, quit)));
    source.follow().await;
}

const NO_DEVICE: &str = "No device is set up on this computer.";

/// [`DeviceSource::read`] of this process' device, off the async workers.
pub async fn answer() -> DeviceSourceAnswerVm {
    let Some(source) = here() else {
        return DeviceSourceAnswerVm::default();
    };
    let read = tokio::task::spawn_blocking(move || source.read()).await;
    read.unwrap_or_default()
}

/// [`DeviceSource::sync_now`] of this process' device.
pub async fn sync_now() -> Option<String> {
    match here() {
        Some(source) => source.sync_now().await,
        None => Some(NO_DEVICE.to_owned()),
    }
}

/// [`DeviceSource::set_automatic`] of this process' device, off the async workers.
pub async fn set_automatic(on: bool) -> Option<String> {
    let Some(source) = here() else {
        return Some(NO_DEVICE.to_owned());
    };
    let kept = tokio::task::spawn_blocking(move || source.set_automatic(on)).await;
    kept.unwrap_or_else(|error| Some(error.to_string()))
}

impl DeviceSource {
    #[must_use]
    pub fn new(data: PathBuf, quit: watch::Receiver<bool>) -> Arc<Self> {
        let notes = std::fs::read(data.join(FOLDER).join("notes.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Arc::new(Self {
            data,
            held: Mutex::new(notes),
            running: Mutex::new(None),
            one: Arc::default(),
            changed: watch::Sender::new(0),
            quit,
            now: now_ms,
        })
    }

    fn tell(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Change what is kept, on disk first.
    fn keep(&self, change: impl FnOnce(&mut Notes)) -> std::io::Result<()> {
        let mut held = lock(&self.held);
        let mut notes = held.clone();
        change(&mut notes);
        if *held == notes {
            return Ok(());
        }
        let folder = self.data.join(FOLDER);
        private_folder(&folder)?;
        let part = folder.join("notes.part");
        let mut file = std::fs::File::create(&part)?;
        file.write_all(&serde_json::to_vec_pretty(&notes)?)?;
        file.sync_all()?;
        std::fs::rename(&part, folder.join("notes.json"))?;
        *held = notes;
        drop(held);
        self.tell();
        Ok(())
    }

    /// What the map shows. Blocking: it reads the definition.
    #[must_use]
    pub fn read(&self) -> DeviceSourceAnswerVm {
        let definition = match Definition::read(&self.data) {
            Ok(Some(definition)) => definition,
            Ok(None) => return DeviceSourceAnswerVm::default(),
            Err(problem) => {
                return DeviceSourceAnswerVm {
                    device: None,
                    problem: Some(problem),
                }
            }
        };
        let notes = lock(&self.held).clone();
        DeviceSourceAnswerVm {
            device: Some(DeviceSourceVm {
                next_ms: notes.next_ms(definition.every_ms(), (self.now)()),
                name: definition.name,
                page: definition.page,
                automatic: notes.automatic,
                every_minutes: definition.every_minutes,
                running: lock(&self.running).clone(),
                last: notes.last,
                battery_pct: notes.battery.map(|(pct, _)| pct),
                battery_ms: notes.battery.map(|(_, at)| at),
            }),
            problem: None,
        }
    }

    /// Switch the runs by itself on or off: why it was not, or `None`. Blocking.
    #[must_use]
    pub fn set_automatic(&self, on: bool) -> Option<String> {
        self.keep(|notes| {
            notes.automatic = on;
            // Switched on by somebody who looks at it: not after an old failure's wait.
            notes.failures = 0;
        })
        .err()
        .map(|error| {
            tracing::warn!(%error, "the device's switch was not kept");
            "keeper could not keep this on this computer.".to_owned()
        })
    }

    /// The person asks for a run now: why there is none, or `None` once it goes.
    #[must_use]
    pub async fn sync_now(self: &Arc<Self>) -> Option<String> {
        self.start(false).await.err()
    }

    /// Start a run, unless one goes: the task that ends with it.
    async fn start(
        self: &Arc<Self>,
        by_itself: bool,
    ) -> Result<tokio::task::JoinHandle<()>, String> {
        let data = self.data.clone();
        let definition = tokio::task::spawn_blocking(move || Definition::read(&data))
            .await
            .map_err(|_| "Its definition on this computer cannot be read.".to_owned())??
            .ok_or(NO_DEVICE)?;
        let Ok(turn) = Arc::clone(&self.one).try_lock_owned() else {
            return Err("It is syncing already.".to_owned());
        };
        if *self.quit.borrow() {
            return Err("keeper is closing.".to_owned());
        }
        self.show(Some(DeviceProgressVm {
            words: phase_words(&definition.name, ""),
            percent: None,
        }));
        let me = Arc::clone(self);
        Ok(tokio::spawn(async move {
            me.run(definition, by_itself).await;
            me.show(None);
            drop(turn);
        }))
    }

    fn show(&self, progress: Option<DeviceProgressVm>) {
        *lock(&self.running) = progress;
        self.tell();
    }

    async fn run(self: &Arc<Self>, definition: Definition, by_itself: bool) {
        let ended = self.program(&definition, by_itself).await;
        let me = Arc::clone(self);
        let kept = tokio::task::spawn_blocking(move || me.settle(&definition, ended)).await;
        if let Err(error) = kept {
            tracing::warn!(%error, "a device's run was not settled");
        }
    }

    /// Run the program to its end: the last word it said, and the battery.
    async fn program(&self, definition: &Definition, by_itself: bool) -> Line {
        let failed = |code: &str| Line::Failed {
            code: code.to_owned(),
            waiting: false,
        };
        let state = self.data.join(FOLDER).join("program");
        if let Err(error) = private_folder(&state) {
            tracing::warn!(%error, "the device program has no folder to keep its state in");
            return failed("storage_unwritable");
        }
        let mut command = tokio::process::Command::new(&definition.program);
        command
            .arg("sync")
            .arg("--state")
            .arg(state)
            .arg("--device")
            .arg(&definition.device)
            .arg("--into")
            .arg(definition.into())
            .args(by_itself.then_some("--auto"))
            .args(definition.take.then_some("--take"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(%error, "the device program did not start");
                return failed("internal");
            }
        };
        let Some(out) = child.stdout.take() else {
            return failed("internal");
        };
        let mut lines = BufReader::new(out).lines();
        let mut quit = self.quit.clone();
        let mut last = None;
        let mut stopping = false;
        loop {
            let limit = if stopping { STOPPING } else { SILENT };
            let line = tokio::select! {
                line = tokio::time::timeout(limit, lines.next_line()) => line,
                _ = quit.wait_for(|quit| *quit), if !stopping => {
                    stop(&child);
                    stopping = true;
                    continue;
                }
            };
            match line {
                Ok(Ok(Some(text))) => match serde_json::from_str(&text) {
                    Ok(line) => self.heard(&definition.name, line, &mut last),
                    Err(_) => tracing::debug!("a device program's line is none keeper reads"),
                },
                Ok(Ok(None) | Err(_)) => break,
                // Told to stop and silent still: it goes with `child`.
                Err(_) if stopping => return last.unwrap_or_else(|| failed("cancelled")),
                Err(_) => {
                    tracing::warn!("the device program said nothing for long; it is stopped");
                    stop(&child);
                    stopping = true;
                }
            }
        }
        // It closed its output, so it ends now; one that does not goes with `child`.
        let _ = tokio::time::timeout(STOPPING, child.wait()).await;
        last.unwrap_or_else(|| failed("internal"))
    }

    fn heard(&self, name: &str, line: Line, last: &mut Option<Line>) {
        let mut running = lock(&self.running);
        match line {
            Line::Phase { phase } => {
                let words = phase_words(name, &phase);
                *running = Some(DeviceProgressVm {
                    words,
                    percent: None,
                });
            }
            Line::Progress {
                bytes_done,
                bytes_total,
            } => {
                let of = bytes_total.filter(|total| *total > 0);
                let percent = of.map(|total| bytes_done.saturating_mul(100) / total);
                if let Some(running) = running.as_mut() {
                    running.percent = percent.and_then(|n| u8::try_from(n.min(100)).ok());
                }
            }
            Line::Other => return,
            ending => {
                *last = Some(ending);
                return;
            }
        }
        drop(running);
        self.tell();
    }

    /// Write the pages that are due and keep how the run ended. Blocking.
    fn settle(&self, definition: &Definition, ended: Line) {
        let now = (self.now)();
        // Whatever the program's last word was: it may have been stopped after it
        // handed a recording over.
        let (pages, paged) = {
            let before = lock(&self.held).paged.clone();
            pages(definition, before)
        };
        let recordings = u32::try_from(pages).unwrap_or(u32::MAX);
        let name = &definition.name;
        let (end, sentence, battery) = match ended {
            Line::Done {
                outcome,
                battery_pct,
                lost_overwritten,
            } => {
                let partly = outcome == "partial";
                let mut said = match (recordings, partly) {
                    (_, true) => format!(
                        "The connection to {name} was cut. What came is kept, and the rest comes next time."
                    ),
                    (0, false) => "Nothing new.".to_owned(),
                    (1, false) => "1 new recording.".to_owned(),
                    (n, false) => format!("{n} new recordings."),
                };
                if lost_overwritten.is_some_and(|lost| lost > 0) {
                    said.push_str(&format!(
                        " {name} was full before this and wrote over its oldest sound."
                    ));
                }
                let end = if partly {
                    DeviceRunEnd::Partly
                } else {
                    DeviceRunEnd::Done
                };
                (end, said, battery_pct)
            }
            Line::Look { device } => {
                let said = match device.stored_minutes {
                    Some(minutes) => format!(
                        "{name} holds about {minutes} minutes. It is set up here to be looked at only, so nothing was taken off it."
                    ),
                    None => format!("{name} answered. Nothing was taken off it."),
                };
                (DeviceRunEnd::Looked, said, device.battery_pct)
            }
            Line::Failed { code, waiting } => {
                (DeviceRunEnd::Failed, why(name, &code, waiting), None)
            }
            Line::Phase { .. } | Line::Progress { .. } | Line::Other => {
                (DeviceRunEnd::Failed, why(name, "", false), None)
            }
        };
        tracing::info!(?end, recordings, "a device's run ended");
        let kept = self.keep(|notes| {
            notes.failures = match end {
                DeviceRunEnd::Failed | DeviceRunEnd::Partly => notes.failures.saturating_add(1),
                DeviceRunEnd::Done | DeviceRunEnd::Looked => 0,
            };
            notes.last = Some(DeviceRunVm {
                ended_ms: now,
                end,
                recordings,
                sentence,
            });
            notes.battery = battery.map(|pct| (pct, now)).or(notes.battery);
            notes.paged = paged;
        });
        if let Err(error) = kept {
            tracing::warn!(%error, "how a device's run ended was not kept");
        }
    }

    async fn follow(self: Arc<Self>) {
        let mut quit = self.quit.clone();
        let mut changed = self.changed.subscribe();
        while !*quit.borrow() {
            changed.mark_unchanged();
            let me = Arc::clone(&self);
            let read = tokio::task::spawn_blocking(move || me.read()).await;
            let device = read.ok().and_then(|answer| answer.device);
            let next = device
                .filter(|device| device.running.is_none())
                .and_then(|device| device.next_ms);
            let turn = async {
                match next {
                    Some(at) => {
                        let left = u64::try_from(at - (self.now)()).unwrap_or(0);
                        tokio::time::sleep(Duration::from_millis(left)).await;
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = turn => {
                    if let Ok(run) = self.start(true).await {
                        let _ = run.await;
                    } else {
                        // Somebody else's run, or a definition that went meanwhile.
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                more = changed.changed() => if more.is_err() { return },
                _ = quit.changed() => {}
            }
        }
        // A run under way was told to stop; it is waited for, so that what it has is put away.
        let _ = self.one.lock().await;
    }
}

/// Ask the program to end as a person's stop does. Gone already is as good.
fn stop(child: &tokio::process::Child) {
    let pid = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw);
    if let Some(pid) = pid {
        if let Err(error) = rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
            tracing::debug!(%error, "the device program was not told to stop");
        }
    }
}

fn private_folder(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
}

/// Write the page of each of the source's recordings that never had one: how many
/// were written, and the recordings that have or had one now.
fn pages(definition: &Definition, mut paged: BTreeSet<String>) -> (usize, BTreeSet<String>) {
    let root = definition.into();
    let due: BTreeMap<String, (String, OutsideRecording)> = recordings(&root, &definition.source)
        .into_iter()
        .filter(|(_, recording)| !paged.contains(&recording.id()))
        .map(|(folder, recording)| (recording.id(), (folder, recording)))
        .collect();
    if due.is_empty() {
        return (0, paged);
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".md") {
            continue;
        }
        // Written before a stop that kept no note of it, or by hand.
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        let front = Frontmatter::parse(&text).0;
        if let Some(id) = front
            .as_string("session")
            .filter(|id| due.contains_key(*id))
        {
            paged.insert(id.to_owned());
        }
        names.push(name.to_lowercase());
    }
    let mut written = 0;
    for (id, (folder, recording)) in due {
        if paged.contains(&id) {
            continue;
        }
        let Some((base, text)) = page(definition, &folder, &recording) else {
            continue;
        };
        match put(&root, &base, &text, &mut names) {
            Ok(()) => {
                written += 1;
                paged.insert(id);
            }
            Err(error) => tracing::warn!(%error, "a recording's page was not written"),
        }
    }
    (written, paged)
}

/// The source's recordings below `root`, a year's folder deep, by their folder.
fn recordings(root: &Path, source: &str) -> Vec<(String, OutsideRecording)> {
    let folders = |dir: &Path| -> Vec<String> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect()
    };
    let mut found = Vec::new();
    for year in folders(root) {
        for name in folders(&root.join(&year)) {
            let folder = format!("{year}/{name}");
            let document = root.join(&folder).join(DOCUMENT);
            let fits = std::fs::symlink_metadata(&document)
                .is_ok_and(|there| there.is_file() && there.len() <= MAX_DOCUMENT);
            let Some(bytes) = fits.then(|| std::fs::read(&document).ok()).flatten() else {
                continue;
            };
            if let Parsed::Recording(recording) = parse(&bytes) {
                if recording.source == source {
                    found.push((folder, *recording));
                }
            }
        }
    }
    found
}

/// A recording's page: keeper's own ([`compose`]), with where it came from. Facts
/// alone, and no word of what was said: the page is read as its person's.
fn page(
    definition: &Definition,
    folder: &str,
    recording: &OutsideRecording,
) -> Option<(String, String)> {
    let at = chrono::DateTime::parse_from_rfc3339(&recording.recorded_at).ok()?;
    let within = format!("{}/{folder}", definition.recordings);
    let files = [
        format!("{within}/{}", recording.audio),
        format!("{within}/{DOCUMENT}"),
    ];
    let title = format!("{} {}", definition.name, at.format("%Y-%m-%d %H:%M"));
    let id = recording.id();
    let stub = compose(
        &SessionFacts {
            session_id: &id,
            title: Some(&title),
            started_at: Some(&recording.recorded_at),
            ended_at: Some(&recording.ended_at),
            started_ms: Some(recording.recorded_ms),
            ended_ms: i64::try_from(recording.duration_ms)
                .ok()
                .map(|ms| recording.recorded_ms.saturating_add(ms)),
            participants: None,
            tags: std::slice::from_ref(&recording.source),
            relative_folder: Some(&within),
            files: &[&files[0], &files[1]],
        },
        &[],
    );
    let mut from = vec![(
        "source".to_owned(),
        FieldValue::Str(recording.source.clone()),
    )];
    if let Some(device) = &recording.device {
        from.push(("device".to_owned(), FieldValue::Str(device.clone())));
    }
    let from = Frontmatter::serialise_new(&from);
    let from = from.strip_prefix("---\n")?.strip_suffix("---\n")?;
    let (before, after) = stub.contents.split_once("\nsession:")?;
    Some((
        format!(
            "{}-{}-{}",
            at.format("%Y-%m-%d"),
            recording.source,
            at.format("%H%M")
        ),
        format!("{before}\n{from}session:{after}"),
    ))
}

/// Write `text` whole as `<base>.md`, `<base>-2.md`, … in `root`, over nothing.
fn put(root: &Path, base: &str, text: &str, taken: &mut Vec<String>) -> std::io::Result<()> {
    let part = root.join(format!(".{base}.part"));
    let mut file = std::fs::File::create(&part)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    let mut n = 1;
    let done = loop {
        let name = if n == 1 {
            format!("{base}.md")
        } else {
            format!("{base}-{n}.md")
        };
        n += 1;
        if taken.contains(&name.to_lowercase()) {
            continue;
        }
        match std::fs::hard_link(&part, root.join(&name)) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                taken.push(name.to_lowercase());
            }
            Ok(()) => {
                taken.push(name.to_lowercase());
                break Ok(());
            }
            Err(error) => break Err(error),
        }
    };
    let gone = std::fs::remove_file(&part);
    done.and(gone)
}

#[cfg(test)]
#[path = "device_source_tests.rs"]
mod tests;
