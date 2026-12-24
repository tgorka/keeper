//! D-98: the text of a file for a caller that cannot open keeper's cache, over the
//! stand-in server: in pages, never an empty text for one that is not there, only
//! in the person's own drive, and with whose text it is.
#![cfg(feature = "module")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::module::{answer, FilesBinding, FilesModule};
use keeper_files::{Files, Layout};
use keeper_files_api::catalogue::{FileTextState, TextAnswer, READ_AS_OUTSIDE};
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
