//! The Sync view of the drives this device holds: per domain, its link with
//! the agents server, the puts waiting in its queue, and per drive what it
//! holds here and what write-back is doing in its folder; and what *Sync
//! now* did. Every sentence and every verdict is decided here; the shell
//! fills in what only it can read (the server's status line, the domain's
//! link, the write-back cards) and the webview renders the view model.

use keeper_ports::LinkState;
use serde::Serialize;
use ts_rs::TS;

use crate::local::DriveCardVm;
use crate::readonly::Writes;
use crate::unreadable_drafts::UnreadableDraftVm;
use crate::writeback::WriteBackVm;
use crate::{Files, FilesError, Layout, PutOutcome, PutReport};

/// The view's empty state: no held domain has a drive on this device.
pub const NO_DRIVE_SENTENCE: &str = "This device holds no drive yet.";
/// A domain this device holds that names no drive.
pub const DOMAIN_NO_DRIVE_SENTENCE: &str = "This domain holds no drive.";
/// A domain the person left that still holds damaged drafts or copies on this device (story 0.9).
pub const LEFT_DOMAIN_UNREADABLE_SENTENCE: &str =
    "You left this domain. keeper still holds words from it that it cannot read.";
/// A domain the person left whose unsent live drafts could not be checked on this device
/// (story 0.9).
pub const LEFT_DOMAIN_SENTENCE: &str = "You left this domain.";
/// A drive the domain's head names whose rows have not arrived.
pub const ARRIVING_SENTENCE: &str = "Still arriving from the server.";
/// A drive without a folder on this device.
pub const NO_FOLDER_SENTENCE: &str = "No folder on this device.";
/// A domain listed by discovery whose replica this device does not hold.
pub const NOT_HELD_SENTENCE: &str = "This device does not hold a copy of this domain yet.";
/// An open domain.
pub const OPEN_WRITES_SENTENCE: &str = "Writable: what you change here goes to the server.";
/// A shadowed domain.
pub const SHADOW_WRITES_SENTENCE: &str =
    "Read-only copy of its git repository: change it in the git-synced folder.";
/// A domain with no files manifest.
pub const NO_FILES_WRITES_SENTENCE: &str = "This domain has no files.";
/// A queued put not sent yet.
pub const QUEUED_WAITING_SENTENCE: &str = "Waiting to be sent.";
/// A queued put sent whose receipt has not come back.
pub const QUEUED_SENT_SENTENCE: &str = "Sent; waiting for the server to confirm it.";

/// The domain's link with the server, as the view draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SyncLink {
    Connected,
    Connecting,
    Offline,
    /// Not syncing: no server, not open to this device, removed, or not
    /// held here. The sentence says which.
    Stopped,
}

/// What the shell knows of a domain's link: its state, the status line the
/// agents server's settings show for it (reused, never reworded), and the
/// commits waiting in its outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkFacts {
    pub link: SyncLink,
    pub sentence: String,
    pub outbox: u32,
}

impl LinkFacts {
    /// A domain discovery lists whose replica this device does not hold.
    #[must_use]
    pub fn not_held() -> Self {
        Self {
            link: SyncLink::Stopped,
            sentence: NOT_HELD_SENTENCE.to_owned(),
            outbox: 0,
        }
    }
}

/// The whole view: the agents server and each held domain.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DrivesSyncVm {
    /// The server's address, normalised; `None` when none is set.
    pub server: Option<String>,
    /// The server's status line, as Settings › Agents words it.
    pub server_sentence: String,
    pub domains: Vec<DomainSyncVm>,
    /// [`NO_DRIVE_SENTENCE`] when no domain shows a drive and none failed to
    /// open.
    pub empty: Option<String>,
}

/// One held domain.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DomainSyncVm {
    pub domain: String,
    pub display_name: String,
    pub writable: bool,
    pub writes_sentence: String,
    pub link: SyncLink,
    pub link_sentence: String,
    /// Commits written here the server has not acknowledged.
    pub outbox: u32,
    pub queue: QueueVm,
    pub drives: Vec<DriveSyncVm>,
    /// [`DOMAIN_NO_DRIVE_SENTENCE`] when it opened and names no drive.
    pub no_drive: Option<String>,
    /// Why the domain could not be read now; its drives are then unknown.
    pub error: Option<String>,
    /// Damaged live drafts not linked to an active drive card and damaged `.copy` files held on
    /// this device for this domain (story 0.9).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<UnreadableDraftVm>>")]
    pub unreadable_drafts: Vec<UnreadableDraftVm>,
    /// `true` when this domain was left and is shown only because keeper still holds unreadable
    /// drafts or copies from it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub left: bool,
}

