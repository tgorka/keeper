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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use keeper_files_api::recording::{parse, OutsideRecording, Parsed, DOCUMENT, MAX_DOCUMENT};
use keeper_notes::frontmatter::{FieldValue, Frontmatter};
use keeper_notes::recording_note::{compose, SessionFacts, SESSION_KEY};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::sync::watch;
use ts_rs::TS;

/// The definition, in keeper's data directory.
pub const FILE: &str = "device-source.json";
/// keeper's own notes of it, and the folder the program keeps its state in.
const FOLDER: &str = "device-source";
const NOTES: &str = "notes.json";
const VERSION: u32 = 1;
/// The shortest interval a definition may ask for.
const LEAST_MINUTES: u32 = 15;
/// How long the first failure in a row waits.
const RETRY_MS: i64 = 15 * 60 * 1_000;
/// A program that says nothing for this long is stopped.
const SILENT: Duration = Duration::from_secs(15 * 60);
/// How long a program told to stop may take to put away what it has: within what
/// `keeperd`'s own stop waits for its tasks.
const STOPPING: Duration = Duration::from_secs(8);
/// How often the clock and the definition are looked at while runs go by
/// themselves. A sleeping computer stops a longer timer with it.
const LOOK: Duration = Duration::from_secs(60);
/// The most a run may say in all: hours of progress are far less.
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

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

/// A word that may stand in a file's name.
fn is_plain(word: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    !word.is_empty() && word.bytes().all(plain)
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
            && is_plain(&read.source)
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

impl DeviceRunVm {
    /// It took something off the device, or could have.
    fn fetched(&self) -> bool {
        matches!(self.end, DeviceRunEnd::Done | DeviceRunEnd::Partly)
    }
}

/// What a run that is under way does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceProgressVm {
    pub words: String,
    /// 0 to 100, once it is known how much there is.
    pub percent: Option<u8>,
    /// Whether the device is connected now; `null` where the program does not say so.
    pub connected: Option<bool>,
}

/// What the device said of itself when it was connected last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct DeviceSaidVm {
    #[ts(type = "number")]
    pub at_ms: i64,
    /// Seconds of sound on it that are not here, as the run left it.
    #[ts(type = "number | null")]
    pub waiting_seconds: Option<u64>,
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub hardware: Option<String>,
    pub charging: Option<bool>,
    /// How strong it was heard before it was connected, in dBm.
    pub signal_dbm: Option<i32>,
}

/// What a warning is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DeviceWarningKind {
    /// Sound the device let go of that never arrived here. It stands until the person has seen it.
    Missing,
    /// Sound the device wrote over because its memory was full. It stands as long.
    Overwritten,
    /// Sound a run asked for that did not arrive. It stands until a run finds out what became of it.
    Outstanding,
    /// The last run could not end the connection, and a device that is held may store nothing.
    Connected,
    /// Its memory is nearly full, or may be by now. It stands until a run made room.
    Filling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceWarningVm {
    pub kind: DeviceWarningKind,
    /// When the run ended that told of it.
    #[ts(type = "number")]
    pub at_ms: i64,
    /// For the person, in two short sentences: a row has one line for each.
    pub sentence: String,
}

/// How much more sound fits on the device about now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceRoomVm {
    #[ts(type = "number")]
    pub free_seconds: u64,
    #[ts(type = "number")]
    pub capacity_seconds: u64,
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
    /// Whether a run may take recordings off it; else a run only looks.
    pub take: bool,
    pub running: Option<DeviceProgressVm>,
    pub last: Option<DeviceRunVm>,
    /// The last run that took something off it, or could have.
    pub fetched: Option<DeviceRunVm>,
    /// `null` until it was connected once.
    pub said: Option<DeviceSaidVm>,
    /// When the next run by itself is due; `null` while automatic is off.
    #[ts(type = "number | null")]
    pub next_ms: Option<i64>,
    pub battery_pct: Option<u8>,
    #[ts(type = "number | null")]
    pub battery_ms: Option<i64>,
    pub warnings: Vec<DeviceWarningVm>,
    /// `null` until a program said it.
    pub room: Option<DeviceRoomVm>,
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
    fetched: Option<DeviceRunVm>,
    said: Option<DeviceSaidVm>,
    /// Failures in a row.
    failures: u32,
    battery: Option<(u8, i64)>,
    /// Seconds of sound that did not arrive since the person last saw it, and when a run last told so.
    missing: Option<(u64, i64)>,
    /// The same of sound the device wrote over.
    overwritten: Option<(u64, i64)>,
    /// Seconds the last run that asked for them did not get, and since when some are.
    outstanding: Option<(u64, i64)>,
    /// Since when runs end without the connection.
    connected: Option<i64>,
    room: Option<Room>,
    /// The recordings that have or had their page.
    paged: BTreeSet<String>,
    /// They stood here and could not be read: whose page a person deleted is not
    /// known any more.
    #[serde(skip)]
    unsure: bool,
}

