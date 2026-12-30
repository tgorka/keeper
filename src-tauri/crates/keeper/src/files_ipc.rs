//! Shell call sites of `keeper-files`' device-local state (story 119.1): a
//! drive's folder on this device, pins, materialize and release of one
//! file, *Release now*, a drive's release mode, and the success edge that
//! drives pins and release. Each call is addressed `(domain, drive, path)`,
//! the path drive-relative and resolved by `keeper-files` through
//! `keeper-paths`; every decision is `keeper-files`'. Opens the domain as
//! [`crate::files_readonly_ipc::open`] does. Write-back (story 119.2): one
//! [`WriteBack`] per held domain on its own thread, and its folder cards.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::after_stop::HeldChoice;
use keeper_files::local::{DriveRelease, Materialized, Pinned};
use keeper_files::writeback::{Cards, WriteBack, WriteBackVm};
use keeper_files::{Files, Listed, Target};
use keeper_files_api::local::{ReleaseMode, Trigger};
use keeper_files_api::roles::{DriveRoles, NOTES};
use keeper_hq_client::Hq;
use keeper_ports::LinkState;

use crate::hq_ipc::Relayed;

/// How often the success edge is looked for.
#[cfg_attr(not(desktop), allow(dead_code))]
const ROUND_POLL: Duration = Duration::from_secs(30);

/// The longest write-back goes without a full look while domains are held.
#[cfg_attr(not(desktop), allow(dead_code))]
const WRITE_BACK_SWEEP: Duration = Duration::from_secs(60);

#[cfg_attr(not(desktop), allow(dead_code))]
#[derive(Default)]
struct WriteBackQueue {
    woken: HashSet<String>,
    nudged: bool,
    stopping: bool,
}

#[cfg_attr(not(desktop), allow(dead_code))]
#[derive(Default)]
struct WriteBackSignal {
    state: Mutex<WriteBackQueue>,
    ready: Condvar,
}

#[cfg_attr(not(desktop), allow(dead_code))]
impl WriteBackSignal {
    fn wake(&self, domain: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.woken.insert(domain.to_owned());
        self.ready.notify_all();
    }

    fn nudge(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.nudged = true;
        self.ready.notify_all();
    }

    #[cfg(any(test, desktop))]
    fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.stopping = true;
        self.ready.notify_all();
    }

    fn take_wake(&self, domain: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .woken
            .remove(domain)
    }

    fn clear_nudge(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .nudged = false;
    }

    fn wait(&self, timeout: Option<Duration>) -> bool {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = |s: &WriteBackQueue| s.stopping || s.nudged || !s.woken.is_empty();
        let mut guard = match timeout {
            Some(Duration::ZERO) => guard,
            Some(duration) => {
                self.ready
                    .wait_timeout_while(guard, duration, |s| !pending(s))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .ready
                .wait_while(guard, |s| !pending(s))
                .unwrap_or_else(PoisonError::into_inner),
        };
        if guard.stopping {
            return false;
        }
        guard.nudged = false;
        true
    }
}

#[cfg_attr(not(desktop), allow(dead_code))]
static WRITE_BACK_SIGNAL: LazyLock<Arc<WriteBackSignal>> =
    LazyLock::new(|| Arc::new(WriteBackSignal::default()));

/// Wake the embedded write-back worker for `domain` (or all held domains when
/// `None`).
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn wake_write_back(domain: Option<&str>) {
    match domain {
        Some(domain) => WRITE_BACK_SIGNAL.wake(domain),
        None => WRITE_BACK_SIGNAL.nudge(),
    }
}

/// keeper ends, and runs the drives itself: what it wrote goes to the disks, and that is
/// noted, bounded ([`Files::end_whole`]).
#[cfg(desktop)]
pub(crate) fn end_whole_for_quit() {
    const WITHIN: Duration = Duration::from_secs(3);
    let Some(hq) = crate::hq_ipc::service().filter(|_| !crate::hq_ipc::in_daemon_mode()) else {
        return;
    };
    WRITE_BACK_SIGNAL.stop();
    let until = Instant::now() + WITHIN;
    let domains = hq.domains().borrow().domains.clone();
    for domain in domains {
        if let Ok(files) = crate::files_readonly_ipc::open(&hq, &domain.name, false) {
            files.end_whole(until.saturating_duration_since(Instant::now()));
        }
    }
}

