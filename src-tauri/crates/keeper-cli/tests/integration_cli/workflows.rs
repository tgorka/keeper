//! epic-workflows 5.3 (C5-REQ-07, C5-REQ-08, C5-REQ-09, INV-4): end-to-end
//! process tests of `keeper-cli workflows` against a stand-in keeper-hq
//! enforcing story 5.1's `workflow` tool fence and a stand-in `t3` executable.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::standin;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keeper_jobs_api::model::{Job, JobState};
use keeper_testkit::jobs::JobsServer;
use serde_json::{json, Value};
use standin::{StandInServer, STANDIN_TOKEN};

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const DOMAIN_ALPHA: &str = "alpha";
const DOMAIN_BETA: &str = "beta";
const TOOL_ALPHA: &str = "workflow-alpha";
const CLIENT_ALPHA: &str = "workflow-alpha.runner-1";
const TOOL_BETA: &str = "workflow-beta";
const CLIENT_BETA: &str = "workflow-beta.runner-1";

fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

/// Stand-in keeper-hq enforcing story 5.1's exact `workflow` tool fence:
/// - Only `jobs_page` and `jobs_nodes` units are synced (no dir/graph/files).
/// - `workflow` tool may only declare `workflow` and operate on `workflow.run`.
/// - `jobs.submit`, `jobs.open_run`, `hq.tool.open_run`, `files.*`, `graph.*`,
///   and any blob column are refused `forbidden`.
/// - `jobs.progress` validates the exact JSON note shape from `docs/jobs.md`.
/// - `jobs.complete` validates the exact JSON result shape from `docs/jobs.md`.
struct WorkflowHq {
    standin: Arc<StandInServer>,
    jobs: BTreeMap<String, JobsServer>,
    clock_offset_ms: Arc<std::sync::atomic::AtomicI64>,
    notes_seen: Arc<Mutex<Vec<(String, String)>>>,
    renew_count: Arc<AtomicU64>,
    forbidden_attempts: Arc<Mutex<Vec<String>>>,
    dir: tempfile::TempDir,
}

impl WorkflowHq {
    fn new(domains: &[&str]) -> Self {
        let specs: Vec<(&str, &str, &[&str])> = domains
            .iter()
            .map(|d| (*d, "personal", &["editor"][..]))
            .collect();
        let standin = Arc::new(StandInServer::start(&specs));
        standin.take_sockets();
        let mut jobs = BTreeMap::new();
        for &d in domains {
            let js = JobsServer::new(d);
            js.set_now(now_ms());
            jobs.insert(d.to_owned(), js);
        }
        let hq = Self {
            standin,
            jobs,
            clock_offset_ms: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            notes_seen: Arc::new(Mutex::new(Vec::new())),
            renew_count: Arc::new(AtomicU64::new(0)),
            forbidden_attempts: Arc::new(Mutex::new(Vec::new())),
            dir: tempfile::tempdir().unwrap(),
        };
        let token = hq.dir.path().join("token");
        std::fs::write(&token, format!("{STANDIN_TOKEN}\n")).unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        hq.publish_all();
        hq.serve();
        hq
    }

    fn token_path(&self) -> PathBuf {
        self.dir.path().join("token")
    }

    fn current_ms(&self) -> u64 {
        let off = self.clock_offset_ms.load(Ordering::SeqCst);
        let now = now_ms();
        if off >= 0 {
            now.saturating_add(off.unsigned_abs())
        } else {
            now.saturating_sub(off.unsigned_abs())
        }
    }

    fn set_clock_offset_ms(&self, offset: i64) {
        self.clock_offset_ms.store(offset, Ordering::SeqCst);
        let t = self.current_ms();
        for js in self.jobs.values() {
            js.set_now(t);
        }
    }

    fn publish_all(&self) {
        for (db, js) in &self.jobs {
            publish_jobs(&self.standin, db, js);
        }
    }

    fn serve(&self) {
        let standin = Arc::downgrade(&self.standin);
        let jobs = self.jobs.clone();
        let offset = Arc::clone(&self.clock_offset_ms);
        let notes_seen = Arc::clone(&self.notes_seen);
        let renew_count = Arc::clone(&self.renew_count);
        let forbidden = Arc::clone(&self.forbidden_attempts);

        self.standin.handle(move |db, request| {
            let standin = standin.upgrade()?;
            let js = jobs.get(db)?;
            let word = |k: &str| request[k].as_str().unwrap_or_default().to_owned();
            let (operation, id, client) =
                (word("operationId"), word("requestId"), word("clientId"));
            let params = &request["params"];

            let reply = |refused: Option<String>| {
                let results = refused.iter().map(|code| json!({"code": code}));
                json!({
                    "revision": 1,
                    "kind": "command",
                    "operationId": operation,
                    "requestId": id,
                    "status": if refused.is_some() { "rejected" } else { "applied" },
                    "commitSeq": 1,
                    "results": results.collect::<Vec<_>>(),
                })
            };

            let actor = if db == DOMAIN_BETA {
                TOOL_BETA
            } else {
                TOOL_ALPHA
            };

            let server_now = || {
                let off = offset.load(Ordering::SeqCst);
                let now = now_ms();
                if off >= 0 {
                    now.saturating_add(off.unsigned_abs())
                } else {
                    now.saturating_sub(off.unsigned_abs())
                }
            };

            // Enforce C5-REQ-09 fence: workflow tool may ONLY send worker job commands
            // for `workflow.run`, never submit, never open_run, never graph/files, never blobs.
            let answer = match operation.as_str() {
                "jobs.declare_capability" => {
                    js.set_now(server_now());
                    let res = js.command(actor, &client, &operation, params["payload"].clone());
                    reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                }
                "jobs.claim" => {
                    js.set_now(server_now());
                    let payload = &params["payload"];
                    let job_id = payload["job_id"].as_str().unwrap_or_default();
                    let kind_ok = js.job(job_id).is_some_and(|j| j.kind == "workflow.run");
                    if !kind_ok {
                        forbidden.lock().unwrap().push(format!("claim:{job_id}"));
                        reply(Some("forbidden".to_owned()))
                    } else {
                        let res = js.command(actor, &client, &operation, payload.clone());
                        reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                    }
                }
                "jobs.renew" => {
                    js.set_now(server_now());
                    let res = js.command(actor, &client, &operation, params["payload"].clone());
                    if res.is_ok() {
                        renew_count.fetch_add(1, Ordering::SeqCst);
                    }
                    reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                }
                "jobs.progress" => {
                    js.set_now(server_now());
                    let payload = &params["payload"];
                    if payload.get("plan_blob").is_some_and(|v| !v.is_null()) {
                        forbidden
                            .lock()
                            .unwrap()
                            .push("progress:plan_blob".to_owned());
                        reply(Some("forbidden".to_owned()))
                    } else if let Some(note) = payload.get("note").and_then(Value::as_str) {
                        if !validate_workflow_note(note) {
                            reply(Some("hq.job.invalid_request".to_owned()))
                        } else {
                            let jid = payload["job_id"].as_str().unwrap_or_default().to_owned();
                            let res = js.command(actor, &client, &operation, payload.clone());
                            if res.is_ok() {
                                notes_seen.lock().unwrap().push((jid, note.to_owned()));
                            }
                            reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                        }
                    } else {
                        let res = js.command(actor, &client, &operation, payload.clone());
                        reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                    }
                }
                "jobs.complete" => {
                    js.set_now(server_now());
                    let payload = &params["payload"];
                    if payload.get("result_blob").is_some_and(|v| !v.is_null()) {
                        forbidden
                            .lock()
                            .unwrap()
                            .push("complete:result_blob".to_owned());
                        reply(Some("forbidden".to_owned()))
                    } else if !validate_workflow_result(payload.get("result")) {
                        reply(Some("hq.job.invalid_request".to_owned()))
                    } else if payload
                        .get("effects")
                        .and_then(Value::as_array)
                        .is_none_or(|a| !a.is_empty())
                    {
                        reply(Some("hq.job.invalid_effect".to_owned()))
                    } else {
                        let res = js.command(actor, &client, &operation, payload.clone());
                        reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                    }
                }
                "jobs.fail" | "jobs.release" => {
                    js.set_now(server_now());
                    let res = js.command(actor, &client, &operation, params["payload"].clone());
                    reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                }
                other => {
                    forbidden.lock().unwrap().push(other.to_owned());
                    reply(Some("forbidden".to_owned()))
                }
            };

            publish_jobs(&standin, db, js);
            Some(answer)
        });
    }

