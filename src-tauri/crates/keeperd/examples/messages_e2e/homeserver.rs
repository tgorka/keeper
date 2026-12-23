//! The real homeserver of the run: Synapse on this sandbox's loopback, a SQLite
//! database and every file of it in the run's folder, registration by a secret
//! made here, no other server and no word to anybody.
//!
//! What it holds is read as its administrator reads it, so nobody's account is
//! used for that. Its own access log says who asked what
//! ([`Homeserver::asked`]): no proxy stands in between.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};

use crate::world::{until, World};

/// The server's name: no real one's.
pub const SERVER: &str = "example.org";
/// Its administrator, in nobody's room.
const WATCHER: &str = "watcher";

/// One request, as the server's log has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub method: String,
    /// With its query.
    pub path: String,
    pub status: u16,
}

impl Asked {
    /// A sync, which goes on whatever the person does.
    fn is_sync(&self) -> bool {
        let path = self.path.split('?').next().unwrap_or_default();
        path.ends_with("/sync")
    }

    /// The room whose list of people this reads.
    fn members_of(&self) -> Option<&str> {
        let path = self.path.split('?').next().unwrap_or_default();
        let room = path.split_once("/rooms/")?.1.strip_suffix("/members")?;
        (self.method == "GET").then_some(room)
    }
}

/// `asked` without the lists of people: keeper reads those by itself, once a room and
/// whoever the person looks at. A second reading of one room is left in. And the rooms
/// that were read.
pub fn but_members(asked: Vec<Asked>) -> (Vec<Asked>, Vec<String>) {
    let mut rooms: Vec<String> = Vec::new();
    let mut rest = Vec::new();
    for asked in asked {
        match asked.members_of().map(|room| room.replace("%21", "!")) {
            Some(room) if !rooms.contains(&room) => rooms.push(room),
            _ => rest.push(asked),
        }
    }
    (rest, rooms)
}

/// That somebody read up to a message, as the server was told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// `m.read`, which everybody in the room sees, or `m.read.private`.
    pub kind: String,
    pub user: String,
    pub event: String,
}

pub struct Homeserver {
    /// Where its programs are.
    programs: PathBuf,
    folder: PathBuf,
    port: u16,
    child: Option<Child>,
    /// The administrator's access token.
    watcher: String,
    hands: u64,
}

/// `user`'s Matrix id here.
pub fn id_of(name: &str) -> String {
    format!("@{name}:{SERVER}")
}