/// The puts waiting for their commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QueueVm {
    pub count: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    /// `None` when nothing waits.
    pub sentence: Option<String>,
    pub items: Vec<QueuedPutVm>,
}

/// One waiting put.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QueuedPutVm {
    pub request_id: String,
    pub drive: String,
    pub name: String,
    pub size: String,
    pub refused: bool,
    pub sentence: String,
}

/// One drive of a held domain.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DriveSyncVm {
    pub drive: String,
    /// The folder as the drive card shows it, or [`NO_FOLDER_SENTENCE`].
    pub folder_line: String,
    /// It has a folder here to show in the file manager.
    pub has_folder: bool,
    pub holdings_sentence: String,
    pub release_sentence: String,
    /// [`ARRIVING_SENTENCE`] while its rows have not arrived.
    pub arriving: Option<String>,
    /// The upload write-back has in flight in the folder.
    pub upload: Option<DriveUploadProgressVm>,
    /// The card: warnings, errors, write-back's problems and conflict copies.
    pub card: DriveCardVm,
}

/// A write-back transfer's progress in a drive's folder, as a bar draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DriveUploadProgressVm {
    pub path: String,
    #[ts(type = "number")]
    pub done: u64,
    #[ts(type = "number")]
    pub total: u64,
    /// 0–100.
    pub percent: u8,
    pub sentence: String,
}

/// What *Sync now* did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SyncNowVm {
    pub domain: String,
    pub sent: u32,
    pub waiting: u32,
    pub refused: u32,
    pub dropped: u32,
    pub sentence: String,
}

/// What a flush did, by outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlushTally {
    pub sent: u32,
    pub refused: u32,
    pub dropped: u32,
}

/// Count `reports` by outcome: accepted, a conflict copy or a re-created
/// file is sent; queued or unconfirmed puts stay in the queue and are
/// counted from it.
#[must_use]
pub fn tally(reports: &[PutReport]) -> FlushTally {
    let mut tally = FlushTally::default();
    for report in reports {
        match report.outcome {
            PutOutcome::Accepted
            | PutOutcome::ConflictCopy { .. }
            | PutOutcome::Recreated { .. } => tally.sent += 1,
            PutOutcome::Refused { .. } => tally.refused += 1,
            PutOutcome::Dropped(_) => tally.dropped += 1,
            PutOutcome::Queued | PutOutcome::Sent => {}
        }
    }
    tally
}

/// Whether the round that follows the success edge ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoundRan {
    Ran,
    /// The replica is not connected, or holds changes the server has not
    /// taken: the round runs once it has.
    WaitsForServer,
    Failed(String),
}

/// *Sync now*'s sentence from what each step did.
#[must_use]
pub fn sync_now_sentence(
    tally: FlushTally,
    waiting: u32,
    write_back: bool,
    round: &RoundRan,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if tally.sent > 0 {
        parts.push(format!("Sent {}.", files(tally.sent, "waiting file")));
    }
    if waiting > 0 {
        parts.push(format!(
            "{} still {} for the network.",
            capitalised(&files(waiting, "file")),
            if waiting == 1 { "waits" } else { "wait" }
        ));
    }
    if tally.refused > 0 {
        parts.push(format!(
            "The server refused {}; {} again with the next sync.",
            files(tally.refused, "file"),
            if tally.refused == 1 {
                "it goes"
            } else {
                "they go"
            }
        ));
    }
    if tally.dropped > 0 {
        parts.push(format!(
            "{} no longer sent: the file changed or is gone.",
            capitalised(&files(tally.dropped, "waiting file")),
        ));
    }
    if parts.is_empty() {
        parts.push("Nothing was waiting to be sent.".to_owned());
    }
    if write_back {
        parts.push("The drive folders are being checked for changes.".to_owned());
    }
    parts.push(match round {
        RoundRan::Ran => "Pinned files are up to date.".to_owned(),
        RoundRan::WaitsForServer => {
            "Pinned files are brought up to date once the server has every change.".to_owned()
        }
        RoundRan::Failed(reason) => {
            format!("Pinned files could not be brought up to date: {reason}")
        }
    });
    parts.join(" ")
}

