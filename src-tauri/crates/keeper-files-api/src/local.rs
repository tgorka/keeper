//! A file's state on one device, and the release vocabulary (story 119.1,
//! DF/AD-13): where a file's bytes are here (`Virtual`, `Materializing`,
//! `Materialized`), what pins them, the absolute deadline the release clock
//! gives them, why keeper refused to fetch or let go of them
//! ([`LocalRefusal`], `keeper-sync`'s `ContentRefusal` values plus the ones a
//! drive in the manifest adds), and a drive's release mode with the rule that
//! combines several of them. None of it leaves the device: no manifest row,
//! outbox entry or synced file holds a pin, a last use or a deadline.
//!
//! Decision 1 (DF/OQ-12): a file that is not here has **no file at all** in
//! the drive's folder. A reader that joins a path asks the manifest; nothing
//! in the folder can be read, indexed or sized into a fetch.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where one file's bytes are on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum FileState {
    /// In the manifest only: nothing in the drive's folder (decision 1).
    Virtual,
    /// A fetch is queued or under way: `done` of `total` bytes are on disk
    /// beside the destination; the path itself is still absent.
    Materializing {
        #[ts(type = "number")]
        done: u64,
        #[ts(type = "number")]
        total: u64,
    },
    /// Real bytes in the drive's folder.
    Materialized,
}

/// What keeps a file's bytes on this device whatever the release clock says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PinSource {
    /// Nothing: the release clock applies.
    None,
    /// This entry is pinned.
    Entry,
    /// A folder above it is pinned.
    Folder,
    /// A pin rule of the drive names its path as derived at the time.
    Rule,
}

