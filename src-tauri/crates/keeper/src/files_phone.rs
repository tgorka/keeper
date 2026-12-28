//! `keeper-files` on iPhone and Android (story 119.5): app-container drive
//! folders, default pins, and asked-for foreground rounds (launch, resume,
//! pull-to-refresh, and after keeper's own note save). The launch round waits
//! until the agents server has opened what this device holds; without its
//! server a round sends nothing, and gives the drives that are here their folders.
//! While keeper is in front a round follows each link that comes or comes back
//! (`phone_wakes`), and so do keeper's own saves. There is one at a time.
//!
//! Decisions live in ungated functions taking `&dyn Platform`, paths, `&Files`,
//! and `&mut WriteBack` so macOS tests exercise them directly; the Tauri
//! lifecycle entry points are gated `#[cfg(not(desktop))]`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(desktop))]
use std::sync::OnceLock;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use keeper_core::platform::Platform;
use keeper_core::vm::IpcError;
#[cfg(not(desktop))]
use keeper_core::vm::IpcErrorCode;
use keeper_files::writeback::{WriteBack, WriteBackProblem};
use keeper_files::Files;
use keeper_files_api::local::LocalRefusal;
use keeper_files_api::roles::DeviceUse;
use keeper_hq_client::vm::HqHolderVm;
use keeper_hq_client::Hq;

/// Subfolder of the app data directory where a phone's keeper-files drive
/// folders live (distinct from `sync` and `hq`).
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) const FILES_PHONE_DIR: &str = "files";

/// What a phone's passes found in the drives' folders changed. Mirrored by `files-cards-events.ts`.
#[cfg(not(desktop))]
const FILES_CARDS_CHANGED_EVENT: &str = "keeper://files-cards-changed";

/// App handle remembered on mobile launch/command so keeper's own note save
/// can arm a foreground round without threading `AppHandle` through
/// `notes_vault::mark_dirty`.
#[cfg(not(desktop))]
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Held by the round that runs. Those that keeper runs by itself have one follower
/// (`phone_wakes`), which waits here for a person's Refresh and *Sync now*, and they for it.
#[cfg(not(desktop))]
static TURN: Mutex<()> = Mutex::new(());

/// What asks the follower for rounds, by the reason; what is asked before it listens waits for it.
#[cfg(not(desktop))]
static WANTED: LazyLock<Wanted> = LazyLock::new(|| {
    let (ask, asked) = tokio::sync::mpsc::unbounded_channel();
    (ask, Mutex::new(Some(asked)))
});
#[cfg(not(desktop))]
type Wanted = (
    tokio::sync::mpsc::UnboundedSender<&'static str>,
    Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<&'static str>>>,
);

/// One watcher-less [`WriteBack`] per held domain, kept across phone rounds
/// so settling paths carry from one pass to the next.
#[cfg_attr(desktop, allow(dead_code))]
static PHONE_WRITE_BACKS: LazyLock<Mutex<HashMap<String, Arc<Mutex<WriteBack>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The folder path a phone assigns to `drive_id` (`files-<hex>`) under
/// `data_dir`.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) fn phone_files_folder(data_dir: &Path, drive_id: &str) -> PathBuf {
    data_dir.join(FILES_PHONE_DIR).join(drive_id)
}

/// Assign a phone's container folder to `drive` with no URL, credential, or
/// folder picker: create the directory under `data_dir`, exclude it from OS
/// device backups (returning an error rather than binding if exclusion fails),
/// follow the bound folder to a moved container or bind it, and start
/// `DeviceUse::default()` pin rules.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) fn assign_phone_folder(
    platform: &dyn Platform,
    data_dir: &Path,
    files: &Files,
    drive: &str,
    drive_id: &str,
) -> Result<PathBuf, String> {
    let folder = phone_files_folder(data_dir, drive_id);
    std::fs::create_dir_all(&folder).map_err(|error| {
        format!(
            "create the phone's drive folder {}: {error}",
            folder.display()
        )
    })?;
    platform
        .exclude_from_backup(&folder)
        .map_err(|error| format!("exclude {} from backup: {error}", folder.display()))?;
    // The app's container moves (98.1's App Group move) and is renamed by an
    // update or a reinstall: the same bound folder at a new path keeps its
    // binding. Anything else — a first start, a marker that went — is chosen
    // here (`set_folder` keeps a folder that is still bound as it is).
    files
        .relocate_folder(drive, &folder)
        .map_err(|error| error.to_string())?;
    files
        .set_folder(drive, &folder)
        .map_err(|error| error.to_string())?;
    files
        .start_default_pins(drive, DeviceUse::default())
        .map_err(|error| error.to_string())?;
    Ok(folder)
}

