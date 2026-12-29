//! A domain that is left while a file of it is on its way, and opened by somebody who looked it up
//! before: over a stand-in store that serves the file whole, nothing of it stays on this device.
//! What the person wrote and had not sent does, and goes out when they are let in again.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::{clear_left, has_left, leave, sweep, waiting_of_left};
use keeper_files::quiet::{Outcome, Refusals, Sought};
use keeper_files::{Files, FilesError, Layout, PutOutcome, Target};
use keeper_files_api::local::LocalRefusal;
use keeper_files_api::rows::Entry;
use keeper_ports::transfer::{
    DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
    StagedPut, UploadTarget, Uploaded,
};
use keeper_ports::{LinkState, Replica, ReplicaError, Source, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const SERVER: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const BODY: &[u8] = b"what only a member reads";
/// An upload longer than this goes in parts.
const PART: u64 = 65_536;

type Once = Mutex<Option<Box<dyn FnOnce() + Send>>>;

/// The real transfer, with something that happens once, before the bytes of a body are asked for.
struct Meanwhile {
    inner: StoreTransfer,
    before: Arc<Once>,
    /// Whether the last download came to its end: every byte here, and under its name.
    whole: Arc<AtomicBool>,
}

impl Meanwhile {
    fn happens(&self) {
        let before = self.before.lock().expect("the hook").take();
        if let Some(before) = before {
            before();
        }
    }

    fn ended(&self, done: Result<Downloaded, ReplicaError>) -> Result<Downloaded, ReplicaError> {
        self.whole.store(done.is_ok(), Ordering::SeqCst);
        done
    }
}

impl ScopedFileTransfer for Meanwhile {
    fn stage_put(
        &self,
        file: &Path,
        media_type: Option<&str>,
        target: UploadTarget<'_>,
        handoff: Option<&Path>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<StagedPut, ReplicaError> {
        self.inner
            .stage_put(file, media_type, target, handoff, progress)
    }

    fn holds(
        &self,
        content_id: &str,
        size: u64,
        target: UploadTarget<'_>,
    ) -> Result<bool, ReplicaError> {
        self.inner.holds(content_id, size, target)
    }

    fn recover_put(
        &self,
        handoff: &Path,
        content_id: &str,
        size: u64,
    ) -> Result<Option<StagedPut>, ReplicaError> {
        self.inner.recover_put(handoff, content_id, size)
    }

    fn confirm_put(
        &self,
        plan: &mut PlacementPlan,
        content_id: &str,
        size: u64,
        media_type: Option<&str>,
        target: UploadTarget<'_>,
    ) -> Result<(), ReplicaError> {
        self.inner
            .confirm_put(plan, content_id, size, media_type, target)
    }

    fn upload_proposal(
        &self,
        _: &Path,
        _: Option<&str>,
        _: UploadTarget<'_>,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Uploaded, ReplicaError> {
        unreachable!("nothing is proposed here")
    }

    fn download_file(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        size: u64,
        dest: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        self.happens();
        let done = self
            .inner
            .download_file(content_id, reference, size, dest, progress);
        self.ended(done)
    }

    fn download_into(
        &self,
        _: &str,
        _: DownloadReference<'_>,
        _: u64,
        _: &mut std::fs::File,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        unreachable!("no folder is served here")
    }

    fn grant_download(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
    ) -> Result<SignedUrl, ReplicaError> {
        let granted = self.inner.grant_download(content_id, reference);
        self.happens();
        granted
    }

    fn download_granted(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        granted: SignedUrl,
        size: u64,
        dest: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        let done = self
            .inner
            .download_granted(content_id, reference, granted, size, dest, progress);
        self.ended(done)
    }

    fn prove_held(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
    ) -> Result<(), ReplicaError> {
        self.inner.prove_held(content_id, reference)
    }
}

/// A device that holds the rows of one drive with one file, whose bytes only the store has.
struct Device {
    state: TempDir,
    store: Arc<StandIn>,
    replica: Arc<FilesReplica>,
    files: Files,
    entry: String,
    content: String,
    before: Arc<Once>,
    whole: Arc<AtomicBool>,
    server: Arc<FilesServer>,
    transfer: Arc<Meanwhile>,
}

impl Device {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let store_check = Arc::clone(&store);
        server.set_objects(move |cid| store_check.prepare_naming(cid));
        let content = store.seed(BODY);
        let root = server.create_drive("owner", DRIVE);
        let size = u64::try_from(BODY.len()).expect("a size");
        let entry = server.create_file("owner", &root, "a.md", &content, size);
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = TempDir::new().expect("a folder");
        let (url, wait) = (store.base_url(), Duration::from_secs(5));
        let slot = StoreSlot::default();
        slot.set(announced_store(&store.server_url(), DOMAIN, store.token(), wait).expect("store"));
        let grants = Arc::new(HttpGrants::new(&url, store.token(), wait).expect("grants"));
        let mut plans = TransferConfig::contract(state.path().join("plans"));
        (plans.threshold, plans.part_bytes) = (PART, PART);
        let (before, whole) = (Arc::new(Once::default()), Arc::new(AtomicBool::new(false)));
        let transfer = Arc::new(Meanwhile {
            inner: StoreTransfer::new(grants, &url, slot, plans).expect("a transfer"),
            before: Arc::clone(&before),
            whole: Arc::clone(&whole),
        });
        let layout = Layout::under(state.path());
        let going: Arc<dyn ScopedFileTransfer> = Arc::clone(&transfer) as _;
        let files =
            Files::new(SERVER, replica.source(DOMAIN), Some(going), &layout).expect("opens");
        files.subscribe_drives().expect("drives");
        replica.pull();
        Self {
            state,
            store,
            replica,
            files,
            entry,
            content,
            before,
            whole,
            server,
            transfer,
        }
    }

    fn layout(&self) -> Layout {
        Layout::under(self.state.path())
    }

    /// Before the next bytes are asked for the domain is left, and then `then` happens.
    fn is_left_and(&self, then: impl FnOnce(&Layout, Source) + Send + 'static) {
        let (layout, source) = (self.layout(), self.replica.source(DOMAIN));
        *self.before.lock().expect("the hook") = Some(Box::new(move || {
            leave(&layout, SERVER, DOMAIN).expect("left");
            then(&layout, source);
        }));
    }

    fn get(&self) -> Result<(), FilesError> {
        let target = Target::Entry(self.entry.clone());
        self.files.get(&target, &mut |_| {}).map(|_| ())
    }

    /// The domain counts as left, and neither a body nor a partial download nor their directory
    /// is here.
    fn keeps_nothing(&self) {
        assert!(
            self.before.lock().expect("the hook").is_none(),
            "it was left"
        );
        assert!(has_left(&self.layout(), SERVER, DOMAIN), "still left");
        let there = everything_in(self.state.path());
        let bodies: Vec<_> = there
            .iter()
            .filter(|path| std::fs::read(path).is_ok_and(|bytes| bytes == BODY))
            .collect();
        assert!(bodies.is_empty(), "{bodies:?}");
        let parts = |path: &&PathBuf| path.extension().is_some_and(|end| end == "part");
        assert_eq!(there.iter().find(parts), None);
        assert!(!self.layout().cache_dir.exists(), "{there:?}");
        assert!(!self.layout().plans_dir.exists(), "{there:?}");
    }
}

/// An opening of the files of a domain that was left after `source` was looked up.
fn late(layout: &Layout, source: Source) {
    let opened = Files::new(SERVER, source, None, layout);
    assert!(is_left(&opened), "a late opening is refused");
}

fn is_left<T>(answer: &Result<T, FilesError>) -> bool {
    matches!(answer, Err(FilesError::Local(LocalRefusal::Left { .. })))
}

fn everything_in(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        found.push(item.path());
        found.extend(everything_in(&item.path()));
    }
    found
}

