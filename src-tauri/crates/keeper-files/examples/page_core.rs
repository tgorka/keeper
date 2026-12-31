//! One real core of keeper for the Keeperbook trial (`src/lib/keeperbook/real/`): the files module with
//! its live registry and the graph beside it, over a replica and a cache of its own, linked to a keeper-hq
//! server. The trial speaks the operations the page uses to it, one JSON object a line:
//!
//! - `{"id", "call", "input"}` is answered with `{"id", "value"}` or `{"id", "error"}`;
//! - `{"id", "watch", "input"}` with any number of `{"id", "event"}` and one `{"id", "end"}`;
//! - `{"id", "stop"}` ends the watch of that id;
//! - `{"id", "state"}` tells how the replica stands;
//! - `{"id", "close"}` has the server close the live file of that entry, whoever is on it: a core that
//!   has not heard of the others yet does so, which no trial can time;
//! - `{"id", "anew"}` loses the replica with all that waits in it and goes on over an empty one, as keeper
//!   does when it opens a domain anew. The open pages and their drafts stay.
//!
//! As keeper does in the background, it brings home what an earlier process still owed its live pages,
//! unless `KEEPERBOOK_SETTLE=0`. And as keeper does before a replica is linked, it gives the last words
//! that only the outbox has their draft, unless `KEEPERBOOK_LOOK=0`.
//!
//! The first line it writes is `{"ready": true}`. It ends when its input ends. Nothing of keeper is
//! replaced: whoever kills this process kills a core.
//!
//! ```sh
//! page_core <server> <domain> <actor> <client> <token file> <directory>
//! ```

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_core::Stream as _;
use keeper_files::live_draft::any_kept;
use keeper_files::live_waiting::keep_what_waits;
use keeper_files::module::{FilesBinding, FilesModule, LiveRegistry, Opener};
use keeper_files::{units, Files, Layout};
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_ports::transfer::{ScopedFileTransfer, StoreSlot};
use keeper_ports::{BeforeLink, Link, LinkState, Opener as _, Replica, ReplicaSpec, Source};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_replica::{SyncularOpener, SyncularReplica, UnitExclusionPolicy};
use keeper_runtime::{LocalDispatcher, Runtime};
use keeper_runtime_api::{OpError, Reply};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

type Failure = Box<dyn Error + Send + Sync>;

const TIMEOUT: Duration = Duration::from_secs(20);

/// The least time between two looks for unsent work of live pages, as in keeper-daemon.
const DRAFTS_EVERY: Duration = Duration::from_secs(2);

/// What keeper-daemon has done before a replica is linked (`before_link.rs` there).
struct LastWords {
    server: String,
    layout: Layout,
    actor: String,
}

impl BeforeLink for LastWords {
    fn has_more(&self, _spec: &ReplicaSpec) -> bool {
        any_kept(&self.layout)
    }

    fn look(&self, spec: &ReplicaSpec, replica: &Arc<dyn Replica>, still: &dyn Fn() -> bool) {
        let source = Source {
            database: spec.database.clone(),
            replica: Arc::clone(replica),
            actor: self.actor.clone(),
            client: spec.client_id.clone().unwrap_or_default(),
        };
        let kept = keep_what_waits(&self.server, &source, &self.layout, still);
        eprintln!("last words that got a draft: {kept:?}");
    }
}

/// This core syncs whatever it is given.
struct Everything;

impl UnitExclusionPolicy for Everything {
    fn generation(&self) -> u64 {
        0
    }

    fn excluded_scope_keys(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The replica this core is over, and how to have another in its place.
struct Held {
    server: String,
    path: PathBuf,
    spec: ReplicaSpec,
    source: Mutex<Source>,
    pages: Arc<LiveRegistry>,
}

impl Held {
    fn source(&self) -> Source {
        let source = self.source.lock().unwrap_or_else(PoisonError::into_inner);
        source.clone()
    }

    fn replica(&self) -> Arc<dyn Replica> {
        self.source().replica
    }

    fn anew(&self) -> Result<(), Failure> {
        let mut source = self.source();
        source.replica.close();
        source.replica.join();
        for beside in ["", "-wal", "-shm"] {
            let mut path = self.path.clone().into_os_string();
            path.push(beside);
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into())
                }
                _ => {}
            }
        }
        source.replica = Arc::new(SyncularReplica::open(self.spec.clone())?);
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = source.clone();
        self.pages.hold(&self.server, &[source]);
        Ok(())
    }
}

struct Core {
    local: LocalDispatcher,
    held: Arc<Held>,
}