impl Files {
    /// *Sync now* on this domain: commit the waiting puts, and when the
    /// replica is connected with nothing in its outbox, run what follows
    /// the success edge ([`Files::on_round`]). `write_back` says whether the
    /// shell woke write-back's pass; it is only worded here.
    ///
    /// # Errors
    ///
    /// Any error of the flush (a domain the person left, an unreadable queue).
    pub fn sync_now(&self, write_back: bool) -> Result<SyncNowVm, FilesError> {
        let mut rearmed = false;
        for drive in self.person_drives()? {
            if self.file_list_state(&drive.name)? == crate::tree::FileListState::Unavailable {
                let key = keeper_files_api::ids::drive_key(&self.at.domain, &drive.name);
                self.source
                    .replica
                    .subscribe(keeper_ports::Unit::of(crate::DRIVE_VARIABLE, &key))?;
                rearmed = true;
            }
        }
        if rearmed {
            self.source.replica.sync_now();
        }
        let reports = self.flush_for_sync(true)?;
        let tally = tally(&reports);
        let state = self.source.replica.state();
        let round = if state.link == LinkState::Connected && state.outbox == 0 {
            match self.on_round() {
                Ok(_) => RoundRan::Ran,
                Err(error) => RoundRan::Failed(error.to_string()),
            }
        } else {
            RoundRan::WaitsForServer
        };
        let waiting = count(self.pending()?.len());
        Ok(SyncNowVm {
            domain: self.at.domain.clone(),
            sent: tally.sent,
            waiting,
            refused: tally.refused,
            dropped: tally.dropped,
            sentence: sync_now_sentence(tally, waiting, write_back, &round),
        })
    }

    /// This domain's part of the Sync view. `write_back` reads a drive's
    /// write-back card (the shell keeps them); `link` is what the shell
    /// knows of the domain's link.
    ///
    /// # Errors
    ///
    /// Any error reading the drives, the queue, or a drive's card.
    pub fn sync_view(
        &self,
        display_name: &str,
        writes: Option<Writes>,
        link: LinkFacts,
        write_back: &dyn Fn(&str) -> Option<WriteBackVm>,
    ) -> Result<DomainSyncVm, FilesError> {
        let drives = self.person_drives()?;
        let arriving = self.drives_pending(&drives)?;
        let base = keeper_ports::WindowBase::along(crate::DRIVE_VARIABLE);
        let window = self.source.replica.window_state(&base)?;
        let revoked = self.source.replica.revoked_units(&base)?;
        let queue = queue_vm(&self.pending()?);
        let (mut all_unreadable, scan_incomplete) = match self.unreadable_drafts_scan() {
            Ok(scan) => (scan.items, scan.incomplete),
            Err(error) => {
                tracing::warn!(
                    %error,
                    domain = %self.at.domain,
                    "files: unreadable drafts could not be scanned for sync view"
                );
                (Vec::new(), true)
            }
        };
        let mut out = Vec::with_capacity(drives.len());
        for drive in &drives {
            let mut drive_unreadable = Vec::new();
            let mut remaining = Vec::with_capacity(all_unreadable.len());
            for item in all_unreadable {
                if item.drive.as_deref() == Some(drive.name.as_str()) {
                    drive_unreadable.push(item);
                } else {
                    remaining.push(item);
                }
            }
            all_unreadable = remaining;
            let mut card = self.drive_card_with_unreadable(&drive.name, drive_unreadable)?;
            card.write_back = write_back(&drive.name);
            let key = keeper_files_api::ids::drive_key(&self.at.domain, &drive.name);
            let is_list_warning = |warning: Option<&str>| {
                matches!(
                    warning,
                    Some(
                        crate::writeback::LIST_ARRIVING_SENTENCE
                            | crate::writeback::LIST_UNAVAILABLE_SENTENCE
                    )
                )
            };
            let is_arriving = match self.file_list_state(&drive.name)? {
                crate::tree::FileListState::Whole => {
                    if let Some(wb) = card.write_back.as_mut() {
                        if is_list_warning(wb.warning.as_deref()) {
                            wb.warning = None;
                        }
                    }
                    false
                }
                crate::tree::FileListState::Arriving => {
                    if let Some(wb) = card.write_back.as_mut() {
                        if is_list_warning(wb.warning.as_deref()) {
                            wb.warning = None;
                        }
                    }
                    true
                }
                crate::tree::FileListState::Unavailable => {
                    let wb_unavailable = card
                        .write_back
                        .as_ref()
                        .and_then(|wb| wb.warning.as_deref())
                        == Some(crate::writeback::LIST_UNAVAILABLE_SENTENCE);
                    let not_subscribed_yet = !wb_unavailable
                        && window.units.is_empty()
                        && !revoked.iter().any(|unit| unit == &key)
                        && arriving.contains(&drive.name);
                    if not_subscribed_yet {
                        if let Some(wb) = card.write_back.as_mut() {
                            if is_list_warning(wb.warning.as_deref()) {
                                wb.warning = None;
                            }
                        }
                        true
                    } else {
                        if let Some(wb) = card.write_back.as_mut() {
                            if wb.warning.as_deref()
                                == Some(crate::writeback::LIST_ARRIVING_SENTENCE)
                            {
                                wb.warning = None;
                            }
                        }
                        if card.warning.is_none()
                            && card
                                .write_back
                                .as_ref()
                                .is_none_or(|wb| wb.warning.is_none())
                        {
                            card.warning =
                                Some(crate::writeback::LIST_UNAVAILABLE_SENTENCE.to_owned());
                        }
                        false
                    }
                }
            };
            if scan_incomplete {
                card.warning = crate::unreadable_drafts::append_warning(
                    card.warning,
                    crate::unreadable_drafts::UNREADABLE_SCAN_WARNING,
                );
            }
            out.push(drive_vm(card, is_arriving));
        }
        let mut vm = domain_vm(&self.at.domain, display_name, writes, link, None);
        vm.no_drive = out.is_empty().then(|| DOMAIN_NO_DRIVE_SENTENCE.to_owned());
        if scan_incomplete && out.is_empty() && vm.error.is_none() {
            vm.error = Some(crate::unreadable_drafts::UNREADABLE_SCAN_WARNING.to_owned());
        }
        vm.queue = queue;
        vm.drives = out;
        vm.unreadable_drafts = all_unreadable;
        Ok(vm)
    }
}

