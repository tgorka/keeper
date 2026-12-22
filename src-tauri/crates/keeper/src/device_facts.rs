//! What this device and keeper's own processes use now, as the river map's
//! *Activity* place shows it (epic-journey-places, JP/AD-7). Read when it is
//! asked for and never otherwise: nothing here runs on a timer. keeper's app
//! window's alone (`window_gate`: no other window's list has the command).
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
use std::time::Duration;

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use ts_rs::TS;

use keeper_core::vm::{IpcError, IpcErrorCode};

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

/// Which of keeper's two programs each process belongs to: `app` is this
/// process, a `keeperd` is known by its name ([`is_service`]), and every other
/// process goes to the nearest of them above it. The nearest, because the service opens
/// the app's window: the app is then its child and is still the app.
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
            if at == app {
                return Some(APP);
            }
            if services.contains(&at) {
                return Some(SERVICE);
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
fn read(data: Option<&Path>, now_ms: impl FnOnce() -> i64) -> DeviceFactsVm {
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

/// What this device and keeper's own processes use now. It answers after half a
/// second: a processor's use is a difference of two moments.
#[tauri::command]
pub async fn device_facts(
    state: tauri::State<'_, crate::ipc::AppState>,
) -> Result<DeviceFactsVm, IpcError> {
    let data = state.platform.data_dir().ok();
    tauri::async_runtime::spawn_blocking(move || {
        read(data.as_deref(), || chrono::Utc::now().timestamp_millis())
    })
    .await
    .map_err(|error| IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(id: u32) -> Pid {
        Pid::from_u32(id)
    }

    fn table(rows: &[(u32, Option<u32>)]) -> BTreeMap<Pid, Option<Pid>> {
        rows.iter()
            .map(|(id, parent)| (pid(*id), parent.map(pid)))
            .collect()
    }

    #[test]
    fn the_service_is_known_by_its_name() {
        for name in ["keeperd", ".keeperd-wrapped", ".keeperd-wrappe"] {
            assert!(is_service(name), "{name}");
        }
        for name in [
            "keeper",
            ".keeper-wrapped",
            "keeperd-helper",
            "keeper-cli",
            "",
        ] {
            assert!(!is_service(name), "{name}");
        }
    }

    #[test]
    fn every_process_goes_to_the_nearest_of_keepers_programs() {
        // systemd (1) → keeperd (10) → [the app's window (20) → its web process
        // (21) → a child of that (22)], a graph worker (11); a shell (30) is not
        // keeper's, nor is what names itself as its parent (40), nor an orphan
        // whose parent is not in the table (50).
        let parents = table(&[
            (1, None),
            (10, Some(1)),
            (11, Some(10)),
            (20, Some(10)),
            (21, Some(20)),
            (22, Some(21)),
            (30, Some(1)),
            (40, Some(40)),
            (50, Some(999)),
        ]);
        let ours = belonging(&parents, &[pid(10)], pid(20));
        let of = |id| ours.get(&pid(id)).copied();
        assert_eq!((of(10), of(11)), (Some(SERVICE), Some(SERVICE)));
        assert_eq!((of(20), of(21), of(22)), (Some(APP), Some(APP), Some(APP)));
        assert_eq!((of(1), of(30), of(40), of(50)), (None, None, None, None));
    }

    #[test]
    fn a_program_is_one_row_of_all_its_processes() {
        let rows = summed([
            (APP, 2.0, 100),
            (SERVICE, 1.0, 10),
            (APP, 3.5, 200),
            (SERVICE, 200.0, 5),
        ]);
        assert_eq!(
            rows,
            vec![
                DeviceProcessVm {
                    name: "keeper".to_owned(),
                    cpu_percent: 5.5,
                    memory_bytes: 300,
                },
                DeviceProcessVm {
                    name: "keeperd".to_owned(),
                    cpu_percent: 100.0,
                    memory_bytes: 15,
                },
            ]
        );
        assert!(summed([]).is_empty());
    }

    /// The real device, against the kernel's own words.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_figures_are_this_devices() {
        let field = |name: &str| -> u64 {
            let text = std::fs::read_to_string("/proc/meminfo").expect("meminfo");
            let line = text
                .lines()
                .find(|line| line.starts_with(name))
                .expect("the field");
            line.split_whitespace()
                .nth(1)
                .and_then(|kib| kib.parse::<u64>().ok())
                .expect("a number")
                * 1024
        };
        let home = tempfile::tempdir().expect("a folder");
        let started = std::time::Instant::now();
        let facts = read(Some(home.path()), || 7);
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert_eq!(facts.at_ms, 7);
        let cpu = facts.cpu_percent.expect("a processor");
        assert!((0.0..=100.0).contains(&cpu), "{cpu}");
        let total = facts.memory_total_bytes.expect("memory");
        assert_eq!(total, field("MemTotal"));
        let used = facts.memory_used_bytes.expect("memory");
        let expected = total - field("MemAvailable");
        assert!(
            used.abs_diff(expected) < total / 20,
            "{used} is not within 5% of {expected}"
        );
        let free = facts.disk_free_bytes.expect("a disk");
        assert!(free <= facts.disk_total_bytes.expect("a disk"));
        // This test process stands where the app does.
        let app = facts.keeper.iter().find(|row| row.name == APP);
        assert!(app.expect("itself").memory_bytes > 1024 * 1024);
    }

    #[test]
    fn what_cannot_be_read_is_not_a_zero() {
        let gone = Path::new("/no/such/folder/of/keeper");
        let facts = read(Some(gone), || 0);
        assert_eq!(
            (facts.disk_free_bytes, facts.disk_total_bytes),
            (None, None)
        );
        let json = serde_json::to_value(&facts).expect("json");
        assert_eq!(json["diskFreeBytes"], serde_json::Value::Null);
        assert_eq!(read(None, || 0).disk_free_bytes, None);
    }
}
