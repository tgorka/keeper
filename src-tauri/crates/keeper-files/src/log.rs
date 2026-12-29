//! This device's log in the person's reserved logs drive (story 121.2).
//!
//! A moved device writes the tail of its log as `<device id>.log` into the
//! drive `keeper_files_api::RESERVED_DRIVE` (`.keeper-logs`) of the person's
//! own (personal) domain, through the files client's put, never into the
//! config repository and never into an imported drive's tree. It writes
//! nothing until the domain's files writes are open and the drive exists: the
//! log waits on the device. Nothing changed since the last upload is not sent
//! again.

use std::path::Path;

use keeper_files_api::{names, RESERVED_DRIVE};

use crate::readonly::Writes;
use crate::{Files, FilesError, PutReport, Target};

/// Why the log waits on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogWait {
    /// The domain's files writes are not open (`shadow`, or no manifest yet).
    Cutover,
    /// The domain has no reserved logs drive yet (the operator creates it).
    NoDrive,
}

/// How one log send ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogSent {
    /// The log waits on the device until the domain is ready.
    Waiting(LogWait),
    /// The drive already holds these exact bytes: nothing was sent.
    Unchanged,
    /// The log was put.
    Sent(Box<PutReport>),
}

/// The log's file name in the reserved drive: `<device id>.log`.
#[must_use]
pub fn file_name(device_id: &str) -> String {
    format!("{device_id}.log")
}

/// Where a log would go now, before anything is read: `Some(wait)` while it must wait.
#[must_use]
pub fn wait(writes: Option<Writes>, drive_exists: bool) -> Option<LogWait> {
    match (writes, drive_exists) {
        (Some(Writes::Open), true) => None,
        (Some(Writes::Open), false) => Some(LogWait::NoDrive),
        (Some(Writes::Shadow) | None, _) => Some(LogWait::Cutover),
    }
}

impl Files {
    /// Whether this domain has the reserved logs drive (matched under `names::fold`).
    ///
    /// # Errors
    ///
    /// Returns an error if the local replica cannot be read.
    pub fn has_logs_drive(&self) -> Result<bool, FilesError> {
        let want = names::fold(RESERVED_DRIVE);
        Ok(self
            .drives()?
            .into_iter()
            .any(|drive| names::fold(&drive.name) == want))
    }

    /// Send `bundle` (a file on this device holding the log's tail) as this device's log.
    ///
    /// # Errors
    ///
    /// Returns an error if the local replica cannot be read, `bundle` cannot
    /// be hashed, or uploading the log fails.
    pub fn send_log(
        &self,
        writes: Option<Writes>,
        device_id: &str,
        bundle: &Path,
    ) -> Result<LogSent, FilesError> {
        if writes != Some(Writes::Open) {
            return Ok(LogSent::Waiting(LogWait::Cutover));
        }
        if !self.has_logs_drive()? {
            return Ok(LogSent::Waiting(LogWait::NoDrive));
        }
        // The operator may have created the drive after this domain was
        // opened: its tree is subscribed here, and asked for, before the put.
        self.subscribe_drives()?;
        self.source.replica.sync_now();

        let (hex, _size) =
            crate::cache::digest_file(bundle).map_err(|e| FilesError::storage("log", &e))?;
        let content_id = format!("sha256:{hex}");
        let name = file_name(device_id);

        match self.resolve_path(RESERVED_DRIVE, &name) {
            Ok(entry) if entry.content_id.as_deref() == Some(content_id.as_str()) => {
                return Ok(LogSent::Unchanged);
            }
            Ok(_) | Err(FilesError::NotFound(_)) => {}
            Err(err) => return Err(err),
        }

        let target = Target::Path {
            drive: RESERVED_DRIVE.to_owned(),
            path: name,
        };
        let report = self.put(bundle, &target, &mut |_| {})?;
        Ok(LogSent::Sent(Box::new(report)))
    }
}

#[cfg(test)]
mod tests {
    use super::{file_name, wait, LogWait};
    use crate::readonly::Writes;

    #[test]
    fn wait_covers_cutover_and_drive_presence() {
        assert_eq!(wait(None, false), Some(LogWait::Cutover));
        assert_eq!(wait(None, true), Some(LogWait::Cutover));
        assert_eq!(wait(Some(Writes::Shadow), false), Some(LogWait::Cutover));
        assert_eq!(wait(Some(Writes::Shadow), true), Some(LogWait::Cutover));
        assert_eq!(wait(Some(Writes::Open), false), Some(LogWait::NoDrive));
        assert_eq!(wait(Some(Writes::Open), true), None);
    }

    #[test]
    fn file_name_uses_device_id_with_log_extension() {
        assert_eq!(file_name("device-1"), "device-1.log");
    }
}
