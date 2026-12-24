//! What the figures are read from, moved here with the read.
#![allow(clippy::expect_used)]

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
