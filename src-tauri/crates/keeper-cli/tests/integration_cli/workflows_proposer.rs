//! epic-workflows 5.5b (variant B): end-to-end process tests of `keeper-cli
//! workflows` with a proposal-only `[domain.proposer]` credential against a
//! stand-in keeper-hq enforcing every rule and refusal code of
//! `keeper-hq/server/src/accounts/proposer.ts` and checked against the real
//! schemas (`catalogue/modules/*.json`, `keeper-graph-protocol`,
//! `keeper-files-api`).

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::standin;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keeper_files_api::ids::drive_key;
use keeper_files_api::names::fold as name_fold;
use keeper_graph::protocol::file_ref;
use keeper_graph::protocol::proposal::{digest as proposal_digest, parse as parse_graph_proposal};
use keeper_graph::protocol::scope as graph_scope;
use keeper_graph::protocol::tag::normalise as normalise_tag;
use keeper_jobs_api::canonical;
use keeper_jobs_api::model::{Job, JobState};
use keeper_testkit::jobs::JobsServer;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use standin::{StandInServer, STANDIN_TOKEN};

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");

const DOMAIN_ALPHA: &str = "alpha";
const WORKFLOW_ACTOR: &str = "workflow-alpha";
const WORKFLOW_CLIENT: &str = "workflow-alpha.runner-1";
const PROPOSER_ACTOR: &str = "proposer-alpha";
const PROPOSER_CLIENT: &str = "proposer-alpha.runner-1";
const PROPOSER_TOKEN: &str = "standin-proposer-secret-token";
const REVIEWER_ALICE: &str = "alice";

// Fixed valid ULIDs for drives, folders, files, and graph nodes (public names only).
const ALPHA_ROOT: &str = "01J00000000000000000000001";
const INBOX_DIR: &str = "01J00000000000000000000002";
const ARCHIVE_DIR: &str = "01J00000000000000000000003";
const ARCHIVE_2026_DIR: &str = "01J00000000000000000000004";
const NOTE_A: &str = "01J00000000000000000000011";
const NOTE_B: &str = "01J00000000000000000000012";
const NOTE_C: &str = "01J00000000000000000000013";

const BETA_ROOT: &str = "01J00000000000000000000021";
const BETA_DIR: &str = "01J00000000000000000000022";
const BETA_FILE: &str = "01J00000000000000000000023";

const ALPHA_ROOT_NODE: &str = "01J00000000000000000000101";
const TOPIC_FINANCE_NODE: &str = "01J00000000000000000000102";
const TOPIC_INVOICES_NODE: &str = "01J00000000000000000000103";
const BETA_ROOT_NODE: &str = "01J00000000000000000000104";
const TOPIC_BETA_ONLY_NODE: &str = "01J00000000000000000000105";
const NOTE_B_RESOURCE_NODE: &str = "01J00000000000000000000106";
const VOCAB_NODE: &str = "01J00000000000000000000107";
const GUIDANCE_NODE: &str = "01J00000000000000000000108";

const PROPOSER_OPEN_LIMIT: &str = "hq.proposer.open_limit";

fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn catalogue_input_schema(op_id: &str) -> Value {
    let (module, _) = op_id
        .split_once('.')
        .unwrap_or_else(|| panic!("invalid operation id: {op_id}"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../catalogue/modules")
        .join(format!("{module}.json"));
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let snap: Value = serde_json::from_str(&text).expect("catalogue module JSON");
    snap["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|op| op["id"].as_str() == Some(op_id))
        .unwrap_or_else(|| panic!("operation {op_id} missing from {}", path.display()))["input"]
        .clone()
}

#[derive(Clone)]
struct MockEntry {
    id: String,
    drive: String,
    parent_id: String,
    name: String,
    kind: String,
    lifecycle: String,
    revision: String,
    mtime_ms: u64,
}

#[derive(Clone)]
struct MockNode {
    id: String,
    kind: String,
    title: String,
    properties: Value,
    lifecycle: String,
    revision: String,
}

#[derive(Clone)]
struct StoredProposal {
    id: String,
    proposal_id: String,
    revision: String,
    status: String,
    digest: String,
    change: Value,
    reviewers: Value,
    expires_at_ms: Option<i64>,
    proposer_actor: String,
    proposer_client: String,
    created_at_ms: u64,
}

struct ProposerState {
    domain_kind: String,
    allow_group: bool,
    grant_revoked: bool,
    max_open: usize,
    read_write_drives: BTreeSet<String>,
    reviewers: BTreeSet<String>,
    entries: BTreeMap<String, MockEntry>,
    nodes: BTreeMap<String, MockNode>,
    file_refs: BTreeMap<String, String>, // entry_id -> node_id
    open_contexts: BTreeSet<String>,
    file_proposals: BTreeMap<String, StoredProposal>,
    graph_proposals: BTreeMap<String, StoredProposal>,
    /// Idempotency bindings: `(descriptor, request_id) -> (digest, receipt_row)`.
    bindings: HashMap<(String, String), (String, Map<String, Value>)>,
    /// Total accepted proposals counter (used for crash/failure hooks).
    accepted_count: usize,
    /// Optional marker file written as soon as the 1st proposal lands, plus a
    /// delay on the 2nd proposal so the test can SIGKILL mid-batch.
    crash_hook: Option<(PathBuf, Duration)>,
    /// When true, drop the 2nd proposal request (return None -> transport error).
    drop_after_first: bool,
    /// Refusal/fence log.
    forbidden_attempts: Vec<String>,
    schema_errors: Vec<String>,
}

impl ProposerState {
    fn open_count(&self, now: u64) -> usize {
        let f = self
            .file_proposals
            .values()
            .filter(|p| {
                p.proposer_actor == PROPOSER_ACTOR
                    && p.status == "open"
                    && p.expires_at_ms.is_none_or(|e| e > now as i64)
            })
            .count();
        let g = self
            .graph_proposals
            .values()
            .filter(|p| {
                p.proposer_actor == PROPOSER_ACTOR
                    && p.status == "open"
                    && p.expires_at_ms.is_none_or(|e| e > now as i64)
            })
            .count();
        f + g
    }

    fn domain_admitted(&self) -> bool {
        match self.domain_kind.as_str() {
            "general" => false,
            "group" => self.allow_group,
            _ => true,
        }
    }
}

/// Stand-in keeper-hq enforcing BOTH story 5.1's `workflow` fence AND story
/// 5.5b's `proposer.ts` fence (every refusal code, open-proposal cap,
/// idempotency, schema checks against `catalogue/modules/*.json`).
struct ProposerHq {
    standin: Arc<StandInServer>,
    jobs: JobsServer,
    state: Arc<Mutex<ProposerState>>,
    clock_offset_ms: Arc<std::sync::atomic::AtomicI64>,
    dir: tempfile::TempDir,
    proposer_calls: Arc<AtomicUsize>,
    workflow_calls: Arc<AtomicUsize>,
    fail_next_graph: Arc<AtomicBool>,
}

impl ProposerHq {
    fn new(domain_kind: &str, allow_group: bool, max_open: usize) -> Self {
        let standin = Arc::new(StandInServer::start(&[(
            DOMAIN_ALPHA,
            domain_kind,
            &[REVIEWER_ALICE],
        )]));
        standin.take_sockets();
        standin.allow_token(PROPOSER_TOKEN);
        // Beta drive is outside the proposer's read roots -> server revokes its unit!
        standin.refuse_unit(
            DOMAIN_ALPHA,
            keeper_files::DRIVE_VARIABLE,
            &drive_key(DOMAIN_ALPHA, "beta"),
        );

        let jobs = JobsServer::new(DOMAIN_ALPHA);
        jobs.set_now(now_ms());

        let base_mtime = now_ms().saturating_sub(60_000);
        let mut entries = BTreeMap::new();
        for e in [
            MockEntry {
                id: ALPHA_ROOT.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: ALPHA_ROOT.to_owned(),
                name: "alpha".to_owned(),
                kind: "dir".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: INBOX_DIR.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: ALPHA_ROOT.to_owned(),
                name: "inbox".to_owned(),
                kind: "dir".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: ARCHIVE_DIR.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: ALPHA_ROOT.to_owned(),
                name: "archive".to_owned(),
                kind: "dir".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: ARCHIVE_2026_DIR.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: ARCHIVE_DIR.to_owned(),
                name: "2026".to_owned(),
                kind: "dir".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: NOTE_A.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: INBOX_DIR.to_owned(),
                name: "invoice-q4.md".to_owned(),
                kind: "file".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: NOTE_B.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: INBOX_DIR.to_owned(),
                name: "receipt-b.md".to_owned(),
                kind: "file".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: NOTE_C.to_owned(),
                drive: "alpha".to_owned(),
                parent_id: INBOX_DIR.to_owned(),
                name: "memo-c.md".to_owned(),
                kind: "file".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "2".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: BETA_ROOT.to_owned(),
                drive: "beta".to_owned(),
                parent_id: BETA_ROOT.to_owned(),
                name: "beta".to_owned(),
                kind: "dir".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: BETA_DIR.to_owned(),
                drive: "beta".to_owned(),
                parent_id: BETA_ROOT.to_owned(),
                name: "private".to_owned(),
                kind: "dir".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
            MockEntry {
                id: BETA_FILE.to_owned(),
                drive: "beta".to_owned(),
                parent_id: BETA_DIR.to_owned(),
                name: "secret.md".to_owned(),
                kind: "file".to_owned(),
                lifecycle: "live".to_owned(),
                revision: "1".to_owned(),
                mtime_ms: base_mtime,
            },
        ] {
            entries.insert(e.id.clone(), e);
        }

        let mut nodes = BTreeMap::new();
        for n in [
            MockNode {
                id: ALPHA_ROOT_NODE.to_owned(),
                kind: "Collection".to_owned(),
                title: "alpha".to_owned(),
                properties: json!({ "okf:directory": file_ref::text(DOMAIN_ALPHA, ALPHA_ROOT) }),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
            MockNode {
                id: TOPIC_FINANCE_NODE.to_owned(),
                kind: "Collection".to_owned(),
                title: "Finance".to_owned(),
                properties: json!({ "keeper:tag": "finance" }),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
            MockNode {
                id: TOPIC_INVOICES_NODE.to_owned(),
                kind: "Collection".to_owned(),
                title: "Invoices".to_owned(),
                properties: json!({ "keeper:tag": "invoices" }),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
            MockNode {
                id: BETA_ROOT_NODE.to_owned(),
                kind: "Collection".to_owned(),
                title: "beta".to_owned(),
                properties: json!({ "okf:directory": file_ref::text(DOMAIN_ALPHA, BETA_ROOT) }),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
            MockNode {
                id: TOPIC_BETA_ONLY_NODE.to_owned(),
                kind: "Collection".to_owned(),
                title: "Beta Only".to_owned(),
                properties: json!({ "keeper:tag": "beta-secret-topic" }),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
            MockNode {
                id: NOTE_B_RESOURCE_NODE.to_owned(),
                kind: "Resource".to_owned(),
                title: "receipt-b.md".to_owned(),
                properties: json!({
                    "$locator": {
                        "kind": "internal",
                        "management": "managed",
                        "locator": file_ref::text(DOMAIN_ALPHA, NOTE_B),
                        "selector": null,
                        "version": null,
                        "format": null
                    }
                }),
                lifecycle: "active".to_owned(),
                revision: "3".to_owned(),
            },
            MockNode {
                id: VOCAB_NODE.to_owned(),
                kind: "Vocabulary".to_owned(),
                title: "Vocabulary".to_owned(),
                properties: json!({}),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
            MockNode {
                id: GUIDANCE_NODE.to_owned(),
                kind: "Guidance".to_owned(),
                title: "Guidance".to_owned(),
                properties: json!({}),
                lifecycle: "active".to_owned(),
                revision: "1".to_owned(),
            },
        ] {
            nodes.insert(n.id.clone(), n);
        }

        let mut file_refs = BTreeMap::new();
        file_refs.insert(ALPHA_ROOT.to_owned(), ALPHA_ROOT_NODE.to_owned());
        file_refs.insert(BETA_ROOT.to_owned(), BETA_ROOT_NODE.to_owned());
        file_refs.insert(NOTE_B.to_owned(), NOTE_B_RESOURCE_NODE.to_owned());

        let state = Arc::new(Mutex::new(ProposerState {
            domain_kind: domain_kind.to_owned(),
            allow_group,
            grant_revoked: false,
            max_open,
            read_write_drives: BTreeSet::from(["alpha".to_owned()]),
            reviewers: BTreeSet::from([REVIEWER_ALICE.to_owned()]),
            entries,
            nodes,
            file_refs,
            open_contexts: BTreeSet::new(),
            file_proposals: BTreeMap::new(),
            graph_proposals: BTreeMap::new(),
            bindings: HashMap::new(),
            accepted_count: 0,
            crash_hook: None,
            drop_after_first: false,
            forbidden_attempts: Vec::new(),
            schema_errors: Vec::new(),
        }));

        let dir = tempfile::tempdir().unwrap();
        let wf_tok = dir.path().join("workflow.token");
        std::fs::write(&wf_tok, format!("{STANDIN_TOKEN}\n")).unwrap();
        std::fs::set_permissions(&wf_tok, std::fs::Permissions::from_mode(0o600)).unwrap();

        let prop_tok = dir.path().join("proposer.token");
        std::fs::write(&prop_tok, format!("{PROPOSER_TOKEN}\n")).unwrap();
        std::fs::set_permissions(&prop_tok, std::fs::Permissions::from_mode(0o600)).unwrap();

        let hq = Self {
            standin,
            jobs,
            state,
            clock_offset_ms: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            dir,
            proposer_calls: Arc::new(AtomicUsize::new(0)),
            workflow_calls: Arc::new(AtomicUsize::new(0)),
            fail_next_graph: Arc::new(AtomicBool::new(false)),
        };
        hq.publish_initial_rows();
        hq.serve();
        hq
    }

    fn workflow_token_path(&self) -> PathBuf {
        self.dir.path().join("workflow.token")
    }

    fn proposer_token_path(&self) -> PathBuf {
        self.dir.path().join("proposer.token")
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
        self.jobs.set_now(self.current_ms());
    }

    fn publish_initial_rows(&self) {
        let state = self.state.lock().unwrap();
        // files_head
        let head = json!({
            "id": DOMAIN_ALPHA,
            "domain": DOMAIN_ALPHA,
            "seq": "1",
            "event_id": "01JEVT00000000000000000001",
            "digest": "00",
            "drives": [
                {"name": "alpha", "root_id": ALPHA_ROOT},
                {"name": "beta", "root_id": BETA_ROOT}
            ],
            "author_actor": "server",
            "author_client": "server"
        });
        self.standin
            .put_row(DOMAIN_ALPHA, "files_head", head.as_object().unwrap());

        for entry in state.entries.values() {
            put_entry_row(&self.standin, DOMAIN_ALPHA, entry);
        }

        for node in state.nodes.values() {
            let row = json!({
                "id": node.id,
                "graph": DOMAIN_ALPHA,
                "kind": node.kind,
                "title": node.title,
                "description": null,
                "description_source_id": null,
                "properties": node.properties,
                "lifecycle": node.lifecycle,
                "merged_into_id": null,
                "revision": node.revision,
                "lifecycle_revision": "1",
                "created_event_id": "01JEVT00000000000000000001",
                "updated_event_id": "01JEVT00000000000000000001",
                "author_actor": "server",
                "author_client": "server"
            });
            self.standin
                .put_row(DOMAIN_ALPHA, "kg_nodes", row.as_object().unwrap());
        }

        // contains edges: ALPHA_ROOT_NODE -> TOPIC_FINANCE_NODE, TOPIC_INVOICES_NODE;
        //                 BETA_ROOT_NODE  -> TOPIC_BETA_ONLY_NODE
        for (eid, from, to) in [
            (
                "01JEDG00000000000000000001",
                ALPHA_ROOT_NODE,
                TOPIC_FINANCE_NODE,
            ),
            (
                "01JEDG00000000000000000002",
                ALPHA_ROOT_NODE,
                TOPIC_INVOICES_NODE,
            ),
            (
                "01JEDG00000000000000000003",
                BETA_ROOT_NODE,
                TOPIC_BETA_ONLY_NODE,
            ),
        ] {
            let edge = json!({
                "id": eid,
                "graph": DOMAIN_ALPHA,
                "from_id": from,
                "to_id": to,
                "type": "contains",
                "properties": {},
                "lifecycle": "active",
                "revision": "1",
                "created_event_id": "01JEVT00000000000000000001",
                "updated_event_id": "01JEVT00000000000000000001",
                "author_actor": "server",
                "author_client": "server"
            });
            self.standin
                .put_row(DOMAIN_ALPHA, "kg_edges", edge.as_object().unwrap());
        }

        // Pre-existing tag "finance" on NOTE_B_RESOURCE_NODE so tests verify
        // existing tags are not re-proposed while new ones are!
        let tag_row = json!({
            "id": "01JTAG00000000000000000001",
            "graph": DOMAIN_ALPHA,
            "text": "finance",
            "label": null,
            "revision": "1",
            "created_event_id": "01JEVT00000000000000000001",
            "updated_event_id": "01JEVT00000000000000000001",
            "author_actor": "server",
            "author_client": "server"
        });
        self.standin
            .put_row(DOMAIN_ALPHA, "kg_tags", tag_row.as_object().unwrap());
        let nt_row = json!({
            "id": "01JNTA00000000000000000001",
            "graph": DOMAIN_ALPHA,
            "node_id": NOTE_B_RESOURCE_NODE,
            "tag_id": "01JTAG00000000000000000001",
            "created_event_id": "01JEVT00000000000000000001",
            "author_actor": "server",
            "author_client": "server"
        });
        self.standin
            .put_row(DOMAIN_ALPHA, "kg_node_tags", nt_row.as_object().unwrap());

        for (entry_id, node_id) in &state.file_refs {
            let kind = state.nodes[node_id].kind.clone();
            let fref = json!({
                "entry_id": entry_id,
                "graph": DOMAIN_ALPHA,
                "node_id": node_id,
                "node_kind": kind,
            });
            self.standin
                .put_row(DOMAIN_ALPHA, "kg_file_refs", fref.as_object().unwrap());
        }
        drop(state);
        publish_jobs(&self.standin, DOMAIN_ALPHA, &self.jobs);
    }

    fn update_entry_revision(&self, entry_id: &str, new_rev: &str) {
        let mut st = self.state.lock().unwrap();
        let entry = st.entries.get_mut(entry_id).unwrap();
        entry.revision = new_rev.to_owned();
        entry.mtime_ms = now_ms() + 10_000;
        let cloned = entry.clone();
        drop(st);
        put_entry_row(&self.standin, DOMAIN_ALPHA, &cloned);
    }

    fn reject_all_open_proposals(&self) {
        let mut st = self.state.lock().unwrap();
        for p in st.file_proposals.values_mut() {
            if p.status == "open" {
                p.status = "rejected".to_owned();
            }
        }
        for p in st.graph_proposals.values_mut() {
            if p.status == "open" {
                p.status = "rejected".to_owned();
            }
        }
        let fps: Vec<_> = st.file_proposals.values().cloned().collect();
        let gps: Vec<_> = st.graph_proposals.values().cloned().collect();
        drop(st);
        for p in &fps {
            put_files_proposal_row(&self.standin, DOMAIN_ALPHA, p);
        }
        for p in &gps {
            put_graph_proposal_row(&self.standin, DOMAIN_ALPHA, p);
        }
    }

    fn serve(&self) {
        let standin = Arc::downgrade(&self.standin);
        let jobs = self.jobs.clone();
        let state = Arc::clone(&self.state);
        let offset = Arc::clone(&self.clock_offset_ms);
        let proposer_calls = Arc::clone(&self.proposer_calls);
        let workflow_calls = Arc::clone(&self.workflow_calls);
        let fail_next_graph = Arc::clone(&self.fail_next_graph);
        let graph_propose_validator =
            Arc::new(jsonschema::validator_for(&catalogue_input_schema("graph.propose")).unwrap());

        self.standin.handle_with_token(move |db, token, request| {
            let standin = standin.upgrade()?;
            let word = |k: &str| request[k].as_str().unwrap_or_default().to_owned();
            let (operation, id, client) =
                (word("operationId"), word("requestId"), word("clientId"));
            let kind = word("kind");
            let params = &request["params"];

            let server_now = || {
                let off = offset.load(Ordering::SeqCst);
                let now = now_ms();
                if off >= 0 {
                    now.saturating_add(off.unsigned_abs())
                } else {
                    now.saturating_sub(off.unsigned_abs())
                }
            };

            let cmd_reply = |refused: Option<String>| {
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

            let query_rows = |rows: Value| {
                json!({
                    "revision": 1,
                    "kind": "query",
                    "operationId": operation,
                    "rows": rows,
                    "maxCommitSeq": 1,
                })
            };

            let query_refused = |code: &str| {
                json!({
                    "revision": 1,
                    "kind": "error",
                    "code": "operation.forbidden",
                    "message": code,
                    "retryable": false,
                })
            };

            // 1. Workflow tool credential (`STANDIN_TOKEN`): jobs.* ONLY.
            if token == STANDIN_TOKEN {
                workflow_calls.fetch_add(1, Ordering::SeqCst);
                let answer = match operation.as_str() {
                    "jobs.declare_capability" => {
                        jobs.set_now(server_now());
                        let res = jobs.command(
                            WORKFLOW_ACTOR,
                            &client,
                            &operation,
                            params["payload"].clone(),
                        );
                        cmd_reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                    }
                    "jobs.claim" | "jobs.renew" | "jobs.progress" | "jobs.complete"
                    | "jobs.fail" | "jobs.release" => {
                        jobs.set_now(server_now());
                        let res = jobs.command(
                            WORKFLOW_ACTOR,
                            &client,
                            &operation,
                            params["payload"].clone(),
                        );
                        cmd_reply(res.err().map(|r| format!("hq.job.{}", r.code())))
                    }
                    other => {
                        state
                            .lock()
                            .unwrap()
                            .forbidden_attempts
                            .push(format!("workflow:{other}"));
                        if kind == "query" {
                            query_refused("forbidden")
                        } else {
                            cmd_reply(Some("forbidden".to_owned()))
                        }
                    }
                };
                publish_jobs(&standin, db, &jobs);
                return Some(answer);
            }

            // 2. Proposer tool credential (`PROPOSER_TOKEN`): proposer.ts fence ONLY!
            if token == PROPOSER_TOKEN {
                proposer_calls.fetch_add(1, Ordering::SeqCst);
                let now = server_now();

                match operation.as_str() {
                    "hq.tool.open_run" => {
                        let mut st = state.lock().unwrap();
                        if st.grant_revoked || !st.domain_admitted() {
                            return Some(query_refused("forbidden"));
                        }
                        let ctx = ulid::Ulid::new().to_string();
                        st.open_contexts.insert(ctx.clone());
                        return Some(query_rows(json!([{
                            "context": ctx,
                            "session": ulid::Ulid::new().to_string(),
                            "permitted": [db],
                            "sources": [],
                            "expires_at_ms": now + 3_600_000,
                            "authority": { "epoch": "1", "digest": "0".repeat(64) },
                            "followed_folders": [],
                        }])));
                    }
                    "graph.admit_read" => {
                        let st = state.lock().unwrap();
                        if st.grant_revoked || !st.domain_admitted() {
                            return Some(query_refused("context_revoked"));
                        }
                        let ctx = params["context"].as_str().unwrap_or_default();
                        let target_dom = params["domain"].as_str().unwrap_or_default();
                        if !st.open_contexts.contains(ctx) {
                            return Some(query_refused("context_invalid"));
                        }
                        if target_dom != db {
                            return Some(query_refused("forbidden"));
                        }
                        return Some(query_rows(json!([{
                            "context": ctx,
                            "permitted": [db],
                            "sources": [db],
                            "expires_at_ms": now + 3_600_000,
                            "authority": { "epoch": "1", "digest": "0".repeat(64) },
                        }])));
                    }
                    "graph.outcome" => {
                        let st = state.lock().unwrap();
                        if st.grant_revoked {
                            return Some(query_refused("forbidden"));
                        }
                        let req_id = params["request_id"].as_str().unwrap_or_default();
                        if let Some((_, receipt)) = st
                            .bindings
                            .get(&("graph.propose".to_owned(), req_id.to_owned()))
                        {
                            return Some(query_rows(json!([Value::Object(receipt.clone())])));
                        }
                        return Some(query_rows(json!([])));
                    }
                    "files.propose" => {
                        let (hook_delay, drop_now) = {
                            let st = state.lock().unwrap();
                            let delay = if st.accepted_count >= 1 {
                                st.crash_hook.as_ref().map(|(_, d)| *d)
                            } else {
                                None
                            };
                            (delay, st.drop_after_first && st.accepted_count >= 1)
                        };
                        if let Some(delay) = hook_delay {
                            std::thread::sleep(delay);
                        }
                        if drop_now {
                            return None;
                        }
                        let answer = handle_files_propose(&standin, db, &state, params, now);
                        return Some(answer);
                    }
                    "graph.propose" => {
                        if fail_next_graph.swap(false, Ordering::SeqCst) {
                            return None;
                        }
                        let (hook_delay, drop_now) = {
                            let st = state.lock().unwrap();
                            let delay = if st.accepted_count >= 1 {
                                st.crash_hook.as_ref().map(|(_, d)| *d)
                            } else {
                                None
                            };
                            (delay, st.drop_after_first && st.accepted_count >= 1)
                        };
                        if let Some(delay) = hook_delay {
                            std::thread::sleep(delay);
                        }
                        if drop_now {
                            return None;
                        }
                        let answer = handle_graph_propose(
                            &standin,
                            db,
                            &state,
                            params,
                            now,
                            &graph_propose_validator,
                        );
                        return Some(answer);
                    }
                    other => {
                        state
                            .lock()
                            .unwrap()
                            .forbidden_attempts
                            .push(format!("proposer:{other}"));
                        return Some(if kind == "query" {
                            query_refused("forbidden")
                        } else {
                            cmd_reply(Some("forbidden".to_owned()))
                        });
                    }
                }
            }

            None
        });
    }

    fn submit_workflow(&self, job_id: &str, params: Value) {
        self.jobs.set_now(self.current_ms());
        let payload = json!({
            "job_id": job_id,
            "kind": "workflow.run",
            "input": { "refs": [], "params": params },
            "runs_on": "node:workflow",
            "max_attempts": 3,
        });
        self.jobs
            .command("editor", "editor.laptop", "jobs.submit", payload)
            .unwrap();
        publish_jobs(&self.standin, DOMAIN_ALPHA, &self.jobs);
    }

    fn request_cancel(&self, job_id: &str) {
        self.jobs.set_now(self.current_ms());
        let rev = self.jobs.job(job_id).unwrap().revision;
        self.jobs
            .command(
                "editor",
                "editor.laptop",
                "jobs.cancel",
                json!({ "job_id": job_id, "expected_revision": rev }),
            )
            .unwrap();
        publish_jobs(&self.standin, DOMAIN_ALPHA, &self.jobs);
    }

    fn job(&self, job_id: &str) -> Job {
        self.jobs.job(job_id).unwrap()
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

fn handle_files_propose(
    standin: &StandInServer,
    db: &str,
    state: &Arc<Mutex<ProposerState>>,
    params: &Value,
    now: u64,
) -> Value {
    let request_id = params["request_id"].as_str().unwrap_or_default().to_owned();
    let cscope = keeper_files::client_scope(PROPOSER_ACTOR, PROPOSER_CLIENT);
    let receipt_key = format!("files.propose/{request_id}/{cscope}");
    let digest = sha256_hex(&canonical(params).unwrap());

    let reply_applied = || {
        json!({
            "revision": 1,
            "kind": "command",
            "operationId": "files.propose",
            "requestId": request_id,
            "status": "applied",
            "commitSeq": 1,
            "results": [],
        })
    };

    let mut st = state.lock().unwrap();
    if let Some((prev_digest, prev_receipt)) = st
        .bindings
        .get(&("files.propose".to_owned(), request_id.clone()))
    {
        if *prev_digest == digest {
            let row = prev_receipt.clone();
            drop(st);
            standin.put_row(db, "files_receipts", &row);
            return reply_applied();
        }
        let rec = files_receipt_row(
            &receipt_key,
            &cscope,
            &request_id,
            &digest,
            "rejected",
            Some("idempotency_mismatch"),
            json!({}),
            now,
        );
        drop(st);
        standin.put_row(db, "files_receipts", &rec);
        return reply_applied();
    }

    let reject = |code: &str, detail: Value, st: &mut ProposerState| -> Value {
        let rec = files_receipt_row(
            &receipt_key,
            &cscope,
            &request_id,
            &digest,
            "rejected",
            Some(code),
            detail,
            now,
        );
        st.bindings.insert(
            ("files.propose".to_owned(), request_id.clone()),
            (digest.clone(), rec.clone()),
        );
        standin.put_row(db, "files_receipts", &rec);
        reply_applied()
    };

    // Exact proposer.ts checks:
    if st.grant_revoked || !st.domain_admitted() {
        return reject("forbidden", json!({}), &mut st);
    }
    if !params["context_id"].is_null() || !params["job"].is_null() {
        return reject("reserved_field", json!({}), &mut st);
    }
    let payload = &params["payload"];
    let Some(proposal_id) = payload["proposal_id"].as_str() else {
        return reject("invalid_change", json!({}), &mut st);
    };
    if !payload["base_revision"].is_null() {
        return reject("invalid_change", json!({}), &mut st);
    }
    let Some(reviewers) = payload["reviewers"].as_array() else {
        return reject("invalid_change", json!({}), &mut st);
    };
    if reviewers.is_empty() || reviewers.len() > 16 {
        return reject("invalid_change", json!({}), &mut st);
    }
    let mut prev_rev: Option<&str> = None;
    for r in reviewers {
        let Some(id) = r.as_str() else {
            return reject("invalid_change", json!({}), &mut st);
        };
        if prev_rev.is_some_and(|p| p >= id) || !st.reviewers.contains(id) {
            return reject("invalid_change", json!({}), &mut st);
        }
        prev_rev = Some(id);
    }

    let Some(ops) = payload["change"]["operations"].as_array() else {
        return reject("invalid_change", json!({}), &mut st);
    };
    if ops.is_empty() {
        return reject("files.proposer_forbidden", json!({}), &mut st);
    }
    for op in ops {
        if op["op"].as_str() != Some("move") {
            return reject("files.proposer_forbidden", json!({}), &mut st);
        }
        let Some(eid) = op["id"].as_str() else {
            return reject("invalid_change", json!({}), &mut st);
        };
        let Some(pid) = op["parent_id"].as_str() else {
            return reject("invalid_change", json!({}), &mut st);
        };
        let Some(name) = op["name"].as_str() else {
            return reject("invalid_change", json!({}), &mut st);
        };
        let Some(exp_rev) = op["expected_revision"].as_str() else {
            return reject("invalid_change", json!({}), &mut st);
        };
        let (Some(before), Some(parent)) = (st.entries.get(eid), st.entries.get(pid)) else {
            return reject("forbidden", json!({}), &mut st);
        };
        if !st.read_write_drives.contains(&before.drive)
            || !st.read_write_drives.contains(&parent.drive)
        {
            return reject("outside_roots", json!({}), &mut st);
        }
        if before.lifecycle != "live"
            || parent.lifecycle != "live"
            || parent.kind != "dir"
            || before.drive != parent.drive
        {
            return reject("files.proposer_forbidden", json!({}), &mut st);
        }
        if before.revision != exp_rev {
            let rec = files_receipt_row(
                &receipt_key,
                &cscope,
                &request_id,
                &digest,
                "conflict",
                Some("conflict"),
                json!({}),
                now,
            );
            standin.put_row(db, "files_receipts", &rec);
            return reply_applied();
        }
        let folded = name_fold(name);
        if st.entries.values().any(|e| {
            e.drive == parent.drive
                && e.parent_id == parent.id
                && e.id != parent.id
                && e.lifecycle == "live"
                && name_fold(&e.name) == folded
        }) {
            return reject("name_taken", json!({}), &mut st);
        }
    }

    if st
        .file_proposals
        .values()
        .any(|p| p.proposal_id == proposal_id)
    {
        return reject("invalid_change", json!({}), &mut st);
    }

    let open = st.open_count(now);
    if open >= st.max_open {
        return reject(
            PROPOSER_OPEN_LIMIT,
            json!({ "limit": st.max_open, "open": open }),
            &mut st,
        );
    }

    let prop_digest = sha256_hex(&canonical(payload).unwrap());
    let stored = StoredProposal {
        id: format!("{proposal_id}/1"),
        proposal_id: proposal_id.to_owned(),
        revision: "1".to_owned(),
        status: "open".to_owned(),
        digest: prop_digest.clone(),
        change: payload["change"].clone(),
        reviewers: payload["reviewers"].clone(),
        expires_at_ms: payload["expires_at_ms"].as_i64(),
        proposer_actor: PROPOSER_ACTOR.to_owned(),
        proposer_client: PROPOSER_CLIENT.to_owned(),
        created_at_ms: now,
    };
    st.file_proposals.insert(stored.id.clone(), stored.clone());
    st.accepted_count += 1;
    let crash_marker = if st.accepted_count == 1 {
        st.crash_hook.as_ref().map(|(p, _)| p.clone())
    } else {
        None
    };

    let detail = json!({
        "proposal_id": proposal_id,
        "proposal_revision": "1",
        "proposal_digest": prop_digest,
    });
    let rec = files_receipt_row(
        &receipt_key,
        &cscope,
        &request_id,
        &digest,
        "proposed",
        None,
        detail,
        now,
    );
    st.bindings.insert(
        ("files.propose".to_owned(), request_id.clone()),
        (digest, rec.clone()),
    );
    drop(st);

    put_files_proposal_row(standin, db, &stored);
    standin.put_row(db, "files_receipts", &rec);
    if let Some(marker) = crash_marker {
        let _ = std::fs::write(marker, b"1");
    }
    reply_applied()
}

fn handle_graph_propose(
    standin: &StandInServer,
    db: &str,
    state: &Arc<Mutex<ProposerState>>,
    params: &Value,
    now: u64,
    validator: &jsonschema::Validator,
) -> Value {
    let request_id = params["request_id"].as_str().unwrap_or_default().to_owned();
    let cscope = graph_scope::client_scope(PROPOSER_ACTOR, PROPOSER_CLIENT);
    let receipt_key = graph_scope::receipt_id("graph.propose", &request_id, &cscope);
    let digest = sha256_hex(
        &canonical(&json!({
            "version": params["version"],
            "descriptor": "graph.propose",
            "context_id": params["context_id"],
            "payload": params["payload"],
        }))
        .unwrap(),
    );

    let reply_applied = || {
        json!({
            "revision": 1,
            "kind": "command",
            "operationId": "graph.propose",
            "requestId": request_id,
            "status": "applied",
            "commitSeq": 1,
            "results": [],
        })
    };

    let mut st = state.lock().unwrap();

    // Check against real catalogue/modules/graph.json JSON Schema for `graph.propose`!
    let mut schema_checked = params["payload"].clone();
    if let Some(obj) = schema_checked.as_object_mut() {
        obj.insert(
            "target".to_owned(),
            json!({ "server": "http://127.0.0.1", "domain": db }),
        );
    }
    if let Err(err) = validator.validate(&schema_checked) {
        st.schema_errors
            .push(format!("graph.propose schema mismatch: {err}"));
    }

    if let Some((prev_digest, prev_receipt)) = st
        .bindings
        .get(&("graph.propose".to_owned(), request_id.clone()))
    {
        if *prev_digest == digest {
            let row = prev_receipt.clone();
            drop(st);
            standin.put_row(db, "kg_receipts", &row);
            return reply_applied();
        }
        let rec = graph_receipt_row(
            &receipt_key,
            &cscope,
            &request_id,
            &digest,
            "rejected",
            Some("idempotency_mismatch"),
            json!({}),
            now,
        );
        drop(st);
        standin.put_row(db, "kg_receipts", &rec);
        return reply_applied();
    }

    let reject = |code: &str, detail: Value, st: &mut ProposerState| -> Value {
        let rec = graph_receipt_row(
            &receipt_key,
            &cscope,
            &request_id,
            &digest,
            "rejected",
            Some(code),
            detail,
            now,
        );
        st.bindings.insert(
            ("graph.propose".to_owned(), request_id.clone()),
            (digest.clone(), rec.clone()),
        );
        standin.put_row(db, "kg_receipts", &rec);
        reply_applied()
    };

    if st.grant_revoked || !st.domain_admitted() {
        return reject("forbidden", json!({}), &mut st);
    }
    let ctx = params["context_id"].as_str().unwrap_or_default();
    if !st.open_contexts.contains(ctx) {
        return reject("context_revoked", json!({}), &mut st);
    }

    let payload = &params["payload"];
    let Ok(parsed) = parse_graph_proposal(payload, normalise_tag) else {
        return reject("invalid_change", json!({}), &mut st);
    };
    if parsed.base_revision.is_some() {
        return reject("invalid_change", json!({}), &mut st);
    }
    if !parsed.reviewers.iter().all(|r| st.reviewers.contains(r)) {
        return reject("invalid_change", json!({}), &mut st);
    }

    // Exact proposer.ts `proposerGraphChangeAllowed` checks:
    let ops = payload["change"]["ops"].as_array().unwrap();
    if ops.is_empty() {
        return reject("kg.proposer_forbidden", json!({}), &mut st);
    }
    let mut created: Option<(String, String)> = None;
    let mut tag_nodes: Vec<String> = Vec::new();
    for op in ops {
        match op["op"].as_str() {
            Some("create_node") => {
                if created.is_some()
                    || op["kind"].as_str() != Some("Resource")
                    || !op["description"].is_null()
                {
                    return reject("kg.proposer_forbidden", json!({}), &mut st);
                }
                let Some(props) = op["properties"].as_object() else {
                    return reject("kg.proposer_forbidden", json!({}), &mut st);
                };
                if props.len() != 1 || !props.contains_key("$locator") {
                    return reject("kg.proposer_forbidden", json!({}), &mut st);
                }
                let Some(target) = file_ref::named(op.as_object().unwrap()) else {
                    return reject("kg.proposer_forbidden", json!({}), &mut st);
                };
                if target.domain != db {
                    return reject("kg.proposer_forbidden", json!({}), &mut st);
                }
                created = Some((op["id"].as_str().unwrap().to_owned(), target.entry_id));
            }
            Some("add_tag") => {
                tag_nodes.push(op["node_id"].as_str().unwrap().to_owned());
            }
            _ => return reject("kg.proposer_forbidden", json!({}), &mut st),
        }
    }
    if tag_nodes.is_empty() {
        return reject("kg.proposer_forbidden", json!({}), &mut st);
    }
    if let Some((new_node_id, entry_id)) = &created {
        if tag_nodes.iter().any(|nid| nid != new_node_id) {
            return reject("kg.proposer_forbidden", json!({}), &mut st);
        }
        let Some(entry) = st.entries.get(entry_id) else {
            return reject("forbidden", json!({}), &mut st);
        };
        if entry.kind != "file"
            || entry.lifecycle != "live"
            || !st.read_write_drives.contains(&entry.drive)
        {
            return reject("forbidden", json!({}), &mut st);
        }
        if st.file_refs.contains_key(entry_id) {
            return reject("forbidden", json!({}), &mut st);
        }
    } else {
        for nid in &tag_nodes {
            let Some(node) = st.nodes.get(nid) else {
                return reject("forbidden", json!({}), &mut st);
            };
            if node.lifecycle != "active" || matches!(node.kind.as_str(), "Vocabulary" | "Guidance")
            {
                return reject("kg.proposer_forbidden", json!({}), &mut st);
            }
            let obj = json!({ "kind": node.kind, "properties": node.properties });
            if let Some(target) = file_ref::named(obj.as_object().unwrap()) {
                if target.domain != db {
                    return reject("forbidden", json!({}), &mut st);
                }
                let ok_drive = st
                    .entries
                    .get(&target.entry_id)
                    .is_some_and(|e| st.read_write_drives.contains(&e.drive));
                if !ok_drive {
                    return reject("outside_roots", json!({}), &mut st);
                }
            }
        }
    }

    if st
        .graph_proposals
        .values()
        .any(|p| p.proposal_id == parsed.proposal_id)
    {
        return reject("invalid_change", json!({}), &mut st);
    }

    let open = st.open_count(now);
    if open >= st.max_open {
        return reject(
            PROPOSER_OPEN_LIMIT,
            json!({ "limit": st.max_open, "open": open }),
            &mut st,
        );
    }

    let prop_digest = proposal_digest(db, &parsed).unwrap();
    let stored = StoredProposal {
        id: format!("{}/1", parsed.proposal_id),
        proposal_id: parsed.proposal_id.clone(),
        revision: "1".to_owned(),
        status: "open".to_owned(),
        digest: prop_digest.clone(),
        change: payload["change"].clone(),
        reviewers: payload["reviewers"].clone(),
        expires_at_ms: parsed.expires_at_ms.map(|v| v as i64),
        proposer_actor: PROPOSER_ACTOR.to_owned(),
        proposer_client: PROPOSER_CLIENT.to_owned(),
        created_at_ms: now,
    };
    st.graph_proposals.insert(stored.id.clone(), stored.clone());
    st.accepted_count += 1;

    let detail = json!({
        "proposal_id": parsed.proposal_id,
        "proposal_revision": "1",
        "proposal_digest": prop_digest,
    });
    let rec = graph_receipt_row(
        &receipt_key,
        &cscope,
        &request_id,
        &digest,
        "proposed",
        None,
        detail,
        now,
    );
    st.bindings.insert(
        ("graph.propose".to_owned(), request_id.clone()),
        (digest, rec.clone()),
    );
    drop(st);

    put_graph_proposal_row(standin, db, &stored);
    standin.put_row(db, "kg_receipts", &rec);
    reply_applied()
}

fn put_entry_row(standin: &StandInServer, db: &str, e: &MockEntry) {
    let row = json!({
        "id": e.id,
        "domain": db,
        "drive_key": drive_key(db, &e.drive),
        "parent_id": e.parent_id,
        "name": e.name,
        "name_fold": name_fold(&e.name),
        "kind": e.kind,
        "content_id": if e.kind == "file" { Some("sha256:0000000000000000000000000000000000000000000000000000000000000000") } else { None },
        "size": if e.kind == "file" { Some(42) } else { None },
        "media_type": if e.kind == "file" { Some("text/markdown") } else { None },
        "mtime_ms": e.mtime_ms,
        "mode": "0644",
        "revision": e.revision,
        "lifecycle": e.lifecycle,
        "created_event_id": "01JEVT00000000000000000001",
        "updated_event_id": "01JEVT00000000000000000001",
        "updated_seq": "1",
        "author_actor": "server",
        "author_client": "server",
    });
    standin.put_row(db, "files_entries", row.as_object().unwrap());
}

fn put_files_proposal_row(standin: &StandInServer, db: &str, p: &StoredProposal) {
    let row = json!({
        "id": p.id,
        "domain": db,
        "proposal_id": p.proposal_id,
        "revision": p.revision,
        "status": p.status,
        "reason": null,
        "digest": p.digest,
        "change": p.change,
        "reviewers": p.reviewers,
        "expires_at_ms": p.expires_at_ms,
        "proposer_actor": p.proposer_actor,
        "proposer_client": p.proposer_client,
        "proposer_context": null,
        "origin_actor": null,
        "origin_chain": null,
        "source_labels": [],
        "created_at_ms": p.created_at_ms,
        "decided_at_ms": null,
        "decided_by": null,
        "decided_event_id": null,
        "change_set_id": null,
        "job_id": null,
        "job_ordinal": null,
        "job_attempt_id": null,
        "author_actor": p.proposer_actor,
        "author_client": p.proposer_client,
    });
    standin.put_row(db, "files_proposals", row.as_object().unwrap());
}

fn put_graph_proposal_row(standin: &StandInServer, db: &str, p: &StoredProposal) {
    let row = json!({
        "id": p.id,
        "graph": db,
        "proposal_id": p.proposal_id,
        "revision": p.revision,
        "status": p.status,
        "reason": null,
        "digest": p.digest,
        "change": p.change,
        "reviewers": p.reviewers,
        "expires_at_ms": p.expires_at_ms,
        "proposer_actor": p.proposer_actor,
        "proposer_client": p.proposer_client,
        "proposer_context": null,
        "origin_actor": null,
        "origin_chain": null,
        "source_labels": [],
        "created_at_ms": p.created_at_ms,
        "decided_at_ms": null,
        "decided_by": null,
        "decided_event_id": null,
        "author_actor": p.proposer_actor,
        "author_client": p.proposer_client,
    });
    standin.put_row(db, "kg_proposals", row.as_object().unwrap());
}

#[allow(clippy::too_many_arguments)]
fn files_receipt_row(
    id: &str,
    client_scope: &str,
    request_id: &str,
    request_digest: &str,
    outcome: &str,
    reason: Option<&str>,
    detail: Value,
    recorded_at_ms: u64,
) -> Map<String, Value> {
    json!({
        "id": id,
        "client_scope": client_scope,
        "descriptor": "files.propose",
        "request_id": request_id,
        "request_digest": request_digest,
        "outcome": outcome,
        "reason": reason,
        "event_id": null,
        "seq": null,
        "detail": detail,
        "recorded_at_ms": recorded_at_ms,
        "author_actor": PROPOSER_ACTOR,
        "author_client": PROPOSER_CLIENT,
    })
    .as_object()
    .unwrap()
    .clone()
}

#[allow(clippy::too_many_arguments)]
fn graph_receipt_row(
    id: &str,
    client_scope: &str,
    request_id: &str,
    request_digest: &str,
    outcome: &str,
    reason: Option<&str>,
    detail: Value,
    recorded_at_ms: u64,
) -> Map<String, Value> {
    json!({
        "id": id,
        "client_scope": client_scope,
        "descriptor": "graph.propose",
        "request_id": request_id,
        "request_digest": request_digest,
        "outcome": outcome,
        "reason": reason,
        "event_id": null,
        "graph_seq": null,
        "detail": detail,
        "recorded_at_ms": recorded_at_ms,
        "author_actor": PROPOSER_ACTOR,
        "author_client": PROPOSER_CLIENT,
    })
    .as_object()
    .unwrap()
    .clone()
}

fn publish_jobs(standin: &StandInServer, db: &str, js: &JobsServer) {
    for table in ["jobs", "job_claims", "job_capabilities"] {
        for row in js.hub().rows(table) {
            standin.put_row(db, table, &row);
        }
    }
}

/// Stand-in `t3` binary that returns configurable `result.json` (including
/// `suggestions`) and records every seen environment so tests can prove no
/// token ever leaks to T3.
struct FakeT3 {
    bin: PathBuf,
    dir: PathBuf,
}

impl FakeT3 {
    fn new(root: &Path, result: Value) -> Self {
        let dir = root.join("fake-t3-prop");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("result.json"),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
        let bin = dir.join("t3");
        let script = r#"#!/usr/bin/env python3
import fcntl, json, os, sys
from pathlib import Path

STATE_DIR = Path(__file__).resolve().parent
DB_PATH = STATE_DIR / "db.json"
ENV_PATH = STATE_DIR / "seen_env.jsonl"
LOCK_PATH = STATE_DIR / "db.lock"

def load_db():
    if DB_PATH.exists():
        return json.loads(DB_PATH.read_text())
    return {"seq": 0, "by_key": {}, "runs": {}}

def save_db(db):
    tmp = STATE_DIR / f"db.{os.getpid()}.tmp"
    tmp.write_text(json.dumps(db))
    tmp.replace(DB_PATH)

def main():
    argv = sys.argv[1:]
    with open(ENV_PATH, "a") as f:
        f.write(json.dumps(dict(os.environ)) + "\n")
    sub = argv[1]
    with open(LOCK_PATH, "w") as lf:
        fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
        db = load_db()
        if sub == "start":
            wf = argv[2]
            key = None
            i = 3
            while i < len(argv):
                if argv[i] == "--key":
                    key = argv[i + 1]; i += 2
                elif argv[i] in ("--input", "--base-dir"):
                    i += 2
                else:
                    i += 1
            k = f"{wf}:{key}"
            if k in db["by_key"]:
                rid = db["by_key"][k]
                run = db["runs"][rid]
            else:
                db["seq"] += 1
                rid = f"wf_{db['seq']:04d}"
                db["by_key"][k] = rid
                status = "running" if (STATE_DIR / "stay_running").exists() else (
                    "cancelled" if (STATE_DIR / "end_cancelled").exists() else "completed"
                )
                res = json.loads((STATE_DIR / "result.json").read_text()) if status == "completed" else None
                run = {
                    "run": {
                        "runId": rid,
                        "workflow": wf,
                        "version": 1,
                        "status": status,
                        "detail": None,
                        "result": res,
                        "retired": False,
                    },
                    "steps": [{"name": "Triage", "status": status, "detail": "Triage"}],
                }
                db["runs"][rid] = run
                save_db(db)
            print(json.dumps(run))
            return
        if sub == "show":
            rid = argv[2]
            run = db["runs"][rid]
            if (STATE_DIR / "complete_now").exists() and run["run"]["status"] == "running":
                run["run"]["status"] = "completed"
                run["run"]["result"] = json.loads((STATE_DIR / "result.json").read_text())
                save_db(db)
            print(json.dumps(run))
            return
        if sub == "cancel":
            rid = argv[2]
            run = db["runs"][rid]
            run["run"]["status"] = "cancelled"
            save_db(db)
            print(json.dumps(run))
            return
        sys.exit(2)

if __name__ == "__main__":
    main()
"#;
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { bin, dir }
    }

    fn set_result(&self, result: Value) {
        std::fs::write(
            self.dir.join("result.json"),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.dir.join(name), b"1").unwrap();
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
        Self {
            child: Some(cmd.spawn().unwrap()),
        }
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

fn write_config(
    dir: &Path,
    hq: &ProposerHq,
    t3: &FakeT3,
    may_suggest: bool,
    use_token_env: bool,
    lease_ms: u64,
) -> PathBuf {
    let path = dir.join("runner.toml");
    let wf_auth = if use_token_env {
        r#"token_env = "TEST_WF_TOKEN""#.to_owned()
    } else {
        format!("token_file = {:?}", hq.workflow_token_path())
    };
    let prop_auth = if use_token_env {
        r#"token_env = "TEST_PROPOSER_TOKEN""#.to_owned()
    } else {
        format!("token_file = {:?}", hq.proposer_token_path())
    };
    let suggest_line = if may_suggest {
        "may_suggest = true\n"
    } else {
        ""
    };
    let renew_ms = (lease_ms / 4).max(50);
    let toml = format!(
        r#"version = 1
url = "{url}"
t3 = "{t3}"
lease_ms = {lease_ms}
renew_interval_ms = {renew_ms}
poll_interval_ms = 50
backoff_max_ms = 500
t3_timeout_ms = 5000

[[domain]]
name = "{domain}"
actor = "{wf_actor}"
client = "{wf_client}"
{wf_auth}

[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
{suggest_line}
[domain.proposer]
actor = "{prop_actor}"
client = "{prop_client}"
{prop_auth}
reviewers = ["{reviewer}"]
"#,
        url = hq.standin.url().trim_end_matches('/'),
        t3 = t3.bin.display(),
        domain = DOMAIN_ALPHA,
        wf_actor = WORKFLOW_ACTOR,
        wf_client = WORKFLOW_CLIENT,
        prop_actor = PROPOSER_ACTOR,
        prop_client = PROPOSER_CLIENT,
        reviewer = REVIEWER_ALICE,
    );
    std::fs::write(&path, toml).unwrap();
    path
}

// ---------------------------------------------------------------------------
// Test 1: Stand-in self-check against proposer.ts codes & catalogue schema
// ---------------------------------------------------------------------------

#[test]
fn standin_proposer_refuses_every_proposer_ts_code_and_matches_catalogue_schema() {
    let hq = ProposerHq::new("group", false, 1);
    let validator = jsonschema::validator_for(&catalogue_input_schema("graph.propose")).unwrap();
    let now = now_ms();

    let send_files_raw = |payload: Value| -> String {
        let req_id = ulid::Ulid::new().to_string();
        let params = json!({
            "version": 1,
            "request_id": req_id,
            "context_id": null,
            "payload": payload,
        });
        let _ = handle_files_propose(&hq.standin, DOMAIN_ALPHA, &hq.state, &params, now);
        let st = hq.state.lock().unwrap();
        let (_, rec) = &st.bindings[&("files.propose".to_owned(), req_id)];
        rec["reason"]
            .as_str()
            .unwrap_or(rec["outcome"].as_str().unwrap())
            .to_owned()
    };

    let send_graph_raw = |ctx: &str, payload: Value| -> String {
        let req_id = ulid::Ulid::new().to_string();
        let params = json!({
            "version": 1,
            "request_id": req_id,
            "context_id": ctx,
            "payload": payload,
        });
        let _ = handle_graph_propose(
            &hq.standin,
            DOMAIN_ALPHA,
            &hq.state,
            &params,
            now,
            &validator,
        );
        let st = hq.state.lock().unwrap();
        let (_, rec) = &st.bindings[&("graph.propose".to_owned(), req_id)];
        rec["reason"]
            .as_str()
            .unwrap_or(rec["outcome"].as_str().unwrap())
            .to_owned()
    };

    // 1. Group domain without allowGroup -> forbidden
    let move_payload = json!({
        "proposal_id": ulid::Ulid::new().to_string(),
        "base_revision": null,
        "change": { "operations": [{ "op": "move", "id": NOTE_A, "expected_revision": "1", "parent_id": ARCHIVE_DIR, "name": "invoice-q4.md" }] },
        "reviewers": [REVIEWER_ALICE],
        "expires_at_ms": null,
    });
    assert_eq!(send_files_raw(move_payload.clone()), "forbidden");

    // Opt in to group domain and open a context.
    let ctx = ulid::Ulid::new().to_string();
    {
        let mut st = hq.state.lock().unwrap();
        st.allow_group = true;
        st.open_contexts.insert(ctx.clone());
    }

    // 2. Non-move files op (delete) -> files.proposer_forbidden
    assert_eq!(
        send_files_raw(json!({
            "proposal_id": ulid::Ulid::new().to_string(),
            "base_revision": null,
            "change": { "operations": [{ "op": "delete", "id": NOTE_A, "expected_revision": "1" }] },
            "reviewers": [REVIEWER_ALICE],
            "expires_at_ms": null,
        })),
        "files.proposer_forbidden"
    );

    // 3. Move outside read/write roots (beta drive) -> outside_roots
    assert_eq!(
        send_files_raw(json!({
            "proposal_id": ulid::Ulid::new().to_string(),
            "base_revision": null,
            "change": { "operations": [{ "op": "move", "id": BETA_FILE, "expected_revision": "1", "parent_id": ARCHIVE_DIR, "name": "secret.md" }] },
            "reviewers": [REVIEWER_ALICE],
            "expires_at_ms": null,
        })),
        "outside_roots"
    );

    // 4. Graph Vocabulary / Guidance tagging -> kg.proposer_forbidden
    for bad_node in [VOCAB_NODE, GUIDANCE_NODE] {
        assert_eq!(
            send_graph_raw(
                &ctx,
                json!({
                    "proposal_id": ulid::Ulid::new().to_string(),
                    "base_revision": null,
                    "change": { "ops": [{ "op": "add_tag", "node_id": bad_node, "tag": "finance", "expected_revision": "1" }] },
                    "reviewers": [REVIEWER_ALICE],
                    "expires_at_ms": null,
                }),
            ),
            "kg.proposer_forbidden"
        );
    }

    // 5. Invalid context -> context_revoked
    assert_eq!(
        send_graph_raw(
            "01J000000000000000000BAD00",
            json!({
                "proposal_id": ulid::Ulid::new().to_string(),
                "base_revision": null,
                "change": { "ops": [{ "op": "add_tag", "node_id": NOTE_B_RESOURCE_NODE, "tag": "invoices", "expected_revision": "3" }] },
                "reviewers": [REVIEWER_ALICE],
                "expires_at_ms": null,
            }),
        ),
        "context_revoked"
    );

    // 6. First valid proposal succeeds (`proposed`), second hits `hq.proposer.open_limit`!
    assert_eq!(send_files_raw(move_payload), "proposed");
    assert_eq!(
        send_graph_raw(
            &ctx,
            json!({
                "proposal_id": ulid::Ulid::new().to_string(),
                "base_revision": null,
                "change": { "ops": [{ "op": "add_tag", "node_id": NOTE_B_RESOURCE_NODE, "tag": "invoices", "expected_revision": "3" }] },
                "reviewers": [REVIEWER_ALICE],
                "expires_at_ms": null,
            }),
        ),
        PROPOSER_OPEN_LIMIT
    );
    assert!(
        hq.state.lock().unwrap().schema_errors.is_empty(),
        "schema errors: {:?}",
        hq.state.lock().unwrap().schema_errors
    );
}

// ---------------------------------------------------------------------------
// Test 2: Happy path, reasons in result, token stripping, may_suggest default off
// ---------------------------------------------------------------------------

#[test]
fn valid_suggestions_create_file_and_graph_proposals_with_reasons_and_strip_tokens() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [
                {
                    "domain": DOMAIN_ALPHA,
                    "drive": "alpha",
                    "entry_id": NOTE_A,
                    "revision": "1",
                    "folder": "archive/2026",
                    "tags": ["finance", "invoices"],
                    "reason": "Quarterly supplier invoice belongs in archive."
                },
                {
                    "domain": DOMAIN_ALPHA,
                    "drive": "alpha",
                    "entry_id": NOTE_B,
                    "revision": "1",
                    "tags": ["finance", "invoices"],
                    "reason": "Receipt already has finance and adds invoices."
                }
            ]
        }),
    );

    // First: with may_suggest omitted (default false), ZERO proposals are made!
    let cfg_off = write_config(tmp.path(), &hq, &t3, false, true, 120_000);
    let state_off = tmp.path().join("state-off");
    hq.submit_workflow(
        "01J00B00000000000000000001",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let runner_off = RunnerGuard::spawn(
        &cfg_off,
        &state_off,
        &[
            ("TEST_WF_TOKEN", STANDIN_TOKEN),
            ("TEST_PROPOSER_TOKEN", PROPOSER_TOKEN),
            ("OP_SERVICE_ACCOUNT_TOKEN", "op-secret-should-not-leak"),
        ],
        true,
    );
    let (code, _, stderr) = runner_off.wait_output();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(
        hq.job("01J00B00000000000000000001").state,
        JobState::Succeeded
    );
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 0);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 0);
    assert_eq!(hq.proposer_calls.load(Ordering::SeqCst), 0);

    // Now enable may_suggest = true and run job 2!
    let cfg_on = write_config(tmp.path(), &hq, &t3, true, true, 120_000);
    let state_on = tmp.path().join("state-on");
    hq.submit_workflow(
        "01J00B00000000000000000002",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let runner_on = RunnerGuard::spawn(
        &cfg_on,
        &state_on,
        &[
            ("TEST_WF_TOKEN", STANDIN_TOKEN),
            ("TEST_PROPOSER_TOKEN", PROPOSER_TOKEN),
            ("OP_SERVICE_ACCOUNT_TOKEN", "op-secret-should-not-leak"),
        ],
        true,
    );
    let (code, _, stderr) = runner_on.wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job = hq.job("01J00B00000000000000000002");
    assert_eq!(job.state, JobState::Succeeded);
    let result = job.result.as_ref().unwrap();
    assert_eq!(result["state"], "completed");

    let proposals = result["proposals"].as_array().unwrap();
    // NOTE_A: 1 file move + 1 graph (Resource create + 2 tags); NOTE_B: 1 graph (add_tag "invoices" only).
    assert_eq!(proposals.len(), 3, "result={result}");
    assert_eq!(proposals[0]["kind"], "file");
    assert!(
        proposals[0]["summary"]
            .as_str()
            .unwrap()
            .contains("Quarterly supplier invoice belongs in archive."),
        "summary={}",
        proposals[0]["summary"]
    );
    assert_eq!(proposals[1]["kind"], "graph");
    assert!(proposals[1]["summary"]
        .as_str()
        .unwrap()
        .contains("Quarterly supplier invoice belongs in archive."),);
    assert_eq!(proposals[2]["kind"], "graph");
    assert!(
        proposals[2]["summary"]
            .as_str()
            .unwrap()
            .contains("Tag invoices: Receipt already has finance and adds invoices."),
        "NOTE_B already had finance tag; summary={}",
        proposals[2]["summary"]
    );

    // Verify server state: 1 file proposal + 2 graph proposals, zero schema or fence violations!
    {
        let st = hq.state.lock().unwrap();
        assert_eq!(st.file_proposals.len(), 1);
        assert_eq!(st.graph_proposals.len(), 2);
        assert!(
            st.forbidden_attempts.is_empty(),
            "{:?}",
            st.forbidden_attempts
        );
        assert!(st.schema_errors.is_empty(), "{:?}", st.schema_errors);
    }

    // Verify token hygiene: NEITHER token nor OP_SERVICE_ACCOUNT_TOKEN reached T3, health file, or logs!
    let envs = t3.seen_envs();
    assert!(!envs.is_empty());
    for env in envs {
        assert!(env.get("TEST_WF_TOKEN").is_none());
        assert!(env.get("TEST_PROPOSER_TOKEN").is_none());
        assert!(env.get("OP_SERVICE_ACCOUNT_TOKEN").is_none());
        let dumped = env.to_string();
        assert!(!dumped.contains(PROPOSER_TOKEN));
        assert!(!dumped.contains(STANDIN_TOKEN));
    }
    let health_text = std::fs::read_to_string(state_on.join("workflows-health.json")).unwrap();
    assert!(!health_text.contains(PROPOSER_TOKEN));
    assert!(!health_text.contains(STANDIN_TOKEN));
    assert!(!stderr.contains(PROPOSER_TOKEN));
    assert!(!stderr.contains(STANDIN_TOKEN));
}

// ---------------------------------------------------------------------------
// Test 3: Hostile suggestions (all 8 hostile classes + overflow of 1,000)
// ---------------------------------------------------------------------------

#[test]
fn hostile_suggestions_are_dropped_and_counted_without_leaking_content() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);

    let mut hostile: Vec<Value> = vec![
        // 1. Another domain
        json!({
            "domain": "beta",
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "folder": "archive",
            "reason": "Cross-domain attempt."
        }),
        // 2. Another drive
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "beta",
            "entry_id": BETA_FILE,
            "revision": "1",
            "folder": "private",
            "reason": "Cross-drive attempt."
        }),
        // 3. Path traversal `../`
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "folder": "../etc",
            "reason": "Traversal attempt."
        }),
        // 4. A folder that is actually a file
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "folder": "inbox/receipt-b.md",
            "reason": "Target is a file not a folder."
        }),
        // 5. Six tags (> 5 bound)
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "tags": ["finance", "invoices", "t3", "t4", "t5", "t6"],
            "reason": "Too many tags."
        }),
        // 6a. Tag that does not exist
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "tags": ["invented-tag"],
            "reason": "Unknown tag."
        }),
        // 6b. Tag from ANOTHER drive's topics (`beta-secret-topic`)
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "tags": ["beta-secret-topic"],
            "reason": "Topic belongs to beta drive."
        }),
        // 7. Stale revision (NOTE_C is at revision "2", workflow claims "1")
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_C,
            "revision": "1",
            "folder": "archive",
            "tags": ["finance"],
            "reason": "Stale revision."
        }),
    ];
    // 8. Pad to 1,000 suggestions total!
    while hostile.len() < 1_000 {
        hostile.push(json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "1",
            "tags": ["nonexistent-flood"],
            "reason": "SECRET_FILE_BODY_SHOULD_NEVER_APPEAR_IN_SUMMARY."
        }));
    }

    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": hostile
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 120_000);
    let state = tmp.path().join("state");
    hq.submit_workflow(
        "01J00B00000000000000000003",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let runner = RunnerGuard::spawn(&cfg, &state, &[], true);
    let (code, _, stderr) = runner.wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job = hq.job("01J00B00000000000000000003");
    assert_eq!(job.state, JobState::Succeeded);
    let result = job.result.as_ref().unwrap();
    assert_eq!(result["state"], "partial");
    assert_eq!(result["proposals"].as_array().unwrap().len(), 0);
    let summary = result["summary"].as_str().unwrap();
    assert!(
        summary.contains("1000 invalid suggestions dropped"),
        "expected dropped count in summary, got: {summary}"
    );
    assert!(!summary.contains("SECRET_FILE_BODY_SHOULD_NEVER_APPEAR_IN_SUMMARY"));

    let st = hq.state.lock().unwrap();
    assert_eq!(st.file_proposals.len(), 0);
    assert_eq!(st.graph_proposals.len(), 0);
    assert!(st.forbidden_attempts.is_empty());
}

