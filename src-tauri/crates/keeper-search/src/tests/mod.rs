//! The index over a real replica on a temporary file, its rows written as a
//! round writes them. What reads the texts and what embeds them are the
//! composition's, so here they are the tests' own.

#[cfg(unix)]
mod across;
mod answers;
mod changes;
mod code;
mod left_out;
mod meanings;
mod nearest;
mod order;
mod outside;
mod sizes;
mod slow;
mod timed;
mod unreadable;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use keeper_graph_api::{
    GraphSearchIndexVm, GraphSearchMode, GraphSearchPartVm, GraphSearchState, SearchIndex,
    SearchQuestion, SearchRanked, SearchRanking, NEAREST,
};
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_testkit::blob_id;
use rusqlite::hooks::{AuthContext, Authorization};
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Value};
use tempfile::TempDir;

use crate::store::{IndexFile, Trouble};
use crate::{Domain, Embedder, Entry, Indexes, Lease, News, Read, Texts, Unreadable};

pub const DB: &str = "tgdrive";
pub const SERVER: &str = "https://hq.example";

/// The bytes on this device, by content, and what was asked for.
#[derive(Default)]
pub struct Bytes {
    held: Mutex<HashMap<String, Vec<u8>>>,
    /// Answers other than the bytes alone, by entry.
    answers: Mutex<HashMap<String, Read>>,
    asked: Mutex<Vec<String>>,
    /// How long a read takes, in milliseconds.
    slow: AtomicU64,
    /// What was not told yet, and who is to be woken.
    news: Mutex<(Option<News>, Option<Waker>)>,
    /// The lease of what is lent.
    lease: Mutex<Option<Lease>>,
    /// The entries that were wanted no more.
    let_go: Mutex<Vec<String>>,
    /// How often what is needed no more was to go.
    pub tidied: AtomicU64,
}

impl Bytes {
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("asked").clone()
    }

    pub fn let_go(&self) -> Vec<String> {
        self.let_go.lock().expect("let go").clone()
    }

    pub fn answer(&self, entry: &str, read: Read) {
        let mut answers = self.answers.lock().expect("answers");
        answers.insert(entry.to_owned(), read);
    }

    /// Tells that the bytes of `entries` came, or that the lease is `lease` now.
    pub fn tell(&self, entries: &[u32], lease: Option<Lease>) {
        if lease.is_some() {
            *self.lease.lock().expect("lease") = lease;
        }
        let came = entries.iter().map(|n| id(*n)).collect();
        self.news(News { came, lent: None });
    }

    /// Tells that these are all that is lent now, each of the text given.
    pub fn lend(&self, lent: &[(u32, &str)]) {
        let lent = lent
            .iter()
            .map(|(n, text)| (id(*n), blob_id(text.as_bytes())));
        self.news(News {
            came: Vec::new(),
            lent: Some(lent.collect()),
        });
    }

    fn news(&self, more: News) {
        let mut news = self.news.lock().expect("news");
        let told = news.0.get_or_insert_default();
        told.came.extend(more.came);
        told.lent = more.lent.or(told.lent.take());
        if let Some(waker) = news.1.take() {
            waker.wake();
        }
    }

    pub fn slow(&self, time: Duration) {
        let time = u64::try_from(time.as_millis()).expect("short");
        self.slow.store(time, Ordering::SeqCst);
    }
}

impl Texts for Bytes {
    fn read(&self, entry: &Entry) -> Read {
        std::thread::sleep(Duration::from_millis(self.slow.load(Ordering::SeqCst)));
        self.asked.lock().expect("asked").push(entry.id.clone());
        if let Some(read) = self.answers.lock().expect("answers").get(&entry.id) {
            return read.clone();
        }
        match self.held.lock().expect("held").get(&entry.content_id) {
            Some(bytes) => entry.read(bytes.clone()),
            None => Read::NotHere,
        }
    }

    fn let_go(&self, entries: &[String]) {
        self.let_go
            .lock()
            .expect("let go")
            .extend_from_slice(entries);
    }

    fn lease(&self) -> Lease {
        self.lease.lock().expect("lease").unwrap_or(Lease::Over)
    }

