//! `keeper-cli graph`: a person's device's graph without a window — the
//! headless app-human consumer of the safe graph API against a real
//! keeper-hq (E1). Each run opens the device's persistent on-disk replica of
//! one database and does one thing; its answer is one JSON document under
//! `--json` (one line), otherwise a sentence ([`human`]):
//!
//! - `apply <payload.json>` — a `graph.apply` change (the payload as the
//!   contract writes it) and its outcome, online only;
//! - `enqueue <payload.json>` — persist the change in the device's intent
//!   queue (offline too) and print its request id; nothing is sent;
//! - `annotate <entry_id> [--note <text>] [--tag <t>]…` — a note or tags on
//!   a file's graph node, created once (116.5), online only;
//! - `pending` — the queue's entries: ids, state, cause and age only;
//! - `resume` — restore every open entry from its stored bytes, resolve it
//!   from its receipt (here or `graph.outcome`) and send the identical
//!   request under its own id only when no receipt exists;
//! - `discard <request_id>` — withdraw an entry never sent, suspended or
//!   locked; it is never sent again;
//! - `sync` — wait until the replica holds the domain's graph, then build
//!   or extend the local query projection; a revoked domain is cleaned up
//!   here, and unlocked only by fresh authority;
//! - `query <source> [--params <json>] [--allow-stale]` — one
//!   `KG-Cypher/1` query over the projection (with `--allow-stale`, served
//!   `stale` from the last-authorised generation while the server cannot be
//!   reached, at most a day after the last successful authority read);
//! - `inspect node|edge|content <id> [--include-archived]` — the typed
//!   lookup over the projection (a content only while its owner is active,
//!   unless archived ones are included);
//! - `history [--after <n>] [--limit <n>]` — one page of retained history;
//! - `unreviewed [--after <n>] [--limit <n>]` — one page of the unreviewed
//!   feed (a reviewer's);
//! - `propose <payload.json>` / `decide <payload.json>` — a `graph.propose`
//!   or `graph.decide` payload and its outcome;
//! - `proposal <proposal_id>` — the proposal's revisions as its enumerated
//!   reviewer reads them;
//! - `acknowledge <event_id> <delta_digest>` — a human review of one event;
//! - `outline [<collection>] [--depth n] [--after <cursor>] [--limit n]` —
//!   one page of `graph.outline` (117.5), from the domain's root when no
//!   collection is named, online only (offline: `unavailable`);
//! - `neighbours (<node> | --tag <text>) [--direction in|out|both]
//!   [--type t]… [--after <cursor>] [--limit n]` — one page of
//!   `graph.neighbours`, online only; the next page is asked with the
//!   answer's `after`;
//! - `context-map`, `context-query`, `context-check` — execution-scoped
//!   online reads, opened pull-only without graph subscriptions;
//! - `preview-reversal <event_id>` — the inverse and what it requires now;
//! - `reverse <event_id> [--approval-id <id>]` — preview, then reverse under
//!   exactly the previewed revisions (refused without a send unless the
//!   preview is ready, or `approval_required` and an approval id is given:
//!   an agent's per-call approval);
//! - `status` — the replica's head and checkpoint, the projection's runtime
//!   admission, the revocation fence and the queue's counts.
//!
//! The queue, its revocation fence and the last read authority persist in
//! `<state>/<database>.graph-queue`, beside the replica. A revocation (a
//! refused link, a revoked subscription, a server refusal) locks the domain
//! before anything else: reads, history and the queue refuse until `sync`
//! sees the replica's purge and fresh authority.
//!
//! The device token is read from `KEEPER_GRAPH_TOKEN`, never from argv, and
//! never printed. The worker is `--worker <absolute path>`, admitted only
//! with the digest (`KEEPER_GRAPH_WORKER_SHA256`) and, on Linux, the runtime
//! ledger (`KEEPER_GRAPH_RUNTIME_LEDGER`) embedded at build time; macOS runs
//! a worker only with `--macos-evidence` (evidence only, OD-C).
//!
//! Exit codes ([`exit_code`]): `0` an `ok` answer, whatever the server's
//! outcome; `2` the invocation or its inputs are wrong (no token, a bad
//! `--url`, an unreadable or refused payload, an unknown entity, a query
//! outside the language); `3` no admitted worker (none given, a digest or
//! ledger not embedded or not matching, an unsupported platform); `4` a
//! reversal that waits for an agent's per-call approval, nothing sent; `1`
//! any other failure.
//!
//! # One list, one dispatcher (story 123.2)
//!
//! The verbs' bodies live in `keeper-graph`'s `module` feature. Since story
//! 123.5 their arguments are generated from the catalogue ([`crate::grammar`]:
//! the `cli` hint keeps 113.5's positionals); this file opens one replica
//! per `--database` (the composition root opens; the module opens nothing it
//! is not given, SR-5), and reaches the verb through keeper-runtime's local
//! dispatcher by its operation id (`graph.<verb>`), against the first
//! `--database`. With `KEEPER_CLI_DISPATCHES` set, the run's dispatch count
//! goes to stderr.