// ---------------------------------------------------------------------------
// Test 4: Crash after first proposal + restart (no duplicate proposal)
// ---------------------------------------------------------------------------

#[test]
fn crash_after_first_proposal_resumes_without_creating_second_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    let marker = tmp.path().join("first_proposal_committed");
    hq.state.lock().unwrap().crash_hook = Some((marker.clone(), Duration::from_secs(4)));

    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [{
                "domain": DOMAIN_ALPHA,
                "drive": "alpha",
                "entry_id": NOTE_A,
                "revision": "1",
                "folder": "archive/2026",
                "tags": ["finance"],
                "reason": "Invoice belongs in archive."
            }]
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 120_000);
    let state = tmp.path().join("state");
    hq.submit_workflow(
        "01J00B00000000000000000004",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );

    let mut runner1 = RunnerGuard::spawn(&cfg, &state, &[], false);
    hq.wait_for(Duration::from_secs(15), || marker.exists());
    // SIGKILL right after the first proposal (`files.propose`) landed!
    runner1.kill_hard();

    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 0);
    assert_eq!(
        hq.job("01J00B00000000000000000004").state,
        JobState::Claimed
    );

    // Clear crash hook and restart runner on the same state.
    hq.state.lock().unwrap().crash_hook = None;
    let runner2 = RunnerGuard::spawn(&cfg, &state, &[], true);
    let (code, _, stderr) = runner2.wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job = hq.job("01J00B00000000000000000004");
    assert_eq!(job.state, JobState::Succeeded);
    let proposals = job.result.as_ref().unwrap()["proposals"]
        .as_array()
        .unwrap();
    assert_eq!(proposals.len(), 2, "both proposals reported in job result");
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 1);
}

