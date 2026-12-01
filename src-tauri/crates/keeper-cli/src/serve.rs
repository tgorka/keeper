//! `keeper-cli serve --state <dir>` (story 123.3, DR-5): the wire switched on
//! at a terminal, on a keeper-cli device's own state. It claims the state
//! (the marker), takes the state's lock (a second `serve` exits `3`), opens
//! one replica per `--database` as the verbs do and keeps them linked, and
//! serves `<state>/wire/wire.sock` until SIGINT or SIGTERM, under the wire's
//! rule (123.4, MA/AD-5) with its policy from two flags read once at start:
//! `--domain` (the reach list, each a `(server, domain)` pair on the token's
//! server, CR-8) and `--writes refuse|apply`. A `serve` holds no `propose`
//! mode: nothing here can decide a proposal (DR-5, CR-7).
//!
//! Exit codes: `0` stopped by a signal; `2` `--writes propose`; `3` the
//! state is not keeper-cli's, is unsafe, is locked by another process,
//! cannot be locked here, its socket's place is refused, or a `--domain` is
//! not opened here or may not be listed (MA/OQ-3); `1` anything else.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_graph::wire_host::{eligibility, GraphWireHost, HeldDomain};
use keeper_ports::Source;
use keeper_runtime::system_now_ms;
use keeper_runtime_api::{DomainRef, Listener, WirePolicy, WriteMode};
use keeper_wire::{Hooks, Limits, Server};
use keeper_wire_api::{DataLock, LockError};
use serde_json::json;

use crate::output::Printer;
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
    /// How a write through the socket is treated: `refuse` or `apply`.
    #[arg(long, default_value = "refuse")]
    writes: String,
}

/// `--writes propose`'s sentence (CR-7).
pub const PROPOSE_REFUSED: &str = "proposals made here could not be decided";

fn refuse(printer: &Printer, code: &str, detail: &str) -> u8 {
    let answer = json!({"ok": false, "error": code, "detail": detail});
    printer.answer(&answer, |_| detail.to_owned());
    EXIT_PREREQUISITE
}

/// Serve until a signal, and return the exit code.
pub fn main(args: Args, printer: &Printer) -> u8 {
    let writes = match args.writes.as_str() {
        "refuse" => WriteMode::Refuse,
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

/// The wire's host over `held`, asking the domain's kind at every call.
fn wire_host(state: &Path, policy: WirePolicy, held: Vec<HeldDomain>) -> GraphWireHost {
    let kept = state.to_path_buf();
    GraphWireHost::new(
        move || policy.clone(),
        held,
        move |d: &DomainRef| keeper_accounts::listable_now(&kept, &d.server, &d.domain),
        state.to_path_buf(),
        Arc::new(system_now_ms),
    )
}

async fn serve(args: Args, writes: WriteMode, lock: Arc<DataLock>, printer: &Printer) -> u8 {
    let (_, bindings) = match crate::graph::open_domains(
        &args.state,
        &args.url,
        &args.database,
        &args.actor,
        &args.client,
    ) {
        Ok(opened) => opened,
        Err(answer) => {
            printer.answer(&answer, |a| {
                a["detail"].as_str().unwrap_or_default().to_owned()
            });
            return crate::EXIT_CONFIG;
        }
    };
    let held: Vec<HeldDomain> = bindings
        .iter()
        .filter_map(|b| {
            let source = b.source.as_ref().ok()?;
            Some(HeldDomain {
                domain: DomainRef::new(&b.server, &b.database),
                source: source.clone(),
            })
        })
        .collect();
    // The reach list, checked once here and again at every call (MA/OQ-3):
    // the replica's half, then the domain's kind (123.7, A-9, A-22 d).
    let mut listed = Vec::with_capacity(args.domain.len());
    for name in &args.domain {
        let pair = DomainRef::new(&args.url, name);
        let refusal = match held.iter().find(|h| h.domain == pair) {
            None => Some(format!("{name} cannot be served: it is not opened here")),
            Some(h) => listable(&args.state, &h.source, &pair)
                .err()
                .map(|why| format!("{name} cannot be served: {why}")),
        };
        if let Some(detail) = refusal {
            return refuse(printer, "not_listable", &detail);
        }
        listed.push(pair);
    }
    let policy = WirePolicy {
        listener: Listener::Serve,
        domains: listed,
        writes,
    };
    let host = wire_host(&args.state, policy, held);
    let config = crate::graph::serve_config(&args.state);
    let runtime = match crate::compose::build(config, Some(&args.url), bindings) {
        Ok((runtime, _)) => runtime,
        Err(error) => {
            let answer =
                json!({"ok": false, "error": "start_refused", "detail": error.to_string()});
            printer.answer(&answer, |_| error.to_string());
            return EXIT_PREREQUISITE;
        }
    };
    let dispatch = Arc::new(runtime.wire_dispatcher(Arc::new(host)));
    // Install the handlers before the socket exists and before the serving
    // line is printed: a supervisor that sends SIGTERM as soon as it reads
    // that line must get a clean stop (exit 0, socket unlinked), not the
    // default action.
    let stop = stop_signal();
    let server = match Server::start(lock, dispatch, Limits::default(), Hooks::default()) {
        Ok(server) => server,
        Err(error) => return refuse(printer, error.code(), &error.to_string()),
    };
    let socket = server.socket().display().to_string();
    printer.answer(&json!({"ok": true, "serving": socket}), |_| {
        format!("keeper-cli is serving {socket}; stop it with Ctrl-C")
    });
    stop.await;
    server.stop().await;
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
    use keeper_accounts_api::DomainKind;
    use keeper_graph::module::DomainBinding;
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
            writes: WriteMode::Refuse,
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
        let (runtime, _) =
            crate::compose::build(crate::graph::serve_config(state), Some(URL), bindings).unwrap();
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
}
