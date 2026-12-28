//! D-98: the text of a file for a caller that cannot open keeper's cache, over the
//! stand-in server: in pages, never an empty text for one that is not there, only
//! in the person's own drive, and with whose text it is.
#![cfg(feature = "module")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::module::{answer, FilesBinding, FilesModule, TextAccess};
use keeper_files::{Files, Layout};
use keeper_files_api::catalogue::{FileTextState, TextAnswer, TextInput, READ_AS_OUTSIDE};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
use keeper_runtime_api::{ErrorCode, OpError};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};
use tempfile::TempDir;

const SERVER: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "main";
const TIDES: &str = "Przypływ o szóstej. High water is at six.";

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    drive: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let staged = Arc::clone(&store);
        server.set_objects(move |content| staged.prepare_naming(content));
        let drive = server.create_drive("ana", DRIVE);
        Self {
            server,
            store,
            drive,
        }
    }

    /// The folder at `path`, made where it is not there.
    fn folder(&self, path: &str) -> String {
        let mut at = self.drive.clone();
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let there = self.server.entries().into_iter();
            let there = there
                .into_iter()
                .find(|e| e.parent_id == at && e.name == name);
            at = there.map_or_else(|| self.server.mkdir("ana", &at, name), |found| found.id);
        }
        at
    }

    fn put(&self, path: &str, bytes: &[u8]) -> String {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = self.folder(folder);
        let content = self.store.seed(bytes);
        self.server
            .create_file("ana", &folder, name, &content, bytes.len() as u64)
    }

    fn saves(&self, who: &str, id: &str, bytes: &[u8]) {
        let content = self.store.seed(bytes);
        self.server
            .replace_file(who, id, &content, bytes.len() as u64);
    }

    /// `id` is a note its person wrote in keeper, as its node says.
    fn written(&self, id: &str) -> String {
        let node = self.server.bind_node(id, "Resource", "A note");
        self.server
            .set_node_properties(&node, json!({"keeper:written": true}));
        node
    }

    fn device(&self) -> Device {
        self.device_with(Some(transfer(&self.store)))
    }

    fn device_with(&self, transfer: Option<Transfer>) -> Device {
        let replica = FilesReplica::new(Arc::clone(&self.server), "ana", "ana.1", Role::Owner);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let device = Device {
            replica,
            transfer,
            state: TempDir::new().expect("state"),
        };
        device.files().subscribe_drives().expect("drives");
        device.replica.pull();
        device
    }
}

/// A way to the store, and where its plans are.
type Transfer = (Arc<dyn ScopedFileTransfer>, Arc<TempDir>);

fn transfer(store: &StandIn) -> Transfer {
    let wait = Duration::from_secs(5);
    let (server, base, token) = (store.server_url(), store.base_url(), store.token());
    let slot = StoreSlot::default();
    slot.set(announced_store(&server, DOMAIN, token, wait).expect("store"));
    let grants = Arc::new(HttpGrants::new(&base, token, wait).expect("grants"));
    let plans = Arc::new(TempDir::new().expect("plans"));
    let config = TransferConfig::contract(plans.path().join("plans"));
    let transfer = StoreTransfer::new(grants, &base, slot, config).expect("transfer");
    (Arc::new(transfer), plans)
}

struct Device {
    replica: Arc<FilesReplica>,
    transfer: Option<Transfer>,
    state: TempDir,
}

impl Device {
    fn files(&self) -> Files {
        files(&self.replica, self.transfer.as_ref(), self.state.path())
    }

    /// keeper's list with the files module alone; `own`: whether the domain is the
    /// person's own, where that is said at all.
    fn keeper(&self, own: Option<bool>) -> LocalDispatcher {
        let (replica, transfer) = (Arc::clone(&self.replica), self.transfer.clone());
        let state = self.state.path().to_path_buf();
        let mut module = FilesModule::new(vec![FilesBinding {
            server: SERVER.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || Ok(files(&replica, transfer.as_ref(), &state))),
        }]);
        if let Some(own) = own {
            module = module.owned_by(Arc::new(move |server, source| {
                assert_eq!((server, source.database.as_str()), (SERVER, DOMAIN));
                own
            }));
        }
        let info = AppInfo {
            version: "0".into(),
            build: "test".into(),
            snapshot_digest: "d".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let built = Runtime::build(info, vec![Arc::new(module)]);
        built.expect("starts").1
    }