/// What the search brings by itself, with a late opening in between and without one.
#[test]
fn a_body_that_the_search_brings_does_not_stay() {
    for then in [late as fn(&Layout, Source), |_, _| {}] {
        let device = Device::new();
        device.is_left_and(then);
        let sought = Sought {
            entry: &device.entry,
            content_id: &device.content,
            size: u64::try_from(BODY.len()).expect("a size"),
        };
        let refusals = Refusals::default();
        let connected = || LinkState::Connected;
        let brought = device
            .files
            .bring(sought, |_| true, "a token", &refusals, connected);
        assert_eq!(brought.expect("an answer"), Outcome::Left);
        assert!(device.whole.load(Ordering::SeqCst), "it came whole");
        device.keeps_nothing();
    }
}

/// What a person opened in the same moment, also where room is made in the cache first.
#[test]
fn a_body_that_a_person_opened_does_not_stay() {
    for ceiling in [None, Some(1_000_000)] {
        for then in [late as fn(&Layout, Source), |_, _| {}] {
            let mut device = Device::new();
            if let Some(ceiling) = ceiling {
                device.files = device.files.with_cache_ceiling(ceiling);
            }
            device.is_left_and(then);
            assert!(is_left(&device.get()));
            assert!(device.whole.load(Ordering::SeqCst), "it came whole");
            device.keeps_nothing();
        }
    }
}