/// A round that was run.
#[derive(Debug, Default, PartialEq, Eq)]
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) struct Ran {
    /// What keeper could not do, or will not, each sentence once. What only waits is on the drive's
    /// card, for as long as it does.
    pub failed: Vec<String>,
    /// Whether one more is to follow (`phone_wakes`).
    pub goes_on: bool,
}

#[cfg_attr(desktop, allow(dead_code))]
impl Ran {
    fn fail(&mut self, sentence: String) {
        if !self.failed.contains(&sentence) {
            self.failed.push(sentence);
        }
    }
}

/// One phone round on an opened domain: run [`Files::on_round`] (pins and
/// release sweeps) followed by [`Files::write_back`], and say what there is to say of it.
///
/// It goes on where a save left the queue or came into it, where write-back changed something, so
/// that its next pass is due (`WriteBack::wait`), and while a file still settles. What only waits
/// for the network is as it was before, and ends it.
///
/// A pinned file with other bytes than keeper put there is not written over. Where these are the
/// person's own save that settles, waits or went in this very round, nothing is wrong and nothing
/// is said of it; of any other the person hears.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) fn phone_round(files: &Files, wb: &mut WriteBack) -> Ran {
    let mut ran = Ran::default();
    let waited = files.pending().ok();
    let mut modified: Vec<((String, String), String)> = Vec::new();
    match files.on_round() {
        Ok(report) => {
            for pinned in &report.pins {
                for refusal in &pinned.refused {
                    match refusal {
                        LocalRefusal::Modified { path } => {
                            let at = (pinned.entry.entry.drive.clone(), path.clone());
                            modified.push((at, refusal.sentence()));
                        }
                        _ => ran.fail(refusal.sentence()),
                    }
                }
                for (path, error) in &pinned.failed {
                    ran.fail(format!("{path}: {error}"));
                }
            }
            for release in report.edge.iter().chain(report.scheduled.iter()) {
                if let Some(sentence) = &release.sentence {
                    ran.fail(sentence.clone());
                }
                for refusal in &release.refused {
                    ran.fail(refusal.sentence());
                }
            }
        }
        Err(error) => ran.fail(error.to_string()),
    }
    let mut own: HashSet<(String, String)> = HashSet::new();
    let mut more = false;
    match files.write_back(wb) {
        Ok(report) => {
            let settles = wb.next_settle_ms(crate::files_ipc::now_epoch_ms());
            more = wb.wait(Duration::ZERO) || settles.is_some();
            for drive in report.drives {
                let waiting = drive.problems.iter().filter(|line| line.problem.waits());
                let saves = waiting
                    .map(|line| &line.path)
                    .chain(&drive.settling)
                    .chain(&drive.uploaded);
                own.extend(saves.map(|path| (drive.drive.clone(), path.clone())));
                for line in drive.problems {
                    if !line.problem.waits() && line.problem != WriteBackProblem::MovedAsNew {
                        ran.fail(line.sentence);
                    }
                }
            }
        }
        Err(error) => ran.fail(error.to_string()),
    }
    // Asked of a round that failed, too: it may have sent something before.
    ran.goes_on = more || waited != files.pending().ok();
    for (at, sentence) in modified {
        if !own.contains(&at) {
            ran.fail(sentence);
        }
    }
    ran
}

/// What keeps a domain's passes on a phone, with its drives' cards where the window reads them.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) fn phone_write_back(domain: &str) -> WriteBack {
    let wb = WriteBack::new().without_watcher();
    crate::files_ipc::track_cards(domain, &wb);
    wb
}