/// A secret of this run.
fn made_up() -> String {
    let mut bytes = [0_u8; 16];
    let mut random = std::fs::File::open("/dev/urandom").expect("randomness");
    random.read_exact(&mut bytes).expect("randomness");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Homeserver {
    /// Set the server up in the run's folder, start it and make its administrator.
    pub fn start(world: &World, synapse: &Path, port: u16) -> Self {
        let mut server = Self {
            programs: synapse.join("bin"),
            folder: world.server.clone(),
            port,
            child: None,
            watcher: String::new(),
            hands: 0,
        };
        server.configure();
        let keys = server
            .program("synapse_homeserver")
            .args(["-c", "homeserver.yaml", "--generate-keys"])
            .output()
            .expect("the server's program runs");
        assert!(
            keys.status.success(),
            "the server took no key: {}",
            String::from_utf8_lossy(&keys.stderr)
        );
        server.up();
        let password = made_up();
        server.register(WATCHER, &password, true);
        let session = server.ask(
            None,
            "POST",
            "/_matrix/client/v3/login",
            &json!({
                "type": "m.login.password", "password": password,
                "identifier": { "type": "m.id.user", "user": WATCHER },
            }),
        );
        server.watcher = text(&session, "access_token");
        server
    }

    /// The server an earlier run left in the run's folder, started again.
    pub fn again(world: &World, synapse: &Path, port: u16, watcher: &Value) -> Self {
        let mut server = Self {
            programs: synapse.join("bin"),
            folder: world.server.clone(),
            port,
            child: None,
            watcher: watcher.as_str().expect("a token").to_owned(),
            hands: 0,
        };
        server.up();
        server
    }

    /// The administrator's access token, for [`Self::again`].
    pub fn watcher(&self) -> &str {
        &self.watcher
    }

    /// `http://127.0.0.1:<port>`, as a person types it.
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn configure(&self) {
        let at = |name: &str| self.folder.join(name).display().to_string();
        // Generous limits: the run is quicker than a person, and what is proved is
        // not how a server slows somebody down.
        let much = json!({ "per_second": 10_000, "burst_count": 10_000 });
        // JSON is YAML.
        let config = json!({
            "server_name": SERVER,
            "public_baseurl": format!("{}/", self.address()),
            "serve_client_wellknown": true,
            "listeners": [{
                "port": self.port, "type": "http", "tls": false,
                "bind_addresses": ["127.0.0.1"],
                "resources": [{ "names": ["client"], "compress": false }],
            }],
            "database": { "name": "sqlite3", "args": { "database": at("homeserver.db") } },
            "log_config": at("log.yaml"),
            "pid_file": at("homeserver.pid"),
            "media_store_path": at("media"),
            "signing_key_path": at("signing.key"),
            "registration_shared_secret": made_up(),
            "macaroon_secret_key": made_up(),
            "form_secret": made_up(),
            "enable_registration": false,
            "report_stats": false,
            "federation_domain_whitelist": [],
            "trusted_key_servers": [],
            "url_preview_enabled": false,
            "bcrypt_rounds": 4,
            "rc_message": much,
            "rc_login": { "address": much, "account": much, "failed_attempts": much },
            "rc_joins": { "local": much, "remote": much },
            "rc_invites": { "per_room": much, "per_user": much, "per_issuer": much },
            "rc_room_creation": much,
            "rc_admin_redaction": much,
        });
        let log = json!({
            "version": 1,
            "disable_existing_loggers": false,
            "formatters": { "plain": { "format": "%(asctime)s %(name)s %(levelname)s %(message)s" } },
            "handlers": { "file": {
                "class": "logging.FileHandler", "filename": at("server.log"), "formatter": "plain",
            }},
            "root": { "level": "INFO", "handlers": ["file"] },
        });
        for (name, said) in [("homeserver.yaml", config), ("log.yaml", log)] {
            std::fs::write(self.folder.join(name), said.to_string()).expect("written");
        }
    }

    /// One of the server's programs, with nothing of this process's environment.
    fn program(&self, name: &str) -> Command {
        let mut command = Command::new(self.programs.join(name));
        command
            .env_clear()
            .env("HOME", &self.folder)
            .env("LANG", "C.UTF-8")
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .current_dir(&self.folder)
            .stdin(Stdio::null());
        command
    }

    /// Start the server where it was left, and wait until it answers.
    pub fn up(&mut self) {
        let said = std::fs::File::create(self.folder.join("printed.log")).expect("a log");
        let mut command = self.program("synapse_homeserver");
        command
            .args(["-c", "homeserver.yaml"])
            .stdout(said.try_clone().expect("a log"))
            .stderr(said);
        self.child = Some(command.spawn().expect("the server starts"));
        until(
            "the server answers",
            || matches!(self.said("GET", "/health", None, None), Some((200, _))).then_some(()),
            || std::fs::read_to_string(self.folder.join("printed.log")).unwrap_or_default(),
        );
    }

    /// Stop the server: nobody reaches it until [`Self::up`].
    pub fn down(&mut self) {
        let mut child = self.child.take().expect("it runs");
        let asked = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        assert!(asked.is_ok_and(|status| status.success()), "kill runs");
        until(
            "the server stops",
            || child.try_wait().expect("waited"),
            || "it runs".to_owned(),
        );
    }

    /// Make an account by the run's own secret, with the server's own program.
    pub fn register(&self, name: &str, password: &str, admin: bool) {
        let made = self
            .program("register_new_matrix_user")
            .args(["-u", name, "-p", password, "-c", "homeserver.yaml"])
            .arg(if admin { "--admin" } else { "--no-admin" })
            .arg(self.address())
            .output()
            .expect("the server's program runs");
        assert!(
            made.status.success(),
            "{name} was not registered: {}{}",
            String::from_utf8_lossy(&made.stdout),
            String::from_utf8_lossy(&made.stderr)
        );
    }

    /// One request over a connection of its own, in HTTP/1.0: its answer then ends
    /// with the connection. `None` when nobody answers.
    fn said(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Option<(u16, Value)> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .ok()?;
        let body = body.map(Value::to_string).unwrap_or_default();
        let token = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\n{token}\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .ok()?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).ok()?;
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let (head, body) = answer.split_once("\r\n\r\n")?;
        let status = head.split_whitespace().nth(1)?.parse().ok()?;
        Some((status, serde_json::from_str(body).unwrap_or(Value::Null)))
    }

    /// `path` asked for with `token`, answered.
    #[track_caller]
    fn ask(&self, token: Option<&str>, method: &str, path: &str, body: &Value) -> Value {
        let body = (method != "GET").then_some(body);
        match self.said(method, path, token, body) {
            Some((200, answer)) => answer,
            other => panic!("{method} {path}: {other:?}"),
        }
    }

    /// `path` as the server's administrator asks for it.
    #[track_caller]
    fn watch(&self, path: &str) -> Value {
        self.ask(Some(&self.watcher), "GET", path, &Value::Null)
    }

    /// The rooms on the server.
    pub fn rooms(&self) -> Vec<String> {
        let rooms = self.watch("/_synapse/admin/v1/rooms?limit=500");
        let rooms = rooms["rooms"].as_array().cloned().unwrap_or_default();
        rooms.iter().map(|room| text(room, "room_id")).collect()
    }

    /// Every event of `room` as the server holds it, oldest first.
    pub fn events(&self, room: &str) -> Vec<Value> {
        let page = self.watch(&format!(
            "/_synapse/admin/v1/rooms/{room}/messages?dir=f&limit=1000"
        ));
        page["chunk"].as_array().cloned().unwrap_or_default()
    }

    /// The state of `room` of `kind` at `key`: its content, `Null` for none.
    pub fn state(&self, room: &str, kind: &str, key: &str) -> Value {
        let state = self.watch(&format!("/_synapse/admin/v1/rooms/{room}/state"));
        let state = state["state"].as_array().cloned().unwrap_or_default();
        let found = state
            .into_iter()
            .find(|event| event["type"] == kind && event["state_key"] == key);
        found.map_or(Value::Null, |event| event["content"].clone())
    }

    /// `user`'s membership of `room`.
    pub fn membership(&self, room: &str, user: &str) -> String {
        text(&self.state(room, "m.room.member", user), "membership")
    }

    /// `user`'s devices, and the keys that sign for them, as anybody may ask.
    pub fn keys(&self, user: &str) -> Value {
        self.ask(
            Some(&self.watcher),
            "POST",
            "/_matrix/client/v3/keys/query",
            &json!({ "device_keys": { user: [] } }),
        )
    }

    /// The server's own database, to read.
    fn database(&self) -> rusqlite::Connection {
        let database = rusqlite::Connection::open_with_flags(
            self.folder.join("homeserver.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("the server's database");
        database
            .busy_timeout(Duration::from_secs(10))
            .expect("a database that is in use");
        database
    }

    /// Every receipt anybody sent, from the server's own database: no request of its
    /// administrator's answers that.
    pub fn receipts(&self) -> Vec<Receipt> {
        let database = self.database();
        let mut receipts = database
            .prepare(
                "SELECT receipt_type, user_id, event_id FROM receipts_linearized \
                 ORDER BY stream_id",
            )
            .expect("its receipts");
        let receipts = receipts.query_map([], |row| {
            Ok(Receipt {
                kind: row.get(0)?,
                user: row.get(1)?,
                event: row.get(2)?,
            })
        });
        receipts.expect("its receipts").flatten().collect()
    }

    /// What the server holds of `user`'s drafts, by their rooms: anybody who runs it
    /// reads them there.
    pub fn drafts(&self, user: &str) -> Vec<(String, String)> {
        let database = self.database();
        let mut held = database
            .prepare(
                "SELECT room_id, content FROM room_account_data \
                 WHERE user_id = ?1 AND account_data_type = 'dev.keeper.draft'",
            )
            .expect("its account data");
        let held = held.query_map([user], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        });
        let held = held.expect("its account data").flatten();
        held.map(|(room, content)| {
            let content: Value = serde_json::from_str(&content).unwrap_or_default();
            (room, text(&content, "body"))
        })
        .collect()
    }

    /// Give the account `user` a name to show.
    pub fn call(&self, user: &str, name: &str) {
        self.ask(
            Some(&self.watcher),
            "PUT",
            &format!("/_synapse/admin/v2/users/{user}"),
            &json!({ "displayname": name }),
        );
    }

    /// Somebody's own act in another program than keeper, or a bridge's: with an
    /// access of its own to the account, which is no device of theirs, so nobody
    /// encrypts anything for it.
    pub fn by_hand(&mut self, user: &str) -> Hand {
        let session = self.ask(
            Some(&self.watcher),
            "POST",
            &format!("/_synapse/admin/v1/users/{user}/login"),
            &json!({}),
        );
        self.hands += 1;
        Hand {
            user: user.to_owned(),
            token: text(&session, "access_token"),
            number: self.hands,
        }
    }

    /// Where the server's log ends now.
    pub fn mark(&self) -> usize {
        // A line is written once its request is answered.
        std::thread::sleep(Duration::from_millis(300));
        self.log().len()
    }

    /// [`Self::mark`], once `user`'s keeper has asked nothing for a while: it sees to
    /// its keys after every change of a room, whatever the person does.
    pub fn mark_when_quiet(&self, user: &str) -> usize {
        let mut mark = self.mark();
        let quiet = || {
            std::thread::sleep(Duration::from_millis(1_200));
            let asked = self.asked(mark, user);
            mark = self.mark();
            asked.is_empty().then_some(())
        };
        until("keeper asks nothing for a while", quiet, || {
            "it goes on".to_owned()
        });
        mark
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.folder.join("server.log")).unwrap_or_default()
    }

    /// What `user`'s keeper asked since `mark`, its syncs left out: the server's
    /// log names whose session asked. What is done [`Self::by_hand`] is not
    /// theirs there.
    pub fn asked(&self, mark: usize, user: &str) -> Vec<Asked> {
        let mut asked = self.asked_all(mark, user);
        asked.retain(|asked| !asked.is_sync());
        asked
    }

    /// [`Self::asked`], syncs among them.
    pub fn asked_all(&self, mark: usize, user: &str) -> Vec<Asked> {
        std::thread::sleep(Duration::from_millis(300));
        let log = self.log();
        let by = format!("{{{user}}} Processed request:");
        let lines = log[mark..].lines().filter(|line| line.contains(&by));
        lines.map(read_line).collect()
    }
}

