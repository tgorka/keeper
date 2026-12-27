//! What this device and keeper's own processes use now (epic-journey-places,
//! JP/AD-7), and the one way it leaves the device (graph-modules E05 S3, D-91).
//!
//! It is read when somebody asks ([`read`], the shell's `device_facts`, for
//! the river map) and, only while the person switched `device.share_figures`
//! on here, once a minute by the process that holds the replicas ([`share`]):
//! `keeperd`, or the app where it hosts the core. That one puts it on the
//! directory's key of the person's own drive as this device's presence: no
//! row, no event, and gone with the switch, the drive or the connection.
//!
//! A figure that could not be read is `None`, never 0: "not known" is a sentence
//! the place can say, and a zero would be a lie about a busy machine.
//!
//! What keeper uses is what its two programs and everything they started use. On
//! a Mac the system starts a window's page itself, for no parent of ours, so
//! there the app's row is the app alone. Memory is each process' resident set,
//! as `top` has it: pages several of them share are in each.

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::Arc;
use std::time::Duration;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_hq_client::{vm::DeviceFiguresVm, Hq};
use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use tokio::{sync::watch, time::Instant};
use ts_rs::TS;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::state::StateStore;

/// Between the two samples a processor's use is the difference of. `sysinfo`
/// needs 200 ms; over half a second the answer is steadier than one busy moment.
const BETWEEN: Duration = Duration::from_millis(500);

/// One of keeper's own processes and what it uses now.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceProcessVm {
    /// `keeper` for the app itself and what it started, `keeperd` for the
    /// background service and what it started.
    pub name: String,
    /// Of the whole device, 0 to 100, as [`DeviceFactsVm::cpu_percent`] is.
    pub cpu_percent: f32,
    #[ts(type = "number")]
    pub memory_bytes: u64,
}

/// What this device uses now, measured at `atMs`. A figure that could not be read is `null`, never 0.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceFactsVm {
    #[ts(type = "number")]
    pub at_ms: i64,
    /// Of the whole device, 0 to 100.
    pub cpu_percent: Option<f32>,
    #[ts(type = "number | null")]
    pub memory_used_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub memory_total_bytes: Option<u64>,
    /// Of the disk that holds keeper's data.
    #[ts(type = "number | null")]
    pub disk_free_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub disk_total_bytes: Option<u64>,
    pub keeper: Vec<DeviceProcessVm>,
}

/// The app itself, by the name its row has.
const APP: &str = "keeper";
/// The background service, by the name of its program, which its row has too.
const SERVICE: &str = "keeperd";

/// Whether a process of this name is the background service. The name and not
/// the path of its executable: `keeperd` keeps the kernel from showing that to
/// anyone (it is not dumpable), its own window included. A Nix wrapper puts a
/// dot before it and more after, of which Linux keeps fifteen characters.
fn is_service(name: &str) -> bool {
    name == SERVICE
        || name
            .strip_prefix('.')
            .and_then(|name| name.strip_prefix(SERVICE))
            .is_some_and(|rest| rest.starts_with('-'))
}

/// Which of keeper's two programs each process belongs to: a `keeperd` is
/// known by its name ([`is_service`]), `app` is this process where it is none,
/// and every other process goes to the nearest of them above it. The nearest,
/// because the service opens the app's window: the app is then its child and is
/// still the app. Asked by the service, that window is one of its own.
fn belonging(
    parents: &BTreeMap<Pid, Option<Pid>>,
    services: &[Pid],
    app: Pid,
) -> BTreeMap<Pid, &'static str> {
    let of = |start: Pid| {
        let mut at = start;
        // A chain is as long as there are processes at most: a table read while
        // processes come and go could name a parent twice.
        for _ in 0..=parents.len() {
            if services.contains(&at) {
                return Some(SERVICE);
            }
            if at == app {
                return Some(APP);
            }
            at = (*parents.get(&at)?)?;
        }
        None
    };
    parents
        .keys()
        .filter_map(|pid| of(*pid).map(|name| (*pid, name)))
        .collect()
}