/// What a phone keeps of a domain it holds no longer goes, its cards with it: both or neither, for
/// a card belongs to the passes that fill it.
#[cfg_attr(desktop, allow(dead_code))]
fn forget_all_but(names: &[String]) {
    let mut map = PHONE_WRITE_BACKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    map.retain(|name, _| names.contains(name));
    crate::files_ipc::keep_cards_of(names);
}

#[cfg_attr(desktop, allow(dead_code))]
fn domain_write_back(domain: &str) -> Arc<Mutex<WriteBack>> {
    let mut map = PHONE_WRITE_BACKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Arc::clone(
        map.entry(domain.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(phone_write_back(domain)))),
    )
}

/// Once the agents server has opened what this device holds, its domains can be asked for.
#[cfg_attr(desktop, allow(dead_code))]
async fn opened(hq: &Hq) {
    let mut status = hq.status();
    let _ = status
        .wait_for(|status| {
            matches!(
                status.holder,
                Some(HqHolderVm::Person { .. } | HqHolderVm::Nobody)
            )
        })
        .await;
}

/// One round over `hq`'s domains: every drive gets its folder and `placed` is called, and only then
/// is anything fetched or sent, which may take its time. A domain whose server was not reached since
/// the start gets the folders alone: its notes are read, and nothing of it is sent.
#[cfg_attr(desktop, allow(dead_code))]
fn rounds(
    platform: &dyn Platform,
    data_dir: &Path,
    hq: &Hq,
    when: &'static str,
    placed: impl FnOnce(),
) -> Ran {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    forget_all_but(&names);
    let mut ran = Ran::default();
    let mut linked = Vec::new();
    for domain in &names {
        if let Some(link) = hq.domain_link(domain) {
            link.source.replica.sync_now();
        }
        let (files, is_linked) = match crate::files_readonly_ipc::open(hq, domain, true) {
            Ok(files) => (files, true),
            Err(error) => match crate::files_readonly_ipc::open_cached(hq, domain) {
                Ok(files) => (files, false),
                Err(_) => {
                    tracing::debug!(%domain, %error, when, "files: phone round could not open domain");
                    continue;
                }
            },
        };
        let drives = match files.person_drives() {
            Ok(drives) => drives,
            Err(error) => {
                tracing::debug!(%domain, %error, when, "files: phone round could not list drives");
                continue;
            }
        };
        for drive in &drives {
            let drive_id = files.reference(&drive.name).drive_id();
            if let Err(error) =
                assign_phone_folder(platform, data_dir, &files, &drive.name, &drive_id)
            {
                tracing::warn!(%domain, drive = %drive.name, %error, when, "files: phone folder assign failed");
                ran.fail(error);
            }
        }
        if is_linked {
            linked.push((domain, files));
        }
    }
    placed();
    for (domain, files) in linked {
        let wb = domain_write_back(domain);
        let mut wb = wb.lock().unwrap_or_else(PoisonError::into_inner);
        let of_domain = phone_round(&files, &mut wb);
        ran.goes_on |= of_domain.goes_on;
        for sentence in of_domain.failed {
            tracing::info!(%domain, when, %sentence, "files: phone round");
            ran.fail(sentence);
        }
    }
    ran
}

#[cfg(not(desktop))]
fn run_phone_rounds(app: &tauri::AppHandle, when: &'static str) -> Ran {
    use tauri::{Emitter as _, Manager as _};

    let Some(hq) = crate::hq_ipc::service() else {
        forget_all_but(&[]);
        return Ran::default();
    };
    let platform = Arc::clone(&app.state::<crate::ipc::AppState>().platform);
    let data_dir = match platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, when, "files: phone round skipped");
            let mut ran = Ran::default();
            ran.fail(format!("no data directory: {error}"));
            return ran;
        }
    };
    let cards = crate::files_ipc::cards_now();
    let ran = rounds(platform.as_ref(), &data_dir, &hq, when, || {
        crate::notes_vault::register(app);
    });
    // A role may have followed its folder in the round, and the vaults' own files have come.
    crate::notes_vault::refresh(app);
    crate::sessions_root::refresh(app);
    // What an earlier run waited to send may have gone now.
    crate::picked_ipc::settle();
    // Files shows what waits from the drive's card, and nobody presses Refresh for it.
    if crate::files_ipc::cards_now() != cards {
        if let Err(error) = app.emit(FILES_CARDS_CHANGED_EVENT, ()) {
            tracing::warn!(%error, "files: the window was not told of the drives' cards");
        }
    }
    ran
}

