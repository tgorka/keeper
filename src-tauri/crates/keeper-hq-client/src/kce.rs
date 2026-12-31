//! Context follows the selected domain's live Keeper replica. It has no HTTP
//! transport, token file or pairing of its own. The device's existing gate
//! applies to every Syncular operation. Leases bound offline reads.
//!
//! The search index (JS/AD-8) shares its two things with it: the process's
//! one [`Model`], and the snapshot's texts with their vectors, read under the
//! same lease ([`Snapshot`]).

use anyhow::{ensure, Context as _, Result};
use keeper_graph_protocol::okf::{MAX_TAG_LEVELS, TAG};
use keeper_graph_protocol::tag::normalise;
pub use keeper_kce::e5::{DIM, PROFILE};
pub use keeper_kce::sync::{Document, Passage};
use keeper_kce::{e5::Encoder, engine, sync};
use keeper_ports::{ErrorClass, LinkState, Replica, ReplicaError, Source};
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
/// What is marked private in the domain at one moment, in the form of whoever tells it.
#[derive(Clone)]
pub struct Mark {
    pub what: Arc<dyn std::any::Any + Send + Sync>,
    /// The same one for the same marks, also in another process.
    pub digest: String,
}

/// What is marked private in the domain, once this device holds all that the server has told it of
/// and for at most that long. `None` while it does not, and where something is marked by now that
/// was not at the given one.
pub type Marks = dyn Fn(Option<&Mark>, Duration) -> Option<Mark> + Send + Sync;

/// Filters a KCE answer against what is marked private on this device (covering
/// server projection lag after a mark was pushed or synced locally).
pub type Without = dyn Fn(Value) -> Result<Option<Value>, NoAnswer> + Send + Sync;

/// Why a question of the context engine has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAnswer {
    /// More is known to come, or the snapshot is from before the last mark.
    StillFetching,
    Unavailable,
}

/// [`NoAnswer::StillFetching`], on its way out.
#[derive(Debug)]
struct StillFetching;

impl std::fmt::Display for StillFetching {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("more of this drive is still to come")
    }
}

impl std::error::Error for StillFetching {}

/// Beside the snapshot: the digest of what was marked before it was read.
const MARKED: &str = "marked";
/// How long a finished answer waits for the last look whether it may go out.
const LAST_LOOK: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2_000 });

pub struct Context {
    home: PathBuf,
    source: Box<Bind>,
    marks: Box<Marks>,
    without: Box<Without>,
    /// What was marked before the snapshot that is here was read, and of which replica.
    read_at: Mutex<Option<(Weak<dyn Replica>, Mark)>>,
    /// Somebody waits for a snapshot that is newer.
    hurry: Arc<tokio::sync::Notify>,
    model: Arc<Model>,
    proposals: bool,
    unruled: Unruled,
}

/// The replica whose server knew no rules when it was last asked for them. It
/// is asked again once that one connects anew, or another takes its place.
#[derive(Default)]
struct Unruled(Mutex<Option<Weak<dyn Replica>>>);

impl Unruled {
    fn held(&self) -> MutexGuard<'_, Option<Weak<dyn Replica>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `replica`'s server is asked for rules.
    fn asks(&self, replica: &Arc<dyn Replica>) -> bool {
        let held = self.held();
        held.as_ref()
            .is_none_or(|of| !of.ptr_eq(&Arc::downgrade(replica)))
    }

    fn knows_none(&self, replica: &Arc<dyn Replica>) {
        *self.held() = Some(Arc::downgrade(replica));
    }

    fn forget(&self) {
        *self.held() = None;
    }

    /// The link of the replica that is followed stands so now.
    fn sees(&self, link: LinkState) {
        if link != LinkState::Connected {
            self.forget();
        }
    }
}

/// What the device's own rows of the domain say of its places: they came by the
/// same link as the snapshot, and only choose among the rules that are in it.
struct Rows<'a> {
    source: &'a Source,
    saw_behind: std::sync::atomic::AtomicBool,
}

