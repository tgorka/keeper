//! Story keeperbook 1.4, part A: what a person typed last, where the process was killed before the
//! server had it. While the connection stands the first second of an edit has no draft, and the
//! outbox alone keeps it. Each of these edits was answered as taken and flushed.
//!
//! What makes the scene certain: the line stands and the server falls silent, so the edit is made
//! as with a connection and never arrives, whatever becomes of the line after it; and the file is
//! opened again only once the row of its next opening is here and nothing waits any more, for by
//! then the outbox has let go of it.

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use keeper_files::live_waiting::keep_what_waits;
use keeper_ports::{BeforeLink, Opener as _};
use keeper_replica::{SyncularOpener, UnitExclusionPolicy};

use super::*;

const LAST: &str = "mangoes at dusk";

struct Everything;

impl UnitExclusionPolicy for Everything {
    fn generation(&self) -> u64 {
        0
    }

    fn excluded_scope_keys(&self) -> Vec<String> {
        Vec::new()
    }
}

/// What keeper-daemon has done before a replica is linked.
struct Looks {
    layout: Layout,
    actor: String,
}

impl BeforeLink for Looks {
    fn has_more(&self, _spec: &ReplicaSpec) -> bool {
        keeper_files::live_draft::any_kept(&self.layout)
    }

    fn look(&self, spec: &ReplicaSpec, replica: &Arc<dyn Replica>, still: &dyn Fn() -> bool) {
        let source = Source {
            database: spec.database.clone(),
            replica: Arc::clone(replica),
            actor: self.actor.clone(),
            client: spec.client_id.clone().expect("a client"),
        };
        let _ = keep_what_waits(SERVER, &source, &self.layout, still);
    }
}

/// A device as a process of its own finds it: by its folder.
#[derive(Clone)]
struct Device {
    dir: PathBuf,
    base_url: String,
    client: String,
    actor: String,
    token: String,
}

impl Device {
    fn of(server: &LiveTestServer, tablet: &Tablet) -> Self {
        Self {
            dir: tablet.dir.path().to_owned(),
            base_url: server.base_url(),
            client: tablet.client.to_owned(),
            actor: tablet.actor.to_owned(),
            token: tablet.token.clone(),
        }
    }

    fn layout(&self) -> Layout {
        Layout::under(&self.dir.join("files"))
    }

    fn spec(&self) -> ReplicaSpec {
        ReplicaSpec {
            database: "alpha".to_owned(),
            path: self.dir.join(format!("{}.sqlite", self.client)),
            client_id: Some(self.client.clone()),
            link: Some(Link {
                base_url: self.base_url.clone(),
                token: self.token.clone(),
                store: StoreSlot::default(),
            }),
            units: vec![Unit::of("dir", "alpha")],
            watch_presence: None,
        }
    }

    fn source(&self, replica: Arc<dyn Replica>) -> Source {
        Source {
            database: "alpha".to_owned(),
            replica,
            actor: self.actor.clone(),
            client: self.client.clone(),
        }
    }

    /// Started again: `looks` says whether what waits is looked at first.
    fn start(&self, looks: bool) -> Source {
        let mut opener = SyncularOpener::with_exclusion_policy(Arc::new(Everything));
        if looks {
            opener = opener.before_link(Arc::new(Looks {
                layout: self.layout(),
                actor: self.actor.clone(),
            }));
        }
        let source = self.source(opener.open(self.spec()).expect("opens"));
        until("it is linked", || {
            source.replica.sync_now();
            source.replica.state().link == LinkState::Connected
        });
        source
    }

    /// Open, and never linked: what lies on the disk, for whoever looks at it by hand.
    fn unlinked(&self) -> Source {
        let spec = ReplicaSpec {
            link: None,
            ..self.spec()
        };
        self.source(SyncularOpener.open(spec).expect("opens"))
    }

    fn files(&self, source: Source) -> Files {
        Files::new(SERVER, source, None, &self.layout()).expect("files")
    }

    fn drafts(&self) -> Vec<PathBuf> {
        let Ok(items) = std::fs::read_dir(self.dir.join("files/live-drafts")) else {
            return Vec::new();
        };
        let paths = items.flatten().map(|item| item.path());
        paths
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect()
    }
}

/// `text` typed at the end while the line stands and `silence` begins, and the process gone at once.
fn typed_and_killed(server: &LiveTestServer, tablet: &Tablet, silence: Silence, text: &str) {
    let files = tablet.start(server);
    let page = open(&files);
    server.set_silence(&tablet.token, Some(silence));
    append(&page, &format!("<p>{text}</p>"));
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    assert_eq!(
        replica.state().link,
        LinkState::Connected,
        "the line stands"
    );
    assert!(!tablet.keeps_a_draft(), "the outbox alone has it");
    if silence == Silence::Unanswered {
        until("the server has it", || {
            let live = server.live_text(PAGE);
            live.is_some_and(|live| live.contains(text))
        });
    }
    // Cut off with it, or its last round would keep the replica for a while.
    server.set_offline(&tablet.token, true);
    kill(page, files);
    server.set_silence(&tablet.token, None);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// It stays open: keeper is started again in time.
    Stands,
    /// The server closes the file, and nobody else opens it.
    Closed,
    /// The server closes it, and another person opens it and writes.
    Anew,
}

/// What others do meanwhile. Their session goes on as long as the answer is held.
fn meanwhile(server: &LiveTestServer, then: Then) -> Option<(Tablet, Files, SharedSession)> {
    if then != Then::Stands {
        reap(server);
    }
    (then == Then::Anew).then(|| {
        let other = Tablet::new(server, "person-b", "tab-2");
        let files = other.start(server);
        let page = open(&files);
        append(&page, "<p>by another</p>");
        until("theirs is there", || {
            tick(&page);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("by another"))
        });
        (other, files, page)
    })
}