impl Drop for Homeserver {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// `… 200 "GET /_matrix/client/versions HTTP/1.1" "…" […]`
fn read_line(line: &str) -> Asked {
    let read = || {
        let mut quoted = line.split('"');
        // `499!`: whoever asked was gone before the answer.
        let status = quoted.next()?.split_whitespace().last()?;
        let status = status.trim_end_matches('!').parse().ok()?;
        let mut request = quoted.next()?.split(' ');
        Some(Asked {
            method: request.next()?.to_owned(),
            path: request.next()?.to_owned(),
            status,
        })
    };
    read().unwrap_or_else(|| panic!("a line of the server's log nobody can read: {line}"))
}

fn text(from: &Value, field: &str) -> String {
    from[field].as_str().unwrap_or_default().to_owned()
}

/// See [`Homeserver::by_hand`].
pub struct Hand {
    pub user: String,
    token: String,
    number: u64,
}

impl Hand {
    #[track_caller]
    fn ask(&self, server: &Homeserver, method: &str, path: &str, body: &Value) -> Value {
        let path = format!("/_matrix/client/v3{path}");
        server.ask(Some(&self.token), method, &path, body)
    }

    /// What the server answers to `path`, refusals too.
    pub fn may_read(&self, server: &Homeserver, path: &str) -> (u16, Value) {
        let path = format!("/_matrix/client/v3{path}");
        let answer = server.said("GET", &path, Some(&self.token), None);
        answer.expect("the server answers")
    }

