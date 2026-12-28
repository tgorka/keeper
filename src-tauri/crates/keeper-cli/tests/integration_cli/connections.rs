//! graph-modules E11 S1: what a runner asks of keeper-cli, as the program it
//! starts. Every command runs the real binary against the stand-in server,
//! whose jobs, files and graph are judged by the contracts' own rules.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::standin;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_accounts_api::grant::FileItem;
use keeper_files_api::caller::{Caller, GrantRef};
use keeper_files_api::rows::Lifecycle;
use keeper_graph::protocol::request::{self, Request};
use keeper_jobs_api::model::{Job, JobState};
use keeper_ports::{Replica as _, Unit};
use keeper_settings_api::connections::{JOB_KIND, LEASE_MS};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::jobs::JobsServer;
use keeper_testkit::store::StandIn;
use serde_json::{json, Map, Value};
use standin::{StandInServer, STANDIN_TOKEN};

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const DOMAIN: &str = "alpha";
const TOOL: &str = "connection-alpha";
const CLIENT: &str = "connection-alpha.runner-1";
const CONTEXT: &str = "01J0000000000000000000C0NT";
const HOUR: u64 = 3_600_000;

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn github(change: impl Fn(&str) -> String) -> String {
    change(
        "version = 1\nprovider = \"github\"\naccount = \"ada\"\ninclude = [\"ada/*\"]\n\
         every = \"1h\"\nrunner = \"runner-1\"\ntarget = \"files/code\"\n",
    )
}

fn document() -> String {
    github(str::to_owned)
}

/// A server with one domain, whose tool this runner is.
struct Hq {
    standin: Arc<StandInServer>,
    jobs: JobsServer,
    files: Arc<FilesServer>,
    store: Arc<StandIn>,
    graph: Arc<Mutex<Graph>>,
    /// The folder the connection writes, `files/code`.
    code: String,
    /// Whether operations are answered at all.
    answers: Arc<AtomicBool>,
    dir: tempfile::TempDir,
}

/// The graph's rows as the changes sent to it leave them.
#[derive(Default)]
struct Graph {
    seq: u64,
    nodes: BTreeMap<String, Map<String, Value>>,
    /// The receipts by request id.
    receipts: BTreeMap<String, Value>,
    /// Every `graph.apply`, as it came.
    changes: Vec<Value>,
    refuses: Option<&'static str>,
    /// A change that makes a node of this title is refused `invalid_change`.
    refuses_titled: Option<&'static str>,
}

impl Hq {
    fn new() -> Self {
        let standin = Arc::new(StandInServer::start(&[(DOMAIN, "group", &["owner"])]));
        standin.take_sockets();
        let store = Arc::new(StandIn::start(DOMAIN));
        standin.keep_files(DOMAIN, &store);
        let files = FilesServer::new(DOMAIN);
        let staged = Arc::clone(&store);
        files.set_objects(move |content| staged.prepare_naming(content));
        let root = files.create_drive("owner", "main");
        let above = files.mkdir("owner", &root, "files");
        let code = files.mkdir("owner", &above, "code");
        let jobs = JobsServer::new(DOMAIN);
        jobs.set_now(now());
        let hq = Self {
            standin,
            jobs,
            files,
            store,
            graph: Arc::default(),
            code,
            answers: Arc::new(AtomicBool::new(true)),
            dir: tempfile::tempdir().unwrap(),
        };
        let token = hq.dir.path().join("token");
        std::fs::write(&token, format!("{STANDIN_TOKEN}\n")).unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        hq.publish();
        hq.serve();
        hq
    }

    /// The tool's grant: it writes below its folder and nowhere else.
    fn tool(code: &str) -> Caller {
        Caller::Tool {
            actor_id: TOOL.to_owned(),
            grant: GrantRef {
                grant_id: format!("{DOMAIN}/{TOOL}"),
                grant_revision: "1".to_owned(),
            },
            files: vec![FileItem {
                roots: vec![code.to_owned()],
                classes: vec!["read".to_owned(), "write".to_owned()],
                mode: "apply".to_owned(),
            }],
            verified_uploads: Vec::new(),
        }
    }

    /// What the server holds of jobs and files, as rows a replica gets.
    fn publish(&self) {
        publish(&self.standin, &self.jobs, &self.files, &self.code);
    }

    /// Judge every operation as the server does, and give out what it wrote.
    fn serve(&self) {
        let standin = Arc::downgrade(&self.standin);
        let (jobs, files) = (self.jobs.clone(), Arc::clone(&self.files));
        let (graph, code) = (Arc::clone(&self.graph), self.code.clone());
        let answers = Arc::clone(&self.answers);
        self.standin.handle(move |db, request| {
            assert_eq!(db, DOMAIN);
            if !answers.load(Ordering::SeqCst) {
                return None;
            }
            let standin = standin.upgrade()?;
            let word = |key: &str| request[key].as_str().unwrap_or_default().to_owned();
            let (operation, id) = (word("operationId"), word("requestId"));
            let client = word("clientId");
            let params = &request["params"];
            let command = |refused: Option<String>| {
                let results = refused.iter().map(|code| json!({"code": code}));
                json!({
                    "revision": 1, "kind": "command", "operationId": operation, "requestId": id,
                    "status": if refused.is_some() { "rejected" } else { "applied" },
                    "commitSeq": 1, "results": results.collect::<Vec<_>>(),
                })
            };
            let rows = |rows: Vec<Value>| {
                json!({
                    "revision": 1, "kind": "query", "operationId": operation, "rows": rows,
                    "maxCommitSeq": 1,
                })
            };
            let context = json!({
                "context": CONTEXT, "session": "s", "permitted": [DOMAIN], "sources": [DOMAIN],
                "expires_at_ms": 1, "authority": {"epoch": "1", "digest": "d"},
            });
            let answer = match operation.as_str() {
                "graph.apply" => {
                    assert_eq!(params["context_id"], CONTEXT, "a tool writes in its run");
                    graph.lock().unwrap().apply(&standin, params);
                    command(None)
                }
                "graph.outcome" => {
                    let id = params["request_id"].as_str().unwrap();
                    rows(
                        graph
                            .lock()
                            .unwrap()
                            .receipts
                            .get(id)
                            .cloned()
                            .into_iter()
                            .collect(),
                    )
                }
                "hq.tool.open_run" | "graph.admit_read" => rows(vec![context]),
                name if name.starts_with("jobs.") => {
                    jobs.set_now(now());
                    let judged = jobs.command(TOOL, &client, name, params["payload"].clone());
                    command(
                        judged
                            .err()
                            .map(|refusal| format!("hq.job.{}", refusal.code())),
                    )
                }
                name if name.starts_with("files.") => {
                    let tool = Self::tool(&code);
                    let judged = files.command(&tool, &client, name, params.clone());
                    // Its receipt says what became of it.
                    drop(judged);
                    command(None)
                }
                other => panic!("nobody answers {other}"),
            };
            publish(&standin, &jobs, &files, &code);
            Some(answer)
        });
    }