    fn submit_workflow(&self, db: &str, job_id: &str, params: Value, refs: Value) {
        let js = self.jobs.get(db).unwrap();
        js.set_now(self.current_ms());
        let payload = json!({
            "job_id": job_id,
            "kind": "workflow.run",
            "input": { "refs": refs, "params": params },
            "runs_on": "node:workflow",
            "max_attempts": 3,
        });
        js.command("editor", "editor.laptop", "jobs.submit", payload)
            .unwrap();
        publish_jobs(&self.standin, db, js);
    }

    fn submit_other_kind(&self, db: &str, job_id: &str, kind: &str, runs_on: &str) {
        let js = self.jobs.get(db).unwrap();
        js.set_now(self.current_ms());
        let payload = json!({
            "job_id": job_id,
            "kind": kind,
            "input": { "refs": [], "params": { "drive": "alpha" } },
            "runs_on": runs_on,
            "max_attempts": 3,
        });
        js.command("editor", "editor.laptop", "jobs.submit", payload)
            .unwrap();
        publish_jobs(&self.standin, db, js);
    }

    fn request_cancel(&self, db: &str, job_id: &str) {
        let js = self.jobs.get(db).unwrap();
        js.set_now(self.current_ms());
        let rev = js.job(job_id).unwrap().revision;
        js.command(
            "editor",
            "editor.laptop",
            "jobs.cancel",
            json!({ "job_id": job_id, "expected_revision": rev }),
        )
        .unwrap();
        publish_jobs(&self.standin, db, js);
    }

    fn preclaim_with_note(&self, db: &str, job_id: &str, note: Option<&str>) {
        let js = self.jobs.get(db).unwrap();
        js.set_now(self.current_ms());
        let _ = js.command(
            TOOL_ALPHA,
            CLIENT_ALPHA,
            "jobs.declare_capability",
            json!({ "capabilities": ["workflow"] }),
        );
        let claimed = js
            .command(
                TOOL_ALPHA,
                CLIENT_ALPHA,
                "jobs.claim",
                json!({ "job_id": job_id, "expected_claim_revision": 0, "lease_ms": 60_000 }),
            )
            .unwrap();
        let attempt_id = claimed.unwrap().as_str().to_owned();
        if let Some(note_str) = note {
            let digest = js.job(job_id).unwrap().input_digest;
            js.command(
                TOOL_ALPHA,
                CLIENT_ALPHA,
                "jobs.progress",
                json!({
                    "job_id": job_id,
                    "attempt_id": attempt_id,
                    "input_digest": digest,
                    "note": note_str,
                }),
            )
            .unwrap();
        }
        publish_jobs(&self.standin, db, js);
    }

    fn job(&self, db: &str, job_id: &str) -> Job {
        self.jobs.get(db).unwrap().job(job_id).unwrap()
    }

    fn wait_for<F>(&self, timeout: Duration, mut cond: F)
    where
        F: FnMut() -> bool,
    {
        let start = Instant::now();
        while !cond() {
            assert!(
                start.elapsed() < timeout,
                "timed out waiting for condition after {timeout:?}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn publish_jobs(standin: &StandInServer, db: &str, js: &JobsServer) {
    for table in ["jobs", "job_claims", "job_capabilities"] {
        for row in js.hub().rows(table) {
            standin.put_row(db, table, &row);
        }
    }
}

/// Exact mirror of `keeper-hq/server/src/jobs/policy.ts` `validateWorkflowNote`.
fn validate_workflow_note(note: &str) -> bool {
    if note.len() > 1_024 {
        return false;
    }
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(note) else {
        return false;
    };
    let allowed = ["state", "step", "run_id", "url", "question"];
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return false;
    }
    let Some(state) = obj.get("state").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(state, "starting" | "running" | "waiting") {
        return false;
    }
    if !obj
        .get("step")
        .and_then(Value::as_str)
        .is_some_and(is_single_line)
    {
        return false;
    }
    if let Some(v) = obj.get("run_id") {
        if !v.as_str().is_some_and(|s| is_tok(s, 128)) {
            return false;
        }
    }
    if let Some(v) = obj.get("url") {
        if !v.as_str().is_some_and(is_safe_url) {
            return false;
        }
    }
    if let Some(q) = obj.get("question") {
        if state != "waiting" {
            return false;
        }
        let Some(qobj) = q.as_object() else {
            return false;
        };
        if qobj
            .keys()
            .any(|k| !["id", "prompt", "url"].contains(&k.as_str()))
        {
            return false;
        }
        if !qobj
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| is_tok(s, 128))
        {
            return false;
        }
        if !qobj
            .get("prompt")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.contains('\0') && !s.trim().is_empty())
        {
            return false;
        }
        if let Some(u) = qobj.get("url") {
            if !u.as_str().is_some_and(is_safe_url) {
                return false;
            }
        }
    }
    true
}