const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;
/// How much sound a day brings until runs have shown it, and for how many days that counts.
const PER_DAY: u64 = 6 * HOUR;
const LEARNT_OVER: u64 = 3 * DAY;
/// Days in a drawer show nothing of a day it is worn.
const LEAST_PER_DAY: u64 = 3 * HOUR;
/// With less than this left, or a quarter of a small memory, the person is told.
const LOW_ROOM: u64 = 6 * HOUR;

/// The device's memory as the last run that asked left it, and how fast it fills. Nobody can ask a
/// device that is away, and that is when it fills: so what is left now is reckoned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Room {
    free: u64,
    capacity: u64,
    at_ms: i64,
    /// Seconds of sound a day.
    per_day: u64,
    /// Since when it is low, and full, where the last run found it so: one warning for all of it.
    #[serde(default)]
    low_ms: Option<i64>,
    #[serde(default)]
    full_ms: Option<i64>,
}

impl Room {
    /// After a run that found what `told` says. `gone`: seconds of sound that were on the device since
    /// the run before and are not any more, lost or written over.
    fn after(before: Option<Self>, told: &Told, gone: u64, now_ms: i64) -> Option<Self> {
        let (stored, free) = (told.stored_seconds?, told.free_seconds?);
        let capacity = told.capacity_seconds.filter(|capacity| *capacity > 0)?;
        let per_day = before.map_or(PER_DAY, |before| {
            let left = before.capacity.saturating_sub(before.free);
            let new = stored.saturating_add(gone).saturating_sub(left);
            let past = before.past(now_ms);
            // The days before weigh as much as `LEARNT_OVER`: one loud hour is no loud day.
            let learnt = u128::from(before.per_day) * u128::from(LEARNT_OVER / DAY);
            let sum = (learnt + u128::from(new)) * u128::from(DAY);
            u64::try_from(sum / u128::from(LEARNT_OVER + past)).unwrap_or(u64::MAX)
        });
        let mut room = Self {
            free: free.min(capacity),
            capacity,
            at_ms: now_ms,
            per_day: per_day.clamp(LEAST_PER_DAY, DAY),
            low_ms: None,
            full_ms: None,
        };
        let since = |of: fn(&Self) -> i64| {
            let was = before.map(|before| of(&before));
            Some(was.filter(|was| *was <= now_ms).unwrap_or(now_ms))
        };
        // Once it was said, a little room more or less is no other warning.
        let told = before.is_some_and(|before| before.is_low(now_ms));
        if room.free < room.low() || (told && room.free < room.low().saturating_mul(2)) {
            room.low_ms = since(Self::low_at);
        }
        if room.free == 0 {
            room.full_ms = since(Self::full_at);
        }
        Some(room)
    }

    /// Seconds since then; a clock that was set back makes none.
    fn past(&self, now_ms: i64) -> u64 {
        u64::try_from(now_ms.saturating_sub(self.at_ms) / 1_000).unwrap_or(0)
    }

    fn left(&self, now_ms: i64) -> u64 {
        let new = u128::from(self.past(now_ms)) * u128::from(self.per_day) / u128::from(DAY);
        self.free
            .saturating_sub(u64::try_from(new).unwrap_or(u64::MAX))
    }

    /// When only `left` seconds are free, as it fills by `per_day`.
    fn reaches(&self, left: u64, per_day: u64) -> i64 {
        let takes = u128::from(self.free.saturating_sub(left)) * u128::from(DAY) * 1_000
            / u128::from(per_day.max(1));
        self.at_ms
            .saturating_add(i64::try_from(takes).unwrap_or(i64::MAX))
    }

    fn low(&self) -> u64 {
        LOW_ROOM.min(self.capacity / 4)
    }

    /// When the person is told: as if the days were half as loud again as those before.
    fn low_at(&self) -> i64 {
        self.low_ms
            .unwrap_or_else(|| self.reaches(self.low(), self.per_day.saturating_mul(3) / 2))
    }

    fn full_at(&self) -> i64 {
        self.full_ms
            .unwrap_or_else(|| self.reaches(0, self.per_day))
    }

    /// What a run found stands, also where the clock was set back since.
    fn is_low(&self, now_ms: i64) -> bool {
        self.low_ms.is_some() || now_ms >= self.low_at()
    }

    fn is_full(&self, now_ms: i64) -> bool {
        self.full_ms.is_some() || now_ms >= self.full_at()
    }
}

impl Notes {
    fn read(data: &Path) -> Self {
        let read = match std::fs::read(data.join(FOLDER).join(NOTES)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::from),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        };
        let mut notes = read.unwrap_or_else(|error| {
            tracing::warn!(%error, "what was kept of the device was not read");
            Self {
                unsure: true,
                ..Self::default()
            }
        });
        // Notes from before it was kept apart have it as their last run alone.
        if notes.fetched.is_none() {
            notes.fetched = notes.last.clone().filter(DeviceRunVm::fetched);
        }
        notes
    }

    fn write(&self, data: &Path) -> std::io::Result<()> {
        let folder = data.join(FOLDER);
        private_folder(&folder)?;
        let part = folder.join("notes.part");
        let mut file = std::fs::File::create(&part)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        std::fs::rename(&part, folder.join(NOTES))
    }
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

