//! `keeper-files` on iPhone and Android (story 119.5): app-container drive
//! folders, default pins, and asked-for foreground rounds (launch, resume,
//! pull-to-refresh, and after keeper's own note save). The launch round waits
//! until the agents server has opened what this device holds; without its
//! server a round sends nothing, and gives the drives that are here their folders.
//! While keeper is in front a round follows each link that comes or comes back
//! (`phone_wakes`). There is one at a time ([`Turns`]).
//!
//! Decisions live in ungated functions taking `&dyn Platform`, paths, `&Files`,
//! and `&mut WriteBack` so macOS tests exercise them directly; the Tauri
//! lifecycle entry points are gated `#[cfg(not(desktop))]`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(desktop))]
use std::sync::OnceLock;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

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
use serde::Serialize;
use ts_rs::TS;

/// Subfolder of the app data directory where a phone's keeper-files drive
/// folders live (distinct from `sync` and `hq`).
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) const FILES_PHONE_DIR: &str = "files";

/// App handle remembered on mobile launch/command so keeper's own note save
/// can arm a foreground round without threading `AppHandle` through
/// `notes_vault::mark_dirty`.
#[cfg(not(desktop))]
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// One round at a time, whoever asks. One that is asked for while another waits for its turn is
/// that one, which begins after both were asked for and finds what either would.
#[cfg_attr(desktop, allow(dead_code))]
#[derive(Default)]
struct Turns {
    waits: AtomicBool,
    runs: Mutex<()>,
}

#[cfg_attr(desktop, allow(dead_code))]
impl Turns {
    /// `round` in its turn; `None` when one that waits does its work.
    fn take<T>(&self, round: impl FnOnce() -> T) -> Option<T> {
        if self.waits.swap(true, Ordering::SeqCst) {
            return None;
        }
        let _runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        self.waits.store(false, Ordering::SeqCst);
        Some(round())
    }

    /// `round` in its turn, for a person who waits for what it says.
    fn own<T>(&self, round: impl FnOnce() -> T) -> T {
        let _runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        round()
    }
}

#[cfg(not(desktop))]
static TURNS: LazyLock<Turns> = LazyLock::new(Turns::default);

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

/// What a round has to say to the person, each sentence once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PhoneRoundVm {
    /// What keeper could not do, or will not.
    pub failed: Vec<String>,
    /// What waits, or was done another way: keeper goes on with it by itself.
    pub goes_on: Vec<String>,
}

impl PhoneRoundVm {
    fn fail(&mut self, sentence: String) {
        if !self.failed.contains(&sentence) {
            self.failed.push(sentence);
        }
    }

    fn go_on(&mut self, sentence: String) {
        if !self.goes_on.contains(&sentence) {
            self.goes_on.push(sentence);
        }
    }

    fn add(&mut self, more: Self) {
        more.failed.into_iter().for_each(|said| self.fail(said));
        more.goes_on.into_iter().for_each(|said| self.go_on(said));
    }
}

/// One phone round on an opened domain: run [`Files::on_round`] (pins and
/// release sweeps) followed by [`Files::write_back`], and say what there is to say of it.
///
/// A pinned file with other bytes than keeper put there is not written over. Where these are the
/// person's own save that settles, waits or went in this very round, nothing is wrong and nothing
/// is said of it; of any other the person hears.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) fn phone_round(files: &Files, wb: &mut WriteBack) -> PhoneRoundVm {
    let mut said = PhoneRoundVm::default();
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
                        _ => said.fail(refusal.sentence()),
                    }
                }
                for (path, error) in &pinned.failed {
                    said.fail(format!("{path}: {error}"));
                }
            }
            for release in report.edge.iter().chain(report.scheduled.iter()) {
                if let Some(sentence) = &release.sentence {
                    said.fail(sentence.clone());
                }
                for refusal in &release.refused {
                    said.fail(refusal.sentence());
                }
            }
        }
        Err(error) => said.fail(error.to_string()),
    }
    let mut own: HashSet<(String, String)> = HashSet::new();
    match files.write_back(wb) {
        Ok(report) => {
            for drive in report.drives {
                let waiting = drive.problems.iter().filter(|line| line.problem.waits());
                let saves = waiting
                    .map(|line| &line.path)
                    .chain(&drive.settling)
                    .chain(&drive.uploaded);
                own.extend(saves.map(|path| (drive.drive.clone(), path.clone())));
                for line in drive.problems {
                    if line.problem.waits() || line.problem == WriteBackProblem::MovedAsNew {
                        said.go_on(line.sentence);
                    } else {
                        said.fail(line.sentence);
                    }
                }
            }
        }
        Err(error) => said.fail(error.to_string()),
    }
    for (at, sentence) in modified {
        if !own.contains(&at) {
            said.fail(sentence);
        }
    }
    said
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
) -> PhoneRoundVm {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    forget_all_but(&names);
    let mut said = PhoneRoundVm::default();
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
                said.fail(error);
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
        for sentence in of_domain.failed.iter().chain(&of_domain.goes_on) {
            tracing::info!(%domain, when, %sentence, "files: phone round");
        }
        said.add(of_domain);
    }
    said
}

