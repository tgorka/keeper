//! keeper's side of `scripts/atlas-card-e2e.sh` (companion E04 S5): the real
//! app hosting keeper itself, on the sandbox's display, with a domain synced
//! from a stand-in server. It says when it is there and stays until its
//! standard input ends; the script's driver does the rest.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(target_os = "linux")]

use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use keeper_hq_client::databases::replica;
use keeper_ports::server::ServerUrl;
use keeper_ports::{Replica as _, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

mod mcp_common;
mod own_home;
mod reaped;
mod standin;
use mcp_common::*;
use reaped::Reaped;

/// The sandbox's home, or why this must not run: it opens a window and writes
/// where keeper keeps a person's data.
fn sandbox() -> PathBuf {
    let home = PathBuf::from("/home/user");
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    assert!(
        std::env::var("KEEPER_ATLAS_CARD_E2E").as_deref() == Ok("sandbox")
            && std::env::var_os("HOME").as_deref() == Some(home.as_os_str())
            && host.trim() == "probe-host",
        "scripts/atlas-card-e2e.sh runs this, in its sandbox"
    );
    home
}

/// Harbor holds Boats (3 collections and 9 notes), Tides, Crew and Charts.
fn rows(domain: &str) -> Vec<RowOp> {
    // What a domain nobody lists says must never be seen.
    let name = |title: &str| match domain {
        LISTED => title.to_owned(),
        _ => format!("Sealed {title}"),
    };
    let mut rows = Vec::new();
    let mut edge = 9_000;
    let mut put = |n: u32, kind, title: &str, date: Option<&str>, holder: Option<u32>| {
        let properties = match (n, date) {
            (1, _) => json!({"okf:profile_version": 2}),
            (_, Some(date)) => json!({"okf:extra": {"date": date}}),
            _ => json!({}),
        };
        rows.push(node_row(domain, n, kind, &name(title), properties));
        if let Some(holder) = holder {
            edge += 1;
            rows.push(contains_row(domain, edge, holder, n));
        }
    };
    put(1, "Collection", "Harbor", None, None);
    for (n, title) in [(10, "Boats"), (20, "Tides"), (30, "Crew"), (40, "Charts")] {
        put(n, "Collection", title, None, Some(1));
    }
    for (n, title) in (11..).zip(["Rowing boats", "Sailing boats", "Ferries"]) {
        put(n, "Collection", title, None, Some(10));
    }
    let boats = [
        "Anneke, a dinghy",
        "Brisk, the pilot boat",
        "Corrie, on the slip",
        "Dove, sold in May",
        "Elsa, the ferry's tender",
        "Foxglove, laid up",
        "Greta, needs a mast",
        "Hopper, on loan",
        "Isolde, hull survey",
    ];
    for (n, title) in (100..).zip(boats) {
        put(n, "Resource", title, Some("2026-12-21"), Some(10));
    }
    let tides = "Tide tables for the winter";
    put(
        21,
        "Resource",
        tides,
        Some("2026-12-21T14:30:00+02:00"),
        Some(20),
    );
    put(
        22,
        "Resource",
        "Spring tide, the north quay",
        None,
        Some(20),
    );
    put(
        31,
        "Resource",
        "Who is on watch",
        Some("2026-12-22"),
        Some(30),
    );
    put(41, "Resource", "Approach from the west", None, Some(40));
    rows
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "scripts/atlas-card-e2e.sh runs it in its sandbox"]
async fn keeper_with_its_window() {
    let home = sandbox();
    let server = standin::StandInServer::start(&[
        (LISTED, "personal", &["a1"]),
        (UNLISTED, "personal", &["a1"]),
    ]);
    let url = ServerUrl::parse(&server.url()).unwrap().unwrap();
    let data = home.join(".local/share/dev.tgorka.keeper");
    std::fs::create_dir_all(&data).unwrap();
    for folder in [home.join(".local"), home.join(".local/share"), data.clone()] {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let settings = rusqlite::Connection::open(data.join("keeper.db")).unwrap();
    settings
        .execute(
            "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )
        .unwrap();
    let listed = json!([{"server": url.as_str(), "domain": LISTED}]).to_string();
    for (key, value) in [
        ("agents.server_url", url.as_str()),
        ("wire.enabled", "1"),
        ("wire.domains", &listed),
        ("daemon.mode", "embedded"),
        ("ui.first_run_setup_skipped", "1"),
    ] {
        settings
            .execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)",
                [key, value],
            )
            .unwrap();
    }
    drop(settings);
    let device = json!({"token": standin::STANDIN_TOKEN, "actorId": "a1", "clientId": "c1",
        "name": "x"});
    let secrets = home.join("secrets.json");
    let kept: Value = json!({format!("agents-server/{}", url.as_str()): device.to_string()});
    std::fs::write(&secrets, kept.to_string()).unwrap();
    for domain in [LISTED, UNLISTED] {
        let path = replica(&data, &url, domain, "a1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let opened = SyncularReplica::open(ReplicaSpec {
            database: domain.to_owned(),
            path,
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .unwrap();
        opened.mutate(rows(domain)).unwrap();
        opened.close();
        assert!(opened.join());
    }
    let log = std::fs::File::create(home.join("logs/keeper.log")).unwrap();
    let app = Command::new(home.join("bin/keeper"))
        // A debug build's seam: the secret store in a file.
        .env("KEEPER_TEST_SECRETS", &secrets)
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env("NO_AT_BRIDGE", "1")
        .env("RUST_LOG", "info,keeper_lib=debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn();
    let _app = Reaped(app.expect("keeper starts"));
    let socket = data.join("wire/wire.sock");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "keeper's socket is not there");
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("keeper is there");
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}