pub(crate) mod human;

use crate::output::Printer;
use crate::shut::Shut;
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK, EXIT_PREREQUISITE};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::grammar::{Parsed, Verb};
use keeper_graph::client::units;
use keeper_graph::module::{missing_prerequisite, render, DomainBinding, GraphConfig};
use keeper_graph_api::MODULE;
use keeper_ports::server::ServerUrl;
use keeper_ports::{Link, ReplicaSpec, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Map, Value};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/ledger.rs"));
}

fn fail(code: &str, detail: &str) -> Value {
    json!({"ok": false, "error": code, "detail": detail})
}

/// A payload file as an input: its JSON (read by the contract's value
/// rules) beside `target`. `opened`: whether the addressed replica opened;
/// when it did not, the payload is not read, so the replica's refusal
/// answers first, as it always has.
fn payload_input(
    path: &Path,
    target: Option<Value>,
    opened: bool,
) -> Result<Map<String, Value>, Value> {
    let mut input = Map::new();
    if opened {
        let text = std::fs::read(path).map_err(|e| fail("invalid_change", &e.to_string()))?;
        let value = keeper_graph::protocol::value::parse(&text)
            .map_err(|refusal| fail(refusal.code(), "payload"))?;
        match value {
            // `target` is no member of any payload: the contract refuses it.
            Value::Object(fields) if !fields.contains_key("target") => input = fields,
            _ => return Err(fail("invalid_change", "payload")),
        }
    }
    if let Some(target) = target {
        input.insert("target".into(), target);
    }
    Ok(input)
}