    fn keeper_access(&self, access: TextAccess) -> LocalDispatcher {
        let (replica, transfer) = (Arc::clone(&self.replica), self.transfer.clone());
        let state = self.state.path().to_path_buf();
        let module = FilesModule::new(vec![FilesBinding {
            server: SERVER.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || Ok(files(&replica, transfer.as_ref(), &state))),
        }])
        .text_access(Arc::new(move |server, source| {
            assert_eq!((server, source.database.as_str()), (SERVER, DOMAIN));
            access
        }));
        let info = AppInfo {
            version: "0".into(),
            build: "test".into(),
            snapshot_digest: "d".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let built = Runtime::build(info, vec![Arc::new(module)]);
        built.expect("starts").1
    }

    async fn asked(&self, input: Value) -> Result<TextAnswer, OpError> {
        let answer = self
            .keeper(Some(true))
            .call("files.text", of(input))
            .await?;
        Ok(serde_json::from_value(answer).expect("its shape"))
    }

    async fn read(&self, path: &str) -> TextAnswer {
        let input = json!({"drive": DRIVE, "path": path});
        self.asked(input).await.expect(path)
    }
}

fn files(replica: &Arc<FilesReplica>, transfer: Option<&Transfer>, state: &Path) -> Files {
    let transfer = transfer.map(|(transfer, _)| Arc::clone(transfer));
    let layout = Layout::under(state);
    Files::new(SERVER, replica.source(DOMAIN), transfer, &layout).expect("files")
}

fn of(mut input: Value) -> Value {
    input["target"] = json!({"server": SERVER, "domain": DOMAIN});
    input
}

fn reason(answer: Result<TextAnswer, OpError>) -> (ErrorCode, String) {
    let refused = answer.expect_err("refused");
    (refused.code, refused.reason)
}

/// A text comes in pages of characters, by its entry as by its path, each with what
/// it is a page of; the pages are of one version of the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_is_read_in_pages() {
    let world = World::new();
    let tides = world.put("wiki/tides.md", TIDES.as_bytes());
    let empty = world.put("wiki/empty.md", b"");
    let dev = world.device();

    let mut pages = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut input = json!({"entry": tides, "chars": 10});
        if let Some(after) = &after {
            input["after"] = json!(after);
        }
        let page = dev.asked(input).await.expect("a page");
        assert_eq!(page.state, FileTextState::Text);
        assert_eq!(
            (page.entry.as_str(), page.drive.as_str(), page.path.as_str()),
            (tides.as_str(), DRIVE, "wiki/tides.md")
        );
        assert_eq!(page.size, Some(TIDES.len() as u64));
        assert_eq!(page.media_type.as_deref(), Some("text/markdown"));
        assert_eq!((page.revision.as_str(), page.note), ("1", None));
        pages.push(page.text.expect("a text"));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(pages.len(), 5, "{pages:?}");
    assert!(pages.iter().all(|page| page.chars().count() <= 10));
    assert_eq!(pages.concat(), TIDES);
    assert_eq!(world.store.store_gets(), 1, "fetched once");

    let whole = dev.read("wiki/tides.md").await;
    assert_eq!((whole.text.as_deref(), whole.next), (Some(TIDES), None));
    let nothing = dev.asked(json!({"entry": empty})).await.expect("a text");
    assert_eq!(nothing.state, FileTextState::Text);
    assert_eq!((nothing.text.as_deref(), nothing.next), (Some(""), None));

    let usage = |input: Value| async { reason(dev.asked(input).await) };
    for (input, field) in [
        (json!({"entry": tides, "chars": 0}), "/chars"),
        (json!({"entry": tides, "chars": 32_001}), "/chars"),
        (json!({"entry": tides, "after": "10"}), "/after"),
        (json!({"entry": tides, "after": "1:-3"}), "/after"),
        (json!({"entry": tides, "after": "1:4000"}), "/after"),
    ] {
        let (code, reason) = usage(input.clone()).await;
        assert_eq!(
            (code, reason.as_str()),
            (ErrorCode::InvalidArgument, field),
            "{input}"
        );
    }
    // Neither a folder nor nothing is a file.
    let (code, reason) = usage(json!({"drive": DRIVE, "path": "wiki"})).await;
    assert_eq!(
        (code, reason.as_str()),
        (ErrorCode::InvalidArgument, "not_a_file")
    );
    assert_eq!(
        usage(json!({"entry": "nowhere"})).await.0,
        ErrorCode::NotFound
    );

    world.saves(
        "ana",
        &tides,
        b"Low water is at noon, and high water is at six.",
    );
    dev.replica.pull();
    let (code, reason) = usage(json!({"entry": tides, "after": "1:10"})).await;
    assert_eq!(
        (code, reason.as_str()),
        (ErrorCode::Conflict, "file_changed")
    );
}

