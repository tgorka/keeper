//! The search index of the command line's own state (JS/AD-2): `serve` keeps
//! one beside the replica of each domain its socket reaches, and a verb run
//! in-process asks the one that is there, read-only, and never makes one. What
//! it reads and embeds with is what this device holds, as in keeperd
//! (`keeper-daemon`'s `search`, which this binary does not link). It goes with
//! what it was made of: when the domain is left (`files`), and when the server
//! no longer knows this device ([`Kept::remove`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use keeper_files::readers::Arrivals;
use keeper_files::{Files, Layout};
#[cfg(feature = "native-kce")]
use keeper_graph_api::GraphSearchMode;
use keeper_graph_api::{SearchIndex, SearchQuestion, SearchRanking};
use keeper_ports::server::ServerUrl;
use keeper_ports::Source;
use keeper_search::{Domain, Embedder, Entry, Indexes, Lease, Read, Texts};
use serde_json::{Map, Value};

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
    embedder: Option<Arc<dyn Embedder>>,
) -> Vec<Domain> {
    sources
        .iter()
        .map(|source| Domain {
            server: server.to_owned(),
            source: source.clone(),
            file: file(state, &source.database),
            texts: Arc::new(HeldTexts::new(state, server, source)),
            embedder: embedder.clone(),
        })
        .collect()
}

/// The indexes `serve` keeps, until it ends or the server no longer knows this
/// device. Every call may wait for a disk: not for an async thread.
pub(crate) struct Kept {
    files: Vec<PathBuf>,
    indexes: Mutex<Option<Arc<Indexes>>>,
}

impl Kept {
    /// None yet, of `sources`.
    pub(crate) fn of(state: &Path, sources: &[Source]) -> Self {
        let files = sources.iter().map(|source| file(state, &source.database));
        Self {
            files: files.collect(),
            indexes: Mutex::default(),
        }
    }

    /// Opens, builds and follows those of `sources`.
    pub(crate) fn open(&self, state: &Path, server: &str, sources: &[Source]) {
        let indexes = Arc::new(Indexes::open(domains(state, server, sources, embedder())));
        Arc::clone(&indexes).follow();
        *lock(&self.indexes) = Some(indexes);
    }

    /// Ends the work on them, before the replicas close. The names answer from
    /// then on.
    pub(crate) fn stop(&self) {
        // Not in the condition: a question would wait for the end.
        let indexes = lock(&self.indexes).take();
        if let Some(indexes) = indexes {
            indexes.stop();
        }
    }

    /// The server no longer knows this device: nothing answers from what its
    /// files say, and it is deleted (JS/AD-2).
    pub(crate) fn remove(&self) {
        self.stop();
        for file in &self.files {
            crate::files::remove_database(file);
        }
    }
}