/// One row a program: what its processes use, together.
fn summed(uses: impl IntoIterator<Item = (&'static str, f32, u64)>) -> Vec<DeviceProcessVm> {
    let mut rows: BTreeMap<&'static str, (f32, u64)> = BTreeMap::new();
    for (name, cpu, memory) in uses {
        let row = rows.entry(name).or_default();
        row.0 += cpu;
        row.1 = row.1.saturating_add(memory);
    }
    rows.into_iter()
        .map(|(name, (cpu, memory_bytes))| DeviceProcessVm {
            name: name.to_owned(),
            cpu_percent: cpu.clamp(0.0, 100.0),
            memory_bytes,
        })
        .collect()
}

/// Read them all: two samples [`BETWEEN`] apart, so this blocks that long.
/// `data` is the folder keeper keeps its data in.
#[must_use]
pub fn read(data: Option<&Path>, now_ms: impl FnOnce() -> i64) -> DeviceFactsVm {
    let mut system = System::new();
    system.refresh_cpu_usage();
    let what = ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .without_tasks();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
    let parents = system
        .processes()
        .iter()
        .map(|(pid, process)| (*pid, process.parent()))
        .collect();
    let services: Vec<Pid> = system
        .processes()
        .iter()
        .filter(|(_, process)| process.name().to_str().is_some_and(is_service))
        .map(|(pid, _)| *pid)
        .collect();
    let ours = belonging(&parents, &services, Pid::from_u32(std::process::id()));

    std::thread::sleep(BETWEEN.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL));
    system.refresh_cpu_usage();
    let again: Vec<Pid> = ours.keys().copied().collect();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&again), true, what);
    system.refresh_memory();

    // `sysinfo` counts a process against one core; the device's own figure is of
    // all of them, and the two stand under each other.
    let cores = system.cpus().len();
    let keeper = summed(ours.iter().filter_map(|(pid, name)| {
        let process = system.process(*pid)?;
        let cpu = process.cpu_usage() / cores.max(1) as f32;
        Some((*name, cpu, process.memory()))
    }));
    let memory = Some(system.total_memory()).filter(|total| *total > 0);
    let disk = |space: fn(&Path) -> std::io::Result<u64>| {
        data.and_then(|data| match space(data) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                tracing::debug!(%error, "device facts: the disk was not measured");
                None
            }
        })
    };
    DeviceFactsVm {
        at_ms: now_ms(),
        cpu_percent: (cores > 0).then(|| system.global_cpu_usage().clamp(0.0, 100.0)),
        memory_used_bytes: memory.map(|_| system.used_memory()),
        memory_total_bytes: memory,
        disk_free_bytes: disk(|path| fs4::available_space(path)),
        disk_total_bytes: disk(|path| fs4::total_space(path)),
        keeper,
    }
}

impl DeviceFactsVm {
    /// What a device tells the person's others: keeper's programs together, and
    /// no process by name.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[must_use]
    pub fn figures(&self) -> DeviceFiguresVm {
        let together = !self.keeper.is_empty();
        let cpu: f32 = self.keeper.iter().map(|one| one.cpu_percent).sum();
        let memory = self.keeper.iter().map(|one| one.memory_bytes);
        DeviceFiguresVm {
            at_ms: self.at_ms,
            cpu_percent: self.cpu_percent,
            memory_used_bytes: self.memory_used_bytes,
            memory_total_bytes: self.memory_total_bytes,
            disk_free_bytes: self.disk_free_bytes,
            disk_total_bytes: self.disk_total_bytes,
            keeper_cpu_percent: together.then(|| cpu.clamp(0.0, 100.0)),
            keeper_memory_bytes: together.then(|| memory.fold(0, u64::saturating_add)),
        }
    }
}

/// The figures leave this device no more often than this.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const EVERY: Duration = Duration::from_secs(60);

/// [`Hq::tell_figures`] off the async workers. What was not told is told at the
/// next turn, and what was not left stood on a connection that is gone.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn tell(hq: &Arc<Hq>, domain: &str, figures: Option<DeviceFiguresVm>) {
    let (hq, at) = (Arc::clone(hq), domain.to_owned());
    let told = tokio::task::spawn_blocking(move || hq.tell_figures(&at, figures.as_ref())).await;
    let why = match told {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error.to_string(),
        Err(error) => error.to_string(),
    };
    tracing::debug!(target: "keeper::daemon", domain, %why, "this device's figures were not told");
}

