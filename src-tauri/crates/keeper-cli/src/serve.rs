//! `keeper-cli serve --state <dir>` (story 123.3, DR-5): the wire switched on
//! at a terminal, on a keeper-cli device's own state. It claims the state
//! (the marker), takes the state's lock (a second `serve` exits `3`), opens
//! one replica per `--database` as the verbs do and keeps them linked, and
//! serves `<state>/wire/wire.sock` until SIGINT or SIGTERM, under the wire's
//! rule (123.4, MA/AD-5) with its policy from flags read once at start:
//! `--domain` (the reach list, each a `(server, domain)` pair on the token's
//! server, CR-8) and `--writes refuse|apply`. A `serve` holds no `propose`
//! mode: nothing here can decide a proposal (DR-5, CR-7). With writes
//! refused, `--node-context` opts in to scoped evidence and one MCP command
//! for private memory proposals that await human review at HQ.
//! Before checking the reach list, `serve` keeps the person's domains from the
//! server (refreshing them periodically while serving) and holds each listed
//! domain's directory, as the app does.
//!
//! Beside the replica of each listed domain it keeps that domain's search
//! index ([`crate::search`]), which `graph.search` answers from, and fetches
//! the notes and plain texts that are only on the server for it.
//!
//! `--home <domain>` holds the organisation's domain for `app.home` alone: it
//! is opened and its directory followed, and it is handed to nothing else.
//!
//! Exit codes: `0` stopped by a signal; `2` `--writes propose`, or a `--home`
//! that is no `--database` or is a `--domain` too; `3` the state is not
//! keeper-cli's, is unsafe, is locked by another process, cannot be locked
//! here, its socket's place is refused, a `--domain` is not opened here or
//! may not be listed (MA/OQ-3), or the `--home` is not opened here or is not
//! the organisation's; `1` anything else.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::DomainKind;
use keeper_graph::module::DomainBinding;
use keeper_graph::wire_host::{eligibility, group_eligibility, GraphWireHost, HeldDomain};
use keeper_graph_api::SearchIndex;
use keeper_ports::Source;
use keeper_runtime::system_now_ms;
use keeper_runtime_api::{DomainRef, Listener, WirePolicy, WriteMode};
use keeper_wire::{Hooks, Limits, Server};
use keeper_wire_api::{DataLock, LockError};
use serde_json::json;

use crate::output::Printer;
use crate::search::Kept;
use crate::{EXIT_FAILURE, EXIT_OK, EXIT_PREREQUISITE};

/// `keeper-cli serve`'s arguments.
#[derive(clap::Args)]
pub struct Args {
    /// The keeper-cli state directory to serve.
    #[arg(long)]
    state: PathBuf,
    /// keeper-hq's base URL (`<url>/<database>` is the mount).
    #[arg(long)]
    url: String,
    /// A database to open and keep linked; repeat it for more.
    #[arg(long, required = true)]
    database: Vec<String>,
    /// The person's actor id: once, or once per `--database`.
    #[arg(long, required = true)]
    actor: Vec<String>,
    /// This device's client id: once, or once per `--database`.
    #[arg(long, required = true)]
    client: Vec<String>,
    /// A domain the socket reaches, on `--url`'s server; repeat it for more.
    /// None: the socket reaches no domain.
    #[arg(long)]
    domain: Vec<String>,
    /// A group's domain the socket reads, on `--url`'s server; repeat it for
    /// more. Programs read what every member put there and change nothing.
    /// None: the socket reads no group's domain.
    #[arg(long)]
    group_domain: Vec<String>,
    /// A group's domain whose inbox files (`inbox/` or `00-inbox/`) `files.text`
    /// may read as outside content, on `--url`'s server (D-103); repeat it for
    /// more. Exact domain name, never the general domain. Every program reaching
    /// this node's socket gets this text. None: only the person's own domain
    /// answers `files.text`.
    #[arg(long, value_name = "DOMAIN")]
    group_inbox_text: Vec<String>,
    /// The organisation's domain, read only to answer `app.home`: one of the
    /// `--database`s, no `--domain` and no `--group-domain`. Nothing else
    /// reaches or names it.
    /// None: `app.home` answers keeper's built-in defaults.
    #[arg(long)]
    home: Option<String>,
    /// How a write through the socket is treated: `refuse` or `apply`.
    #[arg(long, default_value = "refuse")]
    writes: String,
    /// Enable KCE evidence and MCP memory proposals for human review.
    /// Requires --writes refuse. Grants no access and applies no changes.
    #[arg(long)]
    node_context: bool,
}

/// `--writes propose`'s sentence (CR-7).
pub const PROPOSE_REFUSED: &str = "proposals made here could not be decided";

fn refuse(printer: &Printer, code: &str, detail: &str) -> u8 {
    let answer = json!({"ok": false, "error": code, "detail": detail});
    printer.answer(&answer, |_| detail.to_owned());
    EXIT_PREREQUISITE
}