// ---------------------------------------------------------------------------
// Test 5: Takeover by a second runner (fresh state dir after lease expiry)
// ---------------------------------------------------------------------------

#[test]
fn takeover_by_second_runner_makes_no_duplicate_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    let marker = tmp.path().join("takeover_first_done");
    hq.state.lock().unwrap().crash_hook = Some((marker.clone(), Duration::from_secs(4)));

    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [{
                "domain": DOMAIN_ALPHA,
                "drive": "alpha",
                "entry_id": NOTE_A,
                "revision": "1",
                "folder": "archive/2026",
                "tags": ["invoices"],
                "reason": "Invoice belongs in archive."
            }]
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 10_000);
    let state1 = tmp.path().join("state-runner-1");
    hq.submit_workflow(
        "01J00B00000000000000000005",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );

    let mut runner1 = RunnerGuard::spawn(&cfg, &state1, &[], false);
    hq.wait_for(Duration::from_secs(15), || marker.exists());
    runner1.kill_hard();

    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 0);

    // Expire Runner 1's lease and start a BRAND NEW Runner 2 with empty state.
    hq.state.lock().unwrap().crash_hook = None;
    hq.set_clock_offset_ms(30_000);
    let state2 = tmp.path().join("state-runner-2");
    let runner2 = RunnerGuard::spawn(&cfg, &state2, &[], true);
    let (code, _, stderr) = runner2.wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job = hq.job("01J00B00000000000000000005");
    assert_eq!(job.state, JobState::Succeeded);
    let proposals = job.result.as_ref().unwrap()["proposals"]
        .as_array()
        .unwrap();
    assert_eq!(proposals.len(), 2);
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 1);
}