/// Each held domain's write-back cards, by domain.
static WRITE_BACK_CARDS: LazyLock<Mutex<HashMap<String, Cards>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The domains whose folders were looked through to the end, the last time too: their cards are
/// as things are.
static LOOKED: LazyLock<Mutex<std::collections::HashSet<String>>> = LazyLock::new(Mutex::default);

fn looked() -> std::sync::MutexGuard<'static, std::collections::HashSet<String>> {
    LOOKED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_back_cards() -> std::sync::MutexGuard<'static, HashMap<String, Cards>> {
    WRITE_BACK_CARDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Every card as it is now.
#[cfg(not(desktop))]
pub(crate) fn cards_now() -> HashMap<String, std::collections::BTreeMap<String, WriteBackVm>> {
    let copy = |cards: &Cards| cards.lock().unwrap_or_else(PoisonError::into_inner).clone();
    write_back_cards()
        .iter()
        .map(|(domain, cards)| (domain.clone(), copy(cards)))
        .collect()
}

/// `drive`'s write-back card in `domain`, after the last pass.
pub(crate) fn write_back_card(domain: &str, drive: &str) -> Option<WriteBackVm> {
    let cards = write_back_cards().get(domain).cloned()?;
    let cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
    cards.get(drive).cloned()
}

/// How many places in the folders of `domain`'s drives have a change that is not sent, as this
/// process' own write-back found them; `None` until it has looked through them once to the end,
/// and after a pass that failed: the cards are as the one before it found things. Nor is it known
/// where the folder of a drive is here and could not be looked through.
#[cfg(any(target_os = "linux", target_os = "macos"))]
/// A save that waits in the queue by a request of `queued` is counted there, and not here.
pub(crate) fn unsent_in_folders(
    domain: &str,
    queued: &std::collections::BTreeSet<String>,
) -> Option<u32> {
    if !looked().contains(domain) {
        return None;
    }
    let cards = write_back_cards().get(domain).cloned()?;
    let cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
    let owed = cards
        .values()
        .map(|card| card.unsent(|request| queued.contains(request)));
    u32::try_from(owed.sum::<Option<usize>>()?).ok()
}

fn refusal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: true,
    }
}

fn hq() -> Result<Arc<Hq>, IpcError> {
    crate::hq_ipc::require()
}

fn at(drive: String, path: String) -> Target {
    Target::Path { drive, path }
}

/// Run `call` on `domain` opened with a `transfer`, off the async runtime; without one for a
/// drive's roles, which stand on this device alone, and so before its server was reached, too.
async fn with_files<T, F>(domain: String, transfer: bool, call: F) -> Result<T, IpcError>
where
    T: Send + 'static,
    F: FnOnce(&Files) -> Result<T, keeper_files::FilesError> + Send + 'static,
{
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = if transfer {
            crate::files_readonly_ipc::open(&hq, &domain, true)?
        } else {
            crate::files_readonly_ipc::read_here(&hq, &domain)?
        };
        call(&files).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// Choose `folder` (absolute) as `drive`'s folder on this device. The notes
/// and sessions registries read a drive with a folder, so they rescan.
#[tauri::command]
pub async fn files_set_folder(
    app: tauri::AppHandle,
    domain: String,
    drive: String,
    folder: PathBuf,
) -> Result<(), IpcError> {
    // Daemon mode (story E05 S2): the folder picked here is set on
    // keeperd's drive state.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        crate::relay::call(
            "files_set_folder",
            serde_json::json!({"domain": domain, "drive": drive, "folder": folder}),
        )
        .await?;
        held_moved().await?;
        roles_changed(&app);
        return Ok(());
    }
    with_files(domain, true, move |files| files.set_folder(&drive, &folder)).await?;
    roles_changed(&app);
    Ok(())
}