    fn configure(&self, name: &str, text: &str) {
        let key = format!("connections/{name}.toml");
        self.standin.put_config(DOMAIN, &key, text);
    }

    /// Where `client` keeps what it knows for `module`. Short: a socket lies
    /// under it, and macOS' temporary folder leaves 55 of a path's 104 bytes.
    fn state(&self, module: &str, client: &str) -> std::path::PathBuf {
        let whose = client.rsplit('.').next().unwrap_or(client);
        self.dir.path().join(format!("{whose}.{module}"))
    }

    /// `keeper-cli --json <module> <the domain's arguments> <rest>`.
    fn command(&self, module: &str, client: &str, rest: &[&str]) -> Command {
        let mut command = crate::own_home::alone(Command::new(BIN));
        command
            .arg(module)
            .arg("--state")
            .arg(self.state(module, client))
            .args(["--url", &self.standin.url()])
            .args(["--database", DOMAIN, "--actor", TOOL, "--client", client])
            .arg("--token-file")
            .arg(self.dir.path().join("token"))
            .args(rest)
            .env_clear()
            .envs(crate::own_home::vars())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.dir.path())
            .stdin(Stdio::null());
        command
    }

    fn ask(&self, module: &str, rest: &[&str]) -> (i32, Value) {
        answer(self.command(module, CLIENT, rest))
    }

    /// A command that succeeds.
    fn done(&self, module: &str, rest: &[&str]) -> Value {
        let (code, answer) = self.ask(module, rest);
        assert_eq!(code, 0, "{answer}");
        answer
    }

    fn claim(&self) -> Value {
        self.done("connections", &["claim", "--json", "--runner", "runner-1"])
    }

    /// What another machine, under a client of its own, claims.
    fn claimed_by(&self, runner: &str) -> Value {
        let client = format!("connection-alpha.{runner}");
        let claim = ["claim", "--json", "--runner", runner];
        let (code, claimed) = answer(self.command("connections", &client, &claim));
        assert_eq!(code, 0, "{claimed}");
        assert!(claimed["run"].is_object(), "{claimed}");
        claimed["run"].clone()
    }

    /// The run in hand, or a panic.
    fn claimed(&self) -> (String, String, Value) {
        let run = self.claim()["run"].clone();
        let word = |key: &str| {
            run[key]
                .as_str()
                .unwrap_or_else(|| panic!("{run}"))
                .to_owned()
        };
        (word("job_id"), word("attempt_id"), run.clone())
    }

    fn finish(&self, run: &(String, String, Value), rest: &[&str]) -> (i32, Value) {
        let mut words = vec!["finish", "--json", "--job", &run.0, "--attempt", &run.1];
        words.extend(rest);
        self.ask("connections", &words)
    }

    fn file(&self, name: &str, value: &Value) -> String {
        let path = self.dir.path().join(name);
        std::fs::write(&path, value.to_string()).unwrap();
        path.display().to_string()
    }

    fn result(&self) -> String {
        let counts = json!({"added": 1, "changed": 0, "removed": 0, "unchanged": 0, "sent": 0});
        let result = json!({
            "connection": "github", "outcome": "ok", "counts": counts, "items": [],
            "conflicts": [], "skipped": [], "offered": [], "more": 0,
        });
        self.file("result.json", &result)
    }

    fn job(&self, id: &str) -> Job {
        self.jobs.job(id).unwrap()
    }

    /// The operations the server was asked for since it started.
    fn asked(&self, operation: &str) -> usize {
        let shared = self.standin.shared.lock().unwrap();
        let asked = shared.operations.iter();
        asked.filter(|r| r["operationId"] == operation).count()
    }

    /// A run of this connection, `ago` hours after which it ended.
    fn ran(&self, ago: f64) -> String {
        let id = format!("01J{:023}", self.jobs.hub().rows("jobs").len());
        self.submitted(&id, "schedule", "runner-1");
        let ended = now() - (ago * 3_600_000.0) as u64;
        self.jobs.set_now(ended);
        let payload = json!({"job_id": id, "expected_revision": 1});
        self.jobs
            .command(TOOL, CLIENT, "jobs.cancel", payload)
            .unwrap();
        self.publish();
        id
    }

    fn submitted(&self, id: &str, reason: &str, runner: &str) {
        let params = json!({"connection": "github", "runner": runner, "reason": reason});
        let payload = json!({
            "job_id": id, "kind": JOB_KIND, "input": {"refs": [], "params": params},
            "runs_on": "node:connection", "max_attempts": 3,
        });
        self.jobs.set_now(now() - 1_000);
        self.jobs
            .command("ada", "ada.1", "jobs.submit", payload)
            .unwrap();
        self.publish();
    }
}

fn publish(standin: &StandInServer, jobs: &JobsServer, files: &Arc<FilesServer>, code: &str) {
    for table in ["jobs", "job_claims", "job_capabilities"] {
        for row in jobs.hub().rows(table) {
            standin.put_row(DOMAIN, table, &row);
        }
    }
    // The rows as a replica holds them, their authors with them.
    let replica = FilesReplica::with_caller(Arc::clone(files), Hq::tool(code), CLIENT);
    let units = keeper_files::units(DOMAIN, TOOL, CLIENT);
    for unit in units
        .into_iter()
        .chain([Unit::of("files_drive", "alpha/main")])
    {
        replica.subscribe(unit).unwrap();
    }
    replica.pull();
    for table in ["files_entries", "files_head", "files_receipts"] {
        for mut row in replica
            .query(&format!("SELECT * FROM {table}"), &[])
            .unwrap()
        {
            for column in ["drives", "detail"] {
                if let Some(Value::String(text)) = row.get(column) {
                    let parsed = serde_json::from_str(text).unwrap();
                    row.insert(column.to_owned(), parsed);
                }
            }
            standin.put_row(DOMAIN, table, &row);
        }
    }
}