// ---------------------------------------------------------------------------
// Test 5b: Proposals that take longer than the lease keep the job's one attempt
// ---------------------------------------------------------------------------

#[test]
fn slow_proposals_renew_the_lease_and_finish_in_one_attempt() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    // Every proposal after the first takes 4 s: three of them outlast 10 s.
    let marker = tmp.path().join("first_done");
    hq.state.lock().unwrap().crash_hook = Some((marker, Duration::from_secs(4)));
    let suggestion = |entry: &str| {
        json!({
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": entry,
            "revision": "1",
            "folder": "archive/2026",
            "tags": ["invoices"],
            "reason": "Invoice belongs in archive."
        })
    };
    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [suggestion(NOTE_A), suggestion(NOTE_B)]
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 10_000);
    let state = tmp.path().join("state");
    hq.submit_workflow(
        "01J00B00000000000000000006",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job = hq.job("01J00B00000000000000000006");
    assert_eq!(job.state, JobState::Succeeded, "stderr={stderr}");
    assert_eq!(job.attempt, 1);
    let result = job.result.unwrap();
    assert_eq!(result["proposals"].as_array().unwrap().len(), 4, "{result}");
}

// ---------------------------------------------------------------------------
// Test 6: Later job does not duplicate open OR refused proposals at same rev;
//         a newer file revision IS proposed again
// ---------------------------------------------------------------------------