impl PinSource {
    /// Whether anything pins it.
    #[must_use]
    pub const fn is_pinned(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// One entry's state on this device, as a listing shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LocalState {
    pub state: FileState,
    pub pinned: PinSource,
    /// The absolute instant (epoch ms) the release clock lets it go, when it
    /// is materialized, unpinned and on a clock; `None` otherwise.
    #[ts(type = "number | null")]
    pub release_at_ms: Option<i64>,
    /// For a pinned folder: some file under it is not here yet.
    pub arriving: bool,
}

impl LocalState {
    /// A file with no bytes here and no pin.
    pub const VIRTUAL: Self = Self {
        state: FileState::Virtual,
        pinned: PinSource::None,
        release_at_ms: None,
        arriving: false,
    };
}

/// Why keeper did not fetch, publish or let go of one file's bytes. Each is a
/// distinct value with its sentence ([`LocalRefusal::sentence`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "refusal", rename_all = "camelCase")]
#[ts(export)]
pub enum LocalRefusal {
    /// Release asked of a file that is not here: nothing to do (exit 0, as
    /// `keeper-syncd`'s `AlreadyPointer`).
    AlreadyVirtual { path: String },
    /// The bytes at the path are not the bytes keeper last fetched or
    /// published there (checked by hash), or keeper never put a file there.
    Modified { path: String },
    /// After the system stopped, a person has not said yet which version counts there.
    ToCheck { path: String },
    /// After the system stopped, the files of the drive are still looked at.
    Looking { drive: String },
    /// A pin holds it (checked first and again just before the delete).
    Pinned { path: String, by: PinSource },
    /// The server did not confirm that its manifest names this content.
    UnprovenOnRemote { path: String },
    /// A process on this device has the file open.
    Open { path: String },
    /// This platform cannot tell whether a process has the file open
    /// (decision 2, macOS policy (R1)).
    OpenUnknown { path: String },
    /// The folder's volume cannot hold the file once.
    NoSpace {
        path: String,
        #[ts(type = "number")]
        needed: u64,
        #[ts(type = "number")]
        available: u64,
    },
    /// The device's budget for fetched files that are not pinned (the
    /// phone, 119.5 decision 3) cannot take this file: the fetch is refused
    /// and nothing is released (policy (R1)).
    OverBudget {
        path: String,
        #[ts(type = "number")]
        needed: u64,
        #[ts(type = "number")]
        held: u64,
        #[ts(type = "number")]
        budget: u64,
    },
    /// No folder on this device is chosen for the drive.
    NoFolder { drive: String },
    /// The person left the domain (114.5): nothing of it is served or
    /// fetched here again.
    Left { domain: String },
}

/// Why no drive of a domain opens while the server does not know this device. It may have been
/// removed there, or something else answers at the address for a while.
pub const UNKNOWN_DEVICE_SENTENCE: &str = "The server does not recognise this device, so its \
     drives are closed here, and nothing is sent or fetched. keeper keeps asking by itself, and \
     what waits to be sent stays here. If someone removed this device there, Settings says how to \
     connect it again.";

/// The sentence a person reads after leaving a domain (AC9, UX-DR-E119-6).
pub const LEFT_SENTENCE: &str = "You are no longer a member of this domain. Its cached files \
     were deleted from this device, and none of its files can be opened or fetched here. Files \
     you had pinned stay in their folder as plain files that keeper no longer updates. A link \
     to a file that was already handed out keeps working until it expires.";

impl LocalRefusal {
    /// The sentence the person who asked reads.
    #[must_use]
    pub fn sentence(&self) -> String {
        match self {
            Self::AlreadyVirtual { path } => {
                format!("\"{path}\" is not on this device; there is nothing to release.")
            }
            Self::ToCheck { path } => format!(
                "\"{path}\" is to check since the computer stopped: choose on the drive's card, or \
                 with \"keeper-cli files check\", to use the drive's version or to send this one."
            ),
            Self::Looking { drive } => format!(
                "The computer stopped without warning, and keeper still looks at what is here of \
                 \"{drive}\". Try again when that is done: the drive's card says how far it is."
            ),
            Self::Modified { path } => format!(
                "\"{path}\" on this device is not the file keeper put there, so keeper will not \
                 replace or delete it."
            ),
            Self::Pinned { path, by } => match by {
                PinSource::Folder => format!(
                    "\"{path}\" is in a pinned folder, so it stays on this device. Unpin the \
                     folder to let it go."
                ),
                PinSource::Rule => format!(
                    "A pin rule of this drive keeps \"{path}\" on this device. Change the rule \
                     to let it go."
                ),
                PinSource::None | PinSource::Entry => format!(
                    "\"{path}\" is pinned, so it stays on this device. Unpin it to let it go."
                ),
            },
            Self::UnprovenOnRemote { path } => format!(
                "The server did not confirm it holds \"{path}\" as it is here, so keeper keeps \
                 this copy."
            ),
            Self::Open { path } => {
                format!("\"{path}\" is open in another program, so keeper did not release it.")
            }
            Self::OpenUnknown { path } => format!(
                "keeper cannot tell on this system whether another program has \"{path}\" \
                 open, so it did not release it."
            ),
            Self::NoSpace {
                path,
                needed,
                available,
            } => format!(
                "\"{path}\" needs {needed} bytes and its folder's disk has {available} bytes \
                 free, so keeper did not start the download."
            ),
            Self::OverBudget {
                path,
                needed,
                held,
                budget,
            } => format!(
                "\"{path}\" needs {needed} bytes, and the files on this device that are not \
                 pinned already take {held} of the {budget} bytes keeper may keep for them, so \
                 keeper did not start the download. Nothing was deleted to make room; pin what \
                 you need to keep here, or unpin what you no longer need."
            ),
            Self::NoFolder { drive } => {
                format!("No folder on this device is chosen for the drive \"{drive}\".")
            }
            Self::Left { .. } => LEFT_SENTENCE.to_owned(),
        }
    }

    /// Whether the verb counts as done (`AlreadyVirtual`: exit 0).
    #[must_use]
    pub const fn is_noop(&self) -> bool {
        matches!(self, Self::AlreadyVirtual { .. })
    }
}

/// The newest release setting this build reads.
pub const RELEASE_SETTING_VERSION: u32 = 1;

/// A drive's release mode, a device-local setting (AC11). None stored is
/// [`ReleaseGate::Absent`]: the success edge releases what is due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "mode", rename_all = "camelCase")]
#[ts(export)]
pub enum ReleaseMode {
    /// Nothing is released, by the edge or on request.
    Off,
    /// Released only on request (`keeper-cli files release`, *Release now*).
    Manual,
    /// Released at the daily slot (`HH:MM`, this device's local time), on the
    /// success edge and on request. Slots missed while keeper was not running
    /// run once, at the next tick.
    Scheduled { slot: String },
}

/// The stored form of a [`ReleaseMode`], its version beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseSetting {
    pub v: u32,
    #[serde(flatten)]
    pub mode: ReleaseMode,
}