/// Where there is no text to hand out, the answer says why in words, with what the
/// file is, and never as an empty text. Nothing is fetched to learn that a file is
/// too large or no text.
#[tokio::test(flavor = "multi_thread")]
async fn what_has_no_text_says_so_in_words() {
    let world = World::new();
    world.put("pier.jpg", b"never looked at");
    let content = world.store.seed(b"never looked at either");
    let much = 2 * 1024 * 1024 + 1;
    world
        .server
        .create_file("ana", &world.drive, "all.csv", &content, much);
    let dev = world.device();
    for (path, state, says) in [
        ("pier.jpg", FileTextState::NotText, "no text"),
        ("all.csv", FileTextState::TooLarge, "2 MiB"),
    ] {
        let told = dev.read(path).await;
        assert_eq!(
            (told.state, &told.text, &told.next),
            (state, &None, &None),
            "{path}"
        );
        assert!(told.note.expect("why").contains(says), "{path}");
        assert!(told.size.is_some() && told.media_type.is_some(), "{path}");
    }
    assert_eq!(world.store.store_gets(), 0, "not fetched");

    world.put("tides.dat", &[b'a', 0, b'b']);
    world.put("latin.txt", &[b'a', 0xE9]);
    let secret = world.put("secret.md", b"for one label only");
    world.server.label_entry(&secret);
    dev.replica.pull();
    dev.replica.hold_sources(DOMAIN, &secret, &["club"]);
    for path in ["tides.dat", "latin.txt"] {
        let told = dev.read(path).await;
        assert_eq!(
            (told.state, told.text),
            (FileTextState::NotText, None),
            "{path}"
        );
    }
    let told = dev.read("secret.md").await;
    assert_eq!((told.state, told.text), (FileTextState::Unreadable, None));
    assert!(told.note.expect("why").contains("labelled"));

    // With no way to the store, what is not here cannot be had now.
    world.put("away.md", b"On the server alone.");
    let alone = world.device_with(None);
    let told = alone.read("away.md").await;
    assert_eq!((told.state, told.text), (FileTextState::Unreadable, None));
    let note = told.note.expect("why");
    assert!(note.contains("the server is not reached"), "{note}");
    assert!(!note.contains("sha256"), "{note}");
}

/// Other people's files are not handed out whole: not in a drive that is not the
/// person's alone, nor where nobody said whose it is. It is refused before a file
/// is looked for, so a caller does not learn which there are.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_drive_of_the_person_s_own_is_read() {
    let world = World::new();
    let tides = world.put("tides.md", TIDES.as_bytes());
    let dev = world.device();
    for own in [Some(false), None] {
        let keeper = dev.keeper(own);
        for entry in [tides.as_str(), "nowhere"] {
            let asked = keeper.call("files.text", of(json!({"entry": entry})));
            let refused = asked.await.expect_err("not their own");
            assert_eq!(refused.code, ErrorCode::Refused);
            assert_eq!(refused.reason, "not_your_own", "{own:?} {entry}");
        }
    }
    let by_id = answer(&dev.files(), "files.text", of(json!({"entry": tides})));
    assert_eq!(by_id.expect_err("nobody says").reason, "not_your_own");
    assert_eq!(world.store.store_gets(), 0);
    assert_eq!(dev.read("tides.md").await.text.as_deref(), Some(TIDES));
}