/// Exact mirror of `keeper-hq/server/src/jobs/policy.ts` `validateWorkflowResult`.
fn validate_workflow_result(result: Option<&Value>) -> bool {
    let Some(Value::Object(obj)) = result else {
        return false;
    };
    let allowed = [
        "state",
        "links",
        "proposals",
        "workflow",
        "version",
        "run_id",
        "summary",
    ];
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return false;
    }
    if !obj
        .get("state")
        .and_then(Value::as_str)
        .is_some_and(|s| matches!(s, "completed" | "partial" | "cancelled"))
    {
        return false;
    }
    let Some(links) = obj.get("links").and_then(Value::as_array) else {
        return false;
    };
    let Some(proposals) = obj.get("proposals").and_then(Value::as_array) else {
        return false;
    };
    for item in links {
        let Some(m) = item.as_object() else {
            return false;
        };
        if m.keys()
            .any(|k| !["label", "href", "kind"].contains(&k.as_str()))
        {
            return false;
        }
        if !m
            .get("label")
            .and_then(Value::as_str)
            .is_some_and(is_single_line)
        {
            return false;
        }
        if !m
            .get("href")
            .and_then(Value::as_str)
            .is_some_and(is_safe_url)
        {
            return false;
        }
        if let Some(k) = m.get("kind") {
            if !k
                .as_str()
                .is_some_and(|s| matches!(s, "run" | "thread" | "node" | "file" | "external"))
            {
                return false;
            }
        }
    }
    for item in proposals {
        let Some(m) = item.as_object() else {
            return false;
        };
        if m.keys()
            .any(|k| !["id", "kind", "summary"].contains(&k.as_str()))
        {
            return false;
        }
        if !m
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| is_tok(s, 128))
        {
            return false;
        }
        if !m
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "graph" | "file"))
        {
            return false;
        }
        if let Some(s) = m.get("summary") {
            if !s.as_str().is_some_and(|t| !t.contains('\0')) {
                return false;
            }
        }
    }
    true
}

fn has_ctrl(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f)
}
fn is_tok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && !has_ctrl(s) && s.len() <= max
}
fn is_single_line(s: &str) -> bool {
    !s.trim().is_empty() && !has_ctrl(s)
}
fn is_safe_url(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && !has_ctrl(s)
        && (s.starts_with('/')
            || s.starts_with("https://")
            || s.starts_with("http://")
            || s.starts_with("keeper://"))
}

/// Stand-in `t3` binary written in Python 3, persisting durable workflow runs
/// on disk (idempotent by `(workflow, --key)`) and controllable via files so
/// tests can simulate running -> waiting (question) -> completed, T3 outages,
/// cancellations, concurrency peaks, and secret-env leakage checks.
struct FakeT3 {
    bin: PathBuf,
    dir: PathBuf,
}