/// While `device.share_figures` is on in `store`, tell the figures `read`
/// measures on the key of each drive that is the person's own, once in
/// [`EVERY`] at most, until `quit`. A drive is told once this device hears it:
/// the replica clears its own place on the key with every new connection, and
/// says so by then. The document of one minute replaces the last one's, so a
/// new connection has it again at the next turn at the latest. The switch
/// turned off, or a drive that is not the person's alone any more, leaves the
/// key at once; a document the replica has not sent yet goes out right before
/// that leave. Nothing is read or asked while it is off.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn share(
    hq: Arc<Hq>,
    store: Arc<StateStore>,
    read: impl Fn() -> DeviceFactsVm + Send + Sync + 'static,
    mut quit: watch::Receiver<bool>,
) {
    let read = Arc::new(read);
    let mut drives = hq.own_drives();
    let mut switch = store.changes();
    // Where a document of this device may stand, and when the last one was told.
    let mut stands: Vec<String> = Vec::new();
    let mut last: Option<Instant> = None;
    while !*quit.borrow() {
        switch.mark_unchanged();
        let own = drives.borrow_and_update().clone();
        let own = if store.shares_figures() {
            own
        } else {
            Vec::new()
        };
        let (stay, gone): (Vec<String>, Vec<String>) = stands
            .into_iter()
            .partition(|domain| own.iter().any(|drive| drive.domain == *domain));
        stands = stay;
        for domain in &gone {
            tell(&hq, domain, None).await;
        }
        let due = last.map(|last| last + EVERY);
        let heard = own.iter().any(|drive| drive.heard);
        if heard && due.is_none_or(|due| due <= Instant::now()) {
            let measure = Arc::clone(&read);
            let measured = tokio::task::spawn_blocking(move || measure().figures()).await;
            let Ok(figures) = measured else {
                last = Some(Instant::now());
                continue;
            };
            // That took a while: the switch and the drives as they are now.
            let own = drives.borrow().clone();
            let heard = own.into_iter().filter(|drive| drive.heard);
            for drive in heard.filter(|_| store.shares_figures()) {
                tell(&hq, &drive.domain, Some(figures.clone())).await;
                // Not before: the replica may have been at a long round.
                last = Some(Instant::now());
                if !stands.contains(&drive.domain) {
                    stands.push(drive.domain);
                }
            }
            continue;
        }
        let turn = async {
            match due.filter(|_| heard) {
                Some(due) => tokio::time::sleep_until(due).await,
                None => std::future::pending().await,
            }
        };
        let more = tokio::select! {
            () = turn => Ok(()),
            more = switch.changed() => more,
            more = drives.changed() => more,
            more = quit.changed() => more,
        };
        if more.is_err() {
            return;
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl crate::Core {
    /// Share this device's figures while the person switched that on here
    /// ([`share`]), until `quit`: the holder of the data directory runs it once,
    /// beside [`crate::Core::follow_domains`], whose first binding it waits for.
    /// A process with no store or no agents server shares nothing.
    pub async fn share_figures(
        self: Arc<Self>,
        shell: Arc<dyn crate::Shell>,
        mut quit: watch::Receiver<bool>,
    ) {
        tokio::select! {
            _ = self.bound(crate::bound::BIND_WAIT) => {}
            _ = quit.wait_for(|quit| *quit) => return,
        }
        let store = self
            .state
            .as_ref()
            .and_then(crate::desktop::StateHandle::get);
        let (Some(store), Some(hq)) = (store, shell.hq()) else {
            return;
        };
        let data = store.data_dir().to_path_buf();
        share(
            hq,
            store,
            move || read(Some(&data), || chrono::Utc::now().timestamp_millis()),
            quit,
        )
        .await;
    }
}

#[cfg(test)]
#[path = "tests_device_facts.rs"]
mod tests;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "tests_device_figures.rs"]
mod tests_shared;
