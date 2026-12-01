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
use std::path::PathBuf;
use std::sync::Arc;

use keeper_graph::wire_host::{eligibility, GraphWireHost, HeldDomain};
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
    // The reach list, checked once here and again at every call (MA/OQ-3).
    let mut listed = Vec::with_capacity(args.domain.len());
    for name in &args.domain {
        let pair = DomainRef::new(&args.url, name);
        let refusal = match held.iter().find(|h| h.domain == pair) {
            None => Some(format!("{name} cannot be served: it is not opened here")),
            Some(h) => eligibility(&h.source)
                .err()
                .map(|why| format!("{name} cannot be served: {}", why.sentence())),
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
    let host = GraphWireHost::new(
        Box::new(move || policy.clone()),
        held,
        args.state.clone(),
        Arc::new(system_now_ms),
    );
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