/// What keeper-daemon's `settle_drafts` does for the domains it holds.
fn settle_drafts(held: Arc<Held>, layout: Layout, open: Opener) {
    std::thread::spawn(move || loop {
        if any_kept(&layout) && held.replica().state().link == LinkState::Connected {
            // Said on the error output, which a trial keeps beside what page and core said.
            eprintln!("settling begins");
            let from = std::time::Instant::now();
            let settled =
                open().and_then(|files| files.settle_live_drafts().map_err(|e| e.to_string()));
            let took = from.elapsed().as_millis();
            eprintln!("settling took {took} ms: {settled:?} live pages still owe their server");
        }
        // And its round sends what waits in the queue, as a copy that is put beside its page.
        if held.replica().state().link == LinkState::Connected {
            let sent = open().and_then(|files| files.flush().map_err(|e| e.to_string()));
            if !matches!(&sent, Ok(reports) if reports.is_empty()) {
                eprintln!("the queue: {sent:?}");
            }
        }
        std::thread::sleep(DRAFTS_EVERY);
    });
}

/// The transfer to the domain's store, made when the server first says where that is.
struct Transfers {
    server: String,
    domain: String,
    token: String,
    plans: PathBuf,
    made: Mutex<Option<Arc<dyn ScopedFileTransfer>>>,
}

impl Transfers {
    fn get(&self) -> Result<Option<Arc<dyn ScopedFileTransfer>>, String> {
        let mut made = self.made.lock().map_err(|error| error.to_string())?;
        if made.is_none() {
            // Not reached: the files are opened as a device without a connection opens them.
            let Ok(store) = announced_store(&self.server, &self.domain, &self.token, TIMEOUT)
            else {
                return Ok(None);
            };
            let slot = StoreSlot::default();
            slot.set(store);
            let base = format!("{}/{}", self.server, self.domain);
            let grants =
                HttpGrants::new(&base, &self.token, TIMEOUT).map_err(|error| error.to_string())?;
            let config = TransferConfig::contract(self.plans.clone());
            let transfer = StoreTransfer::new(Arc::new(grants), &base, slot, config)
                .map_err(|error| error.to_string())?;
            *made = Some(Arc::new(transfer));
        }
        Ok(made.clone())
    }
}

fn open(args: &[String]) -> Result<Core, Failure> {
    let [server, domain, actor, client, token, dir] = args else {
        return Err(
            "usage: page_core <server> <domain> <actor> <client> <token file> <directory>".into(),
        );
    };
    let token = std::fs::read_to_string(token)?.trim().to_owned();
    let dir = Path::new(dir);
    std::fs::create_dir_all(dir)?;
    let layout = Layout::under(&dir.join("files"));
    std::fs::create_dir_all(&layout.plans_dir)?;
    let path = dir.join("replica.sqlite");
    let spec = ReplicaSpec {
        database: domain.clone(),
        path: path.clone(),
        client_id: Some(client.clone()),
        link: Some(Link {
            base_url: format!("{server}/{domain}"),
            token: token.clone(),
            store: StoreSlot::default(),
        }),
        units: units(domain, actor, client)
            .into_iter()
            .chain(keeper_graph::client::units(domain, actor, client))
            .collect(),
        watch_presence: None,
    };
    let mut opener = SyncularOpener::with_exclusion_policy(Arc::new(Everything));
    if std::env::var_os("KEEPERBOOK_LOOK").is_none_or(|look| look != "0") {
        opener = opener.before_link(Arc::new(LastWords {
            server: server.clone(),
            layout: layout.clone(),
            actor: actor.clone(),
        }));
    }
    let source = Source {
        database: domain.clone(),
        replica: opener.open(spec.clone())?,
        actor: actor.clone(),
        client: client.clone(),
    };
    // The nodes of the drive's files, as keeper's own window edits them. It keeps the replica it began with.
    let state = dir.join("graph");
    std::fs::create_dir_all(&state)?;
    let graph = GraphModule::new(
        GraphConfig {
            state,
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: server.clone(),
            database: domain.clone(),
            actor: actor.clone(),
            client: client.clone(),
            source: Ok(source.clone()),
        }],
    );
    let pages = Arc::new(LiveRegistry::default());
    let held = Arc::new(Held {
        server: server.clone(),
        path,
        spec,
        source: Mutex::new(source),
        pages: Arc::clone(&pages),
    });
    let transfers = Transfers {
        server: server.clone(),
        domain: domain.clone(),
        token,
        plans: layout.plans_dir.clone(),
        made: Mutex::default(),
    };
    let (at, over) = (server.clone(), Arc::clone(&held));
    let drafts = layout.clone();
    let open: Opener = Arc::new(move || {
        let files = Files::new(&at, over.source(), transfers.get()?, &layout)
            .map_err(|error| error.to_string())?;
        files
            .subscribe_drives()
            .map_err(|error| error.to_string())?;
        Ok(files)
    });
    if std::env::var("KEEPERBOOK_SETTLE").as_deref() != Ok("0") {
        settle_drafts(Arc::clone(&held), drafts, Arc::clone(&open));
    }
    let module = FilesModule::new(vec![FilesBinding {
        server: server.clone(),
        domain: domain.clone(),
        open,
    }])
    .over_live(pages)
    .editing();
    let info = keeper_runtime::AppInfo {
        version: "0.0.0".to_owned(),
        build: "trial".to_owned(),
        snapshot_digest: String::new(),
        module_digests: BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, local) = Runtime::build(info, vec![Arc::new(module), Arc::new(graph)])?;
    Ok(Core { local, held })
}

