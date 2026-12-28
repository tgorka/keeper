//! What another program recorded is transcribed by itself (D-73): the shell's half, a
//! call site over `keeper_hq_client::arrivals`, which decides what is due,
//! when it may start and what may be removed.
//!
//! Every [`EVERY`] a Mac that transcribes reads the person's own drives, from their
//! rows ([`keeper_daemon::window::arrivals`], in daemon mode over the pair), and
//! starts at most one job on the queue every transcription shares. The job is an
//! ordinary one that nobody watches, and gives way to a recording and to a person.
//!
//! What was tried and what was written is kept in [`LEDGER_FILE`] in the data
//! directory: this Mac's alone, and no setting.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_core::platform::Platform;
use keeper_core::vm::{IpcError, RecordingHitVm};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_daemon::{arrivals_here::Place, window::arrivals::UnboundDrive};
use keeper_files::recordings::{Arrival, Holding};
use keeper_hq_client::arrivals::{
    due, on_mains, only_ours, DriveArrivals, Due, Ended, Ledger, Moment, Step, Wrote,
};
use keeper_recordings::archive_recordings::KnownRoot;
use keeper_recordings::transcription::vm::{ArrivalsDriveVm, ArrivalsVm};
use keeper_settings::transcriber::{self, Word};
use sha2::{Digest as _, Sha256};
use tauri::{AppHandle, Manager, State};

use crate::ipc::AppState;
use crate::transcribe_ipc as jobs;

/// How often the drives are read. A recording waits for nobody.
const EVERY: Duration = Duration::from_secs(5 * 60);

/// The first read after a start leaves the start alone.
const AT_FIRST: Duration = Duration::from_secs(60);

const LEDGER_FILE: &str = "transcription-arrivals.json";

/// The account has no record of this Mac yet.
const NOT_BOUND: &str = "Your account does not know this Mac yet. It will once keeper has \
     synced with it.";

/// Who transcribes for a drive is changed by its person alone.
const SIGN_IN_FIRST: &str = "Sign in to your account first.";