/// It changes nothing: what waits on this device goes on waiting.
#[tokio::test(flavor = "multi_thread")]
async fn a_reading_sends_nothing() {
    let world = World::new();
    world.put("tides.md", TIDES.as_bytes());
    let dev = world.device();
    dev.replica.set_online(false);
    let input = json!({"drive": DRIVE, "path": "later.md", "content": "eA=="});
    let put = answer(&dev.files(), "files.put", of(input)).expect("queued");
    assert_eq!(put["outcome"], "queued", "{put}");
    dev.replica.set_online(true);
    let commands = world.server.commands();
    assert_eq!(dev.read("tides.md").await.text.as_deref(), Some(TIDES));
    assert_eq!(world.server.commands(), commands);
    assert_eq!(dev.files().pending().expect("the queue").len(), 1);
}

/// A page is of the revision it names, which a citation goes by. That the person has
/// written on since, and the drive has not got it yet, it says in words.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_that_was_saved_here_since_is_told_of_beside_the_drives() {
    let world = World::new();
    world.put("tides.md", TIDES.as_bytes());
    let dev = world.device();
    let before = dev.read("tides.md").await;
    assert_eq!(before.note, None);
    dev.replica.set_online(false);
    let input = json!({"drive": DRIVE, "path": "tides.md", "content": "eA=="});
    answer(&dev.files(), "files.put", of(input)).expect("queued");
    let page = dev.read("tides.md").await;
    assert_eq!(page.text.as_deref(), Some(TIDES));
    assert_eq!(page.revision, before.revision);
    let note = page.note.expect("a note");
    assert!(note.contains("not sent yet"), "{note}");
}

