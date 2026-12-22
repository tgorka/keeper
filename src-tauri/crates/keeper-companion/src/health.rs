//! What stops history from writing, by drive: history says it, and
//! `companion.status` and `companion.settings` answer it (E01-REQ-20). It is
//! forgotten when the switch goes off, and history says it again if it still
//! holds.

use std::collections::BTreeMap;
use std::sync::Mutex;

use keeper_companion_api::CompanionReason;

use crate::lock;

/// Why nothing is written into a drive now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// Its readers are not the ones the person saw.
    ReadersChanged,
    /// Its sessions zone is not kept on this device, or the drive is not here.
    ZoneNotKept,
    /// The disk refused.
    Disk,
}

impl Stopped {
    #[must_use]
    pub fn reason(self) -> CompanionReason {
        match self {
            Self::ReadersChanged => CompanionReason::ReadersChanged,
            Self::ZoneNotKept => CompanionReason::ZoneNotKept,
            Self::Disk => CompanionReason::Disk,
        }
    }
}

/// The drives history cannot write into, by id.
#[derive(Default)]
pub struct Health(Mutex<BTreeMap<String, Stopped>>);

impl Health {
    /// Nothing is written into `drive`, for `why`; whether that is news.
    pub fn stopped(&self, drive: &str, why: Stopped) -> bool {
        lock(&self.0).insert(drive.to_owned(), why) != Some(why)
    }

    /// `drive` is written into again; whether that is news.
    pub fn well(&self, drive: &str) -> bool {
        lock(&self.0).remove(drive).is_some()
    }

    /// What stops `drive`, if anything does.
    #[must_use]
    pub fn of(&self, drive: &str) -> Option<Stopped> {
        lock(&self.0).get(drive).copied()
    }

    /// The drives stopped for `why`.
    #[must_use]
    pub(crate) fn stopped_for(&self, why: Stopped) -> Vec<String> {
        let drives = lock(&self.0);
        let stopped = drives.iter().filter(|(_, stopped)| **stopped == why);
        stopped.map(|(drive, _)| drive.clone()).collect()
    }

    pub(crate) fn forget(&self) {
        lock(&self.0).clear();
    }
}