/// What is told of a domain whose copy does not open: why (`said`), and the saves of files that
/// wait beside the copy in `layout`'s own queue, which reads without it. A queue that does not
/// read is never told as an empty one.
#[must_use]
pub fn unopened_sentence(said: &str, layout: &Layout) -> String {
    match crate::queue::Queue::new(layout.queue_file.clone()).load() {
        Ok(waiting) if waiting.is_empty() => said.to_owned(),
        Ok(waiting) if waiting.len() == 1 => format!("{said} 1 save of a file waits beside it."),
        Ok(waiting) => format!("{said} {} saves of files wait beside it.", waiting.len()),
        Err(_) => format!("{said} What waits beside it does not read either."),
    }
}

/// A held domain that could not be read now: listed with `error`, never
/// dropped.
#[must_use]
pub fn unreadable_domain(
    domain: &str,
    display_name: &str,
    writes: Option<Writes>,
    link: LinkFacts,
    error: String,
) -> DomainSyncVm {
    domain_vm(domain, display_name, writes, link, Some(error))
}

/// A domain the person left that still has unreadable drafts or `.copy` files on this device
/// (story 0.9): kept visible on the Sync view so the person can save or delete them after leaving
/// and across restarts.
#[must_use]
pub fn left_domain_with_unreadable_drafts(
    domain: &str,
    display_name: &str,
    unreadable_drafts: Vec<UnreadableDraftVm>,
) -> DomainSyncVm {
    left_domain_with_unreadable_scan(domain, display_name, unreadable_drafts, false)
}

/// A domain the person left that still holds unreadable drafts/copies or whose live-drafts scan
/// failed/was incomplete (story 0.9): kept visible on the Sync view with
/// [`crate::unreadable_drafts::UNREADABLE_SCAN_WARNING`] when `scan_incomplete` is `true` so
/// Sync never silently drops a failed left-domain scan.
#[must_use]
pub fn left_domain_with_unreadable_scan(
    domain: &str,
    display_name: &str,
    unreadable_drafts: Vec<UnreadableDraftVm>,
    scan_incomplete: bool,
) -> DomainSyncVm {
    let link_sentence = if unreadable_drafts.is_empty() && scan_incomplete {
        LEFT_DOMAIN_SENTENCE
    } else {
        LEFT_DOMAIN_UNREADABLE_SENTENCE
    };
    let error =
        scan_incomplete.then(|| crate::unreadable_drafts::UNREADABLE_SCAN_WARNING.to_owned());
    DomainSyncVm {
        domain: domain.to_owned(),
        display_name: display_name.to_owned(),
        writable: false,
        writes_sentence: String::new(),
        link: SyncLink::Stopped,
        link_sentence: link_sentence.to_owned(),
        outbox: 0,
        queue: queue_vm(&[]),
        drives: Vec::new(),
        no_drive: None,
        error,
        unreadable_drafts,
        left: true,
    }
}

