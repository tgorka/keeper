//! The search index of the command line's own state (JS/AD-2): `serve` keeps
//! one beside the replica of each domain its socket reaches, and a verb run
//! in-process asks the one that is there, read-only, and never makes one. What
//! it reads and embeds with is what this device holds, as in keeperd
//! (`keeper-daemon`'s `search`, which this binary does not link); and as there,
//! `serve` has a note or a plain text that is only on the server fetched into
//! the file cache ([`keeper_search::fetch`]), and nothing else: source code is
//! fetched where a person's own keeper keeps the index (D-68). A verb run once
//! has nothing fetched. The index goes with what it was made of: when the domain
//! is left (`files`), and when the server still does not know this device after
//! ten minutes ([`Kept::removed`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use keeper_accounts_api::DomainKind;
use keeper_files::local::Probes;
use keeper_files::quiet::Refusals;
use keeper_files::readers::Arrivals;
use keeper_files::{Files, Layout};
#[cfg(feature = "native-kce")]
use keeper_graph_api::GraphSearchMode;
use keeper_graph_api::{SearchIndex, SearchQuestion, SearchRanking};
use keeper_ports::server::ServerUrl;
use keeper_ports::{Replica, Source};
use keeper_search::fetch::{Drive, Fetcher, Fetching};
use keeper_search::{Clock, Domain, Embedder, Entry, Indexes, Lease, News, Read, Texts};
use serde_json::{Map, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use crate::reach::Undiscovered;

mod server;

use server::OnServer;

/// Whether the operation `id` with `input` asks an index: `graph.search`
/// does, and a query that calls one of its `search.*` procedures.
fn asks(id: &str, input: &Map<String, Value>) -> bool {
    let query = || input.get("query").and_then(Value::as_str).unwrap_or("");
    match id {
        "graph.search" => true,
        "graph.cypher" => query().to_ascii_lowercase().contains("search."),
        _ => false,
    }
}

/// Whether what [`asks`] looks for meaning, not for words alone.
#[cfg(feature = "native-kce")]
fn means(input: &Map<String, Value>) -> bool {
    match input.get("query").and_then(Value::as_str) {
        Some(query) => {
            let query = query.to_ascii_lowercase();
            query.contains("search.meaning") || query.contains("search.best")
        }
        None => input.get("mode") != serde_json::to_value(GraphSearchMode::Words).ok().as_ref(),
    }
}

/// The longest a verb waits for the model to be read.
#[cfg(feature = "native-kce")]
const MODEL: Duration = Duration::from_secs(30);

/// What of its deadline a verb leaves for the search itself, or half of it
/// where that is less: the words answer without the model.
#[cfg(feature = "native-kce")]
const SEARCH: Duration = Duration::from_secs(2);

/// How long the model is waited for when so much time is `left`.
#[cfg(feature = "native-kce")]
fn patience(left: Option<Duration>) -> Duration {
    let left = left.map_or(MODEL, |left| left - SEARCH.min(left / 2));
    left.min(MODEL)
}

/// The index of the domain `database`, beside its replica
/// (`<state>/<database>.sqlite`).
pub(crate) fn file(state: &Path, database: &str) -> PathBuf {
    state.join(format!("{database}.search"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn domains(
    state: &Path,
    server: &str,
    sources: &[Source],
    general: Option<&Arc<dyn Replica>>,
    embedder: Option<Arc<dyn Embedder>>,
    bringing: Option<&Bringing>,
) -> Vec<Domain> {
    sources
        .iter()
        .map(|source| Domain {
            server: server.to_owned(),
            source: source.clone(),
            default: general.cloned(),
            // `--home` names one that opened, or there is none.
            is_default_away: false,
            file: file(state, &source.database),
            texts: Arc::new(HeldTexts::new(state, server, source, bringing)),
            embedder: embedder.clone(),
        })
        .collect()
}

/// The indexes `serve` keeps, until it ends or the server no longer knows this
/// device. Every call may wait for a disk: not for an async thread.
pub(crate) struct Kept {
    state: PathBuf,
    server: String,
    sources: Vec<Source>,
    /// The organisation's domain (`--home`), for what a drive with no list of
    /// its own leaves out of the search.
    home: Option<Source>,
    /// What the notes that are not here are fetched with; without one none is.
    token: Option<String>,
    held: Mutex<Held>,
    /// How long the device has been removed.
    clock: Clock,
    /// What the fetchers of one opening after the other have in common.
    fetching: Arc<Fetching>,
    refusals: Arc<Refusals>,
}

/// How the texts of one opening have what is not here brought.
struct Bringing {
    fetcher: Arc<Fetcher>,
    refusals: Arc<Refusals>,
    token: String,
}

/// How long a removed device keeps its indexes, closed: a sign-in that lapsed is
/// refused in the same words and is renewed elsewhere, and an index takes
/// minutes to build, or hours with meanings.
const REMOVED: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct Held {
    indexes: Option<Arc<Indexes>>,
    /// What brings the files its indexes lack. It ends with them.
    fetcher: Option<Arc<Fetcher>>,
    /// Since when every answer of the server was that it does not know this
    /// device.
    removed_since: Option<Instant>,
    /// `serve` ends: none is opened any more.
    stopped: bool,
}

impl Held {
    /// The indexes, to be stopped. Nothing more is fetched for them, and a file
    /// on its way is not waited for.
    fn take(&mut self) -> Option<Arc<Indexes>> {
        if let Some(fetcher) = self.fetcher.take() {
            fetcher.close();
        }
        self.indexes.take()
    }
}

impl Kept {
    /// None yet, of `sources`.
    pub(crate) fn of(
        state: &Path,
        server: &str,
        sources: &[Source],
        home: Option<Source>,
        token: Option<&str>,
    ) -> Self {
        Self {
            home,
            state: state.to_owned(),
            server: server.to_owned(),
            sources: sources.to_vec(),
            token: token.map(str::to_owned),
            held: Mutex::default(),
            clock: Clock::default(),
            fetching: Arc::new(Fetching::new(Probes::default().space)),
            refusals: Arc::default(),
        }
    }

    /// The server knows this device: they are opened, built and followed, where
    /// they are not.
    pub(crate) fn open(&self) {
        {
            let mut held = lock(&self.held);
            held.removed_since = None;
            if held.indexes.is_some() {
                return;
            }
        }
        let bringing = self.token.as_ref().map(|token| Bringing {
            fetcher: Fetcher::new(&self.fetching),
            refusals: Arc::clone(&self.refusals),
            token: token.clone(),
        });
        // Nobody else's list than the organisation's counts here.
        let home = self.home.as_ref().filter(|home| {
            crate::home::kind_of(&self.state, &self.server, &home.database)
                == Some(DomainKind::General)
        });
        let domains = domains(
            &self.state,
            &self.server,
            &self.sources,
            home.map(|home| &home.replica),
            embedder(),
            bringing.as_ref(),
        );
        // Where the data is protected a refusal may mean another key: nothing is
        // made anew then unless a person says so.
        let unreadable = match keeper_keyed::is_protected() {
            true => keeper_search::Unreadable::Stays,
            false => keeper_search::Unreadable::default(),
        };
        let indexes = Arc::new(Indexes::open_as(domains, unreadable));
        let mut held = lock(&self.held);
        if !held.stopped && held.indexes.is_none() {
            Arc::clone(&indexes).follow();
            held.indexes = Some(indexes);
            held.fetcher = bringing.map(|bringing| bringing.fetcher);
        }
    }

    /// What the server answered when it was asked again: one that does not
    /// answer changes nothing.
    pub(crate) fn discovered(&self, answer: &Result<(), Undiscovered>) {
        match answer {
            Ok(()) => self.open(),
            Err(why) if why.removed => self.removed(),
            Err(_) => {}
        }
    }

    /// Ends the work on them for good, before the replicas close. The names
    /// answer from then on.
    pub(crate) fn stop(&self) {
        let indexes = {
            let mut held = lock(&self.held);
            held.stopped = true;
            held.take()
        };
        if let Some(indexes) = indexes {
            indexes.stop();
        }
    }

    /// The server does not know this device: nothing answers from what its files
    /// say. Told so for ten minutes, every index of this state is deleted, those
    /// of an earlier `serve` too (JS/AD-2).
    pub(crate) fn removed(&self) {
        let now = self.clock.now();
        let (indexes, since) = {
            let mut held = lock(&self.held);
            let since = *held.removed_since.get_or_insert(now);
            (held.take(), since)
        };
        if let Some(indexes) = indexes {
            indexes.stop();
        }
        if now < since + REMOVED {
            return;
        }
        let Ok(files) = std::fs::read_dir(&self.state) else {
            return;
        };
        for file in files.flatten().map(|file| file.path()) {
            let name = file.file_name().and_then(|name| name.to_str());
            let of = name.and_then(|name| {
                let base = ["-wal", "-shm"]
                    .iter()
                    .find_map(|log| name.strip_suffix(log));
                base.unwrap_or(name).strip_suffix(".search")
            });
            if let Some(database) = of {
                crate::files::remove_database(&self::file(&self.state, database));
            }
        }
    }
}

impl SearchIndex for Kept {
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        let indexes = lock(&self.held).indexes.clone()?;
        indexes.rank(server, domain, question)
    }

    fn problem(&self, server: &str, domain: &str) -> Option<String> {
        let indexes = lock(&self.held).indexes.clone()?;
        indexes.problem(server, domain)
    }
}

/// For the operation `id` with `input`, the index of `source`'s domain as
/// another process left it, to ask and never to write; `None` where there is
/// none, or it is not asked. It reads files, and maybe the model, for which it
/// waits no longer than leaves time to answer within `deadline`.
#[cfg_attr(not(feature = "native-kce"), allow(unused_variables))]
pub(crate) fn existing(
    id: &str,
    input: &Map<String, Value>,
    state: &Path,
    server: &str,
    source: &Source,
    deadline: Option<Duration>,
) -> Option<Arc<dyn SearchIndex>> {
    if !asks(id, input) || !file(state, &source.database).is_file() {
        return None;
    }
    let began = Instant::now();
    #[cfg(feature = "native-kce")]
    let embedder = keeper_hq_client::kce::Model::installed().map(|model| {
        if means(input) {
            // It is read beside the index.
            model.ready(Duration::ZERO);
        }
        Arc::new(OnThisDevice {
            model,
            waits: false,
        })
    });
    #[cfg(not(feature = "native-kce"))]
    let embedder = embedder();
    let shared = embedder
        .clone()
        .map(|embedder| embedder as Arc<dyn Embedder>);
    let one = std::slice::from_ref(source);
    let domains = domains(state, server, one, None, shared, None);
    let indexes = Indexes::open_existing(domains);
    // A question waits some tenths of a second for the model, and a process
    // that asks once has all of it to read first.
    #[cfg(feature = "native-kce")]
    if let Some(embedder) = embedder.filter(|_| means(input)) {
        let left = deadline.map(|deadline| deadline.saturating_sub(began.elapsed()));
        embedder.model.ready(patience(left));
    }
    Some(Arc::new(indexes))
}

/// A domain's texts, as this state holds them, and what is done about the notes
/// it does not hold.
struct HeldTexts {
    #[cfg(feature = "native-kce")]
    snapshot: Option<Arc<keeper_hq_client::kce::Snapshot>>,
    server: String,
    source: Source,
    layout: Layout,
    /// Opened at the first text, and then kept: it reads thousands in a row.
    files: Mutex<Option<Files>>,
    /// The bytes that come here, from the first text on.
    arrivals: OnceLock<Mutex<Arrivals>>,
    /// `None` where nothing is fetched.
    fetched: Option<Fetched>,
}

/// What brings a domain's notes that are not here.
struct Fetched {
    fetcher: Arc<Fetcher>,
    server: Arc<dyn Drive>,
    /// The files the fetcher found here.
    here: Mutex<UnboundedReceiver<String>>,
}

impl HeldTexts {
    fn new(state: &Path, server: &str, source: &Source, bringing: Option<&Bringing>) -> Self {
        let server = match ServerUrl::parse(server) {
            Ok(Some(address)) => address.as_str().to_owned(),
            _ => server.to_owned(),
        };
        #[cfg(feature = "native-kce")]
        let snapshot = keeper_hq_client::kce::Snapshot::of(&server, source).map(Arc::new);
        let fetched = bringing.map(|bringing| {
            let (tell, here) = unbounded_channel();
            Fetched {
                fetcher: Arc::clone(&bringing.fetcher),
                server: Arc::new(OnServer {
                    state: state.to_owned(),
                    server: server.clone(),
                    source: source.clone(),
                    token: bringing.token.clone(),
                    refusals: Arc::clone(&bringing.refusals),
                    #[cfg(feature = "native-kce")]
                    snapshot: snapshot.clone(),
                    opened: Mutex::default(),
                    here: tell,
                }),
                here: Mutex::new(here),
            }
        });
        Self {
            #[cfg(feature = "native-kce")]
            snapshot,
            server,
            source: source.clone(),
            layout: Layout::under(&state.join(format!("{}.files", source.database))),
            files: Mutex::default(),
            arrivals: OnceLock::new(),
            fetched,
        }
    }

    /// The bytes of `entry` in its drive's folder or in the cache.
    fn bytes(&self, entry: &Entry) -> Option<Vec<u8>> {
        let held =
            self.with_files(|files| files.held_bytes(&entry.id, &entry.content_id, entry.size))?;
        held.unwrap_or_else(|error| {
            tracing::debug!(entry = %entry.id, %error, "search: a file could not be read");
            None
        })
    }

    /// From now on it is told what comes ([`Texts::poll_news`]).
    fn listen(&self) {
        if self.arrivals.get().is_none() {
            if let Some(arrivals) = self.with_files(Files::subscribe_arrivals) {
                self.arrivals.get_or_init(|| Mutex::new(arrivals));
            }
        }
    }

    fn with_files<T>(&self, read: impl FnOnce(&Files) -> T) -> Option<T> {
        let mut files = lock(&self.files);
        if files.is_none() {
            // No transfer: what is to be fetched is asked for beside it.
            match Files::new(&self.server, self.source.clone(), None, &self.layout) {
                Ok(opened) => *files = Some(opened),
                Err(error) => {
                    tracing::debug!(domain = %self.source.database, %error, "search: a drive's files are not here");
                }
            }
        }
        files.as_ref().map(read)
    }
}

impl Texts for HeldTexts {
    fn read(&self, entry: &Entry) -> Read {
        // Heard of from before it is looked for: it may come right after.
        self.listen();
        #[cfg(feature = "native-kce")]
        if let Some(snapshot) = &self.snapshot {
            use keeper_hq_client::kce::Held;
            match snapshot.read(&entry.id, &entry.content_id) {
                Held::Here(document) => return text_of(document, self.bytes(entry).is_some()),
                Held::Soon => return Read::NotYet,
                Held::No => {}
            }
        }
        if let Some(bytes) = self.bytes(entry) {
            return entry.read(bytes);
        }
        if let Some(fetched) = self.fetched.as_ref().filter(|_| entry.is_note()) {
            fetched.fetcher.want(&fetched.server, entry);
        }
        Read::NotHere
    }

    fn lease(&self) -> Lease {
        #[cfg(feature = "native-kce")]
        if let Some(snapshot) = &self.snapshot {
            use keeper_hq_client::kce::Lease as Its;
            return match snapshot.lease() {
                Its::Runs(left) => Lease::Runs(left),
                Its::Renewing => Lease::Renewing,
                Its::Over => Lease::Over,
            };
        }
        Lease::Over
    }

    fn poll_news(&self, cx: &mut Context<'_>) -> Poll<News> {
        let mut news: Option<News> = None;
        let arrivals = self.arrivals.get();
        if let Some(Poll::Ready(came)) = arrivals.map(|arrivals| lock(arrivals).poll(cx)) {
            news.get_or_insert_default().came = came;
        }
        if let Some(fetched) = &self.fetched {
            let mut here = lock(&fetched.here);
            while let Poll::Ready(Some(entry)) = here.poll_recv(cx) {
                news.get_or_insert_default().came.push(entry);
            }
        }
        #[cfg(feature = "native-kce")]
        if let Some(Poll::Ready(moved)) = self.snapshot.as_ref().map(|s| s.poll_moved(cx)) {
            let news = news.get_or_insert_default();
            news.came.extend(moved.awaited);
            news.lent = moved.files;
        }
        news.map_or(Poll::Pending, Poll::Ready)
    }

    fn let_go(&self, entries: &[String]) {
        if let Some(fetched) = &self.fetched {
            fetched.fetcher.let_go(&self.source.database, entries);
        }
    }

    fn tidy(&self, goes_on: &dyn Fn() -> bool) {
        let domain = &self.source.database;
        match self.with_files(|files| files.tidy(goes_on)) {
            None | Some(Ok(0)) => {}
            Some(Ok(gone)) => {
                tracing::debug!(%domain, gone, "search: old versions of fetched notes went");
            }
            Some(Err(error)) => {
                tracing::warn!(%domain, %error, "search: old versions of fetched notes are still here");
            }
        }
    }
}

/// The text of `document`: lent, unless its bytes are on this device `anyway`.
/// The vectors that came with it are left: they say nothing of where the file
/// is and what it is, and the index holds none such (`keeper_search`).
#[cfg(feature = "native-kce")]
fn text_of(document: keeper_hq_client::kce::Document, anyway: bool) -> Read {
    match anyway {
        true => Read::Text(document.text),
        false => Read::Lent(document.text),
    }
}

/// The process's embedding model, where this build has one and it is
/// installed.
fn embedder() -> Option<Arc<dyn Embedder>> {
    #[cfg(feature = "native-kce")]
    if let Some(model) = keeper_hq_client::kce::Model::installed() {
        return Some(Arc::new(OnThisDevice { model, waits: true }));
    }
    None
}

#[cfg(feature = "native-kce")]
struct OnThisDevice {
    model: Arc<keeper_hq_client::kce::Model>,
    /// A question waits for it. Not where it was waited for before.
    waits: bool,
}

#[cfg(feature = "native-kce")]
impl Embedder for OnThisDevice {
    fn profile(&self) -> &str {
        keeper_hq_client::kce::PROFILE
    }
    fn dimensions(&self) -> usize {
        keeper_hq_client::kce::DIM
    }
    fn query(&self, text: &str) -> Option<Vec<f32>> {
        if !self.waits && !self.model.ready(Duration::ZERO) {
            return None;
        }
        self.model.query(text)
    }
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        self.model.passage(text)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_ports::ReplicaSpec;
    use keeper_replica::SyncularReplica;

    use super::*;

    /// A device that was removed and is known again gets its indexes back, and
    /// one that ends opens none.
    #[test]
    fn the_indexes_kept_go_and_come_with_the_device() {
        let dir = tempfile::tempdir().expect("a directory");
        let spec = ReplicaSpec {
            database: "mine".to_owned(),
            path: dir.path().join("mine.sqlite"),
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let source = Source {
            database: "mine".to_owned(),
            replica: Arc::new(SyncularReplica::open(spec).expect("a replica")),
            actor: "a1".to_owned(),
            client: "c1".to_owned(),
        };
        let kept = Kept::of(dir.path(), "http://127.0.0.1:9/", &[source], None, None);
        let index = file(dir.path(), "mine");
        kept.open();
        assert!(index.exists());
        let log = dir.path().join("another.search-wal");
        std::fs::write(&log, "words").expect("written");
        let failed = |removed| {
            Err(Undiscovered {
                removed,
                sentence: String::new(),
            })
        };
        kept.discovered(&failed(false));
        assert!(index.exists() && log.exists(), "it only did not answer");
        // The sign-in may only have lapsed: closed, and kept for ten minutes.
        let open = || lock(&kept.held).indexes.is_some();
        let minutes = |n: u64| kept.clock.skip(Duration::from_secs(n * 60));
        kept.discovered(&failed(true));
        assert!(!open());
        minutes(9);
        kept.discovered(&failed(true));
        assert!(index.exists() && log.exists() && !open());
        kept.discovered(&Ok(()));
        assert!(open(), "it is known again");
        minutes(9);
        kept.discovered(&failed(true));
        minutes(9);
        kept.discovered(&failed(true));
        assert!(index.exists() && log.exists(), "ten minutes in a row");
        minutes(1);
        kept.discovered(&failed(false));
        assert!(index.exists(), "it did not answer");
        kept.discovered(&failed(true));
        assert!(!index.exists() && !log.exists());
        assert!(dir.path().join("mine.sqlite").exists());
        kept.discovered(&Ok(()));
        assert!(index.exists() && open());
        kept.stop();
        kept.open();
        assert!(lock(&kept.held).indexes.is_none(), "it ended");
    }

    /// The words answer within the deadline, however long the model takes.
    #[cfg(feature = "native-kce")]
    #[test]
    fn a_deadline_leaves_time_for_the_search() {
        let secs = Duration::from_secs_f64;
        for (left, waits) in [
            (0.0, 0.0),
            (0.5, 0.25),
            (3.0, 1.5),
            (5.0, 3.0),
            (300.0, 30.0),
        ] {
            assert_eq!(patience(Some(secs(left))), secs(waits), "{left} s");
        }
        assert_eq!(patience(None), MODEL);
    }
}