impl FakeT3 {
    fn new(root: &Path) -> Self {
        let dir = root.join("fake-t3");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("t3");
        let script = r#"#!/usr/bin/env python3
import fcntl, json, os, sys, time
from pathlib import Path

STATE_DIR = Path(os.environ.get("FAKE_T3_DIR", Path(__file__).resolve().parent))
DB_PATH = STATE_DIR / "db.json"
LOG_PATH = STATE_DIR / "calls.jsonl"
ENV_PATH = STATE_DIR / "seen_env.jsonl"
LOCK_PATH = STATE_DIR / "db.lock"

def load_db():
    if DB_PATH.exists():
        return json.loads(DB_PATH.read_text())
    return {"seq": 0, "by_key": {}, "runs": {}, "peak_active": 0}

def save_db(db):
    tmp = STATE_DIR / f"db.{os.getpid()}.tmp"
    tmp.write_text(json.dumps(db))
    tmp.replace(DB_PATH)

def log_call(argv):
    with open(LOG_PATH, "a") as f:
        f.write(json.dumps({"argv": argv, "ts": time.time()}) + "\n")
    with open(ENV_PATH, "a") as f:
        f.write(json.dumps(dict(os.environ)) + "\n")

def main():
    argv = sys.argv[1:]
    log_call(argv)

    if (STATE_DIR / "down").exists():
        sys.stderr.write("No running T3 Code server uses /tmp/t3. Start T3 Code, then retry.\n")
        sys.exit(1)

    if len(argv) < 2 or argv[0] != "workflow":
        sys.stderr.write(f"unexpected args: {argv}\n")
        sys.exit(2)

    sub = argv[1]
    with open(LOCK_PATH, "w") as lf:
        fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
        db = load_db()

        if sub == "start":
            wf = argv[2]
            key = None
            inp = "{}"
            i = 3
            while i < len(argv):
                if argv[i] == "--key":
                    key = argv[i + 1]; i += 2
                elif argv[i] == "--input":
                    inp = argv[i + 1]; i += 2
                elif argv[i] == "--base-dir":
                    i += 2
                elif argv[i] == "--json":
                    i += 1
                else:
                    sys.stderr.write(f"unexpected flag {argv[i]}\n")
                    sys.exit(2)
            parsed_input = json.loads(inp)
            k = f"{wf}:{key}"
            if k in db["by_key"]:
                rid = db["by_key"][k]
                run = db["runs"][rid]
            else:
                db["seq"] += 1
                rid = f"wf_{db['seq']:04d}"
                db["by_key"][k] = rid
                init_status = "running"
                init_step = "Scanning inbox"
                if (STATE_DIR / "start_waiting").exists():
                    init_status = "waiting"
                    init_step = "Pick destination folder"
                elif (STATE_DIR / "start_completed").exists():
                    init_status = "completed"
                    init_step = "Done"
                ver = 1
                ver_file = STATE_DIR / "run_version"
                if ver_file.exists():
                    ver = int(ver_file.read_text().strip())
                run = {
                    "run": {
                        "runId": rid,
                        "workflow": wf,
                        "version": ver,
                        "title": f"{wf} {key}",
                        "status": init_status,
                        "detail": None,
                        "result": None,
                        "pauses": 0,
                        "retired": False,
                        "resumesAt": None,
                        "parentRunId": None,
                        "parentStep": None,
                        "startedAt": "2026-12-24T00:00:00.000Z",
                        "updatedAt": "2026-12-24T00:00:00.000Z",
                        "endedAt": None if init_status in ("running", "waiting", "paused") else "2026-12-24T00:00:01.000Z",
                    },
                    "steps": [{"name": init_step, "kind": "step", "status": "running", "attempts": 1, "detail": init_step}],
                    "input": parsed_input,
                    "key": key,
                    "question": None,
                }
                if init_status == "waiting":
                    run["question"] = {
                        "runId": rid,
                        "name": "q_01",
                        "request": {"prompt": "Move invoice.pdf to Finance?"},
                        "askedAt": "2026-12-24T00:00:00.000Z",
                        "thread": None,
                    }
                elif init_status == "completed":
                    run["run"]["result"] = {
                        "state": "completed",
                        "links": [{"label": "Note", "href": "keeper://node/n1", "kind": "node"}],
                        "proposals": [{"id": "01JPROP000000000000000001", "kind": "graph", "summary": "Tag item"}],
                        "summary": "Tagged 1 item",
                    }
                db["runs"][rid] = run
                active = sum(1 for r in db["runs"].values() if r["run"]["status"] in ("running", "waiting", "paused"))
                if active > db["peak_active"]:
                    db["peak_active"] = active
                save_db(db)
            hang_file = STATE_DIR / "hang_first_start"
            if hang_file.exists():
                hang_file.unlink()
                (STATE_DIR / "hung_started").write_text(run["run"]["runId"])
                fcntl.flock(lf.fileno(), fcntl.LOCK_UN)
                time.sleep(30)
                return
            print(json.dumps({"run": run["run"], "steps": run["steps"]}))
            return

        if sub == "show":
            rid = argv[2]
            if rid not in db["runs"]:
                sys.stderr.write(f"Workflow run {rid} was not found.\n")
                sys.exit(1)
            run = db["runs"][rid]
            # External control files advance run state cleanly for tests.
            if (STATE_DIR / "complete_all").exists() and run["run"]["status"] in ("running", "waiting", "paused"):
                run["run"]["status"] = "completed"
                run["run"]["endedAt"] = "2026-12-24T00:00:05.000Z"
                run["run"]["result"] = {
                    "state": "completed",
                    "links": [{"label": "Note", "href": "keeper://node/n1", "kind": "node"}],
                    "proposals": [{"id": "01JPROP000000000000000001", "kind": "graph", "summary": "Tag item"}],
                    "summary": "Tagged 1 item",
                }
                run["question"] = None
                save_db(db)
            elif (STATE_DIR / "enter_waiting").exists() and run["run"]["status"] == "running":
                run["run"]["status"] = "waiting"
                run["steps"] = [{"name": "Pick destination folder", "kind": "ask", "status": "running", "attempts": 1, "detail": "Pick destination folder"}]
                run["question"] = {
                    "runId": rid,
                    "name": "q_01",
                    "request": {"prompt": "Move invoice.pdf to Finance?"},
                    "askedAt": "2026-12-24T00:00:01.000Z",
                    "thread": None,
                }
                save_db(db)
            print(json.dumps({"run": run["run"], "steps": run["steps"]}))
            return

        if sub == "questions":
            qs = [r["question"] for r in db["runs"].values() if r.get("question") is not None]
            print(json.dumps(qs))
            return

        if sub == "cancel":
            rid = argv[2]
            if rid not in db["runs"]:
                sys.stderr.write(f"Workflow run {rid} was not found.\n")
                sys.exit(1)
            run = db["runs"][rid]
            run["run"]["status"] = "cancelled"
            run["run"]["endedAt"] = "2026-12-24T00:00:09.000Z"
            run["question"] = None
            save_db(db)
            print(json.dumps({"run": run["run"], "steps": run["steps"]}))
            return

        sys.stderr.write(f"unsupported subcommand {sub}\n")
        sys.exit(2)

if __name__ == "__main__":
    main()
"#;
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { bin, dir }
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.dir.join(name), b"1").unwrap();
    }

    fn write(&self, name: &str, contents: &str) {
        std::fs::write(self.dir.join(name), contents).unwrap();
    }

    fn untouch(&self, name: &str) {
        let _ = std::fs::remove_file(self.dir.join(name));
    }

    fn seed_run(&self, rid: &str, workflow: &str, version: u64, status: &str, key: Option<&str>) {
        let mut db = self.db();
        if let Some(k) = key {
            db["by_key"]
                .as_object_mut()
                .unwrap()
                .insert(format!("{workflow}:{k}"), json!(rid));
        }
        db["runs"].as_object_mut().unwrap().insert(
            rid.to_owned(),
            json!({
                "run": {
                    "runId": rid,
                    "workflow": workflow,
                    "version": version,
                    "title": format!("{workflow} seeded"),
                    "status": status,
                    "detail": null,
                    "result": null,
                    "pauses": 0,
                    "retired": false,
                    "resumesAt": null,
                    "parentRunId": null,
                    "parentStep": null,
                    "startedAt": "2026-12-24T00:00:00.000Z",
                    "updatedAt": "2026-12-24T00:00:00.000Z",
                    "endedAt": null,
                },
                "steps": [{"name": "Seeded step", "kind": "step", "status": "running", "attempts": 1, "detail": "Seeded step"}],
                "input": {},
                "key": key.unwrap_or("seeded"),
                "question": null,
            }),
        );
        std::fs::write(self.dir.join("db.json"), serde_json::to_vec(&db).unwrap()).unwrap();
    }

    fn delete_run(&self, rid: &str) {
        let mut db = self.db();
        db["runs"].as_object_mut().unwrap().remove(rid);
        db["by_key"]
            .as_object_mut()
            .unwrap()
            .retain(|_, v| v.as_str() != Some(rid));
        std::fs::write(self.dir.join("db.json"), serde_json::to_vec(&db).unwrap()).unwrap();
    }

    fn db(&self) -> Value {
        let p = self.dir.join("db.json");
        if !p.exists() {
            return json!({"seq": 0, "by_key": {}, "runs": {}, "peak_active": 0});
        }
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        let p = self.dir.join("calls.jsonl");
        if !p.exists() {
            return Vec::new();
        }
        std::fs::read_to_string(p)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["argv"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }

    fn seen_envs(&self) -> Vec<Value> {
        let p = self.dir.join("seen_env.jsonl");
        if !p.exists() {
            return Vec::new();
        }
        std::fs::read_to_string(p)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

struct RunnerGuard {
    child: Option<Child>,
}

impl RunnerGuard {
    fn spawn(config: &Path, state: &Path, extra_env: &[(&str, &str)], once: bool) -> Self {
        let mut cmd = crate::own_home::alone(Command::new(BIN));
        cmd.args(["--json", "workflows", "run", "--config"])
            .arg(config)
            .arg("--state")
            .arg(state);
        if once {
            cmd.arg("--once");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("RUST_LOG", "info");
        for &(k, v) in extra_env {
            cmd.env(k, v);
        }
        let child = cmd.spawn().unwrap();
        Self { child: Some(child) }
    }

    fn send_sigterm(&self) {
        if let Some(c) = &self.child {
            let _ = Command::new("kill")
                .args(["-TERM", &c.id().to_string()])
                .status();
        }
    }

    fn kill_hard(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn wait_output(mut self) -> (i32, String, String) {
        let c = self.child.take().unwrap();
        let out = c.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for RunnerGuard {
    fn drop(&mut self) {
        self.kill_hard();
    }
}

fn write_config(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
}

#[test]
fn happy_path_progress_waiting_question_and_completion() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let cfg = hq.dir.path().join("runner.toml");
    let state = hq.dir.path().join("state");
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
t3_base_dir = "{base}"
run_url_prefix = "/linked/t3/runner"
max_concurrent = 2
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 80
backoff_max_ms = 400
t3_timeout_ms = 5000
t3_unavailable_grace_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            base = t3.dir.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = hq.token_path().display(),
        ),
    );

    let job_id = "01JWF000000000000000000001";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        job_id,
        json!({"workflow": "inbox-triage", "version": "1", "input": {"drive": "alpha"}}),
        json!([]),
    );

    let runner = RunnerGuard::spawn(&cfg, &state, &[], false);

    // Wait until running note arrives with run_id & url.
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_id)
            .note
            .as_deref()
            .and_then(|n| serde_json::from_str::<Value>(n).ok())
            .is_some_and(|v| v["state"] == "running" && v["run_id"] == "wf_0001")
    });

    // Health check reports healthy (exit 0).
    let health = crate::own_home::alone(Command::new(BIN))
        .args(["--json", "workflows", "health", "--state"])
        .arg(&state)
        .output()
        .unwrap();
    assert_eq!(health.status.code(), Some(0));

    // Transition T3 run into "waiting" on a human question.
    t3.touch("enter_waiting");
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_id)
            .note
            .as_deref()
            .and_then(|n| serde_json::from_str::<Value>(n).ok())
            .is_some_and(|v| {
                v["state"] == "waiting"
                    && v["question"]["id"] == "q_01"
                    && v["question"]["prompt"] == "Move invoice.pdf to Finance?"
                    && v["question"]["url"] == "/linked/t3/runner/wf_0001?question=q_01"
            })
    });

    // Wait across multiple lease renewal cycles: waiting must NOT time out the job.
    let renews_before = hq.renew_count.load(Ordering::SeqCst);
    hq.wait_for(Duration::from_secs(5), || {
        hq.renew_count.load(Ordering::SeqCst) >= renews_before + 2
    });
    assert_eq!(hq.job(DOMAIN_ALPHA, job_id).state, JobState::Claimed);

    // Person answers directly in T3 (run completes).
    t3.touch("complete_all");
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_id).state == JobState::Succeeded
    });

    runner.send_sigterm();
    let (code, _out, _err) = runner.wait_output();
    assert_eq!(code, 0);

    // Verify result shape & exact t3 CLI invocation.
    let job = hq.job(DOMAIN_ALPHA, job_id);
    let result = job.result.unwrap();
    assert_eq!(result["state"], "completed");
    assert_eq!(result["workflow"], "inbox-triage");
    assert_eq!(result["version"], "1");
    assert_eq!(result["run_id"], "wf_0001");
    assert_eq!(result["proposals"][0]["id"], "01JPROP000000000000000001");
    assert!(result["links"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["href"] == "/linked/t3/runner/wf_0001" && l["kind"] == "run"));

    // Runner NEVER called `t3 workflow signal` (never answers human questions).
    let calls = t3.calls();
    assert!(calls.iter().any(|c| c.starts_with(&[
        "workflow".to_owned(),
        "start".to_owned(),
        "inbox-triage".to_owned(),
        "--key".to_owned(),
        job_id.to_owned(),
    ])));
    assert!(!calls
        .iter()
        .any(|c| c.get(1).map(String::as_str) == Some("signal")));
    assert!(hq.forbidden_attempts.lock().unwrap().is_empty());

    // Missing or stale health file exits 1.
    let missing = crate::own_home::alone(Command::new(BIN))
        .args(["--json", "workflows", "health", "--health-file"])
        .arg(hq.dir.path().join("no-such-health.json"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
}

#[test]
fn cancel_forwards_to_t3_and_ends_job_cancelled() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let cfg = hq.dir.path().join("runner.toml");
    let state = hq.dir.path().join("state");
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
run_url_prefix = "/linked/t3/runner"
lease_ms = 10000
renew_interval_ms = 150
poll_interval_ms = 80
backoff_max_ms = 400
t3_timeout_ms = 5000
t3_unavailable_grace_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = hq.token_path().display(),
        ),
    );

    let job_id = "01JWF000000000000000000002";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        job_id,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );

    let runner = RunnerGuard::spawn(&cfg, &state, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_id)
            .note
            .as_deref()
            .is_some_and(|n| n.contains("wf_0001"))
    });

    hq.request_cancel(DOMAIN_ALPHA, job_id);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_id).state == JobState::Cancelled
    });

    runner.send_sigterm();
    let (code, _, _) = runner.wait_output();
    assert_eq!(code, 0);

    let calls = t3.calls();
    assert!(calls.iter().any(|c| {
        c.first().map(String::as_str) == Some("workflow")
            && c.get(1).map(String::as_str) == Some("cancel")
            && c.get(2).map(String::as_str) == Some("wf_0001")
    }));
    assert_eq!(t3.db()["runs"]["wf_0001"]["run"]["status"], "cancelled");
}

