//! The search index of this device's drives (JS/AD-2), as one [`crate::Core`]
//! keeps it: one `keeper-search` index beside each held domain's replica,
//! bound when the core's modules are and stopped before the replicas close.
//!
//! - [`Search`] is what every composition's graph module ranks with. Only
//!   [`Search::bind`] opens anything: a composition Settings makes for itself
//!   asks the live index, and keeper's window in daemon mode, which holds no
//!   domain, opens none (INV-1). A device the server removed opens none
//!   either, and deletes those it had once it is clear that it stays removed:
//!   a sign-in that lapsed is told in the same words.
//! - A file's text comes from what this device already holds of it
//!   ([`HeldTexts`]): the context engine's snapshot, under its lease and
//!   without the vectors it brought, then the drive's folder, then the file
//!   cache. A note or a plain text that is in none of them is fetched into the
//!   cache ([`keeper_search::fetch`]), quietly and as any file is, and source
//!   code after those (D-68); nothing else is. No phone links this module, so
//!   none fetches either for it.
//! - Every vector comes from the process's one embedding model, where this build
//!   has it and the person installed it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use keeper_files::local::Probes;
use keeper_files::quiet::Refusals;
use keeper_files::readers::Arrivals;
use keeper_files::Files;
use keeper_graph_api::{SearchIndex, SearchQuestion, SearchRanking};
use keeper_hq_client::{databases, Hq};
use keeper_ports::server::ServerUrl;
use keeper_ports::{LinkState, Source};
use keeper_search::fetch::{Drive, Fetcher, Fetching};
use keeper_search::{Clock, Domain, Embedder, Entry, Indexes, Lease, News, Read, Texts};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use crate::desktop::Shell;

mod server;

use server::OnServer;

/// The indexes of a core's live binding, whichever that is.
pub struct Search {
    held: Mutex<Held>,
    /// Told of a binding and of a stop.
    moved: Condvar,
    /// Held while one binding's indexes give way to the next one's, so no
    /// file has two writers.
    changing: Mutex<()>,
    /// How long the device has been removed.
    pub(crate) clock: Clock,
    /// What the bindings' fetchers have in common.
    fetching: Arc<Fetching>,
    /// What no binding asks for again.
    refusals: Arc<Refusals>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            held: Mutex::default(),
            moved: Condvar::default(),
            changing: Mutex::default(),
            clock: Clock::default(),
            fetching: Arc::new(Fetching::new(Probes::default().space)),
            refusals: Arc::default(),
        }
    }
}

/// How one binding's texts have what is not here brought.
pub(crate) struct Bringing {
    fetcher: Arc<Fetcher>,
    refusals: Arc<Refusals>,
}

#[derive(Default)]
struct Held {
    indexes: Option<Arc<Indexes>>,
    /// What brings the files its indexes lack. It ends with the binding.
    fetcher: Option<Arc<Fetcher>>,
    /// Counts the bindings: an opening another binding overtook is dropped.
    binding: u64,
    /// Since when no binding found the server to know this device.
    removed_since: Option<Instant>,
    stopped: bool,
}

/// How often a domain left out for holding nothing but logs is looked at
/// again: a drive may be made in it at any time, which changes no binding.
#[cfg(not(test))]
const LOOK_AGAIN: Duration = Duration::from_secs(30);
#[cfg(test)]
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// How long a removed device keeps its indexes, closed, unless signing in again
/// is refused before. A sign-in that lapsed is renewed in seconds where somebody
/// is signed in, and building an index anew takes minutes, or hours with
/// meanings.
const REMOVED: Duration = Duration::from_secs(10 * 60);

/// What a binding is to index.
#[derive(Default)]
pub(crate) struct Wanted {
    pub(crate) domains: Vec<Domain>,
    /// Those of the binding's that are left out, for now.
    logs: Vec<HeldTexts>,
    /// Nothing, as the server no longer knows this device.
    removed: Option<Removed>,
}