/// A value of a program's, `None` where it is not of its kind: the rest of its line, whether anything
/// came, still counts.
fn lenient<'de, D, T>(value: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(value)?;
    Ok(serde_json::from_value(value).ok())
}

/// [`lenient`] for a count: some programs write a whole number as `2400.0`.
fn whole<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<u64>, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    let float = || value.as_f64().filter(|n| n.fract() == 0.0);
    Ok(value
        .as_u64()
        .or_else(|| format!("{:.0}", float()?).parse().ok()))
}

/// [`whole`], where nothing said is none.
fn whole_or_none<'de, D: serde::Deserializer<'de>>(value: D) -> Result<u64, D::Error> {
    Ok(whole(value)?.unwrap_or(0))
}

/// What a program says of the device's memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Told {
    #[serde(deserialize_with = "whole")]
    stored_seconds: Option<u64>,
    #[serde(deserialize_with = "whole")]
    free_seconds: Option<u64>,
    #[serde(deserialize_with = "whole")]
    capacity_seconds: Option<u64>,
}

/// What a program says of the device itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Itself {
    #[serde(deserialize_with = "lenient")]
    model: Option<String>,
    #[serde(deserialize_with = "lenient")]
    firmware: Option<String>,
    #[serde(deserialize_with = "lenient")]
    hardware: Option<String>,
    #[serde(deserialize_with = "lenient")]
    charging: Option<bool>,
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
        #[serde(default, deserialize_with = "whole")]
        seconds_done: Option<u64>,
        #[serde(default, deserialize_with = "whole")]
        seconds_total: Option<u64>,
    },
    /// One recording was handed over.
    Recording {},
    Look {
        device: Looked,
        #[serde(default, deserialize_with = "lenient")]
        signal_dbm: Option<i32>,
        #[serde(default, deserialize_with = "lenient")]
        still_connected: Option<bool>,
    },
    Done {
        outcome: String,
        #[serde(default, deserialize_with = "lenient")]
        battery_pct: Option<u8>,
        #[serde(default, deserialize_with = "whole")]
        lost_overwritten: Option<u64>,
        #[serde(default, deserialize_with = "whole_or_none")]
        lost_seconds: u64,
        #[serde(default, deserialize_with = "whole_or_none")]
        overwritten_seconds: u64,
        #[serde(default, deserialize_with = "whole")]
        not_arrived_seconds: Option<u64>,
        #[serde(default, deserialize_with = "lenient")]
        still_connected: Option<bool>,
        #[serde(default, deserialize_with = "lenient")]
        signal_dbm: Option<i32>,
        #[serde(flatten)]
        memory: Told,
        #[serde(flatten)]
        itself: Itself,
    },
    Failed {
        code: String,
        #[serde(default)]
        waiting: bool,
        #[serde(default, deserialize_with = "whole_or_none")]
        lost_seconds: u64,
        #[serde(default, deserialize_with = "whole_or_none")]
        overwritten_seconds: u64,
        #[serde(default, deserialize_with = "whole")]
        not_arrived_seconds: Option<u64>,
        #[serde(default, deserialize_with = "lenient")]
        still_connected: Option<bool>,
        #[serde(flatten)]
        memory: Told,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Looked {
    #[serde(default, deserialize_with = "lenient")]
    battery_pct: Option<u8>,
    #[serde(default, deserialize_with = "whole")]
    stored_minutes: Option<u64>,
    #[serde(flatten)]
    memory: Told,
    #[serde(flatten)]
    itself: Itself,
}

/// `1 new recording`, `3 new recordings`.
fn counted(recordings: u32) -> String {
    match recordings {
        1 => "1 new recording".to_owned(),
        n => format!("{n} new recordings"),
    }
}

/// `About 25 minutes`, `About 7 hours`.
fn about(seconds: u64) -> String {
    match ((seconds + 30) / 60, (seconds + 1_800) / 3_600) {
        _ if seconds < 60 => "Less than a minute".to_owned(),
        (1, _) => "About a minute".to_owned(),
        (minutes, _) if minutes < 120 => format!("About {minutes} minutes"),
        (_, hours) => format!("About {hours} hours"),
    }
}

impl Notes {
    /// `take`: whether a run may take what is still to come.
    fn warnings(&self, name: &str, take: bool, now_ms: i64) -> Vec<DeviceWarningVm> {
        // `about` speaks of one thing below this.
        let one = |seconds: u64| seconds < 90;
        let missing = self.missing.map(|(seconds, at_ms)| {
            let which = if one(seconds) {
                "It is lost, or another app took it."
            } else {
                "They are lost, or another app took them."
            };
            let said = format!("{} did not arrive. {which}", about(seconds));
            (DeviceWarningKind::Missing, at_ms, said)
        });
        let overwritten = self.overwritten.map(|(seconds, at_ms)| {
            let were = if one(seconds) { "was" } else { "were" };
            let why = if take {
                format!("{name} was full: sync it more often.")
            } else {
                "Its memory was full.".to_owned()
            };
            let said = format!("{} {were} overwritten. {why}", about(seconds));
            (DeviceWarningKind::Overwritten, at_ms, said)
        });
        let outstanding = self.outstanding.map(|(seconds, at_ms)| {
            let (are, them) = if one(seconds) {
                ("is", "it")
            } else {
                ("are", "them")
            };
            let next = if take {
                format!("The next run that reaches {name} asks for {them}.")
            } else {
                format!("{name} is set up here to be looked at only.")
            };
            let said = format!("{} {are} still to come. {next}", about(seconds));
            (DeviceWarningKind::Outstanding, at_ms, said)
        });
        let connected = self.connected.map(|at_ms| {
            let said = format!(
                "{name} is still connected. Turn Bluetooth off and on, or it may record nothing."
            );
            (DeviceWarningKind::Connected, at_ms, said)
        });
        let filling = self.room.and_then(|room| {
            let (at_ms, so) = if room.is_full(now_ms) {
                (room.full_at(), format!("{name} may be full by now."))
            } else if room.is_low(now_ms) {
                let left = room.left(now_ms);
                let are = if one(left) { "is" } else { "are" };
                (
                    room.low_at(),
                    format!("{} of room {are} left.", about(left)),
                )
            } else {
                return None;
            };
            let then = if take {
                format!("Sync {name}, or it writes over its oldest sound.")
            } else {
                format!("Then {name} writes over its oldest sound.")
            };
            Some((DeviceWarningKind::Filling, at_ms, format!("{so} {then}")))
        });
        [missing, overwritten, filling, outstanding, connected]
            .into_iter()
            .flatten()
            .map(|(kind, at_ms, sentence)| DeviceWarningVm {
                kind,
                at_ms,
                sentence,
            })
            .collect()
    }
}

/// Why it ended, for a person. `waiting`: something came and is not in the drive
/// yet; `recordings` came before that. Only without either was nothing taken.
fn why(name: &str, code: &str, waiting: bool, recordings: u32) -> String {
    let mut said = match code {
        "not_reachable" => {
            format!("{name} did not answer. It is out of reach, or another app is connected to it.")
        }
        "bluetooth" => "Bluetooth is off, or keeper may not use it.".to_owned(),
        "not_supported" => format!("This model or firmware of {name} is not known."),
        "disk_full" => "Too little free space here.".to_owned(),
        "storage_unwritable" => "keeper cannot write here.".to_owned(),
        "folder_missing" => "The recordings folder is not there or takes nothing.".to_owned(),
        "cancelled" => "It was stopped.".to_owned(),
        _ => format!("The connection to {name} failed."),
    };
    let before = matches!(code, "disk_full" | "storage_unwritable" | "folder_missing");
    if recordings > 0 {
        said.push_str(&format!(" Before that came {}.", counted(recordings)));
    } else if before && !waiting {
        said.push_str(&format!(" Nothing was taken off {name}."));
    }
    if waiting {
        said.push_str(
            " What is not in your drive yet is on this computer and goes there next time.",
        );
    }
    said
}

/// What is known of the device after a run, for its rows; `before` where the run did not reach it.
fn said(ended: &Line, before: Option<DeviceSaidVm>, now_ms: i64) -> Option<DeviceSaidVm> {
    let waits = |memory: &Told| {
        let known = memory.capacity_seconds.zip(memory.free_seconds);
        known.map(|(capacity, free)| capacity.saturating_sub(free))
    };
    let (itself, waiting, signal_dbm) = match ended {
        Line::Look {
            device, signal_dbm, ..
        } => {
            let minutes = device.stored_minutes;
            let waiting = waits(&device.memory).or(minutes.map(|n| n.saturating_mul(60)));
            (&device.itself, waiting, *signal_dbm)
        }
        Line::Done {
            itself,
            memory,
            signal_dbm,
            ..
        } => (itself, waits(memory), *signal_dbm),
        // It failed after it had asked how much there is.
        Line::Failed { memory, .. } if waits(memory).is_some() => {
            return Some(DeviceSaidVm {
                at_ms: now_ms,
                waiting_seconds: waits(memory),
                ..before.unwrap_or_default()
            });
        }
        _ => return before,
    };
    let before = before.unwrap_or_default();
    Some(DeviceSaidVm {
        at_ms: now_ms,
        waiting_seconds: waiting,
        model: itself.model.clone().or(before.model),
        firmware: itself.firmware.clone().or(before.firmware),
        hardware: itself.hardware.clone().or(before.hardware),
        charging: itself.charging,
        signal_dbm,
    })
}

/// How long copying `rest` more seconds of sound takes, as the `came` before took; `None` while it is too
/// early to tell.
fn left(took: Duration, came: u64, rest: u64) -> Option<u64> {
    let took = took.as_secs();
    (took >= 10 && came > 0).then(|| rest.saturating_mul(took).div_ceil(came))
}

/// `48 of 120 minutes copied, about 4 minutes left`.
fn copied(done: u64, total: u64, left: Option<u64>) -> String {
    let words = format!("{} of {} minutes copied", done / 60, total.div_ceil(60));
    match left {
        Some(left) => format!("{words}, {} left", about(left).to_lowercase()),
        None => words,
    }
}

fn phase_words(name: &str, phase: &str) -> String {
    match phase {
        "downloading" => format!("Copying from {name}"),
        "saving" | "finishing" => "Saving".to_owned(),
        "connected" => format!("Connected to {name}"),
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
    /// The program that runs, by its process id.
    child: Mutex<Option<rustix::process::Pid>>,
    /// The process ends: nothing is started any more.
    closing: AtomicBool,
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

/// This process is about to end without waiting: tell the program, which then puts
/// away what it has by itself, and start none.
pub fn stop_for_quit() {
    if let Some(source) = here() {
        source.closing.store(true, Ordering::SeqCst);
        source.stop();
    }
}

const NO_DEVICE: &str = "No device is set up on this computer.";
const NOT_KEPT: &str = "keeper could not keep this on this computer.";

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

/// [`DeviceSource::seen`] of this process' device, off the async workers.
pub async fn seen(kind: DeviceWarningKind, at_ms: i64) -> Option<String> {
    let Some(source) = here() else {
        return Some(NO_DEVICE.to_owned());
    };
    let kept = tokio::task::spawn_blocking(move || source.seen(kind, at_ms)).await;
    kept.unwrap_or_else(|error| Some(error.to_string()))
}

// Construct before spawning so even cancellation before the first poll
// clears progress. Release the run permit only after the flag is clear.
struct Fetch {
    source: Arc<DeviceSource>,
    _permit: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.source.show(None);
    }
}

impl DeviceSource {
    #[must_use]
    pub(crate) fn fetching(&self) -> bool {
        lock(&self.running).is_some()
    }

    #[must_use]
    pub fn new(data: PathBuf, quit: watch::Receiver<bool>) -> Arc<Self> {
        let notes = Notes::read(&data);
        Arc::new(Self {
            data,
            held: Mutex::new(notes),
            running: Mutex::new(None),
            one: Arc::default(),
            child: Mutex::new(None),
            closing: AtomicBool::new(false),
            changed: watch::Sender::new(0),
            quit,
            now: now_ms,
        })
    }

    fn tell(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Change what is kept. Where the disk does not take it, this process goes by it
    /// all the same: else a run that ended would be due again at once.
    fn keep(&self, change: impl FnOnce(&mut Notes)) -> std::io::Result<()> {
        let mut held = lock(&self.held);
        let mut notes = held.clone();
        change(&mut notes);
        if *held == notes {
            return Ok(());
        }
        let written = notes.write(&self.data);
        *held = notes;
        drop(held);
        self.tell();
        written
    }

    /// Ask the program that runs, if one does, to end as a person's stop does.
    fn stop(&self) {
        let Some(pid) = *lock(&self.child) else {
            return;
        };
        // Gone already is as good.
        if let Err(error) = rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
            tracing::debug!(%error, "the device program was not told to stop");
        }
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
        let now_ms = (self.now)();
        DeviceSourceAnswerVm {
            device: Some(DeviceSourceVm {
                next_ms: notes.next_ms(definition.every_ms(), now_ms),
                warnings: notes.warnings(&definition.name, definition.take, now_ms),
                name: definition.name,
                page: definition.page,
                automatic: notes.automatic,
                every_minutes: definition.every_minutes,
                take: definition.take,
                running: lock(&self.running).clone(),
                last: notes.last,
                fetched: notes.fetched,
                said: notes.said,
                battery_pct: notes.battery.map(|(pct, _)| pct),
                battery_ms: notes.battery.map(|(_, at)| at),
                room: notes.room.map(|room| DeviceRoomVm {
                    free_seconds: room.left(now_ms),
                    capacity_seconds: room.capacity,
                }),
            }),
            problem: None,
        }
    }

    /// Switch the runs by itself on or off: why it was not, or `None`. Blocking.
    #[must_use]
    pub fn set_automatic(&self, on: bool) -> Option<String> {
        let before = lock(&self.held).automatic;
        let kept = self.keep(|notes| {
            notes.automatic = on;
            // Switched on by somebody who looks at it: not after an old failure's wait.
            notes.failures = 0;
        });
        let error = kept.err()?;
        tracing::warn!(%error, "the device's switch was not kept");
        // What the person sees is what a restart would find.
        lock(&self.held).automatic = before;
        self.tell();
        Some(NOT_KEPT.to_owned())
    }

    /// The person has seen the warning `kind` of `at_ms`: why that was not kept, or `None`. What a
    /// run added since then stands, and so does one that settles by itself. Blocking.
    #[must_use]
    pub fn seen(&self, kind: DeviceWarningKind, at_ms: i64) -> Option<String> {
        let of = |notes: &mut Notes| match kind {
            DeviceWarningKind::Missing => Some(std::mem::take(&mut notes.missing)),
            DeviceWarningKind::Overwritten => Some(std::mem::take(&mut notes.overwritten)),
            DeviceWarningKind::Outstanding
            | DeviceWarningKind::Connected
            | DeviceWarningKind::Filling => None,
        };
        let put = |notes: &mut Notes, value| match kind {
            DeviceWarningKind::Overwritten => notes.overwritten = value,
            _ => notes.missing = value,
        };
        let mut before = None;
        let kept = self.keep(|notes| {
            if let Some(told) = of(notes) {
                before = told;
                put(notes, told.filter(|(_, told_ms)| *told_ms != at_ms));
            }
        });
        let error = kept.err()?;
        tracing::warn!(%error, "that the person saw a warning was not kept");
        put(&mut lock(&self.held), before);
        self.tell();
        Some(NOT_KEPT.to_owned())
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
        if *self.quit.borrow() || self.closing.load(Ordering::SeqCst) {
            return Err("keeper is closing.".to_owned());
        }
        self.show(Some(DeviceProgressVm {
            words: phase_words(&definition.name, ""),
            percent: None,
            connected: Some(false),
        }));
        let fetch = Fetch {
            source: Arc::clone(self),
            _permit: turn,
        };
        Ok(tokio::spawn(async move {
            fetch.source.run(definition, by_itself).await;
        }))
    }

    fn show(&self, progress: Option<DeviceProgressVm>) {
        *lock(&self.running) = progress;
        self.tell();
    }

    async fn run(self: &Arc<Self>, definition: Definition, by_itself: bool) {
        let (ended, handed) = self.program(&definition, by_itself).await;
        let me = Arc::clone(self);
        let kept = tokio::task::spawn_blocking(move || me.settle(&definition, ended, handed)).await;
        if let Err(error) = kept {
            tracing::warn!(%error, "a device's run was not settled");
        }
    }

    /// Run the program to its end: the last word it said, and how many recordings it
    /// handed over.
    async fn program(&self, definition: &Definition, by_itself: bool) -> (Line, u32) {
        let failed = |code: &str| Line::Failed {
            code: code.to_owned(),
            waiting: false,
            lost_seconds: 0,
            overwritten_seconds: 0,
            not_arrived_seconds: None,
            still_connected: None,
            memory: Told::default(),
        };
        let state = self.data.join(FOLDER).join("program");
        if let Err(error) = private_folder(&state) {
            tracing::warn!(%error, "the device program has no folder to keep its state in");
            return (failed("storage_unwritable"), 0);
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
                return (failed("internal"), 0);
            }
        };
        *lock(&self.child) = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw);
        // Between the check and the start: nobody else would tell it.
        if self.closing.load(Ordering::SeqCst) {
            self.stop();
        }
        let mut heard = Heard::default();
        let stopped = self.listen(&definition.name, &mut child, &mut heard).await;
        // It ends now. One that does not goes with `child`.
        let mut gone = tokio::time::timeout(STOPPING, child.wait()).await.is_ok();
        if !gone && !stopped {
            self.stop();
            gone = tokio::time::timeout(STOPPING, child.wait()).await.is_ok();
        }
        *lock(&self.child) = None;
        if !gone {
            tracing::warn!("the device program did not end; it is killed");
        }
        let silent = if stopped { "cancelled" } else { "internal" };
        let last = heard.last.unwrap_or_else(|| failed(silent));
        (last, heard.recordings)
    }

    /// Hear the program until it closes its output. Whether it was told to stop.
    async fn listen(
        &self,
        name: &str,
        child: &mut tokio::process::Child,
        heard: &mut Heard,
    ) -> bool {
        let Some(out) = child.stdout.take() else {
            return false;
        };
        let mut out = BufReader::new(out.take(MAX_OUTPUT));
        let mut quit = self.quit.clone();
        let mut line = Vec::new();
        let mut stopping = false;
        loop {
            let limit = if stopping { STOPPING } else { SILENT };
            // A line cut off by the quit is gone on with: what came of it stays in `line`.
            let read = tokio::select! {
                read = tokio::time::timeout(limit, out.read_until(b'\n', &mut line)) => read,
                _ = quit.wait_for(|quit| *quit), if !stopping => {
                    self.stop();
                    stopping = true;
                    continue;
                }
            };
            match read {
                Ok(Ok(0) | Err(_)) => return stopping,
                Ok(Ok(_)) => {
                    match serde_json::from_slice(&line) {
                        Ok(said) => self.heard(name, said, heard),
                        Err(_) => tracing::debug!("a device program's line is none keeper reads"),
                    }
                    line.clear();
                }
                Err(_) if stopping => return true,
                Err(_) => {
                    tracing::warn!("the device program said nothing for long; it is stopped");
                    self.stop();
                    stopping = true;
                }
            }
        }
    }

    fn heard(&self, name: &str, line: Line, heard: &mut Heard) {
        let mut running = lock(&self.running);
        match line {
            Line::Phase { phase } => {
                let words = phase_words(name, &phase);
                *running = Some(DeviceProgressVm {
                    words,
                    percent: None,
                    connected: match phase.as_str() {
                        "connecting" => Some(false),
                        "connected" | "downloading" => Some(true),
                        // Some of these the program does after it let the device go.
                        _ => None,
                    },
                });
            }
            Line::Progress {
                bytes_done,
                bytes_total,
                seconds_done,
                seconds_total,
            } => {
                let of = bytes_total.filter(|total| *total > 0);
                let percent = of.map(|total| bytes_done.saturating_mul(100) / total);
                if let Some(running) = running.as_mut() {
                    if let (Some(done), Some(total)) = (seconds_done, seconds_total) {
                        let now = std::time::Instant::now();
                        let (began, from) = *heard.copying.get_or_insert((now, done));
                        let left = left(
                            now.duration_since(began),
                            done.saturating_sub(from),
                            total.saturating_sub(done),
                        );
                        running.words = copied(done, total, left);
                    }
                    running.percent = percent.and_then(|n| u8::try_from(n.min(100)).ok());
                }
            }
            Line::Recording {} => {
                heard.recordings = heard.recordings.saturating_add(1);
                return;
            }
            Line::Other => return,
            ending => {
                heard.last = Some(ending);
                return;
            }
        }
        drop(running);
        self.tell();
    }

    /// Write the pages that are due and keep how the run ended. Blocking.
    fn settle(&self, definition: &Definition, ended: Line, handed: u32) {
        let now = (self.now)();
        // Whatever the program's last word was: it may have been stopped after it
        // handed a recording over.
        let (written, unwritten) = self.pages(definition);
        let recordings = handed.max(written);
        let name = &definition.name;
        let (lost, overwritten, outstanding, connected, memory) = match &ended {
            Line::Done {
                lost_seconds,
                overwritten_seconds,
                not_arrived_seconds,
                still_connected,
                memory,
                ..
            }
            | Line::Failed {
                lost_seconds,
                overwritten_seconds,
                not_arrived_seconds,
                still_connected,
                memory,
                ..
            } => (
                *lost_seconds,
                *overwritten_seconds,
                *not_arrived_seconds,
                *still_connected,
                *memory,
            ),
            Line::Look {
                still_connected,
                device,
                ..
            } => (0, 0, None, *still_connected, device.memory),
            _ => (0, 0, None, None, Told::default()),
        };
        let before = lock(&self.held).said.clone();
        let said = said(&ended, before, now);
        let (end, mut sentence, battery) = match ended {
            Line::Done {
                outcome,
                battery_pct,
                lost_overwritten,
                ..
            } => {
                let partly = outcome == "partial";
                let mut said = if partly {
                    format!(
                        "The copy from {name} ended early. What came is kept, and the next run asks for the rest."
                    )
                } else if recordings == 0 {
                    "Nothing new.".to_owned()
                } else {
                    format!("{}.", counted(recordings))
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
            Line::Look { device, .. } => {
                let said = match device.stored_minutes {
                    Some(minutes) => format!(
                        "Looked only: about {minutes} minutes wait on {name}. Nothing was taken off it, for it is set up here to be looked at only."
                    ),
                    None => format!("{name} answered. Nothing was taken off it."),
                };
                (DeviceRunEnd::Looked, said, device.battery_pct)
            }
            Line::Failed { code, waiting, .. } => (
                DeviceRunEnd::Failed,
                why(name, &code, waiting, recordings),
                None,
            ),
            Line::Phase { .. } | Line::Progress { .. } | Line::Recording {} | Line::Other => {
                (DeviceRunEnd::Failed, why(name, "", false, recordings), None)
            }
        };
        if unwritten > 0 {
            sentence.push_str(" A page of it could not be written; the next run tries again.");
        }
        tracing::info!(
            ?end,
            recordings,
            unwritten,
            lost,
            overwritten,
            ?outstanding,
            ?connected,
            "a device's run ended"
        );
        let kept = self.keep(|notes| {
            notes.failures = match end {
                // A connection that stays up is to be ended soon.
                _ if connected == Some(true) => notes.failures.saturating_add(1),
                DeviceRunEnd::Failed | DeviceRunEnd::Partly => notes.failures.saturating_add(1),
                DeviceRunEnd::Done | DeviceRunEnd::Looked => 0,
            };
            // A run that did not get to ask changes nothing about it.
            if let Some(connected) = connected {
                // The same connection is no other warning.
                notes.connected = connected.then_some(notes.connected.unwrap_or(now));
            }
            for (told, seconds) in [
                (&mut notes.missing, lost),
                (&mut notes.overwritten, overwritten),
            ] {
                if seconds > 0 {
                    let before = told.map_or(0, |(seconds, _)| seconds);
                    *told = Some((before.saturating_add(seconds), now));
                }
            }
            // A run that did not get to ask leaves what was reckoned.
            notes.room = Room::after(notes.room, &memory, lost.saturating_add(overwritten), now)
                .or(notes.room);
            if let Some(seconds) = outstanding {
                let since = notes.outstanding.map_or(now, |(_, since)| since);
                notes.outstanding = (seconds > 0).then_some((seconds, since));
            }
            let run = DeviceRunVm {
                ended_ms: now,
                end,
                recordings,
                sentence,
            };
            if run.fetched() {
                notes.fetched = Some(run.clone());
            }
            notes.last = Some(run);
            notes.said = said;
            notes.battery = battery.map(|pct| (pct, now)).or(notes.battery);
        });
        if let Err(error) = kept {
            tracing::warn!(%error, "how a device's run ended was not kept");
        }
    }

    /// Write the page of each of the source's recordings that never had one: how many
    /// were written, and how many could not be. Each is kept as soon as it stands, so
    /// that one a person deletes later is not made again.
    fn pages(&self, definition: &Definition) -> (u32, u32) {
        let root = definition.into();
        let (paged, unsure) = {
            let held = lock(&self.held);
            (held.paged.clone(), held.unsure)
        };
        let has = |ids: Vec<String>| {
            let kept = self.keep(|notes| {
                notes.paged.extend(ids);
                notes.unsure = false;
            });
            if let Err(error) = kept {
                tracing::warn!(%error, "which recordings have their page was not kept");
            }
        };
        let mut due: BTreeMap<String, (String, OutsideRecording)> =
            recordings(&root, &definition.source)
                .into_iter()
                .filter(|(_, recording)| !paged.contains(&recording.id()))
                .map(|(folder, recording)| (recording.id(), (folder, recording)))
                .collect();
        if unsure {
            // Better a recording without a page than a page somebody threw away.
            tracing::warn!(
                recordings = due.len(),
                "no page is written for what stands already"
            );
            has(due.into_keys().collect());
            return (0, 0);
        }
        if due.is_empty() {
            return (0, 0);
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
            if let Some(id) = front.as_string(SESSION_KEY) {
                if due.remove(id).is_some() {
                    has(vec![id.to_owned()]);
                }
            }
            names.push(name.to_lowercase());
        }
        let (mut written, mut unwritten) = (0, 0);
        for (id, (folder, recording)) in due {
            let done = page(definition, &folder, &recording)
                .ok_or_else(|| std::io::Error::other("its times do not read"))
                .and_then(|(base, text)| put(&root, &base, &text, &mut names));
            match done {
                Ok(()) => {
                    written += 1;
                    has(vec![id]);
                }
                Err(error) => {
                    unwritten += 1;
                    tracing::warn!(%error, "a recording's page was not written");
                }
            }
        }
        (written, unwritten)
    }

    async fn follow(self: Arc<Self>) {
        let mut quit = self.quit.clone();
        let mut changed = self.changed.subscribe();
        while !*quit.borrow() {
            changed.mark_unchanged();
            let automatic = lock(&self.held).automatic;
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
                        tokio::time::sleep(LOOK.min(Duration::from_millis(left))).await;
                    }
                    // Its definition may come, or come back.
                    None if automatic => tokio::time::sleep(LOOK).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = turn => {
                    if next.is_none_or(|at| at > (self.now)()) {
                        continue;
                    }
                    if let Ok(run) = self.start(true).await {
                        let _ = run.await;
                    } else {
                        // Somebody else's run, or a definition that went meanwhile.
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                more = changed.changed() => if more.is_err() { return },
                more = quit.changed() => if more.is_err() { return },
            }
        }
        // A run under way was told to stop; it is waited for, so that what it has is put away.
        let _ = self.one.lock().await;
    }
}

/// What was heard of a run.
#[derive(Default)]
struct Heard {
    last: Option<Line>,
    recordings: u32,
    /// When the first sound was heard of, and how many seconds of it there were.
    copying: Option<(std::time::Instant, u64)>,
}

fn private_folder(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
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
    if recording.time_uncertain {
        from.push((
            "time_quality".to_owned(),
            FieldValue::Str("uncertain".to_owned()),
        ));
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
    // What a stop left there may be a page by another name: removed, never written into.
    match std::fs::remove_file(&part) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    write_new(&part, text)?;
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
        let page = root.join(&name);
        // A file system without links takes the text itself.
        let put = match std::fs::hard_link(&part, &page) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                write_new(&page, text)
            }
            linked => linked,
        };
        match put {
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
    if let Err(error) = std::fs::remove_file(&part) {
        tracing::debug!(%error, "a page's hidden copy stays for the next one to remove");
    }
    done
}

/// Write `text` as the new file `path`, whole or not at all.
fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

#[cfg(test)]
#[path = "device_source_tests.rs"]
mod tests;