    fn poll_news(&self, cx: &mut Context<'_>) -> Poll<News> {
        let mut news = self.news.lock().expect("news");
        match news.0.take() {
            Some(told) => Poll::Ready(told),
            None => {
                news.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    fn tidy(&self, _: &dyn Fn() -> bool) {
        self.tidied.fetch_add(1, Ordering::SeqCst);
    }
}

/// A device holding one drive.
pub struct World {
    pub dir: TempDir,
    pub replica: Arc<dyn Replica>,
    pub bytes: Arc<Bytes>,
    revision: AtomicU64,
}

pub fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

/// The drive's root folder.
pub const ROOT: u32 = 1;

impl World {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("a directory");
        let world = Self {
            replica: replica(dir.path().join("tgdrive.sqlite")),
            dir,
            bytes: Arc::default(),
            revision: AtomicU64::new(1),
        };
        world.folder(ROOT, ROOT, "notes");
        world
    }

    pub fn index_file(&self) -> PathBuf {
        self.dir.path().join("tgdrive.sqlite.search")
    }

    fn next(&self) -> String {
        self.revision.fetch_add(1, Ordering::SeqCst).to_string()
    }

    pub fn write(&self, ops: Vec<RowOp>) {
        self.replica.mutate(ops).expect("rows");
    }

    pub fn entry(
        &self,
        n: u32,
        parent: u32,
        name: &str,
        kind: &str,
        bytes: Option<&[u8]>,
    ) -> RowOp {
        let revision = self.next();
        row(
            "files_entries",
            json!({
                "id": id(n), "domain": DB, "drive_key": format!("{DB}/notes"),
                "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
                "kind": kind, "content_id": bytes.map(blob_id), "size": bytes.map(<[u8]>::len),
                "media_type": null, "mtime_ms": u64::from(n), "mode": "normal",
                "revision": revision, "lifecycle": "live", "created_event_id": "e",
                "updated_event_id": "e", "updated_seq": revision, "author_actor": "ana",
                "author_client": "dev1",
            }),
        )
    }

    pub fn folder(&self, n: u32, parent: u32, name: &str) {
        self.write(vec![self.entry(n, parent, name, "dir", None)]);
    }

    pub fn deleted_entry(&self, n: u32, parent: u32, name: &str, kind: &str, bytes: Option<&[u8]>) {
        let revision = self.next();
        self.write(vec![row(
            "files_entries",
            json!({
                "id": id(n), "domain": DB, "drive_key": format!("{DB}/notes"),
                "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
                "kind": kind, "content_id": bytes.map(blob_id), "size": bytes.map(<[u8]>::len),
                "media_type": null, "mtime_ms": u64::from(n), "mode": "normal",
                "revision": revision, "lifecycle": "deleted", "created_event_id": "e",
                "updated_event_id": "e", "updated_seq": revision, "author_actor": "ana",
                "author_client": "dev1",
            }),
        )]);
    }

    /// A file whose bytes are on this device.
    pub fn file(&self, n: u32, parent: u32, name: &str, text: impl AsRef<[u8]>) {
        self.hold(text.as_ref());
        self.write(vec![self.entry(
            n,
            parent,
            name,
            "file",
            Some(text.as_ref()),
        )]);
    }

    /// `bytes` came to this device.
    pub fn hold(&self, bytes: &[u8]) {
        let mut held = self.bytes.held.lock().expect("held");
        held.insert(blob_id(bytes), bytes.to_vec());
    }

    pub fn node(&self, n: u32, title: &str, description: &str, properties: Value) {
        self.node_as(n, title, description, properties, "active");
    }

    pub fn node_as(&self, n: u32, title: &str, description: &str, properties: Value, life: &str) {
        self.write(vec![row(
            "kg_nodes",
            json!({
                "graph": DB, "id": id(n), "kind": "Resource", "title": title,
                "description": description, "description_source_id": null,
                "properties": properties.to_string(), "lifecycle": life, "merged_into_id": null,
                "revision": self.next(), "lifecycle_revision": "1", "created_event_id": "e",
                "updated_event_id": "e", "author_actor": "server", "author_client": "server",
            }),
        )]);
    }

    /// Node `node` is of file `entry`.
    pub fn bind(&self, entry: u32, node: u32) {
        self.write(vec![row(
            "kg_file_refs",
            json!({"entry_id": id(entry), "graph": DB, "node_id": id(node), "node_kind": "Resource"}),
        )]);
    }

    pub fn tag(&self, n: u32, text: &str, node: u32) {
        self.write(vec![
            row(
                "kg_tags",
                json!({"graph": DB, "id": id(n), "text": text, "label": null,
                       "revision": self.next(), "created_event_id": "e", "updated_event_id": "e",
                       "author_actor": "server", "author_client": "server"}),
            ),
            row(
                "kg_node_tags",
                json!({"graph": DB, "id": id(n + 1), "node_id": id(node), "tag_id": id(n),
                       "created_event_id": "e", "author_actor": "server",
                       "author_client": "server"}),
            ),
        ]);
    }

    pub fn delete(&self, table: &str, n: u32) {
        self.write(vec![RowOp::Delete {
            table: table.to_owned(),
            row_id: id(n),
            base_version: None,
        }]);
    }

    /// The drive's document of what it leaves out of the search.
    pub fn rules(&self, text: &str) {
        self.write(vec![rules_row(DB, text)]);
    }

    pub fn source(&self) -> Source {
        Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica),
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        }
    }