/// `drive`'s roles on this device: role (`notes`, `recordings`, `voices`,
/// `sessions`) → its folder in the drive, `""` for the drive's root
/// (119.4-AC12).
#[tauri::command]
pub async fn files_roles(
    domain: String,
    drive: String,
) -> Result<Relayed<BTreeMap<String, String>>, IpcError> {
    relayed!(
        "files_roles",
        serde_json::json!({"domain": domain, "drive": drive})
    );
    with_files(domain, false, move |files| {
        files.roles(&drive).map(|roles| roles.0)
    })
    .await
    .map(Relayed::Here)
}

/// Why a notes vault cannot be the drive itself (`notes_files::register_drive`): it keeps its
/// index, its spaces and its templates in its folder, and pins all of it.
const VAULT_NEEDS_A_FOLDER: &str = "The notes vault needs a folder in the drive, for example \
notes. keeper makes the folder if it is not there.";

/// `roles` as a drive may have them here, or why not.
fn roles_of(roles: &BTreeMap<String, String>) -> Result<DriveRoles, String> {
    let mut set = DriveRoles::default();
    for (role, folder) in roles {
        set.set(role, folder).map_err(|refused| {
            keeper_files::FilesError::PathRefused(refused.to_string()).to_string()
        })?;
    }
    match set.get(NOTES) {
        Some("") => Err(VAULT_NEEDS_A_FOLDER.to_owned()),
        _ => Ok(set),
    }
}

/// Give `drive` exactly `roles` on this device (stored beside its folder and
/// pins, carried by the device file), start its pins from the defaults when
/// it has none or pin a role this change adds, and rescan the notes vaults
/// and sessions zones, so the vault, the recordings destination and the
/// ledger may be set to it. A role folder outside the drive or overlapping
/// another role's is refused and nothing is stored, and so is a notes vault
/// without a folder ([`VAULT_NEEDS_A_FOLDER`]). On a phone a round follows: a
/// drive that has no folder on it yet gets one, and in it its vault.
#[tauri::command]
pub async fn files_set_roles(
    app: tauri::AppHandle,
    domain: String,
    drive: String,
    roles: BTreeMap<String, String>,
) -> Result<(), IpcError> {
    // Also where keeperd holds the drives, whose own rule lets a role be the drive itself.
    let set = roles_of(&roles).map_err(refusal)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        crate::relay::call(
            "files_set_roles",
            serde_json::json!({"domain": domain, "drive": drive, "roles": roles}),
        )
        .await?;
        held_moved().await?;
        roles_changed(&app);
        return Ok(());
    }
    with_files(domain, false, move |files| {
        files.set_roles_pinned(&drive, &set, crate::files_drives::this_device_use())
    })
    .await?;
    roles_changed(&app);
    Ok(())
}

/// Daemon mode: keeperd's held drives read again now, so the rescans that
/// follow see the folder or roles just set (the `files_held` stream would
/// bring them a moment later).
/// `Err` when keeperd did not answer: the change was made there, and the
/// window says it could not read it back.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn held_moved() -> Result<(), IpcError> {
    crate::files_drives::daemon::refresh_held()
        .await
        .map(drop)
        .map_err(|error| {
            tracing::warn!(message = %error.message, "files: keeperd's held drives not read again");
            IpcError {
                message: format!(
                    "keeper's background service made the change, but the window could not read \
                     its drives back: {}",
                    error.message
                ),
                ..error
            }
        })
}

/// Whether the drives held `now` are others than at the look `before`. At the first look any
/// are: they came after what reads them had started.
fn are_others(
    before: Option<&[crate::files_drives::HeldDrive]>,
    now: &[crate::files_drives::HeldDrive],
) -> bool {
    before.unwrap_or_default() != now
}

/// What [`spawn_round_driver`] calls when the held drives are others than
/// before, a role that followed its folder among them (D-100).
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn held_differ(app: &tauri::AppHandle) {
    roles_changed(app);
}

