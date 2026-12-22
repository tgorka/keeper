//! Context follows the selected domain's live Keeper replica. It has no HTTP
//! transport, token file or pairing of its own. The device's existing gate
//! applies to every Syncular operation. Leases bound offline reads.
//!
//! The search index (JS/AD-8) shares its two things with it: the process's
//! one [`Model`], and the snapshot's texts with their vectors, read under the
//! same lease ([`Snapshot`]).

use anyhow::{ensure, Context as _, Result};
pub use keeper_kce::e5::{DIM, PROFILE};
pub use keeper_kce::sync::{Document, Passage};
use keeper_kce::{e5::Encoder, engine, sync};
use keeper_ports::{LinkState, ReplicaError, Source};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

const UNAVAILABLE: &str = "Context unavailable";
type Bind = dyn Fn() -> Option<(String, Source)> + Send + Sync;
pub struct Context {
    home: PathBuf,
    source: Box<Bind>,
    model: Arc<Model>,
    proposals: bool,
}

/// The private installation directory the person named, when it is one.
fn home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("KEEPER_CONTEXT_DIR")?);
    let meta = home.symlink_metadata().ok()?;
    (home.is_absolute() && meta.is_dir() && meta.permissions().mode() & 0o077 == 0).then_some(home)
}

/// Where the snapshot of `source`'s domain is kept under `home`. No joins
/// between different servers, actors, domains or device pairings.
fn root(home: &Path, server: &str, source: &Source) -> Result<PathBuf> {
    use sha2::Digest;
    let scope = serde_json::to_vec(&(server, &source.database, &source.actor, &source.client))?;
    Ok(home.join(format!(
        "state-{}",
        hex::encode(sha2::Sha256::digest(scope))
    )))
}

/// Whether the snapshot under `root` may be read now, by the state of the
/// domain's link. A refusal ends its lease.
fn admitted(root: &Path, source: &Source) -> Result<()> {
    match source.replica.state().link {
        LinkState::Refused => {
            sync::deny(root);
            anyhow::bail!(UNAVAILABLE);
        }
        LinkState::Closed | LinkState::Local => anyhow::bail!(UNAVAILABLE),
        _ => Ok(()),
    }
}

/// How long a model that could not be loaded is not tried again: each try
/// reads and digests half a gigabyte.
const BROKEN: Duration = Duration::from_secs(10 * 60);

/// How long a question of the search index waits for the encoder, which may
/// have a passage or a question of the context engine's.
const PATIENCE: Duration = Duration::from_millis(400);

/// How long the context engine waits for it: the first time it is read, which
/// takes seconds.
const LONG: Duration = Duration::from_secs(60);

/// The embedding model installed on this device. It is read when it is first
/// wanted and then stays: one encoder a process, lent to one at a time,
/// whoever asks (JS/AD-8).
pub struct Model {
    dir: PathBuf,
    library: PathBuf,
    desk: Mutex<Desk>,
    /// Told when anything on the desk changed.
    moved: Condvar,
}

struct Desk {
    encoder: Place,
    /// Those who wait for it. A passage has all the time there is, so it is
    /// not begun before them.
    waiting: usize,
}

/// Where the encoder is.
enum Place {
    NotYet,
    /// Being read, or about to be.
    Wanted,
    Here(Box<Encoder>),
    Lent,
    Broken(Instant),
}

/// The encoder, for as long as it is needed. It comes back even from one who
/// panics.
struct Loan<'a> {
    model: &'a Model,
    encoder: Option<Box<Encoder>>,
}

impl Loan<'_> {
    fn query(&mut self, text: &str) -> Result<Vec<f32>> {
        self.encoder.as_mut().context(UNAVAILABLE)?.query(text)
    }

    fn passage(&mut self, text: &str) -> Result<Vec<f32>> {
        self.encoder.as_mut().context(UNAVAILABLE)?.passage(text)
    }
}

impl Drop for Loan<'_> {
    fn drop(&mut self) {
        let mut desk = self.model.desk();
        desk.encoder = self.encoder.take().map_or(Place::NotYet, Place::Here);
        drop(desk);
        self.model.moved.notify_all();
    }
}

