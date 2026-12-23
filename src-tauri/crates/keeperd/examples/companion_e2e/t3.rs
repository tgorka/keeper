//! The real T3 Code server, throwaway, and the person's own client of it:
//! T3's own socket with a credential of the person's (protocol note §4–§7).
//! keeper has no operation that starts a conversation; this is how T3's own
//! window does.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};
use sha2::Digest as _;
use tungstenite::client::IntoClientRequest as _;
use tungstenite::{Message, WebSocket};

use crate::world::{private, within, World};

/// The label of the person's own client's session.
const PERSON: &str = "person";
/// The stand-in agent's one model.
const MODEL: &str = "stub-model";
/// The providers T3 ships: every one off, so that nothing but the stand-in
/// agent is ever started.
const BUILT_IN: [&str; 9] = [
    "codex",
    "claudeAgent",
    "cursor",
    "fx",
    "opencode",
    "antigravity",
    "kiro",
    "pi",
    "muse",
];

pub struct T3<'a> {
    world: &'a World,
    child: Option<Child>,
    token: String,
}

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Ids as T3 makes them for what an agent begins and for what it delegates
/// (`threadAccess.ts`, `IdAllocator.ts`): a hash after two colons, and one part
/// escaped as an address is, with its `%` in the id.
pub fn agents_ids() -> [String; 2] {
    let hash = format!("{:x}", sha2::Sha256::digest(id()));
    [
        format!("mcp:launch:{hash}"),
        format!("thread:delegated-task:command%3Amcp%3A{}", id()),
    ]
}

impl<'a> T3<'a> {
    /// A server of its own in the sandbox, running, with one project.
    pub fn start(world: &'a World, agent: &Path) -> Self {
        let mut providers: BTreeMap<&str, Value> = BUILT_IN
            .iter()
            .map(|driver| (*driver, json!({"driver": driver, "enabled": false})))
            .collect();
        let node = world.bin.join("node");
        providers.insert(
            "stub",
            json!({"driver": "acpRegistry", "displayName": "Stub", "enabled": true, "config": {
                "source": "local", "commandPath": node, "commandArgs": [agent]}}),
        );
        let settings = world.t3_home.join("userdata");
        std::fs::create_dir_all(&settings).expect("T3's settings folder");
        private(&settings);
        let text = json!({"providerInstances": providers}).to_string();
        std::fs::write(settings.join("settings.json"), text).expect("T3's settings");
        let mut t3 = Self {
            world,
            child: None,
            token: String::new(),
        };
        t3.up();
        let issued = t3.cli(&["auth", "session", "issue", "--label", PERSON, "--json"]);
        t3.token = issued["token"].as_str().expect("a session").to_owned();
        t3
    }

    /// What T3 is told of its surroundings.
    fn path(&self) -> String {
        self.world.bin.to_string_lossy().into_owned()
    }

    /// Start the server and wait until it answers.
    pub fn up(&mut self) {
        let mut command = self.world.command(&self.world.t3, &self.path());
        let port = self.world.t3_port.to_string();
        command
            .env("T3CODE_LAN", "false")
            .env("T3CODE_TELEMETRY_ENABLED", "false")
            .env("T3CODE_NO_BROWSER", "true")
            .args(["serve", "--host", "127.0.0.1", "--port", &port])
            .args(["--no-browser", "--base-dir"])
            .args([&self.world.t3_home, &self.world.project])
            .stdin(Stdio::null())
            // What it prints holds pairing codes of wide scope.
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command.spawn().expect("T3 starts");
        let pid = u64::from(child.id());
        self.child = Some(child);
        let runtime = self.world.t3_home.join("userdata/server-runtime.json");
        let ours = || {
            let text = std::fs::read_to_string(&runtime).ok()?;
            let said: Value = serde_json::from_str(&text).ok()?;
            // A killed server leaves the file: this one's own is waited for.
            let named = said["pid"].as_u64() == Some(pid)
                && said["port"].as_u64() == Some(u64::from(self.world.t3_port));
            (named && TcpStream::connect(("127.0.0.1", self.world.t3_port)).is_ok()).then_some(())
        };
        assert!(
            within(Duration::from_secs(60), ours).is_some(),
            "T3 did not start"
        );
    }

    /// Stop the server: asked to, or killed as a crash would.
    pub fn down(&mut self, killed: bool) {
        let mut child = self.child.take().expect("it runs");
        if killed {
            child.kill().expect("killed");
        } else {
            crate::keeper::terminate(&child);
        }
        let ended = within(Duration::from_secs(30), || {
            child.try_wait().expect("waited")
        });
        assert!(ended.is_some(), "T3 did not stop");
    }