#[test]
fn restart_at_every_step_leaves_one_run_and_one_outcome() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let cfg = hq.dir.path().join("runner.toml");
    let state = hq.dir.path().join("state");
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
run_url_prefix = "/linked/t3/runner"
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 80
backoff_max_ms = 300
t3_timeout_ms = 5000
t3_unavailable_grace_ms = 10000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = hq.token_path().display(),
        ),
    );

    // Step A: Restart after claim, before t3 start (T3 is down during runner 1).
    let job_a = "01JWF000000000000000000010";
    t3.touch("down");
    hq.submit_workflow(
        DOMAIN_ALPHA,
        job_a,
        json!({"workflow": "inbox-triage", "version": "1", "input": {"step": "a"}}),
        json!([]),
    );
    let mut r1 = RunnerGuard::spawn(&cfg, &state, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_a).state == JobState::Claimed
            && hq
                .job(DOMAIN_ALPHA, job_a)
                .note
                .as_deref()
                .is_some_and(|n| n.contains("Waiting for T3 runner"))
    });
    // Hard kill runner 1 while T3 is down.
    r1.kill_hard();
    // Bring T3 up; runner 2 starts, resumes job_a, creates ONE run.
    t3.untouch("down");
    let r2 = RunnerGuard::spawn(&cfg, &state, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_a)
            .note
            .as_deref()
            .is_some_and(|n| n.contains("wf_0001"))
    });

    // Step B & C: Clean SIGTERM mid-run; also wipe local active store to simulate
    // fresh container disk restart. Runner 3 comes back and resumes same attempt!
    r2.send_sigterm();
    let (code, _, _) = r2.wait_output();
    assert_eq!(code, 0);
    assert_eq!(hq.job(DOMAIN_ALPHA, job_a).state, JobState::Claimed);
    assert_eq!(hq.job(DOMAIN_ALPHA, job_a).attempt, 1);
    let _ = std::fs::remove_file(state.join("workflows-active.json"));

    // Record next renewal with a past server timestamp so after r3 stops we can
    // bring server clock back to real time and simulate an elapsed lease without sleeping.
    hq.set_clock_offset_ms(-15_000);
    let r3 = RunnerGuard::spawn(&cfg, &state, &[], false);

    // Wait for r3 to enter waiting state (proving restart during waiting too) and renew.
    t3.touch("enter_waiting");
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, job_a)
            .note
            .as_deref()
            .is_some_and(|n| n.contains("q_01"))
    });

    // Step E: T3 temporarily goes away mid-run -> runner must NOT fail at once.
    t3.touch("down");
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(hq.job(DOMAIN_ALPHA, job_a).state, JobState::Claimed);
    t3.untouch("down");

    // Step F & D: T3 completes while runner is stopped and lease has lapsed (server back to
    // real time, 15s after r3's renewal); a second runner client claims attempt 2 and
    // re-attaches via `--key <job_id>` without creating a second T3 run!
    r3.send_sigterm();
    let (code, _, _) = r3.wait_output();
    assert_eq!(code, 0);
    t3.touch("complete_all");
    hq.set_clock_offset_ms(0);
    let cfg2 = hq.dir.path().join("runner2.toml");
    let state2 = hq.dir.path().join("state2");
    write_config(
        &cfg2,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
run_url_prefix = "/linked/t3/runner"
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 80
backoff_max_ms = 300
t3_timeout_ms = 5000
t3_unavailable_grace_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "workflow-alpha.runner-2"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            tok = hq.token_path().display(),
        ),
    );
    let r4 = RunnerGuard::spawn(&cfg2, &state2, &[], true);
    let (code, _, _) = r4.wait_output();
    assert_eq!(code, 0);

    let finished = hq.job(DOMAIN_ALPHA, job_a);
    assert_eq!(finished.state, JobState::Succeeded);
    assert_eq!(finished.attempt, 2);
    // Exactly ONE workflow run was created in T3 across all restarts and attempts!
    assert_eq!(t3.db()["runs"].as_object().unwrap().len(), 1);
    assert_eq!(finished.result.unwrap()["run_id"], "wf_0001");
}