impl<'a> Rows<'a> {
    fn new(source: &'a Source) -> Self {
        Self {
            source,
            saw_behind: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn read(&self, sql: &str, param: Value) -> Vec<serde_json::Map<String, Value>> {
        if self.source.replica.arrears().behind {
            self.saw_behind.store(true, Ordering::SeqCst);
            return Vec::new();
        }
        let params = [json!(self.source.database), param];
        match self.source.replica.query(sql, &params) {
            Ok(rows) => {
                if self.source.replica.arrears().behind {
                    self.saw_behind.store(true, Ordering::SeqCst);
                    return Vec::new();
                }
                rows
            }
            Err(ReplicaError::Remote { code, .. }) if code == "still_fetching" => {
                self.saw_behind.store(true, Ordering::SeqCst);
                Vec::new()
            }
            Err(_) => Vec::new(),
        }
    }
}

impl engine::Places for Rows<'_> {
    fn topics(&self) -> HashMap<String, String> {
        let rows = self.read(
            "SELECT id, json_extract(properties, ?2) AS tag FROM kg_nodes \
             WHERE graph = ?1 AND kind = 'Collection' AND lifecycle = 'active' \
               AND json_type(properties, ?2) = 'text'",
            json!(format!("$.\"{TAG}\"")),
        );
        rows.iter()
            .filter_map(|row| {
                let tag = normalise(row.get("tag")?.as_str()?)?;
                let id = row.get("id")?.as_str()?;
                (tag.split('/').count() <= MAX_TAG_LEVELS).then(|| (id.to_owned(), tag))
            })
            .collect()
    }

    fn folder(&self, entry: &str) -> Option<String> {
        const SQL: &str = "WITH RECURSIVE above (id, depth) AS ( \
               SELECT parent_id, 0 FROM files_entries WHERE domain = ?1 AND id = ?2 \
               UNION SELECT f.parent_id, a.depth + 1 FROM above a \
                 JOIN files_entries f ON f.id = a.id AND f.domain = ?1 WHERE a.depth < 64) \
             SELECT r.node_id AS id FROM above a \
               JOIN kg_file_refs r ON r.graph = ?1 AND r.entry_id = a.id \
               JOIN kg_nodes n ON n.graph = ?1 AND n.id = r.node_id AND n.lifecycle = 'active' \
             ORDER BY a.depth LIMIT 1";
        let rows = self.read(SQL, json!(entry));
        Some(rows.first()?.get("id")?.as_str()?.to_owned())
    }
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

/// How long an agent's question waits for a snapshot that is being renewed. A
/// change of a few files takes a second or two; the wire gives a query thirty.
const SOON: Duration = Duration::from_millis(if cfg!(test) { 2_000 } else { 12_000 });

/// The snapshot under `root`, once whoever writes the next one is through. That one
/// alone may be read then: a change is known, and the last one is not shown again.
fn open_soon(root: &Path, client: &str) -> Result<rusqlite::Connection> {
    let began = Instant::now();
    loop {
        // Asked before the snapshot is, and after: a renewal may end or begin between.
        let renewing = sync::renewing(root);
        match sync::open(root, client) {
            Err(_) if (renewing || sync::renewing(root)) && began.elapsed() < SOON => {
                std::thread::sleep(Duration::from_millis(50));
            }
            opened => return opened,
        }
    }
}

/// How long an idle encoder stays resident before its ~860–910 MB ONNX session
/// is released; the next caller transparently reloads it.
const IDLE_TTL: Duration = Duration::from_secs(120);

/// The embedding model installed on this device. It is read when it is first
/// wanted, lent to one at a time, whoever asks (JS/AD-8), and unloaded once it
/// has stood idle for [`IDLE_TTL`].
pub struct Model {
    dir: PathBuf,
    library: PathBuf,
    idle_ttl: Duration,
    #[cfg(test)]
    loader: Option<Box<dyn Fn() -> Result<Loaded> + Send + Sync>>,
    desk: Mutex<Desk>,
    /// Told when anything on the desk changed.
    moved: Condvar,
}

struct Desk {
    encoder: Place,
    /// Those who wait for it. A passage has all the time there is, so it is
    /// not begun before them.
    waiting: usize,
    /// When the encoder last arrived on the desk (`Place::Here` installed or
    /// returned from a [`Loan`]).
    last_used: Instant,
}

enum Loaded {
    Real(Box<Encoder>),
    #[cfg(test)]
    Fake {
        _live: Arc<()>,
        vector: Vec<f32>,
    },
}

impl Loaded {
    fn query(&mut self, text: &str) -> Result<Vec<f32>> {
        match self {
            Self::Real(encoder) => encoder.query(text),
            #[cfg(test)]
            Self::Fake { vector, .. } => {
                let _ = text;
                Ok(vector.clone())
            }
        }
    }

    fn passage(&mut self, text: &str) -> Result<Vec<f32>> {
        match self {
            Self::Real(encoder) => encoder.passage(text),
            #[cfg(test)]
            Self::Fake { vector, .. } => {
                let _ = text;
                Ok(vector.clone())
            }
        }
    }
}

/// Where the encoder is.
enum Place {
    NotYet,
    /// Being read, or about to be.
    Wanted,
    Here(Loaded),
    Lent,
    Broken(Instant),
}

/// The encoder, for as long as it is needed. It comes back even from one who
/// panics.
struct Loan<'a> {
    model: &'a Model,
    encoder: Option<Loaded>,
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
        if let Some(encoder) = self.encoder.take() {
            desk.last_used = Instant::now();
            desk.encoder = Place::Here(encoder);
        } else {
            desk.encoder = Place::NotYet;
        }
        drop(desk);
        self.model.moved.notify_all();
    }
}