impl SearchIndex for Kept {
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        let indexes = lock(&self.indexes).clone()?;
        indexes.rank(server, domain, question)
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
    let embedder = keeper_core::hq::kce::Model::installed().map(|model| {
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
    let domains = domains(state, server, std::slice::from_ref(source), shared);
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

/// A domain's texts, as this state holds them.
struct HeldTexts {
    #[cfg(feature = "native-kce")]
    snapshot: Option<keeper_core::hq::kce::Snapshot>,
    server: String,
    source: Source,
    layout: Layout,
    /// Opened at the first text, and then kept: it reads thousands in a row.
    files: Mutex<Option<Files>>,
    /// The bytes that come here, from the first text on.
    arrivals: OnceLock<Mutex<Arrivals>>,
}

impl HeldTexts {
    fn new(state: &Path, server: &str, source: &Source) -> Self {
        let server = match ServerUrl::parse(server) {
            Ok(Some(address)) => address.as_str().to_owned(),
            _ => server.to_owned(),
        };
        Self {
            #[cfg(feature = "native-kce")]
            snapshot: keeper_core::hq::kce::Snapshot::of(&server, source),
            server,
            source: source.clone(),
            layout: Layout::under(&state.join(format!("{}.files", source.database))),
            files: Mutex::default(),
            arrivals: OnceLock::new(),
        }
    }

    /// The bytes of `entry` in its drive's folder or in the cache.
    fn bytes(&self, entry: &Entry) -> Option<Vec<u8>> {
        let mut files = lock(&self.files);
        if files.is_none() {
            // No transfer: nothing is downloaded for the index.
            match Files::new(&self.server, self.source.clone(), None, &self.layout) {
                Ok(opened) => *files = Some(opened),
                Err(error) => {
                    tracing::debug!(domain = %self.source.database, %error, "search: a drive's files are not here");
                }
            }
        }
        let files = files.as_ref()?;
        self.arrivals
            .get_or_init(|| Mutex::new(files.subscribe_arrivals()));
        let held = files.held_bytes(&entry.id, &entry.content_id, entry.size);
        held.unwrap_or_else(|error| {
            tracing::debug!(entry = %entry.id, %error, "search: a file could not be read");
            None
        })
    }
}

impl Texts for HeldTexts {
    fn read(&self, entry: &Entry) -> Read {
        #[cfg(feature = "native-kce")]
        if let Some(snapshot) = &self.snapshot {
            use keeper_core::hq::kce::Held;
            match snapshot.read(&entry.id, &entry.content_id) {
                Held::Here(document) => return embedded(document, self.bytes(entry).is_some()),
                Held::Soon => return Read::NotHere,
                Held::No => {}
            }
        }
        self.bytes(entry).map_or(Read::NotHere, Read::of)
    }

    fn lease(&self) -> Lease {
        #[cfg(feature = "native-kce")]
        if let Some(snapshot) = &self.snapshot {
            use keeper_core::hq::kce::Lease as Its;
            return match snapshot.lease() {
                Its::Runs(left) => Lease::Runs(left),
                Its::Renewing => Lease::Renewing,
                Its::Over => Lease::Over,
            };
        }
        Lease::Over
    }

    fn poll_arrived(&self, cx: &mut Context<'_>) -> Poll<Vec<String>> {
        let polled = [
            self.arrivals.get().map(|arrivals| lock(arrivals).poll(cx)),
            #[cfg(feature = "native-kce")]
            self.snapshot
                .as_ref()
                .map(|snapshot| snapshot.poll_moved(cx)),
        ];
        let mut arrived: Option<Vec<String>> = None;
        for polled in polled.into_iter().flatten() {
            if let Poll::Ready(entries) = polled {
                arrived.get_or_insert_default().extend(entries);
            }
        }
        arrived.map_or(Poll::Pending, Poll::Ready)
    }
}

/// `document` with the vectors it brought: lent, unless its bytes are on this
/// device `anyway`.
#[cfg(feature = "native-kce")]
fn embedded(document: keeper_core::hq::kce::Document, anyway: bool) -> Read {
    let passages = document.passages.into_iter();
    let passages = passages
        .map(|passage| keeper_search::Passage {
            start: passage.start,
            end: passage.end,
            vector: Some(passage.vector),
        })
        .collect();
    let text = document.text;
    match anyway {
        true => Read::Text { text, passages },
        false => Read::Lent { text, passages },
    }
}

/// The process's embedding model, where this build has one and it is
/// installed.
fn embedder() -> Option<Arc<dyn Embedder>> {
    #[cfg(feature = "native-kce")]
    if let Some(model) = keeper_core::hq::kce::Model::installed() {
        return Some(Arc::new(OnThisDevice { model, waits: true }));
    }
    None
}

#[cfg(feature = "native-kce")]
struct OnThisDevice {
    model: Arc<keeper_core::hq::kce::Model>,
    /// A question waits for it. Not where it was waited for before.
    waits: bool,
}

#[cfg(feature = "native-kce")]
impl Embedder for OnThisDevice {
    fn profile(&self) -> &str {
        keeper_core::hq::kce::PROFILE
    }
    fn dimensions(&self) -> usize {
        keeper_core::hq::kce::DIM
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

#[cfg(all(test, feature = "native-kce"))]
mod tests {
    use super::*;

    /// The words answer within the deadline, however long the model takes.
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