fn answer(mut command: Command) -> (i32, Value) {
    let output = command.output().expect("keeper-cli runs");
    let text = String::from_utf8(output.stdout).unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        !format!("{text}{said}").contains(STANDIN_TOKEN),
        "the token"
    );
    assert_eq!(text.lines().count(), 1, "one line: {text} {said}");
    let answer = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text} {said}"));
    (output.status.code().unwrap(), answer)
}

impl Graph {
    /// A node for `entry`, written by `actor`.
    fn seed(&mut self, standin: &StandInServer, entry: &str, title: &str, actor: &str) -> String {
        let id = format!("01N{:023}", self.nodes.len());
        let op = json!({
            "op": "create_node", "id": id, "kind": "Collection", "title": title,
            "description": null, "properties": {"okf:directory": format!("files:{DOMAIN}/{entry}")},
        });
        self.write(standin, &[op], actor);
        id
    }

    /// Accept a tool's change: its receipt, and every row it writes.
    fn apply(&mut self, standin: &StandInServer, params: &Value) {
        self.changes.push(params["payload"].clone());
        let request = Request {
            request_id: params["request_id"].as_str().unwrap().to_owned(),
            context_id: Some(CONTEXT.to_owned()),
            payload: params["payload"].clone(),
        };
        let scope = keeper_files::client_scope(TOOL, CLIENT);
        let ops = params["payload"]["ops"].as_array().unwrap().clone();
        let titled = |op: &Value| op.get("title").and_then(Value::as_str) == self.refuses_titled;
        let refused = self.refuses.or_else(|| {
            let named = self.refuses_titled.is_some() && ops.iter().any(titled);
            named.then_some("invalid_change")
        });
        let mut receipt = json!({
            "id": format!("graph.apply/{}/{scope}", request.request_id), "client_scope": scope,
            "graph": DOMAIN, "descriptor": "graph.apply", "request_id": request.request_id,
            "request_digest": request::digest("graph.apply", &request).unwrap(),
            "outcome": "rejected", "reason": refused, "event_id": null, "graph_seq": null,
            "detail": {}, "recorded_at_ms": 1, "author_actor": TOOL, "author_client": CLIENT,
        });
        if refused.is_none() {
            let event = self.write(standin, &ops, TOOL);
            receipt["outcome"] = json!("accepted");
            receipt["event_id"] = json!(event);
            receipt["graph_seq"] = json!(self.seq.to_string());
        }
        self.receipts.insert(request.request_id, receipt);
    }

    /// Write `ops` as `actor`'s accepted event; the event's id.
    fn write(&mut self, standin: &StandInServer, ops: &[Value], actor: &str) -> String {
        self.seq += 1;
        let event = format!("01E{:023}", self.seq);
        let author = json!({"author_actor": actor, "author_client": "c"});
        let put = |table: &str, row: Value| {
            let mut row = object(row);
            row.extend(object(author.clone()));
            standin.put_row(DOMAIN, table, &row);
        };
        for (ordinal, op) in ops.iter().enumerate() {
            let id = op["id"].as_str().unwrap();
            if op["op"] == "create_edge" {
                put(
                    "kg_edges",
                    json!({
                        "id": id, "graph": DOMAIN, "from_id": op["from_id"], "to_id": op["to_id"],
                        "type": op["type"], "properties": op["properties"], "lifecycle": "active",
                        "revision": "1", "created_event_id": event, "updated_event_id": event,
                    }),
                );
                continue;
            }
            let before = self.nodes.get(id).cloned();
            let node = match &before {
                None => object(json!({
                    "id": id, "kind": op["kind"], "title": op["title"],
                    "description": op["description"], "description_source_id": null,
                    "properties": op["properties"], "lifecycle": "active", "merged_into_id": null,
                    "revision": "1", "lifecycle_revision": "1",
                })),
                Some(before) => {
                    assert_eq!(op["expected_revision"], before["revision"]);
                    let mut node = before.clone();
                    if let Some(set) = op["set"].as_object() {
                        node.extend(set.clone());
                    }
                    if let Some(set) = op["set_properties"].as_object() {
                        node["properties"]
                            .as_object_mut()
                            .unwrap()
                            .extend(set.clone());
                    }
                    let revision: u64 = before["revision"].as_str().unwrap().parse().unwrap();
                    node.insert("revision".to_owned(), json!((revision + 1).to_string()));
                    node
                }
            };
            put(
                "kg_event_ops",
                json!({
                    "id": format!("{event}/{ordinal}"), "graph": DOMAIN, "event_id": event,
                    "ordinal": ordinal, "entity_type": "node", "entity_id": id,
                    "operation": if before.is_some() { "update" } else { "create" },
                    "before_revision": before.as_ref().map(|b| b["revision"].clone()),
                    "after_revision": node["revision"],
                    "before_value": before, "after_value": node,
                }),
            );
            let mut row = node.clone();
            row.extend(object(json!({
                "graph": DOMAIN, "created_event_id": event, "updated_event_id": event,
            })));
            put("kg_nodes", Value::Object(row));
            let bound = node["properties"]["okf:directory"].as_str().unwrap();
            put(
                "kg_file_refs",
                json!({
                    "entry_id": bound.rsplit('/').next(), "graph": DOMAIN, "node_id": id,
                    "node_kind": node["kind"],
                }),
            );
            self.nodes.insert(id.to_owned(), node);
        }
        put(
            "kg_events",
            json!({
                "id": event, "graph": DOMAIN, "graph_seq": self.seq.to_string(),
                "descriptor": "graph.apply", "request_id": event, "request_digest": "d",
                "actor_id": actor, "client_id": "c", "origin_class": "agent",
                "origin_actor": null, "origin_chain": null, "context_id": null,
                "approval_basis": null, "reverses_event_id": null, "event_time_ms": null,
                "recorded_at_ms": 1, "op_count": ops.len(), "delta_digest": "d",
            }),
        );
        event
    }
}