impl Model {
    /// The process's one model under `home`, if any was put there.
    fn shared(home: &Path) -> Arc<Self> {
        static MODEL: OnceLock<Arc<Model>> = OnceLock::new();
        Arc::clone(MODEL.get_or_init(|| {
            let library = if cfg!(target_os = "macos") {
                "libonnxruntime.dylib"
            } else {
                "libonnxruntime.so"
            };
            let model = Arc::new(Self {
                dir: home.join("model"),
                library: home.join(library),
                desk: Mutex::new(Desk {
                    encoder: Place::NotYet,
                    waiting: 0,
                }),
                moved: Condvar::new(),
            });
            // Made here and not when the model is first wanted: the runtime's
            // threads take the priority of the one that loads it, and the
            // index wants it from a thread that stands behind all others.
            let reader = Arc::clone(&model);
            let thread = std::thread::Builder::new().name("keeper-model".to_owned());
            if let Err(error) = thread.spawn(move || reader.read()) {
                tracing::warn!(%error, "the embedding model cannot be read");
                model.desk().encoder = Place::Broken(Instant::now());
            }
            model
        }))
    }

    /// The process's one model; `None` where none is installed.
    #[must_use]
    pub fn installed() -> Option<Arc<Self>> {
        let model = Self::shared(&home()?);
        let artifacts = ["model.onnx", "tokenizer.json"].map(|name| model.dir.join(name));
        let there = model.library.is_file() && artifacts.iter().all(|artifact| artifact.is_file());
        there.then_some(model)
    }

    /// The vector of a question. `None` when the model cannot, or when it is
    /// not free within some tenths of a second: ask again later.
    #[must_use]
    pub fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.lend(PATIENCE)?.query(text).ok()
    }

    /// The vector of a passage. `None` when the model cannot, and at once when
    /// someone else has it or waits for it, or it is not read yet: ask again
    /// later.
    #[must_use]
    pub fn passage(&self, text: &str) -> Option<Vec<f32>> {
        self.lend(Duration::ZERO)?.passage(text).ok()
    }

    /// Waits until the model is read, at most `patience`.
    pub fn ready(&self, patience: Duration) -> bool {
        self.lend(patience).is_some()
    }

    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The encoder, once it is free, if it is within `patience`.
    fn lend(&self, patience: Duration) -> Option<Loan<'_>> {
        let began = Instant::now();
        let mut desk = self.desk();
        let in_no_hurry = patience.is_zero();
        loop {
            match &desk.encoder {
                Place::Here(_) if in_no_hurry && desk.waiting > 0 => return None,
                Place::Here(_) => {
                    let Place::Here(encoder) = std::mem::replace(&mut desk.encoder, Place::Lent)
                    else {
                        return None;
                    };
                    return Some(Loan {
                        model: self,
                        encoder: Some(encoder),
                    });
                }
                Place::Broken(at) if at.elapsed() < BROKEN => return None,
                Place::NotYet | Place::Broken(_) => {
                    desk.encoder = Place::Wanted;
                    self.moved.notify_all();
                }
                Place::Wanted | Place::Lent => {}
            }
            let left = patience.saturating_sub(began.elapsed());
            if left.is_zero() {
                return None;
            }
            desk.waiting += 1;
            desk = self
                .moved
                .wait_timeout(desk, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            desk.waiting -= 1;
        }
    }

    /// The thread that reads the model, each time it is wanted.
    fn read(&self) {
        loop {
            let mut desk = self.desk();
            while !matches!(desk.encoder, Place::Wanted) {
                desk = self
                    .moved
                    .wait(desk)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            drop(desk);
            let began = Instant::now();
            let load = || Encoder::load(&self.dir, &self.library);
            let loaded = catch_unwind(AssertUnwindSafe(load))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the runtime panicked")));
            let encoder = match loaded {
                Ok(encoder) => {
                    let took_ms = began.elapsed().as_millis();
                    tracing::info!(took_ms, "the embedding model is loaded");
                    Place::Here(Box::new(encoder))
                }
                Err(error) => {
                    tracing::warn!(%error, "the embedding model could not be loaded");
                    Place::Broken(Instant::now())
                }
            };
            self.desk().encoder = encoder;
            self.moved.notify_all();
        }
    }
}

/// The context engine's snapshot of one domain, for the search index of the
/// same device: read by who it is of, whether or not a [`Context`] follows
/// that domain in this process now.
pub struct Snapshot {
    root: PathBuf,
    source: Source,
    /// When it was first read. A binding may be long before that: the index
    /// reads names and notes first.
    asked: OnceLock<Instant>,
    /// The files it has and of which bytes, as last listed: it is asked of
    /// every file of a drive, and has a few of them.
    listed: Mutex<Option<Listed>>,
    /// Told that it changed or went, from the first read on.
    moved: OnceLock<Mutex<UnboundedReceiver<()>>>,
    /// The files it said [`Held::Soon`] of since.
    awaited: Mutex<Vec<String>>,
    /// It was told that there is none now.
    gone: AtomicBool,
}