/// The view from the server's line and each domain's part.
#[must_use]
pub fn overview(
    server: Option<String>,
    server_sentence: String,
    domains: Vec<DomainSyncVm>,
) -> DrivesSyncVm {
    let empty = domains
        .iter()
        .all(|domain| {
            domain.drives.is_empty()
                && domain.error.is_none()
                && domain.unreadable_drafts.is_empty()
        })
        .then(|| NO_DRIVE_SENTENCE.to_owned());
    DrivesSyncVm {
        server,
        server_sentence,
        domains,
        empty,
    }
}

fn domain_vm(
    domain: &str,
    display_name: &str,
    writes: Option<Writes>,
    link: LinkFacts,
    error: Option<String>,
) -> DomainSyncVm {
    let writes_sentence = match writes {
        Some(Writes::Open) => OPEN_WRITES_SENTENCE,
        Some(Writes::Shadow) => SHADOW_WRITES_SENTENCE,
        None => NO_FILES_WRITES_SENTENCE,
    };
    DomainSyncVm {
        domain: domain.to_owned(),
        display_name: display_name.to_owned(),
        writable: crate::readonly::write_verdict(writes).writable,
        writes_sentence: writes_sentence.to_owned(),
        link: link.link,
        link_sentence: link.sentence,
        outbox: link.outbox,
        queue: queue_vm(&[]),
        drives: Vec::new(),
        no_drive: None,
        error,
        unreadable_drafts: Vec::new(),
        left: false,
    }
}

fn queue_vm(pending: &[crate::queue::Pending]) -> QueueVm {
    let bytes = pending.iter().map(|put| put.size).sum();
    let waiting = count(pending.len());
    let sentence = (waiting > 0).then(|| {
        format!(
            "{} {} to be sent ({}).",
            capitalised(&files(waiting, "file")),
            if waiting == 1 { "waits" } else { "wait" },
            bytes_text(bytes)
        )
    });
    QueueVm {
        count: waiting,
        bytes,
        sentence,
        items: pending
            .iter()
            .map(|put| {
                let sentence = match (&put.refused, &put.body) {
                    (None, _) if put.again.is_some() => format!(
                        "The server could not take it ({}). It stays here and is sent again \
                         within an hour.",
                        put.again.as_ref().map_or("", |again| again.code.as_str())
                    ),
                    (None, _) if put.unseen_holder.is_some() => {
                        crate::writeback::NAME_TAKEN_UNSEEN_SENTENCE.to_owned()
                    }
                    (Some(reason), _) if reason == crate::put::FOLDER_AT_NAME => {
                        crate::writeback::NAME_SENTENCE.to_owned()
                    }
                    (Some(reason), _) if reason == crate::put::ALREADY_COPIED => {
                        crate::writeback::ALREADY_COPIED_SENTENCE.to_owned()
                    }
                    (Some(reason), _) => format!(
                        "The server refused it ({reason}). It stays here and goes again with \
                         the next sync."
                    ),
                    (None, None) => QUEUED_SENT_SENTENCE.to_owned(),
                    (None, Some(_)) => QUEUED_WAITING_SENTENCE.to_owned(),
                };
                QueuedPutVm {
                    request_id: put.request_id.clone(),
                    drive: put.drive.clone(),
                    name: put.place().1.to_owned(),
                    size: bytes_text(put.size),
                    refused: put.refused.is_some() || put.again.is_some(),
                    sentence,
                }
            })
            .collect(),
    }
}