#[test]
fn security_allowlist_hostile_names_and_inert_inputs() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA, DOMAIN_BETA]);
    let t3 = FakeT3::new(hq.dir.path());
    t3.touch("start_completed");
    let sentinel = hq.dir.path().join("shell-pwned");
    let secret_input_marker = "TOP_SECRET_USER_INPUT_NEVER_LOG_98765";

    let cfg = hq.dir.path().join("runner.toml");
    let state = hq.dir.path().join("state");
    // alpha allows ONLY inbox-triage v1; beta has an EMPTY allowlist by default.
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 60
backoff_max_ms = 300
t3_timeout_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor_a}"
client = "{client_a}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]

[[domain]]
name = "beta"
actor = "{actor_b}"
client = "{client_b}"
token_file = "{tok}"
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor_a = TOOL_ALPHA,
            client_a = CLIENT_ALPHA,
            actor_b = TOOL_BETA,
            client_b = CLIENT_BETA,
            tok = hq.token_path().display(),
        ),
    );

    // 1. Beta (empty allowlist) refuses inbox-triage v1 as unknown_workflow.
    let j_beta = "01JWF000000000000000000020";
    hq.submit_workflow(
        DOMAIN_BETA,
        j_beta,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );

    // 2. Hostile names & wrong version on alpha -> refused unknown_workflow.
    let hostile_names = [
        ("01JWF000000000000000000021", "../etc/passwd", "1"),
        ("01JWF000000000000000000022", "--help", "1"),
        ("01JWF000000000000000000023", "wf\ninjected", "1"),
        ("01JWF000000000000000000024", "wf\"quote", "1"),
        ("01JWF000000000000000000025", "inbox-triage", "2"),
    ];
    for &(jid, wf, ver) in &hostile_names {
        hq.submit_workflow(
            DOMAIN_ALPHA,
            jid,
            json!({"workflow": wf, "version": ver, "input": {}}),
            json!([]),
        );
    }

    // 3. Forbidden params (command/file/model/tool/permission) -> invalid_input.
    let j_bad_param = "01JWF000000000000000000026";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_bad_param,
        json!({"workflow": "inbox-triage", "version": "1", "command": "id"}),
        json!([]),
    );

    // 4. Hostile values inside params.input for an allowlisted workflow: must
    // arrive verbatim as inert JSON data without shell expansion or logging!
    let j_inert = "01JWF000000000000000000027";
    let hostile_payload = json!({
        "path": "../../etc/passwd",
        "flags": "--model=evil --base-dir=/tmp",
        "shell": format!("$(touch {}) `id` 'single' \"double\"\nline2", sentinel.display()),
        "secret": secret_input_marker,
    });
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_inert,
        json!({"workflow": "inbox-triage", "version": "1", "input": hostile_payload}),
        json!([]),
    );

    let runner = RunnerGuard::spawn(&cfg, &state, &[], true);
    let (code, stdout, stderr) = runner.wait_output();
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");

    // Beta refused.
    let jb = hq.job(DOMAIN_BETA, j_beta);
    assert_eq!(jb.state, JobState::Failed);
    assert_eq!(
        jb.error_code.as_deref(),
        Some("workflow.run.unknown_workflow")
    );

    // Every hostile name refused.
    for &(jid, _, _) in &hostile_names {
        let j = hq.job(DOMAIN_ALPHA, jid);
        assert_eq!(j.state, JobState::Failed, "jid={jid}");
        assert_eq!(
            j.error_code.as_deref(),
            Some("workflow.run.unknown_workflow")
        );
    }

    // Forbidden param refused.
    let jbp = hq.job(DOMAIN_ALPHA, j_bad_param);
    assert_eq!(jbp.state, JobState::Failed);
    assert_eq!(
        jbp.error_code.as_deref(),
        Some("workflow.run.invalid_input")
    );

    // Allowlisted job with hostile input succeeded with exact inert JSON data,
    // NO shell execution, and ONLY 1 run ever started in T3!
    let ji = hq.job(DOMAIN_ALPHA, j_inert);
    assert_eq!(ji.state, JobState::Succeeded);
    assert!(
        !sentinel.exists(),
        "shell metacharacters must never execute"
    );
    let db = t3.db();
    assert_eq!(db["runs"].as_object().unwrap().len(), 1);
    assert_eq!(db["runs"]["wf_0001"]["input"]["path"], "../../etc/passwd");
    assert_eq!(
        db["runs"]["wf_0001"]["input"]["flags"],
        "--model=evil --base-dir=/tmp"
    );
    assert_eq!(
        db["runs"]["wf_0001"]["input"]["secret"],
        secret_input_marker
    );

    // Neither token nor job input ever appeared in stdout or stderr!
    assert!(!stdout.contains(STANDIN_TOKEN));
    assert!(!stderr.contains(STANDIN_TOKEN));
    assert!(!stdout.contains(secret_input_marker));
    assert!(!stderr.contains(secret_input_marker));
}