    pub fn domain(&self, embedder: Option<Arc<dyn Embedder>>) -> Domain {
        Domain {
            server: SERVER.to_owned(),
            source: self.source(),
            default: None,
            is_default_away: false,
            file: self.index_file(),
            texts: Arc::clone(&self.bytes) as Arc<dyn Texts>,
            embedder,
        }
    }

    /// The index's file, opened by nobody else.
    pub fn opened(&self) -> rusqlite::Connection {
        let file = IndexFile::new(self.index_file(), Unreadable::MadeAnew);
        file.open().expect("the file")
    }

    /// The index, followed.
    pub fn follow(&self, embedder: Option<Arc<dyn Embedder>>) -> Asked {
        let indexes = Arc::new(Indexes::open(vec![self.domain(embedder)]));
        Arc::clone(&indexes).follow();
        Asked(indexes)
    }

    /// The index, built.
    pub fn built(&self, embedder: Option<Arc<dyn Embedder>>) -> Asked {
        let asked = self.follow(embedder);
        asked.until_built();
        asked
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.replica.close();
        self.replica.join();
    }
}

pub fn replica(path: PathBuf) -> Arc<dyn Replica> {
    let spec = ReplicaSpec {
        database: DB.to_owned(),
        path,
        client_id: Some("ana.1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    };
    Arc::new(SyncularReplica::open(spec).expect("a replica"))
}

fn row(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("a row is an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

/// The document `text` in the shared configuration of `domain`.
pub fn rules_row(domain: &str, text: &str) -> RowOp {
    row(
        "config_values",
        json!({
            "key": "drive/search.toml", "dir": domain, "value": json!(text).to_string(),
            "value_blob": null, "revision": 1, "issuer": "ana", "updated_at_ms": 1,
            "author_actor": "ana", "author_client": "ana.1",
        }),
    )
}

/// An index to ask.
pub struct Asked(pub Arc<Indexes>);

impl Asked {
    pub fn rank(&self, mode: GraphSearchMode, text: &str) -> SearchRanking {
        let question = SearchQuestion {
            text: text.to_owned(),
            mode,
            nodes: false,
            nearest: Some(NEAREST),
            most: 2_000,
            until: None,
        };
        self.0.rank(SERVER, DB, &question).expect("an index")
    }

    pub fn hits(&self, mode: GraphSearchMode, text: &str) -> Vec<SearchRanked> {
        self.rank(mode, text).ranked
    }

    /// The titles `text` finds by words, best first.
    pub fn words(&self, text: &str) -> Vec<String> {
        titles(&self.hits(GraphSearchMode::Words, text))
    }

    pub fn index(&self) -> GraphSearchIndexVm {
        self.rank(GraphSearchMode::Words, "x").index
    }

    pub fn until_built(&self) {
        until("the index is built", || {
            let index = self.index();
            index.words == GraphSearchState::Ready && index.meaning != GraphSearchState::Building
        });
    }

    /// Waits until `text` finds exactly `titles`.
    pub fn until_words(&self, text: &str, titles: &[&str]) {
        let began = Instant::now();
        while self.words(text) != titles {
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "{text:?} finds {:?}, not {titles:?}",
                self.words(text)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The files whose connections may not read them, while that is so.
static SHUT: Mutex<Vec<(PathBuf, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// From now on a connection to `path` may read nothing while the answer is
/// true: as one that is not let in by what every connection asks first.
pub fn shut(path: &Path) -> Arc<AtomicBool> {
    let dir = path.parent().expect("a directory").canonicalize();
    let path = dir
        .expect("a directory")
        .join(path.file_name().expect("a name"));
    let shut = Arc::new(AtomicBool::new(true));
    SHUT.lock().expect("shut").push((path, Arc::clone(&shut)));
    shut
}

pub fn hooked(mut db: rusqlite::Connection) -> rusqlite::Result<rusqlite::Connection> {
    let path = db.path().map(PathBuf::from).unwrap_or_default();
    let shut = SHUT.lock().expect("shut");
    if let Some((_, shut)) = shut.iter().find(|(of, _)| *of == path) {
        let shut = Arc::clone(shut);
        db.authorizer(Some(move |_: AuthContext<'_>| {
            match shut.load(Ordering::SeqCst) {
                true => Authorization::Deny,
                false => Authorization::Allow,
            }
        }))?;
    }
    Ok(db)
}

/// Whether numbers are told as text, as some builds of SQLite do.
pub static IN_WORDS: AtomicBool = AtomicBool::new(false);

pub fn told(value: SqlValue) -> SqlValue {
    match value {
        SqlValue::Integer(n) if IN_WORDS.load(Ordering::SeqCst) => SqlValue::Text(n.to_string()),
        value => value,
    }
}

/// Looks, again and again, at the files this process has open, for those
/// SQLite makes for itself: they have no name in any directory. On Linux alone,
/// where a process can see its own; elsewhere nothing is watched, and
/// `every_connection_keeps_what_it_sorts_in_memory` is all there is.
pub struct Watched {
    #[cfg(target_os = "linux")]
    seen: Arc<Mutex<Vec<String>>>,
    #[cfg(target_os = "linux")]
    looks: Arc<AtomicU64>,
    #[cfg(target_os = "linux")]
    done: Arc<AtomicBool>,
}

#[cfg(not(target_os = "linux"))]
impl Watched {
    pub fn new() -> Self {
        Self {}
    }

    pub fn saw_none(&self) {
        println!("not watched: only Linux shows a process its own files");
    }
}

#[cfg(target_os = "linux")]
impl Watched {
    pub fn new() -> Self {
        let watched = Self {
            seen: Arc::default(),
            looks: Arc::default(),
            done: Arc::default(),
        };
        let seen = Arc::clone(&watched.seen);
        let looks = Arc::clone(&watched.looks);
        let done = Arc::clone(&watched.done);
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                let open = std::fs::read_dir("/proc/self/fd").expect("the open files");
                for file in open.flatten().filter_map(|fd| fd.path().read_link().ok()) {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    // `#` and a number where the system makes one without a name.
                    let own = name.starts_with("etilqs_")
                        || name.starts_with('#') && name.ends_with(" (deleted)");
                    let file = file.to_string_lossy().into_owned();
                    let mut seen = seen.lock().expect("seen");
                    if own && !seen.contains(&file) {
                        seen.push(file);
                    }
                }
                looks.fetch_add(1, Ordering::SeqCst);
                std::thread::yield_now();
            }
        });
        watched
    }

    /// Those that were seen until now.
    pub fn seen(&self) -> Vec<String> {
        assert!(self.looks.load(Ordering::SeqCst) > 100, "it looked");
        self.seen.lock().expect("seen").clone()
    }

    pub fn saw_none(&self) {
        assert_eq!(self.seen(), [""; 0]);
    }
}

#[cfg(target_os = "linux")]
impl Drop for Watched {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
    }
}

pub fn until(what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn plain(parts: &[GraphSearchPartVm]) -> String {
    parts.iter().map(|part| part.text.as_str()).collect()
}

/// What matched in `parts`.
pub fn marked(parts: &[GraphSearchPartVm]) -> Vec<&str> {
    parts
        .iter()
        .filter(|part| part.hit)
        .map(|part| part.text.as_str())
        .collect()
}

pub fn titles(hits: &[SearchRanked]) -> Vec<String> {
    hits.iter().map(|hit| plain(&hit.title)).collect()
}

/// The processor's time this thread has taken: what a question costs, where
/// the clock also counts what the rest of the machine does.
pub fn processor() -> Duration {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}