/// Until the outbox has let go of the edit, and the row here is what the server has.
fn heard_all(source: &Source, server: &LiveTestServer) {
    until("the row is what the server has", || {
        source.replica.sync_now();
        let replica = source.replica.as_ref();
        let waits = replica.row_writes("files_live", PAGE, None).expect("reads");
        let unheard = replica.row_unheard("files_live", PAGE).expect("reads");
        let row = replica.served_row("files_live", PAGE).expect("reads");
        let here = row.and_then(|row| row.values.get("opened_at_ms")?.as_i64());
        let there = server.state.lock().expect("server");
        let there = there.live.get(PAGE).map(|row| row.opened_at_ms);
        waits.pending.is_empty() && unheard.is_empty() && here == there
    });
}

/// The file on the server in the end, once nothing is owed any more.
fn in_the_end(server: &LiveTestServer, device: &Device, source: Source, joins: bool) -> String {
    let files = device.files(source);
    let page = joins.then(|| open(&files));
    until("nothing is owed", || {
        if let Some(page) = &page {
            tick(page);
            device.drafts().is_empty() && page.lock().expect("session").all_there()
        } else {
            files.settle_live_drafts().expect("settles") == 0
        }
    });
    let live = server.live_text(PAGE);
    let there = live.unwrap_or_else(|| server.file_text(PAGE));
    if let Some(page) = page {
        assert_eq!(text(&page), there, "the screen shows what is there");
    }
    there
}

trait AllThere {
    fn all_there(&mut self) -> bool;
}

impl AllThere for LiveSession {
    fn all_there(&mut self) -> bool {
        self.sync_from_replica(now_ms()).outbox_pending == 0
    }
}

/// How often the last words stand in the file after the scene.
fn stands(whole: &str, silence: Silence, then: Then, looks: bool, joins: bool) -> usize {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, whole);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let device = Device::of(&server, &tablet);
    typed_and_killed(&server, &tablet, silence, LAST);
    let theirs = meanwhile(&server, then);
    server.set_offline(&tablet.token, false);
    let source = device.start(looks);
    heard_all(&source, &server);
    let there = in_the_end(&server, &device, source, joins);
    let what = format!("{then:?}, looks {looks}, joins {joins}: {there}");
    if theirs.is_some() {
        assert_eq!(there.matches("by another").count(), 1, "{what}");
    }
    if !whole.is_empty() {
        assert_eq!(there.matches("one").count(), 1, "{what}");
    }
    assert!(device.drafts().is_empty(), "no draft is left: {what}");
    there.matches(LAST).count()
}

/// The loss itself, and the proof that the scene is one: without the look the words are gone each
/// time, whoever opens the file, once its next row is here.
#[test]
fn without_a_look_the_last_words_are_gone() {
    for whole in [A_PAGE, A_NOTE] {
        for joins in [true, false] {
            let stands = stands(whole, Silence::Unheard, Then::Anew, false, joins);
            assert_eq!(stands, 0, "joins {joins}");
        }
    }
}

/// `KEEPER_ROUNDS` says how often; once is what a suite needs.
fn rounds() -> usize {
    let rounds = std::env::var("KEEPER_ROUNDS").ok();
    rounds.and_then(|rounds| rounds.parse().ok()).unwrap_or(1)
}

/// The same scene with the look: the words are in the file, once.
#[test]
fn the_last_words_are_brought_once() {
    for round in 0..rounds() {
        for whole in [A_PAGE, A_NOTE, ""] {
            for joins in [true, false] {
                let stands = stands(whole, Silence::Unheard, Then::Anew, true, joins);
                assert_eq!(stands, 1, "round {round}, joins {joins}, {whole:?}");
            }
        }
    }
}

/// Closed and opened by nobody, or not closed at all: once as well.
#[test]
fn the_last_words_are_brought_once_into_a_file_that_nobody_changed() {
    for then in [Then::Stands, Then::Closed] {
        for whole in [A_PAGE, A_NOTE] {
            for joins in [true, false] {
                let stands = stands(whole, Silence::Unheard, then, true, joins);
                assert_eq!(stands, 1, "{then:?}, joins {joins}, {whole:?}");
            }
        }
    }
}