/// Whether this Mac has an account and nobody is signed in to it.
fn signed_out(platform: &dyn Platform, dir: &Path) -> bool {
    crate::account_ipc::current_preview_principal_readonly(platform, dir)
        == Ok(crate::account_move::PreviewPrincipal::SignedOut)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which recording a job transcribes by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arriving {
    /// This device's id, which the drive was named for.
    pub device: String,
    /// The drive's id.
    pub drive: String,
    /// The recording's identity.
    pub id: String,
    /// Verified principal that authorized this job when it was queued, so a
    /// different account reusing the same install `settings-device-id` cannot
    /// pass worker checkpoints (Round 10, P1 #4).
    pub principal: crate::account_move::PreviewPrincipal,
    /// `account_ipc::account_generation()` captured when this job was queued.
    pub account_gen: u64,
}

// ---------------------------------------------------------------------------
// The ledger
// ---------------------------------------------------------------------------

static LEDGER: Mutex<Option<Ledger>> = Mutex::new(None);
/// Set when a locked-store completion clears an in-memory running mark without
/// touching disk; flushed on the next unlocked `with_ledger` call (Round 10, P1 #4).
static LEDGER_DIRTY: AtomicBool = AtomicBool::new(false);

/// The ledger on disk. One that cannot be read is begun anew: at worst a recording is
/// tried twice more, and a text that was left behind stays.
fn stored(dir: &Path) -> Ledger {
    let read = match std::fs::read_to_string(dir.join(LEDGER_FILE)) {
        Ok(text) => Ledger::read(&text).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ledger::default(),
        Err(error) => Err(error.to_string()),
    };
    read.unwrap_or_else(|error| {
        tracing::warn!(%error, "transcription: what was tried by itself does not read; it is begun anew");
        Ledger::default()
    })
}

/// Uses the ledger, and keeps what changed in it (deferring disk persistence
/// whenever the protected store is locked so locked cancellation never writes
/// `transcription-arrivals.json`, Round 10 P1 #4).
fn with_ledger<T>(dir: &Path, with: impl FnOnce(&mut Ledger) -> T) -> T {
    let mut held = lock(&LEDGER);
    if !crate::ipc::state::may_work_now(dir) {
        if let Some(ledger) = held.as_mut() {
            let before = ledger.clone();
            let answer = with(ledger);
            if *ledger != before {
                LEDGER_DIRTY.store(true, Ordering::SeqCst);
            }
            return answer;
        }
        // Never cache an unhydrated default ledger while locked; once unlocked,
        // the next call loads the real on-disk ledger from `stored(dir)`.
        let mut transient = Ledger::default();
        return with(&mut transient);
    }
    let ledger = held.get_or_insert_with(|| stored(dir));
    let before = ledger.clone();
    let answer = with(ledger);
    let changed = *ledger != before;
    if changed || LEDGER_DIRTY.swap(false, Ordering::SeqCst) {
        let kept = ledger
            .text()
            .map_err(|error| error.to_string())
            .and_then(|text| {
                jobs::write_atomic(&dir.join(LEDGER_FILE), text.as_bytes())
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = kept {
            LEDGER_DIRTY.store(true, Ordering::SeqCst);
            tracing::warn!(%error, "transcription: what was tried by itself was not kept");
        }
    }
    answer
}

/// Puts on each row why this Mac left its transcript to a person.
pub(crate) fn mark(dir: &Path, roots: &[KnownRoot], rows: &mut [RecordingHitVm]) {
    if !jobs::transcription_supported() {
        return;
    }
    with_ledger(dir, |ledger| mark_with(ledger, roots, rows));
}

fn mark_with(ledger: &Ledger, roots: &[KnownRoot], rows: &mut [RecordingHitVm]) {
    for row in rows {
        let (Some(outside), None) = (&row.outside, &row.transcript) else {
            continue;
        };
        // The drive its folder is in: the same recording may stand in another one.
        let drive = roots
            .iter()
            .filter(|root| Path::new(&row.absolute_path).starts_with(&root.root))
            .max_by_key(|root| root.root.components().count())
            .and_then(|root| root.profile_id.as_deref());
        let why = drive.and_then(|of| ledger.waits(of, &row.session_id, outside.revision));
        row.transcription_failed = why.map(str::to_owned);
    }
}

/// keeper wrote a transcript beside the recording `id` in `folder`: `files` by name and
/// bytes. Only a recording in a drive can be taken back by its source.
pub(crate) fn wrote(dir: &Path, folder: &Path, id: &str, files: &[(String, Vec<u8>)]) {
    let Some((held, folder)) = crate::files_drives::locate(folder) else {
        return;
    };
    let wrote = Wrote {
        drive: held.id(),
        id: id.to_owned(),
        folder,
        files: files
            .iter()
            .map(|(name, bytes)| (name.clone(), content_id(bytes)))
            .collect(),
    };
    with_ledger(dir, |ledger| ledger.wrote(wrote));
}

/// `bytes` as a drive's rows name them.
fn content_id(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut id = String::from("sha256:");
    for byte in Sha256::digest(bytes) {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

// ---------------------------------------------------------------------------
// The drives
// ---------------------------------------------------------------------------

/// This device's id among the person's; `None` without an account, or before the
/// account has a record of it.
///
/// In daemon mode, asks `keeperd` via window-only `account_settings_bound_device`
/// so fresh daemon installs bound by `keeperd` (with no `account.<id>.device_id`
/// row in `keeper.db`) and adopted bindings work immediately. In embedded mode,
/// prefers the live `settings_devices` binding on the open personal domain
/// replica before falling back to `keeper.db`'s cached binding.
fn resolve_embedded_device_for_principal(
    dir: &Path,
    account: &str,
    principal: &crate::account_move::PreviewPrincipal,
) -> Option<String> {
    // Validate principal-scoped consent AND active pairing ownership FIRST
    // before inspecting either a live `settings_owner` replica grant or any
    // legacy cached `account.<id>.device_id` row, so a surviving grant or
    // cached ID after an account switch/crash can never leak the previous
    // person's device binding (P1 #6, Round 9 P0 #1).
    let hq = crate::hq_ipc::service();
    let ownership = hq.as_ref().map(|service| service.pairing_ownership());
    let expected_subject =
        crate::account_ipc::expected_subject_for_pairing(principal, ownership.as_ref());
    let opted_in = expected_subject.as_ref().is_some_and(|expected| {
        crate::account_move::preview_opt_in_decision_for_expected(dir, expected.as_deref())
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    });
    // A device that transcribes some drive by itself does so by its own list, without
    // the preview.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let listed = crate::account_ipc::arrivals_list(dir, principal, hq.as_deref())
        .ok()
        .filter(keeper_daemon::arrivals_here::ArrivalsHere::any_on)
        .map(|list| list.device);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let listed: Option<String> = None;
    if !opted_in && listed.is_none() {
        return None;
    }
    if let Some(hq) = hq {
        let personal = hq
            .domains()
            .borrow()
            .domains
            .iter()
            .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
            .map(|entry| entry.name.clone());
        if let Some(link) = personal.and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
        {
            let granted = link
                .source
                .replica
                .granted(keeper_settings::records::VALUES, "settings_owner")
                .unwrap_or_default();
            if granted.iter().any(|owner| owner == &link.source.actor) {
                return keeper_settings::device::devices(
                    link.source.replica.as_ref(),
                    &link.source.actor,
                )
                .ok()
                .and_then(|rows| {
                    rows.into_iter()
                        .find(|row| row.client_id == link.source.client)
                        .map(|row| row.device_id)
                });
            }
        }
    }
    // Never fall back to unverified legacy `account.<id>.device_id`: use ONLY
    // the active pairing's replica binding above or the subject-verified
    // `account.settings_bound_device_id` cache (Round 11, Finding #1).
    let _ = account;
    if !opted_in {
        return listed;
    }
    crate::account_move::preview_bound_device_decision_for_expected(
        dir,
        expected_subject.flatten().as_deref(),
    )
    .ok()
    .flatten()
}

fn this_device_at(platform: &dyn Platform, dir: &Path, account_toml: &Path) -> Option<String> {
    if !crate::ipc::state::may_work_now(dir) {
        return None;
    }
    let account =
        keeper_core::org_account::descriptor::load_readonly_nofollow(account_toml).ok()??;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return match crate::relay::call_blocking_as::<Option<String>>(
            "account_settings_bound_device",
            serde_json::json!({}),
        ) {
            Ok(Some(id)) if !id.trim().is_empty() => Some(id),
            _ => None,
        };
    }
    let principal =
        crate::account_ipc::current_preview_principal_at(platform, account_toml).ok()?;
    resolve_embedded_device_for_principal(dir, &account.id, &principal)
}

fn this_device(platform: &dyn Platform, dir: &Path) -> Option<String> {
    this_device_at(platform, dir, &crate::account_ipc::descriptor_path(dir))
}

/// One drive as it was read: [`keeper_daemon::window::arrivals::ArrivalsDrive`], which
/// a phone's build has not.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
#[derive(Debug, Clone)]
struct Drive {
    id: String,
    name: String,
    folder: PathBuf,
    words: Vec<Word>,
    named: Option<String>,
    /// This Mac transcribes what arrives there.
    here: bool,
    arrivals: Option<Vec<Arrival>>,
    holdings: BTreeMap<String, Vec<Holding>>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod drives {
    use keeper_core::platform::Platform;
    use keeper_daemon::window::arrivals::{self, ArrivalsAsk, ArrivalsDrive, UnboundDrive};

    use super::{this_device, Drive, NOT_BOUND};

    /// The person's own drives on this Mac; with `recordings`, what arrived in those
    /// it is named for, and what each of `folders` holds.
    pub(super) fn read(
        platform: &dyn Platform,
        dir: &std::path::Path,
        device: &str,
        recordings: bool,
        folders: Vec<(String, String)>,
    ) -> Result<Vec<Drive>, String> {
        let ask = ArrivalsAsk {
            device: device.to_owned(),
            recordings,
            folders,
        };
        let read = asked(platform, dir, &ask)?.into_iter().map(|of| Drive {
            id: of.id,
            name: of.name,
            folder: of.folder,
            words: of.words,
            named: of.named,
            here: of.here,
            arrivals: of.arrivals,
            holdings: of.holdings,
        });
        Ok(read.collect())
    }

    fn asked(
        platform: &dyn Platform,
        dir: &std::path::Path,
        ask: &ArrivalsAsk,
    ) -> Result<Vec<ArrivalsDrive>, String> {
        if !crate::ipc::state::may_work_now(dir) {
            return Err(crate::ipc::state::locked_sentence().to_owned());
        }
        if crate::hq_ipc::in_daemon_mode() {
            let args = serde_json::to_value(ask).map_err(|error| error.to_string())?;
            return crate::relay::call_blocking_as("arrivals_read", args)
                .map_err(|error| error.message);
        }
        if this_device(platform, dir).as_deref() != Some(ask.device.as_str()) {
            return Err(NOT_BOUND.to_owned());
        }
        let service = crate::hq_ipc::service()
            .ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
        let open = |domain: &str| crate::files_readonly_ipc::read_here(&service, domain);
        // `settings_owner` is asked for by the account's own sync, the preview and the
        // switch; reading never subscribes.
        let principal = crate::account_ipc::current_preview_principal_readonly(platform, dir)
            .map_err(|()| NOT_BOUND.to_owned())?;
        let list = crate::account_ipc::arrivals_list(dir, &principal, Some(&service))?;
        arrivals::read_with_subscribe(&service, open, ask, &list, false)
    }

    pub(super) fn say(
        platform: &dyn Platform,
        dir: &std::path::Path,
        device: &str,
        drive: &str,
        transcribes: bool,
        now_ms: i64,
    ) -> Result<(), String> {
        if !crate::ipc::state::may_work_now(dir) {
            return Err(crate::ipc::state::locked_sentence().to_owned());
        }
        if crate::hq_ipc::in_daemon_mode() {
            let args = serde_json::json!({
                "device": device, "drive": drive, "transcribes": transcribes,
            });
            return crate::relay::call_blocking("arrivals_say", args)
                .map(drop)
                .map_err(|error| error.message);
        }
        if this_device(platform, dir).as_deref() != Some(device) {
            return Err(NOT_BOUND.to_owned());
        }
        let service = crate::hq_ipc::service()
            .ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
        let open = |domain: &str| crate::files_readonly_ipc::read_here(&service, domain);
        let reference = arrivals::reference_of(&service, open, drive)?;
        crate::account_ipc::keep_arrivals_word(
            platform,
            dir,
            &service,
            Some(device),
            &reference,
            transcribes,
            || {
                arrivals::say_with_subscribe(
                    &service,
                    open,
                    device,
                    drive,
                    transcribes,
                    now_ms,
                    false,
                )
                .map(drop)
            },
        )
    }

    /// The person's own drives where their account has no record of this Mac, and why
    /// those turned on do not run, where that is so.
    pub(super) fn unbound(
        platform: &dyn Platform,
        dir: &std::path::Path,
    ) -> Result<(Option<String>, Vec<UnboundDrive>), String> {
        if crate::hq_ipc::in_daemon_mode() {
            return crate::relay::call_blocking_as("arrivals_unbound", serde_json::json!({}))
                .map_err(|error| error.message);
        }
        let service = crate::hq_ipc::service()
            .ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
        let principal = crate::account_ipc::current_preview_principal_readonly(platform, dir)
            .map_err(|()| NOT_BOUND.to_owned())?;
        let (list, waits) =
            crate::account_ipc::arrivals_list_to_show(dir, &principal, Some(&service))?
                .ok_or_else(|| NOT_BOUND.to_owned())?;
        let can_ask = crate::account_ipc::arrivals_subject(&principal, Some(&service)).is_some();
        if waits.is_none() && !can_ask {
            return Err(NOT_BOUND.to_owned());
        }
        let open = |domain: &str| crate::files_readonly_ipc::read_here(&service, domain);
        let drives = arrivals::unbound(&service, open, &list, waits.is_some())?;
        Ok((waits.map(str::to_owned), drives))
    }

    /// The switch where the person's account has no record of this Mac: it is asked for
    /// what it takes to write one.
    pub(super) fn ask(
        platform: &dyn Platform,
        dir: &std::path::Path,
        drive: &str,
        transcribes: bool,
    ) -> Result<(), String> {
        if crate::hq_ipc::in_daemon_mode() {
            let args = serde_json::json!({
                "drive": drive,
                "transcribes": transcribes,
                "machine": crate::account_ipc::arrivals_machine(platform, dir),
            });
            return crate::relay::call_blocking("arrivals_ask", args)
                .map(drop)
                .map_err(|error| error.message);
        }
        let service = crate::hq_ipc::service()
            .ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
        let open = |domain: &str| crate::files_readonly_ipc::read_here(&service, domain);
        let reference = arrivals::reference_of(&service, open, drive)?;
        crate::account_ipc::keep_arrivals_word(
            platform,
            dir,
            &service,
            None,
            &reference,
            transcribes,
            || Ok(()),
        )
    }
}

/// The switches where the person's account has no record of this Mac.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn unbound_vm(platform: &dyn Platform, dir: &Path) -> Result<ArrivalsVm, String> {
    let (all_wait, drives) = match drives::unbound(platform, dir) {
        Ok((_, drives)) if drives.is_empty() && signed_out(platform, dir) => {
            return Err(SIGN_IN_FIRST.to_owned());
        }
        Err(_) if signed_out(platform, dir) => return Err(SIGN_IN_FIRST.to_owned()),
        read => read?,
    };
    let waiting = |drive: &UnboundDrive| {
        // What it would do for these once somebody is signed in.
        let mine = [transcriber::Word {
            device: "here".to_owned(),
            transcribes: true,
            at_ms: 0,
        }];
        let of = [DriveArrivals {
            drive: &drive.id,
            words: &mine,
            arrivals: drive.arrivals.as_deref()?,
        }];
        Some(with_ledger(dir, |ledger| {
            due(&of, ledger, "here", now_ms()).len()
        }))
    };
    let drives = drives
        .iter()
        .map(|drive| ArrivalsDriveVm {
            profile_id: drive.id.clone(),
            name: drive.name.clone(),
            here: matches!(drive.place, Some(Place::On | Place::Asked { .. })),
            elsewhere: match &drive.place {
                Some(Place::Elsewhere { name }) => Some(name.clone()),
                _ => None,
            },
            waits: match (&drive.place, &all_wait) {
                (Some(Place::On | Place::Asked { .. }), Some(why)) => {
                    Some(with_how_many(why, waiting(drive)))
                }
                (Some(Place::Asked { .. }), None) => {
                    Some(keeper_daemon::arrivals_here::WAITS_FOR_ACCOUNT.to_owned())
                }
                _ => None,
            },
        })
        .collect();
    Ok(ArrivalsVm {
        drives,
        refusal: None,
    })
}

/// Why the switch waits, with how many recordings wait for it, where that is known.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn with_how_many(waits: &str, recordings: Option<usize>) -> String {
    match recordings {
        None => waits.to_owned(),
        Some(0) => format!("{waits} No recording waits."),
        Some(1) => format!("{waits} 1 recording waits."),
        Some(many) => format!("{waits} {many} recordings wait."),
    }
}

/// Nothing transcribes there.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn unbound_vm(_platform: &dyn Platform, _dir: &Path) -> Result<ArrivalsVm, String> {
    Err(NOT_BOUND.to_owned())
}

/// Nothing transcribes there, so nobody asks.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod drives {
    use keeper_core::platform::Platform;

    use super::Drive;

    pub(super) fn read(
        _platform: &dyn Platform,
        _dir: &std::path::Path,
        _device: &str,
        _recordings: bool,
        _folders: Vec<(String, String)>,
    ) -> Result<Vec<Drive>, String> {
        Ok(Vec::new())
    }

    pub(super) fn ask(
        _platform: &dyn Platform,
        _dir: &std::path::Path,
        _drive: &str,
        _transcribes: bool,
    ) -> Result<(), String> {
        Err(super::NOT_BOUND.to_owned())
    }

    pub(super) fn say(
        _platform: &dyn Platform,
        _dir: &std::path::Path,
        _device: &str,
        _drive: &str,
        _transcribes: bool,
        _now_ms: i64,
    ) -> Result<(), String> {
        Err(keeper_recordings::transcription::EngineUnavailable::Unsupported.sentence())
    }
}

// ---------------------------------------------------------------------------
// The rounds
// ---------------------------------------------------------------------------

static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);

struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// The next round comes in `after`.
fn come_back(after: Duration) {
    *lock(&NEXT) = Some(Instant::now() + after);
}

/// A due-check on the shell's 1 Hz tick: the round itself is on the blocking pool, one
/// at a time.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn tick(app: &AppHandle) {
    if !jobs::transcription_supported() {
        return;
    }
    let due = match *lock(&NEXT) {
        Some(at) => Instant::now() >= at,
        None => false,
    };
    if !due {
        lock(&NEXT).get_or_insert_with(|| Instant::now() + AT_FIRST);
        return;
    }
    come_back(EVERY);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let running = Running;
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _running = running;
        if let Err(error) = round(&app) {
            tracing::info!(%error, "transcription: what arrived was not looked through");
        }
    });
}

/// Whether a job nobody asked for may go on: nothing is being recorded, and the Mac is
/// on mains power.
pub(crate) fn may_go_on() -> bool {
    let recording =
        jobs::app().is_none_or(|app| crate::ipc::is_recording(&app.state::<AppState>()));
    !recording && power() == Some(true)
}

/// What this Mac runs on, asked of the system's own tool.
#[cfg(target_os = "macos")]
fn power() -> Option<bool> {
    let said = std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .ok()?;
    on_mains(&String::from_utf8_lossy(&said.stdout))
}

/// No other system has an engine.
#[cfg(not(target_os = "macos"))]
fn power() -> Option<bool> {
    on_mains("")
}