/// Serve until a signal, and return the exit code.
pub fn main(mut args: Args, printer: &Printer) -> u8 {
    let writes = match args.writes.as_str() {
        "refuse" => WriteMode::Refuse,
        "apply" if args.node_context => {
            let detail = "--node-context requires --writes refuse";
            let answer = json!({"ok": false, "error": "invalid_writes", "detail": detail});
            printer.answer(&answer, |_| detail.to_owned());
            return crate::EXIT_CONFIG;
        }
        "apply" => WriteMode::Apply,
        "propose" => {
            let answer = json!({"ok": false, "error": "writes_propose", "detail": PROPOSE_REFUSED});
            printer.answer(&answer, |_| PROPOSE_REFUSED.to_owned());
            return crate::EXIT_CONFIG;
        }
        other => {
            let detail = format!("--writes is refuse or apply, not {other}");
            let answer = json!({"ok": false, "error": "invalid_writes", "detail": detail});
            printer.answer(&answer, |_| detail.clone());
            return crate::EXIT_CONFIG;
        }
    };
    if let Some(home) = &args.home {
        let detail = if !args.database.contains(home) {
            Some("--home names one of the --database domains")
        } else if args.domain.contains(home) || args.group_domain.contains(home) {
            Some("--home is read for app.home alone: it cannot also be a --domain or a --group-domain")
        } else {
            None
        };
        if let Some(detail) = detail {
            let answer = json!({"ok": false, "error": "invalid_home", "detail": detail});
            printer.answer(&answer, |_| detail.to_owned());
            return crate::EXIT_CONFIG;
        }
    }
    for name in &args.group_inbox_text {
        let detail = if !keeper_files_api::agent_write::is_domain_name(name) {
            Some(format!(
                "--group-inbox-text expects an exact domain name (3 to 56 lowercase letters and \
                 digits, starting with a letter), not {name:?}"
            ))
        } else if name == keeper_accounts_api::grant::GENERAL_DOMAIN
            || args.home.as_deref() == Some(name.as_str())
        {
            Some(format!(
                "--group-inbox-text never names the organisation's general domain ({name})"
            ))
        } else {
            None
        };
        if let Some(detail) = detail {
            let answer =
                json!({"ok": false, "error": "invalid_group_inbox_text", "detail": detail});
            printer.answer(&answer, |_| detail.clone());
            return crate::EXIT_CONFIG;
        }
    }
    if args.node_context {
        // Match the server identity sent by the launcher-bound MCP reader.
        let Ok(Some(server)) = keeper_ports::server::ServerUrl::parse(&args.url) else {
            let detail = "--node-context requires a valid HQ server URL";
            let answer = json!({"ok": false, "error": "invalid_url", "detail": detail});
            printer.answer(&answer, |_| detail.to_owned());
            return crate::EXIT_CONFIG;
        };
        args.url = server.as_str().to_owned();
    }
    if let Some(refusal) = crate::modes::Refusal::protection(crate::state::closed(&args.state)) {
        return refusal.print(printer);
    }
    if let Err(sentence) = crate::state::claim(&args.state) {
        return refuse(printer, "state_not_ours", &sentence);
    }
    let holder = format!("keeper-cli serve, pid {}", std::process::id());
    let lock = match DataLock::acquire(&args.state, &holder) {
        Ok(lock) => Arc::new(lock),
        Err(
            error @ (LockError::Held { .. } | LockError::Unsafe(_) | LockError::Unsupported { .. }),
        ) => {
            return refuse(printer, error.code(), &error.to_string());
        }
        Err(error) => {
            let answer = json!({"ok": false, "error": error.code(), "detail": error.to_string()});
            printer.answer(&answer, |_| error.to_string());
            return EXIT_FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let answer = json!({"ok": false, "error": "runtime", "detail": error.to_string()});
            printer.answer(&answer, |_| error.to_string());
            return EXIT_FAILURE;
        }
    };
    runtime.block_on(serve(args, writes, lock, printer))
}

/// Whether `domain`, held over `source`, may be listed: the replica's half,
/// then the domain's kind in the view kept under `state` (123.7, A-9, A-22 d).
fn listable(state: &Path, source: &Source, domain: &DomainRef) -> Result<(), String> {
    eligibility(source).map_err(|why| why.sentence().to_owned())?;
    keeper_accounts::listable_now(state, &domain.server, &domain.domain)
}

/// [`listable`] for a `--group-domain` (D-52): its directory names this
/// person, and its kind is a group's.
fn group_listable(state: &Path, source: &Source, domain: &DomainRef) -> Result<(), String> {
    group_eligibility(source).map_err(|why| why.sentence().to_owned())?;
    keeper_accounts::group_listable_now(state, &domain.server, &domain.domain)
}

/// The domains of `bindings` whose replicas opened.
fn held_domains(bindings: &[DomainBinding]) -> Vec<HeldDomain> {
    bindings
        .iter()
        .filter_map(|b| {
            Some(HeldDomain {
                domain: DomainRef::new(&b.server, &b.database),
                source: b.source.as_ref().ok()?.clone(),
            })
        })
        .collect()
}

/// The wire's host over `held`, asking the domain's kind at every call.
fn wire_host(state: &Path, policy: WirePolicy, held: Vec<HeldDomain>) -> GraphWireHost {
    let (kept, kept_groups) = (state.to_path_buf(), state.to_path_buf());
    GraphWireHost::new(
        move || policy.clone(),
        held,
        move |d: &DomainRef| keeper_accounts::listable_now(&kept, &d.server, &d.domain),
        state.to_path_buf(),
        Arc::new(system_now_ms),
    )
    .with_groups(move |d: &DomainRef| {
        keeper_accounts::group_listable_now(&kept_groups, &d.server, &d.domain)
    })
}