/// The indexes of a device the server no longer knows, by their domains.
struct Removed {
    hq: Arc<Hq>,
    indexes: Vec<(String, PathBuf)>,
}

impl Removed {
    fn delete(&self) {
        for (domain, file) in &self.indexes {
            if let Err(error) = databases::remove_search_index(file) {
                tracing::warn!(%domain, %error, "search: the index of a removed device is still here");
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Held {
    fn wants(&self, binding: u64) -> bool {
        !self.stopped && self.binding == binding
    }

    fn fetch_no_more(&mut self) {
        if let Some(fetcher) = self.fetcher.take() {
            fetcher.close();
        }
    }
}

impl Search {
    /// From now on the indexes of what `wanted` answers, in place of those of
    /// the binding before. It returns at once: opening reads the files, tenths
    /// of a second for a large drive, and until then the names answer.
    pub(crate) fn bind(self: &Arc<Self>, wanted: impl Fn(&Bringing) -> Wanted + Send + 'static) {
        let Some(binding) = self.next() else {
            return;
        };
        let search = Arc::clone(self);
        let thread = std::thread::Builder::new().name("keeper-search-open".to_owned());
        let spawned = thread.spawn(move || loop {
            let (logs, removed) = search.change(binding, &wanted);
            if let Some(removed) = removed {
                return search.outlast(binding, &removed);
            }
            if !search.left_out_long(binding, &logs) {
                return;
            }
        });
        if let Err(error) = spawned {
            tracing::warn!(%error, "search: this device's drives are not indexed");
        }
    }

    /// The number of a new binding; `None` after a stop.
    fn next(&self) -> Option<u64> {
        let mut held = lock(&self.held);
        if held.stopped {
            return None;
        }
        held.binding += 1;
        held.fetch_no_more();
        self.moved.notify_all();
        Some(held.binding)
    }

    /// Opens what `binding` wants, unless another came after it; what it left
    /// out, and what is to be deleted if the device stays removed.
    fn change(
        &self,
        binding: u64,
        wanted: &dyn Fn(&Bringing) -> Wanted,
    ) -> (Vec<HeldTexts>, Option<Removed>) {
        let _one_at_a_time = lock(&self.changing);
        let before = {
            let mut held = lock(&self.held);
            // The later one may have been the quicker: what is open is its.
            if !held.wants(binding) {
                return (Vec::new(), None);
            }
            held.fetch_no_more();
            held.indexes.take()
        };
        if let Some(before) = before {
            before.stop();
        }
        let bringing = Bringing {
            fetcher: Fetcher::new(&self.fetching),
            refusals: Arc::clone(&self.refusals),
        };
        let Wanted {
            domains,
            logs,
            removed,
        } = wanted(&bringing);
        {
            let mut held = lock(&self.held);
            // Bindings follow each other while it is removed: it is one removal.
            held.removed_since = match (&removed, held.removed_since) {
                (None, _) => None,
                (Some(_), since) => since.or_else(|| Some(self.clock.now())),
            };
        }
        if domains.is_empty() {
            return (logs, removed);
        }
        // Where the data is protected a refusal may mean another key: nothing is
        // made anew then unless a person says so.
        let unreadable = match keeper_keyed::is_protected() {
            true => keeper_search::Unreadable::Stays,
            false => keeper_search::Unreadable::default(),
        };
        let indexes = Arc::new(Indexes::open_as(domains, unreadable));
        let mut held = lock(&self.held);
        // Stopped, or bound again, while it opened: it never begins.
        if held.wants(binding) {
            Arc::clone(&indexes).follow();
            held.indexes = Some(indexes);
            held.fetcher = Some(bringing.fetcher);
        }
        (logs, None)
    }

    /// Waits until it is clear that the device stays removed, and then deletes
    /// its indexes; or until `binding` is over, as when it is known again.
    fn outlast(&self, binding: u64, removed: &Removed) {
        loop {
            let since = {
                let held = lock(&self.held);
                let held = self
                    .moved
                    .wait_timeout_while(held, LOOK_AGAIN, |held| held.wants(binding))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                if !held.wants(binding) {
                    return;
                }
                held.removed_since
            };
            let long = since.is_none_or(|since| self.clock.now() >= since + REMOVED);
            if removed.hq.removed() && (long || removed.hq.removed_for_good()) {
                let _nobody_opens_one = lock(&self.changing);
                if lock(&self.held).wants(binding) {
                    removed.delete();
                }
                return;
            }
        }
    }

    /// Waits until one of `logs` holds more than that; `false` once `binding`
    /// is over, or when there are none.
    fn left_out_long(&self, binding: u64, logs: &[HeldTexts]) -> bool {
        while !logs.is_empty() {
            let mut held = lock(&self.held);
            if held.wants(binding) {
                held = self
                    .moved
                    .wait_timeout(held, LOOK_AGAIN)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if !held.wants(binding) {
                return false;
            }
            drop(held);
            if !logs.iter().all(HeldTexts::logs_alone) {
                return true;
            }
        }
        false
    }

    /// Ends the background work for good and waits for it, some tenths of a
    /// second at most; what was read is kept, and the next start goes on from
    /// there. A file that is being fetched is not waited for. Blocking. Names
    /// answer from then on.
    pub fn stop(&self) {
        let indexes = {
            let mut held = lock(&self.held);
            held.stopped = true;
            held.fetch_no_more();
            self.moved.notify_all();
            held.indexes.take()
        };
        if let Some(indexes) = indexes {
            indexes.stop();
        }
        // An opening under way sees the stop and lets its files go.
        drop(lock(&self.changing));
    }

    /// Waits until no opening is under way.
    #[cfg(test)]
    pub(crate) fn settled(&self) {
        drop(lock(&self.changing));
    }

    /// For what is fetched, so much more time has passed.
    #[cfg(test)]
    pub(crate) fn skip(&self, time: Duration) {
        self.fetching.skip(time);
    }

    /// For what is fetched, so many bytes are free on the disk.
    #[cfg(test)]
    pub(crate) fn set_free(&self, free: u64) {
        self.fetching.set_free(free);
    }

    /// Whether something is fetched, or waits for it.
    #[cfg(test)]
    pub(crate) fn fetches(&self) -> bool {
        self.fetching.threads() > 0
    }

    /// The texts of the first domain, as a binding would have them.
    #[cfg(test)]
    pub(crate) fn texts_of(
        &self,
        data_dir: &Path,
        server: &str,
        hq: &Arc<Hq>,
        shell: &Arc<dyn Shell>,
    ) -> Arc<dyn Texts> {
        let bringing = Bringing {
            fetcher: Fetcher::new(&self.fetching),
            refusals: Arc::clone(&self.refusals),
        };
        let mut wanted = domains(data_dir, server, hq, shell, &bringing);
        wanted.domains.remove(0).texts
    }

    /// Whether an index is open now.
    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        lock(&self.held).indexes.is_some()
    }
}

impl SearchIndex for Search {
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        let indexes = lock(&self.held).indexes.clone()?;
        indexes.rank(server, domain, question)
    }

    fn problem(&self, server: &str, domain: &str) -> Option<String> {
        let indexes = lock(&self.held).indexes.clone()?;
        indexes.problem(server, domain)
    }
}

/// The domains to index: those `app.domains` lists, but for one with nothing
/// in it but keeper's own logs. `server` is the paired one as the modules'
/// bindings name it.
///
/// None where the server no longer knows this device: the text of the drive's
/// files is in them.
pub(crate) fn domains(
    data_dir: &Path,
    server: &str,
    hq: &Arc<Hq>,
    shell: &Arc<dyn Shell>,
    bringing: &Bringing,
) -> Wanted {
    let mut wanted = Wanted::default();
    let Ok(Some(address)) = ServerUrl::parse(server) else {
        return wanted;
    };
    if hq.removed() {
        let indexes = hq.sources().into_iter().map(|source| {
            let file = databases::search_index(data_dir, &address, &source.database, &source.actor);
            (source.database, file)
        });
        wanted.removed = Some(Removed {
            hq: Arc::clone(hq),
            indexes: indexes.collect(),
        });
        return wanted;
    }
    let embedder = embedder();
    let general = hq.general_replica();
    for source in hq.sources() {
        // Its domain is being let go, and its index with it.
        if source.replica.state().link == LinkState::Closed {
            continue;
        }
        let texts = HeldTexts::new(address.as_str(), &source, hq, shell, bringing);
        if texts.logs_alone() {
            wanted.logs.push(texts);
            continue;
        }
        // The general domain goes by its own document alone.
        let default = general
            .clone()
            .filter(|general| !Arc::ptr_eq(general, &source.replica));
        wanted.domains.push(Domain {
            server: server.to_owned(),
            default,
            is_default_away: hq.organisation_beside(&source.database).is_err(),
            file: databases::search_index(data_dir, &address, &source.database, &source.actor),
            source,
            texts: Arc::new(texts),
            embedder: embedder.clone(),
        });
    }
    wanted
}

/// A domain's texts, as this device holds them, and what is done about the notes
/// and the source code it does not hold.
struct HeldTexts {
    #[cfg(feature = "native-kce")]
    snapshot: Option<Arc<keeper_hq_client::kce::Snapshot>>,
    server: Arc<dyn Drive>,
    fetcher: Arc<Fetcher>,
    /// The files the fetcher found here.
    here: Mutex<UnboundedReceiver<String>>,
    domain: String,
    hq: Arc<Hq>,
    shell: Arc<dyn Shell>,
    /// Opened at the first text, and then kept: it reads thousands in a row.
    files: Mutex<Option<Files>>,
    /// The bytes that come here, from the first text on.
    arrivals: OnceLock<Mutex<Arrivals>>,
}

impl HeldTexts {
    fn new(
        server: &str,
        source: &Source,
        hq: &Arc<Hq>,
        shell: &Arc<dyn Shell>,
        bringing: &Bringing,
    ) -> Self {
        let (tell, here) = unbounded_channel();
        let server = OnServer::new(server, source, hq, shell, &bringing.refusals, tell);
        Self {
            #[cfg(feature = "native-kce")]
            snapshot: server.snapshot.clone(),
            server: Arc::new(server),
            fetcher: Arc::clone(&bringing.fetcher),
            here: Mutex::new(here),
            domain: source.database.clone(),
            hq: Arc::clone(hq),
            shell: Arc::clone(shell),
            files: Mutex::default(),
            arrivals: OnceLock::new(),
        }
    }

    fn with_files<T>(&self, read: impl FnOnce(&Files) -> Option<T>) -> Option<T> {
        let mut files = lock(&self.files);
        if files.is_none() {
            match self.shell.open_files_here(&self.hq, &self.domain) {
                // No line of a device's log is kept in the index (D-94).
                Ok(opened) => *files = Some(opened.without_logs()),
                Err(error) => {
                    tracing::debug!(domain = %self.domain, %error, "search: a drive's files are not here");
                }
            }
        }
        files.as_ref().and_then(read)
    }

    /// Whether the domain's drives are keeper's own logs and nothing else.
    fn logs_alone(&self) -> bool {
        self.with_files(|files| {
            let drives = files.drives().ok()?;
            Some(drives.len() == 1 && files.has_logs_drive().ok()?)
        })
        .unwrap_or(false)
    }

    /// From now on it is told what comes ([`Texts::poll_news`]).
    fn listen(&self) {
        if self.arrivals.get().is_none() {
            let arrivals = self.with_files(|files| Some(files.subscribe_arrivals()));
            if let Some(arrivals) = arrivals {
                self.arrivals.get_or_init(|| Mutex::new(arrivals));
            }
        }
    }

    /// The bytes of `entry` in its drive's folder or in the cache.
    fn bytes(&self, entry: &Entry) -> Option<Vec<u8>> {
        self.with_files(|files| {
            files
                .held_bytes(&entry.id, &entry.content_id, entry.size)
                .unwrap_or_else(|error| {
                    tracing::debug!(entry = %entry.id, %error, "search: a file could not be read");
                    None
                })
        })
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
        if entry.is_note() || entry.is_code() {
            self.fetcher.want(&self.server, entry);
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
        let mut here = lock(&self.here);
        while let Poll::Ready(Some(entry)) = here.poll_recv(cx) {
            news.get_or_insert_default().came.push(entry);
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
        self.fetcher.let_go(&self.domain, entries);
    }

    fn tidy(&self, goes_on: &dyn Fn() -> bool) {
        let domain = &self.domain;
        match self.with_files(|files| Some(files.tidy(goes_on))) {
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
        return Some(Arc::new(OnThisDevice(model)));
    }
    None
}

#[cfg(feature = "native-kce")]
struct OnThisDevice(Arc<keeper_hq_client::kce::Model>);

#[cfg(feature = "native-kce")]
impl Embedder for OnThisDevice {
    fn profile(&self) -> &str {
        keeper_hq_client::kce::PROFILE
    }
    fn dimensions(&self) -> usize {
        keeper_hq_client::kce::DIM
    }
    fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.0.query(text)
    }
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        self.0.passage(text)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_graph_api::GraphSearchMode;
    use keeper_ports::ReplicaSpec;
    use keeper_replica::SyncularReplica;

    use super::*;

    struct Nothing;

    impl Texts for Nothing {
        fn read(&self, _: &Entry) -> Read {
            Read::NotHere
        }
    }

    const SERVER: &str = "https://hq.example/";

    /// The one domain `name`, its replica and its index under `dir`.
    fn one(dir: &Path, name: &str) -> impl Fn(&Bringing) -> Wanted + Send + 'static {
        let spec = ReplicaSpec {
            database: name.to_owned(),
            path: dir.join(format!("{name}.sqlite")),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let source = Source {
            database: name.to_owned(),
            replica: Arc::new(SyncularReplica::open(spec).expect("a replica")),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let file = dir.join(format!("{name}.search"));
        move |_| Wanted {
            domains: vec![Domain {
                default: None,
                is_default_away: false,
                server: SERVER.to_owned(),
                source: source.clone(),
                file: file.clone(),
                texts: Arc::new(Nothing),
                embedder: None,
            }],
            logs: Vec::new(),
            removed: None,
        }
    }

    fn answers(search: &Search, domain: &str) -> bool {
        let question = SearchQuestion {
            text: "x".to_owned(),
            mode: GraphSearchMode::Words,
            most: 1,
            until: None,
            nodes: false,
            nearest: None,
        };
        search.rank(SERVER, domain, &question).is_some()
    }

    /// The indexes are those of the last binding, whichever of their threads
    /// was the quicker: one that comes late neither closes what is open nor
    /// opens anything.
    #[test]
    fn a_binding_that_comes_late_leaves_the_last_ones_open() {
        let dir = tempfile::tempdir().expect("a directory");
        let (alpha, beta) = (one(dir.path(), "alpha"), one(dir.path(), "beta"));
        let search = Search::default();
        let first = search.next().expect("a binding");
        search.change(first, &alpha);
        assert!(answers(&search, "alpha"));
        let (second, third) = (search.next().unwrap(), search.next().unwrap());
        search.change(third, &beta);
        assert!(answers(&search, "beta") && !answers(&search, "alpha"));
        search.change(second, &alpha);
        assert!(answers(&search, "beta") && !answers(&search, "alpha"));
        search.stop();
        assert!(!answers(&search, "beta"));
        assert_eq!(search.next(), None);
        search.change(third, &beta);
        assert!(!answers(&search, "beta"), "stopped is stopped");
    }
}