/// One applicable release setting as this build reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseGate {
    /// None stored.
    Absent,
    /// Stored and readable.
    Mode(ReleaseMode),
    /// Stored by a newer build, or unreadable: declines every pass.
    Unreadable,
}

/// What asks for a release pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum Trigger {
    /// The replica completed a round with the server.
    Edge,
    /// A person or a script asked (*Release now*, `keeper-cli files release`).
    Request,
    /// The scheduled slot came.
    Schedule,
}

/// Why a release pass did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum Declined {
    /// The mode is `off`.
    Off,
    /// The mode is `manual` and nobody asked.
    Manual,
    /// No schedule is stored, so a slot asks for nothing.
    NotScheduled,
    /// A setting this build cannot read.
    Unreadable,
}

impl Declined {
    /// The sentence a pass's report carries.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Off => "Release is off for this drive; nothing was released.",
            Self::Manual => {
                "This drive releases only when you ask; nothing was released automatically."
            }
            Self::NotScheduled => "This drive has no release schedule.",
            Self::Unreadable => {
                "A newer keeper stored this drive's release setting. This keeper cannot read it, \
                 so it releases nothing until it is updated."
            }
        }
    }
}

/// Why a release setting was refused when saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModeRefusal {
    #[error("a schedule slot is HH:MM, 00:00 to 23:59; got {0:?}")]
    Slot(String),
}

/// A stored setting as this build reads it: `Unreadable` when its version is
/// newer than [`RELEASE_SETTING_VERSION`] or its text is not a setting this
/// build knows.
#[must_use]
pub fn read_setting(stored: Option<&str>) -> ReleaseGate {
    let Some(text) = stored else {
        return ReleaseGate::Absent;
    };
    match serde_json::from_str::<ReleaseSetting>(text) {
        Ok(setting) if setting.v <= RELEASE_SETTING_VERSION && slot_ok(&setting.mode) => {
            ReleaseGate::Mode(setting.mode)
        }
        _ => ReleaseGate::Unreadable,
    }
}

fn slot_ok(mode: &ReleaseMode) -> bool {
    match mode {
        ReleaseMode::Scheduled { slot } => parse_slot(slot).is_some(),
        ReleaseMode::Off | ReleaseMode::Manual => true,
    }
}

/// The stored text of `mode`, validated: a bad slot is refused before it is
/// stored.
pub fn write_setting(mode: &ReleaseMode) -> Result<String, ModeRefusal> {
    if let ReleaseMode::Scheduled { slot } = mode {
        if parse_slot(slot).is_none() {
            return Err(ModeRefusal::Slot(slot.clone()));
        }
    }
    let setting = ReleaseSetting {
        v: RELEASE_SETTING_VERSION,
        mode: mode.clone(),
    };
    Ok(serde_json::to_string(&setting).unwrap_or_default())
}