/// What `phone_wakes` asks of this shell.
#[cfg(not(desktop))]
struct AppRounds(tauri::AppHandle);

#[cfg(not(desktop))]
impl crate::phone_wakes::Rounds for AppRounds {
    fn in_front(&self) -> bool {
        use tauri::Manager as _;
        crate::ipc::slot_lock(&self.0.state::<crate::ipc::AppState>().paused_at).is_none()
    }

    fn arrived(&self, hq: &Hq, domain: &str) -> Result<(usize, bool), String> {
        let files = crate::files_readonly_ipc::open(hq, domain, false)?;
        files.drives_arrived().map_err(|error| error.to_string())
    }

    fn run(&self, when: &'static str) -> bool {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        // It may have waited for a Refresh, and keeper may be behind other apps by now.
        self.in_front() && run_phone_rounds(&self.0, when).goes_on
    }

    fn belongs_changed(&self) {
        let names: Vec<String> = crate::hq_ipc::service().map_or_else(Vec::new, |hq| {
            let view = hq.domains();
            let names = view
                .borrow()
                .domains
                .iter()
                .map(|entry| entry.name.clone())
                .collect();
            names
        });
        forget_all_but(&names);
        crate::notes_vault::register(&self.0);
        crate::sessions_root::refresh(&self.0);
    }
}

/// From the start on: the launch round, as soon as there are domains to run it over, and then those
/// for whatever happens (`phone_wakes`).
#[cfg(not(desktop))]
pub(crate) fn begin(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
    let asked = WANTED
        .1
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some(asked) = asked else {
        return;
    };
    let rounds = Arc::new(AppRounds(app.clone()));
    tauri::async_runtime::spawn(async move {
        let Some(hq) = crate::hq_ipc::wait_service().await else {
            return;
        };
        opened(&hq).await;
        rounds_from_now("launch");
        crate::phone_wakes::follow(hq, rounds, crate::phone_wakes::PACE, asked).await;
    });
}

/// A round as soon as none runs, and as many after it as it takes (`phone_wakes`).
#[cfg(not(desktop))]
pub(crate) fn rounds_from_now(why: &'static str) {
    let _ = WANTED.0.send(why);
}

/// One round, now and here: what was sent outside of one is off the drives' cards when this returns.
#[cfg(not(desktop))]
pub(crate) fn round_now(when: &'static str) {
    if let Some(app) = APP.get() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = run_phone_rounds(app, when);
    }
}

/// Keeper saved a note into a keeper-files vault: the round that first sees it finds it still
/// settling, and is followed by those that send it.
#[cfg(not(desktop))]
pub(crate) fn arm_after_save() {
    rounds_from_now("note_save");
}

/// Pull-to-refresh / manual keeper-files round on a phone (119.5).
///
/// On phones runs the same foreground round on a blocking thread and returns
/// what keeper could not do in it; on desktop nothing, because
/// desktop runs its own background drivers.
#[tauri::command]
pub async fn files_phone_round(
    #[allow(unused_variables)] app: tauri::AppHandle,
) -> Result<Vec<String>, IpcError> {
    #[cfg(not(desktop))]
    {
        let _ = APP.set(app.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
            run_phone_rounds(&app, "command").failed
        })
        .await
        .map_err(|error| IpcError {
            code: IpcErrorCode::Internal,
            message: error.to_string(),
            account_id: None,
            retriable: true,
        })
    }
    #[cfg(desktop)]
    {
        Ok(Vec::new())
    }
}

#[cfg(test)]
#[path = "files_phone_tests.rs"]
mod tests;