/// Each `--database` with its actor and client: one value applies to every
/// database, otherwise one per database, in order. A database named twice
/// is refused: one replica per database.
fn domains(
    database: &[String],
    actor: &[String],
    client: &[String],
) -> Result<Vec<(String, String, String)>, Value> {
    let n = database.len();
    let mut seen = std::collections::BTreeSet::new();
    if let Some(repeated) = database.iter().find(|d| !seen.insert(d.as_str())) {
        return Err(fail(
            "invalid_arguments",
            &format!("--database {repeated} is given more than once"),
        ));
    }
    let pick = |values: &[String], i: usize| match values.len() {
        1 => values.first().cloned(),
        len if len == n => values.get(i).cloned(),
        _ => None,
    };
    (0..n)
        .map(|i| match (pick(actor, i), pick(client, i)) {
            (Some(actor), Some(client)) => Ok((database[i].clone(), actor, client)),
            _ => Err(fail(
                "invalid_arguments",
                "--actor and --client are given once, or once per --database",
            )),
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Opening {
    Graph,
    Unsubscribed,
    NodeContext,
    Context,
}

fn context_read(id: &str) -> bool {
    matches!(
        id,
        "graph.context_map" | "graph.context_query" | "graph.context_check"
    )
}

/// Open one database's replica (the composition root's part, SR-5).
fn open(
    state: &Path,
    url: &str,
    database: &str,
    actor: &str,
    client: &str,
    token: Option<&str>,
    opening: Opening,
) -> Result<Source, OpError> {
    let token = token.ok_or_else(|| {
        OpError::new(
            ErrorCode::Refused,
            "unauthorised",
            "KEEPER_GRAPH_TOKEN is required",
        )
    })?;
    let unavailable = |e: &dyn std::fmt::Display| {
        OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
    };
    std::fs::create_dir_all(state).map_err(|e| unavailable(&e))?;
    let spec = ReplicaSpec {
        database: database.to_owned(),
        path: state.join(format!("{database}.sqlite")),
        client_id: Some(client.to_owned()),
        link: Some(Link {
            base_url: format!("{}/{database}", url.trim_end_matches('/')),
            token: token.to_owned(),
            store: Default::default(),
        }),
        units: match opening {
            Opening::Graph => {
                crate::shut::units_for_door(units(database, actor, client), database, actor, client)
            }
            Opening::Unsubscribed | Opening::Context | Opening::NodeContext => Vec::new(),
        },
        watch_presence: None,
    };
    // A normal linked replica may push the outbox as soon as it opens.
    let replica = match opening {
        Opening::Context => SyncularReplica::open_pull_only(spec),
        Opening::NodeContext => SyncularReplica::open_node_context(spec),
        _ => SyncularReplica::open(spec),
    }
    .map_err(|e| unavailable(&e))?;
    Ok(Source {
        database: database.to_owned(),
        replica: Arc::new(replica),
        actor: actor.to_owned(),
        client: client.to_owned(),
    })
}

/// The graph module's configuration for `serve`: no worker (A-5).
pub(crate) fn serve_config(state: &Path) -> GraphConfig {
    GraphConfig {
        state: state.to_path_buf(),
        worker: None,
        macos_evidence: false,
        worker_sha256: option_env!("KEEPER_GRAPH_WORKER_SHA256"),
        ledger: embedded::LEDGER,
    }
}

/// Each database with its actor and client, and its binding.
pub(crate) type Opened = (Vec<(String, String, String)>, Vec<DomainBinding>);

fn open_domains_with(
    state: &Path,
    url: &str,
    database: &[String],
    actor: &[String],
    client: &[String],
    opening: Opening,
) -> Result<Opened, Value> {
    let mut triples = domains(database, actor, client)?;
    if matches!(opening, Opening::Context) {
        // A local context verb only addresses the first database.
        triples.truncate(1);
    }
    let token = std::env::var("KEEPER_GRAPH_TOKEN").ok();
    let bindings = triples
        .iter()
        .map(|(database, actor, client)| DomainBinding {
            server: url.to_owned(),
            database: database.clone(),
            actor: actor.clone(),
            client: client.clone(),
            source: open(
                state,
                url,
                database,
                actor,
                client,
                token.as_deref(),
                opening,
            ),
        })
        .collect();
    Ok((triples, bindings))
}

/// One replica per `--database`, kept linked with no initial subscriptions
/// (`serve`, F-123-4): `serve` subscribes `dir`, graph, jobs and files only
/// for listed `--domain` entries, so an unlisted `--database` subscribes
/// nothing.
pub(crate) fn open_domains_unsubscribed(
    state: &Path,
    url: &str,
    database: &[String],
    actor: &[String],
    client: &[String],
    node_context: bool,
) -> Result<Opened, Value> {
    let opening = if node_context {
        Opening::NodeContext
    } else {
        Opening::Unsubscribed
    };
    open_domains_with(state, url, database, actor, client, opening)
}

/// 113.5's in-process arguments, as a module's flags gave them.
pub(crate) struct Local {
    pub state: PathBuf,
    pub url: Option<String>,
    pub database: Vec<String>,
    pub actor: Vec<String>,
    pub client: Vec<String>,
    pub worker: Option<PathBuf>,
    pub macos_evidence: bool,
    /// A read of a file the device keeps (`main`'s `KEPT_READS`): the state
    /// is neither claimed nor locked, so no replica of it is opened.
    pub kept: bool,
}

impl Local {
    /// Whether a verb that addresses a domain has what it needs here: the
    /// server, a database, an actor and a client.
    pub(crate) fn addresses_a_domain(&self) -> bool {
        self.url.is_some()
            && !self.database.is_empty()
            && !self.actor.is_empty()
            && !self.client.is_empty()
    }
}

/// The run: open, compose, dispatch once. The answer, whether the operation
/// answered (rather than refused), and the dispatch count. The state is
/// claimed and locked by the caller ([`crate::modes::lock_local`]), except
/// for a kept read, which opens no replica: its `--database` only names the
/// domain it asks about.
async fn run(
    local: &Local,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
) -> (Value, bool, u64) {
    let url = local.url.clone().unwrap_or_default();
    let (triples, bindings) = if local.database.is_empty() || local.kept {
        (Vec::new(), Vec::new())
    } else {
        match open_domains_with(
            &local.state,
            &url,
            &local.database,
            &local.actor,
            &local.client,
            if context_read(&verb.id) {
                Opening::Context
            } else {
                Opening::Graph
            },
        ) {
            Ok(opened) => opened,
            Err(error) => return (error, false, 0),
        }
    };
    let opened = local.kept || bindings.first().is_some_and(|b| b.source.is_ok());
    let named = triples
        .first()
        .map(|(database, _, _)| database)
        .or_else(|| local.database.first().filter(|_| local.kept));
    let target = match (&verb.domain, named) {
        (Some(_), Some(database)) => Some(json!({"server": url, "domain": database})),
        _ => None,
    };
    let mut input = match &parsed.payload {
        Some(path) => match payload_input(path, target.clone(), opened) {
            Ok(input) => input,
            Err(error) => return (error, false, 0),
        },
        None => Map::new(),
    };
    for (key, value) in parsed.input {
        input.entry(key).or_insert(value);
    }
    if let (Some(pointer), Some(target)) = (&verb.domain, target) {
        input.insert(pointer.trim_start_matches('/').to_owned(), target);
    }
    let config = GraphConfig {
        state: local.state.clone(),
        worker: local.worker.clone(),
        macos_evidence: local.macos_evidence,
        worker_sha256: option_env!("KEEPER_GRAPH_WORKER_SHA256"),
        ledger: embedded::LEDGER,
    };
    // Reading the index, and the model of one who asks once, is a part of the
    // time the caller gives.
    let began = std::time::Instant::now();
    let deadline = deadline_ms.map(Duration::from_millis);
    let search = match bindings.first().and_then(|b| b.source.as_ref().ok()) {
        Some(source) => {
            let (id, asked, source) = (verb.id.clone(), input.clone(), source.clone());
            let (state, url) = (local.state.clone(), url.clone());
            tokio::task::spawn_blocking(move || {
                crate::search::existing(&id, &asked, &state, &url, &source, deadline)
            })
            .await
            .ok()
            .flatten()
        }
        None => None,
    };
    if matches!(verb.id.as_str(), "graph.proposals" | "graph.proposal") {
        if let Some(binding) = bindings.first() {
            if let Ok(source) = binding.source.as_ref() {
                let domain = keeper_runtime_api::DomainRef::new(&binding.server, &binding.database);
                let held = keeper_graph::wire_host::HeldDomain {
                    domain: domain.clone(),
                    source: source.clone(),
                };
                crate::reach::follow_directory(&[held], &[domain], crate::reach::DIRECTORY_WAIT)
                    .await;
            }
        }
    }
    let sources: Vec<Source> = bindings
        .iter()
        .filter_map(|binding| binding.source.as_ref().ok().cloned())
        .collect();
    let settle_door = !sources.is_empty()
        && !context_read(&verb.id)
        && !matches!(
            verb.id.as_str(),
            "graph.status"
                | "graph.sync"
                | "graph.enqueue"
                | "graph.discard"
                | "graph.pending"
                | "graph.export"
        );
    if settle_door {
        let settle_budget =
            crate::shut::prep_budget(deadline, began.elapsed(), Duration::from_secs(5));
        crate::shut::settle_for_door(&local.state, &url, &sources, settle_budget).await;
    }
    let token = std::env::var("KEEPER_GRAPH_TOKEN").ok();
    let door = crate::shut::door_over(&local.state, &url, &sources, token.as_deref());
    if settle_door {
        let warm_budget =
            crate::shut::prep_budget(deadline, began.elapsed(), Duration::from_secs(2));
        crate::shut::warm_for_door(&door, &url, &sources, warm_budget).await;
    }
    let dispatcher = match crate::compose::build_searching(
        config,
        local.url.as_deref(),
        bindings,
        Vec::new(),
        Vec::new(),
        search,
        Some(&door),
    ) {
        Ok((_, dispatcher)) => dispatcher,
        Err(error) => return (fail("start_refused", &error.to_string()), false, 0),
    };
    if let Some(deadline) = deadline {
        door.ends_at(began + deadline);
    }
    let shut = Arc::new(Shut {
        door,
        server: url.clone(),
        sources,
    });
    let call = shut.call(&dispatcher, &verb.id, Value::Object(input));
    let left = deadline.map(|deadline| deadline.saturating_sub(began.elapsed()));
    let reply = match left {
        Some(left) => match tokio::time::timeout(left, call).await {
            Ok(reply) => reply,
            Err(_) => Err(OpError::new(
                ErrorCode::DeadlineExceeded,
                "deadline_exceeded",
                "the deadline passed",
            )),
        },
        None => call.await,
    };
    (render(&reply), reply.is_ok(), dispatcher.dispatches())
}

/// Run one linked verb in-process, print its answer through `printer` and
/// return its exit code. A `graph` verb answers as 113.5's did, byte for
/// byte; another module's answer is its output, or its error.
pub(crate) async fn run_verb(
    local: &Local,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
    printer: &Printer,
) -> u8 {
    let address_valid = local
        .url
        .as_deref()
        .is_none_or(|url| ServerUrl::parse(url).ok().flatten().is_some());
    let (answer, answered, dispatches) = run(local, verb, parsed, deadline_ms).await;
    if std::env::var_os("KEEPER_CLI_DISPATCHES").is_some() {
        // A diagnostic, on stderr: stdout stays the answer alone.
        eprintln!("keeper-runtime dispatches: {dispatches}");
    }
    let graph = verb.module == MODULE;
    printer.answer(&answer, |answer| {
        if graph || answered {
            answer_sentence(verb, answer)
        } else {
            human::failure(answer)
        }
    });
    if answered && (!graph || context_read(&verb.id)) {
        return EXIT_OK;
    }
    exit_code(&answer, address_valid)
}

/// The sentence of a generated verb's answer: the graph's, the accounts
/// module's and the jobs module's as their hand-written verbs printed them
/// (113.5, 114.5, 122.4); another module's answer as its JSON.
pub(crate) fn answer_sentence(verb: &Verb, answer: &Value) -> String {
    match verb.module.as_str() {
        MODULE if context_read(&verb.id) && answer.get("ok").is_none() => human::text(answer),
        MODULE => human::sentence(&verb.word, answer),
        keeper_accounts_api::catalogue::MODULE => crate::accounts::sentence(answer),
        keeper_jobs_api::catalogue::MODULE => {
            crate::jobs::sentence(&crate::jobs::shaped(Ok(answer.clone())))
        }
        _ => answer.to_string(),
    }
}

/// The exit code an answer earns (keeper-syncd's five; the table is the
/// module doc's). `address_valid`: whether `--url` is an agents server
/// address at all. The replica refuses an invalid one first, as
/// `storage_unavailable`, and that answer stays the driver's byte for byte;
/// it is still a configuration error.
fn exit_code(answer: &Value, address_valid: bool) -> u8 {
    if answer["ok"] == true {
        return EXIT_OK;
    }
    if !address_valid {
        return EXIT_CONFIG;
    }
    let detail = answer["detail"].as_str().unwrap_or_default();
    match answer["error"].as_str().unwrap_or_default() {
        // Not a state directory of keeper-cli's own (XR-11).
        "state_not_ours" | "no_view" => EXIT_PREREQUISITE,
        "approval_required" => EXIT_DEFERRED,
        // Made here only, before anything is opened: no token, no address.
        "unauthorised" | "invalid_server" | "invalid_arguments" => EXIT_CONFIG,
        "projection_unavailable" => match detail.strip_prefix("projection_unavailable: ") {
            Some(reason) if missing_prerequisite(reason) => EXIT_PREREQUISITE,
            _ => EXIT_FAILURE,
        },
        "query_unsupported" => EXIT_CONFIG,
        // A payload or target this run read and refused before sending.
        _ if matches!(detail, "payload" | "target") => EXIT_CONFIG,
        // The payload file itself could not be read.
        "invalid_change" => EXIT_CONFIG,
        _ => EXIT_FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_graph::query::QueryError;

    fn query_error(error: &QueryError) -> Value {
        fail(error.code(), &error.to_string())
    }

    /// The exit codes a wrapper branches on (keeper-syncd's five): an
    /// `ok` answer is `0` whatever the server decided; a bad invocation
    /// or input `2`; a worker this host cannot admit `3`, one admitted
    /// and then failing `1`; a reversal waiting for an approval `4`.
    #[test]
    fn each_answer_earns_its_exit_code() {
        let refused = |error: &str, detail: &str| fail(error, detail);
        let cases = [
            (
                json!({"ok": true, "outcome": {"outcome": "rejected"}}),
                EXIT_OK,
            ),
            (
                refused("unauthorised", "KEEPER_GRAPH_TOKEN is required"),
                EXIT_CONFIG,
            ),
            (
                refused("invalid_server", "--url is not an agents server address"),
                EXIT_CONFIG,
            ),
            (
                refused("invalid_change", "No such file or directory (os error 2)"),
                EXIT_CONFIG,
            ),
            (refused("unsupported_version", "payload"), EXIT_CONFIG),
            (refused("invalid_target", "target"), EXIT_CONFIG),
            (
                refused("query_unsupported", "entity is node, edge or content"),
                EXIT_CONFIG,
            ),
            (
                query_error(&QueryError::Unavailable("worker.path")),
                EXIT_PREREQUISITE,
            ),
            (
                query_error(&QueryError::Unavailable("worker.digest")),
                EXIT_PREREQUISITE,
            ),
            (
                query_error(&QueryError::Unavailable("ledger.absent")),
                EXIT_PREREQUISITE,
            ),
            (
                query_error(&QueryError::Unavailable("rootfs.sha")),
                EXIT_PREREQUISITE,
            ),
            (
                query_error(&QueryError::Unavailable("worker.exit")),
                EXIT_FAILURE,
            ),
            (
                query_error(&QueryError::Unavailable("generation.answer")),
                EXIT_FAILURE,
            ),
            (query_error(&QueryError::Forbidden), EXIT_FAILURE),
            (query_error(&QueryError::SyncPending), EXIT_FAILURE),
            (refused("refused", "Offline"), EXIT_FAILURE),
            (
                json!({"ok": false, "error": "approval_required", "preview": {}}),
                EXIT_DEFERRED,
            ),
            (
                json!({"ok": false, "error": "not_ready", "preview": {}}),
                EXIT_FAILURE,
            ),
        ];
        for (answer, code) in cases {
            assert_eq!(exit_code(&answer, true), code, "{answer}");
        }
        // An address that is none: the replica's refusal, a configuration error.
        let unaddressed = refused(
            "storage_unavailable",
            "the server's address: relative URL without a base",
        );
        assert_eq!(exit_code(&unaddressed, false), EXIT_CONFIG);
        assert_eq!(exit_code(&unaddressed, true), EXIT_FAILURE);
    }
}