fn drive_vm(card: DriveCardVm, arriving: bool) -> DriveSyncVm {
    use keeper_files_api::local::ReleaseMode;

    let folder_line = card
        .folder
        .clone()
        .unwrap_or_else(|| NO_FOLDER_SENTENCE.to_owned());
    let holdings_sentence = format!(
        "{} on this device ({}) · {} pinned",
        capitalised(&files(card.materialized, "file")),
        bytes_text(card.materialized_bytes),
        card.pinned
    );
    let release_sentence = match &card.mode {
        None => "Release: automatic".to_owned(),
        Some(ReleaseMode::Off) => "Release: off".to_owned(),
        Some(ReleaseMode::Manual) => "Release: only when you ask".to_owned(),
        Some(ReleaseMode::Scheduled { slot }) => format!("Release: daily at {slot}"),
    };
    let upload = card
        .write_back
        .as_ref()
        .and_then(|wb| wb.uploading.as_ref())
        .map(|up| DriveUploadProgressVm {
            path: up.path.clone(),
            done: up.done,
            total: up.total,
            percent: percent(up.done, up.total),
            sentence: up.sentence.clone(),
        });
    DriveSyncVm {
        drive: card.drive.clone(),
        folder_line,
        has_folder: card.folder.is_some(),
        holdings_sentence,
        release_sentence,
        arriving: arriving.then(|| ARRIVING_SENTENCE.to_owned()),
        upload,
        card,
    }
}