/// E11-REQ-03, from the program: a connection that never ran is due, its run
/// is claimed with all a runner needs, kept, and ended; then nothing is due
/// until its hour has passed.
#[test]
fn a_due_run_is_claimed_renewed_and_finished() {
    let hq = Hq::new();
    // A runner's own credential reads the documents at their route.
    hq.standin.tell_connections(
        DOMAIN,
        json!({"connections": [{"name": "github", "document": document(), "revision": 3}]}),
    );
    let run = hq.claimed();
    let expected = json!({
        "job_id": run.0, "attempt_id": run.1, "connection": "github",
        "document": {
            "version": 1, "provider": "github", "account": "ada", "secret": null,
            "include": ["ada/*"], "branch": "default", "direction": "in", "every": "1h",
            "runner": "runner-1", "target": "files/code", "keep_days": 7, "trusted": false,
        },
        "params": {"connection": "github", "runner": "runner-1", "reason": "schedule"},
        "target_entry_id": hq.code,
    });
    assert_eq!(run.2, expected);
    let job = hq.job(&run.0);
    assert_eq!((job.state, job.max_attempts), (JobState::Claimed, 3));
    assert_eq!(job.runs_on.to_string(), "node:connection");
    let claim = hq.jobs.claim(&run.0).unwrap();
    assert_eq!(
        (claim.lease_ms, claim.attempt_id.as_str()),
        (LEASE_MS, run.1.as_str())
    );
    let declared = hq.jobs.hub().rows("job_capabilities");
    assert_eq!(declared[0]["capabilities"], json!(["connection"]));

    let renewed = hq.done(
        "connections",
        &["renew", "--json", "--job", &run.0, "--attempt", &run.1],
    );
    assert_eq!(renewed, json!({"ok": true, "renewed": true}));
    assert!(hq.jobs.claim(&run.0).unwrap().renewed_at_ms > claim.renewed_at_ms);

    let ended = hq.finish(&run, &["--result", &hq.result()]);
    assert_eq!(ended, (0, json!({"ok": true, "finished": true})));
    let job = hq.job(&run.0);
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(job.result.unwrap()["counts"]["added"], 1);

    // Asked again, as after a lost answer, it says the same.
    assert_eq!(hq.finish(&run, &["--result", &hq.result()]).0, 0);
    let next = hq.claim();
    let due = job.ended_at_ms.unwrap() + HOUR;
    assert_eq!(next, json!({"ok": true, "run": null, "next_due_ms": due}));
    assert_eq!((hq.asked("jobs.submit"), hq.asked("jobs.claim")), (1, 1));
    assert_eq!(hq.asked("jobs.declare_capability"), 1);
}

/// E11-REQ-03: an hour after the last run ended the next is due, not before,
/// however that run ended.
#[test]
fn a_run_is_started_when_its_hour_has_passed() {
    let hq = Hq::new();
    hq.configure("github", &document());
    hq.ran(0.9);
    let early = hq.claim();
    assert!(early["run"].is_null() && early["next_due_ms"].as_u64() > Some(now()));
    assert_eq!(hq.asked("jobs.submit"), 0);

    let hq = Hq::new();
    hq.configure("github", &document());
    hq.ran(1.1);
    assert!(hq.claim()["run"].is_object());

    let hq = Hq::new();
    hq.configure("github", &github(|d| d.replace("\"1h\"", "\"manual\"")));
    hq.ran(900.0);
    assert_eq!(
        hq.claim(),
        json!({"ok": true, "run": null, "next_due_ms": null})
    );
}

/// E11-REQ-04: a machine the document does not name takes no run of it, due or
/// asked for, and nothing is submitted.
#[test]
fn another_machine_takes_no_run() {
    let hq = Hq::new();
    hq.configure("github", &document());
    // It never ran, so it is due at once: for its own runner.
    let nothing = json!({"ok": true, "run": null, "next_due_ms": null});
    let other = ["claim", "--json", "--runner", "other"];
    assert_eq!(hq.done("connections", &other), nothing);
    assert_eq!(hq.jobs.hub().rows("jobs").len(), 0);
    hq.submitted("01J00000000000000000000001", "asked", "runner-1");
    assert_eq!(hq.done("connections", &other), nothing);

    // Nor one that was asked of it before the document named another.
    hq.configure("github", &github(|d| d.replace("runner-1", "runner-2")));
    assert!(hq.claim()["run"].is_null());
    let jobs = ["jobs.submit", "jobs.claim"].map(|operation| hq.asked(operation));
    assert_eq!(jobs, [0, 0]);
    // The machine it names now does not wait for that one.
    let new = hq.claimed_by("runner-2");
    assert_eq!(new["params"]["runner"], "runner-2");
}

/// A run the former machine started and gave back is not the new machine's,
/// though both come after the same last run: it starts one of its own.
#[test]
fn a_run_of_the_former_machine_is_not_the_new_one_s() {
    let hq = Hq::new();
    hq.configure("github", &document());
    hq.ran(2.0);
    let former = hq.claimed();
    let away = "connection.sync.source_unavailable";
    let failed = hq.finish(&former, &["--failed", away, "--sentence", "Away."]);
    assert_eq!(failed.0, 0);
    hq.configure("github", &github(|d| d.replace("runner-1", "runner-2")));
    let new = hq.claimed_by("runner-2");
    assert_ne!(new["job_id"], former.0);
    let job = hq.job(new["job_id"].as_str().unwrap());
    assert_eq!(job.input.unwrap()["params"]["runner"], "runner-2");
    assert_eq!(hq.job(&former.0).state, JobState::Queued);
    assert!(
        hq.claim()["run"].is_null(),
        "nor is it the former one's any more"
    );
}

/// A run a person asked for comes before what is due, with what they asked;
/// while it is open nothing else is started, and one that was cut is taken
/// again by the same machine.
#[test]
fn a_run_a_person_asked_for_is_taken_and_a_cut_one_continued() {
    let hq = Hq::new();
    hq.configure("github", &github(|d| d.replace("\"1h\"", "\"manual\"")));
    hq.submitted("01J00000000000000000000001", "asked", "runner-1");
    let run = hq.claimed();
    assert_eq!(run.0, "01J00000000000000000000001");
    assert_eq!(run.2["params"]["reason"], "asked");
    // Another client of the same name finds it held.
    let other = answer(hq.command(
        "connections",
        "connection-alpha.second",
        &["claim", "--json", "--runner", "runner-1"],
    ));
    assert_eq!(
        other,
        (0, json!({"ok": true, "run": null, "next_due_ms": null}))
    );
    let again = hq.claimed();
    assert_eq!(again.0, run.0);
    assert_ne!(again.1, run.1, "a new attempt");
    let stale = hq.finish(&run, &["--result", &hq.result()]);
    assert_eq!((stale.0, &stale.1["code"]), (2, &json!("stale_attempt")));
    assert_eq!(hq.asked("jobs.submit"), 0);
}