#[test]
fn credential_fence_token_hygiene_and_bounded_concurrency() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let state = hq.dir.path().join("state");

    // 1. `--token` CLI argument must not exist (exit 2).
    let bad_flag = crate::own_home::alone(Command::new(BIN))
        .args(["--json", "workflows", "run", "--token", "secret"])
        .output()
        .unwrap();
    assert_eq!(bad_flag.status.code(), Some(2));

    // 2. World-readable token file (0644) must be refused (exit 2).
    let bad_tok = hq.dir.path().join("bad.token");
    std::fs::write(&bad_tok, format!("{STANDIN_TOKEN}\n")).unwrap();
    std::fs::set_permissions(&bad_tok, std::fs::Permissions::from_mode(0o644)).unwrap();
    let bad_cfg = hq.dir.path().join("bad.toml");
    write_config(
        &bad_cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = bad_tok.display(),
        ),
    );
    let bad_mode_out = crate::own_home::alone(Command::new(BIN))
        .args(["--json", "workflows", "run", "--config"])
        .arg(&bad_cfg)
        .arg("--state")
        .arg(&state)
        .output()
        .unwrap();
    assert_eq!(bad_mode_out.status.code(), Some(2));

    // 3. Token via environment variable (`token_env`) works, is stripped from t3's env,
    // never logged, runner ignores non-workflow jobs, and enforces `max_concurrent = 2`.
    let env_cfg = hq.dir.path().join("env.toml");
    write_config(
        &env_cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
max_concurrent = 2
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 60
backoff_max_ms = 300
t3_timeout_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_env = "KEEPER_TEST_WF_TOKEN"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
        ),
    );

    // Submit a non-workflow job (must be ignored by workflow runner) + 4 workflow jobs.
    let other_job = "01JWF000000000000000000099";
    hq.submit_other_kind(DOMAIN_ALPHA, other_job, "files.extract", "server");
    let wf_jobs = [
        "01JWF000000000000000000031",
        "01JWF000000000000000000032",
        "01JWF000000000000000000033",
        "01JWF000000000000000000034",
    ];
    for &jid in &wf_jobs {
        hq.submit_workflow(
            DOMAIN_ALPHA,
            jid,
            json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
            json!([]),
        );
    }

    let runner = RunnerGuard::spawn(
        &env_cfg,
        &state,
        &[
            ("KEEPER_TEST_WF_TOKEN", STANDIN_TOKEN),
            (
                "OP_SERVICE_ACCOUNT_TOKEN",
                "ops_test_secret_token_do_not_leak",
            ),
        ],
        false,
    );

    // Wait until 2 jobs are actively started in T3, then pause briefly and verify peak <= 2.
    hq.wait_for(Duration::from_secs(10), || {
        t3.db()["runs"].as_object().unwrap().len() >= 2
    });
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(t3.db()["runs"].as_object().unwrap().len(), 2);
    assert_eq!(t3.db()["peak_active"], 2);

    // Let all runs finish.
    t3.touch("complete_all");
    hq.wait_for(Duration::from_secs(10), || {
        wf_jobs
            .iter()
            .all(|jid| hq.job(DOMAIN_ALPHA, jid).state == JobState::Succeeded)
    });

    runner.send_sigterm();
    let (code, stdout, stderr) = runner.wait_output();
    assert_eq!(code, 0);

    // Peak concurrency never exceeded max_concurrent (2).
    assert!(t3.db()["peak_active"].as_u64().unwrap() <= 2);

    // Non-workflow job was never touched, and zero forbidden server calls were made.
    assert_eq!(hq.job(DOMAIN_ALPHA, other_job).state, JobState::Queued);
    assert!(hq.forbidden_attempts.lock().unwrap().is_empty());

    // Runner token NEVER leaked to stdout, stderr, health file, active store, or t3 child env!
    assert!(!stdout.contains(STANDIN_TOKEN));
    assert!(!stderr.contains(STANDIN_TOKEN));
    let health_text = std::fs::read_to_string(state.join("workflows-health.json")).unwrap();
    assert!(!health_text.contains(STANDIN_TOKEN));
    for env in t3.seen_envs() {
        assert!(
            env.get("KEEPER_TEST_WF_TOKEN").is_none(),
            "token env must be stripped from t3 child process"
        );
        assert!(
            env.get("OP_SERVICE_ACCOUNT_TOKEN").is_none(),
            "OP_SERVICE_ACCOUNT_TOKEN must be stripped from t3 child process"
        );
        let serialized = env.to_string();
        assert!(
            !serialized.contains(STANDIN_TOKEN),
            "token must never appear in t3 child environment"
        );
        assert!(
            !serialized.contains("ops_test_secret_token_do_not_leak"),
            "OP_SERVICE_ACCOUNT_TOKEN value must never appear in t3 child environment"
        );
    }
}

#[test]
fn version_mismatch_on_start_resume_and_reattach_cancels_and_fails_final() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let cfg = hq.dir.path().join("runner.toml");
    let state = hq.dir.path().join("state");
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
run_url_prefix = "/linked/t3/runner"
max_concurrent = 4
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 50
backoff_max_ms = 200
t3_timeout_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = hq.token_path().display(),
        ),
    );

    // Case 1: version mismatch right after `t3 workflow start` (server runs v2, job asked for v1).
    t3.write("run_version", "2");
    let j_start = "01JWF000000000000000000041";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_start,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    let r1 = RunnerGuard::spawn(&cfg, &state, &[], true);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_start).state == JobState::Failed
    });
    let (code, _, _) = r1.wait_output();
    assert_eq!(code, 0);
    let j1 = hq.job(DOMAIN_ALPHA, j_start);
    assert_eq!(
        j1.attempt, 1,
        "version mismatch must fail final without retry"
    );
    assert_eq!(
        j1.error_code.as_deref(),
        Some("workflow.run.unknown_workflow")
    );
    assert!(
        j1.error_sentence.as_deref().unwrap_or("").contains("2"),
        "error sentence must name the version running here: {:?}",
        j1.error_sentence
    );
    assert_eq!(
        t3.db()["runs"]["wf_0001"]["run"]["status"],
        "cancelled",
        "mismatched run must be cancelled at once"
    );

    // Case 2: version mismatch when resuming from note / active store.
    t3.seed_run("wf_resumed_v2", "inbox-triage", 2, "running", None);
    let j_resume = "01JWF000000000000000000042";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_resume,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    hq.preclaim_with_note(
        DOMAIN_ALPHA,
        j_resume,
        Some(r#"{"state":"running","step":"x","run_id":"wf_resumed_v2"}"#),
    );
    let r2 = RunnerGuard::spawn(&cfg, &state, &[], true);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_resume).state == JobState::Failed
    });
    let (code, _, _) = r2.wait_output();
    assert_eq!(code, 0);
    let j2 = hq.job(DOMAIN_ALPHA, j_resume);
    assert_eq!(j2.attempt, 1);
    assert_eq!(
        j2.error_code.as_deref(),
        Some("workflow.run.unknown_workflow")
    );
    assert!(
        j2.error_sentence.as_deref().unwrap_or("").contains("2"),
        "error sentence must name version 2: {:?}",
        j2.error_sentence
    );
    assert_eq!(
        t3.db()["runs"]["wf_resumed_v2"]["run"]["status"],
        "cancelled",
        "resumed mismatched run must be cancelled at once"
    );

    // Case 3: version mismatch on re-attach by key after T3 loses the original run_id.
    t3.write("run_version", "1");
    let j_reattach = "01JWF000000000000000000043";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_reattach,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    let r3 = RunnerGuard::spawn(&cfg, &state, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_reattach)
            .note
            .as_deref()
            .is_some_and(|n| n.contains("wf_0002"))
    });
    // Now delete wf_0002 so next `t3 show` gets RunNotFound and re-attaches by key under v3.
    t3.write("run_version", "3");
    t3.delete_run("wf_0002");
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_reattach).state == JobState::Failed
    });
    r3.send_sigterm();
    let (code, _, _) = r3.wait_output();
    assert_eq!(code, 0);
    let j3 = hq.job(DOMAIN_ALPHA, j_reattach);
    assert_eq!(j3.attempt, 1);
    assert_eq!(
        j3.error_code.as_deref(),
        Some("workflow.run.unknown_workflow")
    );
    assert!(
        j3.error_sentence.as_deref().unwrap_or("").contains("3"),
        "error sentence must name version 3: {:?}",
        j3.error_sentence
    );
    assert_eq!(
        t3.db()["runs"]["wf_0003"]["run"]["status"],
        "cancelled",
        "re-attached mismatched run must be cancelled at once"
    );
}

