//! One real core of keeper for the Keeperbook trial (`src/lib/keeperbook/real/`): the files module with
//! its live registry, over a replica and a cache of its own, linked to a keeper-hq server. The trial
//! speaks the operations the page uses to it, one JSON object a line:
//!
//! - `{"id", "call", "input"}` is answered with `{"id", "value"}` or `{"id", "error"}`;
//! - `{"id", "watch", "input"}` with any number of `{"id", "event"}` and one `{"id", "end"}`;
//! - `{"id", "stop"}` ends the watch of that id;
//! - `{"id", "state"}` tells how the replica stands;
//! - `{"id", "close"}` has the server close the live file of that entry, whoever is on it: a core that
//!   has not heard of the others yet does so, which no trial can time.
//!
//! As keeper does in the background, it brings home what an earlier process still owed its live pages,
//! unless `KEEPERBOOK_SETTLE=0`.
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
use std::sync::Arc;
use std::time::Duration;

use futures_core::Stream as _;
use keeper_files::live_draft::any_kept;
use keeper_files::module::{FilesBinding, FilesModule, LiveRegistry, Opener};
use keeper_files::{units, Files, Layout};
use keeper_ports::transfer::{ScopedFileTransfer, StoreSlot};
use keeper_ports::{Link, LinkState, Replica, ReplicaSpec, Source};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_replica::SyncularReplica;
use keeper_runtime::{LocalDispatcher, Runtime};
use keeper_runtime_api::{OpError, Reply};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

type Failure = Box<dyn Error + Send + Sync>;

const TIMEOUT: Duration = Duration::from_secs(20);

/// The least time between two looks for unsent work of live pages, as in keeper-daemon.
const DRAFTS_EVERY: Duration = Duration::from_secs(2);

struct Core {
    local: LocalDispatcher,
    replica: Arc<dyn Replica>,
}

/// What keeper-daemon's `settle_drafts` does for the domains it holds.
fn settle_drafts(replica: Arc<dyn Replica>, layout: Layout, open: Opener) {
    std::thread::spawn(move || loop {
        if any_kept(&layout) && replica.state().link == LinkState::Connected {
            // Said on the error output, which a trial keeps beside what page and core said.
            eprintln!("settling begins");
            let from = std::time::Instant::now();
            let settled =
                open().and_then(|files| files.settle_live_drafts().map_err(|e| e.to_string()));
            let took = from.elapsed().as_millis();
            eprintln!("settling took {took} ms: {settled:?} live pages still owe their server");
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
    made: std::sync::Mutex<Option<Arc<dyn ScopedFileTransfer>>>,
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
    let replica: Arc<dyn Replica> = Arc::new(SyncularReplica::open(ReplicaSpec {
        database: domain.clone(),
        path: dir.join("replica.sqlite"),
        client_id: Some(client.clone()),
        link: Some(Link {
            base_url: format!("{server}/{domain}"),
            token: token.clone(),
            store: StoreSlot::default(),
        }),
        units: units(domain, actor, client),
        watch_presence: None,
    })?);
    let source = Source {
        database: domain.clone(),
        replica: Arc::clone(&replica),
        actor: actor.clone(),
        client: client.clone(),
    };
    let transfers = Transfers {
        server: server.clone(),
        domain: domain.clone(),
        token,
        plans: layout.plans_dir.clone(),
        made: std::sync::Mutex::default(),
    };
    let at = server.clone();
    let drafts = layout.clone();
    let open: Opener = Arc::new(move || {
        let files = Files::new(&at, source.clone(), transfers.get()?, &layout)
            .map_err(|error| error.to_string())?;
        files
            .subscribe_drives()
            .map_err(|error| error.to_string())?;
        Ok(files)
    });
    if std::env::var("KEEPERBOOK_SETTLE").as_deref() != Ok("0") {
        settle_drafts(Arc::clone(&replica), drafts, Arc::clone(&open));
    }
    let module = FilesModule::new(vec![FilesBinding {
        server: server.clone(),
        domain: domain.clone(),
        open,
    }])
    .over_live(Arc::new(LiveRegistry::default()))
    .editing();
    let info = keeper_runtime::AppInfo {
        version: "0.0.0".to_owned(),
        build: "trial".to_owned(),
        snapshot_digest: String::new(),
        module_digests: BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, local) = Runtime::build(info, vec![Arc::new(module)])?;
    Ok(Core { local, replica })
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
            let replica = Arc::clone(&core.replica);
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
        } else {
            let state = core.replica.state();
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