    /// T3's own command line, as the person runs it: what it printed, as JSON.
    pub fn cli(&self, args: &[&str]) -> Value {
        let output = self
            .world
            .command(&self.world.t3, &self.path())
            .args(args)
            .arg("--base-dir")
            .arg(&self.world.t3_home)
            .stdin(Stdio::null())
            .output()
            .expect("T3's command line runs");
        // Never what it printed: it may be a credential.
        assert!(output.status.success(), "t3 {args:?}: {}", output.status);
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    /// The sessions T3 lists with `label`.
    pub fn sessions(&self, label: &str) -> Vec<Value> {
        let listed = self.cli(&["auth", "session", "list", "--json"]);
        let named =
            |session: &&Value| session["client"]["label"] == label || session["label"] == label;
        let all = listed.as_array().expect("a list");
        all.iter().filter(named).cloned().collect()
    }

    /// End every session with `label`, as the person does in T3's settings.
    pub fn end_sessions(&self, label: &str) {
        for session in self.sessions(label) {
            let id = session["sessionId"].as_str().expect("an id");
            self.cli(&["auth", "session", "revoke", id]);
        }
    }

    fn socket(&self) -> WebSocket<TcpStream> {
        let port = self.world.t3_port;
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("T3 listens");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("a bound");
        let mut request = format!("ws://127.0.0.1:{port}/ws?orchestrationProtocol=2")
            .into_client_request()
            .expect("a request");
        let bearer = format!("Bearer {}", self.token).parse().expect("a header");
        request.headers_mut().insert("authorization", bearer);
        let Ok((socket, _)) = tungstenite::client(request, stream) else {
            panic!("T3 refused the person's own socket");
        };
        socket
    }

    /// One call on a socket of its own: every value a stream sent until
    /// `enough` of them, or the call's own answer.
    fn ask(&self, tag: &str, payload: &Value, enough: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let mut socket = self.socket();
        let request = json!({"_tag": "Request", "id": "1", "tag": tag, "payload": payload,
                             "headers": []});
        socket
            .send(Message::text(request.to_string()))
            .expect("asked");
        let mut values = Vec::new();
        loop {
            let Message::Text(text) = socket.read().expect("T3 answers") else {
                continue;
            };
            let frame: Value = serde_json::from_str(&text).expect("a frame");
            match frame["_tag"].as_str() {
                Some("Chunk") => {
                    values.extend(frame["values"].as_array().into_iter().flatten().cloned());
                    let ack = json!({"_tag": "Ack", "requestId": "1"});
                    socket.send(Message::text(ack.to_string())).expect("taken");
                    if enough(&values) {
                        return values;
                    }
                }
                Some("Exit") => {
                    let exit = &frame["exit"];
                    assert_eq!(exit["_tag"], "Success", "{tag}: {}", exit["cause"]);
                    values.push(exit["value"].clone());
                    return values;
                }
                _ => {}
            }
        }
    }

    pub fn call(&self, tag: &str, payload: &Value) -> Value {
        self.ask(tag, payload, |_| false).pop().expect("an answer")
    }

    /// Every conversation T3's own list shows its person now.
    pub fn threads(&self) -> Vec<Value> {
        let whole = |values: &[Value]| values.iter().any(|item| item["kind"] == "synchronized");
        let payload = json!({"requestCompletionMarker": true});
        let values = self.ask("orchestration.subscribeShell", &payload, whole);
        let full = values.iter().rfind(|item| {
            item["kind"] == "snapshot" && item.get("resolvedRepositoryIdentityRoots").is_none()
        });
        let rows = full.expect("a list")["snapshot"]["threads"].as_array();
        rows.expect("rows").clone()
    }

    /// The conversation `id` as T3's own list shows it.
    pub fn thread(&self, id: &str) -> Option<Value> {
        self.threads().into_iter().find(|row| row["id"] == id)
    }

    /// Whether T3's archive holds the conversation `id`.
    pub fn archived(&self, id: &str) -> bool {
        let archive = self.call("orchestration.getArchivedShellSnapshot", &json!({}));
        let rows = archive["threads"].as_array().expect("rows");
        rows.iter().any(|row| row["id"] == id)
    }

    /// Make the project conversations are begun in, with an id as T3 gives one
    /// an agent makes.
    pub fn project(&self, title: &str) -> String {
        let project = format!("mcp:{}", id());
        self.call(
            "projects.mutate",
            &json!({"type": "project.create", "commandId": id(), "projectId": project,
                    "title": title, "workspaceRoot": self.world.project}),
        );
        project
    }

    /// Begin a conversation, as the person does in T3's window.
    pub fn begin(&self, project: &str, title: &str, text: &str) -> String {
        self.begin_as(id(), project, title, text)
    }

    /// Begin the conversation `thread`.
    pub fn begin_as(&self, thread: String, project: &str, title: &str, text: &str) -> String {
        // A server that just started asks its agent for its models first.
        let model = || {
            let config = self.call("server.getConfig", &json!({}));
            let on = config["providers"].as_array()?.iter();
            let on: Vec<&Value> = on.filter(|one| one["enabled"] == true).collect();
            assert_eq!(on.len(), 1, "the stand-in agent and no other");
            let models = on[0]["models"].as_array()?;
            let named = models.iter().any(|model| model["slug"] == MODEL);
            named.then(|| on[0]["instanceId"].clone())
        };
        let (agent, _) = within(Duration::from_secs(30), model).expect("the agent's model");
        self.call(
            "orchestration.launchThread",
            &json!({
                "commandId": id(), "threadId": thread, "projectId": project, "title": title,
                "modelSelection": {"instanceId": agent, "model": MODEL},
                "runtimeMode": "approval-required", "interactionMode": "default",
                "workspaceStrategy": {"type": "root"},
                "initialMessage": {"text": text, "attachments": []},
            }),
        );
        thread
    }

    fn dispatch(&self, mut command: Value) {
        command["commandId"] = json!(id());
        self.call("orchestration.dispatchCommand", &command);
    }

    /// Send `text` to a conversation, wait until its turn is over, and answer
    /// when it was.
    pub fn say(&self, thread: &str, text: &str) -> SystemTime {
        let before = self.run(thread);
        self.dispatch(json!({
            "type": "message.dispatch", "threadId": thread, "messageId": id(), "text": text,
            "attachments": [], "createdBy": "user", "creationSource": "web",
            "dispatchMode": {"type": "start_immediately"},
        }));
        self.ended(thread, &before)
    }

    /// Answer the question the conversation waits on.
    pub fn answer(&self, thread: &str, answer: &str) {
        let row = self.thread(thread).expect("listed");
        let request = &row["pendingRuntimeRequest"]["id"];
        let at = self.transcript_item(thread, "user_input_request");
        let question = &at["questions"][0]["id"];
        let question = question.as_str().unwrap_or("colour").to_owned();
        self.dispatch(json!({
            "type": "runtime-request.respond", "threadId": thread, "requestId": request,
            "answers": {question: answer},
        }));
    }

    pub fn archive(&self, thread: &str) {
        self.dispatch(json!({"type": "thread.archive", "threadId": thread}));
    }

    /// The conversation's newest item of `kind`.
    fn transcript_item(&self, thread: &str, kind: &str) -> Value {
        let whole = |values: &[Value]| values.iter().any(|item| item["kind"] == "synchronized");
        let payload = json!({"threadId": thread, "requestCompletionMarker": true});
        let values = self.ask("orchestration.subscribeThread", &payload, whole);
        let mut newest = Value::Null;
        for value in &values {
            find(value, kind, &mut newest);
        }
        newest
    }

    /// The conversation's newest run, when it ran at all.
    pub fn run(&self, thread: &str) -> Value {
        let row = self.thread(thread);
        row.map_or(Value::Null, |row| row["latestRunId"].clone())
    }

    /// Wait until a run of the conversation other than `before` is over, as
    /// T3's own list says, and answer when it ended.
    pub fn ended(&self, thread: &str, before: &Value) -> SystemTime {
        let over = || {
            let row = self.thread(thread)?;
            let done = row["latestRunId"] != *before
                && row["activeRunId"].is_null()
                && ["completed", "failed", "interrupted"].contains(&row["status"].as_str()?);
            done.then(|| row["latestRunCompletedAt"].as_str().map(str::to_owned))
        };
        let Some((at, _)) = within(Duration::from_secs(60), over) else {
            panic!(
                "the run does not end: {:#}",
                self.thread(thread).unwrap_or_default()
            );
        };
        at.and_then(|at| crate::keeper::time(&at))
            .unwrap_or_else(SystemTime::now)
    }
}

/// The last object below `value` whose `type` is `kind`.
fn find(value: &Value, kind: &str, newest: &mut Value) {
    match value {
        Value::Object(fields) => {
            if fields.get("type").and_then(Value::as_str) == Some(kind) {
                *newest = value.clone();
            }
            for field in fields.values() {
                find(field, kind, newest);
            }
        }
        Value::Array(items) => {
            for item in items {
                find(item, kind, newest);
            }
        }
        _ => {}
    }
}

impl Drop for T3<'_> {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