#[cfg(not(desktop))]
fn run_phone_rounds(app: &tauri::AppHandle, when: &'static str) -> PhoneRoundVm {
    use tauri::Manager as _;

    let Some(hq) = crate::hq_ipc::service() else {
        forget_all_but(&[]);
        return PhoneRoundVm::default();
    };
    let platform = Arc::clone(&app.state::<crate::ipc::AppState>().platform);
    let data_dir = match platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, when, "files: phone round skipped");
            return PhoneRoundVm {
                failed: vec![format!("no data directory: {error}")],
                ..PhoneRoundVm::default()
            };
        }
    };
    let said = rounds(platform.as_ref(), &data_dir, &hq, when, || {
        crate::notes_vault::register(app);
    });
    // A role may have followed its folder in the round, and the vaults' own files have come.
    crate::notes_vault::refresh(app);
    crate::sessions_root::refresh(app);
    // What an earlier run waited to send may have gone now.
    crate::picked_ipc::settle();
    said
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

    fn run(&self, when: &'static str) {
        TURNS.take(|| run_phone_rounds(&self.0, when));
    }
}

/// From the start on: the launch round, as soon as there are domains to run it over, and then one
/// for each link that comes or comes back.
#[cfg(not(desktop))]
pub(crate) fn begin(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(hq) = crate::hq_ipc::wait_service().await else {
            return;
        };
        opened(&hq).await;
        phone_files_all(&app, "launch");
        let rounds = Arc::new(AppRounds(app));
        crate::phone_wakes::follow(hq, rounds, crate::phone_wakes::PACE).await;
    });
}

/// Run a keeper-files round across every held domain on a blocking thread
/// (launch, foreground resume, or after a note save).
#[cfg(not(desktop))]
pub(crate) fn phone_files_all(app: &tauri::AppHandle, when: &'static str) {
    let _ = APP.set(app.clone());
    let app = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        TURNS.take(|| run_phone_rounds(&app, when));
    });
}

/// One round, now and here: what was sent outside of one is off the drives' cards when this returns.
#[cfg(not(desktop))]
pub(crate) fn round_now(when: &'static str) {
    if let Some(app) = APP.get() {
        TURNS.own(|| run_phone_rounds(app, when));
    }
}

/// Arm a foreground phone round after keeper saves a note into a keeper-files
/// vault, plus a follow-up pass once write-back's settle window has elapsed so
/// the edit uploads while keeper is in front.
#[cfg(not(desktop))]
pub(crate) fn arm_after_save() {
    let Some(app) = APP.get().cloned() else {
        return;
    };
    phone_files_all(&app, "note_save");
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(crate::phone_wakes::PACE.second).await;
        phone_files_all(&app, "note_save_settled");
    });
}

/// Pull-to-refresh / manual keeper-files round on a phone (119.5).
///
/// On phones runs the same foreground round on a blocking thread and returns
/// what there is to say of it; on desktop nothing, because
/// desktop runs its own background drivers.
#[tauri::command]
pub async fn files_phone_round(
    #[allow(unused_variables)] app: tauri::AppHandle,
) -> Result<PhoneRoundVm, IpcError> {
    #[cfg(not(desktop))]
    {
        let _ = APP.set(app.clone());
        tauri::async_runtime::spawn_blocking(move || {
            TURNS.own(|| run_phone_rounds(&app, "command"))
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
        Ok(PhoneRoundVm::default())
    }
}

#[cfg(test)]
#[path = "files_phone_tests.rs"]
mod tests;