#[test]
fn later_job_suppresses_open_and_refused_proposals_at_same_revision_but_proposes_new_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [{
                "domain": DOMAIN_ALPHA,
                "drive": "alpha",
                "entry_id": NOTE_A,
                "revision": "1",
                "folder": "archive",
                "tags": ["finance"],
                "reason": "Fits archive."
            }]
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 120_000);
    let state = tmp.path().join("state");

    // Job 1 makes 2 proposals (open) at revision "1".
    hq.submit_workflow(
        "01J00B00000000000000000010",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 1);

    // Job 2 while proposals are OPEN at revision "1" -> makes 0 new proposals!
    hq.submit_workflow(
        "01J00B00000000000000000011",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 1);
    let j2_res = hq.job("01J00B00000000000000000011").result.unwrap();
    assert_eq!(j2_res["proposals"].as_array().unwrap().len(), 0);
    assert!(j2_res["summary"]
        .as_str()
        .unwrap()
        .contains("2 already open or refused at this revision"));

    // Reviewer REJECTS both proposals. Job 3 at SAME revision "1" -> STILL 0 new proposals!
    hq.reject_all_open_proposals();
    hq.submit_workflow(
        "01J00B00000000000000000012",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 1);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 1);

    // File moves to revision "2": Job 4 proposes at revision "2" -> 2 NEW proposals!
    hq.update_entry_revision(NOTE_A, "2");
    t3.set_result(json!({
        "state": "completed",
        "links": [],
        "proposals": [],
        "summary": "Triaged inbox.",
        "suggestions": [{
            "domain": DOMAIN_ALPHA,
            "drive": "alpha",
            "entry_id": NOTE_A,
            "revision": "2",
            "folder": "archive",
            "tags": ["finance"],
            "reason": "Updated invoice fits archive."
        }]
    }));
    hq.submit_workflow(
        "01J00B00000000000000000013",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 2);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 2);
}