fn percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 100;
    }
    let pct = u128::from(done.min(total)) * 100 / u128::from(total);
    u8::try_from(pct).unwrap_or(100)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn files(n: u32, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Bytes as a person reads them: `B`, whole `KB`, one decimal of `MB` and
/// `GB` (1024-based, as keeper's other size lines).
#[must_use]
pub fn bytes_text(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    let tenths = |unit: u64| {
        let t = u128::from(bytes) * 10 / u128::from(unit);
        format!("{}.{}", t / 10, t % 10)
    };
    if bytes >= GB {
        format!("{} GB", tenths(GB))
    } else if bytes >= MB {
        format!("{} MB", tenths(MB))
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{Pending, PendingBody, PendingOp};
    use crate::writeback::UploadingVm;

    fn link(link: SyncLink, outbox: u32) -> LinkFacts {
        LinkFacts {
            link,
            sentence: "Connected.".to_owned(),
            outbox,
        }
    }

    fn pending(name: &str, size: u64, body: Option<PendingBody>, refused: Option<&str>) -> Pending {
        Pending {
            request_id: format!("req-{name}"),
            drive: "notes".to_owned(),
            op: PendingOp::Create {
                entry_id: format!("e-{name}"),
                parent_id: "root".to_owned(),
                name: name.to_owned(),
            },
            content_id: "sha256:00".to_owned(),
            size,
            mtime_ms: None,
            body,
            conflict_of: None,
            recreates: false,
            refused: refused.map(str::to_owned),
            written: false,
            landed: false,
            domain: None,
            membership: None,
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        }
    }

    fn card(folder: Option<&str>) -> DriveCardVm {
        DriveCardVm {
            domain: "tgdrive".to_owned(),
            drive: "notes".to_owned(),
            folder: folder.map(str::to_owned),
            mode: None,
            mode_sentence: None,
            materialized: 1,
            materialized_bytes: 2048,
            pinned: 3,
            warning: None,
            error: None,
            write_back: None,
            held: None,
            unreadable_drafts: Vec::new(),
        }
    }

    #[test]
    fn bytes_are_worded_in_keepers_units() {
        assert_eq!(bytes_text(0), "0 B");
        assert_eq!(bytes_text(1023), "1023 B");
        assert_eq!(bytes_text(1536), "1 KB");
        assert_eq!(bytes_text(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
        assert_eq!(bytes_text(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn the_queue_says_how_many_wait_and_why_each_waits() {
        let source = Some(PendingBody::Source("/tmp/a".into()));
        let queue = queue_vm(&[
            pending("a.txt", 1024, source, None),
            pending("b.txt", 2048, None, None),
            pending("c.txt", 0, None, Some("name taken")),
        ]);
        assert_eq!(queue.count, 3);
        assert_eq!(queue.bytes, 3072);
        assert_eq!(
            queue.sentence.as_deref(),
            Some("3 files wait to be sent (3 KB).")
        );
        assert_eq!(queue.items[0].sentence, QUEUED_WAITING_SENTENCE);
        assert_eq!(queue.items[1].sentence, QUEUED_SENT_SENTENCE);
        assert!(queue.items[2].refused);
        assert!(queue.items[2].sentence.contains("name taken"));
        let mut unseen = pending("d.txt", 12, None, None);
        unseen.unseen_holder = Some(crate::queue::UnseenHolder {
            holder_id: Some("h1".to_owned()),
            since_ms: 1,
            non_live_mark: None,
        });
        let unseen_queue = queue_vm(&[unseen]);
        assert!(!unseen_queue.items[0].refused);
        assert_eq!(
            unseen_queue.items[0].sentence,
            crate::writeback::NAME_TAKEN_UNSEEN_SENTENCE
        );
        assert_eq!(
            queue_vm(&[pending("a.txt", 10, None, None)])
                .sentence
                .as_deref(),
            Some("1 file waits to be sent (10 B).")
        );
        assert_eq!(queue_vm(&[]).sentence, None);
    }

    #[test]
    fn a_drive_without_a_folder_says_so_and_cannot_be_shown() {
        let vm = drive_vm(card(None), true);
        assert_eq!(vm.folder_line, NO_FOLDER_SENTENCE);
        assert!(!vm.has_folder);
        assert_eq!(vm.arriving.as_deref(), Some(ARRIVING_SENTENCE));
        assert_eq!(
            vm.holdings_sentence,
            "1 file on this device (2 KB) · 3 pinned"
        );
        assert_eq!(vm.release_sentence, "Release: automatic");
        let with = drive_vm(card(Some("/Users/ana/Drive")), false);
        assert_eq!(with.folder_line, "/Users/ana/Drive");
        assert!(with.has_folder);
        assert_eq!(with.arriving, None);
    }

    #[test]
    fn an_upload_in_flight_becomes_a_bar_that_never_passes_full() {
        let mut c = card(Some("/d"));
        c.write_back = Some(WriteBackVm {
            domain: "tgdrive".to_owned(),
            drive: "notes".to_owned(),
            warning: None,
            error: None,
            problems: Vec::new(),
            settling: Vec::new(),
            uploading: Some(UploadingVm {
                path: "big.mov".to_owned(),
                done: 250,
                total: 1000,
                sentence: "Uploading.".to_owned(),
            }),
            conflicts: Vec::new(),
            undeleted: 0,
            queued: Vec::new(),
            unlooked: false,
        });
        let up = drive_vm(c, false).upload.expect("upload");
        assert_eq!(up.percent, 25);
        assert_eq!(percent(5, 0), 100);
        assert_eq!(percent(2000, 1000), 100);
    }

    #[test]
    fn an_unreadable_domain_is_listed_with_its_reason_and_the_view_is_not_empty() {
        let bad = unreadable_domain(
            "neuradrive",
            "Neuradrive",
            Some(Writes::Open),
            LinkFacts::not_held(),
            "This device holds no copy of neuradrive.".to_owned(),
        );
        assert!(bad.writable);
        assert_eq!(bad.link, SyncLink::Stopped);
        assert_eq!(bad.link_sentence, NOT_HELD_SENTENCE);
        let view = overview(None, "No server is set.".to_owned(), vec![bad]);
        assert_eq!(view.domains.len(), 1);
        assert_eq!(view.empty, None);
        assert_eq!(
            overview(None, String::new(), Vec::new()).empty.as_deref(),
            Some(NO_DRIVE_SENTENCE)
        );
    }

    #[test]
    fn a_left_domain_with_unreadable_drafts_keeps_the_view_non_empty() {
        let draft = UnreadableDraftVm {
            id: "broken.copy".to_owned(),
            domain: "old".to_owned(),
            kind: crate::unreadable_drafts::UnreadableDraftKind::Copy,
            drive: None,
            entry_id: None,
            path: None,
            byte_len: 128,
            size: "128 B".to_owned(),
            sentence: crate::unreadable_drafts::UNREADABLE_COPY_DOMAIN_SENTENCE.to_owned(),
        };
        let left = left_domain_with_unreadable_drafts("old", "Old", vec![draft.clone()]);
        assert!(left.left);
        assert_eq!(left.link, SyncLink::Stopped);
        assert_eq!(left.link_sentence, LEFT_DOMAIN_UNREADABLE_SENTENCE);
        assert_eq!(left.error, None);
        assert_eq!(left.unreadable_drafts.len(), 1);
        let view = overview(None, String::new(), vec![left]);
        assert_eq!(view.empty, None);

        let failed_only = left_domain_with_unreadable_scan("old", "Old", Vec::new(), true);
        assert!(failed_only.left);
        assert_eq!(failed_only.link, SyncLink::Stopped);
        assert_eq!(failed_only.link_sentence, LEFT_DOMAIN_SENTENCE);
        assert!(failed_only.unreadable_drafts.is_empty());
        assert_eq!(
            failed_only.error.as_deref(),
            Some(crate::unreadable_drafts::UNREADABLE_SCAN_WARNING)
        );
        assert_eq!(overview(None, String::new(), vec![failed_only]).empty, None);

        let partial = left_domain_with_unreadable_scan("old", "Old", vec![draft], true);
        assert!(partial.left);
        assert_eq!(partial.link_sentence, LEFT_DOMAIN_UNREADABLE_SENTENCE);
        assert_eq!(partial.unreadable_drafts.len(), 1);
        assert_eq!(
            partial.error.as_deref(),
            Some(crate::unreadable_drafts::UNREADABLE_SCAN_WARNING)
        );
    }

    #[test]
    fn a_shadow_domain_is_read_only_and_an_unknown_one_has_no_files() {
        let shadow = domain_vm(
            "d",
            "D",
            Some(Writes::Shadow),
            link(SyncLink::Connected, 0),
            None,
        );
        assert!(!shadow.writable);
        assert_eq!(shadow.writes_sentence, SHADOW_WRITES_SENTENCE);
        let none = domain_vm("d", "D", None, link(SyncLink::Offline, 2), None);
        assert!(!none.writable);
        assert_eq!(none.writes_sentence, NO_FILES_WRITES_SENTENCE);
        assert_eq!(none.outbox, 2);
    }

    /// Beside a copy that does not open the queue of saves still reads: it says how many, and one
    /// that does not read is no empty one.
    #[test]
    fn a_copy_that_does_not_open_still_says_what_waits_beside_it() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(dir.path());
        let told = || unopened_sentence("Closed.", &layout);
        assert_eq!(told(), "Closed.");
        let one = pending("a.md", 1, None, None);
        let write = |all: &[&Pending]| {
            let all = serde_json::to_vec(all).expect("json");
            std::fs::write(&layout.queue_file, all).expect("written");
        };
        write(&[&one]);
        assert_eq!(told(), "Closed. 1 save of a file waits beside it.");
        write(&[&one, &one]);
        assert_eq!(told(), "Closed. 2 saves of files wait beside it.");
        std::fs::write(&layout.queue_file, b"{").expect("written");
        assert_eq!(told(), "Closed. What waits beside it does not read either.");
    }

    #[test]
    fn sync_now_says_what_each_step_did() {
        assert_eq!(
            sync_now_sentence(FlushTally::default(), 0, true, &RoundRan::Ran),
            "Nothing was waiting to be sent. The drive folders are being checked for changes. \
             Pinned files are up to date."
        );
        assert_eq!(
            sync_now_sentence(
                FlushTally {
                    sent: 2,
                    refused: 1,
                    dropped: 1
                },
                3,
                false,
                &RoundRan::WaitsForServer
            ),
            "Sent 2 waiting files. 3 files still wait for the network. The server refused 1 \
             file; it goes again with the next sync. 1 waiting file no longer sent: the file \
             changed or is gone. Pinned files are brought up to date once the server has every \
             change."
        );
        assert!(sync_now_sentence(
            FlushTally::default(),
            1,
            false,
            &RoundRan::Failed("disk".into())
        )
        .contains("1 file still waits for the network."));
    }

    #[test]
    fn a_flush_is_tallied_by_outcome() {
        let report = |outcome| PutReport {
            request_id: String::new(),
            waited_as: String::new(),
            entry_id: String::new(),
            content_id: String::new(),
            size: 0,
            outcome,
            bytes_sent: 0,
            parts_sent: 0,
            parts_skipped: 0,
            held: false,
            revision: None,
        };
        let t = tally(&[
            report(PutOutcome::Accepted),
            report(PutOutcome::Recreated {
                of: "a".into(),
                entry_id: "b".into(),
            }),
            report(PutOutcome::Queued),
            report(PutOutcome::Refused {
                reason: "no".into(),
            }),
            report(PutOutcome::Dropped(crate::Dropped::SourceGone)),
        ]);
        assert_eq!(
            t,
            FlushTally {
                sent: 2,
                refused: 1,
                dropped: 1
            }
        );
    }
}