type Listed = (sync::Stamp, HashMap<String, String>);

/// What a [`Snapshot`] tells once it changed or went.
#[derive(Debug, PartialEq, Eq)]
pub struct Moved {
    /// The files that were to wait for it: [`Held::Soon`].
    pub awaited: Vec<String>,
    /// All it has, of which bytes; `None` where it cannot be read.
    pub files: Option<HashMap<String, String>>,
}

/// How the lease stands under which the texts of a [`Snapshot`] are on this
/// device, and may be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lease {
    /// For so much longer, unless it ends before.
    Runs(Duration),
    /// They may not be shown now, and in a moment most of them may again: the
    /// next generation is being written.
    Renewing,
    Over,
}

/// Who is told that the snapshot kept at a place changed or went, by the
/// process that keeps it.
static TOLD: Mutex<Vec<(PathBuf, UnboundedSender<()>)>> = Mutex::new(Vec::new());

fn told() -> MutexGuard<'static, Vec<(PathBuf, UnboundedSender<()>)>> {
    TOLD.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tell(root: &Path) {
    told().retain(|(of, told)| !told.is_closed() && (of != root || told.send(()).is_ok()));
}

/// What a [`Snapshot`] has of a file.
pub enum Held {
    /// Its text, with the passages it was embedded in.
    Here(Document),
    /// Not now, but in a moment: its next generation is being written, and
    /// until that is done the last one, which had it, may not be read.
    Soon,
    No,
}

/// How long after it was first read a [`Snapshot`] says [`Held::Soon`] of a file
/// it cannot tell that it has: vectors come with it, where a text taken from
/// elsewhere is embedded here, a passage at a time. No longer, as a first
/// transfer takes longer than anyone waits for words.
const RENEWAL: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 30_000 });

impl Snapshot {
    /// `None` where no context engine is installed.
    #[must_use]
    pub fn of(server: &str, source: &Source) -> Option<Self> {
        Some(Self {
            root: root(&home()?, server, source).ok()?,
            source: source.clone(),
            asked: OnceLock::new(),
            listed: Mutex::default(),
            moved: OnceLock::new(),
            awaited: Mutex::default(),
            gone: AtomicBool::new(false),
        })
    }

    /// Whether what was read of it may still be shown. That the replica is not
    /// linked says nothing here: a device that starts offline is not either,
    /// and offline is what a lease is for.
    #[must_use]
    pub fn lease(&self) -> Lease {
        if self.source.replica.state().link == LinkState::Refused {
            return Lease::Over;
        }
        let runs = || sync::leased(&self.root, &self.source.client).map(Lease::Runs);
        let renewing = || sync::renewing(&self.root).then_some(Lease::Renewing);
        // A renewal may end between the first two.
        runs()
            .or_else(renewing)
            .or_else(runs)
            .unwrap_or(Lease::Over)
    }

    /// What it has, at first and then once it changed or went.
    pub fn poll_moved(&self, cx: &mut std::task::Context<'_>) -> Poll<Moved> {
        let mut moved = false;
        {
            let mut told = self.moved().lock().unwrap_or_else(PoisonError::into_inner);
            while let Poll::Ready(Some(())) = told.poll_recv(cx) {
                moved = true;
            }
        }
        if !moved {
            return Poll::Pending;
        }
        let mut awaited = self.awaited.lock().unwrap_or_else(PoisonError::into_inner);
        let awaited = std::mem::take(&mut *awaited);
        let listed = self.listing();
        // A server that does not answer is asked again and again.
        let was_gone = self.gone.swap(listed.is_err(), Ordering::Relaxed);
        if was_gone && listed.is_err() && awaited.is_empty() {
            return Poll::Pending;
        }
        let files = listed.ok();
        let files = files.and_then(|listed| listed.as_ref().map(|(_, files)| files.clone()));
        Poll::Ready(Moved { awaited, files })
    }

    fn moved(&self) -> &Mutex<UnboundedReceiver<()>> {
        self.moved.get_or_init(|| {
            let (tell, moved) = unbounded_channel();
            // What it has now is news to one who read it in another process.
            let _ = tell.send(());
            told().push((self.root.clone(), tell));
            Mutex::new(moved)
        })
    }