/// A download that fails has made its directory and begun a file all the same.
#[test]
fn a_download_that_fails_leaves_nothing() {
    let device = Device::new();
    let store = Arc::clone(&device.store);
    device.is_left_and(move |_, _| store.set_reachable(false));
    assert!(is_left(&device.get()));
    assert!(!device.whole.load(Ordering::SeqCst), "it failed");
    device.keeps_nothing();
}

/// A body that the cache has no room for is refused after its directory was made.
#[test]
fn a_body_that_there_is_no_room_for_leaves_nothing() {
    let mut device = Device::new();
    device.files = device.files.with_cache_ceiling(1);
    device.is_left_and(|_, _| {});
    assert!(is_left(&device.get()));
    device.keeps_nothing();
}

/// A departure while the bytes come: what is written has no name any more.
#[test]
fn a_departure_in_the_middle_of_the_bytes_leaves_nothing() {
    let device = Device::new();
    let mut source = Some(device.replica.source(DOMAIN));
    let layout = device.layout();
    let target = Target::Entry(device.entry.clone());
    let got = device.files.get(&target, &mut |_| {
        if let Some(source) = source.take() {
            leave(&layout, SERVER, DOMAIN).expect("left");
            late(&layout, source);
        }
    });
    assert!(is_left(&got));
    assert!(source.is_none(), "it was left while the bytes came");
    device.keeps_nothing();
}

/// An upload in parts writes down how far it is after each one.
#[test]
fn a_departure_in_the_middle_of_an_upload_leaves_no_plan() {
    let device = Device::new();
    let folder = TempDir::new().expect("a folder");
    let long = folder.path().join("long.bin");
    std::fs::write(&long, vec![7_u8; 4 * 65_536]).expect("written");
    let target = Target::Path {
        drive: DRIVE.to_owned(),
        path: "long.bin".to_owned(),
    };
    let (layout, mut goes) = (device.layout(), true);
    let put = device.files.put(&long, &target, &mut |_| {
        if std::mem::take(&mut goes) {
            leave(&layout, SERVER, DOMAIN).expect("left");
        }
    });
    assert!(put.is_err(), "{put:?}");
    assert!(!goes, "it was left while the bytes went");
    device.keeps_nothing();
}

/// A download that began before the departure and ends after the person was let in again: the
/// body is a member's, and stays with what they put there meanwhile.
#[test]
fn a_download_that_a_rejoin_overtook_stays() {
    let device = Device::new();
    device.is_left_and(|layout, source| {
        clear_left(layout, SERVER, DOMAIN).expect("joined again");
        let again = Files::new(SERVER, source, None, layout).expect("opens");
        again.stage_bytes(b"waits to be sent").expect("staged");
    });
    device.get().expect("fetched");
    let cached = device.files.cache().path(&device.content).expect("a key");
    assert_eq!(std::fs::read(cached).expect("the body"), BODY);
    let layout = device.layout();
    assert!(!has_left(&layout, SERVER, DOMAIN));
    let staged = everything_in(&layout.cache_dir)
        .iter()
        .any(|path| std::fs::read(path).is_ok_and(|bytes| bytes == b"waits to be sent"));
    assert!(staged, "what waits is here");
}

const WRITTEN: &[u8] = b"written without a connection";

impl Device {
    /// Save `WRITTEN` as a new file while the server is away: it waits.
    fn save_offline(&self) {
        self.replica.set_online(false);
        let staged = self.files.stage_bytes(WRITTEN).expect("staged");
        let target = Target::Path {
            drive: DRIVE.to_owned(),
            path: "mine.md".to_owned(),
        };
        let put = self.files.put(&staged, &target, &mut |_| {});
        assert_eq!(put.expect("saved here").outcome, PutOutcome::Queued);
    }

    /// The files of the domain, opened again as keeper does when a server lists it.
    fn opened_again(&self) -> Files {
        let (layout, source) = (self.layout(), self.replica.source(DOMAIN));
        clear_left(&layout, SERVER, DOMAIN).expect("listed");
        let transfer: Arc<dyn ScopedFileTransfer> = Arc::clone(&self.transfer) as _;
        Files::new(SERVER, source, Some(transfer), &layout).expect("opens")
    }

    /// How many live files of the server hold what was written.
    fn arrived(&self) -> usize {
        let hash = format!("sha256:{:x}", Sha256::digest(WRITTEN));
        let entries = self.server.entries();
        let holds = |entry: &&Entry| entry.content_id.as_deref() == Some(hash.as_str());
        entries.iter().filter(holds).count()
    }