#[test]
fn foreign_run_id_in_note_or_active_store_is_neither_adopted_nor_cancelled() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let cfg = hq.dir.path().join("runner.toml");
    let state = hq.dir.path().join("state");
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
run_url_prefix = "/linked/t3/runner"
max_concurrent = 4
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 50
backoff_max_ms = 200
t3_timeout_ms = 5000

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = hq.token_path().display(),
        ),
    );

    // Seed a running workflow belonging to a DIFFERENT workflow name.
    t3.seed_run("wf_foreign", "other-workflow", 1, "running", None);

    // Case A: cancelled job whose note points to wf_foreign must NOT cancel wf_foreign.
    let j_cancel = "01JWF000000000000000000051";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_cancel,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    hq.preclaim_with_note(
        DOMAIN_ALPHA,
        j_cancel,
        Some(r#"{"state":"running","step":"x","run_id":"wf_foreign"}"#),
    );
    hq.request_cancel(DOMAIN_ALPHA, j_cancel);

    let r1 = RunnerGuard::spawn(&cfg, &state, &[], true);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_cancel).state == JobState::Cancelled
    });
    let (code, _, _) = r1.wait_output();
    assert_eq!(code, 0);
    assert_eq!(
        t3.db()["runs"]["wf_foreign"]["run"]["status"],
        "running",
        "foreign run must NOT be cancelled"
    );

    // Case B: active store pointing to wf_foreign for a live job must NOT adopt or cancel wf_foreign.
    let j_live = "01JWF000000000000000000052";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_live,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("workflows-active.json"),
        serde_json::to_vec(&json!({
            format!("alpha:{j_live}"): {
                "attempt_id": "att_stale",
                "run_id": "wf_foreign",
                "workflow": "inbox-triage",
                "version": "1"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    t3.touch("start_completed");

    let r2 = RunnerGuard::spawn(&cfg, &state, &[], true);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_live).state == JobState::Succeeded
    });
    let (code, _, _) = r2.wait_output();
    assert_eq!(code, 0);
    assert_eq!(
        t3.db()["runs"]["wf_foreign"]["run"]["status"],
        "running",
        "foreign run must remain untouched"
    );
    let jl = hq.job(DOMAIN_ALPHA, j_live);
    assert_ne!(
        jl.result.as_ref().unwrap()["run_id"],
        "wf_foreign",
        "must not adopt foreign run"
    );
    assert_eq!(jl.result.as_ref().unwrap()["run_id"], "wf_0001");
}

#[test]
fn cancel_after_hung_start_and_across_restart_cancels_orphaned_run() {
    let hq = WorkflowHq::new(&[DOMAIN_ALPHA]);
    let t3 = FakeT3::new(hq.dir.path());
    let cfg = hq.dir.path().join("runner.toml");
    let state1 = hq.dir.path().join("state-1");
    let state2 = hq.dir.path().join("state-2");
    write_config(
        &cfg,
        &format!(
            r#"
version = 1
url = "{url}"
t3 = "{t3}"
run_url_prefix = "/linked/t3/runner"
max_concurrent = 4
lease_ms = 10000
renew_interval_ms = 200
poll_interval_ms = 50
backoff_max_ms = 200
t3_timeout_ms = 600

[[domain]]
name = "alpha"
actor = "{actor}"
client = "{client}"
token_file = "{tok}"

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
            url = hq.standin.url().trim_end_matches('/'),
            t3 = t3.bin.display(),
            actor = TOOL_ALPHA,
            client = CLIENT_ALPHA,
            tok = hq.token_path().display(),
        ),
    );

    // Case 1: in-process hung `t3 workflow start` followed by cancel.
    t3.touch("hang_first_start");
    let j_hung = "01JWF000000000000000000061";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_hung,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    let r1 = RunnerGuard::spawn(&cfg, &state1, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        t3.dir.join("hung_started").exists()
    });
    // Cancel while `t3 workflow start` is hung (before run_id was ever returned/stored).
    hq.request_cancel(DOMAIN_ALPHA, j_hung);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_hung).state == JobState::Cancelled
    });
    r1.send_sigterm();
    let (code, _, _) = r1.wait_output();
    assert_eq!(code, 0);
    assert_eq!(
        t3.db()["runs"]["wf_0001"]["run"]["status"],
        "cancelled",
        "in-process cancel after hung start must attach by key and cancel run"
    );

    // Case 2: hung start, runner killed before storing run_id, job cancelled while down,
    // new runner starts with a fresh state dir (only job.note says "starting").
    t3.untouch("hung_started");
    t3.touch("hang_first_start");
    let j_restart = "01JWF000000000000000000062";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_restart,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    let r2 = RunnerGuard::spawn(&cfg, &state1, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        t3.dir.join("hung_started").exists()
    });
    // Kill r2 while start is hung (note on server is "starting", no run_id stored anywhere).
    r2.send_sigterm();
    let _ = r2.wait_output();
    assert_eq!(t3.db()["runs"]["wf_0002"]["run"]["status"], "running");
    assert!(
        hq.job(DOMAIN_ALPHA, j_restart)
            .note
            .as_deref()
            .is_some_and(|n| n.contains(r#""state":"starting""#)),
        "note should say starting: {:?}",
        hq.job(DOMAIN_ALPHA, j_restart).note
    );
    // Cancel job while runner is down, then start a brand-new runner with empty state2.
    hq.request_cancel(DOMAIN_ALPHA, j_restart);
    let r3 = RunnerGuard::spawn(&cfg, &state2, &[], true);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_restart).state == JobState::Cancelled
    });
    let (code, _, _) = r3.wait_output();
    assert_eq!(code, 0);
    assert_eq!(
        t3.db()["runs"]["wf_0002"]["run"]["status"],
        "cancelled",
        "restart cancel with note 'starting' must attach by key and cancel orphaned run"
    );

    // Case 3: job cancelled BEFORE any start was ever attempted must NEVER invoke `t3 workflow start`.
    let calls_before = t3.calls().len();
    let j_never = "01JWF000000000000000000063";
    hq.submit_workflow(
        DOMAIN_ALPHA,
        j_never,
        json!({"workflow": "inbox-triage", "version": "1", "input": {}}),
        json!([]),
    );
    hq.preclaim_with_note(DOMAIN_ALPHA, j_never, None);
    hq.request_cancel(DOMAIN_ALPHA, j_never);
    let r4 = RunnerGuard::spawn(&cfg, &state2, &[], true);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job(DOMAIN_ALPHA, j_never).state == JobState::Cancelled
    });
    let (code, _, _) = r4.wait_output();
    assert_eq!(code, 0);
    let calls_after = t3.calls();
    assert_eq!(
        calls_after.len(),
        calls_before,
        "cancel when no start was ever attempted must never call t3: {:?}",
        &calls_after[calls_before..]
    );
}
