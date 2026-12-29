//! A drive on this device that keeperd may write, with no keeper-hq behind it:
//! the domain's replica as keeperd's own tests make one, and a stand-in for
//! the one route that says which domains this device opens. Every other
//! request to it fails, as a server out of reach does, so what keeper writes
//! stays in the drive's folder and waits.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

use keeper_ports::server::ServerUrl;
use keeper_ports::{Replica as _, ReplicaSpec};
use serde_json::json;

use crate::world::World;

pub const DOMAIN: &str = "work";
pub const DRIVE: &str = "files";
/// The person this device is paired as, and an agent of the domain's: both
/// read its drives.
const PERSON: &str = "ana";
const AGENT: &str = "scribe";
const CLIENT: &str = "dev1";

/// The stand-in's address.
pub fn serve() -> ServerUrl {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let _ = answer(stream);
            });
        }
    });
    ServerUrl::parse(&format!("http://127.0.0.1:{port}"))
        .expect("an address")
        .expect("not empty")
}

fn answer(mut stream: TcpStream) -> std::io::Result<()> {
    let mut read = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    read.read_line(&mut first)?;
    let mut line = String::new();
    while read.read_line(&mut line)? > 2 {
        line.clear();
    }
    let (status, body) = if first.starts_with("GET /databases ") {
        let entry = json!({
            "name": DOMAIN, "mount": format!("/{DOMAIN}"), "kind": "personal",
            "display_name": DOMAIN, "files_writes": "open",
        });
        let said = json!({"actorId": PERSON, "clientId": CLIENT, "databases": [entry]});
        ("200 OK", said.to_string())
    } else {
        ("503 Service Unavailable", "{}".to_owned())
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    )
}

/// keeper's data directory as a device paired with `server` leaves it: the
/// address in `keeper.db`, the credential in the secret store, and `work`'s
/// replica with a directory and one empty drive.
pub fn seed(world: &World, server: &ServerUrl) {
    let settings = rusqlite::Connection::open(world.data.join("keeper.db")).expect("keeper.db");
    settings
        .execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .expect("the table");
    settings
        .execute(
            "INSERT INTO settings(key, value) VALUES ('agents.server_url', ?1)",
            [server.as_str()],
        )
        .expect("the address");

    let device =
        json!({"token": "keeper-test", "actorId": PERSON, "clientId": CLIENT, "name": "x"});
    let secrets = json!({format!("agents-server/{}", server.as_str()): device.to_string()});
    std::fs::write(&world.secrets, secrets.to_string()).expect("the secret store");

    let path = replica(world, server);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
    let opened = keeper_replica::SyncularReplica::open(ReplicaSpec {
        database: DOMAIN.to_owned(),
        path: path.clone(),
        client_id: Some(CLIENT.to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("the replica opens");
    opened.close();
    opened.join();
    let rows = rusqlite::Connection::open(&path).expect("the replica");
    for scopes in [
        json!({"files_domain": DOMAIN}),
        json!({"files_drive": format!("{DOMAIN}/{DRIVE}")}),
    ] {
        let scopes = scopes.to_string();
        rows.execute(
            "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
             VALUES (?1, ?1, 'active', NULL)",
            [scopes],
        )
        .expect("a drive unit");
    }
    for (id, kind, name) in [(PERSON, "person", "Ana"), (AGENT, "agent", "Scribe")] {
        rows.execute(
            "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
             author_client, _syncular_version) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, 1)",
            [id, kind, name, DOMAIN, PERSON, CLIENT],
        )
        .expect("a reader");
    }
    let root = json!([{"name": DRIVE, "root_id": "root1"}]).to_string();
    rows.execute(
        "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
         author_client, _syncular_version) VALUES (?1, ?1, '1', 'e1', 'd1', ?2, ?3, ?4, 1)",
        [DOMAIN, &root, PERSON, CLIENT],
    )
    .expect("the head");
    rows.execute(
        "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
         media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, \
         updated_seq, author_actor, author_client, _syncular_version) \
         VALUES ('root1', ?1, ?2, 'root1', ?3, ?3, 'dir', NULL, 1, 'normal', 'r1', 'live', \
         'e1', 'e1', '1', ?4, ?5, 1)",
        [DOMAIN, &format!("{DOMAIN}/{DRIVE}"), DRIVE, PERSON, CLIENT],
    )
    .expect("the root");
}

fn replica(world: &World, server: &ServerUrl) -> PathBuf {
    keeper_hq_client::databases::replica(&world.data, server, DOMAIN, PERSON)
}