    /// What it has of the file `entry`, of the bytes `content` names.
    #[must_use]
    pub fn read(&self, entry: &str, content: &str) -> Held {
        self.moved();
        let read = self.lists(entry, content).and_then(|listed| match listed {
            true => self.leased(|db| sync::document(db, entry, content)),
            false => Ok(None),
        });
        match read {
            Ok(Some(document)) => Held::Here(document),
            Err(_) if self.expects(entry, content) && sync::renewing(&self.root) => {
                let mut awaited = self.awaited.lock().unwrap_or_else(PoisonError::into_inner);
                awaited.push(entry.to_owned());
                Held::Soon
            }
            _ => Held::No,
        }
    }

    /// Whether the next generation will likely have the file: the last one
    /// did, of these very bytes. A file edited since is not waited for. While
    /// none was read yet, any file may be one of its.
    fn expects(&self, entry: &str, content: &str) -> bool {
        let listed = self.listed.lock().unwrap_or_else(PoisonError::into_inner);
        match &*listed {
            Some((_, files)) => files.get(entry).is_some_and(|held| held == content),
            None => self.asked.get_or_init(Instant::now).elapsed() < RENEWAL,
        }
    }

    fn lists(&self, entry: &str, content: &str) -> Result<bool> {
        let listed = self.listing()?;
        let files = listed.as_ref().map(|(_, files)| files);
        Ok(files.and_then(|files| files.get(entry)).map(String::as_str) == Some(content))
    }

    /// What it has, listed anew once it changed.
    fn listing(&self) -> Result<MutexGuard<'_, Option<Listed>>> {
        let stamp = sync::stamp(&self.root).context(UNAVAILABLE)?;
        let mut listed = self.listed.lock().unwrap_or_else(PoisonError::into_inner);
        if listed.as_ref().is_none_or(|(of, _)| *of != stamp) {
            *listed = Some((stamp, self.leased(sync::listing)?));
        }
        Ok(listed)
    }

    /// The lease and the domain are checked as [`Session::execute`] checks
    /// them: before the read, and again before it is let out.
    fn leased<T>(&self, read: impl FnOnce(&rusqlite::Connection) -> Result<T>) -> Result<T> {
        let open = || -> Result<(rusqlite::Connection, String)> {
            admitted(&self.root, &self.source)?;
            let db = sync::open(&self.root, &self.source.client)?;
            let generation = identity(&db, &self.source.database)?;
            Ok((db, generation))
        };
        let (db, generation) = open()?;
        let answer = read(&db)?;
        drop(db);
        ensure!(open()?.1 == generation, UNAVAILABLE);
        Ok(answer)
    }
}

pub struct Session {
    context: Arc<Context>,
    engine: engine::Engine,
}

struct Binding {
    root: PathBuf,
    source: Source,
    server: String,
}

impl Context {
    /// An explicit private installation path opts this composition in. The
    /// directory contains public model artifacts and an owner-only replica.
    pub fn configured(
        source: impl Fn() -> Option<(String, Source)> + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        let home = home()?;
        let context = Arc::new(Self {
            model: Model::shared(&home),
            home,
            source: Box::new(source),
            proposals: std::env::var_os("KEEPER_CONTEXT_PROPOSALS").is_some_and(|s| s == "review"),
        });
        tokio::spawn(follow(Arc::downgrade(&context)));
        Some(context)
    }

    pub fn session(self: &Arc<Self>) -> Session {
        Session {
            context: self.clone(),
            engine: engine::Engine::default(),
        }
    }

    fn bind(&self) -> Result<Binding> {
        let (server, source) = (self.source)().context(UNAVAILABLE)?;
        let root = root(&self.home, &server, &source)?;
        if !root.exists() {
            fs::DirBuilder::new().mode(0o700).create(&root)?;
        }
        let binding = Binding {
            root,
            server,
            source,
        };
        admitted(&binding.root, &binding.source)?;
        Ok(binding)
    }

    fn check(&self, binding: &Binding) -> Result<()> {
        let current = self.bind()?;
        ensure!(
            binding.server == current.server
                && binding.source.database == current.source.database
                && binding.source.client == current.source.client
                && binding.source.actor == current.source.actor
                && Arc::ptr_eq(&binding.source.replica, &current.source.replica),
            UNAVAILABLE
        );
        Ok(())
    }