fn answer(id: &Value, reply: Reply) -> Value {
    match reply {
        Ok(value) => json!({"id": id, "value": value}),
        Err(error) => json!({"id": id, "error": told(&error)}),
    }
}

/// An error as keeper's window hears of it.
fn told(error: &OpError) -> Value {
    json!({
        "code": error.code.as_str(),
        "reason": error.reason,
        "message": error.detail,
        "retryable": error.retryable,
    })
}

/// Everything `operation` says, until it ends or its task is stopped.
async fn follow(
    local: LocalDispatcher,
    operation: String,
    input: Value,
    id: Value,
    out: mpsc::UnboundedSender<Value>,
) {
    let mut stream = local.watch(&operation, input);
    while let Some(reply) = std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
        let said = match reply {
            Ok(event) => json!({"id": id, "event": event}),
            Err(error) => {
                let _ = out.send(json!({"id": id, "end": told(&error)}));
                return;
            }
        };
        if out.send(said).is_err() {
            return;
        }
    }
    let _ = out.send(json!({"id": id, "end": null}));
}

async fn serve(core: Core) -> Result<(), Failure> {
    let (asks, mut asked) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { return };
            if asks.send(line).is_err() {
                return;
            }
        }
    });
    let (out, mut said) = mpsc::unbounded_channel::<Value>();
    std::thread::spawn(move || {
        let mut stdout = std::io::stdout().lock();
        while let Some(line) = said.blocking_recv() {
            if writeln!(stdout, "{line}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                return;
            }
        }
    });
    out.send(json!({"ready": true}))?;
    let mut watches: HashMap<String, JoinHandle<()>> = HashMap::new();
    while let Some(line) = asked.recv().await {
        let mut ask: Value = serde_json::from_str(&line)?;
        let id = ask["id"].take();
        let input = ask["input"].take();
        let out = out.clone();
        if let Some(operation) = ask["call"].as_str().map(str::to_owned) {
            let local = core.local.clone();
            tokio::spawn(async move {
                let reply = local.call(&operation, input).await;
                let _ = out.send(answer(&id, reply));
            });
        } else if let Some(operation) = ask["watch"].as_str().map(str::to_owned) {
            let local = core.local.clone();
            let key = id.to_string();
            watches.insert(key, tokio::spawn(follow(local, operation, input, id, out)));
        } else if ask.get("stop").is_some() {
            if let Some(watch) = watches.remove(&id.to_string()) {
                watch.abort();
            }
        } else if let Some(entry) = ask["close"].as_str().map(str::to_owned) {
            let replica = core.held.replica();
            tokio::task::spawn_blocking(move || {
                let request = ulid::Ulid::new().to_string();
                let command = json!({
                    "version": 1,
                    "request_id": request,
                    "context_id": null,
                    "payload": {"entry_id": entry},
                });
                let _ = out.send(match replica.remote_command("files.live_close", &request, command) {
                    Ok(_) => json!({"id": id, "value": true}),
                    Err(error) => json!({"id": id, "error": {"code": "close", "message": error.to_string()}}),
                });
            });
        } else if ask.get("anew").is_some() {
            let held = Arc::clone(&core.held);
            tokio::task::spawn_blocking(move || {
                let _ = out.send(match held.anew() {
                    Ok(()) => json!({"id": id, "value": true}),
                    Err(error) => {
                        json!({"id": id, "error": {"code": "anew", "message": error.to_string()}})
                    }
                });
            });
        } else {
            let state = core.held.replica().state();
            let told = json!({"link": format!("{:?}", state.link), "pending": state.outbox});
            out.send(json!({"id": id, "value": told}))?;
        }
    }
    Ok(())
}

fn main() -> Result<(), Failure> {
    // Whoever looks into a trial that hangs may read this process's stacks.
    #[cfg(target_os = "linux")]
    if std::env::var_os("KEEPERBOOK_TRACE").is_some() {
        rustix::process::set_ptracer(rustix::process::PTracer::Any)?;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let core = open(&args)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?
        .block_on(serve(core))
}