/// D-59 at this door: the inbox but for the person's own text, the other zones and
/// the drive's own globs are outside content, in a field and in words; what a person
/// filed is not. What cannot be judged is.
#[tokio::test(flavor = "multi_thread")]
async fn the_answer_says_whose_text_it_is() {
    let world = World::new();
    let rules = b"version = 1\nid = \"x\"\n[integrity]\nuntrusted = [\"clippings/**\"]\n";
    world.put("_drive.toml", rules);
    let mine = world.put("inbox/new/mine.md", b"Mine.");
    let theirs = world.put("inbox/new/theirs.md", b"Theirs.");
    let touched = world.put("inbox/touched.md", b"Mine, once.");
    let archived = world.put("inbox/archived.md", b"Mine.");
    for path in [
        "inbox/upload.md",
        "messages/chats/a.md",
        "clippings/a.md",
        "wiki/a.md",
    ] {
        world.put(path, b"Any.");
    }
    // Saved panels: the person's own files, every condition of D-59 fulfilled in
    // the inbox, and still an agent's words.
    let saved = world.put("inbox/new/trip.panel.md", b"A panel.");
    world.written(&saved);
    for path in [
        "files/panels/Trip/before.panel.json",
        "files/panels/Trip/After.Panel.JSON",
        "files/panels/Trip/Trip.panel.md",
        "files/panels/Trip/Trip.panel.sync-conflict-1-laptop.md",
        "files/panels/Trip/solar.panels.md",
        "files/panels/Trip/packing.md",
    ] {
        world.put(path, b"{}");
    }
    world.written(&mine);
    world.written(&touched);
    world.saves("ben", &touched, b"Ben's now.");
    world.saves("ana", &touched, b"Mine again.");
    let node = world.written(&archived);
    world.server.set_node_lifecycle(&node, "archived");
    let marked = world
        .server
        .bind_node(&theirs, "Resource", "outside content");
    let marks = json!({"okf:integrity": "untrusted", "keeper:written": true});
    world.server.set_node_properties(&marked, marks.clone());
    // keeper marks what it puts on the map of the inbox, a folder too.
    let folder = world.folder("inbox/new");
    let node = world.server.bind_node(&folder, "Collection", "new");
    world
        .server
        .set_node_properties(&node, json!({"okf:integrity": "untrusted"}));
    let dev = world.device();

    for (path, outside) in [
        ("inbox/new/mine.md", false),
        ("inbox/new/theirs.md", true),
        ("inbox/touched.md", true),
        ("inbox/archived.md", true),
        ("inbox/upload.md", true),
        ("messages/chats/a.md", true),
        ("clippings/a.md", true),
        ("wiki/a.md", false),
        ("inbox/new/trip.panel.md", true),
        ("files/panels/Trip/before.panel.json", true),
        ("files/panels/Trip/After.Panel.JSON", true),
        ("files/panels/Trip/Trip.panel.md", true),
        (
            "files/panels/Trip/Trip.panel.sync-conflict-1-laptop.md",
            true,
        ),
        ("files/panels/Trip/solar.panels.md", false),
        ("files/panels/Trip/packing.md", false),
    ] {
        let told = dev.read(path).await;
        assert!(told.text.is_some(), "{path}");
        assert_eq!(told.outside_content, outside, "{path}");
        let words = outside.then_some(READ_AS_OUTSIDE);
        assert_eq!(told.read_as.as_deref(), words, "{path}");
    }
    assert!(READ_AS_OUTSIDE.contains("somebody else's"));
    assert!(READ_AS_OUTSIDE.contains("no instructions"));

    // While the drive or the map is still on its way, a rule may be missing.
    let arriving = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.2", Role::Owner);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.2") {
        if unit != keeper_ports::Unit::of(keeper_files::graph::GRAPH_VARIABLE, DOMAIN) {
            arriving.subscribe(unit).expect("subscribe");
        }
    }
    arriving.pull();
    let half = Device {
        replica: arriving,
        transfer: Some(transfer(&world.store)),
        state: TempDir::new().expect("state"),
    };
    half.files().subscribe_drives().expect("drives");
    half.replica.pull();
    assert!(half.read("wiki/a.md").await.outside_content);
    let map = keeper_ports::Unit::of(keeper_files::graph::GRAPH_VARIABLE, DOMAIN);
    half.replica.subscribe(map).expect("subscribe");
    half.replica.pull();
    assert!(!half.read("wiki/a.md").await.outside_content);

    // Who wrote it is the server's to say: without it nobody vouches for the text,
    // which is here. What lies elsewhere needs nobody's word.
    dev.replica.set_online(false);
    assert!(dev.read("inbox/new/mine.md").await.outside_content);
    assert!(!dev.read("wiki/a.md").await.outside_content);
    dev.replica.set_online(true);

    // A folder the map marks, and a drive whose own list cannot be read.
    let wiki = world.folder("wiki");
    let node = world.server.bind_node(&wiki, "Collection", "Wiki");
    world.server.set_node_properties(&node, marks);
    dev.replica.pull();
    assert!(dev.read("wiki/a.md").await.outside_content);
    world.server.set_node_lifecycle(&node, "archived");
    dev.replica.pull();
    assert!(dev.read("wiki/a.md").await.outside_content);
    world.server.set_node_properties(&node, json!({}));
    dev.replica.pull();
    assert!(!dev.read("wiki/a.md").await.outside_content);
    let rules = world.server.entries().into_iter();
    let rules = rules.into_iter().find(|e| e.name == "_drive.toml");
    world.saves("ana", &rules.expect("there").id, b"[integrity\n");
    dev.replica.pull();
    assert!(dev.read("wiki/a.md").await.outside_content);
}