async fn serve(args: Args, writes: WriteMode, lock: Arc<DataLock>, printer: &Printer) -> u8 {
    let token = std::env::var("KEEPER_GRAPH_TOKEN")
        .ok()
        .filter(|t| !t.is_empty());
    let (_, bindings) = match crate::graph::open_domains_unsubscribed(
        &args.state,
        &args.url,
        &args.database,
        &args.actor,
        &args.client,
        args.node_context,
    ) {
        Ok(opened) => opened,
        Err(answer) => {
            printer.answer(&answer, |a| {
                a["detail"].as_str().unwrap_or_default().to_owned()
            });
            return crate::EXIT_CONFIG;
        }
    };
    // `--home`'s domain leaves the list here: no module, `app.domains` or
    // wire host below is given it, so nothing but `app.home` can reach it.
    let (home, bindings): (Vec<DomainBinding>, Vec<DomainBinding>) = bindings
        .into_iter()
        .partition(|b| args.home.as_deref() == Some(b.database.as_str()));
    let held = held_domains(&bindings);
    let home_held = held_domains(&home);
    // The reach list, checked once here and again at every call (MA/OQ-3):
    // the replica's half, then the domain's kind (123.7, A-9, A-22 d).
    let undiscovered = match token.as_deref() {
        Some(tok) => {
            let (state, url, tok) = (args.state.clone(), args.url.clone(), tok.to_owned());
            match tokio::task::spawn_blocking(move || {
                crate::reach::keep_discovered(&state, &url, &tok)
            })
            .await
            {
                Ok(Ok(())) => None,
                Ok(Err(why)) => Some(why),
                Err(error) => Some(error.to_string().into()),
            }
        }
        None => None,
    };
    let removed = undiscovered.as_ref().is_some_and(|why| why.removed);
    let discovery_error = undiscovered.map(|why| why.sentence);
    let refs = |names: &[String]| -> Vec<DomainRef> {
        names.iter().map(|n| DomainRef::new(&args.url, n)).collect()
    };
    let (listed_refs, group_refs) = (refs(&args.domain), refs(&args.group_domain));
    // The home's documents are rows of its directory unit, its one unit. It
    // is not waited for: `app.home` answers once they are here.
    let home_refs: Vec<DomainRef> = home_held.iter().map(|h| h.domain.clone()).collect();
    crate::reach::follow_directory(&home_held, &home_refs, Duration::ZERO).await;
    crate::reach::follow_directory(&held, &listed_refs, crate::reach::DIRECTORY_WAIT).await;
    // A group's directory is not waited for: the rule is asked at every call.
    crate::reach::follow_directory(&held, &group_refs, Duration::ZERO).await;
    if let Some(name) = &args.home {
        // Neither a file that does not open nor a server that does not answer
        // keeps the node's own domains from being served.
        if let Some(Err(error)) = home.first().map(|b| b.source.as_ref()) {
            eprintln!("warning: {name} did not open, so app.home has no answer: {error}");
        }
        match crate::home::kind_of(&args.state, &args.url, name) {
            Some(DomainKind::General) => {}
            Some(DomainKind::Personal | DomainKind::Group) => {
                let detail =
                    format!("{name} cannot be the home: it is not the organisation's domain");
                return refuse(printer, "home_refused", &detail);
            }
            // Asked again at every call: the node serves without it.
            None => eprintln!(
                "warning: what kind of domain {name} is is not known here yet, so app.home answers keeper's defaults"
            ),
        }
    }
    let mut listed = Vec::with_capacity(args.domain.len());
    for (name, pair) in args.domain.iter().zip(listed_refs) {
        let refusal = match held.iter().find(|h| h.domain == pair) {
            None => Some(format!("{name} cannot be served: it is not opened here")),
            Some(h) => listable(&args.state, &h.source, &pair).err().map(|why| {
                match (why == keeper_accounts::NotListable::KindUnknown.sentence(), discovery_error.as_deref()) {
                    (true, Some(err)) => format!("{name} cannot be served: {why} (the server's list of domains could not be read: {err})"),
                    _ => format!("{name} cannot be served: {why}"),
                }
            }),
        };
        if let Some(detail) = refusal {
            return refuse(printer, "not_listable", &detail);
        }
        listed.push(pair);
    }
    // What a group does (its members, its kind) never keeps the person's own
    // domains from being served: one that may not be read now is named here,
    // and asked again at every call (D-52).
    for (name, pair) in args.group_domain.iter().zip(&group_refs) {
        let Some(h) = held.iter().find(|h| h.domain == *pair) else {
            let detail = format!("{name} cannot be served: it is not opened here");
            return refuse(printer, "not_listable", &detail);
        };
        if let Err(why) = group_listable(&args.state, &h.source, pair) {
            eprintln!("warning: {name} is not served now: {why}");
        }
    }
    let mut group_inbox_text = std::collections::BTreeSet::new();
    for name in &args.group_inbox_text {
        if !group_inbox_text.insert(name.clone()) {
            continue;
        }
        if crate::home::kind_of(&args.state, &args.url, name) == Some(DomainKind::General) {
            let detail = format!(
                "{name} cannot be given to --group-inbox-text: it is the organisation's general \
                 domain"
            );
            return refuse(printer, "group_inbox_text_refused", &detail);
        }
        let pair = DomainRef::new(&args.url, name);
        if !held.iter().any(|h| h.domain == pair) {
            eprintln!("warning: --group-inbox-text names {name}, which this node does not hold");
        } else if !args.group_domain.contains(name) {
            eprintln!(
                "warning: --group-inbox-text names {name}, which is not listed as a --group-domain"
            );
        }
    }
    let policy = WirePolicy {
        listener: Listener::Serve,
        domains: listed,
        group_domains: group_refs,
        writes,
        surfaces: false,
        web: false,
    };
    // Only listed domains subscribe graph, jobs and files units (F-123-4):
    // an unlisted `--database` subscribes nothing, and a refused `--domain`
    // exited above before any of these ran.
    let sources_of = |listed: &[DomainRef]| -> Vec<Source> {
        held.iter()
            .filter(|h| listed.contains(&h.domain))
            .map(|h| h.source.clone())
            .collect()
    };
    let listed_sources = sources_of(&policy.listed());
    // The context engine is the person's own domain's: a group's beside it
    // neither takes its place nor stops it.
    #[cfg(feature = "native-kce")]
    let own_sources = sources_of(&policy.domains);
    let listed_names: Vec<String> = policy.listed().into_iter().map(|d| d.domain).collect();
    for (domain, subscribed) in keeper_graph::client::follow(&listed_sources, &listed_names) {
        if let Err(error) = subscribed {
            tracing::info!(%domain, %error, "graph: a domain's graph is not subscribed");
        }
    }
    let organisation = home_held.first().map(|held| held.source.clone());
    let home: keeper_runtime::HomeProvider = if args.home.is_some() && home_held.is_empty() {
        Arc::new(|| None)
    } else {
        let sources = home_held.into_iter().map(|h| h.source);
        let sources = sources.chain(listed_sources.iter().cloned()).collect();
        crate::home::provider(&args.state, Some(&args.url), sources)
    };
    let jobs = crate::jobs::bindings_over(&args.state, &args.url, &listed_sources);
    let files =
        crate::files::bindings_over(&args.state, &args.url, &listed_sources, token.as_deref());
    let door = crate::shut::door_over(&args.state, &args.url, &listed_sources, token.as_deref());
    let host = wire_host(&args.state, policy, held).behind(door.clone());
    let config = crate::graph::serve_config(&args.state);
    // The index of what the socket reaches, and of nothing else opened here;
    // none where the server no longer knows this device.
    let indexes = {
        let (state, url) = (args.state.clone(), args.url.clone());
        let (sources, token) = (listed_sources.clone(), token.clone());
        let organisation = organisation.clone();
        let opened = tokio::task::spawn_blocking(move || {
            let kept = Kept::of(&state, &url, &sources, organisation, token.as_deref());
            match removed {
                true => kept.removed(),
                false => kept.open(),
            }
            Arc::new(kept)
        });
        opened.await.ok()
    };
    let search = indexes.clone().map(|i| i as Arc<dyn SearchIndex>);
    let dispatch = match crate::compose::serve(
        config,
        &args.url,
        home,
        bindings,
        jobs,
        files,
        Arc::new(host),
        args.node_context,
        search,
        organisation,
        group_inbox_text,
        &door,
    ) {
        Ok(dispatch) => Arc::new(dispatch),
        Err(error) => {
            let answer =
                json!({"ok": false, "error": "start_refused", "detail": error.to_string()});
            printer.answer(&answer, |_| error.to_string());
            return EXIT_PREREQUISITE;
        }
    };
    // Install the handlers before the socket exists and before the serving
    // line is printed: a supervisor that sends SIGTERM as soon as it reads
    // that line must get a clean stop (exit 0, socket unlinked), not the
    // default action.
    let stop = stop_signal();
    #[cfg(feature = "native-kce")]
    let dispatch = {
        let wire: Arc<dyn keeper_wire::Dispatch> = dispatch;
        let url = args.url.clone();
        let context = if args.node_context && own_sources.len() == 1 {
            let source = own_sources[0].clone();
            let (door, server, of) = (door.clone(), url.clone(), source.clone());
            let (door_filter, server_filter, of_filter) =
                (door.clone(), server.clone(), of.clone());
            let marks = move |was: Option<&keeper_hq_client::kce::Mark>, patience| {
                let now = door.left_out(&server, &of, patience).ok()??;
                let stands = was.is_none_or(|was| {
                    let was = was.what.downcast_ref::<keeper_private::LeftOut>();
                    was.is_some_and(|was| was.covers(&now))
                });
                stands.then(|| keeper_hq_client::kce::Mark {
                    digest: now.digest(),
                    what: Arc::new(now),
                })
            };
            let without = move |answer: serde_json::Value| {
                use keeper_hq_client::kce::NoAnswer;
                match door_filter.without(&server_filter, &of_filter, answer) {
                    Ok(filtered) => Ok(filtered),
                    Err(keeper_ports::ReplicaError::Remote { code, .. })
                        if code == keeper_private::BEHIND =>
                    {
                        Err(NoAnswer::StillFetching)
                    }
                    Err(_) => Err(NoAnswer::Unavailable),
                }
            };
            let source = move || Some((url.clone(), source.clone()));
            keeper_hq_client::kce::Context::configured_with_filter(source, marks, without)
        } else {
            None
        };
        if let Some(context) = context {
            keeper_wire::with_context(wire, move || {
                let mut session = context.session();
                Box::new(move |op, input| {
                    use keeper_hq_client::kce::NoAnswer;
                    use keeper_wire::NoContext;
                    session.call(op, input).map_err(|why| match why {
                        NoAnswer::StillFetching => NoContext::StillFetching,
                        NoAnswer::Unavailable => NoContext::Unavailable,
                    })
                })
            })
        } else {
            wire
        }
    };
    let server = match Server::start(lock, dispatch, Limits::default(), Hooks::default()) {
        Ok(server) => server,
        Err(error) => return refuse(printer, error.code(), &error.to_string()),
    };
    let socket = server.socket().display().to_string();
    printer.answer(&json!({"ok": true, "serving": socket}), |_| {
        format!("keeper-cli is serving {socket}; stop it with Ctrl-C")
    });
    let rediscovery = token.map(|tok| {
        let (state, url) = (args.state.clone(), args.url.clone());
        let indexes = indexes.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(crate::reach::REDISCOVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                let (state, url, tok) = (state.clone(), url.clone(), tok.clone());
                let indexes = indexes.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let kept = crate::reach::keep_discovered(&state, &url, &tok);
                    if let Some(indexes) = indexes {
                        indexes.discovered(&kept);
                    }
                })
                .await;
            }
        })
    });
    stop.await;
    if let Some(task) = rediscovery {
        task.abort();
    }
    server.stop().await;
    // Before the replicas it follows close.
    if let Some(indexes) = indexes {
        let _ = tokio::task::spawn_blocking(move || indexes.stop()).await;
    }
    EXIT_OK
}