/// A run somebody cancelled is not renewed, and its next claim ends it.
#[test]
fn a_cancelled_run_is_given_up() {
    let hq = Hq::new();
    hq.configure("github", &document());
    let run = hq.claimed();
    let payload = json!({"job_id": run.0, "expected_revision": hq.job(&run.0).revision});
    hq.jobs
        .command(TOOL, CLIENT, "jobs.cancel", payload)
        .unwrap();
    hq.publish();
    let renew = ["renew", "--json", "--job", &run.0, "--attempt", &run.1];
    let (code, refused) = hq.ask("connections", &renew);
    assert_eq!((code, &refused["code"]), (2, &json!("cancel_requested")));
    assert!(hq.claim()["run"].is_null());
    assert_eq!(hq.job(&run.0).state, JobState::Cancelled);
}

/// A failure ends the run by its code: the source away is tried again under
/// the same job, every other is final.
#[test]
fn a_failed_run_is_tried_again_only_when_the_source_was_away() {
    let hq = Hq::new();
    hq.configure("github", &document());
    let run = hq.claimed();
    let away = "connection.sync.source_unavailable";
    let said = "GitHub does not answer.";
    let failed = hq.finish(&run, &["--failed", away, "--sentence", said]);
    assert_eq!(failed, (0, json!({"ok": true, "finished": true})));
    let job = hq.job(&run.0);
    assert_eq!(
        (job.state, job.error_code.as_deref()),
        (JobState::Queued, Some(away))
    );
    // Not at once: an outage of a moment would use up every attempt.
    let resting = hq.claim();
    assert!(resting["run"].is_null());
    let next = job.updated_at_ms + 5 * 60_000;
    assert_eq!(resting["next_due_ms"], next);
    let mut row = object(serde_json::to_value(&job).unwrap());
    row.insert(
        "updated_at_ms".to_owned(),
        json!(job.updated_at_ms - 5 * 60_000),
    );
    hq.jobs.hub().put("jobs", row);
    hq.publish();
    let again = hq.claimed();
    assert_eq!(again.0, run.0);
    let gone = "connection.sync.target_missing";
    let failed = hq.finish(&again, &["--failed", gone, "--sentence", "No folder."]);
    assert_eq!(failed.0, 0);
    let job = hq.job(&run.0);
    assert_eq!((job.state, job.attempt), (JobState::Failed, 2));
    assert_eq!(job.error_sentence.as_deref(), Some("No folder."));
    assert!(
        hq.claim()["run"].is_null(),
        "it ended: the next is due in an hour"
    );

    let unknown = hq.finish(&run, &["--failed", "oops", "--sentence", "x"]);
    assert_eq!((unknown.0, &unknown.1["code"]), (2, &json!("usage")));
}

/// The end of a run the server did not hear waits here (exit 4), and the next
/// command takes it out before anything new begins.
#[test]
fn an_end_that_was_not_heard_goes_out_with_the_next_command() {
    let hq = Hq::new();
    hq.configure("github", &document());
    let run = hq.claimed();
    hq.answers.store(false, Ordering::SeqCst);
    let ended = hq.finish(&run, &["--result", &hq.result()]);
    assert_eq!(ended.0, 4, "{ended:?}");
    assert_eq!(ended.1["finished"], false);
    assert_eq!(
        hq.ask("connections", &["claim", "--json", "--runner", "runner-1"])
            .0,
        1
    );
    let renew = ["renew", "--json", "--job", &run.0, "--attempt", &run.1];
    assert_eq!(hq.ask("connections", &renew).0, 1);
    assert_eq!(hq.job(&run.0).state, JobState::Claimed);

    hq.answers.store(true, Ordering::SeqCst);
    assert!(hq.claim()["run"].is_null(), "it ended just now");
    assert_eq!(hq.job(&run.0).state, JobState::Succeeded);
    assert_eq!(hq.asked("jobs.submit"), 1);
}

/// Every connection is listed by its name: what its document says or why it
/// is refused, its last run, and since when it is late. A refused one never
/// runs, and neither does a second one with its folder.
#[test]
fn ls_tells_each_connection_and_a_refused_one_never_runs() {
    let hq = Hq::new();
    hq.configure("github", &document());
    hq.configure("second", &github(|d| d.replace("ada/*", "bob/*")));
    hq.configure("broken", &format!("{}token = \"hush\"\n", document()));
    hq.standin
        .put_config(DOMAIN, "drive/card.toml", "version = 1\n");
    let last = hq.ran(2.5);
    let listed = hq.done("connections", &["ls", "--json"]);
    let all = listed["connections"].as_array().unwrap();
    let names: Vec<&Value> = all.iter().map(|c| &c["name"]).collect();
    assert_eq!(names, ["broken", "github", "second"]);
    assert_eq!(all[0]["refused"]["key"], "token");
    assert!(all[0]["document"].is_null() && !listed.to_string().contains("hush"));
    assert_eq!(all[2]["refused"]["key"], "target");
    let run = &all[1]["last_run"];
    assert_eq!(
        (&run["job_id"], &run["state"]),
        (&json!(last), &json!("cancelled"))
    );
    let ended = run["ended_at_ms"].as_u64().unwrap();
    assert_eq!(all[1]["due_ms"], ended + HOUR);
    assert_eq!(all[1]["late_since_ms"], ended + 2 * HOUR);
    assert_eq!(
        hq.standin.shared.lock().unwrap().operations.len(),
        0,
        "a reading"
    );

    let run = hq.claimed();
    assert_eq!(run.2["connection"], "github");
    assert_eq!(hq.finish(&run, &["--result", &hq.result()]).0, 0);
    assert!(hq.claim()["run"].is_null());
}

/// A folder that is not there is told, not made: the runner fails the run.
#[test]
fn a_target_that_is_not_there_is_told() {
    let hq = Hq::new();
    hq.configure(
        "github",
        &github(|d| d.replace("files/code", "files/elsewhere")),
    );
    let run = hq.claimed();
    assert_eq!(run.2["target_entry_id"], Value::Null);
}

fn stage(dir: &Path, items: &[(String, &str)]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let mut list = Vec::new();
    for (n, (path, content)) in items.iter().enumerate() {
        let from = n.to_string();
        std::fs::write(dir.join(&from), content).unwrap();
        list.push(json!({"path": path, "from": from, "executable": false}));
    }
    let changes = json!({"version": 1, "complete": false, "items": list});
    let file = dir.join("changes.json");
    std::fs::write(&file, changes.to_string()).unwrap();
    file
}