fn roles_changed(app: &tauri::AppHandle) {
    #[cfg(desktop)]
    crate::notes_vault::refresh(app);
    // A drive has its folder on a phone, and a vault its files, after the next rounds.
    #[cfg(not(desktop))]
    {
        crate::notes_vault::register(app);
        crate::files_phone::rounds_from_now("roles");
    }
    crate::sessions_root::refresh(app);
    crate::ipc::recordings_drives_changed(app);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    crate::shell_mode::notify_report();
    wake_write_back(None);
}

/// Pin a file or folder: kept here and fetched as it arrives.
#[tauri::command]
pub async fn files_pin(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<Pinned>, IpcError> {
    relayed!(
        "files_pin",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, true, move |files| {
        files.pin(&at(drive, path), &mut |_| {})
    })
    .await
    .map(Relayed::Here)
}

/// Remove a pin; whether there was one.
#[tauri::command]
pub async fn files_unpin(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<bool>, IpcError> {
    relayed!(
        "files_unpin",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, true, move |files| files.unpin(&at(drive, path)))
        .await
        .map(Relayed::Here)
}

/// Fetch one file into its drive's folder.
#[tauri::command]
pub async fn files_materialize(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<Materialized>, IpcError> {
    relayed!(
        "files_materialize",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, true, move |files| {
        files.materialize(&at(drive, path), &mut |_| {})
    })
    .await
    .map(Relayed::Here)
}

/// Let one file go from this device now (*Release*).
#[tauri::command]
pub async fn files_dehydrate(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<Listed>, IpcError> {
    relayed!(
        "files_dehydrate",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, true, move |files| files.dehydrate(&at(drive, path)))
        .await
        .map(Relayed::Here)
}

/// Do as a person chose with what is to check of `drive` since the system stopped: with the
/// file at `path`, or with all of them while the offered set matches `token`. How many it was.
#[tauri::command]
pub async fn files_held_choose(
    domain: String,
    drive: String,
    path: Option<String>,
    choice: HeldChoice,
    token: Option<String>,
) -> Result<Relayed<u32>, IpcError> {
    relayed!(
        "files_held_choose",
        serde_json::json!({
            "domain": domain, "drive": drive, "path": path, "choice": choice, "token": token
        })
    );
    let of = domain.clone();
    let done = with_files(domain, true, move |files| {
        files.choose_held(&drive, path.as_deref(), choice, token.as_deref())
    })
    .await?;
    wake_write_back(Some(&of));
    // A phone has no driver of its own: a round now, and one when a file has settled.
    #[cfg(not(desktop))]
    crate::files_phone::arm_after_save();
    Ok(Relayed::Here(done))
}

/// Remove one file deleted elsewhere that stayed on this disk because keeper
/// could not tell whether a program had it open (`WriteBackProblem::OpenUnknown`,
/// Story 0.5).
#[tauri::command]
pub async fn files_remove_deleted_here(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<bool>, IpcError> {
    relayed!(
        "files_remove_deleted_here",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    let of = domain.clone();
    let drive_for_card = drive.clone();
    let path_for_card = path.clone();
    let removed = with_files(domain, true, move |files| {
        files.remove_deleted_here(&drive, &path)
    })
    .await?;
    if let Some(cards) = write_back_cards().get(&of).cloned() {
        keeper_files::writeback::clear_open_unknown(&cards, &drive_for_card, &path_for_card);
    }
    wake_write_back(Some(&of));
    Ok(Relayed::Here(removed))
}

/// *Release now*: one pass over every drive of `domain` with a folder.
#[tauri::command]
pub async fn files_release_now(domain: String) -> Result<Relayed<Vec<DriveRelease>>, IpcError> {
    relayed!("files_release_now", serde_json::json!({"domain": domain}));
    with_files(domain, true, move |files| files.release(Trigger::Request))
        .await
        .map(Relayed::Here)
}

/// Set `drive`'s release mode (`None` removes it).
#[tauri::command]
pub async fn files_set_release_mode(
    domain: String,
    drive: String,
    mode: Option<ReleaseMode>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "files_set_release_mode",
        serde_json::json!({"domain": domain, "drive": drive, "mode": mode})
    );
    with_files(domain, true, move |files| {
        files.set_release_mode(&drive, mode.as_ref())
    })
    .await
    .map(Relayed::Here)
}

/// The success edge: every held domain whose replica is connected with
/// nothing waiting in its outbox has completed a round, and `keeper-files`
/// runs what follows it ([`Files::on_round`]): pins, the release pass under
/// each drive's mode, and a scheduled drive's slot.
///
/// In daemon mode keeperd runs every drive's rounds (`keeper-daemon`'s
/// `drives`): the window starts none, and answers `false`.
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn spawn_round_driver(changed: impl Fn() + Send + 'static) -> bool {
    if crate::hq_ipc::in_daemon_mode() {
        tracing::info!(
            "files: keeper's background service runs the drives' rounds; the window starts none"
        );
        return false;
    }
    tauri::async_runtime::spawn(async move {
        let mut held = None;
        let mut linked = None;
        loop {
            tokio::time::sleep(ROUND_POLL).await;
            let Some(hq) = crate::hq_ipc::service() else {
                continue;
            };
            let names: Vec<String> = hq
                .domains()
                .borrow()
                .domains
                .iter()
                .map(|entry| entry.name.clone())
                .collect();
            for domain in names {
                let Some(link) = hq.domain_link(&domain) else {
                    continue;
                };
                let state = link.source.replica.state();
                if state.link != LinkState::Connected || state.outbox != 0 {
                    continue;
                }
                let hq = Arc::clone(&hq);
                let ran = tauri::async_runtime::spawn_blocking(move || {
                    let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
                    files
                        .on_round()
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                })
                .await;
                if let Ok(Err(error)) = ran {
                    tracing::debug!(%error, "files: a round's pins and release did not run");
                }
            }
            // A role follows its folder when that is moved on another device
            // (D-100), and what reads the drive by its roles looks again, as it
            // does when the background service names other drives. Track linked
            // drives separately too so recordings notice when an offline drive
            // links in this run.
            let now = tauri::async_runtime::spawn_blocking(|| {
                (
                    crate::files_drives::held(),
                    crate::files_drives::held_linked(),
                )
            })
            .await;
            if let Ok((now_held, now_linked)) = now {
                if are_others(held.as_deref(), &now_held)
                    || are_others(linked.as_deref(), &now_linked)
                {
                    changed();
                }
                held = Some(now_held);
                linked = Some(now_linked);
            }
        }
    });
    true
}

/// Write-back (119.2): one [`WriteBack`] per held domain, kept for the
/// app's life on its own thread (a pass blocks on uploads). A pass runs
/// when the watcher names a change, when a settling path's window is over,
/// and at least every [`WRITE_BACK_SWEEP`].
///
/// In daemon mode keeperd runs every drive's write-back (`keeper-daemon`'s
/// `drives`): the window starts none, and answers `false`.
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn spawn_write_back_driver() -> bool {
    if crate::hq_ipc::in_daemon_mode() {
        tracing::info!("files: keeper's background service runs the drives' write-back; the window starts none");
        return false;
    }
    let watcher_signal = Arc::clone(&WRITE_BACK_SIGNAL);
    tauri::async_runtime::spawn(async move {
        while !crate::hq_ipc::started() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let Some(hq) = crate::hq_ipc::service() else {
            return;
        };
        watcher_signal.nudge();
        let mut domains = hq.domains();
        let mut status = hq.status();
        loop {
            tokio::select! {
                res = domains.changed() => {
                    if res.is_err() {
                        return;
                    }
                }
                res = status.changed() => {
                    if res.is_err() {
                        return;
                    }
                }
            }
            watcher_signal.nudge();
        }
    });
    let signal = Arc::clone(&WRITE_BACK_SIGNAL);
    let spawned = std::thread::Builder::new()
        .name("files-write-back".to_owned())
        .spawn(move || {
            let mut domains: HashMap<String, (WriteBack, Option<Instant>)> = HashMap::new();
            loop {
                signal.clear_nudge();
                if let Some(hq) = crate::hq_ipc::service() {
                    let names: Vec<String> = hq
                        .domains()
                        .borrow()
                        .domains
                        .iter()
                        .map(|entry| entry.name.clone())
                        .collect();
                    domains.retain(|name, _| names.contains(name));
                    keep_cards_of(&names);
                    for domain in names {
                        write_back_domain(
                            &signal,
                            &domain,
                            &mut domains,
                            |wb| {
                                let link = hq.domain_link(&domain);
                                let there = link.is_some_and(|link| {
                                    link.source.replica.state().link == LinkState::Connected
                                });
                                // The look after a stop needs more: an up-to-date list of the drive.
                                there
                                    && (!wb.is_looking()
                                        || crate::files_readonly_ipc::open(&hq, &domain, true)
                                            .is_ok_and(|files| {
                                                files.may_look_on().unwrap_or(false)
                                            }))
                            },
                            |wb| {
                                let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
                                let ran = files.write_back(wb).map_err(|error| error.to_string());
                                ran.map(|_| ())
                            },
                        );
                    }
                } else {
                    domains.clear();
                    keep_cards_of(&[]);
                }
                let now_ms = now_epoch_ms();
                let wait = next_write_back_wait(&domains, now_ms, WRITE_BACK_SWEEP);
                if !signal.wait(wait) {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "files: write-back did not start");
        return false;
    }
    true
}

pub(crate) fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
}

#[cfg_attr(not(desktop), allow(dead_code))]
fn next_write_back_wait(
    domains: &HashMap<String, (WriteBack, Option<Instant>)>,
    now_ms: i64,
    sweep: Duration,
) -> Option<Duration> {
    if domains.is_empty() {
        return None;
    }
    let mut wait = sweep;
    for (wb, last) in domains.values() {
        if let Some(at_ms) = wb.next_settle_ms(now_ms) {
            let due_ms = u64::try_from(at_ms.saturating_sub(now_ms).max(0)).unwrap_or(0);
            wait = wait.min(Duration::from_millis(due_ms));
        }
        let sweep_due = last.map_or(Duration::ZERO, |at| sweep.saturating_sub(at.elapsed()));
        wait = wait.min(sweep_due);
        if wb.awaits_the_server() {
            wait = wait.min(Duration::from_secs(1));
        }
    }
    Some(wait)
}

/// Take away the cards of every domain but `names`: this device holds no other.
pub(crate) fn keep_cards_of(names: &[String]) {
    write_back_cards().retain(|name, _| names.contains(name));
}

/// From now on what `wb` finds in `domain` is on its drives' cards.
pub(crate) fn track_cards(domain: &str, wb: &WriteBack) {
    // Empty cards of one that came, or came back: nobody has looked yet.
    looked().remove(domain);
    write_back_cards().insert(domain.to_owned(), wb.cards());
}

/// `look` goes through the domain's folders once; `server_there` says whether the server is
/// reachable (and ready for any post-stop look still under way).
#[cfg_attr(not(desktop), allow(dead_code))]
fn write_back_domain(
    signal: &WriteBackSignal,
    domain: &str,
    domains: &mut HashMap<String, (WriteBack, Option<Instant>)>,
    server_there: impl Fn(&WriteBack) -> bool,
    look: impl Fn(&mut WriteBack) -> Result<(), String>,
) {
    let (wb, last) = domains.entry(domain.to_owned()).or_insert_with(|| {
        let wb = WriteBack::new();
        track_cards(domain, &wb);
        (wb, None)
    });
    let now_ms = now_epoch_ms();
    let there = server_there(wb);
    // *Sync now* asked for a pass (`files_sync_ipc` or `wake_write_back`); the ask is spent here.
    let due = wb.note_the_server(there)
        || signal.take_wake(domain)
        || crate::files_sync_ipc::take_wake(domain)
        || wb.wait(Duration::ZERO)
        || wb.next_settle_ms(now_ms).is_some_and(|at| at <= now_ms)
        || last.is_none_or(|at| at.elapsed() >= WRITE_BACK_SWEEP);
    if !due {
        return;
    }
    *last = Some(Instant::now());
    let ran = match look(wb) {
        Ok(()) if wb.wait(Duration::ZERO) => {
            *last = Some(Instant::now());
            look(wb)
        }
        ran => ran,
    };
    match ran {
        Ok(()) => {
            looked().insert(domain.to_owned());
        }
        Err(error) => {
            tracing::debug!(%error, "files: a write-back pass did not run");
            looked().remove(domain);
        }
    }
}

#[cfg(test)]
mod write_back_signal_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{next_write_back_wait, WriteBack, WriteBackSignal, WRITE_BACK_SWEEP};

    /// The first look into a large folder takes its time, and until its end nobody knows what
    /// is there; nor does anybody after one that failed.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn safe_to_close_cannot_tell_while_the_first_look_goes_on() {
        use super::write_back_domain;
        let unsent_in_folders =
            |domain| super::unsent_in_folders(domain, &std::collections::BTreeSet::new());
        let signal = WriteBackSignal::default();
        for _ in 0..2 {
            let mut domains = std::collections::HashMap::new();
            write_back_domain(
                &signal,
                "alpha",
                &mut domains,
                |_| false,
                |_| {
                    assert_eq!(unsent_in_folders("alpha"), None);
                    Ok(())
                },
            );
            assert_eq!(unsent_in_folders("alpha"), Some(0));
            signal.wake("alpha");
            write_back_domain(
                &signal,
                "alpha",
                &mut domains,
                |_| false,
                |_| Err("full".to_owned()),
            );
            assert_eq!(unsent_in_folders("alpha"), None);
        }
    }

    #[test]
    fn idle_worker_wakes_immediately_on_enqueue_and_stops_cleanly() {
        let signal = Arc::new(WriteBackSignal::default());
        let worker_signal = Arc::clone(&signal);
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            while worker_signal.wait(None) {
                if worker_signal.take_wake("tgdrive") {
                    tx.send("woken").expect("sent");
                }
            }
            tx.send("stopped").expect("sent");
        });

        assert!(
            rx.recv_timeout(Duration::from_millis(60)).is_err(),
            "idle worker must not wake spuriously"
        );

        let started = Instant::now();
        signal.wake("tgdrive");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).expect("woken"),
            "woken"
        );
        assert!(started.elapsed() < Duration::from_millis(250));

        let stopping = Instant::now();
        signal.stop();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).expect("stopped"),
            "stopped"
        );
        handle.join().expect("joined");
        assert!(stopping.elapsed() < Duration::from_millis(250));
    }

    #[test]
    fn wait_duration_blocks_indefinitely_when_empty_and_respects_sweep() {
        let mut domains = std::collections::HashMap::new();
        assert_eq!(
            next_write_back_wait(&domains, 1_000, WRITE_BACK_SWEEP),
            None
        );

        domains.insert(
            "tgdrive".to_owned(),
            (WriteBack::new().without_watcher(), Some(Instant::now())),
        );
        let wait = next_write_back_wait(&domains, 1_000, WRITE_BACK_SWEEP).expect("bounded");
        assert!(wait <= WRITE_BACK_SWEEP && wait > Duration::from_secs(50));
    }
}

#[cfg(test)]
#[path = "files_ipc_conflicts_tests.rs"]
mod conflicts_tests;

#[cfg(test)]
mod roles_tests {
    use super::*;

    /// "Saved." was said to a notes vault at the drive's top folder, and no vault came of it.
    #[test]
    fn a_notes_vault_without_a_folder_is_refused_in_words() {
        let of = |roles: &[(&str, &str)]| {
            let roles = roles
                .iter()
                .map(|(role, folder)| ((*role).to_owned(), (*folder).to_owned()))
                .collect();
            roles_of(&roles).map(|set| set.0)
        };
        for none in ["", "  "] {
            let refused = of(&[(NOTES, none)]);
            assert_eq!(refused, Err(VAULT_NEEDS_A_FOLDER.to_owned()));
        }
        let set = of(&[(NOTES, "round six/")]).expect("a folder of the drive");
        assert_eq!(set.get(NOTES).map(String::as_str), Some("round six"));
        // The other roles may be the drive itself, as before.
        assert!(of(&[("recordings", "")]).is_ok());
        assert!(of(&[]).is_ok());
    }
}