/// A slot's minute of the day: `HH:MM` exactly.
#[must_use]
pub fn parse_slot(slot: &str) -> Option<u32> {
    let bytes = slot.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    let pair = |a: u8, b: u8| -> Option<u32> {
        (a.is_ascii_digit() && b.is_ascii_digit())
            .then(|| u32::from(a - b'0') * 10 + u32::from(b - b'0'))
    };
    let hours = pair(bytes[0], bytes[1])?;
    let minutes = pair(bytes[3], bytes[4])?;
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// Whether a pass asked by `trigger` runs under `gates` (the drive's own
/// setting and the domain-wide one). The least permissive applicable answer
/// wins: unreadable, then `off`, then `manual`, then `scheduled`, then none.
pub fn admit(gates: &[ReleaseGate], trigger: Trigger) -> Result<(), Declined> {
    if gates.contains(&ReleaseGate::Unreadable) {
        return Err(Declined::Unreadable);
    }
    let modes: Vec<&ReleaseMode> = gates
        .iter()
        .filter_map(|gate| match gate {
            ReleaseGate::Mode(mode) => Some(mode),
            ReleaseGate::Absent | ReleaseGate::Unreadable => None,
        })
        .collect();
    if modes.contains(&&ReleaseMode::Off) {
        return Err(Declined::Off);
    }
    if modes.contains(&&ReleaseMode::Manual) {
        return match trigger {
            Trigger::Request => Ok(()),
            Trigger::Edge | Trigger::Schedule => Err(Declined::Manual),
        };
    }
    let scheduled = modes
        .iter()
        .any(|mode| matches!(mode, ReleaseMode::Scheduled { .. }));
    match trigger {
        Trigger::Edge | Trigger::Request => Ok(()),
        Trigger::Schedule if scheduled => Ok(()),
        Trigger::Schedule => Err(Declined::NotScheduled),
    }
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Whether the daily slot (`slot_minute` of the day, local time
/// `offset_minutes` east of UTC) came after `last_run_ms` and by `now_ms`.
/// Several missed slots run once.
#[must_use]
pub fn slot_due(
    slot_minute: u32,
    offset_minutes: i32,
    last_run_ms: Option<i64>,
    now_ms: i64,
) -> bool {
    let offset_ms = i64::from(offset_minutes) * 60_000;
    let local_now = now_ms + offset_ms;
    let mut slot_local = local_now.div_euclid(DAY_MS) * DAY_MS + i64::from(slot_minute) * 60_000;
    if slot_local > local_now {
        slot_local -= DAY_MS;
    }
    let slot_utc = slot_local - offset_ms;
    last_run_ms.is_none_or(|last| last < slot_utc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_permissive_mode_wins() {
        let off = ReleaseGate::Mode(ReleaseMode::Off);
        let manual = ReleaseGate::Mode(ReleaseMode::Manual);
        let scheduled = ReleaseGate::Mode(ReleaseMode::Scheduled {
            slot: "03:00".to_owned(),
        });
        assert_eq!(admit(&[ReleaseGate::Absent], Trigger::Edge), Ok(()));
        assert_eq!(
            admit(&[ReleaseGate::Absent], Trigger::Schedule),
            Err(Declined::NotScheduled)
        );
        assert_eq!(
            admit(&[scheduled.clone(), off.clone()], Trigger::Request),
            Err(Declined::Off)
        );
        assert_eq!(
            admit(&[manual.clone(), scheduled.clone()], Trigger::Edge),
            Err(Declined::Manual)
        );
        assert_eq!(admit(&[manual], Trigger::Request), Ok(()));
        assert_eq!(
            admit(std::slice::from_ref(&scheduled), Trigger::Edge),
            Ok(())
        );
        assert_eq!(
            admit(std::slice::from_ref(&scheduled), Trigger::Schedule),
            Ok(())
        );
        assert_eq!(
            admit(&[scheduled, ReleaseGate::Unreadable], Trigger::Request),
            Err(Declined::Unreadable)
        );
    }

    #[test]
    fn a_newer_or_unknown_setting_is_unreadable_and_a_bad_slot_is_refused() {
        assert_eq!(read_setting(None), ReleaseGate::Absent);
        assert_eq!(
            read_setting(Some(r#"{"v":2,"mode":"off"}"#)),
            ReleaseGate::Unreadable
        );
        assert_eq!(
            read_setting(Some(r#"{"v":1,"mode":"hourly"}"#)),
            ReleaseGate::Unreadable
        );
        let stored = write_setting(&ReleaseMode::Manual).expect("manual");
        assert_eq!(
            read_setting(Some(&stored)),
            ReleaseGate::Mode(ReleaseMode::Manual)
        );
        for slot in ["24:00", "3:00", "03:60", "0a:00"] {
            assert_eq!(
                write_setting(&ReleaseMode::Scheduled {
                    slot: slot.to_owned()
                }),
                Err(ModeRefusal::Slot(slot.to_owned()))
            );
        }
    }

    #[test]
    fn a_slot_is_due_once_after_it_passes() {
        let day = DAY_MS;
        let slot = parse_slot("03:00").expect("slot");
        let three = 3 * 60 * 60 * 1000;
        assert!(!slot_due(slot, 0, Some(day + three - 1), day + three - 1));
        assert!(slot_due(slot, 0, Some(day + three - 1), day + three));
        assert!(!slot_due(slot, 0, Some(day + three), day + three + 60_000));
        // Three missed days run once.
        assert!(slot_due(slot, 0, Some(three), 4 * day + three + 1));
        // An offset of +60 minutes moves the slot an hour earlier in UTC.
        assert!(slot_due(slot, 60, Some(day), day + three - 60 * 60 * 1000));
    }
}