    /// Let nobody invite this account, or everybody again.
    pub fn takes_invitations(&self, server: &Homeserver, takes: bool) {
        let wish = if takes {
            json!({})
        } else {
            json!({ "default_action": "block" })
        };
        let kind = "m.invite_permission_config";
        let path = format!("/user/{}/account_data/{kind}", self.user);
        self.ask(server, "PUT", &path, &wish);
    }

    /// Make a room, not encrypted, as a bridge makes one for a channel.
    pub fn make_room(&self, server: &Homeserver, name: &str) -> String {
        let asked = json!({ "preset": "private_chat", "name": name });
        text(&self.ask(server, "POST", "/createRoom", &asked), "room_id")
    }

    pub fn invite(&self, server: &Homeserver, room: &str, user: &str) {
        let path = format!("/rooms/{room}/invite");
        self.ask(server, "POST", &path, &json!({ "user_id": user }));
    }

    pub fn join(&self, server: &Homeserver, room: &str) {
        self.ask(server, "POST", &format!("/rooms/{room}/join"), &json!({}));
    }

    pub fn put_state(&self, server: &Homeserver, room: &str, kind: &str, key: &str, said: &Value) {
        let key = key.replace('/', "%2F");
        let path = format!("/rooms/{room}/state/{kind}/{key}");
        self.ask(server, "PUT", &path, said);
    }

    /// Say `said` in `room`, not encrypted, and answer its event's id.
    pub fn say(&mut self, server: &Homeserver, room: &str, said: &Value) -> String {
        self.number += 1_000;
        let path = format!("/rooms/{room}/send/m.room.message/hand{}", self.number);
        text(&self.ask(server, "PUT", &path, said), "event_id")
    }
}