    fn refresh(&self, binding: &Binding) -> Result<()> {
        let source = &binding.source;
        let mut batches = 0_usize;
        let mut query = |params: Value| -> Result<Value> {
            self.check(binding)?;
            let manifest = params["kind"] == "manifest";
            let response = source.replica.remote_query("context.replica", params);
            let mut rows = response.map_err(|e| {
                match &e {
                    ReplicaError::Remote {
                        code, retryable, ..
                    } => {
                        if !retryable
                            || matches!(
                                code.as_str(),
                                "operation.forbidden"
                                    | "sync.credential_refused"
                                    | "sync.forbidden"
                                    | "sync.auth_required"
                            )
                        {
                            sync::deny(&binding.root);
                        }
                        tracing::warn!(retryable, "context operation refused");
                    }
                    ReplicaError::Unheard { .. } => tracing::debug!("context offline"),
                    _ => tracing::warn!("context transport unavailable"),
                }
                anyhow::anyhow!(UNAVAILABLE)
            })?;
            ensure!(rows.len() == 1, UNAVAILABLE);
            let mut row = rows.pop().context(UNAVAILABLE)?;
            if manifest {
                row.insert("domain".into(), json!(source.database));
                if row.get("unchanged") == Some(&Value::Bool(false)) {
                    tracing::info!(
                        files = row
                            .get("files")
                            .and_then(serde_json::Value::as_array)
                            .map(Vec::len),
                        "context projection changing"
                    );
                }
            } else {
                batches += 1;
                if batches.is_multiple_of(100) {
                    tracing::info!(batches, "receiving context");
                }
            }
            self.check(binding)?;
            Ok(Value::Object(row))
        };
        let before = sync::stamp(&binding.root);
        let refreshed = sync::refresh(&binding.root, &source.client, &mut query);
        let after = sync::stamp(&binding.root);
        // Without one, some may have been told to wait for it.
        if after != before || after.is_none() {
            tell(&binding.root);
        }
        refreshed?;
        if batches > 0 {
            tracing::info!(batches, "context projection ready");
        }
        Ok(())
    }
}