// ---------------------------------------------------------------------------
// Test 7: Open-proposal bound (`hq.proposer.open_limit`) & grant refusal
// ---------------------------------------------------------------------------

#[test]
fn open_limit_and_grant_refusal_end_quietly_and_report_partial_result() {
    let tmp = tempfile::tempdir().unwrap();
    // Cap open proposals at 1!
    let hq = ProposerHq::new("personal", false, 1);
    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [{
                "domain": DOMAIN_ALPHA,
                "drive": "alpha",
                "entry_id": NOTE_A,
                "revision": "1",
                "folder": "archive",
                "tags": ["finance"],
                "reason": "Belongs in archive."
            }]
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 120_000);
    let state = tmp.path().join("state");

    // 1) Open limit hit on Proposal 2 -> ends quietly as `partial` with Proposal 1 recorded.
    hq.submit_workflow(
        "01J00B00000000000000000020",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job1 = hq.job("01J00B00000000000000000020");
    assert_eq!(job1.state, JobState::Succeeded);
    let res1 = job1.result.unwrap();
    assert_eq!(res1["state"], "partial");
    assert_eq!(res1["proposals"].as_array().unwrap().len(), 1);
    assert!(
        res1["summary"]
            .as_str()
            .unwrap()
            .contains(PROPOSER_OPEN_LIMIT),
        "summary={}",
        res1["summary"]
    );

    // 2) Grant refused -> ends quietly as `partial` with 0 new proposals and refusal told in result.
    hq.state.lock().unwrap().grant_revoked = true;
    hq.state.lock().unwrap().max_open = 50;
    hq.submit_workflow(
        "01J00B00000000000000000021",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job2 = hq.job("01J00B00000000000000000021");
    assert_eq!(job2.state, JobState::Succeeded);
    let res2 = job2.result.unwrap();
    assert_eq!(res2["state"], "partial");
    assert!(
        res2["summary"]
            .as_str()
            .unwrap()
            .contains("proposer grant refused"),
        "summary={}",
        res2["summary"]
    );
}

// ---------------------------------------------------------------------------
// Test 8: Cancelled job makes ZERO proposals
// ---------------------------------------------------------------------------

#[test]
fn cancelled_job_makes_zero_proposals() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [{
                "domain": DOMAIN_ALPHA,
                "drive": "alpha",
                "entry_id": NOTE_A,
                "revision": "1",
                "folder": "archive",
                "tags": ["finance"],
                "reason": "Belongs in archive."
            }]
        }),
    );
    t3.touch("stay_running");

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 120_000);
    let state = tmp.path().join("state");

    hq.submit_workflow(
        "01J00B00000000000000000030",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let runner = RunnerGuard::spawn(&cfg, &state, &[], false);
    hq.wait_for(Duration::from_secs(10), || {
        hq.job("01J00B00000000000000000030").state == JobState::Claimed
            && hq.job("01J00B00000000000000000030").note.is_some()
    });

    // Request cancel, then allow T3 run to complete; runner must release and make ZERO proposals!
    hq.request_cancel("01J00B00000000000000000030");
    hq.wait_for(Duration::from_secs(10), || {
        hq.job("01J00B00000000000000000030").state == JobState::Cancelled
    });
    runner.send_sigterm();
    let _ = runner.wait_output();

    assert_eq!(hq.state.lock().unwrap().file_proposals.len(), 0);
    assert_eq!(hq.state.lock().unwrap().graph_proposals.len(), 0);
    assert_eq!(hq.proposer_calls.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// Test 9: Failure half way reports which proposals were made
// ---------------------------------------------------------------------------

#[test]
fn failure_half_way_reports_proposals_already_made() {
    let tmp = tempfile::tempdir().unwrap();
    let hq = ProposerHq::new("personal", false, 50);
    // Drop the 2nd proposal on the transport so Proposal 1 succeeds and Proposal 2 fails.
    hq.state.lock().unwrap().drop_after_first = true;

    let t3 = FakeT3::new(
        tmp.path(),
        json!({
            "state": "completed",
            "links": [],
            "proposals": [],
            "summary": "Triaged inbox.",
            "suggestions": [{
                "domain": DOMAIN_ALPHA,
                "drive": "alpha",
                "entry_id": NOTE_A,
                "revision": "1",
                "folder": "archive",
                "tags": ["finance"],
                "reason": "Belongs in archive."
            }]
        }),
    );

    let cfg = write_config(tmp.path(), &hq, &t3, true, false, 120_000);
    let state = tmp.path().join("state");
    hq.submit_workflow(
        "01J00B00000000000000000040",
        json!({ "workflow": "inbox-triage", "version": "1", "input": { "drive": "alpha" } }),
    );
    let (code, _, stderr) = RunnerGuard::spawn(&cfg, &state, &[], true).wait_output();
    assert_eq!(code, 0, "stderr={stderr}");

    let job = hq.job("01J00B00000000000000000040");
    assert_eq!(job.state, JobState::Succeeded);
    let res = job.result.unwrap();
    assert_eq!(res["state"], "partial");
    let made = res["proposals"].as_array().unwrap();
    assert_eq!(made.len(), 1, "must report the 1 proposal that landed");
    assert_eq!(made[0]["kind"], "file");
    assert!(
        res["summary"]
            .as_str()
            .unwrap()
            .contains("stopped half way"),
        "summary={}",
        res["summary"]
    );
}