/// The story's proof, from the program: 300 files land in one folder in three
/// changes, the same list again writes nothing, and a person's file is kept.
#[test]
fn files_mirror_brings_three_hundred_files_in_three_changes() {
    let hq = Hq::new();
    let items: Vec<(String, &str)> = (0..300)
        .map(|n| {
            (
                format!("app/{n}.txt"),
                if n % 2 == 0 { "even" } else { "odd" },
            )
        })
        .collect();
    let list = stage(&hq.dir.path().join("stage"), &items);
    let mirror = [
        "mirror",
        "--json",
        "--drive",
        "main",
        "--to",
        &hq.code,
        "--changes",
        &list.display().to_string(),
    ];
    let mut expected = json!({
        "ok": true, "added": 300, "changed": 0, "removed": 0, "unchanged": 0,
        "conflicts": [], "skipped": [],
    });
    assert_eq!(hq.done("files", &mirror), expected);
    assert_eq!(hq.asked("files.change"), 3);
    let live = hq.files.entries();
    let live = live
        .iter()
        .filter(|e| e.lifecycle == Lifecycle::Live && e.content_id.is_some());
    assert_eq!(live.count(), 300);
    assert_eq!(hq.store.store_bytes_received(), 7, "each content once");

    (expected["added"], expected["unchanged"]) = (json!(0), json!(300));
    assert_eq!(hq.done("files", &mirror), expected);
    assert_eq!(hq.asked("files.change"), 3, "nothing is written");

    // The older command the runner uses beside it, on the same state.
    let ls = hq.done("files", &["ls", "--json", "--entry", &hq.code]);
    assert_eq!(ls["entries"][0]["name"], "app");

    let edited = hq.files.entries();
    let edited = edited.iter().find(|e| e.name == "0.txt").unwrap();
    let mine = hq.store.seed(b"mine");
    hq.files.replace_file("ada", &edited.id, &mine, 4);
    hq.publish();
    let list = stage(
        &hq.dir.path().join("next"),
        &[("app/0.txt".to_owned(), "new")],
    );
    let answer = hq.done(
        "files",
        &[
            "mirror",
            "--json",
            "--drive",
            "main",
            "--to",
            &hq.code,
            "--changes",
            &list.display().to_string(),
        ],
    );
    let kept = json!([{"path": "app/0.txt", "entry_id": edited.id, "kind": "changed_here"}]);
    assert_eq!(
        (&answer["conflicts"], &answer["changed"]),
        (&kept, &json!(0))
    );
}

/// A connection's runner empties the folder it fills, a private file too. With a person's own client
/// the verb is a program like any other: a folder with something private in it stays as it is, and a
/// file that was deleted there does not count.
#[test]
fn files_mirror_empties_no_private_folder_but_its_runners() {
    for (client, is_runner) in [(CLIENT, true), ("ada.laptop", false)] {
        let hq = Hq::new();
        let put = |name: &str, text: &[u8]| {
            let content = hq.store.seed(text);
            let size = u64::try_from(text.len()).unwrap();
            hq.files.create_file(TOOL, &hq.code, name, &content, size)
        };
        let gone = put("gone.md", b"nobody read this one here");
        hq.files.delete_entry(TOOL, &gone);
        hq.publish();
        let list = hq.file(
            "all.json",
            &json!({"version": 1, "complete": true, "items": []}),
        );
        let mirror = || {
            let words = ["mirror", "--json", "--drive", "main", "--to", &hq.code];
            let words = [&words[..], &["--changes", &list]].concat();
            answer(hq.command("files", client, &words))
        };
        assert_eq!(mirror().0, 0, "{client}: nothing in it is private");
        put("open.md", b"open words");
        let private = put("diary.md", b"mine alone #private");
        hq.publish();
        let (code, told) = mirror();
        assert_eq!(code == 0, is_runner, "{client}: {told}");
        if !is_runner {
            assert_eq!(told["code"], "private", "{told}");
            assert!(!told.to_string().contains("diary"), "{told}");
        }
        let stays = hq.files.entry(&private).unwrap().lifecycle == Lifecycle::Live;
        assert_eq!(stays, !is_runner, "{client}");
    }
}

/// What `files mirror` refuses, by the codes a runner tells apart: 2 for good,
/// 1 when the server is away.
#[test]
fn files_mirror_says_whether_to_try_again() {
    let hq = Hq::new();
    let list = stage(&hq.dir.path().join("stage"), &[("a".to_owned(), "a")]);
    let list = list.display().to_string();
    let mirror = |to: &str, list: &str| {
        let words = [
            "mirror",
            "--json",
            "--drive",
            "main",
            "--to",
            to,
            "--changes",
            list,
        ];
        let (code, answer) = hq.ask("files", &words);
        (code, answer["code"].as_str().unwrap_or_default().to_owned())
    };
    let gone = "01J0000000000000000000G0NE";
    assert_eq!(mirror(gone, &list), (2, "not_found".to_owned()));
    let root = hq.files.entry(&hq.code).unwrap().parent_id;
    let root = hq.files.entry(&root).unwrap().parent_id;
    assert_eq!(mirror(&root, &list), (2, "path_refused".to_owned()));
    let broken = hq.file(
        "broken.json",
        &json!({"version": 1, "items": [{"path": "a"}]}),
    );
    assert_eq!(mirror(&hq.code, &broken), (2, "usage".to_owned()));
    // Its folder's neighbour is not the tool's to write.
    let above = hq.files.entry(&hq.code).unwrap().parent_id;
    let beside = hq.files.mkdir("owner", &above, "beside");
    hq.publish();
    assert_eq!(mirror(&beside, &list), (2, "outside_roots".to_owned()));
    hq.answers.store(false, Ordering::SeqCst);
    let (code, _) = mirror(&hq.code, &list);
    assert_eq!(code, 1);

    // A drive this credential is given no row of is no missing folder.
    let hq = Hq::new();
    hq.configure("github", &document());
    hq.standin.refuse_unit(DOMAIN, "files_drive", "alpha/main");
    let list = stage(&hq.dir.path().join("stage"), &[("a".to_owned(), "a")]);
    let list = list.display().to_string();
    let words = [
        "mirror",
        "--json",
        "--drive",
        "main",
        "--to",
        &hq.code,
        "--changes",
        &list,
    ];
    let (code, answer) = hq.ask("files", &words);
    assert_eq!((code, &answer["code"]), (2, &json!("forbidden")));
    let (code, answer) = hq.ask("connections", &["claim", "--json", "--runner", "runner-1"]);
    assert_eq!((code, &answer["code"]), (2, &json!("forbidden")));
    assert_eq!(hq.asked("jobs.submit"), 0, "no attempt is spent on it");
}