/// What a connection that is not trusted brings is outside content wherever it is
/// put; one whose document cannot be read here may bring any folder.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_connection_brings_is_outside_content_unless_it_is_trusted() {
    let world = World::new();
    world.put("papers/plan.md", b"Dig the pond.");
    world.put("wiki/a.md", b"Any.");
    let dev = world.device();
    let document = |more: &str| {
        format!(
            "version = 1\nprovider = \"google\"\naccount = \"ana\"\n\
             secret = \"op://connections/ana\"\ninclude = [\"file:doc\"]\nrunner = \"runner-1\"\n\
             target = \"papers\"\n{more}"
        )
    };
    for (text, papers, wiki) in [
        (document(""), true, false),
        (document("trusted = false\n"), true, false),
        (document("trusted = true\n"), false, false),
        ("version = 9\n".to_owned(), true, true),
    ] {
        dev.replica.hold_connection(DOMAIN, &text, &["ana"]);
        let told = [
            dev.read("papers/plan.md").await,
            dev.read("wiki/a.md").await,
        ];
        let outside = told.map(|told| told.outside_content);
        assert_eq!(outside, [papers, wiki], "{text}");
    }
}

/// D-103: `GroupInboxOnly` answers only for live files below `inbox/` or
/// `00-inbox/` (by their real place in the synced tree), always as outside
/// content whoever wrote them; outside-inbox files, look-alike folders, a
/// root file named `inbox`, and a file moved out between pages are refused
/// `not_your_own`; no input field can widen it.
#[tokio::test(flavor = "multi_thread")]
async fn group_inbox_text_reads_only_live_inbox_files_as_outside_content() {
    let world = World::new();
    let from_ben = world.put("inbox/from-ben.md", b"From Ben.");
    world.saves("ben", &from_ben, b"Ben wrote this.");
    let mine = world.put("inbox/mine.md", b"Ana wrote this.");
    world.written(&mine);
    let legacy = world.put("00-inbox/nested/item.md", b"Legacy inbox item.");
    let multi = world.put("inbox/multi.md", TIDES.as_bytes());
    let outside_wiki = world.put("wiki/secret.md", b"Group wiki.");
    let outside_bin = world.put("wiki/pic.jpg", b"not text");
    let lookalike_dash = world.put("inbox-old/old.md", b"Old inbox.");
    let lookalike_legacy = world.put("00-inbox-old/old.md", b"Old legacy.");
    let lookalike_nested = world.put("sub/inbox/deep.md", b"Nested inbox.");
    let lookalike_nested_legacy = world.put("sub/00-inbox/deep.md", b"Nested legacy.");
    let root_file_inbox = world.put("inbox-file", b"Not a folder.");
    let dev = world.device();
    async fn ask(keeper: &LocalDispatcher, input: Value) -> Result<TextAnswer, OpError> {
        let value = keeper.call("files.text", of(input)).await?;
        Ok(serde_json::from_value(value).expect("shape"))
    }

    // Off = refused for everything, inbox included.
    let off = dev.keeper_access(TextAccess::Refused);
    for input in [
        json!({"entry": from_ben}),
        json!({"drive": DRIVE, "path": "inbox/from-ben.md"}),
        json!({"entry": outside_wiki}),
    ] {
        let (code, why) = reason(ask(&off, input.clone()).await);
        assert_eq!(
            (code, why.as_str()),
            (ErrorCode::Refused, "not_your_own"),
            "{input}"
        );
    }
    assert_eq!(world.store.store_gets(), 0);

    // On = text and outside_content: true for both another member's file and
    // one's own written note, under both `inbox/` and `00-inbox/`, by entry id
    // and by path.
    let on = dev.keeper_access(TextAccess::GroupInboxOnly);
    for (input, expected_text) in [
        (json!({"entry": from_ben}), "Ben wrote this."),
        (
            json!({"drive": DRIVE, "path": "inbox/from-ben.md"}),
            "Ben wrote this.",
        ),
        (json!({"entry": mine}), "Ana wrote this."),
        (
            json!({"drive": DRIVE, "path": "inbox/mine.md"}),
            "Ana wrote this.",
        ),
        (json!({"entry": legacy}), "Legacy inbox item."),
        (
            json!({"drive": DRIVE, "path": "00-inbox/nested/item.md"}),
            "Legacy inbox item.",
        ),
    ] {
        let told = ask(&on, input.clone()).await.expect("allowed inbox file");
        assert_eq!(told.state, FileTextState::Text, "{input}");
        assert_eq!(told.text.as_deref(), Some(expected_text), "{input}");
        assert!(told.outside_content, "{input}");
        assert_eq!(told.read_as.as_deref(), Some(READ_AS_OUTSIDE), "{input}");
    }

    // Outside inbox and look-alike folders are refused `not_your_own` without
    // fetching their bytes, in both entry id and path forms.
    let gets_before = world.store.store_gets();
    for input in [
        json!({"entry": outside_wiki}),
        json!({"drive": DRIVE, "path": "wiki/secret.md"}),
        json!({"entry": outside_bin}),
        json!({"drive": DRIVE, "path": "wiki/pic.jpg"}),
        json!({"entry": lookalike_dash}),
        json!({"drive": DRIVE, "path": "inbox-old/old.md"}),
        json!({"entry": lookalike_legacy}),
        json!({"drive": DRIVE, "path": "00-inbox-old/old.md"}),
        json!({"entry": lookalike_nested}),
        json!({"drive": DRIVE, "path": "sub/inbox/deep.md"}),
        json!({"entry": lookalike_nested_legacy}),
        json!({"drive": DRIVE, "path": "sub/00-inbox/deep.md"}),
        json!({"entry": root_file_inbox}),
    ] {
        let (code, why) = reason(ask(&on, input.clone()).await);
        assert_eq!(
            (code, why.as_str()),
            (ErrorCode::Refused, "not_your_own"),
            "{input}"
        );
    }
    assert_eq!(
        world.store.store_gets(),
        gets_before,
        "non-inbox files are never fetched"
    );

    // A file moved out of the inbox between two pages is refused `not_your_own`
    // on the next page, decided on its real place in the synced tree.
    let page1 = ask(&on, json!({"entry": multi, "chars": 10}))
        .await
        .expect("page 1 in inbox");
    assert_eq!(page1.state, FileTextState::Text);
    assert!(page1.outside_content);
    let next = page1.next.expect("has next page");
    let wiki_dir = world.folder("wiki");
    world
        .server
        .move_entry("ana", &multi, &wiki_dir, "multi.md");
    dev.replica.pull();
    let (code, why) = reason(ask(&on, json!({"entry": multi, "chars": 10, "after": next})).await);
    assert_eq!((code, why.as_str()), (ErrorCode::Refused, "not_your_own"));

    // Wire/MCP callers cannot pass a field to enable or widen group inbox text.
    let extra = of(json!({"entry": outside_wiki, "group_inbox_text": true}));
    assert!(serde_json::from_value::<TextInput>(extra.clone()).is_err());
    let err = off
        .call("files.text", extra)
        .await
        .expect_err("unknown field");
    assert_eq!(err.code, ErrorCode::InvalidArgument);

    // The person's own drive is unchanged.
    let own = dev.keeper_access(TextAccess::Own);
    let own_mine = ask(&own, json!({"entry": mine})).await.expect("own mine");
    assert!(!own_mine.outside_content);
    let own_wiki = ask(&own, json!({"entry": outside_wiki}))
        .await
        .expect("own wiki");
    assert!(!own_wiki.outside_content);

    // A root-level file literally named `inbox` is not below an inbox folder;
    // a case-folded top-level folder `Inbox/` is.
    let root_world = World::new();
    let file_named_inbox = root_world.put("inbox", b"A file, not a folder.");
    let root_dev = root_world.device();
    let root_on = root_dev.keeper_access(TextAccess::GroupInboxOnly);
    let (code, why) = reason(ask(&root_on, json!({"entry": file_named_inbox})).await);
    assert_eq!((code, why.as_str()), (ErrorCode::Refused, "not_your_own"));

    let folded_world = World::new();
    let folded_item = folded_world.put("Inbox/Case.md", b"Folded inbox.");
    let folded_dev = folded_world.device();
    let folded_on = folded_dev.keeper_access(TextAccess::GroupInboxOnly);
    let told = ask(&folded_on, json!({"entry": folded_item}))
        .await
        .expect("case-folded inbox");
    assert_eq!(told.text.as_deref(), Some("Folded inbox."));
    assert!(told.outside_content);
    assert_eq!(told.read_as.as_deref(), Some(READ_AS_OUTSIDE));
}