/// Fast checkpoint revalidation for queued/in-flight automatic arrival jobs
/// (`Job::check` during audio hearing and voice-bank re-embedding, Round 9 P1 #6):
/// verifies the protected store is unlocked AND the current principal/consent/
/// pairing still authorizes `of.device`.
pub(crate) fn is_authorized_for_job(
    platform: &dyn Platform,
    data_dir: &Path,
    of: &Arriving,
) -> bool {
    is_authorized_for_job_at(
        platform,
        data_dir,
        &crate::account_ipc::descriptor_path(data_dir),
        of,
    )
}

fn is_round_authorized_at(
    platform: &dyn Platform,
    data_dir: &Path,
    account_toml: &Path,
    principal: &crate::account_move::PreviewPrincipal,
    account_gen: u64,
    device: &str,
) -> bool {
    if !crate::ipc::state::may_work_now(data_dir) {
        return false;
    }
    if crate::account_ipc::account_generation() != account_gen {
        return false;
    }
    let Ok(current_principal) =
        crate::account_ipc::current_preview_principal_at(platform, account_toml)
    else {
        return false;
    };
    if &current_principal != principal {
        return false;
    }
    this_device_at(platform, data_dir, account_toml).as_deref() == Some(device)
}

fn is_authorized_for_job_at(
    platform: &dyn Platform,
    data_dir: &Path,
    account_toml: &Path,
    of: &Arriving,
) -> bool {
    is_round_authorized_at(
        platform,
        data_dir,
        account_toml,
        &of.principal,
        of.account_gen,
        &of.device,
    )
}

/// Whether the drive is still named for this Mac under the current verified
/// principal and active opt-in consent (Round 8, P1 #6).
pub(crate) fn is_still_ours(platform: &dyn Platform, data_dir: &Path, of: &Arriving) -> bool {
    is_still_ours_at(
        platform,
        data_dir,
        &crate::account_ipc::descriptor_path(data_dir),
        of,
    )
}