impl Model {
    fn spawn_reader(model: &Arc<Self>) {
        let reader = Arc::clone(model);
        let thread = std::thread::Builder::new().name("keeper-model".to_owned());
        if let Err(error) = thread.spawn(move || reader.read()) {
            tracing::warn!(%error, "the embedding model cannot be read");
            model.desk().encoder = Place::Broken(Instant::now());
        }
    }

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
                idle_ttl: IDLE_TTL,
                #[cfg(test)]
                loader: None,
                desk: Mutex::new(Desk {
                    encoder: Place::NotYet,
                    waiting: 0,
                    last_used: Instant::now(),
                }),
                moved: Condvar::new(),
            });
            // Made here and not when the model is first wanted: the runtime's
            // threads take the priority of the one that loads it, and the
            // index wants it from a thread that stands behind all others.
            Self::spawn_reader(&model);
            model
        }))
    }

    #[cfg(test)]
    fn with_test_loader(
        idle_ttl: Duration,
        loader: impl Fn() -> Result<Loaded> + Send + Sync + 'static,
    ) -> Arc<Self> {
        let model = Arc::new(Self {
            dir: PathBuf::new(),
            library: PathBuf::new(),
            idle_ttl,
            loader: Some(Box::new(loader)),
            desk: Mutex::new(Desk {
                encoder: Place::NotYet,
                waiting: 0,
                last_used: Instant::now(),
            }),
            moved: Condvar::new(),
        });
        Self::spawn_reader(&model);
        model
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

    /// The thread that reads the model each time it is wanted, and drops it
    /// outside the mutex once it has stood idle for [`Self::idle_ttl`].
    fn read(&self) {
        loop {
            let mut evicted: Option<Loaded> = None;
            {
                let mut desk = self.desk();
                loop {
                    match &desk.encoder {
                        Place::Wanted => break,
                        Place::Here(_) if desk.waiting == 0 => {
                            let left = self.idle_ttl.saturating_sub(desk.last_used.elapsed());
                            if left.is_zero() {
                                if let Place::Here(encoder) =
                                    std::mem::replace(&mut desk.encoder, Place::NotYet)
                                {
                                    evicted = Some(encoder);
                                }
                                break;
                            }
                            desk = self
                                .moved
                                .wait_timeout(desk, left)
                                .unwrap_or_else(PoisonError::into_inner)
                                .0;
                        }
                        Place::NotYet | Place::Here(_) | Place::Lent | Place::Broken(_) => {
                            desk = self
                                .moved
                                .wait(desk)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    }
                }
            }
            if let Some(encoder) = evicted {
                drop(encoder);
                tracing::info!("the embedding model was unloaded after idle");
                continue;
            }
            let began = Instant::now();
            let load = || -> Result<Loaded> {
                #[cfg(test)]
                if let Some(loader) = &self.loader {
                    return loader();
                }
                Encoder::load(&self.dir, &self.library)
                    .map(|encoder| Loaded::Real(Box::new(encoder)))
            };
            let loaded = catch_unwind(AssertUnwindSafe(load))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the runtime panicked")));
            let mut desk = self.desk();
            desk.encoder = match loaded {
                Ok(encoder) => {
                    let took_ms = began.elapsed().as_millis();
                    tracing::info!(took_ms, "the embedding model is loaded");
                    desk.last_used = Instant::now();
                    Place::Here(encoder)
                }
                Err(error) => {
                    tracing::warn!(%error, "the embedding model could not be loaded");
                    Place::Broken(Instant::now())
                }
            };
            drop(desk);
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
        marks: impl Fn(Option<&Mark>, Duration) -> Option<Mark> + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        Self::configured_with_filter(source, marks, |value| Ok(Some(value)))
    }

    /// [`Self::configured`] with a local privacy filter applied to every query
    /// and review answer before it leaves this device.
    pub fn configured_with_filter(
        source: impl Fn() -> Option<(String, Source)> + Send + Sync + 'static,
        marks: impl Fn(Option<&Mark>, Duration) -> Option<Mark> + Send + Sync + 'static,
        without: impl Fn(Value) -> Result<Option<Value>, NoAnswer> + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        let home = home()?;
        let context = Arc::new(Self {
            model: Model::shared(&home),
            home,
            source: Box::new(source),
            marks: Box::new(marks),
            without: Box::new(without),
            read_at: Mutex::default(),
            hurry: Arc::default(),
            proposals: std::env::var_os("KEEPER_CONTEXT_PROPOSALS").is_some_and(|s| s == "review"),
            unruled: Unruled::default(),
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

    fn read_at(&self) -> MutexGuard<'_, Option<(Weak<dyn Replica>, Mark)>> {
        self.read_at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The snapshot of `binding` was read when `mark` stood.
    fn stands_at(&self, binding: &Binding, mark: Mark) {
        *self.read_at() = Some((Arc::downgrade(&binding.source.replica), mark));
    }

    /// Wait until the snapshot of `binding` is one from after the last mark that came here, for at
    /// most `patience`: until then it may tell of what is private by now. One that an earlier
    /// process read counts where the same is marked now as was then.
    fn covers(&self, binding: &Binding, patience: Duration) -> Result<()> {
        let began = Instant::now();
        loop {
            let left = patience.saturating_sub(began.elapsed());
            let replica = Arc::downgrade(&binding.source.replica);
            let read_at = self.read_at().clone();
            match read_at.filter(|(of, _)| of.ptr_eq(&replica)) {
                Some((_, at)) if (self.marks)(Some(&at), left).is_some() => return Ok(()),
                Some(_) => {}
                None => {
                    let known = fs::read_to_string(binding.root.join(MARKED)).ok();
                    let now = known.and_then(|known| {
                        (self.marks)(None, left).filter(|now| now.digest == known.trim())
                    });
                    if let Some(now) = now {
                        self.stands_at(binding, now);
                        return Ok(());
                    }
                }
            }
            // The server refused this device: there will be no newer one.
            ensure!(!binding.root.join("denied").exists(), UNAVAILABLE);
            if began.elapsed() >= patience {
                return Err(StillFetching.into());
            }
            self.hurry.notify_one();
            std::thread::sleep(Duration::from_millis(50));
        }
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
        // Before the server is asked: what is marked meanwhile is waited for again.
        let mark = (self.marks)(None, SOON).ok_or(StillFetching)?;
        let mut batches = 0_usize;
        let mut query = |params: Value| -> Result<Value> {
            self.check(binding)?;
            let manifest = params["kind"] == "manifest";
            let asked_rules = manifest && params["version"] == json!(sync::RULED);
            let response = source.replica.remote_query("context.replica", params);
            let mut rows = response.map_err(|e| {
                match &e {
                    // An older server says the same of a version it does not
                    // know: the next question tells which of the two it is.
                    ReplicaError::Remote { code, .. }
                        if asked_rules && code == "operation.forbidden" =>
                    {
                        tracing::info!("the server refuses rules of places: going on without");
                        self.unruled.knows_none(&source.replica);
                        return anyhow::Error::new(sync::Refused);
                    }
                    ReplicaError::Remote {
                        code, retryable, ..
                    } => {
                        if !retryable
                            || matches!(
                                e.class(),
                                ErrorClass::Credential
                                    | ErrorClass::Revoked
                                    | ErrorClass::Forbidden
                            )
                        {
                            sync::deny(&binding.root);
                            tracing::warn!(retryable, "context operation refused");
                            return anyhow::anyhow!(UNAVAILABLE);
                        }
                        // Busy, or something went wrong there: nobody was refused.
                        tracing::warn!(%code, "context operation put off");
                        return anyhow::Error::new(sync::Interrupted);
                    }
                    ReplicaError::Unheard { .. } => {
                        tracing::debug!("context offline");
                        return anyhow::Error::new(sync::Interrupted);
                    }
                    ReplicaError::Client(_) | ReplicaError::Closed => {
                        tracing::warn!("context transport unavailable");
                        return anyhow::Error::new(sync::Interrupted);
                    }
                    ReplicaError::NotSyncing | ReplicaError::Rejected { .. } => {
                        tracing::warn!("context is not synced here");
                    }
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
        let ruled = self.unruled.asks(&source.replica);
        let refreshed = sync::refresh(&binding.root, &source.client, ruled, &mut query);
        // Refused either way it was the device that was meant, not the version.
        if ruled && refreshed.is_err() {
            self.unruled.forget();
        }
        let after = sync::stamp(&binding.root);
        // Without one, some may have been told to wait for it.
        if after != before || after.is_none() {
            tell(&binding.root);
        }
        refreshed?;
        keep_mark(&binding.root, &mark.digest);
        self.stands_at(binding, mark);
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
        owner.unruled.sees(before.link);
        let hurry = Arc::clone(&owner.hurry);
        let following = Arc::downgrade(&owner);
        let sees = |link| {
            if let Some(owner) = following.upgrade() {
                owner.unruled.sees(link);
            }
        };
        let mut refresh = tokio::task::spawn_blocking(move || owner.refresh(&binding).is_ok());
        // A link that goes and comes back meanwhile is a new one, though it then
        // stands as it did before.
        let mut anew = false;
        let ok = loop {
            tokio::select! {
                done = &mut refresh => break done.unwrap_or(false),
                Ok(()) = changes.changed() => {
                    let link = changes.borrow_and_update().link;
                    anew |= link != before.link;
                    sees(link);
                }
            }
        };
        if !ok {
            tracing::warn!("context refresh deferred");
        }
        let wait = if ok { 90 } else { 15 };
        if !ok {
            // However many wait for it.
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        let next = changes.wait_for(|current| {
            sees(current.link);
            current.rows != before.rows
                || current.directory != before.directory
                || current.link != before.link
        });
        let next = tokio::time::timeout(Duration::from_secs(wait), next);
        let moved = tokio::select! {
            // Somebody waits for it now.
            () = hurry.notified() => false,
            moved = next, if !anew => moved.is_ok(),
            () = tokio::time::sleep(Duration::from_secs(3)), if anew => false,
        };
        if moved {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(3)) => {}
                () = hurry.notified() => {}
            }
        }
    }
}

/// Keep `digest` beside the snapshot under `root`. Where that fails, the next process waits for
/// a snapshot of its own.
fn keep_mark(root: &Path, digest: &str) {
    let staged = root.join("marked.new");
    let kept = fs::write(&staged, digest).and_then(|()| fs::rename(&staged, root.join(MARKED)));
    if let Err(error) = kept {
        let _ = fs::remove_file(root.join(MARKED));
        tracing::warn!(%error, "what was marked with the snapshot could not be kept");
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
    ///
    /// # Errors
    ///
    /// Why there is no answer, and no more of it.
    pub fn call(&mut self, operation: &str, input: Value) -> Result<Value, NoAnswer> {
        self.execute(operation, input).map_err(|error| {
            if error.is::<StillFetching>() {
                NoAnswer::StillFetching
            } else {
                NoAnswer::Unavailable
            }
        })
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
        context.covers(&binding, SOON)?;
        let db = open_soon(&binding.root, &source.client)?;
        let generation = identity(&db, &source.database)?;
        let places = Rows::new(source);
        let mut encode = |text: &str| context.model.lend(LONG).context(UNAVAILABLE)?.query(text);
        let result = self
            .engine
            .call_in(&db, &places, name, &input["arguments"], &mut encode);
        drop(db);
        if places.saw_behind.load(Ordering::SeqCst) {
            return Err(anyhow::Error::new(StillFetching));
        }
        let answer = result?;
        context.check(&binding)?;
        ensure!(
            identity(&open()?, &source.database)? == generation,
            UNAVAILABLE
        );
        context.covers(&binding, LAST_LOOK)?;
        let original = answer.clone();
        let answer = match (context.without)(answer) {
            Ok(Some(filtered)) if filtered == original => filtered,
            Ok(Some(_)) | Ok(None) => {
                context.hurry.notify_one();
                return Err(anyhow::Error::new(StillFetching));
            }
            Err(NoAnswer::StillFetching) => return Err(anyhow::Error::new(StillFetching)),
            Err(NoAnswer::Unavailable) => anyhow::bail!(UNAVAILABLE),
        };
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
        if op != "kce.decide" {
            self.context.covers(&binding, SOON)?;
        }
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
        // What cites a file the snapshot does not have, a private one among them, is
        // told to nobody here.
        let db = sync::open(&binding.root, &source.client)?;
        let mut file = db.prepare("SELECT 1 FROM files WHERE entry_id=?")?;
        let mut held = |entry: &str| file.exists([entry]).unwrap_or(false);
        let answer = cited(Value::Object(rows.pop().context(UNAVAILABLE)?), &mut held)
            .context(UNAVAILABLE)?;
        drop(file);
        drop(db);
        ensure!(current()? == generation, UNAVAILABLE);
        self.context.covers(&binding, LAST_LOOK)?;
        let original = answer.clone();
        match (self.context.without)(answer) {
            Ok(Some(filtered)) if filtered == original => Ok(filtered),
            Ok(Some(_)) | Ok(None) => {
                self.context.hurry.notify_one();
                Err(anyhow::Error::new(StillFetching))
            }
            Err(NoAnswer::StillFetching) => Err(anyhow::Error::new(StillFetching)),
            Err(NoAnswer::Unavailable) => anyhow::bail!(UNAVAILABLE),
        }
    }
}

/// `value` without the members of its lists that cite a file that is not `held`;
/// `None` when it cites one itself.
fn cited(value: Value, held: &mut impl FnMut(&str) -> bool) -> Option<Value> {
    match value {
        Value::Array(all) => {
            let kept = all.into_iter().filter_map(|value| cited(value, held));
            Some(Value::Array(kept.collect()))
        }
        Value::Object(fields) => {
            let entry = fields.get("entry_id").and_then(Value::as_str);
            if entry.is_some_and(|entry| !held(entry)) {
                return None;
            }
            let kept = fields
                .into_iter()
                .map(|(key, value)| Some((key, cited(value, held)?)));
            Some(Value::Object(kept.collect::<Option<_>>()?))
        }
        other => Some(other),
    }
}

#[cfg(test)]
mod tests {
    use keeper_ports::{Opener as _, ReplicaSpec};
    use keeper_testkit::scripted::Scripted;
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
        sync::refresh(root, "ana.1", false, &mut |request| {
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

    /// A server's word on `context.replica`, for a test to write.
    type Said = std::result::Result<Vec<serde_json::Map<String, Value>>, ReplicaError>;

    fn refused() -> Said {
        Err(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "forbidden".to_owned(),
            retryable: false,
        })
    }

    /// What is marked at `moment`.
    fn mark(moment: u64) -> Mark {
        Mark {
            what: Arc::new(moment),
            digest: moment.to_string(),
        }
    }

    /// A context over a real replica whose server is `server`, and what that was
    /// asked, in order.
    fn followed(
        dir: &tempfile::TempDir,
        server: impl Fn(&Value) -> Said + Send + Sync + 'static,
    ) -> (Arc<Context>, Source, Arc<Scripted>) {
        let spec = ReplicaSpec {
            database: "tgdrive".to_owned(),
            path: dir.path().join("rows.sqlite"),
            client_id: Some("ana.1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let rows = keeper_replica::SyncularReplica::open(spec).expect("opens");
        let scripted = Arc::new(Scripted::linked(Arc::new(rows)));
        scripted.set_server(move |name, params| {
            assert_eq!(name, "context.replica");
            Some(server(params))
        });
        let source = Source {
            database: "tgdrive".to_owned(),
            replica: Arc::clone(&scripted) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        };
        let lent = source.clone();
        let context = Arc::new(Context {
            model: Model::shared(dir.path()),
            home: dir.path().to_owned(),
            source: Box::new(move || Some((SERVER.to_owned(), lent.clone()))),
            marks: Box::new(|_, _| Some(mark(0))),
            without: Box::new(|value| Ok(Some(value))),
            read_at: Mutex::default(),
            hurry: Arc::default(),
            proposals: false,
            unruled: Unruled::default(),
        });
        (context, source, scripted)
    }

    /// The generation of `text` as the contract sends it to `request`.
    fn answered(request: &Value, generation: char, more: &Value) -> Said {
        let generation = generation.to_string().repeat(64);
        let known = request["known"] == json!(generation);
        let expires = chrono::Utc::now().timestamp_millis() + 60_000;
        let mut answer = json!({"version": request["version"], "profile": PROFILE, "epoch": "1",
            "generation": generation, "unchanged": known, "expires_ms": expires,
            "files": [], "nodes": [], "edges": []});
        if request["version"] == 3 {
            answer["rules"] = json!([]);
        }
        if let (false, Some(more)) = (known, more.as_object()) {
            for (key, value) in more {
                answer[key] = value.clone();
            }
        }
        let Value::Object(row) = answer else {
            unreachable!()
        };
        Ok(vec![row])
    }

    /// An older server refuses version 3 as it refuses a device. It is asked for
    /// version 2 then and at every later pull, and for version 3 again once the
    /// link came back; a device that is refused both keeps nothing.
    #[test]
    fn a_server_without_rules_is_asked_for_them_once_a_connect() {
        let (dir, _source, _link) = installed();
        let admits = Arc::new(AtomicBool::new(true));
        let admitted = Arc::clone(&admits);
        let (context, source, server) = followed(&dir, move |request| {
            match request["version"] == 2 && admitted.load(Ordering::SeqCst) {
                true => answered(request, 'a', &json!({})),
                false => refused(),
            }
        });
        let mut seen = 0;
        let mut pull = |ok: bool| -> Vec<Value> {
            let binding = context.bind().expect("bound");
            assert_eq!(context.refresh(&binding).is_ok(), ok);
            let calls = server.remote_calls();
            let asked = calls[seen..].iter();
            let versions = asked.map(|(_, params)| params["version"].clone()).collect();
            seen = calls.len();
            versions
        };
        assert_eq!(
            pull(true),
            [3, 2, 2],
            "asked, and then its first manifest twice"
        );
        assert_eq!(pull(true), [2]);
        assert_eq!(pull(true), [2]);
        for link in [
            LinkState::Connected,
            LinkState::Offline,
            LinkState::Connected,
        ] {
            context.unruled.sees(link);
        }
        assert_eq!(pull(true), [3, 2]);
        assert_eq!(pull(true), [2]);

        let at = root(dir.path(), SERVER, &source).expect("a place");
        assert!(sync::leased(&at, "ana.1").is_some());
        context.unruled.sees(LinkState::Connecting);
        admits.store(false, Ordering::SeqCst);
        assert_eq!(pull(false), [3, 2]);
        assert_eq!(sync::leased(&at, "ana.1"), None);
        // It was the device that was refused, so the version is asked for again.
        admits.store(true, Ordering::SeqCst);
        assert_eq!(pull(true), [3, 2, 2]);
    }

    /// The link that goes and comes back is seen by the one who follows it, also
    /// between two pulls.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_connect_is_seen_by_the_follower() {
        let (dir, _source, _link) = installed();
        let knows = Arc::new(AtomicBool::new(false));
        let learned = Arc::clone(&knows);
        let (context, source, server) = followed(&dir, move |request| {
            match request["version"] == 2 || learned.load(Ordering::SeqCst) {
                true => answered(request, 'a', &json!({})),
                false => refused(),
            }
        });
        let follower = tokio::spawn(follow(Arc::downgrade(&context)));
        let until = |what: &'static str, done: &dyn Fn() -> bool| {
            let began = Instant::now();
            while !done() {
                assert!(began.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let at = root(dir.path(), SERVER, &source).expect("a place");
        let version = || {
            let lease = read_lease(&at).ok()?;
            lease["version"].as_str().map(str::to_owned)
        };
        until("a first pull", &|| version().as_deref() == Some("2"));
        until("and that it knows none", &|| {
            !context.unruled.asks(&source.replica)
        });
        knows.store(true, Ordering::SeqCst);
        server.set_link(LinkState::Offline);
        until("the link went", &|| context.unruled.asks(&source.replica));
        server.set_link(LinkState::Connected);
        until("rules after a connect", &|| {
            version().as_deref() == Some("3")
        });
        follower.abort();
    }

    /// E06-REQ-17, the whole way: a rule the server sent is beside a page two
    /// places below it, by the topic of its tag, which this device's rows tell;
    /// a rule of another place is not, and one that is only in those rows is no
    /// rule to an agent.
    #[test]
    fn an_agent_gets_the_rules_of_the_places_above_a_page() {
        let (dir, _source, _link) = installed();
        let id = |n: u32| format!("01JF{n:022}");
        const TEXT: &str = "What the lecture said.";
        let (root, wiki, study, garden, page, loose) = (id(1), id(2), id(3), id(4), id(5), id(6));
        let node = |id: &str, kind: &str, title: &str, tags: Value| json!({"id": id, "kind": kind, "title": title, "revision": "1", "tags": tags});
        let edge = |n: u32, from: &str, to: &str| json!({"id": id(n), "from_id": from, "to_id": to, "type": "contains", "revision": "1"});
        let rule = |n: u32, text: &str, place: &str| {
            json!({"id": id(n), "title": format!("Rules {n}"), "text": text, "revision": "1",
                "places": [place]})
        };
        let hex = |id: String| id.trim_start_matches("sha256:").to_owned();
        let mut vector = [0_u8; DIM * 4];
        vector[..4].copy_from_slice(&1_f32.to_le_bytes());
        let pins = [("page", json!(page)), ("loose", Value::Null)].map(|(entry, node)| {
            json!({"entry_id": entry, "revision": "1", "content_id": blob_id(TEXT.as_bytes()),
                "node_id": node})
        });
        let files: Vec<_> = pins
            .iter()
            .map(|pin| {
                let mut file = pin.clone();
                file["size"] = json!(TEXT.len());
                file
            })
            .collect();
        let documents: Vec<_> = pins
            .iter()
            .map(|pin| {
                use base64::Engine as _;
                let mut file = pin.clone();
                file["title"] = json!("Lecture");
                file["text"] = json!(TEXT);
                file["bindings"] = json!([{
                    "ordinal": 1, "byte_start": 0, "byte_end": TEXT.len(), "heading": "",
                    "input_digest": hex(blob_id(format!("Lecture\n\n{TEXT}").as_bytes())),
                    "vector_digest": hex(blob_id(&vector)),
                    "vector": base64::engine::general_purpose::STANDARD.encode(vector),
                }]);
                file
            })
            .collect();
        let manifest = json!({
            "files": files,
            "nodes": [
                node(&root, "Collection", "Drive", json!([])),
                node(&wiki, "Collection", "Wiki", json!([])),
                node(&study, "Collection", "Study", json!([])),
                node(&garden, "Collection", "Garden", json!([])),
                node(&page, "Resource", "Lecture", json!(["study/languages"])),
            ],
            "edges": [edge(11, &root, &wiki), edge(12, &wiki, &study), edge(13, &wiki, &garden),
                edge(14, &wiki, &page)],
            "rules": [rule(21, "Everywhere.", &root), rule(22, "In the garden.", &garden),
                rule(23, "In the topic.", &study)],
        });
        let (context, source, _server) = followed(&dir, move |request| {
            if request["kind"] == "files" {
                let answer =
                    json!({"version": 3, "profile": PROFILE, "epoch": "1", "files": documents});
                return Ok(vec![answer.as_object().cloned().expect("a row")]);
            }
            answered(request, 'a', &manifest)
        });
        let upsert = |table: &str, values: Value| keeper_ports::RowOp::Upsert {
            table: table.to_owned(),
            values: values.as_object().cloned().expect("a row"),
            base_version: None,
        };
        let row = |id: &str, kind: &str, properties: Value| {
            upsert(
                "kg_nodes",
                json!({"id": id, "graph": "tgdrive", "kind": kind, "title": "T", "description": null,
                    "description_source_id": null, "properties": properties.to_string(),
                    "lifecycle": "active", "merged_into_id": null, "revision": "1",
                    "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
                    "author_actor": "server", "author_client": "server"}),
            )
        };
        let entry = |id: &str, parent: &str, kind: &str| {
            upsert(
                "files_entries",
                json!({"id": id, "domain": "tgdrive", "drive_key": "tgdrive/main",
                    "parent_id": parent, "name": id, "name_fold": id, "kind": kind,
                    "content_id": null, "size": 1, "media_type": null, "mtime_ms": 1,
                    "mode": "normal", "revision": "1", "lifecycle": "live",
                    "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                    "author_actor": "ana", "author_client": "ana.1"}),
            )
        };
        let rows = vec![
            row(&study, "Collection", json!({"keeper:tag": "study"})),
            row(&garden, "Collection", json!({})),
            row(&loose, "Guidance", json!({})),
            entry("top", "top", "dir"),
            entry("beds", "top", "dir"),
            entry("new", "beds", "dir"),
            entry("loose", "new", "file"),
            upsert(
                "kg_file_refs",
                json!({"entry_id": "beds", "graph": "tgdrive", "node_id": garden,
                    "node_kind": "Collection"}),
            ),
        ];
        source.replica.mutate(rows).expect("the device's rows");
        context
            .refresh(&context.bind().expect("bound"))
            .expect("pulled");
        let mut session = context.session();
        let mut ask = |tool: &str, arguments: Value| {
            let input = json!({"name": tool, "arguments": arguments});
            let answer = session.call("kce.read", input).expect("an answer");
            let rules = answer["structuredContent"]["rules"].as_array().cloned();
            let texts = rules.expect("rules").into_iter();
            texts.map(|rule| rule["text"].clone()).collect::<Vec<_>>()
        };
        let read = ask("context_read", json!({"entry_id": "page"}));
        assert_eq!(read, ["Everywhere.", "In the topic."]);
        assert_eq!(ask("context_focus", json!({"root": wiki})), ["Everywhere."]);
        // One without a node lies in a folder two below the garden's.
        let read = ask("context_read", json!({"entry_id": "loose"}));
        assert_eq!(read, ["Everywhere.", "In the garden."]);
    }

    /// A snapshot from before the last mark may tell of what is private by now: it is read no more
    /// until the next one is here. While it cannot be told what is marked, none is read either.
    #[test]
    fn a_snapshot_from_before_a_mark_is_not_read() {
        let dir = tempfile::tempdir().expect("a folder");
        let (context, _source, _) = followed(&dir, |asked| answered(asked, 'a', &json!({})));
        let marked = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let unknown = u64::MAX;
        let mut context = Arc::into_inner(context).expect("nobody else has it");
        context.marks = {
            let marked = Arc::clone(&marked);
            Box::new(move |was, _| {
                let now = marked.load(Ordering::SeqCst);
                let was = was.map(|was| *was.what.downcast_ref::<u64>().expect("a number"));
                let stands = now != unknown && was.is_none_or(|was| was >= now);
                stands.then(|| mark(now))
            })
        };
        let binding = context.bind().expect("bound");
        let reads = || context.covers(&binding, Duration::ZERO).is_ok();
        assert!(!reads(), "none was read yet");
        context.refresh(&binding).expect("pulled");
        assert!(reads());
        marked.store(1, Ordering::SeqCst);
        assert!(!reads(), "something is marked since");
        context.refresh(&binding).expect("pulled");
        assert!(reads());
        marked.store(unknown, Ordering::SeqCst);
        assert!(!reads(), "more is to come");
        assert!(context.refresh(&binding).is_err());

        // Another process finds the snapshot, and no server.
        marked.store(1, Ordering::SeqCst);
        *context.read_at() = None;
        assert!(reads(), "the same is marked as when it was read");
        marked.store(2, Ordering::SeqCst);
        *context.read_at() = None;
        assert!(!reads(), "something is marked since");
    }

    /// Every change of the drive takes the snapshot away for as long as the next one
    /// is written: a question that comes then waits for it, and one that comes after
    /// a refusal, or while nobody writes, does not.
    #[test]
    fn a_question_waits_for_a_renewal_and_for_nothing_else() {
        let (dir, source, _link) = installed();
        let at = root(dir.path(), SERVER, &source).expect("a place");
        bring(&at, 'a', "one");
        assert!(open_soon(&at, "ana.1").is_ok());

        // Refused, or put off by a server that is busy: nobody writes.
        let held = at.join("denied");
        fs::write(&held, "").expect("denied");
        let began = Instant::now();
        assert!(open_soon(&at, "ana.1").is_err());
        assert!(began.elapsed() < SOON / 2);

        let writer = fs::File::options()
            .append(true)
            .open(at.join("sync.lock"))
            .expect("the lock");
        writer.try_lock().expect("nobody writes");
        // One that is not through in time is not waited for any longer.
        let began = Instant::now();
        assert!(open_soon(&at, "ana.1").is_err());
        assert!(began.elapsed() >= SOON);
        let renewal = std::thread::spawn(move || {
            std::thread::sleep(SOON / 4);
            fs::remove_file(held).expect("published");
            drop(writer);
        });
        assert!(open_soon(&at, "ana.1").is_ok());
        renewal.join().expect("it was through");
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

    #[test]
    fn an_idle_model_unloads_after_its_ttl_and_reloads_on_next_use() {
        use std::sync::atomic::AtomicUsize;

        let loads = Arc::new(AtomicUsize::new(0));
        let tokens: Arc<Mutex<Vec<Weak<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let loads_for_loader = Arc::clone(&loads);
        let tokens_for_loader = Arc::clone(&tokens);
        let model = Model::with_test_loader(Duration::from_millis(50), move || {
            let n = loads_for_loader.fetch_add(1, Ordering::SeqCst) + 1;
            let live = Arc::new(());
            tokens_for_loader
                .lock()
                .expect("tokens")
                .push(Arc::downgrade(&live));
            Ok(Loaded::Fake {
                _live: live,
                vector: vec![n as f32],
            })
        });

        assert_eq!(model.query("first"), Some(vec![1.0]));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        let first_token = tokens.lock().expect("tokens")[0].clone();
        assert!(
            first_token.upgrade().is_some(),
            "resident immediately after use"
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        while first_token.upgrade().is_some() {
            assert!(Instant::now() < deadline, "idle model did not unload");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            matches!(model.desk().encoder, Place::NotYet),
            "desk returns to NotYet once unloaded"
        );

        // Next call transparently transitions NotYet -> Wanted and reloads.
        assert_eq!(model.query("second"), Some(vec![2.0]));
        assert_eq!(loads.load(Ordering::SeqCst), 2);
        let second_token = tokens.lock().expect("tokens")[1].clone();
        assert!(
            second_token.upgrade().is_some(),
            "reloaded instance is live"
        );
    }
}