/// A runner's first call finds a drive whose rows are still arriving: nothing
/// is taken for missing, no run is spent, and the next call goes on.
#[test]
fn a_drive_half_here_is_no_empty_one() {
    let hq = Hq::new();
    hq.configure("github", &document());
    hq.standin
        .withhold_unit(DOMAIN, "files_drive", "alpha/main");
    let list = stage(&hq.dir.path().join("stage"), &[("a".to_owned(), "a")]);
    let list = list.display().to_string();
    let calls: [(&str, &[&str]); 3] = [
        ("files", &["ls", "--json", "--entry", &hq.code]),
        (
            "files",
            &[
                "mirror",
                "--json",
                "--drive",
                "main",
                "--to",
                &hq.code,
                "--changes",
                &list,
            ],
        ),
        ("connections", &["claim", "--json", "--runner", "runner-1"]),
    ];
    for (module, words) in calls {
        let mut words = words.to_vec();
        words.extend(["--wait-ms", "400"]);
        let (code, answer) = hq.ask(module, &words);
        assert_eq!(
            (code, &answer["code"]),
            (1, &json!("not_here_yet")),
            "{words:?}"
        );
    }
    assert_eq!(hq.asked("jobs.submit") + hq.asked("files.change"), 0);
    hq.standin.allow_units(DOMAIN);
    let ls = hq.done("files", &["ls", "--json", "--entry", &hq.code]);
    assert_eq!(ls["entries"], json!([]));
    assert_eq!(hq.claimed().2["target_entry_id"], hq.code);
}

impl Hq {
    /// `files/code/app` with a file in it, and the map down to `files`.
    fn with_map(&self) -> String {
        let app = self.files.mkdir("owner", &self.code, "app");
        self.publish();
        let above = self.files.entry(&self.code).unwrap().parent_id;
        let mut graph = self.graph.lock().unwrap();
        graph.seed(&self.standin, &above, "Files", "owner");
        app
    }

    fn end_with_nodes(&self, nodes: &Value) -> (i32, Value, Job) {
        self.configure("github", &github(|d| d.replace("\"1h\"", "\"manual\"")));
        let id = format!("01J{:023}", self.jobs.hub().rows("jobs").len());
        self.submitted(&id, "asked", "runner-1");
        let run = self.claimed();
        let nodes = self.file("nodes.json", &json!({ "nodes": nodes }));
        let (code, answer) = self.finish(&run, &["--result", &self.result(), "--nodes", &nodes]);
        (code, answer, self.job(&run.0))
    }
}

/// E11-REQ-14: a node is made once, below the nearest folder on the map, and a
/// run that finds it as it should be sends no graph command. A changed line
/// changes that alone.
#[test]
fn a_node_that_stands_already_sends_no_graph_command() {
    let hq = Hq::new();
    let app = hq.with_map();
    let line = |description: &str| {
        json!([{"path": "app", "title": "app", "description": description,
                "url": "https://github.example/ada/app"}])
    };
    let (code, answer, job) = hq.end_with_nodes(&line("Reads the plan."));
    assert_eq!((code, answer), (0, json!({"ok": true, "finished": true})));
    assert_eq!(job.result.unwrap()["outcome"], "ok");
    {
        let graph = hq.graph.lock().unwrap();
        let ops = graph.changes[0]["ops"].as_array().unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(
            (&ops[0]["kind"], &ops[0]["title"]),
            (&json!("Collection"), &json!("app"))
        );
        assert_eq!(ops[0]["description"], "Reads the plan.");
        let properties = json!({
            "okf:directory": format!("files:{DOMAIN}/{app}"),
            "okf:resource": "https://github.example/ada/app",
            "okf:integrity": "untrusted",
        });
        assert_eq!(ops[0]["properties"], properties);
        assert_eq!(
            (&ops[1]["type"], &ops[1]["to_id"]),
            (&json!("contains"), &ops[0]["id"])
        );
        assert_eq!(ops[1]["from_id"], "01N00000000000000000000000");
    }
    assert_eq!(hq.end_with_nodes(&line("Reads the plan.")).0, 0);
    assert_eq!(
        hq.asked("graph.apply"),
        1,
        "nothing changed, nothing is sent"
    );

    assert_eq!(hq.end_with_nodes(&line("Reads two plans.")).0, 0);
    let graph = hq.graph.lock().unwrap();
    assert_eq!(graph.changes.len(), 2);
    let set = &graph.changes[1]["ops"][0];
    assert_eq!(set["set"], json!({"description": "Reads two plans."}));
    assert_eq!(set.get("set_properties"), None);
}

