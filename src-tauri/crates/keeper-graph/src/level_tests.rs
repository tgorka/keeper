//! `graph.level` over a real on-disk replica, through the real dispatcher.
//! The fixture is fictional: a drive `tgdrive` bound to its root folder, a
//! module `Wiki` in it, a topic `Harbours` with an overview and one, `Boats`,
//! without, and rows of another domain, `quayside`, in the same replica.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use keeper_graph_api::live::{Live, LivePart, LiveReads, LiveSaid};
use keeper_graph_api::{
    EntryText, EntryTexts, GraphLevelState, GraphLevelVm, GraphNodeTextVm, GraphRiverFrameVm,
    GraphViewNodeVm,
};
use keeper_ports::{LinkState, Replica, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

use crate::journey_tests::Recording;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::protocol::file_ref;
use crate::protocol::generated::{members_digest, GENERATOR, GENERATOR_NAME, SOURCE_NAME, SUMMARY};
use crate::protocol::okf::SOURCE_KIND;
use crate::river_tests::{edge, id, open, target, unknown, upsert, DB, SERVER};

const OTHER: &str = "quayside";

const ROOT: u32 = 1;
const DRIVE: u32 = 2;
const WIKI: u32 = 3;
const HARBOURS: u32 = 4;
const BOATS: u32 = 5;
const DEEP: u32 = 6;
const ASKED: u32 = 7;
const MARKED: u32 = 8;
const BELOW_MARKED: u32 = 9;
const PIER: u32 = 10;
const LIGHT: u32 = 11;
const TIDES: u32 = 12;
const SHORT: u32 = 20;
const LONG: u32 = 21;
const PHOTO: u32 = 22;
const SOUND: u32 = 23;
const GONE: u32 = 24;
const LINK: u32 = 25;
const PERSON: u32 = 26;
const NOTED: u32 = 27;
const FOREIGN: u32 = 28;
const LOST: u32 = 29;
const SUM_LONG: u32 = 30;
const BORROWED: u32 = 31;
/// A drawing whose text is longer than any short page can be.
const DRAWING: u32 = 32;
const THEIRS: u32 = 90;

/// The entry of node `n`'s file.
fn file(n: u32) -> String {
    id(5_000 + n)
}
/// The entry of the folder collection `n` stands for.
fn folder(n: u32) -> String {
    id(4_000 + n)
}
/// The content that is node `n`'s summary.
fn summary(n: u32) -> u32 {
    7_000 + n
}

fn node(graph: &str, n: u32, kind: &str, about: Option<&str>, props: Value) -> RowOp {
    let source = props.get(SUMMARY).map(|_| id(summary(n)));
    upsert(
        "kg_nodes",
        json!({
            "graph": graph, "author_actor": "server", "author_client": "server",
            "id": id(n), "kind": kind, "title": format!("Node {n}"), "description": about,
            "description_source_id": source, "properties": props.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

fn content(graph: &str, n: u32, owner: u32, text: &str, by: Option<&str>) -> RowOp {
    upsert(
        "kg_contents",
        json!({
            "graph": graph, "author_actor": "server", "author_client": "server",
            "id": id(n), "owner_node_id": id(owner), "revision": "1",
            "body": json!({"inline_text": text}).to_string(), "generated_by": by,
            "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

fn entry(domain: &str, entry: &str, parent: &str, size: Option<u64>, media: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": entry, "domain": domain, "drive_key": format!("{domain}/{domain}"),
            "parent_id": parent, "name": entry, "name_fold": entry,
            "kind": if size.is_some() { "file" } else { "dir" },
            "content_id": size.map(|_| "sha256:0"), "size": size,
            "media_type": size.map(|_| media), "mtime_ms": 1, "mode": "normal",
            "revision": "3", "lifecycle": "live", "created_event_id": "e",
            "updated_event_id": "e", "updated_seq": "1", "author_actor": "a",
            "author_client": "c",
        }),
    )
}

fn directory(entry: &str) -> Value {
    json!({ file_ref::DIRECTORY: file_ref::text(DB, entry) })
}

fn locator(kind: &str, text: &str) -> Value {
    json!({"$locator": {"kind": kind, "management": "managed", "locator": text,
                        "selector": null, "version": null, "format": null}})
}

/// With a summary of its own; `made_from` is the document and revision a
/// describe made it from, and with none a person wrote it.
fn summed(n: u32, mut props: Value, made_from: Option<(&str, &str)>) -> Value {
    let (content, revision) = (id(summary(n)), "1");
    props[SUMMARY] =
        json!({"$ref": {"entity_type": "content", "id": content, "revision": revision}});
    if let Some((entry, revision)) = made_from {
        props[GENERATOR_NAME] = json!(GENERATOR);
        props[SOURCE_NAME] = json!({"entry_id": entry, "revision": revision});
    }
    props
}

fn harbour() -> Vec<RowOp> {
    let drive = id(4_000);
    let file_of = |n: u32| locator("internal", &file_ref::text(DB, &file(n)));
    let none = || json!({});
    let mut rows = vec![
        node(
            DB,
            ROOT,
            "Collection",
            Some("All there is."),
            summed(ROOT, json!({"okf:profile_version": 2}), None),
        ),
        content(DB, summary(ROOT), ROOT, "A stored text of the root.", None),
        node(DB, DRIVE, "Collection", None, directory(&drive)),
        entry(DB, &drive, &drive, None, ""),
        node(
            DB,
            WIKI,
            "Collection",
            Some("What we know."),
            summed(WIKI, none(), None),
        ),
        content(DB, summary(WIKI), WIKI, "A stored text of a module.", None),
        node(
            DB,
            HARBOURS,
            "Collection",
            Some("Where ships rest."),
            summed(HARBOURS, directory(&folder(HARBOURS)), None),
        ),
        content(DB, summary(HARBOURS), HARBOURS, "Harbours, in short.", None),
        node(
            DB,
            BOATS,
            "Collection",
            Some("  "),
            directory(&folder(BOATS)),
        ),
        node(DB, DEEP, "Collection", None, directory(&folder(DEEP))),
        // Folders of the drive, none of them its root.
        entry(DB, &folder(HARBOURS), &drive, None, ""),
        entry(DB, &folder(BOATS), &drive, None, ""),
        entry(DB, &folder(DEEP), &folder(BOATS), None, ""),
        node(DB, ASKED, "Collection", None, summed(ASKED, none(), None)),
        content(DB, summary(ASKED), ASKED, "Asked for by a person.", None),
        node(
            DB,
            MARKED,
            "Collection",
            None,
            json!({"keeper:module": "photos"}),
        ),
        node(DB, BELOW_MARKED, "Collection", None, none()),
        // Three members of Harbours: generated and current, stale, unknowable.
        node(
            DB,
            PIER,
            "Resource",
            Some("The pier."),
            summed(PIER, none(), Some((&file(SHORT), "3"))),
        ),
        node(
            DB,
            LIGHT,
            "Resource",
            Some("The light."),
            summed(LIGHT, none(), Some((&file(SHORT), "2"))),
        ),
        node(
            DB,
            TIDES,
            "Resource",
            Some("The tides."),
            summed(TIDES, none(), Some((&file(THEIRS), "3"))),
        ),
        node(
            DB,
            SHORT,
            "Resource",
            None,
            summed(SHORT, file_of(SHORT), None),
        ),
        content(
            DB,
            summary(SHORT),
            SHORT,
            "Not read for a short page.",
            None,
        ),
        node(DB, LONG, "Resource", None, file_of(LONG)),
        node(DB, PHOTO, "Resource", None, file_of(PHOTO)),
        node(DB, SOUND, "Resource", None, file_of(SOUND)),
        node(DB, DRAWING, "Resource", None, file_of(DRAWING)),
        node(DB, GONE, "Resource", None, file_of(GONE)),
        node(DB, LOST, "Resource", None, file_of(LOST)),
        node(
            DB,
            SUM_LONG,
            "Resource",
            None,
            summed(SUM_LONG, file_of(SUM_LONG), Some((&file(SUM_LONG), "2"))),
        ),
        node(
            DB,
            LINK,
            "Resource",
            None,
            locator("https", "https://harbour.example/tides"),
        ),
        node(DB, PERSON, "Concept", None, summed(PERSON, none(), None)),
        content(DB, summary(PERSON), PERSON, "   ", None),
        // Notes: two of a person, one a describe made and left behind.
        node(DB, NOTED, "Concept", None, summed(NOTED, none(), None)),
        content(DB, summary(NOTED), NOTED, "Its summary, no note.", None),
        content(DB, 8_001, NOTED, "First note.", None),
        content(DB, 8_002, NOTED, "Out of use.", Some(GENERATOR)),
        content(DB, 8_003, NOTED, "Second note.", None),
        // It names a file of the other domain, and a summary another node owns.
        node(
            DB,
            FOREIGN,
            "Resource",
            None,
            locator("internal", &file_ref::text(OTHER, &file(THEIRS))),
        ),
        node(
            DB,
            BORROWED,
            "Collection",
            None,
            json!({SUMMARY: {"$ref": {"entity_type": "content",
                                      "id": id(summary(HARBOURS)), "revision": "1"}}}),
        ),
        node(OTHER, THEIRS, "Collection", Some("Secret quay."), none()),
        content(OTHER, 8_090, THEIRS, "Secret note.", None),
        entry(OTHER, &file(THEIRS), &drive, Some(10), "text/plain"),
        entry(DB, &file(SHORT), &drive, Some(4_100), "text/markdown"),
        entry(DB, &file(LONG), &drive, Some(9_000), "text/markdown"),
        entry(DB, &file(SUM_LONG), &drive, Some(50_000), "text/markdown"),
        entry(DB, &file(PHOTO), &drive, Some(9_000_000), "image/jpeg"),
        entry(DB, &file(SOUND), &drive, Some(300), "audio/mpeg"),
        entry(DB, &file(DRAWING), &drive, Some(18_000), "image/svg+xml"),
        entry(DB, &file(GONE), &drive, Some(12), "text/plain"),
    ];
    let holds = [
        (ROOT, DRIVE),
        (DRIVE, WIKI),
        (WIKI, HARBOURS),
        (WIKI, BOATS),
        (WIKI, BORROWED),
        (BOATS, DEEP),
        (BOATS, ASKED),
        (BOATS, MARKED),
        (MARKED, BELOW_MARKED),
        (HARBOURS, PIER),
        (HARBOURS, LIGHT),
        (HARBOURS, TIDES),
    ];
    for (n, (from, to)) in (100_000..).zip(holds) {
        let key = json!({"order_key": format!("a{:02}", n % 100)});
        rows.push(edge(n, "contains", from, to, key));
    }
    // An edge that leads out of the domain.
    rows.push(edge(200_000, "contains", BOATS, THEIRS, json!({})));
    rows
}

/// The files there are, and which were read.
#[derive(Default)]
struct Shelf {
    texts: HashMap<String, EntryText>,
    read: Mutex<Vec<String>>,
}

impl EntryTexts for Shelf {
    fn text(&self, server: &str, domain: &str, entry: &str, most: u64) -> EntryText {
        assert_eq!((server, domain), (SERVER, DB));
        self.read.lock().expect("read").push(entry.to_owned());
        match self.texts.get(entry) {
            Some(EntryText::Text(text)) if text.len() as u64 > most => EntryText::TooLarge,
            Some(text) => text.clone(),
            None => EntryText::Unreadable("offline: not cached".to_owned()),
        }
    }
}

struct World {
    _dir: TempDir,
    replica: Arc<SyncularReplica>,
    shelf: Arc<Shelf>,
    d: LocalDispatcher,
}

fn world() -> World {
    let text = |n: usize| EntryText::Text("ż".repeat(n));
    let shelf = Arc::new(Shelf {
        texts: HashMap::from([
            (file(SHORT), text(4_000)),
            (file(LONG), text(4_001)),
            (file(DRAWING), text(9_000)),
            (file(PHOTO), EntryText::TooLarge),
            (file(SOUND), EntryText::NotText),
        ]),
        read: Mutex::default(),
    });
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    replica.mutate(harbour()).expect("seeded");
    let texts = Arc::clone(&shelf) as Arc<dyn EntryTexts>;
    let d = dispatcher(&replica, Some(texts), None);
    World {
        _dir: dir,
        replica,
        shelf,
        d,
    }
}

fn dispatcher(
    replica: &Arc<impl Replica + 'static>,
    texts: Option<Arc<dyn EntryTexts>>,
    live: Option<Live>,
) -> LocalDispatcher {
    let mut module = GraphModule::composed(
        GraphConfig {
            state: std::env::temp_dir(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
            source: Ok(Source {
                database: DB.to_owned(),
                replica: Arc::clone(replica) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
        None,
        None,
        texts,
    );
    if let Some(live) = live {
        module = module.telling(live);
    }
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, dispatcher) =
        keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    dispatcher
}

async fn ask(d: &LocalDispatcher, mut input: Value) -> Result<GraphLevelVm, OpError> {
    input["target"] = target();
    let answer = d.call("graph.level", input).await?;
    let answer: GraphLevelVm = serde_json::from_value(answer).expect("the answer's shape");
    // Whatever is asked, nothing of the other domain is in it, and every
    // state but `current` says why.
    let told = serde_json::to_string(&answer).expect("json");
    for secret in ["Secret", OTHER, &id(THEIRS), &file(THEIRS)] {
        assert!(!told.contains(secret), "{secret} in {told}");
    }
    if answer.state != GraphLevelState::Current {
        assert!(answer.note.is_some(), "{told}");
    }
    Ok(answer)
}

impl World {
    async fn at(&self, node: u32, level: u32) -> GraphLevelVm {
        let input = json!({"node": id(node), "level": level});
        ask(&self.d, input).await.expect("an answer")
    }

    async fn refused(&self, input: Value) -> OpError {
        ask(&self.d, input).await.expect_err("refused")
    }
}

type State = GraphLevelState;

fn shown(answer: &GraphLevelVm) -> (State, Option<&str>, bool) {
    (answer.state, answer.text.as_deref(), answer.generated)
}

/// E02-REQ-10, E02-REQ-11: level 0 is the description, and says whether a
/// model wrote it and whether it still holds; no file is opened for it.
#[tokio::test]
async fn level_0_is_the_sentence_and_how_it_stands() {
    let w = world();
    let cases = [
        (HARBOURS, State::Current, Some("Where ships rest."), false),
        (BOATS, State::Missing, None, false),
        (SHORT, State::Missing, None, false),
    ];
    for (node, state, text, generated) in cases {
        assert_eq!(shown(&w.at(node, 0).await), (state, text, generated));
    }
    // A description is generated only while the node owns the summary it
    // names: without that content a person wrote it, as far as is known.
    assert_eq!(
        shown(&w.at(PIER, 0).await),
        (State::Current, Some("The pier."), false)
    );
    for n in [PIER, LIGHT, TIDES] {
        let made = content(DB, summary(n), n, "More of it.", Some(GENERATOR));
        w.replica.mutate(vec![made]).expect("written");
    }
    let pier = w.at(PIER, 0).await;
    assert_eq!(shown(&pier), (State::Current, Some("The pier."), true));
    assert_eq!(pier.note, None);
    assert_eq!(
        shown(&w.at(LIGHT, 0).await),
        (State::Stale, Some("The light."), true)
    );
    // It was made from what another domain holds: not known here.
    assert_eq!(
        shown(&w.at(TIDES, 0).await),
        (State::Unchecked, Some("The tides."), true)
    );
    // The members say the same of themselves.
    let states: Vec<_> = w.at(HARBOURS, 0).await.members;
    let states: Vec<_> = states.iter().map(|m| (m.state, m.generated)).collect();
    assert_eq!(
        states,
        [
            (State::Current, true),
            (State::Stale, true),
            (State::Unchecked, true)
        ]
    );
    assert_eq!(w.shelf.read.lock().expect("read").len(), 0, "none opened");
}

/// E02-REQ-04: a folder's overview, and its members beside it; a member added
/// is in the next answer with nothing written to the folder.
#[tokio::test]
async fn level_1_of_a_directory_is_its_overview_and_its_members_stand_beside_it() {
    let w = world();
    let before = w.at(HARBOURS, 1).await;
    let overview = (State::Current, Some("Harbours, in short."), false);
    assert_eq!(shown(&before), overview);
    let titles: Vec<&str> = before.members.iter().map(|m| m.title.as_str()).collect();
    assert_eq!(titles, ["Node 10", "Node 11", "Node 12"]);
    assert_eq!(before.members[0].text.as_deref(), Some("The pier."));
    assert_eq!((before.count, before.next), (3, None));

    let added = vec![
        node(DB, 40, "Resource", None, json!({})),
        edge(300_000, "contains", HARBOURS, 40, json!({"order_key": "z"})),
    ];
    w.replica.mutate(added).expect("added");
    let after = w.at(HARBOURS, 1).await;
    assert_eq!(shown(&after), overview);
    assert_eq!(after.count, 4);
    let last = after.members.last().expect("a member");
    assert_eq!(
        (last.title.as_str(), last.state),
        ("Node 40", State::Missing)
    );
}

/// E02-REQ-11, E02-REQ-18: where an overview belongs its absence is said; a
/// module and a deep folder are told by their members, whatever is stored on
/// a module.
#[tokio::test]
async fn level_1_without_an_overview_says_which_kind_of_absence_it_is() {
    let w = world();
    for module in [ROOT, DRIVE, WIKI, MARKED] {
        let answer = w.at(module, 1).await;
        assert_eq!(shown(&answer), (State::Members, None, false), "{module}");
        assert!(!answer.members.is_empty(), "{module}");
    }
    let root = ask(&w.d, json!({"level": 1})).await.expect("the root");
    assert_eq!(root.node.id, id(ROOT));
    let boats = w.at(BOATS, 1).await;
    assert_eq!(shown(&boats), (State::Missing, None, false));
    // The edge that leaves the domain leads nowhere.
    assert_eq!((boats.count, boats.members.len()), (3, 3));
    // Below a marked module, wherever that is, an overview belongs too.
    for directory in [BELOW_MARKED, BORROWED] {
        let answer = w.at(directory, 1).await;
        assert_eq!(shown(&answer), (State::Missing, None, false));
    }
    assert_eq!(shown(&w.at(DEEP, 1).await), (State::Members, None, false));
    let asked = w.at(ASKED, 1).await;
    let text = Some("Asked for by a person.");
    assert_eq!(shown(&asked), (State::Current, text, false));
}

/// E02-REQ-17: a page of at most 4,000 characters is its own overview, by
/// characters and not bytes, though a summary is stored.
#[tokio::test]
async fn level_1_of_a_short_page_is_its_text() {
    let w = world();
    let whole = "ż".repeat(4_000);
    let short = w.at(SHORT, 1).await;
    assert_eq!(shown(&short), (State::Current, Some(whole.as_str()), false));
    assert_eq!(short.next, None, "never cut");
    assert_eq!(shown(&w.at(LONG, 1).await), (State::Missing, None, false));
    let gone = w.at(GONE, 1).await;
    assert_eq!(shown(&gone), (State::Unreadable, None, false));
    let note = "Its text could not be read here now: offline: not cached.";
    assert_eq!(gone.note.as_deref(), Some(note));
    assert_eq!(shown(&w.at(LOST, 1).await).0, State::Unreadable);
    // Too large to be short: its summary, stale, and no file opened.
    w.shelf.read.lock().expect("read").clear();
    let made = content(
        DB,
        summary(SUM_LONG),
        SUM_LONG,
        "A long one.",
        Some(GENERATOR),
    );
    w.replica.mutate(vec![made]).expect("written");
    let long = w.at(SUM_LONG, 1).await;
    assert_eq!(shown(&long), (State::Stale, Some("A long one."), true));
    assert_eq!(shown(&w.at(PHOTO, 1).await).0, State::None);
    assert_eq!(shown(&w.at(DRAWING, 1).await).0, State::Missing);
    assert_eq!(w.shelf.read.lock().expect("read").len(), 0);
    assert_eq!(shown(&w.at(SOUND, 1).await).0, State::Missing);
    for node in [LINK, PERSON, FOREIGN] {
        assert_eq!(shown(&w.at(node, 1).await), (State::None, None, false));
    }
}

/// E02-REQ-10: level 2 of a file is its text, a page at a time, also where it
/// has more bytes than level 1 ever reads.
#[tokio::test]
async fn level_2_of_a_file_is_its_text_until_the_end() {
    let w = world();
    for (node, length, expected) in [(LONG, 4_001, 3), (DRAWING, 9_000, 6)] {
        let (mut whole, mut after, mut pages) = (String::new(), Value::Null, 0);
        loop {
            let input = json!({"node": id(node), "level": 2, "chars": 1_500, "after": after});
            let page = ask(&w.d, input).await.expect("a page");
            assert_eq!(page.state, State::Current);
            whole.push_str(page.text.as_deref().expect("text"));
            pages += 1;
            match page.next {
                Some(next) => after = json!(next),
                None => break,
            }
        }
        assert_eq!((whole, pages), ("ż".repeat(length), expected));
    }
    for (node, state) in [
        (PHOTO, State::None),
        (SOUND, State::None),
        (GONE, State::Unreadable),
        (LOST, State::Unreadable),
    ] {
        let answer = w.at(node, 2).await;
        assert_eq!(shown(&answer), (state, None, false), "{node}");
        let names_get = answer.note.expect("a note").contains("files.get");
        assert_eq!(names_get, state == State::None, "{node}");
    }
}

/// E02-REQ-10: with no file, level 2 is what a person wrote on the node.
#[tokio::test]
async fn level_2_without_a_file_is_the_notes_on_the_node() {
    let w = world();
    let noted = w.at(NOTED, 2).await;
    let notes = Some("First note.\n\nSecond note.");
    assert_eq!(shown(&noted), (State::Current, notes, false));
    let harbours = w.at(HARBOURS, 2).await;
    assert_eq!(shown(&harbours), (State::Members, None, false));
    assert_eq!(harbours.members.len(), 3);
    for node in [PERSON, LINK, FOREIGN] {
        assert_eq!(shown(&w.at(node, 2).await), (State::None, None, false));
    }
    assert_eq!(w.shelf.read.lock().expect("read").len(), 0, "none followed");
}

/// The text first, then the members: no page repeats the text, none is cut
/// short, and `limit` 0 asks for no members.
#[tokio::test]
async fn one_cursor_pages_the_text_and_then_the_members() {
    let w = world();
    let page = |after: Value, limit: u32| {
        let input = json!({"node": id(HARBOURS), "level": 1, "chars": 12, "limit": limit,
                           "after": after});
        ask(&w.d, input)
    };
    let first = page(Value::Null, 2).await.expect("first");
    assert_eq!(first.text.as_deref(), Some("Harbours, in"));
    assert_eq!((first.members.len(), first.count), (0, 3));
    assert_eq!(first.next.as_deref(), Some("text:12"));
    let second = page(json!("text:12"), 2).await.expect("second");
    assert_eq!(second.text.as_deref(), Some(" short."));
    assert_eq!(second.members.len(), 2);
    assert_eq!(second.next.as_deref(), Some("members:2"));
    let third = page(json!("members:2"), 2).await.expect("third");
    assert_eq!((third.text, third.state), (None, State::Current));
    assert!(third.note.is_some(), "says where the text is");
    assert_eq!((third.members.len(), third.next), (1, None));
    let none = page(json!("text:12"), 0).await.expect("no members");
    assert_eq!((none.members.len(), none.count, none.next), (0, 3, None));
}

/// A text that goes between two of its pages: the next one says how the level
/// stands now, with the first members, and refuses no cursor it gave.
#[tokio::test]
async fn a_text_gone_between_two_pages_is_said_to_be_gone() {
    let w = world();
    let input = json!({"node": id(LONG), "level": 2, "chars": 1_500});
    let first = ask(&w.d, input.clone()).await.expect("first");
    let RowOp::Upsert { mut values, .. } =
        entry(DB, &file(LONG), &id(4_000), Some(9_000), "text/markdown")
    else {
        panic!("an upsert");
    };
    values.insert("lifecycle".to_owned(), json!("deleted"));
    let gone = upsert("files_entries", Value::Object(values));
    w.replica.mutate(vec![gone]).expect("deleted");
    let mut input = input;
    input["after"] = json!(first.next.expect("a cursor"));
    let second = ask(&w.d, input).await.expect("no refusal");
    assert_eq!(shown(&second), (State::Unreadable, None, false));
    assert_eq!(second.next, None);

    let input = json!({"node": id(HARBOURS), "level": 1, "chars": 12, "limit": 2});
    let first = ask(&w.d, input.clone()).await.expect("first");
    let bare = node(DB, HARBOURS, "Collection", None, json!({}));
    w.replica.mutate(vec![bare]).expect("summary let go");
    let mut input = input;
    input["after"] = json!(first.next.expect("a cursor"));
    let second = ask(&w.d, input).await.expect("no refusal");
    assert_eq!(shown(&second), (State::Missing, None, false));
    assert_eq!((second.members.len(), second.count), (2, 3));
    assert_eq!(second.next.as_deref(), Some("members:2"));
}

/// Input out of its bounds is refused by the member's name.
#[tokio::test]
async fn an_input_out_of_bounds_is_refused_by_name() {
    let w = world();
    for (member, value) in [
        ("level", json!(3)),
        ("limit", json!(51)),
        ("chars", json!(0)),
        ("chars", json!(32_001)),
        ("after", json!("7")),
        ("after", json!("text:")),
        ("after", json!("text:+1")),
        ("after", json!("files:1")),
        // Past the end of the text.
        ("after", json!("text:19")),
    ] {
        let mut input = json!({"node": id(HARBOURS), "level": 1});
        input[member] = value.clone();
        let error = w.refused(input).await;
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{member} {value}");
        assert_eq!(error.reason, format!("/{member}"), "{value}");
    }
}

/// INV-1: a node of another domain is one that does not exist.
#[tokio::test]
async fn a_node_of_another_domain_is_an_unknown_one() {
    let w = world();
    for level in 0..3 {
        for node in [id(THEIRS), id(999)] {
            let error = w.refused(json!({"node": node, "level": level})).await;
            assert_eq!(error, unknown());
        }
    }
}

/// A program that opens no files says so of a file, and answers the rest.
#[tokio::test]
async fn without_a_reader_a_file_is_unreadable() {
    let w = world();
    let d = dispatcher(&w.replica, None, None);
    for (node, state) in [(SHORT, State::Unreadable), (HARBOURS, State::Current)] {
        let input = json!({"node": id(node), "level": 1});
        assert_eq!(ask(&d, input).await.expect("an answer").state, state);
    }
}

// ── What the map shows of the levels (D-72) ─────────────────────────────

/// A text as the map is given it: whether it is out of date, whether a model
/// wrote it, and whether from a conversation.
type Told<'a> = (&'a str, Option<bool>, bool, bool);

fn told(text: &Option<GraphNodeTextVm>) -> Option<Told<'_>> {
    let said = text.as_ref()?;
    let whose = (said.generated, said.conversation);
    Some((&said.text, said.stale, whose.0, whose.1))
}

impl World {
    async fn frame(&self, focus: u32) -> GraphRiverFrameVm {
        let input = json!({"target": target(), "focus": id(focus)});
        let answer = self.d.call("graph.river", input).await.expect("a frame");
        let text = answer.to_string();
        // Another domain's texts, and the summary of a node that is not its.
        for secret in ["Secret", OTHER] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        serde_json::from_value(answer).expect("a frame's shape")
    }

    /// The sentence and the overview on `node`'s stone, seen from `focus`.
    async fn stone(&self, focus: u32, node: u32) -> [Option<GraphNodeTextVm>; 2] {
        let mut stones = self.frame(focus).await.stones;
        stones.retain(|stone| stone.node.id == id(node));
        let stone = stones.pop().expect("a stone");
        [stone.sentence, stone.overview]
    }

    async fn viewed(&self, node: u32) -> GraphViewNodeVm {
        let input = json!({"target": target(), "node": id(node)});
        let answer = self.d.call("graph.view_node", input).await.expect("a node");
        serde_json::from_value(answer).expect("a node's shape")
    }
}

/// E02-REQ-12: every stone of a frame has its sentence, the current one its
/// overview too; what has no text has none, and no file is opened for them.
#[tokio::test]
async fn a_frame_says_what_each_stone_is_and_what_is_in_the_opened_one() {
    let w = world();
    let rest = ("Where ships rest.", Some(false), false, false);
    let short = ("Harbours, in short.", Some(false), false, false);
    let know = ("What we know.", Some(false), false, false);

    // On the bank of what holds it: its sentence alone.
    let [sentence, overview] = w.stone(WIKI, HARBOURS).await;
    assert_eq!((told(&sentence), told(&overview)), (Some(rest), None));
    // Opened: its overview too. What holds it still says what it is.
    let [sentence, overview] = w.stone(HARBOURS, HARBOURS).await;
    assert_eq!(
        (told(&sentence), told(&overview)),
        (Some(rest), Some(short))
    );
    let [sentence, overview] = w.stone(HARBOURS, WIKI).await;
    assert_eq!((told(&sentence), told(&overview)), (Some(know), None));

    // A blank description is none, and an overview nobody wrote is not said.
    for focus in [WIKI, BOATS] {
        assert_eq!(w.stone(focus, BOATS).await, [None, None]);
    }
    // Its reference names another folder's summary: that is none of its own.
    assert_eq!(w.stone(BORROWED, BORROWED).await, [None, None]);
    // One a person asked for, on a folder too deep to be given one.
    let [_, overview] = w.stone(ASKED, ASKED).await;
    let asked = ("Asked for by a person.", Some(false), false, false);
    assert_eq!(told(&overview), Some(asked));
    assert_eq!(w.shelf.read.lock().expect("read").len(), 0, "none opened");
}

/// AD-4: a module is told by its members, whose sentences stand on its bank,
/// whatever is stored on it.
#[tokio::test]
async fn an_opened_module_has_its_sentence_and_no_overview() {
    let w = world();
    for (module, says) in [(ROOT, Some("All there is.")), (WIKI, Some("What we know."))] {
        let [sentence, overview] = w.stone(module, module).await;
        assert_eq!(sentence.map(|said| said.text).as_deref(), says);
        assert_eq!(overview, None, "{module}");
    }
    assert_eq!(w.stone(MARKED, MARKED).await, [None, None]);
}

/// INV-3: a text a model wrote says so, with how it stands, and with a
/// conversation it was made from; a person's text next to them says nothing.
#[tokio::test]
async fn a_text_a_model_wrote_is_marked_on_the_stone_and_in_the_inspector() {
    let w = world();
    let cases = [
        (file(SHORT), "3", Some(false), false),
        (file(SHORT), "2", Some(true), false),
        (file(THEIRS), "3", None, false),
        (file(SHORT), "3", Some(false), true),
    ];
    for (entry, revision, stale, conversation) in cases {
        let mut made = summed(BOATS, directory(&folder(BOATS)), Some((&entry, revision)));
        if conversation {
            made[SOURCE_KIND] = json!("conversation");
        }
        w.replica
            .mutate(vec![
                node(DB, BOATS, "Collection", Some("What floats."), made),
                content(
                    DB,
                    summary(BOATS),
                    BOATS,
                    "Boats, in short.",
                    Some(GENERATOR),
                ),
            ])
            .expect("written");
        let [sentence, overview] = w.stone(BOATS, BOATS).await;
        let floats = ("What floats.", stale, true, conversation);
        assert_eq!(told(&sentence), Some(floats));
        let short = ("Boats, in short.", stale, true, conversation);
        assert_eq!(told(&overview), Some(short));
        let [sentence, _] = w.stone(WIKI, BOATS).await;
        assert_eq!(told(&sentence), Some(floats), "from its bank");
        let viewed = w.viewed(BOATS).await;
        assert_eq!(told(&viewed.sentence), Some(floats));
        assert_eq!(viewed.description.as_deref(), Some("What floats."));
    }
    // Rewritten by a person: the content moved on, and the mark says nothing.
    let mut rewritten = content(DB, summary(BOATS), BOATS, "My own words.", Some(GENERATOR));
    if let RowOp::Upsert { values, .. } = &mut rewritten {
        values.insert("revision".into(), json!("2"));
    }
    w.replica.mutate(vec![rewritten]).expect("rewritten");
    let [_, overview] = w.stone(BOATS, BOATS).await;
    let own = ("My own words.", Some(false), false, false);
    assert_eq!(told(&overview), Some(own));
    let person = w.viewed(HARBOURS).await.sentence;
    let rest = ("Where ships rest.", Some(false), false, false);
    assert_eq!(told(&person), Some(rest));
    assert_eq!(w.viewed(DEEP).await.sentence, None);
}

/// INV-3: an archived node's description is shown by the inspector, so it says
/// there too that a model wrote it.
#[tokio::test]
async fn an_archived_nodes_description_keeps_its_mark() {
    let w = world();
    let made = summed(PIER, json!({}), Some((&file(SHORT), "3")));
    let mut pier = node(DB, PIER, "Resource", Some("The pier."), made);
    if let RowOp::Upsert { values, .. } = &mut pier {
        values.insert("lifecycle".into(), json!("archived"));
    }
    let text = content(DB, summary(PIER), PIER, "More of it.", Some(GENERATOR));
    w.replica.mutate(vec![pier, text]).expect("archived");
    let viewed = w.viewed(PIER).await;
    assert_eq!(viewed.lifecycle, "archived");
    let says = ("The pier.", Some(false), true, false);
    assert_eq!(told(&viewed.sentence), Some(says));
}

// ── A folder told by what its members say (D-84) ──────────────────────────

const ROPE: u32 = 60;
const SAIL: u32 = 61;

/// `row` with `value` in `column`.
fn with(mut row: RowOp, column: &str, value: Value) -> RowOp {
    if let RowOp::Upsert { values, .. } = &mut row {
        values.insert(column.to_owned(), value);
    }
    row
}

/// [`world`] on a device that has pulled the whole graph.
fn whole_world() -> World {
    let mut w = world();
    let mut replica = Recording::new(Arc::clone(&w.replica), LinkState::Connected);
    replica.graphs = vec![DB.to_owned()];
    let texts = Arc::clone(&w.shelf) as Arc<dyn EntryTexts>;
    w.d = dispatcher(&Arc::new(replica), Some(texts), None);
    w
}

/// What `members` say, as a describe records it.
fn said_by(members: &[(u32, &str)]) -> String {
    let ids: Vec<(String, &str)> = members.iter().map(|(n, text)| (id(*n), *text)).collect();
    members_digest(ids.iter().map(|(id, text)| (id.as_str(), *text)))
}

/// Folder [`DEEP`] as a describe leaves it: a sentence made from `source`, and
/// no overview, so that its summary's text is empty.
fn told_by(source: Value) -> Vec<RowOp> {
    let mut props = summed(DEEP, directory(&folder(DEEP)), Some(("", "")));
    props[SOURCE_NAME] = source;
    vec![
        node(DB, DEEP, "Collection", Some("What drives a boat."), props),
        content(DB, summary(DEEP), DEEP, "", Some(GENERATOR)),
    ]
}

/// Member `n`, saying `about`, at `revision`.
fn member(n: u32, about: Option<&str>, revision: &str) -> RowOp {
    let row = node(DB, n, "Resource", about, json!({}));
    with(row, "revision", json!(revision))
}

/// [`DEEP`] holding [`ROPE`] and [`SAIL`], described from the two.
fn rigged() -> Vec<RowOp> {
    let members = said_by(&[(SAIL, "Cloth."), (ROPE, "Line.")]);
    let mut rows = told_by(json!({"entry_id": folder(DEEP), "members": members}));
    rows.extend([
        member(ROPE, Some("Line."), "1"),
        member(SAIL, Some("Cloth."), "1"),
        edge(300_000, "contains", DEEP, ROPE, json!({})),
        edge(300_001, "contains", DEEP, SAIL, json!({})),
    ]);
    rows
}

/// The story's own line: a folder described from two members reads as current,
/// and as stale once one member's sentence changes, at every place a person or
/// an agent reads it.
#[tokio::test]
async fn a_folder_described_from_its_members_is_current_until_one_says_something_else() {
    let w = whole_world();
    w.replica.mutate(rigged()).expect("described");
    let what = "What drives a boat.";
    let as_it_was = member(SAIL, Some("Cloth."), "3");
    let steps = [
        (
            vec![member(ROPE, Some("Line."), "1")],
            State::Current,
            Some(false),
        ),
        (
            vec![member(SAIL, Some("Cloth and wind."), "2")],
            State::Stale,
            Some(true),
        ),
        (vec![as_it_was.clone()], State::Current, Some(false)),
        // One without a sentence says nothing, whether it had one or not.
        (vec![member(SAIL, None, "4")], State::Stale, Some(true)),
        (
            vec![
                as_it_was.clone(),
                member(62, None, "1"),
                edge(300_002, "contains", DEEP, 62, json!({})),
            ],
            State::Current,
            Some(false),
        ),
        // A member that leaves takes its words along.
        (
            vec![with(as_it_was.clone(), "lifecycle", json!("archived"))],
            State::Stale,
            Some(true),
        ),
        (vec![as_it_was], State::Current, Some(false)),
        (
            vec![with(
                edge(300_001, "contains", DEEP, SAIL, json!({})),
                "lifecycle",
                json!("archived"),
            )],
            State::Stale,
            Some(true),
        ),
    ];
    for (n, (rows, state, stale)) in steps.into_iter().enumerate() {
        w.replica.mutate(rows).expect("written");
        let level = w.at(DEEP, 0).await;
        assert_eq!(shown(&level), (state, Some(what), true), "step {n}");
        let above = w.at(BOATS, 0).await;
        let deep = above.members.iter().find(|m| m.id == id(DEEP));
        assert_eq!(deep.expect("a member").state, state, "step {n}");
        let [sentence, overview] = w.stone(DEEP, DEEP).await;
        let says = (what, stale, true, false);
        assert_eq!(told(&sentence), Some(says), "step {n}");
        // The empty text of a node without an overview is none.
        assert_eq!(overview, None, "step {n}");
        assert_eq!(w.at(DEEP, 1).await.state, State::Members, "step {n}");
        assert_eq!(told(&w.viewed(DEEP).await.sentence), Some(says), "step {n}");
    }
}

/// What the members say is not at hand while the graph is still on its way, or
/// a member's node is not here: the text is then neither current nor stale.
#[tokio::test]
async fn a_folder_whose_members_are_not_all_here_is_not_known() {
    let what = "What drives a boat.";
    let not_known = (State::Unchecked, Some(what), true);
    // The rows are here, and nothing says that they are all.
    let w = world();
    w.replica.mutate(rigged()).expect("described");
    assert_eq!(shown(&w.at(DEEP, 0).await), not_known);
    let [sentence, _] = w.stone(DEEP, DEEP).await;
    assert_eq!(told(&sentence), Some((what, None, true, false)));

    let w = whole_world();
    w.replica.mutate(rigged()).expect("described");
    let away = edge(300_002, "contains", DEEP, 63, json!({}));
    w.replica.mutate(vec![away]).expect("an edge alone");
    assert_eq!(shown(&w.at(DEEP, 0).await), not_known);
}

/// A source with a `revision` reads as before in a folder too, and one with
/// neither shape or both is not known, whatever the members say.
#[tokio::test]
async fn a_folders_source_of_another_shape_is_read_by_that_shape() {
    let w = whole_world();
    w.replica.mutate(rigged()).expect("described");
    let entry = folder(DEEP);
    let members = said_by(&[(SAIL, "Cloth."), (ROPE, "Line.")]);
    for (source, state) in [
        (json!({"entry_id": entry, "revision": "3"}), State::Current),
        (json!({"entry_id": entry, "revision": "2"}), State::Stale),
        (json!({"entry_id": entry}), State::Unchecked),
        (
            json!({"entry_id": entry, "revision": "3", "members": members}),
            State::Unchecked,
        ),
        (
            json!({"entry_id": entry, "members": "ab"}),
            State::Unchecked,
        ),
    ] {
        w.replica.mutate(told_by(source.clone())).expect("written");
        assert_eq!(w.at(DEEP, 0).await.state, state, "{source}");
    }
}

/// The contract's own digests, read from this device's rows.
#[tokio::test]
async fn the_contracts_member_digests_hold_over_a_replica() {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../../syncular/okf-profile.vectors.json"
    ))
    .expect("vector JSON");
    let w = whole_world();
    for (n, vector) in (0..).zip(vectors["memberDigests"].as_array().expect("digests")) {
        let why = vector["why"].as_str().expect("why");
        // The vectors use the same ids: what one brought is let go by the next.
        let held = w
            .replica
            .query(
                "SELECT * FROM kg_edges WHERE from_id = ?1",
                &[json!(id(DEEP))],
            )
            .expect("edges");
        let mut rows: Vec<RowOp> = held
            .into_iter()
            .map(|row| {
                with(
                    upsert("kg_edges", Value::Object(row)),
                    "lifecycle",
                    json!("archived"),
                )
            })
            .collect();
        for (m, member) in (0..).zip(vector["members"].as_array().expect("members")) {
            let row = node(DB, 0, "Resource", member["description"].as_str(), json!({}));
            let row = with(row, "id", member["id"].clone());
            rows.push(with(row, "lifecycle", member["lifecycle"].clone()));
            let held = edge(310_000 + 10 * n + m, "contains", DEEP, 0, json!({}));
            let held = with(held, "to_id", member["id"].clone());
            rows.push(with(held, "lifecycle", member["edge"].clone()));
        }
        let source = json!({"entry_id": folder(DEEP), "members": vector["digest"]});
        rows.extend(told_by(source));
        w.replica.mutate(rows).expect("written");
        assert_eq!(w.at(DEEP, 0).await.state, State::Current, "{why}");
    }
}

/// An open map reads a folder again when what its members say changes, though
/// nothing of the folder's own did; and not for a member's new title.
#[tokio::test]
async fn a_members_new_sentence_is_a_tick_of_its_folder() {
    let w = whole_world();
    w.replica.mutate(rigged()).expect("described");
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    let mut changed = async |row: RowOp| {
        w.replica.mutate(vec![row]).expect("written");
        let tick = std::future::poll_fn(|cx| futures_core::Stream::poll_next(stream.as_mut(), cx));
        let tick = tokio::time::timeout(std::time::Duration::from_secs(20), tick).await;
        tick.expect("in time").expect("a tick").expect("ok")["changed"].clone()
    };
    let titled = with(member(SAIL, Some("Cloth."), "2"), "title", json!("Sails"));
    assert_eq!(changed(titled).await, json!([id(SAIL)]));
    let says = member(SAIL, Some("Cloth and wind."), "3");
    assert_eq!(changed(says).await, json!([id(DEEP), id(SAIL)]));
    let gone = with(
        member(SAIL, Some("Cloth and wind."), "4"),
        "lifecycle",
        json!("archived"),
    );
    assert_eq!(changed(gone).await, json!([id(DEEP), id(SAIL)]));
}

/// The end of the graph's first pull may bring no row the watch counts: it
/// names the folders all the same, whose texts were not known until then.
#[test]
fn the_end_of_the_first_pull_is_a_tick_of_the_described_folders() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    replica.mutate(harbour()).expect("seeded");
    replica.mutate(rigged()).expect("described");
    let source = |graphs: Vec<String>| {
        let mut replica = Recording::new(Arc::clone(&replica), LinkState::Connected);
        replica.graphs = graphs;
        Source {
            database: DB.to_owned(),
            replica: Arc::new(replica),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        }
    };
    let (part, whole) = (source(Vec::new()), source(vec![DB.to_owned()]));
    let signature = |source| crate::watch::signature(source).expect("signature").0;
    assert_ne!(signature(&part), signature(&whole));
    let (was, now) = (
        crate::watch::fingerprints(&part).expect("prints"),
        crate::watch::fingerprints(&whole).expect("prints"),
    );
    let moved: Vec<&String> = now
        .iter()
        .filter(|(key, print)| was.get(*key) != Some(*print))
        .flat_map(|(_, print)| &print.1)
        .collect();
    assert_eq!(moved, [&id(DEEP)]);
    assert_eq!(was.len(), now.len());
}

/// A text goes out of date by a commit of its file alone, which touches no
/// graph row: the watch names the nodes whose texts were made from that file,
/// and an open map reads them again. Any other file is no tick.
#[tokio::test]
async fn a_new_revision_of_a_texts_file_is_a_tick_of_its_node() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    let moved = |of: &str| {
        let mut row = entry(DB, of, &id(4_000), Some(4_100), "text/markdown");
        if let RowOp::Upsert { values, .. } = &mut row {
            values.insert("revision".into(), json!("4"));
        }
        w.replica.mutate(vec![row]).expect("a new revision");
    };
    moved(&file(LONG));
    moved(&file(SHORT));
    let tick = std::future::poll_fn(|cx| futures_core::Stream::poll_next(stream.as_mut(), cx));
    let tick = tokio::time::timeout(std::time::Duration::from_secs(20), tick).await;
    let event = tick.expect("in time").expect("a tick").expect("ok");
    // Nothing was made from the first file.
    assert_eq!(event["changed"], json!([id(PIER), id(LIGHT)]));
}

// ── Live modules (D-78) ───────────────────────────────────────────────────

const ACTIVITY: u32 = 40;
const JOBS: u32 = 41;
const SETTINGS: u32 = 42;
/// A collection only called so, and a page that says it is the module.
const CALLED: u32 = 43;
const PAGE: u32 = 44;

/// A reading of the device's, and how often it was made.
#[derive(Default)]
struct Gauge {
    running: Mutex<Option<usize>>,
    read: Mutex<usize>,
}

impl Gauge {
    fn shows(&self, running: Option<usize>) {
        *self.running.lock().expect("a reading") = running;
    }
}

impl LiveReads for Gauge {
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String> {
        assert_eq!((server, domain), (SERVER, DB));
        *self.read.lock().expect("read") += 1;
        let running = self.running.lock().expect("a reading");
        let running = running.ok_or("they are not on this device yet")?;
        Ok(LiveSaid {
            brief: format!("{running} running"),
            sentence: format!("{running} jobs are running."),
            lines: (0..running).map(|n| format!("job {n}")).collect(),
        })
    }
}

/// `harbour` with a module `activity`, `jobs` in it and `settings`, each with
/// texts somebody stored on it, and what the jobs read.
fn live_world() -> (World, Arc<Gauge>) {
    let w = world();
    let module = |id: &str| json!({"keeper:module": id});
    let stored = |n, id| {
        let about = Some("A stored sentence.");
        [
            node(DB, n, "Collection", about, summed(n, module(id), None)),
            content(DB, summary(n), n, "A stored overview.", None),
        ]
    };
    let mut rows = Vec::new();
    rows.extend(stored(ACTIVITY, "activity"));
    rows.extend(stored(JOBS, "jobs"));
    rows.extend(stored(SETTINGS, "settings"));
    rows.push(content(DB, 8_040, ACTIVITY, "Look here on Mondays.", None));
    let mut called = node(DB, CALLED, "Collection", Some("My sport."), json!({}));
    if let RowOp::Upsert { values, .. } = &mut called {
        values.insert("title".into(), json!("activity"));
    }
    rows.push(called);
    rows.push(node(
        DB,
        PAGE,
        "Concept",
        Some("A page."),
        module("activity"),
    ));
    for (n, (from, to)) in (300_000..).zip([
        (DRIVE, ACTIVITY),
        (ACTIVITY, JOBS),
        (DRIVE, SETTINGS),
        (DRIVE, CALLED),
        (DRIVE, PAGE),
    ]) {
        rows.push(edge(n, "contains", from, to, json!({})));
    }
    w.replica.mutate(rows).expect("seeded");
    let gauge = Arc::new(Gauge::default());
    let jobs = LivePart {
        module: "jobs",
        title: "Jobs",
        reads: Arc::clone(&gauge) as Arc<dyn LiveReads>,
    };
    let live = Live {
        activity: vec![jobs],
        settings: Vec::new(),
    };
    let texts = Arc::clone(&w.shelf) as Arc<dyn EntryTexts>;
    let d = dispatcher(&w.replica, Some(texts), Some(live));
    (World { d, ..w }, gauge)
}

/// E02-REQ-14, and the story's `verify`: a reading that changed is another text,
/// and neither reading wrote anything.
#[tokio::test]
async fn activity_read_twice_with_a_changed_reading_is_two_texts_and_no_event() {
    let (w, gauge) = live_world();
    let events = || {
        let sql = "SELECT (SELECT count(*) FROM kg_events) AS events, \
                   (SELECT group_concat(id || revision) FROM kg_nodes) AS nodes, \
                   (SELECT group_concat(id || revision) FROM kg_contents) AS contents";
        w.replica.query(sql, &[]).expect("counted")
    };
    let (before, state) = (events(), w.replica.state());
    for level in [0, 1, 2] {
        gauge.shows(Some(1));
        let first = w.at(ACTIVITY, level).await;
        gauge.shows(Some(2));
        let second = w.at(ACTIVITY, level).await;
        for (answer, says) in [(&first, "1 "), (&second, "2 ")] {
            assert_eq!(answer.state, State::Current);
            assert!(!answer.generated, "a rule made it, no model");
            assert_eq!(answer.note, None);
            let text = answer.text.as_deref().expect("a text");
            assert!(text.contains(says), "{text}");
            assert!(!text.contains("stored"), "nothing stored is read: {text}");
        }
        assert_ne!(first.text, second.text, "level {level}");
    }
    assert_eq!(events(), before);
    let after = w.replica.state();
    assert_eq!((after.rows, after.outbox), (state.rows, state.outbox));
}

#[tokio::test]
async fn each_level_of_activity_holds_more_than_the_one_before() {
    let (w, gauge) = live_world();
    gauge.shows(Some(2));
    let text = |answer: GraphLevelVm| answer.text.expect("a text");
    assert_eq!(
        text(w.at(ACTIVITY, 0).await),
        "What keeper does here now: jobs, 2 running."
    );
    assert_eq!(text(w.at(ACTIVITY, 1).await), "Jobs: 2 jobs are running.");
    // What a person wrote on it comes after, and is not lost.
    assert_eq!(
        text(w.at(ACTIVITY, 2).await),
        "Jobs: 2 jobs are running.\n- job 0\n- job 1\n\nLook here on Mondays."
    );
    // The part, on the node that is its own.
    assert_eq!(text(w.at(JOBS, 0).await), "2 jobs are running.");
    assert_eq!(
        text(w.at(JOBS, 1).await),
        "2 jobs are running.\n- job 0\n- job 1"
    );
}

#[tokio::test]
async fn a_members_sentence_is_the_live_one_too() {
    let (w, gauge) = live_world();
    gauge.shows(Some(3));
    let drive = w.at(DRIVE, 1).await;
    let member = |n: u32| {
        let mut members = drive.members.iter();
        let member = members.find(|member| member.id == id(n)).expect("a member");
        (member.state, member.text.as_deref(), member.generated)
    };
    let says = Some("What keeper does here now: jobs, 3 running.");
    assert_eq!(member(ACTIVITY), (State::Current, says, false));
    assert_eq!(member(SETTINGS), (State::Unreadable, None, false));
    // The module decides, not a name; and only a collection is one.
    assert_eq!(member(CALLED), (State::Current, Some("My sport."), false));
    assert_eq!(member(PAGE), (State::Current, Some("A page."), false));
    let reads = *gauge.read.lock().expect("read");
    assert_eq!(reads, 1, "read once for the page");
}

#[tokio::test]
async fn what_cannot_be_read_is_said_and_never_filled_with_a_stored_text() {
    let (w, _) = live_world();
    for (n, why) in [
        (ACTIVITY, "they are not on this device yet"),
        (JOBS, "they are not on this device yet"),
        // No part of the settings is here at all.
        (SETTINGS, "nothing in this program reads it"),
    ] {
        for level in [0, 1, 2] {
            let answer = w.at(n, level).await;
            let mut note = format!("What it says now could not be read here: {why}.");
            // What a person wrote on it is there all the same.
            let notes = (n == ACTIVITY && level == 2).then_some("Look here on Mondays.");
            if notes.is_some() {
                note.push_str(" The text is what a person wrote on it.");
            }
            assert_eq!(shown(&answer), (State::Unreadable, notes, false));
            assert_eq!(answer.note, Some(note));
        }
    }
    // A program that hands the module nothing says the same of both.
    let d = dispatcher(&w.replica, None, None);
    for n in [ACTIVITY, SETTINGS] {
        let answer = ask(&d, json!({"node": id(n), "level": 0})).await;
        assert_eq!(answer.expect("an answer").state, State::Unreadable);
    }
    // There a part's own node is an ordinary one: nobody says it is live.
    let jobs = ask(&d, json!({"node": id(JOBS), "level": 0})).await;
    assert_eq!(
        jobs.expect("an answer").text.as_deref(),
        Some("A stored sentence.")
    );
}

/// The next page is another reading: a text that has become shorter is no wrong
/// cursor, and the members follow.
#[tokio::test]
async fn a_text_that_became_shorter_between_two_pages_ends_there() {
    let (w, gauge) = live_world();
    gauge.shows(Some(40));
    let page = json!({"node": id(ACTIVITY), "level": 2, "chars": 200});
    let first = ask(&w.d, page.clone()).await.expect("a page");
    assert_eq!(first.next.as_deref(), Some("text:200"));
    gauge.shows(Some(0));
    let mut next = page;
    next["after"] = json!("text:200");
    let second = ask(&w.d, next).await.expect("no wrong cursor");
    assert_eq!((second.state, second.text), (State::Current, None));
    let note = "What it says has changed since the page before.";
    assert_eq!(second.note.as_deref(), Some(note));
    assert_eq!(second.members.len(), 1, "jobs");
}

/// The map's frame stands while it is open, so no reading is in it (D-78).
#[tokio::test]
async fn a_frame_of_the_map_makes_no_reading() {
    let (w, gauge) = live_world();
    gauge.shows(Some(1));
    let [sentence, _] = w.stone(DRIVE, ACTIVITY).await;
    assert_eq!(
        sentence.map(|said| said.text).as_deref(),
        Some("A stored sentence.")
    );
    assert_eq!(w.stone(ACTIVITY, ACTIVITY).await[1], None);
    assert_eq!(*gauge.read.lock().expect("read"), 0);
}