    fn places_of(&self, bytes: &[u8]) -> Vec<PathBuf> {
        let holds = |path: &PathBuf| std::fs::read(path).is_ok_and(|found| found == bytes);
        let there = everything_in(self.state.path());
        there.into_iter().filter(holds).collect()
    }
}

/// The drive is missing from one answer of the server and is there again in the next: a save that
/// waited meanwhile arrives, and once.
#[test]
fn a_save_that_waits_arrives_once_after_its_drive_was_gone_for_one_answer() {
    let device = Device::new();
    device.save_offline();
    let layout = device.layout();
    leave(&layout, SERVER, DOMAIN).expect("left");
    assert_eq!(waiting_of_left(&layout, SERVER, DOMAIN), 1);

    let files = device.opened_again();
    assert_eq!(waiting_of_left(&layout, SERVER, DOMAIN), 0);
    assert_eq!(files.pending().expect("the queue").len(), 1);
    assert_eq!(device.arrived(), 0, "the server is still away");
    device.replica.set_online(true);
    for _ in 0..2 {
        files.flush().expect("sent");
        device.replica.pull();
        assert_eq!(device.arrived(), 1);
    }
    assert!(files.pending().expect("the queue").is_empty());
}

/// The drive does not come back: what waits lies where nobody of the domain reads, through every
/// answer and every start, and is not sent. The rest of the domain's files is gone.
#[test]
fn a_save_of_a_drive_that_does_not_come_back_stays_laid_by_and_unsent() {
    let device = Device::new();
    device.get().expect("a body in the cache");
    device.save_offline();
    let layout = device.layout();
    leave(&layout, SERVER, DOMAIN).expect("left");
    device.replica.set_online(true);
    for _ in 0..3 {
        // A start opens nothing of it, and an answer without the drive sweeps.
        sweep(&layout, SERVER, DOMAIN).expect("swept");
        late(&layout, device.replica.source(DOMAIN));
        assert!(
            device.files.flush().is_err(),
            "whoever had it open sends nothing"
        );
        assert_eq!(waiting_of_left(&layout, SERVER, DOMAIN), 1);
        let places = device.places_of(WRITTEN);
        assert_eq!(places.len(), 1, "{places:?}");
        assert!(places[0].starts_with(device.state.path().join("laid-by")));
        assert!(device.places_of(BODY).is_empty(), "another's file is gone");
        assert!(!layout.cache_dir.exists() && !layout.queue_file.exists());
    }
    device.replica.pull();
    assert_eq!(device.arrived(), 0);
}

/// Left, back, and left again before anything could be sent: it is still one save, whole.
#[test]
fn a_save_that_is_laid_by_twice_is_one_save() {
    let device = Device::new();
    device.save_offline();
    let layout = device.layout();
    for _ in 0..3 {
        leave(&layout, SERVER, DOMAIN).expect("left");
        assert_eq!(waiting_of_left(&layout, SERVER, DOMAIN), 1);
        device.opened_again();
        assert_eq!(device.places_of(WRITTEN).len(), 1);
    }
    let files = device.opened_again();
    device.replica.set_online(true);
    files.flush().expect("sent");
    device.replica.pull();
    assert_eq!(device.arrived(), 1);
}

/// A crash between any two steps of the way back or the way out: the save is found in both places,
/// or its bytes in one and its line of the queue in the other. It arrives, and once.
#[test]
fn a_crash_on_the_way_makes_neither_none_nor_two_of_it() {
    for (keeps_queue, keeps_body) in [(true, false), (false, true), (true, true)] {
        let device = Device::new();
        device.save_offline();
        let layout = device.layout();
        let queue = std::fs::read(&layout.queue_file).expect("the queue");
        let body = device.places_of(WRITTEN).remove(0);
        leave(&layout, SERVER, DOMAIN).expect("left");
        if keeps_queue {
            std::fs::write(&layout.queue_file, queue).expect("not taken out yet");
        }
        if keeps_body {
            std::fs::create_dir_all(body.parent().expect("a folder")).expect("made");
            std::fs::write(&body, WRITTEN).expect("not taken out yet");
        }
        let files = device.opened_again();
        assert_eq!(files.pending().expect("the queue").len(), 1);
        device.replica.set_online(true);
        files.flush().expect("sent");
        device.replica.pull();
        assert_eq!(device.arrived(), 1);
        assert_eq!(waiting_of_left(&layout, SERVER, DOMAIN), 0);
    }
}