/// INV-3: a description a person wrote stays, whatever else the run or this
/// tool changed since; a title only the tool wrote still follows.
#[test]
fn a_description_a_person_changed_stays() {
    let hq = Hq::new();
    hq.with_map();
    let line = |title: &str| {
        json!([{"path": "app", "title": title, "description": "From the source.",
                "url": "https://github.example/ada/app"}])
    };
    hq.end_with_nodes(&line("app"));
    let id = {
        let mut graph = hq.graph.lock().unwrap();
        let id = graph.changes[0]["ops"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let op = json!({"op": "update_node", "id": id, "expected_revision": "1",
                        "set": {"description": "My own words."}});
        graph.write(&hq.standin, &[op], "ada");
        id
    };
    for title in ["App", "App 2"] {
        assert_eq!(hq.end_with_nodes(&line(title)).0, 0);
        let graph = hq.graph.lock().unwrap();
        let set = &graph.changes.last().unwrap()["ops"][0]["set"];
        assert_eq!(*set, json!({ "title": title }));
        assert_eq!(graph.nodes[&id]["description"], "My own words.");
    }
    // A folder somebody else put on the map, with no word about it: the source's
    // words come with the mark of outside content.
    let site = hq.files.mkdir("owner", &hq.code, "site");
    hq.publish();
    let theirs = {
        let mut graph = hq.graph.lock().unwrap();
        graph.seed(&hq.standin, &site, "Our site", "ada")
    };
    let nodes = json!([{"path": "site", "title": "site", "description": "From outside.",
                        "url": "https://github.example/ada/site"}]);
    assert_eq!(hq.end_with_nodes(&nodes).0, 0);
    {
        let graph = hq.graph.lock().unwrap();
        let node = &graph.nodes[&theirs];
        assert_eq!(
            (&node["title"], &node["description"]),
            (&json!("Our site"), &json!("From outside."))
        );
        assert_eq!(node["properties"]["okf:integrity"], "untrusted");
    }
    // With the title settled there is nothing left to say.
    let sent = hq.asked("graph.apply");
    assert_eq!(hq.end_with_nodes(&line("App 2")).0, 0);
    assert_eq!(hq.asked("graph.apply"), sent);
}

/// What cannot stand on the map, or is refused there, keeps no run open: the
/// run ends, and its result says so.
#[test]
fn a_node_with_no_place_is_told_in_the_result() {
    let hq = Hq::new();
    hq.with_map();
    let line = |path: &str, url: &str| json!({"path": path, "title": "t", "description": null, "url": url});
    let good = "https://github.example/ada/app";
    let nodes = json!([
        line("nowhere", good),
        line("../beside", good),
        line("app", "https://ada:hush@github.example/ada/app"),
        line("app", "file:///etc/passwd"),
    ]);
    let (code, _, job) = hq.end_with_nodes(&nodes);
    let result = job.result.unwrap();
    assert_eq!((code, &result["outcome"]), (0, &json!("partial")));
    let told = json!([{
        "path": "nowhere",
        "reason": "not on the map: the drive has no such folder, and 3 more",
    }]);
    assert_eq!(result["skipped"], told);
    assert_eq!(hq.asked("graph.apply"), 0);

    hq.graph.lock().unwrap().refuses = Some("forbidden");
    let (code, _, job) = hq.end_with_nodes(&json!([line("app", good)]));
    let reason = job.result.unwrap()["skipped"][0]["reason"].clone();
    assert_eq!((code, reason), (0, json!("not on the map: forbidden")));
    assert_eq!(hq.asked("graph.apply"), 1);

    // A graph this runner may not read is not written either.
    let hq = Hq::new();
    hq.with_map();
    hq.standin.refuse_unit(DOMAIN, "kg_graph", DOMAIN);
    let (code, _, job) = hq.end_with_nodes(&json!([line("app", good)]));
    let reason = job.result.unwrap()["skipped"][0]["reason"].clone();
    let closed = "not on the map: the graph is not open to this runner";
    assert_eq!((code, reason), (0, json!(closed)));
    // Once it may, the same state asks for it again.
    hq.standin.allow_units(DOMAIN);
    let (_, _, job) = hq.end_with_nodes(&json!([line("app", good)]));
    assert_eq!(job.result.unwrap()["outcome"], "ok");
    assert_eq!(hq.asked("graph.apply"), 1);
}

/// One line the graph does not take keeps no other out, and a folder named
/// twice gets one node.
#[test]
fn one_refused_node_keeps_no_other_out() {
    let hq = Hq::new();
    hq.with_map();
    for name in ["bad", "site"] {
        hq.files.mkdir("owner", &hq.code, name);
    }
    hq.publish();
    let line = |path: &str| {
        let url = format!("https://github.example/ada/{path}");
        json!({"path": path, "title": path, "description": null, "url": url})
    };
    hq.graph.lock().unwrap().refuses_titled = Some("bad");
    let nodes = json!([line("app"), line("bad"), line("site"), line("app")]);
    let (code, _, job) = hq.end_with_nodes(&nodes);
    let skipped = job.result.unwrap()["skipped"].clone();
    let told = json!([{
        "path": "app",
        "reason": "not on the map: another line names the same folder, and 1 more",
    }]);
    assert_eq!((code, skipped), (0, told));
    let graph = hq.graph.lock().unwrap();
    let titles: Vec<&Value> = graph.nodes.values().map(|node| &node["title"]).collect();
    assert_eq!(titles.len(), 3, "{titles:?}");
    assert!(!titles.contains(&&json!("bad")));
}

/// What is wrong with a call is said in one JSON line, exit 2, before the
/// server is asked anything.
#[test]
fn a_call_that_cannot_be_meant_is_refused_before_the_server_is_asked() {
    let hq = Hq::new();
    let (job, attempt) = ("01J00000000000000000000001", "01J00000000000000000000002");
    let other = hq.file("other.json", &json!({"connection": "x"}));
    let result = hq.result();
    let cases: [&[&str]; 9] = [
        &["claim", "--json"],
        &["claim", "--json", "--runner", "Runner 1"],
        &["renew", "--json", "--job", "x", "--attempt", attempt],
        &["finish", "--json", "--job", job, "--attempt", attempt],
        &[
            "finish",
            "--json",
            "--job",
            job,
            "--attempt",
            attempt,
            "--result",
            &other,
        ],
        &[
            "finish",
            "--json",
            "--job",
            job,
            "--attempt",
            attempt,
            "--result",
            "/nowhere",
        ],
        &[
            "finish",
            "--json",
            "--job",
            job,
            "--attempt",
            attempt,
            "--failed",
            "x",
        ],
        &[
            "finish",
            "--json",
            "--job",
            job,
            "--attempt",
            attempt,
            "--result",
            &result,
            "--failed",
            "connection.sync.signed_out",
            "--sentence",
            "x",
        ],
        &["steal", "--json"],
    ];
    for case in cases {
        let (code, answer) = hq.ask("connections", case);
        assert_eq!(code, 2, "{case:?}: {answer}");
        assert_eq!(answer["ok"], false, "{case:?}");
    }
    let token = hq.dir.path().join("token");
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (code, answer) = hq.ask("connections", &["ls", "--json"]);
    assert_eq!((code, &answer["code"]), (2, &json!("config")));
    assert_eq!(hq.standin.discovery_requests(), 0);
}

/// The commands are this program's alone: no listener offers them, so no MCP
/// door and no agent does.
#[test]
fn the_commands_are_on_no_list_a_socket_or_an_agent_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = crate::own_home::alone(Command::new(BIN));
    command
        .args(["describe", "--json", "--state"])
        .arg(dir.path());
    let (code, list) = answer(command);
    assert_eq!(code, 0);
    let operations = list["operations"].as_array().unwrap();
    assert!(operations.len() > 50);
    for operation in operations {
        let id = operation["id"].as_str().unwrap();
        assert!(!id.contains("connection") && !id.contains("mirror"), "{id}");
    }
}

/// Two commands on one state never run at once: the second says to come back.
#[test]
fn a_state_in_use_says_to_come_back() {
    let hq = Hq::new();
    hq.configure("github", &document());
    hq.claim();
    let state = hq.state("connections", CLIENT);
    let lock = keeper_wire_api::DataLock::acquire(&state, "a test").unwrap();
    let (code, answer) = hq.ask("connections", &["ls", "--json"]);
    assert_eq!((code, &answer["code"]), (1, &json!("busy")));
    drop(lock);
    assert_eq!(hq.ask("connections", &["ls", "--json"]).0, 0);
}
