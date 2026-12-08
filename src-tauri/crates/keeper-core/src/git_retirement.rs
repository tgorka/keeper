//! The notice Settings › Sync shows once on each device when git sync ends
//! (story 121.4): the git drives keeper no longer syncs here or offers from
//! the person's other devices. The rules that build it live in
//! `keeper-settings-api::retirement`; this is only what the webview reads.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One git drive the notice names, by name and remote host (a repository,
/// never a domain).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RetiredDriveVm {
    /// The drive's name as the person knows it.
    pub name: String,
    /// The repository's remote host.
    pub remote_host: String,
    /// `true` when this device synced it, `false` when it was only offered
    /// here by another of the person's devices.
    pub here: bool,
}

/// The one-time notice. Absent once this device has dismissed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitRetirementNoticeVm {
    /// The decision that ended git sync (`D-<n>` in `docs/decisions.md`).
    pub decision: String,
    /// The drives, sorted by name then remote host.
    pub drives: Vec<RetiredDriveVm>,
}