/// The price of the look. The server had the words, and only its answer was lost. In their own
/// opening it is seen that they are there. After a close nobody here can know it, and they may
/// stand twice; they are never gone.
#[test]
fn words_whose_answer_was_lost_stand_once_or_twice_and_are_never_gone() {
    for whole in [A_PAGE, A_NOTE] {
        for joins in [true, false] {
            let own = stands(whole, Silence::Unanswered, Then::Stands, true, joins);
            assert_eq!(own, 1, "joins {joins}, {whole:?}");
            let other = stands(whole, Silence::Unanswered, Then::Anew, true, joins);
            assert!(
                (1..=2).contains(&other),
                "{other}, joins {joins}, {whole:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Drafts that are there already, and whoever has them
// ---------------------------------------------------------------------------

/// A device that was killed with `words` in its outbox alone, not linked.
fn killed_with(words: &str) -> (LiveTestServer, Tablet, Device) {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let device = Device::of(&server, &tablet);
    typed_and_killed(&server, &tablet, Silence::Unheard, words);
    (server, tablet, device)
}

/// A device that kept a draft of `<p>first</p>` away from its server, and was then killed between
/// the outbox and the draft of `<p>second</p>`.
fn killed_between() -> (LiveTestServer, Tablet, Device) {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let device = Device::of(&server, &tablet);
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "<p>first</p>");
    page.lock().expect("session").suspend();
    kill(page, files);
    assert_eq!(device.drafts().len(), 1);
    let source = device.unlinked();
    let row = source
        .replica
        .served_row("files_live", PAGE)
        .expect("reads");
    let row = row.expect("a row");
    let bytes = |cell: &Value| {
        let hex = cell.get("$bytes").and_then(Value::as_str).expect("bytes");
        hex::decode(hex).expect("hex")
    };
    let mut document =
        LiveCrdtDoc::from_crdt_bytes(&bytes(&row.values["crdt"])).expect("a document");
    for (_, written) in &row.waiting {
        document
            .apply_remote_update(&bytes(&written["crdt"]))
            .expect("an edit");
    }
    let before = document.state_vector();
    let end = u32::try_from(document.text().encode_utf16().count()).expect("length");
    document
        .apply_local_splices(&[splice_at(end, "<p>second</p>\n")])
        .expect("typed");
    let update = hex::encode(document.encode_delta_since(&before));
    let mut values = Map::new();
    values.insert("id".to_owned(), Value::from(PAGE));
    values.insert("crdt".to_owned(), json!({ "$bytes": update }));
    let patch = RowOp::Patch {
        table: "files_live".to_owned(),
        values,
        base_version: None,
    };
    source.replica.mutate(vec![patch]).expect("in the outbox");
    ended(source);
    (server, tablet, device)
}

fn ended(source: Source) {
    source.replica.close();
    source.replica.join();
}

fn look(device: &Device, source: &Source) -> usize {
    keep_what_waits(SERVER, source, &device.layout(), &|| true).expect("looks")
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).expect("reads")).expect("a draft")
}

/// The draft from before lacks the last edit: one draft is left, and it has both. In another
/// opening both are brought, each once.
#[test]
fn a_draft_without_the_last_edit_is_made_whole() {
    let (server, tablet, device) = killed_between();
    let source = device.unlinked();
    assert_eq!(look(&device, &source), 1);
    let drafts = device.drafts();
    assert_eq!(drafts.len(), 1, "one draft for one file");
    let draft = read(&drafts[0]);
    let whole = draft["text"].as_str().expect("a text");
    once(whole, "first");
    once(whole, "second");
    assert_eq!(draft["synced_text"], TEXT, "the ground is the server's");
    assert_eq!(draft["commits"].as_array().map(Vec::len), Some(2));
    assert_eq!(draft["sent"].as_array().map(Vec::len), Some(2));
    // Looked at again, it is left as it is.
    assert_eq!(look(&device, &source), 0);
    assert_eq!(read(&device.drafts()[0]), draft);
    ended(source);

    let _theirs = meanwhile(&server, Then::Anew);
    server.set_offline(&tablet.token, false);
    let source = device.start(true);
    heard_all(&source, &server);
    let there = in_the_end(&server, &device, source, true);
    for line in ["first", "second", "by another", "id=a"] {
        once(&there, line);
    }
}

const FIRST: &str = "plums at dawn";

/// [`FIRST`] typed and the app left in the same moment, so that a draft calls it unsent. Then it
/// arrived, and its row came to this disk; the process was killed before the page looked again.
/// `more`: [`LAST`] was typed in between, never arrived, and no draft had the time to name it.
fn arrived_behind_its_draft(server: &LiveTestServer, tablet: &Tablet, more: bool) {
    let files = tablet.start(server);
    let page = open(&files);
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    // Let any initial sync finish so the owner thread is idle and Connected before pausing.
    assert!(
        replica.caught_up(&|| false).expect("caught up"),
        "replica idle before edit"
    );
    let end = u32::try_from(text(&page).encode_utf16().count()).expect("length");
    {
        // Hold the server lock across edit + suspend so `FIRST` cannot arrive on disk before
        // `suspend()` writes its draft, without breaking the link or triggering HTTP backoff.
        let _paused = server.state.lock().expect("server");
        let mut left = page.lock().expect("session");
        let typed = left.edit(&[splice_at(end, &format!("<p>{FIRST}</p>\n"))], true);
        assert!(typed.accepted);
        left.suspend();
    }
    // The page is not asked, for then it would look. Wait for the round to settle so no
    // follow-up round is in flight if `more` silences the server right after.
    replica.sync_now();
    assert!(
        replica.caught_up(&|| false).expect("caught up"),
        "replica caught up"
    );
    let row = replica.served_row("files_live", PAGE).expect("reads");
    assert!(
        row.is_some_and(|row| {
            let hex = row.values["crdt"]["$bytes"].as_str().expect("bytes");
            let row = LiveCrdtDoc::from_crdt_bytes(&hex::decode(hex).expect("hex"));
            row.expect("a document").text().contains(FIRST)
        }),
        "its row is on this disk"
    );
    if more {
        server.set_silence(&tablet.token, Some(Silence::Unheard));
        append(&page, &format!("<p>{LAST}</p>"));
    }
    let waits = replica.row_writes("files_live", PAGE, None).expect("reads");
    assert_eq!(waits.pending.len(), usize::from(more));
    drop(replica);
    server.set_offline(&tablet.token, true);
    kill(page, files);
    server.set_silence(&tablet.token, None);
    let drafts = Device::of(server, tablet).drafts();
    assert_eq!(drafts.len(), 1);
    let draft = read(&drafts[0]);
    assert!(!draft["synced_text"].as_str().expect("text").contains(FIRST));
    once(draft["text"].as_str().expect("text"), FIRST);
    assert!(!draft["text"].as_str().expect("text").contains(LAST));
}

/// A draft from before that this disk knows more of than its session did: while the row of its own
/// opening is still here, what arrived is taken out of it. Afterwards nobody could tell.
#[test]
fn what_arrived_behind_its_draft_is_not_brought_again() {
    let mut wrong = Vec::new();
    for more in [false, true] {
        for whole in [A_PAGE, A_NOTE] {
            for joins in [true, false] {
                let server = LiveTestServer::start("alpha");
                server.add_file(PAGE, whole);
                let tablet = Tablet::new(&server, "person-a", "tab-1");
                let device = Device::of(&server, &tablet);
                arrived_behind_its_draft(&server, &tablet, more);
                let _theirs = meanwhile(&server, Then::Anew);
                server.set_offline(&tablet.token, false);
                let source = device.start(true);
                heard_all(&source, &server);
                let there = in_the_end(&server, &device, source, joins);
                once(&there, "by another");
                let stand = [FIRST, LAST].map(|line| there.matches(line).count());
                if stand != [1, usize::from(more)] {
                    wrong.push(format!("more {more}, joins {joins}, {whole:?}: {stand:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A draft that somebody else has in hand is left to them, and none is written beside it: another
/// keeper on this folder that brings it home, or one whose session lives.
#[test]
fn a_draft_in_other_hands_is_left_alone() {
    for whose in ["who brings it", "who writes it"] {
        let (_server, _tablet, device) = killed_between();
        let source = device.unlinked();
        let draft = device.drafts().remove(0);
        let before = std::fs::read(&draft).expect("the draft");
        let lock = if whose == "who brings it" {
            let stem = draft.file_stem().and_then(|stem| stem.to_str());
            let entry = stem.and_then(|stem| stem.split('-').next()).expect("entry");
            draft.with_file_name(format!("{entry}.lock"))
        } else {
            draft.with_added_extension("lock")
        };
        // A lock belongs to whoever opened the file, so this stands in for the other process.
        let other = std::fs::File::create(lock).expect("the lock");
        other.lock().expect("held");
        assert_eq!(look(&device, &source), 0, "{whose}");
        assert_eq!(device.drafts(), std::slice::from_ref(&draft), "{whose}");
        assert_eq!(std::fs::read(&draft).expect("the draft"), before, "{whose}");
        drop(other);
        assert_eq!(look(&device, &source), 1, "once they are gone: {whose}");
        ended(source);
    }
}

/// Another person's draft on this folder is not touched, and does not count for this one's words.
#[test]
fn another_accounts_draft_stays_theirs() {
    let (_server, _tablet, device) = killed_between();
    let theirs = device.drafts().remove(0);
    let mut draft = read(&theirs);
    draft["actor"] = "person-c".into();
    let before = serde_json::to_vec(&draft).expect("json");
    std::fs::write(&theirs, &before).expect("theirs");
    let source = device.unlinked();
    assert_eq!(look(&device, &source), 1);
    assert_eq!(std::fs::read(&theirs).expect("theirs"), before);
    let drafts = device.drafts();
    assert_eq!(drafts.len(), 2);
    let mine = drafts.iter().find(|path| **path != theirs).expect("mine");
    let mine = read(mine);
    assert_eq!(mine["actor"], "person-a");
    // Both edits wait in this one's outbox.
    once(mine["text"].as_str().expect("a text"), "first");
    once(mine["text"].as_str().expect("a text"), "second");
    ended(source);
}

/// The person left the domain: nothing of it is written any more.
#[test]
fn nothing_is_written_of_a_domain_that_was_left() {
    let (_server, _tablet, device) = killed_with(LAST);
    keeper_files::local::leave(&device.layout(), SERVER, "alpha").expect("left");
    let source = device.unlinked();
    assert_eq!(look(&device, &source), 0);
    assert!(device.drafts().is_empty());
    ended(source);
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(items) = std::fs::read_dir(dir) else {
            return;
        };
        for item in items.flatten() {
            let path = item.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path.strip_prefix(base).expect("relative").to_path_buf();
                out.insert(rel, std::fs::read(&path).expect("reads"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// A departed domain whose unsent drafts were laid by keeps `laid-by/` byte-for-byte untouched and
/// receives no active drafts from the pre-link look; once rejoined, its restored draft and waiting
/// outbox edit merge cleanly.
#[test]
fn a_left_domains_laid_by_drafts_are_untouched_and_no_active_draft_is_written() {
    let (_server, _tablet, device) = killed_between();
    let layout = device.layout();
    keeper_files::local::leave(&layout, SERVER, "alpha").expect("left");
    assert!(device.drafts().is_empty(), "draft moved to laid-by");
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        1
    );
    let laid_by_root = device.dir.join("files/laid-by");
    let before = snapshot_tree(&laid_by_root);
    assert!(!before.is_empty(), "laid-by holds the departed draft");

    let source = device.unlinked();
    assert_eq!(look(&device, &source), 0);
    assert!(
        device.drafts().is_empty(),
        "no active draft written while left"
    );
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        1
    );
    assert_eq!(
        snapshot_tree(&laid_by_root),
        before,
        "laid-by stays untouched"
    );

    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("rejoined");
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        0
    );
    assert_eq!(device.drafts().len(), 1, "laid-by draft restored");
    assert_eq!(look(&device, &source), 1);
    let drafts = device.drafts();
    assert_eq!(drafts.len(), 1);
    let draft = read(&drafts[0]);
    let whole = draft["text"].as_str().expect("a text");
    once(whole, "first");
    once(whole, "second");
    ended(source);
}

/// Nor is the person told of words in it that got no draft: they left, and nothing is missing.
#[test]
fn nobody_is_told_of_words_in_a_domain_that_was_left() {
    let drive = Drive::new();
    let (source, _) = typed_in_a_drive(&drive);
    let layout = Layout::under(drive.state.path());
    keeper_files::local::leave(&layout, SERVER, "alpha").expect("left");
    assert_eq!(look_at(&drive, &source), 0);
    assert!(!keeper_files::live_draft::any_kept(&layout));
    let card = drive.files.drive_card(DRIVE).expect("a card");
    assert_eq!(card.warning, None);
}

/// A page that is open in this process goes on over the replica that is opened anew, and has its
/// words itself: a draft beside it would bring them a second time.
#[test]
fn a_page_on_the_screen_keeps_its_own_words() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let device = Device::of(&server, &tablet);
    let files = tablet.start(&server);
    let page = open(&files);
    server.set_silence(&tablet.token, Some(Silence::Unheard));
    append(&page, LAST);
    let source = page.lock().expect("session").source().clone();
    let waits = source.replica.row_writes("files_live", PAGE, None);
    assert_eq!(waits.expect("reads").pending.len(), 1);
    assert_eq!(look(&device, &source), 0);
    assert!(device.drafts().is_empty());
}

/// Told to stop, it writes nothing more and leaves no stale warning on the drive's card.
#[test]
fn a_look_that_nobody_waits_for_writes_nothing() {
    let (_server, _tablet, device) = killed_with(LAST);
    let source = device.unlinked();
    let kept = keep_what_waits(SERVER, &source, &device.layout(), &|| false);
    assert_eq!(kept.expect("looks"), 0);
    assert!(device.drafts().is_empty());
    ended(source);

    let drive = Drive::new();
    let (source, _) = typed_in_a_drive(&drive);
    let layout = Layout::under(drive.state.path());
    let kept = keep_what_waits(SERVER, &source, &layout, &|| false);
    assert_eq!(kept.expect("looks"), 0);
    assert_eq!(drive.files.drive_card(DRIVE).expect("a card").warning, None);
}

// ---------------------------------------------------------------------------
// No room for a draft, and a save that waits
// ---------------------------------------------------------------------------

/// `LAST` in the page of a drive, in the outbox alone, and nobody has the page open.
fn typed_in_a_drive(drive: &Drive) -> (Source, &'static str) {
    let page = joined(drive);
    let token = "tok-ana-tab-1";
    drive.live.set_silence(token, Some(Silence::Unheard));
    append(&page, &format!("<p id=z>{LAST}</p>"));
    let source = page.lock().expect("session").source().clone();
    drop(page);
    assert!(!keeper_files::live_draft::any_kept(&Layout::under(
        drive.state.path()
    )));
    (source, token)
}

fn look_at(drive: &Drive, source: &Source) -> usize {
    let layout = Layout::under(drive.state.path());
    keep_what_waits(SERVER, source, &layout, &|| true).expect("looks")
}

/// No draft can be written: the look ends, the replica goes on, and the drive's card says which
/// file it is until somebody has it open.
#[test]
fn words_that_cannot_be_kept_are_told_on_the_drives_card() {
    let drive = Drive::new();
    let (source, token) = typed_in_a_drive(&drive);
    let folder = drive.state.path().join("live-drafts");
    let _ = std::fs::remove_dir_all(&folder);
    let warning = || drive.files.drive_card(DRIVE).expect("a card").warning;
    assert_eq!(warning(), None);
    std::fs::write(&folder, b"in the way").expect("blocked");
    let before_look = warning().expect("blocked live-drafts is reported on the card");
    assert!(
        before_look.contains("keeper could not check its unsent live drafts here."),
        "{before_look}"
    );
    assert!(
        !before_look.contains("notes/day.page.html"),
        "{before_look}"
    );
    assert_eq!(look_at(&drive, &source), 0);
    let said = warning().expect("it is said");
    assert!(said.contains("notes/day.page.html"), "{said}");
    assert!(!said.contains(LAST), "never the text: {said}");
    std::fs::remove_file(&folder).expect("room again");
    heard_again(&drive, &source, token);
    let _page = joined(&drive);
    assert_eq!(warning(), None, "somebody sees the file");
}

/// A restricted view behind a private door never leaks unjudged live-edited paths through the
/// drive card's `not_kept` warning, while the full view still surfaces it.
#[test]
fn words_that_cannot_be_kept_are_hidden_behind_a_restricted_view() {
    struct NoTexts;
    impl keeper_private::Texts for NoTexts {
        fn here(&self, _: keeper_private::At<'_>, _: &str, _: u64) -> Option<Vec<u8>> {
            None
        }
        fn fetch(&self, _: keeper_private::At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    let drive = Drive::new();
    let (source, _) = typed_in_a_drive(&drive);
    let folder = drive.state.path().join("live-drafts");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::write(&folder, b"in the way").expect("blocked");
    assert_eq!(look_at(&drive, &source), 0);

    let full = drive.files.drive_card(DRIVE).expect("full card").warning;
    assert!(
        full.as_deref()
            .is_some_and(|w| w.contains("notes/day.page.html")),
        "full view shows the warning: {full:?}"
    );
    let door = keeper_private::Door::new(None, Arc::new(NoTexts));
    let limited = drive.files.view_behind(&door);
    assert_eq!(
        limited.drive_card(DRIVE).expect("limited card").warning,
        None,
        "restricted view must not leak live-edited paths"
    );
}

/// The same with a real replica that is opened over a full disk: it is linked all the same.
#[test]
fn a_device_without_room_for_a_draft_still_syncs() {
    let (server, tablet, device) = killed_with(LAST);
    let folder = device.dir.join("files/live-drafts");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::write(&folder, b"in the way").expect("blocked");
    server.set_offline(&tablet.token, false);
    let begun = Instant::now();
    let source = device.start(true);
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "{:?}",
        begun.elapsed()
    );
    // Its opening stands, so the outbox brings the words as it always did.
    until("the server has them", || {
        source.replica.sync_now();
        let live = server.live_text(PAGE);
        live.is_some_and(|live| live.contains(LAST))
    });
    ended(source);
}

/// After an unclean stop the drives wait until the replica has caught up. They do not wait for good
/// where the look before it finds no room for a draft, falls, or never comes to an end.
#[test]
fn a_replica_catches_up_whatever_becomes_of_the_look() {
    type Look = Box<dyn Fn(&dyn Fn()) + Send + Sync>;
    struct Host(Looks, Look);
    impl BeforeLink for Host {
        fn has_more(&self, spec: &ReplicaSpec) -> bool {
            self.0.has_more(spec)
        }

        fn look(&self, spec: &ReplicaSpec, replica: &Arc<dyn Replica>, still: &dyn Fn() -> bool) {
            (self.1)(&|| self.0.look(spec, replica, still));
        }
    }
    let (until_the_end, never) = std::sync::mpsc::channel::<()>();
    let never = Mutex::new(never);
    let hosts: [(&str, Look, Duration); 3] = [
        ("no room", Box::new(|look| look()), Duration::ZERO),
        ("falls", Box::new(|_| panic!("on purpose")), Duration::ZERO),
        (
            "no end",
            Box::new(move |_| {
                let _ = never.lock().expect("waits").recv();
            }),
            Duration::from_secs(5),
        ),
    ];
    for (what, look, at_least) in hosts {
        let (server, tablet, device) = killed_with(LAST);
        let folder = device.dir.join("files/live-drafts");
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::write(&folder, b"in the way").expect("blocked");
        server.set_offline(&tablet.token, false);
        let looks = Looks {
            layout: device.layout(),
            actor: device.actor.clone(),
        };
        let begun = Instant::now();
        let opener = SyncularOpener::with_exclusion_policy(Arc::new(Everything));
        let opener = opener.before_link(Arc::new(Host(looks, look)));
        let replica = opener.open(device.spec()).expect("opens");
        let opened = begun.elapsed();
        assert!(opened >= at_least, "{what}: it was waited for, {opened:?}");
        assert!(
            opened < at_least + Duration::from_secs(4),
            "{what}: {opened:?}"
        );
        until("it has caught up", || {
            replica.sync_now();
            replica.state().link == LinkState::Connected && !replica.is_behind()
        });
        replica.close();
        replica.join();
    }
    drop(until_the_end);
}

/// The page's text with `one` made another, saved without a connection: it waits in the queue.
fn saved_away(drive: &Drive, files: &Files, saved: &str) {
    drive.replica.set_online(false);
    let file = files.stage_bytes(saved.as_bytes()).expect("staged");
    let page = Target::Entry(drive.page.clone());
    let put = files.put_by(&file, &page, true, &mut |_| {});
    assert_eq!(put.expect("kept").outcome, PutOutcome::Queued);
}

/// The line is cut, which ends the round that waited for its answer, and stands again.
fn heard_again(drive: &Drive, source: &Source, token: &str) {
    drive.live.set_offline(token, true);
    until("it knows that it was cut off", || {
        source.replica.state().link != LinkState::Connected
    });
    drive.live.set_silence(token, None);
    drive.live.set_offline(token, false);
    until("it is linked again", || {
        source.replica.sync_now();
        source.replica.state().link == LinkState::Connected
    });
}

fn back(drive: &Drive, source: &Source, token: &str) {
    heard_again(drive, source, token);
    drive.replica.set_online(true);
    drive.replica.pull();
}

/// How often somebody asked for the page to be open live.
fn joins(drive: &Drive) -> usize {
    drive.faults.opens.load(Ordering::SeqCst)
}

/// A save of the file waits in the queue, and so no live edit joins. The draft made at the start
/// does not go round that. The save goes first, as the version it was made over is still the
/// drive's; what was typed live comes after it, once, and no copy is made of either.
#[test]
fn a_draft_does_not_go_round_a_save_that_waits() {
    let mut drive = Drive::new();
    let (source, token) = typed_in_a_drive(&drive);
    let saved = TEXT.replace("one", "one, saved");
    saved_away(&drive, &drive.files, &saved);
    assert_eq!(look_at(&drive, &source), 1, "it has its draft");
    // Whoever opens the file is shown the save that waits, as without a draft.
    let page = Target::Entry(drive.page.clone());
    let (shown, _) = drive.files.get_at(&page, None, &mut |_| {}).expect("reads");
    assert!(shown.unsent.is_some());
    assert_eq!(std::fs::read_to_string(&shown.file).expect("text"), saved);

    back(&drive, &source, token);
    let before = joins(&drive);
    assert_eq!(drive.files.settle_live_drafts().expect("looks"), 1);
    assert_eq!(joins(&drive), before, "nobody joins while the save waits");
    assert_eq!(drive.files.pending().expect("queue").len(), 1);
    drive.round();
    assert!(drive.files.pending().expect("queue").is_empty());
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
    assert_eq!(drive.on_disk(), saved, "the save landed as it was");

    drive.live.outside_put(&drive.page, &saved);
    until("what was typed comes after it", || {
        drive.files.settle_live_drafts().expect("settles") == 0
    });
    let there = drive.live.live_text(&drive.page).expect("open");
    once(&there, "one, saved");
    once(&there, LAST);
}

/// A save whose bytes are gone is never sent. It stands in the queue, and nobody waits for it.
#[test]
fn a_draft_does_not_wait_for_a_save_that_is_lost() {
    let drive = Drive::new();
    let (source, token) = typed_in_a_drive(&drive);
    // With no way to the store its bytes are on this device alone.
    let layout = Layout::under(drive.state.path());
    let away = Files::new(SERVER, source.clone(), None, &layout).expect("files");
    saved_away(&drive, &away, &TEXT.replace("one", "one, saved"));
    assert_eq!(look_at(&drive, &source), 1);
    let put = drive.files.pending().expect("queue").remove(0);
    let Some(keeper_files::queue::PendingBody::Source(file)) = put.body else {
        panic!("nothing of it was sent");
    };
    std::fs::remove_file(&file).expect("its bytes are gone");
    heard_again(&drive, &source, token);
    assert_eq!(drive.files.pending().expect("queue").len(), 1);
    until("what was typed is brought", || {
        drive.files.settle_live_drafts().expect("settles") == 0
    });
    let there = drive.live.live_text(&drive.page).expect("open");
    once(&there, LAST);
}

/// The process was killed as it took a save into the open page: the outbox has the words, and the
/// queue has the save still. Both bring them, and they stand once.
#[test]
fn a_save_and_a_draft_of_the_same_words_bring_them_once() {
    let mut drive = Drive::new();
    let (source, token) = typed_in_a_drive(&drive);
    saved_away(&drive, &drive.files, &format!("{TEXT}<p id=z>{LAST}</p>\n"));
    assert_eq!(look_at(&drive, &source), 1);
    drive.saved(&TEXT.replace("two", "two, meanwhile"));
    back(&drive, &source, token);
    drive.round();
    until("nothing is owed", || {
        drive.files.settle_live_drafts().expect("settles") == 0
    });
    assert!(drive.files.pending().expect("queue").is_empty());
    let there = drive.live.live_text(&drive.page).expect("open");
    once(&there, LAST);
    once(&there, "two, meanwhile");
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// A real process, killed
// ---------------------------------------------------------------------------

const TOLD: &str = "KEEPER_LAST_WORDS";

/// The process that is killed; by itself it is no test. It opens the file, and types a line each
/// time it is told to. It says so when the line was flushed.
#[test]
#[ignore = "started by the tests that kill it"]
fn the_process_that_is_killed() {
    let Ok(told) = std::env::var(TOLD) else {
        return;
    };
    let told: Vec<String> = serde_json::from_str(&told).expect("what it is told");
    let [dir, base_url, client, actor, token] = told.try_into().expect("five words");
    let dir = PathBuf::from(dir);
    let device = Device {
        dir,
        base_url,
        client,
        actor,
        token,
    };
    let files = device.files(device.start(false));
    let page = open(&files);
    println!("\nsays open");
    for line in std::io::stdin().lines() {
        append(&page, &format!("<p>{}</p>", line.expect("a line")));
        println!("\nsays flushed");
    }
}

/// A running process with the file open.
struct Running {
    child: Child,
    said: std::io::Lines<BufReader<std::process::ChildStdout>>,
}

impl Running {
    fn start(device: &Device) -> Self {
        let name = format!("{}::the_process_that_is_killed", module_path!());
        let name = name.split_once("::").expect("a path in the binary").1;
        let told = [
            device.dir.to_str().expect("a path"),
            &device.base_url,
            &device.client,
            &device.actor,
            &device.token,
        ];
        let mut child = Command::new(std::env::current_exe().expect("this binary"))
            .args([name, "--exact", "--ignored", "--nocapture"])
            .env(TOLD, serde_json::to_string(&told).expect("json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("runs");
        let said = BufReader::new(child.stdout.take().expect("its words")).lines();
        let mut running = Self { child, said };
        running.hears("says open");
        running
    }

    fn hears(&mut self, what: &str) {
        let mut heard = self.said.by_ref().map_while(Result::ok);
        assert!(heard.any(|line| line == what), "it ended first");
    }

    fn types(&mut self, line: &str) {
        let mut stdin = self.child.stdin.as_ref().expect("listens");
        writeln!(stdin, "{line}").expect("told");
        self.hears("says flushed");
    }

    /// SIGKILL: nothing of it runs any more, no destructor either.
    fn kill(mut self) {
        self.child.kill().expect("killed");
        self.child.wait().expect("gone");
    }
}

/// A process is killed as soon as it said that the line was flushed, within the first second and
/// with the line standing. What it said is in the file, once.
#[test]
fn a_process_killed_in_the_first_second_loses_nothing() {
    for (looks, wanted) in [(false, 0), (true, 1)] {
        let server = world();
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let device = Device::of(&server, &tablet);
        let mut running = Running::start(&device);
        server.set_silence(&tablet.token, Some(Silence::Unheard));
        running.types(LAST);
        running.kill();
        assert!(device.drafts().is_empty(), "the outbox alone has it");
        server.set_silence(&tablet.token, None);
        let _theirs = meanwhile(&server, Then::Anew);
        let source = device.start(looks);
        heard_all(&source, &server);
        let there = in_the_end(&server, &device, source, true);
        assert_eq!(
            there.matches(LAST).count(),
            wanted,
            "looks {looks}: {there}"
        );
        once(&there, "by another");
    }
}

/// How the lines of `rounds` processes stand in the file in the end that each of them had called
/// flushed when it was killed, wherever it was by then, over a line that works. After each kill the
/// file is closed, and opened anew by somebody else.
#[derive(Debug, Default)]
struct Killed {
    lines: usize,
    gone: usize,
    twice: usize,
    /// Of the processes, those of which some line is gone, and those of which one stands twice.
    lost: usize,
    doubled: usize,
}

fn killed_at_any_moment(rounds: usize, looks: bool) -> Killed {
    let mut all = Killed::default();
    for round in 0..rounds {
        let server = world();
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let device = Device::of(&server, &tablet);
        let mut running = Running::start(&device);
        // No clock and no chance: each round ends a little further on.
        let lines = 1 + round % 7;
        for line in 0..lines {
            running.types(&format!("line {line} of it."));
        }
        std::thread::sleep(Duration::from_millis(
            u64::try_from(round * 13 % 90).expect("short"),
        ));
        running.kill();
        let _theirs = meanwhile(&server, Then::Anew);
        let source = device.start(looks);
        heard_all(&source, &server);
        let there = in_the_end(&server, &device, source, round % 2 == 0);
        let stand = |line| there.matches(&format!("line {line} of it.")).count();
        let stands: Vec<usize> = (0..lines).map(stand).collect();
        assert!(
            stands.iter().all(|stands| *stands <= 2),
            "round {round}: {there}"
        );
        let (gone, twice) = (
            stands.iter().filter(|stands| **stands == 0).count(),
            stands.iter().filter(|stands| **stands == 2).count(),
        );
        all.lines += lines;
        all.gone += gone;
        all.twice += twice;
        all.lost += usize::from(gone > 0);
        all.doubled += usize::from(twice > 0);
    }
    all
}

/// Whatever a process called flushed is in the file. A line whose answer was lost may stand twice.
#[test]
fn a_process_killed_at_any_moment_loses_nothing() {
    let killed = killed_at_any_moment(rounds() * 2, true);
    println!("with the look: {killed:?}");
    assert_eq!(killed.gone, 0, "{killed:?}");
}

/// The same kills without the look, to compare with.
#[test]
#[ignore = "a measurement"]
fn what_the_same_kills_do_without_the_look() {
    println!(
        "without the look: {:?}",
        killed_at_any_moment(rounds() * 2, false)
    );
}

/// From the push of an edit until this device knows that it arrived, and until the server has it:
/// how wide the windows are in which a kill leaves it unsent, or sent and not known.
#[test]
#[ignore = "a measurement"]
fn how_long_an_answer_is_on_its_way() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    let (mut there, mut known) = (Vec::new(), Vec::new());
    for line in 0..100 {
        let line = format!("<p>line {line}.</p>");
        append(&page, &line);
        let begun = Instant::now();
        while !server.live_text(PAGE).expect("open").contains(&line) {
            std::thread::sleep(Duration::from_micros(200));
        }
        there.push(begun.elapsed());
        while !page.lock().expect("session").all_there() {
            std::thread::sleep(Duration::from_micros(200));
        }
        known.push(begun.elapsed());
        std::thread::sleep(Duration::from_millis(20));
    }
    for (what, mut took) in [("the server has it", there), ("this device knows", known)] {
        took.sort_unstable();
        println!(
            "{what}: median {:?}, 95 of 100 {:?}, longest {:?}",
            took[50], took[95], took[99]
        );
    }
}

/// Which files are flushed to the disk from an edit until it is called flushed. The two marks are
/// flushed as well, for whoever writes down every fsync of this process.
#[test]
#[ignore = "a measurement"]
fn what_is_flushed_with_an_edit() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    server.set_silence(&tablet.token, Some(Silence::Unheard));
    std::thread::sleep(Duration::from_millis(300));
    let mark = |name: &str| {
        let mark = std::fs::File::create(tablet.dir.path().join(name)).expect("a mark");
        mark.sync_all().expect("flushed");
    };
    mark("before the edit");
    append(&page, LAST);
    mark("called flushed");
}

/// What the look costs a start: nothing waits, and one live file waits. With and without it by
/// turns, so that whatever else the machine does counts for both.
#[test]
#[ignore = "a measurement"]
fn what_a_look_costs() {
    let (server, _tablet, waiting) = killed_with(LAST);
    let idle = Tablet::new(&server, "person-d", "tab-4");
    let idle = Device::of(&server, &idle);
    ended(idle.start(false));
    let opened = |device: &Device, looks: bool| {
        for draft in device.drafts() {
            std::fs::remove_file(draft).expect("away with it");
        }
        let mut opener = SyncularOpener::with_exclusion_policy(Arc::new(Everything));
        if looks {
            opener = opener.before_link(Arc::new(Looks {
                layout: device.layout(),
                actor: device.actor.clone(),
            }));
        }
        let begun = Instant::now();
        let replica = opener.open(device.spec()).expect("opens");
        let took = begun.elapsed();
        replica.close();
        replica.join();
        took.as_secs_f64() * 1e3
    };
    for (what, device) in [("nothing waits", &idle), ("one file waits", &waiting)] {
        let pairs: Vec<(f64, f64)> = (0..200)
            .map(|_| (opened(device, false), opened(device, true)))
            .collect();
        let median = |mut all: Vec<f64>| {
            all.sort_by(f64::total_cmp);
            all[all.len() / 2]
        };
        let without = median(pairs.iter().map(|pair| pair.0).collect());
        let with = median(pairs.iter().map(|pair| pair.1).collect());
        let more = median(pairs.iter().map(|pair| pair.1 - pair.0).collect());
        println!(
            "{what}: without {without:.2} ms, with {with:.2} ms, a pair differs by {more:.2} ms"
        );
    }
}