async fn follow(context: Weak<Context>) {
    // Coalesce row notifications and refresh the authority lease even when
    // the owner's embeddings changed without touching the domain's head.
    while let Some(owner) = context.upgrade() {
        let Ok(binding) = owner.bind() else {
            drop(owner);
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        };
        let mut changes = binding.source.replica.watch();
        let before = *changes.borrow_and_update();
        let ok = tokio::task::spawn_blocking(move || owner.refresh(&binding).is_ok())
            .await
            .unwrap_or(false);
        if !ok {
            tracing::warn!("context refresh deferred");
        }
        let wait = if ok { 90 } else { 15 };
        let next = changes.wait_for(|current| {
            current.rows != before.rows
                || current.directory != before.directory
                || current.link != before.link
        });
        if tokio::time::timeout(Duration::from_secs(wait), next)
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
}

fn identity(db: &rusqlite::Connection, domain: &str) -> Result<String> {
    let (actual,generation):(String,String)=db.query_row(
        "SELECT (SELECT value FROM meta WHERE key='domain'),(SELECT value FROM meta WHERE key='generation')",[],|r| Ok((r.get(0)?,r.get(1)?)))?;
    ensure!(actual == domain, UNAVAILABLE);
    Ok(generation)
}

impl Session {
    /// No transport diagnostics or application data in an error.
    pub fn call(&mut self, operation: &str, input: Value) -> Option<Value> {
        self.execute(operation, input).ok()
    }
    fn execute(&mut self, operation: &str, input: Value) -> Result<Value> {
        let context = &self.context;
        if matches!(operation, "kce.pending" | "kce.inspect" | "kce.decide") {
            return self.review(operation, input);
        }
        if operation == "kce.tools" {
            ensure!(input == json!({}), UNAVAILABLE);
            let mut list = engine::tools();
            if !context.proposals {
                list.as_array_mut()
                    .context(UNAVAILABLE)?
                    .retain(|tool| tool["name"] != "memory_propose");
            }
            return Ok(list);
        }
        ensure!(input.as_object().is_some_and(|v| v.len() == 2), UNAVAILABLE);
        let name = input["name"].as_str().context(UNAVAILABLE)?;
        let propose = name == "memory_propose";
        ensure!(
            (propose && context.proposals && operation == "kce.propose")
                || (!propose && operation == "kce.read"),
            UNAVAILABLE
        );
        let binding = context.bind()?;
        let source = &binding.source;
        let open = || sync::open(&binding.root, &source.client);
        let db = open()?;
        let generation = identity(&db, &source.database)?;
        let answer = self
            .engine
            .call(&db, name, &input["arguments"], &mut |text| {
                context.model.lend(LONG).context(UNAVAILABLE)?.query(text)
            })?;
        drop(db);
        context.check(&binding)?;
        ensure!(
            identity(&open()?, &source.database)? == generation,
            UNAVAILABLE
        );
        if !propose {
            return Ok(answer);
        }
        let lease = read_lease(&binding.root)?;
        ensure!(
            lease["generation"] == generation
                && lease["client"] == source.client
                && lease["domain"] == source.database,
            UNAVAILABLE
        );
        let id = answer["id"].as_str().context(UNAVAILABLE)?;
        let params = json!({"version":1,"profile":lease["profile"],"epoch":lease["epoch"],"generation":generation,
            "expires_ms":lease["expires"],"proposal":answer});
        let ack = source
            .replica
            .remote_command("context.replica_propose", id, params)?;
        ensure!(ack.request_id == id, UNAVAILABLE);
        let row = json!({"id":id});
        Ok(
            json!({"content":[{"type":"text","text":row.to_string()}],"structuredContent":row,"isError":false}),
        )
    }
}
fn read_lease(root: &Path) -> Result<Value> {
    let path = root.join("lease");
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() < 4096 && meta.permissions().mode() & 0o077 == 0,
        UNAVAILABLE
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

// A read-only MCP caller cannot reach this path. The person supplies an
// independent five-minute grant through the CLI. HQ binds it to the paired
// reviewer, a different device from the author, and this exact generation.
impl Session {
    fn review(&self, op: &str, mut params: Value) -> Result<Value> {
        ensure!(
            std::env::var_os("KEEPER_CONTEXT_REVIEW").is_some_and(|s| s == "independent"),
            UNAVAILABLE
        );
        let execution = params["execution_id"]
            .as_str()
            .and_then(|s| s.strip_prefix("replica-review."))
            .context(UNAVAILABLE)?;
        ensure!(
            execution.len() == 64 && execution.bytes().all(|b| b.is_ascii_hexdigit()),
            UNAVAILABLE
        );
        let obj = params.as_object_mut().context(UNAVAILABLE)?;
        ensure!(
            obj.len() == if op == "kce.pending" { 1 } else { 2 },
            UNAVAILABLE
        );
        ensure!(
            obj.insert("version".to_owned(), json!(1)).is_none(),
            UNAVAILABLE
        );
        let binding = self.context.bind()?;
        let source = &binding.source;
        let current = || -> Result<String> {
            self.context.check(&binding)?;
            identity(
                &sync::open(&binding.root, &source.client)?,
                &source.database,
            )
        };
        let generation = current()?;
        if op == "kce.decide" {
            let request = params["decision"]["request_id"]
                .as_str()
                .context(UNAVAILABLE)?
                .to_owned();
            let result =
                source
                    .replica
                    .remote_command("context.memory_review", &request, params)?;
            ensure!(result.request_id == request, UNAVAILABLE);
            return Ok(json!({"status":if result.cached{"cached"}else{"applied"}}));
        }
        let name = if op == "kce.pending" {
            "context.replica_pending"
        } else {
            "context.memory_inspect"
        };
        let mut rows = source.replica.remote_query(name, params)?;
        ensure!(rows.len() == 1 && current()? == generation, UNAVAILABLE);
        Ok(Value::Object(rows.pop().context(UNAVAILABLE)?))
    }
}

#[cfg(test)]
mod tests {
    use keeper_ports::{Opener as _, ReplicaSpec};
    use keeper_testkit::{blob_id, FakeOpener, FakeReplica};

    use super::*;

    const SERVER: &str = "https://hq.example/";

    /// A context engine's private directory, named in the environment (each
    /// test is a process of its own under nextest), and a linked replica.
    fn installed() -> (tempfile::TempDir, Source, Arc<FakeReplica>) {
        let dir = tempfile::tempdir().expect("a directory");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("private");
        std::env::set_var("KEEPER_CONTEXT_DIR", dir.path());
        let opener = FakeOpener::default();
        let spec = ReplicaSpec {
            database: "tgdrive".to_owned(),
            path: dir.path().join("fake"),
            client_id: None,
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let source = Source {
            database: "tgdrive".to_owned(),
            replica: opener.open(spec).expect("a replica"),
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        };
        let fake = opener.all().pop().expect("the one opened");
        fake.set(LinkState::Connected);
        (dir, source, fake)
    }

    /// The snapshot's `generation` holding `text` as the file `note`, brought
    /// as the server brings it.
    fn bring(root: &Path, generation: char, text: &str) {
        if !root.exists() {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(root)
                .expect("made");
        }
        let hex = |id: String| id.trim_start_matches("sha256:").to_owned();
        let mut vector = [0_u8; DIM * 4];
        vector[..4].copy_from_slice(&1_f32.to_le_bytes());
        let pin = json!({"entry_id": "note", "revision": "1", "content_id": blob_id(text.as_bytes()),
                         "node_id": null});
        let expires = u64::try_from(chrono::Utc::now().timestamp_millis()).expect("now") + 60_000;
        let generation = generation.to_string().repeat(64);
        sync::refresh(root, "ana.1", &mut |request| {
            let mut answer = json!({"version": 2, "profile": PROFILE, "epoch": "1"});
            if request["kind"] == "manifest" {
                let known = request["known"] == json!(generation);
                let mut file = pin.clone();
                file["size"] = json!(text.len());
                answer["domain"] = json!("tgdrive");
                answer["generation"] = json!(generation);
                answer["unchanged"] = json!(known);
                answer["expires_ms"] = json!(expires);
                answer["files"] = if known { json!([]) } else { json!([file]) };
                answer["nodes"] = json!([]);
                answer["edges"] = json!([]);
            } else {
                use base64::Engine as _;
                let mut file = pin.clone();
                file["title"] = json!("Note");
                file["text"] = json!(text);
                file["bindings"] = json!([{
                    "ordinal": 1, "byte_start": 0, "byte_end": text.len(), "heading": "",
                    "input_digest": hex(blob_id(format!("Note\n\n{text}").as_bytes())),
                    "vector_digest": hex(blob_id(&vector)),
                    "vector": base64::engine::general_purpose::STANDARD.encode(vector),
                }]);
                answer["files"] = json!([file]);
            }
            Ok(answer)
        })
        .expect("brought");
    }

    fn text(held: Held) -> Option<String> {
        match held {
            Held::Here(document) => Some(document.text),
            Held::Soon => panic!("nobody writes it"),
            Held::No => None,
        }
    }

    /// JS/AD-8: the snapshot of the domain gives a file's text with its
    /// vectors, only of the bytes asked for, only while its lease and the
    /// domain's link admit it, and it is read again after a new generation.
    #[test]
    fn the_snapshot_is_read_under_its_lease() {
        let (dir, source, link) = installed();
        let snapshot = Snapshot::of(SERVER, &source).expect("installed");
        let ask = |text: &str| snapshot.read("note", &blob_id(text.as_bytes()));
        assert!(matches!(ask("one"), Held::No), "there is none yet");

        let at = root(dir.path(), SERVER, &source).expect("a place");
        bring(&at, 'a', "one");
        let Held::Here(document) = ask("one") else {
            panic!("held");
        };
        assert_eq!(document.text, "one");
        let [passage] = document.passages.as_slice() else {
            panic!("one passage");
        };
        assert_eq!((passage.start, passage.end), (0, 3));
        assert_eq!((passage.vector.len(), passage.vector[0]), (DIM, 1.0));
        assert_eq!(text(ask("two")), None, "other bytes");

        bring(&at, 'b', "two");
        assert_eq!(text(ask("two")).as_deref(), Some("two"));
        assert_eq!(text(ask("one")), None, "the last generation's");

        // Another device, person or server has none of it.
        for (server, client) in [("https://other.example/", "ana.1"), (SERVER, "ana.2")] {
            let mut source = source.clone();
            source.client = client.to_owned();
            let other = Snapshot::of(server, &source).expect("installed");
            assert_eq!(text(other.read("note", &blob_id(b"two"))), None);
        }

        for closed in [LinkState::Local, LinkState::Closed] {
            link.set(closed);
            assert_eq!(text(ask("two")), None, "{closed:?}");
            assert!(matches!(snapshot.lease(), Lease::Runs(_)), "{closed:?}");
        }
        link.set(LinkState::Offline);
        assert_eq!(text(ask("two")).as_deref(), Some("two"), "the lease stands");

        // Its next generation is being written: what the last one had is
        // worth waiting for, a file edited since is not. One that never read
        // it cannot tell, and waits a moment for any.
        let writer = fs::File::options()
            .append(true)
            .open(at.join("sync.lock"))
            .expect("the lock");
        writer.try_lock().expect("nobody writes");
        fs::write(at.join("denied"), "").expect("denied");
        assert!(matches!(ask("two"), Held::Soon));
        assert!(matches!(ask("three"), Held::No));
        assert_eq!(snapshot.lease(), Lease::Renewing);
        let new = Snapshot::of(SERVER, &source).expect("installed");
        assert!(matches!(new.read("other", "sha256:x"), Held::Soon));
        drop(writer);
        assert!(matches!(ask("two"), Held::No), "nobody writes it any more");
        assert_eq!(snapshot.lease(), Lease::Over);
        fs::remove_file(at.join("denied")).expect("removed");

        link.set(LinkState::Refused);
        assert_eq!(snapshot.lease(), Lease::Over);
        assert_eq!(text(ask("two")), None);
        link.set(LinkState::Connected);
        assert_eq!(text(ask("two")), None, "a refusal ends the lease");
        assert_eq!(snapshot.lease(), Lease::Over);
    }

    /// What was read of a snapshot is asked for again when that one changed or
    /// went, and nobody else's change is told.
    #[test]
    fn a_snapshot_that_changed_or_went_is_told() {
        let (dir, source, _link) = installed();
        let snapshot = Snapshot::of(SERVER, &source).expect("installed");
        let mut nobody = std::task::Context::from_waker(std::task::Waker::noop());
        let mut moved = || match snapshot.poll_moved(&mut nobody) {
            Poll::Ready(moved) => Some(moved),
            Poll::Pending => None,
        };
        let one = blob_id(b"one");
        let at = root(dir.path(), SERVER, &source).expect("a place");
        let none = Moved {
            awaited: Vec::new(),
            files: None,
        };
        assert_eq!(moved(), Some(none), "at first");
        assert_eq!(moved(), None);
        bring(&at, 'a', "one");
        tell(&at.join("another"));
        assert_eq!(moved(), None);
        tell(&at);
        let has = Moved {
            awaited: Vec::new(),
            files: Some(HashMap::from([("note".to_owned(), one.clone())])),
        };
        assert_eq!(moved(), Some(has));
        assert_eq!(moved(), None, "once");

        // One that was to wait for the next is asked for too, though the next
        // never came.
        let writer = fs::File::options()
            .append(true)
            .open(at.join("sync.lock"))
            .expect("the lock");
        writer.try_lock().expect("nobody writes");
        fs::write(at.join("denied"), "").expect("denied");
        assert!(matches!(snapshot.read("note", &one), Held::Soon));
        drop(writer);
        tell(&at);
        let waited = Moved {
            awaited: vec!["note".to_owned()],
            files: None,
        };
        assert_eq!(moved(), Some(waited));
        tell(&at);
        assert_eq!(moved(), None, "still none, and nobody waits");
    }

    /// What waits for the first transfer is counted from when it is first
    /// asked for: an index may read names and notes for minutes before.
    #[test]
    fn the_first_transfer_is_waited_for_from_the_first_read() {
        let (dir, source, _link) = installed();
        let snapshot = Snapshot::of(SERVER, &source).expect("installed");
        let at = root(dir.path(), SERVER, &source).expect("a place");
        let mut private = fs::DirBuilder::new();
        private.mode(0o700).create(&at).expect("made");
        fs::write(at.join("sync.lock"), "").expect("a lock");
        fs::set_permissions(at.join("sync.lock"), fs::Permissions::from_mode(0o600))
            .expect("private");
        let lock = fs::File::open(at.join("sync.lock")).expect("the lock");
        lock.try_lock().expect("nobody writes");
        fs::write(at.join("denied"), "").expect("denied");

        std::thread::sleep(RENEWAL * 2);
        assert!(matches!(snapshot.read("note", "sha256:x"), Held::Soon));
        std::thread::sleep(RENEWAL * 2);
        assert!(matches!(snapshot.read("note", "sha256:x"), Held::No));
    }

    /// A model that is not read yet, or cannot be, keeps nobody: a passage is
    /// answered at once, a question within its patience.
    #[test]
    fn a_model_that_cannot_be_read_keeps_nobody() {
        let (dir, _source, _link) = installed();
        assert!(Model::installed().is_none(), "nothing is installed");
        fs::create_dir(dir.path().join("model")).expect("made");
        for file in [
            "model/model.onnx",
            "model/tokenizer.json",
            "libonnxruntime.so",
        ] {
            fs::write(dir.path().join(file), "no model").expect("written");
        }
        fs::write(dir.path().join("libonnxruntime.dylib"), "none").expect("written");
        let model = Model::installed().expect("files are there");
        assert!(Arc::ptr_eq(&model, &Model::installed().expect("still")));
        let began = Instant::now();
        assert!(model.passage("a passage").is_none());
        assert!(began.elapsed() < Duration::from_millis(100));
        assert!(model.query("a question").is_none());
        assert!(began.elapsed() < PATIENCE + Duration::from_millis(500));
        assert!(!model.ready(LONG), "found broken, not waited for");
        assert!(matches!(model.desk().encoder, Place::Broken(_)));
        assert!(model.query("another").is_none());
        assert!(began.elapsed() < Duration::from_secs(10));
    }
}
