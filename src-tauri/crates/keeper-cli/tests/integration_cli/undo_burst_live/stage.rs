//! What the live tests of `files undo-burst` stand on: devices of the fixture's
//! people, a drive with synthetic files, what a device does to it, the whole
//! tree read by somebody who only reads, and the command at a real pty.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_files::mirror::ChangeList;
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::history::{HistoryFilter, HistoryItem, HistoryParams};
use keeper_files_api::ids::drive_key;
use keeper_files_api::refusal::Code;
use keeper_files_api::rows::Kind;
use keeper_files_api::wire::WireOp;
use keeper_graph::client::GraphClient;
use keeper_graph::protocol::change::ChangeOp;
use keeper_graph::protocol::okf::WRITTEN;
use keeper_hq_client::databases;
use keeper_ports::server::ServerUrl;
use keeper_ports::{Link, Replica, ReplicaSpec, RowOp, Source, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const LIMIT: Duration = Duration::from_secs(60);
const TOKEN: &str = "UNDO_BURST_TOKEN";

pub fn sha256(bytes: &[u8]) -> String {
    let mut digest = String::new();
    for byte in Sha256::digest(bytes) {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}

fn ulid() -> String {
    ulid::Ulid::new().to_string()
}

#[derive(Clone)]
pub struct Fixture {
    pub url: String,
    control: String,
    domain: String,
    devices: Value,
}

impl Fixture {
    pub fn read() -> Self {
        let file = std::env::var("KEEPER_UNDO_BURST_FIXTURE").expect("KEEPER_UNDO_BURST_FIXTURE");
        let all: Value =
            serde_json::from_slice(&std::fs::read(file).expect("the fixture")).expect("JSON");
        let url = all["url"].as_str().expect("url").to_owned();
        assert!(
            url.starts_with("http://127.0.0.1:"),
            "only a server of this machine's own"
        );
        Self {
            url,
            control: all["control"].as_str().expect("control").to_owned(),
            domain: all["domain"].as_str().expect("domain").to_owned(),
            devices: all["devices"].clone(),
        }
    }

    /// Content `id` is removed on the server, as an old version is in time.
    pub fn gone(&self, id: &str) {
        self.told(&format!("gone={id}"));
    }

    /// `actor` may only read from now on.
    pub fn only_reads(&self, actor: &str) {
        self.told(&format!("reader={actor}"));
    }

    fn told(&self, what: &str) {
        let mut line = std::net::TcpStream::connect(&self.control).expect("the fixture");
        write!(
            line,
            "GET /?{what} HTTP/1.1\r\nHost: fixture\r\nConnection: close\r\n\r\n"
        )
        .expect("the fixture");
        let mut answer = String::new();
        line.read_to_string(&mut answer).expect("the fixture");
        assert!(answer.starts_with("HTTP/1.1 200"), "{what}: {answer}");
    }

    pub fn hand(&self, name: &str) -> Hand {
        Hand::new(&self.device(name))
    }

    fn device(&self, name: &str) -> Device {
        let of = |field: &str| {
            self.devices[name][field]
                .as_str()
                .unwrap_or_else(|| panic!("{name}: {field}"))
                .to_owned()
        };
        Device {
            url: self.url.clone(),
            domain: self.domain.clone(),
            actor: of("actor"),
            client: of("client"),
            token: of("token"),
            state: Arc::new(tempfile::tempdir().expect("a state")),
        }
    }
}

/// How a run of the command ended: `-1` for one that was killed.
pub struct Run {
    pub code: i32,
    pub text: String,
    /// How many steps it said there are.
    pub of: usize,
}

/// What a person does at the question.
#[derive(Clone, Copy)]
pub enum Act<'a> {
    Say(&'a str),
    /// Say yes, and kill it when it says that so many steps are done.
    Kill(usize),
    /// Close the terminal at the question.
    Leave,
    /// There is no question.
    Watch,
}

/// A device on the command line, on a state of its own.
#[derive(Clone)]
pub struct Device {
    url: String,
    domain: String,
    actor: String,
    pub client: String,
    token: String,
    state: Arc<TempDir>,
}

impl Device {
    /// The same device and state over another line.
    pub fn through(&self, url: &str) -> Self {
        Self {
            url: url.to_owned(),
            ..self.clone()
        }
    }

    pub fn state(&self) -> &Path {
        self.state.path()
    }

    /// Where a keeper with a window would keep its data on this computer.
    fn app_home(&self) -> PathBuf {
        self.state.path().join("data")
    }

    /// That keeper's files state of the domain.
    pub fn app_files(&self) -> PathBuf {
        let server = ServerUrl::parse(&self.url).expect("a url").expect("a url");
        let data = self.app_home().join("dev.tgorka.keeper");
        databases::files_state(&data, &server, &self.domain, &self.actor)
    }

    /// Where runs of the command keep the states of their own.
    pub fn private_place(&self) -> PathBuf {
        self.state.path().join("keeper-undo-burst-private")
    }

    /// How many of those are there now.
    pub fn private_states(&self) -> usize {
        std::fs::read_dir(self.private_place())
            .expect("the private states")
            .flatten()
            .filter(|found| found.file_name().to_string_lossy().starts_with("run-"))
            .count()
    }

    fn replica_file(&self) -> PathBuf {
        self.state.path().join(format!("{}.sqlite", self.domain))
    }

    /// Leave a commit in this device's own replica that waits to be sent.
    pub fn leave_a_commit(&self) {
        let replica = SyncularReplica::open(ReplicaSpec {
            database: self.domain.clone(),
            path: self.replica_file(),
            client_id: Some(self.client.clone()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("the replica");
        let row = json!({
            "id": ulid(), "session_id": "local.1", "page_key": "local.1/2026-10",
            "role": "person", "body": "waits", "created_at_ms": 1_792_000_000_000_i64,
            "author_actor": self.actor, "author_client": self.client,
        });
        let Value::Object(values) = row else {
            unreachable!("an object")
        };
        let source: Arc<dyn Replica> = Arc::new(replica);
        source
            .mutate(vec![RowOp::Upsert {
                table: "messages".to_owned(),
                values,
                base_version: None,
            }])
            .expect("a commit");
        source.close();
        source.join();
        assert_eq!(self.waiting_commits(), 1);
    }

    /// How many commits of this device's own replica wait.
    pub fn waiting_commits(&self) -> i64 {
        rusqlite::Connection::open(self.replica_file())
            .and_then(|db| {
                db.query_row("SELECT count(*) FROM _syncular_outbox", [], |row| {
                    row.get(0)
                })
            })
            .expect("the outbox")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = crate::own_home::alone(Command::new(BIN));
        command
            .args(["files", "--state"])
            .arg(self.state.path())
            .args(["--url", &self.url, "--database", &self.domain])
            .args(["--actor", &self.actor, "--client", &self.client])
            .args(["--token-env", TOKEN])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.state.path())
            .env("XDG_DATA_HOME", self.app_home())
            .env("TZ", "America/Los_Angeles")
            .env(TOKEN, &self.token);
        command
    }

    /// Run it with `input` on a pipe.
    pub fn fed(&self, args: &[&str], input: &str) -> Run {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("keeper-cli runs");
        let mut stdin = child.stdin.take().expect("stdin");
        // It may end without reading.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);
        let out = child.wait_with_output().expect("keeper-cli ends");
        Run {
            code: out.status.code().unwrap_or(-1),
            text: String::from_utf8_lossy(&out.stdout).into_owned(),
            of: 0,
        }
    }

    pub fn files(&self, args: &[&str]) -> Run {
        self.fed(args, "")
    }

    /// Run it at a pty; `between` happens when the question stands.
    pub fn terminal(&self, args: &[&str], act: Act<'_>, between: &dyn Fn()) -> Run {
        use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("a pty");
        grantpt(&master).expect("a pty");
        unlockpt(&master).expect("a pty");
        // The child must not hold this end: a terminal that closes is closed.
        rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC).expect("a pty");
        let name = ptsname(&master, Vec::new()).expect("a pty's name");
        let slave = File::options()
            .read(true)
            .write(true)
            .open(name.to_str().expect("a pty's name"))
            .expect("the pty");
        let mut child = self
            .command(args)
            .stdin(slave.try_clone().expect("the pty"))
            .stdout(slave.try_clone().expect("the pty"))
            .stderr(slave)
            .spawn()
            .expect("keeper-cli runs");
        let mut master = File::from(master);
        let mut text = String::new();
        let mut asked = false;
        let mut of = 0;
        let mut bytes = [0_u8; 4096];
        // An ended child closes the pty, which reads as an error.
        while let Ok(read) = master.read(&mut bytes) {
            if read == 0 {
                break;
            }
            text.push_str(&String::from_utf8_lossy(&bytes[..read]));
            if !asked && text.ends_with("changes nothing: ") {
                asked = true;
                between();
                let answer = match act {
                    Act::Leave => break,
                    Act::Say(answer) => answer,
                    Act::Kill(_) => "yes",
                    Act::Watch => {
                        child.kill().expect("kill");
                        child.wait().expect("keeper-cli ends");
                        panic!("it asked: {text}")
                    }
                };
                writeln!(master, "{answer}").expect("the answer");
            }
            for line in text.split(['\r', '\n']) {
                let Some((done, all)) = line.trim().split_once(" of ") else {
                    continue;
                };
                let (Ok(done), Ok(all)) = (done.parse::<usize>(), all.parse::<usize>()) else {
                    continue;
                };
                of = all;
                if matches!(act, Act::Kill(after) if done >= after) {
                    child.kill().expect("kill");
                }
            }
        }
        drop(master);
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().expect("keeper-cli") {
                break status;
            }
            if started.elapsed() > LIMIT {
                child.kill().expect("kill");
                child.wait().expect("keeper-cli ends");
                panic!("it did not end: {text}");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Run {
            code: status.code().unwrap_or(-1),
            text: text.replace("\r\n", "\n"),
            of,
        }
    }
}

/// A device in this process, for what no verb does at once.
pub struct Hand {
    source: Source,
    files: Files,
    dir: TempDir,
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.source.replica.close();
        self.source.replica.join();
    }
}

impl Hand {
    fn new(device: &Device) -> Self {
        let dir = tempfile::tempdir().expect("a state");
        let base = format!("{}/{}", device.url, device.domain);
        let replica = SyncularReplica::open(ReplicaSpec {
            database: device.domain.clone(),
            path: dir.path().join("replica.sqlite"),
            client_id: Some(device.client.clone()),
            link: Some(Link {
                base_url: base.clone(),
                token: device.token.clone(),
                store: StoreSlot::default(),
            }),
            units: keeper_files::units(&device.domain, &device.actor, &device.client),
            watch_presence: None,
        })
        .expect("a replica");
        let source = Source {
            database: device.domain.clone(),
            replica: Arc::new(replica),
            actor: device.actor.clone(),
            client: device.client.clone(),
        };
        let slot = StoreSlot::default();
        slot.set(
            announced_store(&device.url, &device.domain, &device.token, LIMIT).expect("a store"),
        );
        let grants = Arc::new(HttpGrants::new(&base, &device.token, LIMIT).expect("grants"));
        let config = TransferConfig::contract(dir.path().join("plans"));
        let transfer = StoreTransfer::new(grants, &base, slot, config).expect("a transfer");
        let files = Files::new(
            &device.url,
            source.clone(),
            Some(Arc::new(transfer)),
            &Layout::under(dir.path()),
        )
        .expect("files")
        .with_receipt_wait(LIMIT);
        Self { source, files, dir }
    }

    /// One event made of `ops`, whose revisions stand; its number.
    pub fn sent(&self, ops: Vec<WireOp>) -> u64 {
        let done = self
            .files
            .change_as(&ops, &ulid(), &ulid())
            .expect("a change");
        done.seq.expect("a number").parse().expect("a number")
    }

    /// Make the note of file `entry`, marked as its person's own words.
    pub fn mark(&self, entry: &str) {
        let client = GraphClient::new(self.source.clone());
        let node = json!({
            "$locator": {
                "kind": "internal", "management": "managed",
                "locator": format!("files:{}/{entry}", self.source.database),
                "selector": null, "version": null, "format": null,
            },
            WRITTEN: true,
        });
        let Value::Object(properties) = node else {
            unreachable!("an object")
        };
        let change = client
            .change(
                vec![ChangeOp::CreateNode {
                    id: ulid(),
                    kind: "Resource".to_owned(),
                    title: "a note".to_owned(),
                    description: None,
                    properties,
                }],
                None,
            )
            .expect("a change");
        let done = client.apply(&change).expect("an answer");
        assert!(self.is_marked(entry), "{done:?}");
    }

    pub fn is_marked(&self, entry: &str) -> bool {
        let client = GraphClient::new(self.source.clone());
        let found = client.resource_of(entry).expect("the note");
        let id = found[0]["node_id"].as_str().expect("a note").to_owned();
        let node = client.get_node(&id, true).expect("the note").expect("it");
        node.image["properties"].get(WRITTEN) == Some(&json!(true))
    }

    /// Every event after `after`.
    fn events(&self, mut after: u64) -> Vec<HistoryItem> {
        let mut all = Vec::new();
        loop {
            let page = self
                .files
                .history(&HistoryParams {
                    version: 1,
                    after: after.to_string(),
                    limit: 100,
                    filter: HistoryFilter::default(),
                })
                .expect("the history");
            let full = page.events.len() == 100;
            after = page.scanned_through.parse().expect("a number");
            all.extend(page.events);
            if !full {
                return all;
            }
        }
    }
}

/// A live entry as a device has it.
#[derive(Clone, Debug)]
pub struct Row {
    pub path: String,
    pub id: String,
    pub revision: String,
    pub dir: bool,
    pub content: String,
    pub size: u64,
    line: String,
}

pub type Rows = BTreeMap<String, Row>;

pub fn replace(row: &Row, content: &str, size: u64) -> WireOp {
    WireOp::Replace {
        id: row.id.clone(),
        expected_revision: row.revision.clone(),
        content_id: content.to_owned(),
        size,
        mtime_ms: Some(1_700_000_000_000),
        mode: None,
        git_mode: None,
        provenance: None,
    }
}

pub fn delete(row: &Row) -> WireOp {
    WireOp::Delete {
        id: row.id.clone(),
        expected_revision: row.revision.clone(),
        provenance: None,
    }
}

/// The deletion of `path` and all below it, the deepest first.
pub fn deletes(rows: &Rows, path: &str) -> Vec<WireOp> {
    let below = format!("{path}/");
    let mut all: Vec<&Row> = rows
        .values()
        .filter(|row| row.path == path || row.path.starts_with(&below))
        .collect();
    all.sort_by_key(|row| std::cmp::Reverse(row.path.matches('/').count()));
    all.into_iter().map(delete).collect()
}

/// The first and the last event of what a device did.
#[derive(Clone, Copy, Debug)]
pub struct Did {
    pub from: u64,
    pub to: u64,
}

impl Did {
    pub fn to_seq(self, to: u64) -> Self {
        Self { to, ..self }
    }
}

/// One drive with files in it, and the devices around it.
pub struct Scene {
    pub fixture: Fixture,
    pub drive: String,
    /// The device that undoes, on the command line.
    pub new: Device,
    laptop: Hand,
    scratch: TempDir,
}

impl Scene {
    /// A new drive whose folder `all` holds `files`, given by the laptop, and an
    /// empty file at its side.
    pub fn new(name: &str, files: &[(String, String)]) -> Self {
        let fixture = Fixture::read();
        let laptop = Hand::new(&fixture.device("laptop"));
        let scene = Self {
            drive: format!("{name}-{}", &ulid().to_lowercase()[16..]),
            new: fixture.device("new"),
            laptop,
            scratch: tempfile::tempdir().expect("a folder"),
            fixture,
        };
        let root = ulid();
        let folder = |id: &str, parent: Option<&str>, name: &str| WireOp::Create {
            id: id.to_owned(),
            kind: Kind::Dir,
            parent_id: parent.map(str::to_owned),
            name: name.to_owned(),
            content_id: None,
            size: None,
            mtime_ms: None,
            mode: None,
            git_mode: None,
            provenance: None,
        };
        let made = [
            folder(&root, None, &scene.drive),
            folder(&ulid(), Some(&root), "all"),
        ];
        scene
            .laptop
            .files
            .change_as(&made, &ulid(), &ulid())
            .expect("a drive");
        let mut files = files.to_vec();
        files.push(("empty.txt".to_owned(), String::new()));
        scene.bring(&files);
        scene
    }

    /// Give the laptop's folder `all` these files.
    fn bring(&self, files: &[(String, String)]) {
        let all = self.waited(&self.laptop, |rows| rows.get("all").cloned());
        let staged = tempfile::tempdir().expect("a folder");
        let items: Vec<Value> = files
            .iter()
            .enumerate()
            .map(|(at, (path, text))| {
                std::fs::write(staged.path().join(at.to_string()), text).expect("staged");
                json!({"path": path, "from": at.to_string()})
            })
            .collect();
        let list = json!({"version": 1, "items": items}).to_string();
        let list = ChangeList::parse(list.as_bytes()).expect("a list");
        self.laptop
            .files
            .mirror(&self.drive, &all.id, &list, staged.path())
            .expect("the files");
    }

    /// The laptop writes each of `files` again, `before` in front of its text.
    pub fn rewrite(&self, files: &[(String, String)], before: &str) {
        let files: Vec<(String, String)> = files
            .iter()
            .map(|(path, text)| (path.clone(), format!("{before}{text}")))
            .collect();
        self.bring(&files);
    }

    pub fn hand(&self, name: &str) -> Hand {
        self.fixture.hand(name)
    }

    pub fn device(&self, name: &str) -> Device {
        self.fixture.device(name)
    }

    pub fn old_client(&self) -> String {
        self.fixture.device("old").client
    }

    pub fn scratch(&self) -> &Path {
        self.scratch.path()
    }

    pub fn file(&self, text: &str) -> String {
        let path: PathBuf = self.scratch.path().join(ulid());
        std::fs::write(&path, text).expect("a file");
        path.to_str().expect("a path").to_owned()
    }

    /// The drive's live entries as `hand` has them once it has all that the
    /// server has.
    pub fn rows(&self, hand: &Hand) -> Rows {
        self.waited(hand, |rows| Some(rows.clone()))
    }

    fn waited<T>(&self, hand: &Hand, wanted: impl Fn(&Rows) -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(found) = self.now(hand).as_ref().and_then(&wanted) {
                return found;
            }
            assert!(started.elapsed() < LIMIT, "{}: rows never came", self.drive);
            hand.source.replica.sync_now();
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// `None` until every entry this drive's history names is here at the
    /// revision it has.
    fn now(&self, hand: &Hand) -> Option<Rows> {
        let drives = hand.files.subscribe_drives().expect("the drives");
        if !drives.iter().any(|drive| drive.name == self.drive)
            || !hand.files.drives_pending(&drives).expect("rows").is_empty()
        {
            return None;
        }
        let key = drive_key(&hand.source.database, &self.drive);
        let found = hand
            .source
            .replica
            .query(
                "SELECT id, parent_id, name, kind, content_id, size, mtime_ms, mode, revision, \
                 lifecycle, updated_seq FROM files_entries WHERE drive_key = ?",
                &[json!(key)],
            )
            .expect("rows");
        let text = |row: &serde_json::Map<String, Value>, name: &str| match &row[name] {
            Value::String(text) => text.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        // The server's own last word on the drive.
        let newest = found
            .iter()
            .filter_map(|row| text(row, "updated_seq").parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        let ids: std::collections::HashSet<String> =
            found.iter().map(|row| text(row, "id")).collect();
        let behind = hand.events(newest).iter().any(|item| {
            item.ops.iter().any(|op| {
                ids.contains(&op.entity_id)
                    || op
                        .after_value
                        .as_ref()
                        .is_some_and(|v| v["drive_key"] == json!(key))
            })
        });
        if behind {
            return None;
        }
        let by_id: BTreeMap<String, &serde_json::Map<String, Value>> =
            found.iter().map(|row| (text(row, "id"), row)).collect();
        let mut rows = Rows::new();
        for (id, row) in &by_id {
            if text(row, "lifecycle") != "live" {
                continue;
            }
            let mut names = Vec::new();
            let mut at = id.clone();
            while let Some(row) = by_id.get(&at) {
                let parent = text(row, "parent_id");
                if parent == at {
                    break;
                }
                names.push(text(row, "name"));
                at = parent;
            }
            if names.is_empty() {
                continue;
            }
            names.reverse();
            let path = names.join("/");
            rows.insert(
                path.clone(),
                Row {
                    id: id.clone(),
                    revision: text(row, "revision"),
                    dir: text(row, "kind") == "dir",
                    content: text(row, "content_id"),
                    size: text(row, "size").parse().unwrap_or(0),
                    line: ["kind", "content_id", "size", "mode", "mtime_ms"]
                        .map(|name| text(row, name))
                        .join(" "),
                    path,
                },
            );
        }
        Some(rows)
    }

    /// One change by `hand`, made of the rows as they are; again where it had
    /// them a moment too early.
    pub fn change(&self, hand: &Hand, made: impl Fn(&Rows) -> Option<Vec<WireOp>>) -> Did {
        for _ in 0..20 {
            let ops = self.waited(hand, &made);
            match hand.files.change_as(&ops, &ulid(), &ulid()) {
                Ok(done) => {
                    let seq = done.seq.expect("a number").parse().expect("a number");
                    return Did { from: seq, to: seq };
                }
                Err(FilesError::Refused {
                    code: Code::Conflict,
                    ..
                }) => {}
                Err(error) => panic!("{}: {error}", self.drive),
            }
        }
        panic!("{}: a change never went through", self.drive)
    }

    /// `hand` deletes `paths` with all below them, 128 at a time.
    pub fn burst(&self, hand: &Hand, paths: &[&str]) -> Did {
        let rows = self.rows(hand);
        let ops: Vec<WireOp> = paths.iter().flat_map(|path| deletes(&rows, path)).collect();
        assert!(!ops.is_empty(), "nothing at {paths:?}");
        let mut did: Option<Did> = None;
        for ops in ops.chunks(128) {
            let one = self.change(hand, |_| Some(ops.to_vec()));
            did = Some(did.map_or(one, |did| did.to_seq(one.to)));
        }
        did.expect("a change")
    }

    /// `hand` changes every file whose path begins with `under`, an event each.
    pub fn each(&self, hand: &Hand, under: &str, made: impl Fn(&Row) -> WireOp) -> Did {
        let rows = self.rows(hand);
        let mut did: Option<Did> = None;
        for row in rows
            .values()
            .filter(|row| !row.dir && row.path.starts_with(under))
        {
            let one = self.change(hand, |_| Some(vec![made(row)]));
            did = Some(did.map_or(one, |did| did.to_seq(one.to)));
        }
        did.expect("a change")
    }

    pub fn write(&self, hand: &Hand, path: &str, text: &str) {
        self.rows(hand);
        let file = hand.dir.path().join("bytes");
        std::fs::write(&file, text).expect("bytes");
        let to = Target::Path {
            drive: self.drive.clone(),
            path: path.to_owned(),
        };
        let report = hand.files.put(&file, &to, &mut |_| {}).expect("a put");
        assert!(report.revision.is_some(), "{path}: {report:?}");
    }

    pub fn folder(&self, hand: &Hand, path: &str) {
        let (parent, name) = path.rsplit_once('/').expect("a folder in a folder");
        self.change(hand, |rows| {
            Some(vec![WireOp::Create {
                id: ulid(),
                kind: Kind::Dir,
                parent_id: Some(rows.get(parent)?.id.clone()),
                name: name.to_owned(),
                content_id: None,
                size: None,
                mtime_ms: None,
                mode: None,
                git_mode: None,
                provenance: None,
            }])
        });
    }

    /// `hand` moves every file whose path begins with `under` into the folder
    /// `all` of another drive.
    pub fn move_to(&self, hand: &Hand, under: &str, other: &Self) {
        let to = other.rows(hand)["all"].id.clone();
        self.change(hand, |rows| {
            Some(
                rows.values()
                    .filter(|row| !row.dir && row.path.starts_with(under))
                    .map(|row| WireOp::Move {
                        id: row.id.clone(),
                        expected_revision: row.revision.clone(),
                        parent_id: to.clone(),
                        name: row.path.replace('/', "-"),
                        provenance: None,
                    })
                    .collect(),
            )
        });
    }

    pub fn rename(&self, hand: &Hand, path: &str, name: &str) -> u64 {
        let (parent, _) = path.rsplit_once('/').expect("a file in a folder");
        self.change(hand, |rows| {
            let row = rows.get(path)?;
            Some(vec![WireOp::Move {
                id: row.id.clone(),
                expected_revision: row.revision.clone(),
                parent_id: rows.get(parent)?.id.clone(),
                name: name.to_owned(),
                provenance: None,
            }])
        })
        .to
    }

    // ------------------------------------------------------- what is there

    /// Every live path with what it holds, read anew by somebody who only reads.
    pub fn lines(&self) -> BTreeMap<String, String> {
        self.rows(&self.hand("rob"))
            .into_iter()
            .map(|(path, row)| (path, row.line))
            .collect()
    }

    /// The digest of [`Scene::lines`].
    pub fn tree(&self) -> String {
        let mut hasher = Sha256::new();
        for (path, line) in self.lines() {
            hasher.update(format!("{path}\n{line}\n"));
        }
        let mut digest = String::new();
        for byte in hasher.finalize() {
            let _ = write!(digest, "{byte:02x}");
        }
        digest
    }

    /// The content and size of every file whose path begins with `under`.
    pub fn contents(&self, under: &str) -> BTreeMap<String, (String, u64)> {
        self.rows(&self.laptop)
            .into_values()
            .filter(|row| !row.dir && row.path.starts_with(under))
            .map(|row| (row.path, (row.content, row.size)))
            .collect()
    }

    /// The very bytes of a file, fetched anew.
    pub fn text(&self, path: &str) -> String {
        let hand = self.hand("rob");
        self.rows(&hand);
        let at = Target::Path {
            drive: self.drive.clone(),
            path: path.to_owned(),
        };
        let fetched = hand.files.get(&at, &mut |_| {}).expect("the file");
        std::fs::read_to_string(fetched.file).expect("the bytes")
    }

    /// The last event's number.
    pub fn head(&self) -> u64 {
        self.laptop
            .events(0)
            .last()
            .map_or(0, |item| item.event.seq.parse().expect("a number"))
    }

    pub fn last_event(&self) -> String {
        let events = self.laptop.events(0);
        events.last().expect("an event").event.id.clone()
    }

    /// The events after `did` that the undoing device made.
    pub fn undoings(&self, did: &Did) -> usize {
        self.laptop
            .events(did.to)
            .iter()
            .filter(|item| item.event.client_id == self.new.client)
            .count()
    }

    // ------------------------------------------------------- the command

    pub fn args(&self, did: &Did) -> Vec<String> {
        [
            "undo-burst",
            "--drive",
            &self.drive,
            "--device",
            &self.old_client(),
            "--from-seq",
            &did.from.to_string(),
            "--to-seq",
            &did.to.to_string(),
        ]
        .map(str::to_owned)
        .to_vec()
    }

    pub fn at_terminal(
        &self,
        device: &Device,
        did: &Did,
        more: &[&str],
        act: Act<'_>,
        between: impl Fn(),
    ) -> Run {
        let args = self.args(did);
        let args: Vec<&str> = more
            .iter()
            .copied()
            .chain(args.iter().map(String::as_str))
            .collect();
        device.terminal(&args, act, &between)
    }

    pub fn answered(&self, did: &Did, answer: &str) -> Run {
        let act = Act::Say(answer);
        self.at_terminal(&self.new, did, &[], act, || {})
    }

    pub fn piped(&self, did: &Did, json: bool, input: &str) -> Run {
        let mut args = self.args(did);
        if json {
            args.insert(0, "--json".to_owned());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.new.fed(&args, input)
    }
}