/// Register SIGINT and SIGTERM now; the returned future resolves on either.
fn stop_signal() -> impl Future<Output = ()> {
    use tokio::signal::unix::{signal, SignalKind};
    let handlers = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    );
    async move {
        let (Ok(mut interrupt), Ok(mut terminate)) = handlers else {
            // No signal handler: serve until killed.
            std::future::pending::<()>().await;
            return;
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt as _;

    use keeper_accounts::{DomainsVm, NotListable};
    use keeper_accounts_api::discovery::DomainEntry;
    use keeper_ports::server::ServerUrl;
    use keeper_ports::{Replica, ReplicaSpec, RowOp};
    use keeper_replica::SyncularReplica;
    use keeper_testkit::scripted::Scripted;
    use keeper_wire_api::client::Client;
    use serde_json::Value;

    use super::*;

    const URL: &str = "http://127.0.0.1:9/";

    /// A replica of `db` whose directory reached this device and names `a1`
    /// alone: the replica's half of the rule passes.
    fn synced(state: &Path, db: &str) -> Source {
        let raw = SyncularReplica::open(ReplicaSpec {
            database: db.to_owned(),
            path: state.join(format!("{db}.sqlite")),
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .unwrap();
        let scripted = Arc::new(Scripted::new(Arc::new(raw)));
        scripted.set_granted(&[db]);
        let Value::Object(values) = json!({
            "id": "a1", "kind": "person", "display_name": "a1", "family": null, "dir": db,
            "created_at_ms": 1, "author_actor": "server", "author_client": "server",
        }) else {
            unreachable!()
        };
        scripted
            .mutate(vec![RowOp::Upsert {
                table: "actors".to_owned(),
                values,
                base_version: None,
            }])
            .unwrap();
        Source {
            database: db.to_owned(),
            replica: scripted,
            actor: "a1".to_owned(),
            client: "c1".to_owned(),
        }
    }

    /// Keep the accounts view for [`URL`] under `state`, as keeper-core does.
    fn keep(state: &Path, kinds: &[(&str, DomainKind)], at_ms: i64) {
        let entries: Vec<DomainEntry> = kinds
            .iter()
            .map(|(name, kind)| DomainEntry {
                name: (*name).to_owned(),
                mount: format!("/{name}"),
                kind: *kind,
                display_name: (*name).to_owned(),
                replaced_repository: None,
                graph_root: None,
                files_writes: None,
                store: None,
                delegated_keys: None,
                program_locators: false,
                saved_panels_outside: false,
            })
            .collect();
        let mut view = DomainsVm::default();
        view.discovered(&entries, at_ms);
        let server = ServerUrl::parse(URL).unwrap().unwrap();
        let path = keeper_accounts::kept_view_path(state, &server);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(&view).unwrap()).unwrap();
    }

    /// 123.7-AC4 and AC7 (accounts), over a real socket on the composition
    /// `serve` builds: with three domains whose replicas would all be listed,
    /// only the person's personal domain is offered and answers a read; a
    /// group's and the general domain answer the bytes of an unknown id,
    /// each refused with its own reason; and the personal domain, made a
    /// group's in the kept view, answers `NOT_FOUND` at the next call.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_person_s_personal_domain_is_reached_and_at_every_call() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        std::fs::set_permissions(state, std::fs::Permissions::from_mode(0o700)).unwrap();
        keep(
            state,
            &[
                ("mine", DomainKind::Personal),
                ("team", DomainKind::Group),
                ("org", DomainKind::General),
            ],
            1,
        );
        let names = ["mine", "team", "org"];
        let sources: Vec<Source> = names.iter().map(|db| synced(state, db)).collect();
        let held: Vec<HeldDomain> = sources
            .iter()
            .map(|source| HeldDomain {
                domain: DomainRef::new(URL, &source.database),
                source: source.clone(),
            })
            .collect();
        for h in &held {
            assert!(eligibility(&h.source).is_ok(), "{}", h.domain.domain);
        }
        // The start-time check refuses what the per-call rule refuses.
        let refused: Vec<Option<String>> = held
            .iter()
            .map(|h| listable(state, &h.source, &h.domain).err())
            .collect();
        assert_eq!(
            refused,
            [
                None,
                Some(NotListable::Group.sentence().to_owned()),
                Some(NotListable::General.sentence().to_owned()),
            ]
        );

        let policy = WirePolicy {
            listener: Listener::Serve,
            domains: held.iter().map(|h| h.domain.clone()).collect(),
            group_domains: Vec::new(),
            writes: WriteMode::Refuse,
            surfaces: false,
            web: false,
        };
        let host = Arc::new(wire_host(state, policy, held));
        for (name, reason) in [
            ("team", NotListable::Group.sentence()),
            ("org", NotListable::General.sentence()),
        ] {
            assert_eq!(
                keeper_runtime_api::WireHost::eligible(&*host, &DomainRef::new(URL, name)),
                Err(reason.to_owned())
            );
        }
        let bindings = sources
            .into_iter()
            .map(|source| DomainBinding {
                server: URL.to_owned(),
                database: source.database.clone(),
                actor: source.actor.clone(),
                client: source.client.clone(),
                source: Ok(source),
            })
            .collect();
        let (runtime, _) = crate::compose::build(
            crate::graph::serve_config(state),
            Some(URL),
            bindings,
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        let dispatch = Arc::new(runtime.wire_dispatcher(host));
        let lock = Arc::new(DataLock::acquire(state, "serve test").unwrap());
        let server = Server::start(lock, dispatch, Limits::default(), Hooks::default()).unwrap();
        let client = Client::connect(state, "test").await.unwrap();

        let unknown = client
            .call("nope.nothing", json!({}), Default::default())
            .await
            .unwrap_err();
        let read = |name: &'static str| {
            let client = &client;
            async move {
                client
                    .call(
                        "accounts.domains",
                        json!({"target": {"server": URL, "domain": name}}),
                        Default::default(),
                    )
                    .await
            }
        };
        let offered = |answer: Value| -> Vec<String> {
            answer["domains"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["domain"].as_str().unwrap().to_owned())
                .collect()
        };

        let domains = client
            .call("app.domains", json!({}), Default::default())
            .await
            .unwrap();
        assert_eq!(offered(domains), ["mine"]);
        let mine = read("mine").await.unwrap();
        assert_eq!(mine["domains"][0]["name"], "mine");
        assert_eq!(mine["domains"][0]["kind"], "personal");
        assert_eq!(mine["domains"].as_array().unwrap().len(), 1);
        for name in ["team", "org"] {
            assert_eq!(read(name).await.unwrap_err(), unknown, "{name}");
        }

        keep(state, &[("mine", DomainKind::Group)], 2);
        assert_eq!(read("mine").await.unwrap_err(), unknown);
        let domains = client
            .call("app.domains", json!({}), Default::default())
            .await
            .unwrap();
        assert!(offered(domains).is_empty());

        drop(client);
        server.stop().await;
    }

    /// 123.7-AC4 and AC7 (jobs), over a real socket on keeper-cli's list:
    /// `jobs.ls` answers for the listed domain; for a held domain that is
    /// not listed, and for no domain at all, it answers the bytes of an
    /// unknown id; `jobs.submit` is `REFUSED` under `refuse`, `REFUSED`
    /// (`no_proposal_form`) under `propose` with nothing queued or sent, and
    /// under `apply` it submits (the server accepts it); an unlisted domain's
    /// submit is an unknown id under `apply` too. The jobs module has no
    /// `decide` or `secret` operation to be absent.
    #[tokio::test(flavor = "multi_thread")]
    async fn jobs_answer_a_listed_domain_and_follow_the_write_matrix() {
        use keeper_jobs::module::JobsBinding;
        use keeper_jobs::Jobs;
        use keeper_testkit::jobs::{JobsServer, Role};
        use keeper_wire_api::Code;

        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        std::fs::set_permissions(state, std::fs::Permissions::from_mode(0o700)).unwrap();
        keep(
            state,
            &[
                ("mine", DomainKind::Personal),
                ("hidden", DomainKind::Personal),
            ],
            1,
        );
        let names = ["mine", "hidden"];
        let held: Vec<HeldDomain> = names
            .iter()
            .map(|db| HeldDomain {
                domain: DomainRef::new(URL, *db),
                source: synced(state, db),
            })
            .collect();
        let mode = Arc::new(std::sync::Mutex::new(WriteMode::Refuse));
        let policy = {
            let mode = Arc::clone(&mode);
            move || WirePolicy {
                listener: Listener::App,
                domains: vec![DomainRef::new(URL, "mine")],
                group_domains: Vec::new(),
                writes: *mode.lock().unwrap(),
                surfaces: false,
                web: false,
            }
        };
        let kept = state.to_path_buf();
        let host = Arc::new(GraphWireHost::new(
            policy,
            held,
            move |d: &DomainRef| keeper_accounts::listable_now(&kept, &d.server, &d.domain),
            state.to_path_buf(),
            Arc::new(system_now_ms),
        ));
        // Each domain's jobs on a jobs server that judges as keeper-hq does:
        // the hidden one would answer too, were it reached.
        let servers: Vec<JobsServer> = names.iter().map(|db| JobsServer::new(db)).collect();
        let jobs = servers
            .iter()
            .zip(names)
            .map(|(server, db)| JobsBinding {
                server: URL.to_owned(),
                jobs: Jobs::new(
                    server.device("a1", "c1", Role::Editor).0,
                    &state.join(format!("{db}.jobs")),
                ),
            })
            .collect();
        let (runtime, _) = crate::compose::build(
            crate::graph::serve_config(state),
            Some(URL),
            Vec::new(),
            jobs,
            Vec::new(),
        )
        .unwrap();
        let dispatch = Arc::new(runtime.wire_dispatcher(host));
        let lock = Arc::new(DataLock::acquire(state, "serve test").unwrap());
        let server = Server::start(lock, dispatch, Limits::default(), Hooks::default()).unwrap();
        let client = Client::connect(state, "test").await.unwrap();
        let call = |id: &'static str, input: Value| {
            let client = &client;
            async move { client.call(id, input, Default::default()).await }
        };
        let target = |name: &str| json!({"server": URL, "domain": name});
        let submit = |name: &str| {
            json!({"target": target(name), "kind": "test.annotate",
                   "input": {"refs": [], "params": {"tag": "x"}}})
        };

        let unknown = call("nope.nothing", json!({})).await.unwrap_err();
        let listed = call("jobs.ls", json!({"target": target("mine")}))
            .await
            .unwrap();
        assert_eq!(listed["domains"][0]["domain"], "mine", "{listed}");
        assert_eq!(listed["domains"].as_array().unwrap().len(), 1);
        for name in ["hidden", "nowhere"] {
            let answer = call("jobs.ls", json!({"target": target(name)})).await;
            assert_eq!(answer.unwrap_err(), unknown, "{name}");
        }

        let refused = call("jobs.submit", submit("mine")).await.unwrap_err();
        assert_eq!(refused.code, Code::Refused, "{refused:?}");
        *mode.lock().unwrap() = WriteMode::Propose;
        let proposed = call("jobs.submit", submit("mine")).await.unwrap_err();
        assert_eq!(proposed.code, Code::Refused, "{proposed:?}");
        assert_eq!(proposed.reason.as_deref(), Some("no_proposal_form"));
        let after = call("jobs.ls", json!({"target": target("mine")}))
            .await
            .unwrap();
        assert_eq!(after["domains"][0]["jobs"], json!([]), "{after}");
        assert_eq!(after["domains"][0]["pending"], json!([]), "{after}");

        *mode.lock().unwrap() = WriteMode::Apply;
        let sent = call("jobs.submit", submit("mine")).await.unwrap();
        assert_eq!(sent["outcome"], "accepted", "{sent}");
        assert_eq!(sent["domain"], "mine");
        assert!(servers[0].job(sent["job_id"].as_str().unwrap()).is_some());
        let hidden = call("jobs.submit", submit("hidden")).await.unwrap_err();
        assert_eq!(hidden, unknown);

        drop(client);
        server.stop().await;
    }

    /// 123.7-AC4 and AC7 (files), over a real socket on keeper-cli's list:
    /// `files.drives` answers for the listed domain; for a held domain that
    /// is not listed, and for no domain at all, it answers the bytes of an
    /// unknown id; a wire caller may not name where `files.get` writes a
    /// copy, nor a device path for `files.put` to read (its bytes come
    /// inline), nor make a put a proposal itself, in any mode; `files.put`
    /// is `REFUSED` under `refuse`; under `propose` it is proposed through
    /// `files.propose`, which needs the store (none here: `UNAVAILABLE`, and
    /// nothing queued or recorded; `files::tests` proposes against one);
    /// under `apply` it puts its inline bytes (queued: no store here); an
    /// unlisted domain's put is an unknown id under `apply` too.
    #[tokio::test(flavor = "multi_thread")]
    async fn files_answer_a_listed_domain_and_follow_the_write_matrix() {
        use keeper_accounts_api::Role;
        use keeper_files::module::{FilesBinding, Opener};
        use keeper_files::{Files, Layout};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use keeper_wire_api::Code;

        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        std::fs::set_permissions(state, std::fs::Permissions::from_mode(0o700)).unwrap();
        keep(
            state,
            &[
                ("mine", DomainKind::Personal),
                ("hidden", DomainKind::Personal),
            ],
            1,
        );
        let names = ["mine", "hidden"];
        let held: Vec<HeldDomain> = names
            .iter()
            .map(|db| HeldDomain {
                domain: DomainRef::new(URL, *db),
                source: synced(state, db),
            })
            .collect();
        let mode = Arc::new(std::sync::Mutex::new(WriteMode::Refuse));
        let policy = {
            let mode = Arc::clone(&mode);
            move || WirePolicy {
                listener: Listener::App,
                domains: vec![DomainRef::new(URL, "mine")],
                group_domains: Vec::new(),
                writes: *mode.lock().unwrap(),
                surfaces: false,
                web: false,
            }
        };
        let kept = state.to_path_buf();
        let host = Arc::new(GraphWireHost::new(
            policy,
            held,
            move |d: &DomainRef| keeper_accounts::listable_now(&kept, &d.server, &d.domain),
            state.to_path_buf(),
            Arc::new(system_now_ms),
        ));
        // Each domain's drive on a files server that judges as keeper-hq
        // does: the hidden one would answer too, were it reached.
        let layout = |db: &str| Layout::under(&state.join(format!("{db}.files")));
        let files: Vec<FilesBinding> = names
            .iter()
            .map(|db| {
                let server = FilesServer::new(db);
                server.create_drive("owner", "notes");
                let replica = FilesReplica::new(server, "a1", "c1", Role::Editor);
                for unit in keeper_files::units(db, "a1", "c1") {
                    replica.subscribe(unit).unwrap();
                }
                replica.pull();
                let source = replica.source(db);
                let first = Files::new(URL, source.clone(), None, &layout(db)).unwrap();
                first.subscribe_drives().unwrap();
                replica.pull();
                let at = layout(db);
                let open: Opener = Arc::new(move || {
                    Files::new(URL, source.clone(), None, &at).map_err(|e| e.to_string())
                });
                FilesBinding {
                    server: URL.to_owned(),
                    domain: (*db).to_owned(),
                    open,
                }
            })
            .collect();
        let (runtime, _) = crate::compose::build(
            crate::graph::serve_config(state),
            Some(URL),
            Vec::new(),
            Vec::new(),
            files,
        )
        .unwrap();
        let dispatch = Arc::new(runtime.wire_dispatcher(host));
        let lock = Arc::new(DataLock::acquire(state, "serve test").unwrap());
        let server = Server::start(lock, dispatch, Limits::default(), Hooks::default()).unwrap();
        let client = Client::connect(state, "test").await.unwrap();
        let call = |id: &'static str, input: Value| {
            let client = &client;
            async move { client.call(id, input, Default::default()).await }
        };
        let target = |name: &str| json!({"server": URL, "domain": name});
        let secret = state.join("secret.txt");
        std::fs::write(&secret, b"a file of this device").unwrap();
        let put = |name: &str| {
            json!({"target": target(name), "content": "cHV0IG92ZXIgdGhlIHNvY2tldA==",
                   "drive": "notes", "path": "p.txt"})
        };
        let queued = |db: &str| layout(db).queue_file.exists();

        let unknown = call("nope.nothing", json!({})).await.unwrap_err();
        let listed = call("files.drives", json!({"target": target("mine")}))
            .await
            .unwrap();
        assert_eq!(listed["drives"][0]["name"], "notes", "{listed}");
        assert_eq!(listed["at"]["domain"], "mine", "{listed}");
        for name in ["hidden", "nowhere"] {
            let answer = call("files.drives", json!({"target": target(name)})).await;
            assert_eq!(answer.unwrap_err(), unknown, "{name}");
        }
        let out = state.join("copy.txt");
        let get = json!({"target": target("mine"), "drive": "notes", "path": "p.txt",
                         "out": out.to_str().unwrap()});
        let forbidden = call("files.get", get).await.unwrap_err();
        assert_eq!(forbidden.code, Code::InvalidArgument, "{forbidden:?}");
        assert_eq!(forbidden.field.as_deref(), Some("/out"), "{forbidden:?}");
        assert!(!out.exists(), "a wire caller chose where a copy is written");

        let refused = call("files.put", put("mine")).await.unwrap_err();
        assert_eq!(refused.code, Code::Refused, "{refused:?}");
        *mode.lock().unwrap() = WriteMode::Propose;
        let proposed = call("files.put", put("mine")).await.unwrap_err();
        assert_eq!(proposed.code, Code::Unavailable, "{proposed:?}");
        // A proposal from the wire carries at most 768 KiB inline (its
        // base64, 1 MiB): one put never fills the open bytes (DR-11).
        let sized = |base64_len: usize| {
            let mut input = put("mine");
            input["content"] = json!("A".repeat(base64_len));
            input
        };
        let at_bound = call("files.put", sized(1024 * 1024)).await.unwrap_err();
        assert_eq!(at_bound.code, Code::Unavailable, "{at_bound:?}");
        let over = call("files.put", sized(1024 * 1024 + 4)).await.unwrap_err();
        assert_eq!(over.code, Code::InvalidArgument, "{over:?}");
        assert_eq!(over.field.as_deref(), Some("/content"), "{over:?}");
        assert!(!queued("mine"), "a proposed put reached the queue");
        assert!(
            keeper_graph::wire_host::read_record(state).is_empty(),
            "a proposal that was not made is recorded"
        );

        *mode.lock().unwrap() = WriteMode::Apply;
        // A device path is never the wire's to name, nor a proposal's
        // reviewers, nor a change set the person decides in bulk: refused
        // before anything is read or queued.
        for (field, value) in [
            ("file", json!(secret.to_str().unwrap())),
            ("propose", json!(true)),
            ("reviewers", json!(["a1"])),
            ("change_set", json!("01JCHANGESET0000000000000")),
        ] {
            let mut input = put("mine");
            if field == "file" {
                // Its bytes only at that path: without the rule it is read.
                input.as_object_mut().unwrap().remove("content");
            }
            input[field] = value;
            let forbidden = call("files.put", input).await.unwrap_err();
            assert_eq!(forbidden.code, Code::InvalidArgument, "{forbidden:?}");
            assert_eq!(
                forbidden.field.as_deref(),
                Some(format!("/{field}").as_str()),
                "{forbidden:?}"
            );
        }
        assert!(!queued("mine"), "a forbidden put reached the queue");
        let mut joined = put("mine");
        joined["change_set"] = json!("01JCHANGESET0000000000000");
        let forbidden = call("files.propose", joined).await.unwrap_err();
        assert_eq!(forbidden.code, Code::InvalidArgument, "{forbidden:?}");
        assert_eq!(forbidden.field.as_deref(), Some("/change_set"));
        let sent = call("files.put", put("mine")).await.unwrap();
        assert_eq!(sent["outcome"], "queued", "{sent}");
        assert_eq!(sent["at"]["domain"], "mine");
        assert!(queued("mine"));
        // Applied, not proposed: the wire proposal's bound does not apply.
        let mut large = sized(1024 * 1024 + 4);
        // A waiting new file is not dropped for another of its name, whoever made it.
        let taken = call("files.put", large.clone()).await.unwrap_err();
        assert_eq!(taken.reason.as_deref(), Some("files.exists"), "{taken:?}");
        large["path"] = json!("large.txt");
        let big = call("files.put", large).await.unwrap();
        assert_eq!(big["outcome"], "queued", "{big}");
        let queue = std::fs::read_to_string(layout("mine").queue_file).unwrap();
        assert!(
            !queue.contains("secret.txt"),
            "the wire's put read a device path: {queue}"
        );
        let hidden = call("files.put", put("hidden")).await.unwrap_err();
        assert_eq!(hidden, unknown);
        assert!(!queued("hidden"));

        drop(client);
        server.stop().await;
    }
}