fn is_still_ours_at(
    platform: &dyn Platform,
    data_dir: &Path,
    account_toml: &Path,
    of: &Arriving,
) -> bool {
    if !is_authorized_for_job_at(platform, data_dir, account_toml, of) {
        return false;
    }
    match drives::read(platform, data_dir, &of.device, false, Vec::new()) {
        Ok(drives) => drives
            .iter()
            .any(|drive| drive.id == of.drive && drive.here),
        Err(error) => {
            tracing::info!(%error, "transcription: who transcribes for the drive is not known now");
            false
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn round(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let dir = state
        .platform
        .data_dir()
        .map_err(|error| error.to_string())?;
    if !crate::ipc::state::may_work_now(&dir) {
        return Ok(());
    }
    let account_gen = crate::account_ipc::account_generation();
    let Ok(principal) =
        crate::account_ipc::current_preview_principal_readonly(state.platform.as_ref(), &dir)
    else {
        return Ok(());
    };
    let Some(device) = this_device(state.platform.as_ref(), &dir) else {
        return Ok(());
    };
    let still_ok = || {
        let account_toml = crate::account_ipc::descriptor_path(&dir);
        is_round_authorized_at(
            state.platform.as_ref(),
            &dir,
            &account_toml,
            &principal,
            account_gen,
            &device,
        )
    };
    if !still_ok() {
        return Ok(());
    }
    // Nothing touches a recordings folder while something is written into one.
    if crate::ipc::is_recording(&state) {
        return Ok(());
    }
    let folders = with_ledger(&dir, |ledger| {
        ledger
            .written()
            .map(|wrote| (wrote.drive.clone(), wrote.folder.clone()))
            .collect()
    });
    let mut drives = drives::read(state.platform.as_ref(), &dir, &device, true, folders)?;
    // Revalidate lock, generation, principal, and consent BEFORE any cleanup
    // (transcript removal or fetch) runs (Round 11, Finding #4).
    if !still_ok() {
        return Ok(());
    }
    take_away(&dir, &drives, &still_ok);
    if !still_ok() {
        return Ok(());
    }

    let free = || {
        Moment {
            recording: crate::ipc::is_recording(&state),
            transcribing: jobs::busy(),
            on_mains: power(),
        }
        .free()
    };
    if drives.iter().all(|drive| drive.arrivals.is_none()) || !free() || !jobs::ready(&dir) {
        return Ok(());
    }
    for drive in &mut drives {
        for one in drive.arrivals.iter_mut().flatten() {
            // Written a moment ago, and not in the drive yet.
            one.transcribed = one.transcribed
                || keeper_paths::lexical_join(&drive.folder, &one.folder)
                    .is_ok_and(|folder| jobs::has_transcript(&folder));
        }
    }
    let of: Vec<DriveArrivals<'_>> = drives
        .iter()
        .filter(|drive| drive.here)
        .filter_map(|drive| {
            Some(DriveArrivals {
                drive: &drive.id,
                words: &drive.words,
                arrivals: drive.arrivals.as_deref()?,
            })
        })
        .collect();
    if !still_ok() {
        return Ok(());
    }
    let due = with_ledger(&dir, |ledger| due(&of, ledger, &device, now_ms()));
    for Due {
        drive,
        recording,
        step,
    } in due
    {
        if !still_ok() {
            return Ok(());
        }
        let Some(root) = drives.iter().find(|one| one.id == drive) else {
            continue;
        };
        let Ok(folder) = keeper_paths::lexical_join(&root.folder, &recording.folder) else {
            continue;
        };
        if step == Step::Fetch {
            // Revalidate lock, generation, principal, and consent BEFORE
            // downloading remote audio (Round 11, Finding #4).
            if !still_ok() {
                return Ok(());
            }
            // Not on this Mac, and no fault of the recording's: it is due as before.
            if let Err(error) = crate::files_drives::fetch_target(&folder) {
                tracing::info!(folder = %recording.folder, %error, "transcription: a recording's audio did not come");
                continue;
            }
            if !free() || !still_ok() {
                return Ok(());
            }
            // Its rows may have moved on while it came: only what they name is heard.
            let whole = drives::read(state.platform.as_ref(), &dir, &device, true, Vec::new())?
                .into_iter()
                .filter(|one| one.id == drive)
                .flat_map(|one| one.arrivals.unwrap_or_default())
                .any(|one| {
                    one.here
                        && one
                            == Arrival {
                                here: true,
                                ..recording.clone()
                            }
                });
            if !whole {
                continue;
            }
        }
        if !jobs::audio_is_here(&folder) {
            continue;
        }
        let arriving = Arriving {
            device: device.clone(),
            drive: drive.to_owned(),
            id: recording.id.clone(),
            principal: principal.clone(),
            account_gen,
        };
        if !is_authorized_for_job(state.platform.as_ref(), &dir, &arriving) {
            return Ok(());
        }
        with_ledger(&dir, |ledger| ledger.begin(drive, recording, now_ms()));
        match jobs::enqueue_arrival(std::sync::Arc::clone(&state.platform), folder, &arriving) {
            Ok(job) => tracing::info!(%job, "transcription: a recording that arrived is queued"),
            Err(error) => {
                with_ledger(&dir, |ledger| {
                    ledger.end(drive, &recording.id, Ended::GaveWay);
                });
                return Err(error);
            }
        }
        return Ok(());
    }
    Ok(())
}

/// A job this module started ended so. Defers ledger disk persistence while
/// the protected store is locked (Round 10, P1 #4).
pub(crate) fn ended(dir: &Path, of: &Arriving, ended: Ended) {
    if !crate::ipc::state::may_work_now(dir) {
        let mut held = lock(&LEDGER);
        if let Some(ledger) = held.as_mut() {
            ledger.end(&of.drive, &of.id, ended);
            LEDGER_DIRTY.store(true, Ordering::SeqCst);
        }
        return;
    }
    if ended == Ended::Done {
        // The next one waits no longer than it takes this job to leave the queue.
        come_back(Duration::from_secs(2));
    }
    with_ledger(dir, |ledger| ledger.end(&of.drive, &of.id, ended));
    crate::ipc::tell_recordings_changed();
}

// ---------------------------------------------------------------------------
// What a source left behind
// ---------------------------------------------------------------------------

/// Removes the transcripts whose recordings their source took back, each by the Mac
/// that wrote it. Only a folder that holds nothing else goes, in the drive and on this
/// disk alike.
fn take_away(dir: &Path, drives: &[Drive], still_ok: &dyn Fn() -> bool) {
    if !still_ok() {
        return;
    }
    let written: Vec<Wrote> = with_ledger(dir, |ledger| ledger.written().cloned().collect());
    for wrote in written {
        if !still_ok() {
            return;
        }
        let Some(drive) = drives.iter().find(|drive| drive.id == wrote.drive) else {
            continue;
        };
        // Not known now: it may stand in the drive all the same.
        let Some(arrivals) = &drive.arrivals else {
            continue;
        };
        let stands = arrivals.iter().find(|one| one.id == wrote.id);
        match stands {
            Some(stands) if stands.folder == wrote.folder => continue,
            // The folder was renamed, and what lay in it went along.
            Some(stands) if stands.transcribed => {
                if !still_ok() {
                    return;
                }
                with_ledger(dir, |ledger| {
                    ledger.moved(&wrote.drive, &wrote.id, &stands.folder);
                });
                continue;
            }
            _ => {}
        }
        let Some(in_drive) = drive.holdings.get(&wrote.folder) else {
            continue;
        };
        match clear_checked(&drive.folder, &wrote, in_drive, still_ok) {
            Ok(true) => {
                tracing::info!(folder = %wrote.folder, "transcription: a recording was taken back; its transcript went too");
                with_ledger(dir, |ledger| ledger.forget(&wrote.drive, &wrote.id));
            }
            // Its source wrote it anew elsewhere: it is transcribed there, whatever a
            // person made of this text.
            Ok(false) if stands.is_some() => {
                if !still_ok() {
                    return;
                }
                with_ledger(dir, |ledger| ledger.forget(&wrote.drive, &wrote.id));
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(folder = %wrote.folder, %error, "transcription: a transcript left behind stays");
            }
        }
    }
}

/// Whether nothing of what keeper wrote is left in the folder now. `false`: there is
/// something else in it, so all of it stays, or `still_ok` said no.
fn clear_checked(
    root: &Path,
    wrote: &Wrote,
    in_drive: &[Holding],
    still_ok: &dyn Fn() -> bool,
) -> Result<bool, String> {
    if !still_ok() {
        return Ok(false);
    }
    if !only_ours(&wrote.files, in_drive) {
        return Ok(false);
    }
    // Through no link: what one leads to is not this folder's.
    let landed = keeper_paths::landing(root, &wrote.folder)
        .map_err(|refusal| format!("{refusal:?}"))?
        .join("/");
    if landed != wrote.folder {
        return Ok(false);
    }
    let folder =
        keeper_paths::lexical_join(root, &landed).map_err(|refusal| format!("{refusal:?}"))?;
    if jobs::job_touches(&folder) {
        return Ok(false);
    }
    // Every correction is written under this, so none comes between the look and the
    // removal.
    let writing = jobs::transcript_writes();
    let here = on_disk(&folder).map_err(|error| error.to_string())?;
    if !only_ours(&wrote.files, &here) {
        return Ok(false);
    }
    let is_here = |name: &str| here.iter().any(|one| one.name == name);
    // Only what is on this disk can be taken from the drive by removing it.
    if let Some(away) = in_drive.iter().find(|one| !is_here(&one.name)) {
        if !still_ok() {
            return Ok(false);
        }
        tracing::info!(folder = %wrote.folder, file = %away.name, "transcription: what was left behind is fetched to be removed");
        drop(writing);
        crate::files_drives::fetch_target(&folder)?;
        return Ok(false);
    }
    if !still_ok() {
        return Ok(false);
    }
    for name in wrote.files.keys().filter(|name| is_here(name)) {
        std::fs::remove_file(folder.join(name)).map_err(|error| error.to_string())?;
    }
    // It goes only when it is empty.
    let _ = std::fs::remove_dir(&folder);
    Ok(true)
}

/// What `folder` holds on this disk; nothing where there is none.
fn on_disk(folder: &Path) -> std::io::Result<Vec<Holding>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    entries
        .map(|entry| {
            let entry = entry?;
            // A link is not followed, and an audio file is not read to know that it is
            // no text of keeper's.
            let small = entry.file_type()?.is_file()
                && jobs::is_transcript_name(&entry.file_name().to_string_lossy());
            Ok(Holding {
                name: entry.file_name().to_string_lossy().into_owned(),
                content: if small {
                    Some(content_id(&std::fs::read(entry.path())?))
                } else {
                    None
                },
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn settings_vm(platform: &dyn Platform, dir: &Path) -> ArrivalsVm {
    let refused = |refusal: &str| ArrivalsVm {
        drives: Vec::new(),
        refusal: Some(refusal.to_owned()),
    };
    if !crate::ipc::state::may_work_now(dir) {
        return refused(crate::ipc::state::locked_sentence());
    }
    if !jobs::transcription_supported() {
        return ArrivalsVm::default();
    }
    match keeper_core::org_account::descriptor::load_readonly_nofollow(
        &crate::account_ipc::descriptor_path(dir),
    ) {
        Ok(Some(_)) => {}
        Ok(None) => return ArrivalsVm::default(),
        Err(_) => return refused(NOT_BOUND),
    }
    let Some(device) = this_device(platform, dir) else {
        return unbound_vm(platform, dir).unwrap_or_else(|sentence| refused(&sentence));
    };
    match drives::read(platform, dir, &device, false, Vec::new()) {
        Ok(drives) => ArrivalsVm {
            drives: drives
                .into_iter()
                .map(|drive| {
                    // A record of this Mac's own that it does not go by is nobody else's.
                    let mine = transcriber::named(&drive.words) == Some(device.as_str());
                    ArrivalsDriveVm {
                        profile_id: drive.id,
                        name: drive.name,
                        here: drive.here,
                        elsewhere: drive.named.filter(|_| !mine),
                        waits: None,
                    }
                })
                .collect(),
            refusal: None,
        },
        Err(sentence) => refused(&sentence),
    }
}

/// Settings › Recording & transcription: the person's own drives, and which of their
/// devices transcribes what arrives in each.
#[tauri::command]
pub async fn transcription_arrivals(state: State<'_, AppState>) -> Result<ArrivalsVm, IpcError> {
    let platform = std::sync::Arc::clone(&state.platform);
    jobs::off_main(move || {
        let dir = jobs::data_dir(platform.as_ref())?;
        Ok(settings_vm(platform.as_ref(), &dir))
    })
    .await
}

/// This Mac transcribes what arrives in the drive `profile_id`, or no longer does.
#[tauri::command]
pub async fn transcription_arrivals_set(
    state: State<'_, AppState>,
    profile_id: String,
    here: bool,
) -> Result<ArrivalsVm, IpcError> {
    let platform = std::sync::Arc::clone(&state.platform);
    jobs::off_main(move || {
        let dir = jobs::data_dir(platform.as_ref())?;
        if !crate::ipc::state::may_work_now(&dir) {
            return Err(jobs::refused(crate::ipc::state::locked_sentence()));
        }
        if signed_out(platform.as_ref(), &dir) {
            return Err(jobs::refused(SIGN_IN_FIRST));
        }
        match this_device(platform.as_ref(), &dir) {
            Some(device) => drives::say(
                platform.as_ref(),
                &dir,
                &device,
                &profile_id,
                here,
                now_ms(),
            ),
            // The switch takes the account and nothing more: a person who never agreed to
            // the preview of their settings turns it on all the same.
            None => drives::ask(platform.as_ref(), &dir, &profile_id, here),
        }
        .map_err(jobs::refused)?;
        if here {
            come_back(Duration::from_secs(2));
        } else {
            jobs::stop_arrivals();
        }
        Ok(settings_vm(platform.as_ref(), &dir))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = "media/recordings/2026/one";

    /// [`clear_checked`] while nothing withdraws the consent.
    fn clear(root: &Path, wrote: &Wrote, in_drive: &[Holding]) -> Result<bool, String> {
        clear_checked(root, wrote, in_drive, &|| true)
    }

    /// A drive's folder with a recording's folder in it, and what keeper wrote there.
    fn left() -> (tempfile::TempDir, PathBuf, Wrote) {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join(FOLDER);
        std::fs::create_dir_all(&folder).expect("folders");
        let files = [("transcript.json", "{}"), ("transcript.md", "# One")];
        for (name, text) in files {
            std::fs::write(folder.join(name), text).expect("write");
        }
        let wrote = Wrote {
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            folder: FOLDER.to_owned(),
            files: files
                .map(|(name, text)| (name.to_owned(), content_id(text.as_bytes())))
                .into(),
        };
        (root, folder, wrote)
    }

    fn in_drive(wrote: &Wrote) -> Vec<Holding> {
        let holding = |(name, content): (&String, &String)| Holding {
            name: name.clone(),
            content: Some(content.clone()),
        };
        wrote.files.iter().map(holding).collect()
    }

    /// The source took its two files back: keeper's two go, and the empty folder.
    #[test]
    fn a_transcript_left_alone_goes_with_its_folder() {
        for rows_too in [true, false] {
            let (root, folder, wrote) = left();
            let rows = if rows_too { in_drive(&wrote) } else { vec![] };
            assert_eq!(clear(root.path(), &wrote, &rows), Ok(true));
            assert!(!folder.exists());
            assert!(folder.parent().expect("parent").is_dir());
        }
    }

    /// The Finder's file does not hold the transcript back, and does not go itself.
    #[test]
    fn a_folder_with_the_finders_file_loses_only_the_transcript() {
        let (root, folder, wrote) = left();
        std::fs::write(folder.join(".DS_Store"), "finder").expect("write");
        assert_eq!(clear(root.path(), &wrote, &in_drive(&wrote)), Ok(true));
        let left: Vec<_> = std::fs::read_dir(&folder)
            .expect("still there")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(left, [".DS_Store"]);
    }

    /// Whatever else is there, on this disk or in the drive alone, all of it stays.
    #[test]
    fn nothing_goes_from_a_folder_with_anything_else_in_it() {
        type Put = fn(&Path);
        let here: [(&str, Put); 5] = [
            ("the audio", |at| {
                std::fs::write(at.join("audio.mp3"), "sound").expect("write");
            }),
            ("a note", |at| {
                std::fs::write(at.join("mine.md"), "mine").expect("write");
            }),
            ("a folder", |at| {
                std::fs::create_dir(at.join("more")).expect("folder");
            }),
            ("a corrected line", |at| {
                std::fs::write(at.join("transcript.json"), "{\"corrected\":true}").expect("write");
            }),
            ("a changed text", |at| {
                std::fs::write(at.join("transcript.md"), "# Mine").expect("write");
            }),
        ];
        for (what, put) in here {
            let (root, folder, wrote) = left();
            put(&folder);
            let before = on_disk(&folder).expect("read").len();
            assert_eq!(
                clear(root.path(), &wrote, &in_drive(&wrote)),
                Ok(false),
                "{what}"
            );
            assert_eq!(on_disk(&folder).expect("read").len(), before, "{what}");
        }
        let (root, folder, wrote) = left();
        for also in ["recording.json", "audio.mp3", "mine.md"] {
            let mut rows = in_drive(&wrote);
            rows.push(Holding {
                name: also.to_owned(),
                content: Some(content_id(b"x")),
            });
            assert_eq!(clear(root.path(), &wrote, &rows), Ok(false), "{also}");
        }
        // Corrected on another device, and that has not come here yet.
        let mut rows = in_drive(&wrote);
        rows[0].content = Some(content_id(b"corrected"));
        assert_eq!(clear(root.path(), &wrote, &rows), Ok(false));
        assert_eq!(on_disk(&folder).expect("read").len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_removed_through_a_link() {
        let (root, folder, wrote) = left();
        let away = root.path().join("away");
        std::fs::rename(&folder, &away).expect("move");
        std::os::unix::fs::symlink(&away, &folder).expect("link");
        assert_eq!(clear(root.path(), &wrote, &[]), Ok(false));
        assert_eq!(on_disk(&away).expect("read").len(), 2);

        // And a file that is one is none of keeper's.
        let (root, folder, wrote) = left();
        let text = folder.join("transcript.md");
        let kept = root.path().join("kept.md");
        std::fs::rename(&text, &kept).expect("move");
        std::os::unix::fs::symlink(&kept, &text).expect("link");
        assert_eq!(clear(root.path(), &wrote, &[]), Ok(false));
        assert!(kept.is_file() && folder.join("transcript.json").is_file());
    }

    /// E13-REQ-04: the row of a recording that failed twice carries why, and no other.
    #[test]
    fn a_row_says_why_only_where_this_mac_gave_up() {
        let recording = Arrival {
            folder: FOLDER.to_owned(),
            id: "outside.omi.one".to_owned(),
            revision: 2,
            recorded_ms: 0,
            here: true,
            transcribed: false,
        };
        let mut ledger = Ledger::default();
        for _ in 0..2 {
            ledger.begin("files-a", &recording, 0);
            ledger.end(
                "files-a",
                &recording.id,
                Ended::Failed("It could not be read.".to_owned()),
            );
        }
        let row = |id: &str, revision: u32, transcript: Option<&str>| -> RecordingHitVm {
            serde_json::from_value(serde_json::json!({
                "sessionId": id, "relativePath": FOLDER, "absolutePath": "/a/media/one",
                "title": null, "startedTs": null, "endedTs": null, "durationMs": null,
                "totalBytes": 1, "durability": "pushed", "tags": [], "playablePath": null,
                "transcript": transcript, "transcribable": true,
                "outside": {
                    "source": "omi", "device": null, "timeUncertain": false,
                    "revision": revision, "here": true,
                },
            }))
            .expect("a row")
        };
        let mut rows = [
            row("outside.omi.one", 2, None),
            row("outside.omi.one", 3, None),
            row("outside.omi.one", 2, Some("/d/one/transcript.json")),
            row("outside.omi.two", 2, None),
            row("outside.omi.one", 2, None),
        ];
        // The same recording in another drive says nothing of what failed in this one.
        rows[4].absolute_path = "/b/media/one".to_owned();
        let root = |root: &str, drive: &str| KnownRoot {
            root: PathBuf::from(root),
            root_kind: "profile".to_owned(),
            profile_id: Some(drive.to_owned()),
        };
        let roots = [root("/a/media", "files-a"), root("/b/media", "files-b")];
        mark_with(&ledger, &roots, &mut rows);
        let said: Vec<_> = rows
            .iter()
            .map(|row| row.transcription_failed.as_deref())
            .collect();
        assert_eq!(
            said,
            [Some("It could not be read."), None, None, None, None]
        );
    }

    /// The embedded app goes by this Mac's own list as `keeperd` does: without the
    /// preview, for its person alone, through a sign-out, and until it is forgotten.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_mac_transcribes_by_its_own_list_without_the_preview() {
        use crate::account_move::PreviewPrincipal::{self, SignedIn, SignedOut};
        use keeper_daemon::arrivals_here::{ArrivalsHere, Place};

        let dir = tempfile::tempdir().expect("tempdir");
        let who = |name| crate::account_ipc::preview_subject_hash("https://id.example", name);
        let device = |principal: &PreviewPrincipal| {
            resolve_embedded_device_for_principal(dir.path(), "acme", principal)
        };
        let ana = SignedIn(who("ana"));
        assert_eq!(device(&ana), None);

        let reference = "files:https://hq.example/ana/notes";
        let on = ArrivalsHere::default().after(&who("ana"), "ana", reference, Some(Place::On));
        let on = ArrivalsHere {
            device: "01JDESK".to_owned(),
            ..on
        };
        crate::wire::keep_arrivals_here(dir.path(), &on).expect("kept");
        assert_eq!(device(&ana).as_deref(), Some("01JDESK"));
        assert_eq!(device(&SignedIn(who("bob"))), None);
        assert_eq!(device(&SignedOut), None);

        crate::wire::clear_preview_state(dir.path()).expect("signed out");
        assert_eq!(device(&ana).as_deref(), Some("01JDESK"), "it waited");
        crate::account_move::forget(dir.path(), "acme");
        assert_eq!(device(&SignedIn(who("bob"))), None);
        assert_eq!(
            device(&ana).as_deref(),
            Some("01JDESK"),
            "and over somebody else's sign-in"
        );
        crate::wire::keep_arrivals_here(dir.path(), &ArrivalsHere::default()).expect("emptied");
        assert_eq!(device(&ana), None);
    }

    /// While nobody is signed in the switch says what waits, and for what.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_switch_that_waits_says_for_what_and_how_much() {
        let says = |many| with_how_many(keeper_daemon::arrivals_here::WAITS_FOR_SIGN_IN, many);
        assert!(says(None).starts_with("It waits until you sign in to your account"));
        assert!(!says(None).contains("recording"));
        assert!(says(Some(0)).ends_with("No recording waits."));
        assert!(says(Some(1)).ends_with(" 1 recording waits."));
        assert!(says(Some(3)).ends_with(" 3 recordings wait."));
    }

    /// Round 7 (P1 #6): embedded `transcribe_arrivals` MUST validate
    /// principal-scoped consent BEFORE consulting legacy `account.<id>.device_id`
    /// or cached preview device bindings, so a mismatched principal or signed-out
    /// state never receives the previous person's device ID.
    #[test]
    fn embedded_arrivals_device_resolution_blocks_mismatched_and_signed_out_principals() {
        use crate::account_move::PreviewPrincipal;

        let dir = tempfile::tempdir().expect("tempdir");
        let subject_a = crate::account_ipc::preview_subject_hash("https://id.example", "alice");
        let subject_b = crate::account_ipc::preview_subject_hash("https://id.example", "bob");
        keeper_core::registry::set_setting(
            dir.path(),
            "account.acme.device_id",
            "01JLEGACYALICEDEV000000000",
        )
        .expect("seed legacy device id");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::account_ipc::persist_embedded_preview_opt_in_for_test(
            dir.path(),
            true,
            None,
            Some(&subject_a),
        )
        .expect("opt in Alice");

        // Round 11 (Finding #1): unverified legacy `account.acme.device_id`
        // alone MUST NOT resolve even for Alice — only a subject-scoped cached
        // binding (or live granted replica row) is trusted.
        assert_eq!(
            resolve_embedded_device_for_principal(
                dir.path(),
                "acme",
                &PreviewPrincipal::SignedIn(subject_a.clone()),
            ),
            None,
            "unverified legacy account.acme.device_id must not be adopted without subject-scoped binding"
        );

        // Persist Alice's subject-scoped cached binding: now Alice resolves it,
        // while Bob and SignedOut STILL get None.
        let alice_device_id = "01JALICESCOPEDDEV000000000";
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::wire::persist_preview_bound_device(dir.path(), alice_device_id)
            .expect("persist Alice subject-scoped bound device");
        keeper_core::registry::set_setting(
            dir.path(),
            "account.settings_bound_device_id",
            alice_device_id,
        )
        .expect("mirror Alice subject-scoped bound device in keeper.db");
        assert_eq!(
            resolve_embedded_device_for_principal(
                dir.path(),
                "acme",
                &PreviewPrincipal::SignedIn(subject_a),
            )
            .as_deref(),
            Some(alice_device_id)
        );

        // Mismatched principal (Bob) or signed-out state MUST return None
        // even though `account.acme.device_id` is still on disk.
        assert_eq!(
            resolve_embedded_device_for_principal(
                dir.path(),
                "acme",
                &PreviewPrincipal::SignedIn(subject_b),
            ),
            None
        );
        assert_eq!(
            resolve_embedded_device_for_principal(dir.path(), "acme", &PreviewPrincipal::SignedOut),
            None
        );

        // Round 8 (P1 #6): `is_still_ours_at` MUST re-verify current principal
        // and fail closed when consent is absent, mismatched, or account.toml
        // is missing/corrupt — never reusing `of.device` blindly.
        struct TestPlatform(PathBuf);
        impl Platform for TestPlatform {
            fn data_dir(&self) -> Result<PathBuf, keeper_core::error::CoreError> {
                Ok(self.0.clone())
            }
            fn keychain_set(&self, _: &str, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn keychain_get(
                &self,
                _: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                Ok(None)
            }
            fn keychain_delete(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _: &str,
                _: &str,
                _: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn sidecar_path(&self, _: &str) -> Result<PathBuf, keeper_core::error::CoreError> {
                Ok(self.0.clone())
            }
            fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
        }
        let platform = TestPlatform(dir.path().to_path_buf());
        let arriving = Arriving {
            device: "01JLEGACYALICEDEV000000000".to_owned(),
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            principal: PreviewPrincipal::SignedIn(crate::account_ipc::preview_subject_hash(
                "https://id.example",
                "alice",
            )),
            account_gen: crate::account_ipc::account_generation(),
        };
        assert!(
            !is_still_ours_at(
                &platform,
                dir.path(),
                &dir.path().join("account.toml"),
                &arriving,
            ),
            "is_still_ours must fail closed when account.toml is absent or principal mismatches"
        );
        std::fs::write(dir.path().join("account.toml"), "not = [valid toml")
            .expect("write malformed descriptor");
        assert!(
            !is_still_ours_at(
                &platform,
                dir.path(),
                &dir.path().join("account.toml"),
                &arriving,
            ),
            "is_still_ours must fail closed on malformed account.toml"
        );

        // Round 10 (P1 #4):
        // (a) Even when a second person reuses the SAME installation device ID,
        //     a mismatched `Arriving.principal` OR stale `Arriving.account_gen`
        //     MUST fail `is_authorized_for_job_at`.
        let dir_p = tempfile::tempdir().expect("tempdir principal");
        let toml_p = dir_p.path().join("account.toml");
        std::fs::write(
            &toml_p,
            "version = 1\nid = \"acme\"\nname = \"Acme\"\n\n[auth]\nissuer = \"https://id.example\"\nclient_id = \"keeper\"\n\n[config]\nurl = \"https://git.example/acme/config.git\"\nbranch = \"main\"\n",
        )
        .expect("write valid descriptor");
        let parsed = keeper_core::org_account::descriptor::load_readonly_nofollow(&toml_p)
            .expect("parse")
            .expect("some");
        let session_b = keeper_core::org_account::session::StoredSession::new(
            &parsed,
            keeper_core::org_account::session::SessionDraft {
                iss: "https://id.example".to_owned(),
                sub: "bob".to_owned(),
                login: "bob".to_owned(),
                display_name: "Bob".to_owned(),
                email: None,
                roles: Vec::new(),
                access_token: "tok".to_owned(),
                refresh_token: None,
                access_expires_ms: Some(i64::MAX),
                id_token: String::new(),
                sign_in: Some("s2".to_owned()),
            },
        );
        struct SessionPlatform {
            dir: PathBuf,
            key: String,
            val: String,
        }
        impl Platform for SessionPlatform {
            fn data_dir(&self) -> Result<PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn keychain_set(&self, _: &str, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn keychain_get(
                &self,
                key: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                Ok((key == self.key).then(|| self.val.clone()))
            }
            fn keychain_delete(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _: &str,
                _: &str,
                _: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn sidecar_path(&self, _: &str) -> Result<PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
        }
        // Round 11 (Finding #1): a leftover legacy `account.<id>.device_id`
        // from Alice MUST NOT be adopted by Bob after Bob independently opts
        // in before Bob has a subject-scoped binding of his own.
        keeper_core::registry::set_setting(
            dir_p.path(),
            "account.acme.device_id",
            "01JLEGACYALICEDEV000000000",
        )
        .expect("seed legacy Alice device id");
        let subject_b_hash = crate::account_ipc::preview_subject_hash("https://id.example", "bob");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::account_ipc::persist_embedded_preview_opt_in_for_test(
            dir_p.path(),
            true,
            None,
            Some(&subject_b_hash),
        )
        .expect("opt in Bob");
        let plat_b = SessionPlatform {
            dir: dir_p.path().to_path_buf(),
            key: keeper_core::org_account::session::session_key("acme"),
            val: serde_json::to_string(&session_b).expect("json"),
        };
        assert_eq!(
            this_device_at(&plat_b, dir_p.path(), &toml_p),
            None,
            "Bob must NEVER inherit Alice's legacy account.acme.device_id"
        );

        // Now bind Bob's subject-scoped cached device ID and prove that
        // (a) Bob's own job passes, while (b) Alice's job reusing the same
        // installation device ID or a stale account_gen both fail.
        let shared_device_id = "01JSHAREDINSTALLID00000000";
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::wire::persist_preview_bound_device(dir_p.path(), shared_device_id)
            .expect("persist Bob subject-scoped bound device");
        keeper_core::registry::set_setting(
            dir_p.path(),
            "account.settings_bound_device_id",
            shared_device_id,
        )
        .expect("mirror Bob subject-scoped bound device in keeper.db");
        let cur_gen = crate::account_ipc::account_generation();
        // Positive control: Bob's own job passes.
        let bob_job = Arriving {
            device: shared_device_id.to_owned(),
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            principal: PreviewPrincipal::SignedIn(subject_b_hash.clone()),
            account_gen: cur_gen,
        };
        assert!(
            is_authorized_for_job_at(&plat_b, dir_p.path(), &toml_p, &bob_job),
            "positive control: Bob's own job must be authorized"
        );
        // Alice's queued job with the SAME device ID fails because `principal` differs!
        let alice_job_same_dev = Arriving {
            device: shared_device_id.to_owned(),
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            principal: PreviewPrincipal::SignedIn(crate::account_ipc::preview_subject_hash(
                "https://id.example",
                "alice",
            )),
            account_gen: cur_gen,
        };
        assert!(
            !is_authorized_for_job_at(&plat_b, dir_p.path(), &toml_p, &alice_job_same_dev),
            "Alice's queued job reusing the same installation device ID MUST fail under Bob"
        );
        // Stale account_gen fails even for Bob's principal!
        let stale_gen_job = Arriving {
            account_gen: cur_gen.wrapping_sub(1),
            ..bob_job.clone()
        };
        assert!(
            !is_authorized_for_job_at(&plat_b, dir_p.path(), &toml_p, &stale_gen_job),
            "stale account_gen MUST fail worker checkpoint"
        );

        // (b) Locked cancellation (`ended()` while `may_work_now == false`)
        //     MUST defer ledger persistence and write ZERO bytes to disk.
        let dir_locked = tempfile::tempdir().expect("tempdir locked");
        let ledger_path = dir_locked.path().join(LEDGER_FILE);
        assert!(!ledger_path.exists());
        {
            let _shut = crate::ipc::state::test_shut::shut(dir_locked.path());
            ended(dir_locked.path(), &bob_job, Ended::GaveWay);
            assert!(
                !ledger_path.exists(),
                "locked arrival cancellation MUST NOT write transcription-arrivals.json to disk"
            );
        }

        // (c) Round 11/12 (Finding #4): arrival cleanup (`clear_checked`) MUST
        //     refuse BOTH transcript deletion and away-file fetch when
        //     authorization turns false AFTER passing the initial entry guard.
        let (clean_root, clean_folder, wrote) = left();
        let rows = in_drive(&wrote);
        let delete_checks = std::sync::atomic::AtomicUsize::new(0);
        let flip_before_delete = || delete_checks.fetch_add(1, Ordering::SeqCst) == 0;
        assert_eq!(
            clear_checked(clean_root.path(), &wrote, &rows, &flip_before_delete),
            Ok(false),
            "clear_checked must refuse transcript deletion when authorization flips false after entry"
        );
        assert_eq!(
            delete_checks.load(Ordering::SeqCst),
            2,
            "callback must pass entry guard (#1) and stop at the pre-delete check (#2)"
        );
        assert!(
            clean_folder.join("transcript.md").exists(),
            "transcript file MUST remain untouched when authorization turns false before deletion"
        );
        // Away file not on disk: pass entry guard (#1), then flip false right
        // before calling fetch_target (#2).
        std::fs::remove_file(clean_folder.join("transcript.md")).expect("remove local copy");
        let fetch_checks = std::sync::atomic::AtomicUsize::new(0);
        let flip_before_fetch = || fetch_checks.fetch_add(1, Ordering::SeqCst) == 0;
        assert_eq!(
            clear_checked(clean_root.path(), &wrote, &rows, &flip_before_fetch),
            Ok(false),
            "clear_checked must refuse remote fetch_target when authorization flips false after entry"
        );
        assert_eq!(
            fetch_checks.load(Ordering::SeqCst),
            2,
            "callback must pass entry guard (#1) and stop at the pre-fetch check (#2)"
        );
    }
}
