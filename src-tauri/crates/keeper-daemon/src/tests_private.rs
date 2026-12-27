//! What no program on the socket hears (`docs/local-api.md`, *Notes marked private*):
//! every operation there is says what it does about a note marked private, and each
//! that leaves such notes out is run over five of them, one marked in its properties,
//! one in its text, one on its node, one nobody has read and one that is open.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};

use keeper_core_adapter::notes::{NoteBody, NotesModule, NotesVaults, VaultError};
use keeper_files::module::{FilesBinding, FilesModule, TextAccess};
use keeper_files::{Files, Layout};
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph::wire_host::{GraphWireHost, HeldDomain, VaultPlace};
use keeper_graph_api::{SearchIndex, SearchQuestion, SearchRanked, SearchRanking};
use keeper_jobs::module::{JobsBinding, JobsModule};
use keeper_notes::index::{IndexBuilder, IndexEntry, IndexSnapshot};
use keeper_notes::order::NoteOrder;
use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
use keeper_ports::{Replica as _, Source};
use keeper_rooms::module::{RoomsBinding, RoomsModule};
use keeper_runtime::{AppInfo, Runtime, WireDispatcher};
use keeper_runtime_api::{
    DomainRef, Door, Effect, ErrorCode, Listener, Module, OperationSpec, Private, ProposalForm,
    Reply, WirePolicy, WriteMode,
};
use keeper_testkit::tables::Tables;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::held::NotesDoor;

const URL: &str = "https://hq.example";
const DOMAIN: &str = "mine";
const FIVE: [&str; 5] = ["props", "text", "node", "unread", "open"];
const LEFT: [&str; 4] = ["props", "text", "node", "unread"];

/// The drive `notes` as a vault id, as `drive_of_vault` matches it.
fn vault() -> String {
    keeper_files_api::roles::FilesRef::new(URL, DOMAIN, "notes").drive_id()
}

/// A ULID that ends in `name`, which has none of the letters one lacks.
fn id(name: &str) -> String {
    let name = name.to_ascii_uppercase().replace(['I', 'L', 'O', 'U'], "0");
    format!("01J{}{name}", "0".repeat(23 - name.len()))
}

fn node(name: &str) -> String {
    id(&format!("n{name}"))
}

fn text_of(name: &str) -> String {
    match name {
        "props" => "---\ntags: [private]\n---\nneedle secret-props\n".to_owned(),
        "text" => "needle secret-text #private/a\n".to_owned(),
        name => format!("needle secret-{name}\n"),
    }
}

fn content_of(name: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text_of(name)))
}

/// The five notes in the drive `notes`, each with its node, in one folder.
fn five() -> Tables {
    let tables = Tables::new();
    *tables
        .granted
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = vec![DOMAIN.to_owned(), "mine/notes".to_owned()];
    tables.put(
        "actors",
        json!({"id": "ana", "kind": "person", "dir": DOMAIN, "display_name": "Ana"}),
    );
    tables.put(
        "files_head",
        json!({"id": DOMAIN, "domain": DOMAIN, "seq": "1",
            "drives": [{"name": "notes", "root_id": id("root")}]}),
    );
    let entry = |name: &str, parent: &str, called: &str, more: Value| {
        let mut row = json!({"id": id(name), "parent_id": id(parent), "name": called,
            "name_fold": called.to_lowercase(), "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "revision": "1", "updated_seq": "1", "mode": "normal",
            "mtime_ms": 1, "kind": "dir"});
        let fields = row.as_object_mut().expect("a row");
        fields.extend(more.as_object().expect("fields").clone());
        tables.put("files_entries", row);
    };
    entry("root", "root", "notes", json!({}));
    entry("folder", "root", "folder", json!({}));
    for tag in ["work", "private"] {
        tables.put(
            "kg_tags",
            json!({"id": id(&format!("t{tag}")), "graph": DOMAIN, "text": tag, "revision": "1"}),
        );
    }
    let on_the_map = |name: &str, kind: &str, title: &str, properties: Value| {
        tables.put(
            "kg_nodes",
            json!({"id": node(name), "graph": DOMAIN, "kind": kind, "title": title,
                "description": format!("words-{name}"), "properties": properties,
                "lifecycle": "active", "revision": "1", "lifecycle_revision": "1"}),
        );
    };
    let tie = |from: &str, to: &str, kind: &str| {
        tables.put(
            "kg_edges",
            json!({"id": id(&format!("e{from}{to}")), "graph": DOMAIN, "from_id": node(from),
                "to_id": node(to), "type": kind, "properties": {}, "lifecycle": "active",
                "revision": "1"}),
        );
    };
    let tagged = |name: &str, tag: &str| {
        tables.put(
            "kg_node_tags",
            json!({"id": format!("{name}/{tag}"), "graph": DOMAIN, "node_id": node(name),
                "tag_id": id(&format!("t{tag}"))}),
        );
    };
    on_the_map(
        "top",
        "Collection",
        "top",
        json!({"okf:profile_version": 1}),
    );
    let folder = format!("files:{DOMAIN}/{}", id("folder"));
    on_the_map(
        "folder",
        "Collection",
        "folder",
        json!({"okf:directory": folder, "okf:generator": "model", "okf:summary": "secret-folder-summary"}),
    );
    tables.put(
        "kg_file_refs",
        json!({"entry_id": id("folder"), "graph": DOMAIN, "node_id": node("folder"),
            "node_kind": "Collection"}),
    );
    tie("top", "folder", "contains");
    for name in FIVE {
        entry(
            name,
            "folder",
            &format!("{name}.md"),
            json!({"kind": "file", "content_id": content_of(name), "size": text_of(name).len(),
                "media_type": "text/markdown"}),
        );
        let locator = format!("files:{DOMAIN}/{}", id(name));
        let of = json!({"$locator": {"kind": "internal", "locator": locator},
            "keeper:status": format!("status-{name}")});
        on_the_map(name, "Resource", &format!("title-{name}"), of);
        tables.put(
            "kg_file_refs",
            json!({"entry_id": id(name), "graph": DOMAIN, "node_id": node(name),
                "node_kind": "Resource"}),
        );
        tie("folder", name, "contains");
        tables.put(
            "kg_tags",
            json!({"id": id(&format!("tonly{name}")), "graph": DOMAIN,
                "text": format!("only{name}"), "revision": "1"}),
        );
        tagged(name, "work");
        tagged(name, &format!("only{name}"));
        tables.put(
            "jobs",
            json!({"id": id(&format!("j{name}")), "domain": DOMAIN, "page_key": "mine/open",
                "kind": "files.extract", "input": {"refs": [{"entry_id": id(name)}]},
                "note": format!("reads folder/{name}.md"), "state": "queued", "runs_on": "server",
                "attempt": 0, "max_attempts": 3, "not_before_ms": 0, "submitted_at_ms": 1,
                "updated_at_ms": 1, "revision": 1}),
        );
        tables.put(
            "rooms",
            json!({"id": format!("room-{name}"), "title": format!("title-{name}"),
                "entry_id": id(name), "invite": [], "archived": 0, "created_at_ms": 1,
                "last_activity_ms": 1}),
        );
        tables.put(
            "room_members",
            json!({"id": format!("room-{name}/ana"), "room_id": format!("room-{name}"),
                "actor_id": "ana", "role": "owner", "added_at_ms": 1}),
        );
        tables.put(
            "room_messages",
            json!({"id": id(&format!("m{name}")), "room_id": format!("room-{name}"),
                "page_key": format!("room-{name}/1970-01"), "author_kind": "person",
                "to_actors": [], "body": format!("words-{name}"), "created_at_ms": 1,
                "author_actor": "ana"}),
        );
    }
    tie("open", "props", "relates_to");
    tagged("node", "private");
    tables
}

/// An index that has read all five and ranks each of them for any words.
struct ReadsAll;

impl SearchIndex for ReadsAll {
    fn rank(&self, _: &str, _: &str, _: &SearchQuestion) -> Option<SearchRanking> {
        let ranked = FIVE.map(|name| SearchRanked {
            node: Some(node(name)),
            entry: Some(id(name)),
            score: 1,
            reasons: Vec::new(),
            title: Vec::new(),
            passage: vec![keeper_graph_api::GraphSearchPartVm {
                text: format!("secret-{name}"),
                hit: false,
            }],
            near: None,
        });
        Some(SearchRanking {
            ranked: ranked.to_vec(),
            index: keeper_graph_api::GraphSearchIndexVm::default(),
            late: false,
        })
    }
}

/// The folder as a notes vault, whose index knows the tags of the properties alone.
struct Vault;

impl Vault {
    fn entry(name: &str) -> IndexEntry {
        IndexEntry {
            id: format!("note-{name}"),
            path: format!("{name}.md"),
            title: format!("title-{name}"),
            size: text_of(name).len() as u64,
            mtime_ns: 1,
            ino: 1,
            created_ms: 1,
            updated_ms: 1,
            tags: vec![format!("only{name}")],
            fields: BTreeMap::new(),
            links: Vec::new(),
            link_predicates: BTreeMap::new(),
            flags: Vec::new(),
            snippet: format!("secret-{name}"),
            order: NoteOrder::default(),
        }
    }
}

impl NotesVaults for Vault {
    fn vaults(&self) -> Vec<String> {
        vec![vault()]
    }
    fn search(&self, _: &str, _: &str, _: usize) -> Result<Vec<NoteHit>, VaultError> {
        Err(VaultError::NotFound)
    }
    fn read(&self, _: &str, note: &str) -> Result<NoteBody, VaultError> {
        let name = note.strip_prefix("note-").ok_or(VaultError::NotFound)?;
        Ok(NoteBody {
            rev: "1".to_owned(),
            text: text_of(name),
        })
    }
    fn name(&self, _: &str) -> Option<String> {
        Some("Notes".to_owned())
    }
    fn index(&self, _: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
        let entries = FIVE.map(Self::entry).to_vec();
        Ok(IndexBuilder::from_entries(entries).snapshot())
    }
    /// The unread one cannot be read here either.
    fn source(&self, _: &str, path: &str) -> Option<String> {
        let name = path.strip_suffix(".md")?;
        (name != "unread").then(|| text_of(name))
    }
    fn history(&self, _: &str, path: &str, _: u32) -> Result<Vec<Revision>, VaultError> {
        Ok(vec![Revision {
            rev: "1".to_owned(),
            when_ms: 1,
            device: String::new(),
            origin: String::new(),
            source: String::new(),
            subject: format!("wrote {path}"),
        }])
    }
    fn revision_text(&self, vault: &str, path: &str, _: &str) -> Option<String> {
        self.source(vault, path)
    }
    fn siblings(&self, _: &str, _: &str) -> Result<Vec<String>, VaultError> {
        Ok(Vec::new())
    }
    fn today(&self) -> String {
        "2026-12-26".to_owned()
    }
    fn now_ms(&self) -> i64 {
        1
    }
    fn create(&self, _: &str, _: &CreateInput) -> Result<CreateAnswer, VaultError> {
        Err(VaultError::NotFound)
    }
    fn trash(&self, _: &str, _: &str) -> Result<(), VaultError> {
        panic!("nothing private is moved to the trash")
    }
    fn rename(&self, _: &str, _: &str, _: &str) -> Result<(), VaultError> {
        panic!("nothing private is renamed")
    }
}

struct World {
    _dir: tempfile::TempDir,
    tables: Arc<Tables>,
    wire: WireDispatcher,
    local: keeper_runtime::LocalDispatcher,
    calls: AtomicUsize,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a directory");
        let tables = Arc::new(five());
        let source = Source {
            database: DOMAIN.to_owned(),
            replica: Arc::clone(&tables) as _,
            actor: "ana".to_owned(),
            client: "device".to_owned(),
        };
        let layout = Layout::under(&dir.path().join("files"));
        let open = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(URL, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        // The unread one is on the server alone.
        let files = open().expect("files");
        for name in ["props", "text", "node", "open"] {
            files.stage_bytes(text_of(name).as_bytes()).expect("cached");
        }
        let files = FilesModule::new(vec![FilesBinding {
            server: URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(open),
        }])
        .text_access(Arc::new(|_, _| TextAccess::Own))
        .with_evidence(keeper_notes::evidence::assemble);
        let door = files.door(Some(&dir.path().join("private.db")));
        let files = files.behind(door.clone());
        let graph = GraphModule::composed(
            GraphConfig {
                state: dir.path().to_path_buf(),
                worker: None,
                macos_evidence: false,
                worker_sha256: None,
                ledger: None,
            },
            vec![DomainBinding {
                server: URL.to_owned(),
                database: DOMAIN.to_owned(),
                actor: "ana".to_owned(),
                client: "device".to_owned(),
                source: Ok(source.clone()),
            }],
            None,
            Some(Arc::new(ReadsAll)),
            Some(files.texts()),
        )
        .behind(door.clone());
        let jobs = keeper_jobs::Jobs::new(source.clone(), &dir.path().join("jobs"));
        let jobs = JobsModule::new(vec![JobsBinding {
            server: URL.to_owned(),
            jobs,
        }]);
        let rooms = Arc::new(keeper_rooms::Rooms::new(source.clone()));
        let rooms = RoomsModule::new(vec![RoomsBinding {
            server: URL.to_owned(),
            rooms,
        }]);
        let reach = Arc::new(|| vec![vault()]);
        let shut = Arc::new(NotesDoor {
            door: door.clone(),
            server: URL.to_owned(),
            sources: vec![source.clone()],
            role_subfolder: None,
        });
        let notes = NotesModule::new(Arc::new(Vault), reach).behind(shut);
        let modules: Vec<Arc<dyn Module>> = vec![
            Arc::new(graph),
            Arc::new(files),
            Arc::new(jobs.behind(&door)),
            Arc::new(rooms.behind(&door)),
            Arc::new(notes),
        ];
        let domain = DomainRef::new(URL, DOMAIN);
        let policy = WirePolicy {
            domains: vec![domain.clone()],
            writes: WriteMode::Apply,
            ..WirePolicy::closed(Listener::App)
        };
        let host = GraphWireHost::new(
            move || policy.clone(),
            vec![HeldDomain {
                domain: domain.clone(),
                source,
            }],
            |_| Ok(()),
            dir.path().to_path_buf(),
            Arc::new(keeper_runtime::system_now_ms),
        )
        .with_vaults(|| vec![vault()])
        .with_drives(move |_| {
            Some(VaultPlace {
                domain: domain.clone(),
                drive: "notes".to_owned(),
                subfolder: String::new(),
                default_template: None,
            })
        })
        .behind(door);
        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (runtime, local) = Runtime::build(info, modules).expect("the modules start");
        Self {
            _dir: dir,
            tables,
            wire: runtime.wire_dispatcher(Arc::new(host)),
            local,
            calls: AtomicUsize::new(0),
        }
    }

    async fn call(&self, operation: &str, input: Value) -> Reply {
        let call = self.calls.fetch_add(1, Ordering::SeqCst).to_string();
        self.wire.call(Door::Cli, &call, operation, input).await
    }
}

/// `more` of the domain.
fn of(more: Value) -> Value {
    let mut input = json!({"target": {"server": URL, "domain": DOMAIN}});
    let fields = input.as_object_mut().expect("an object");
    fields.extend(more.as_object().expect("an object").clone());
    input
}

/// Nothing in `said` is of one of the four.
fn quiet(what: &str, said: &str) {
    for name in LEFT {
        for part in [
            id(name),
            node(name),
            format!("title-{name}"),
            format!("words-{name}"),
            format!("status-{name}"),
            format!("{name}.md"),
            format!("only{name}"),
            format!("secret-{name}"),
            format!("room-{name}"),
            format!("note-{name}"),
        ] {
            assert!(!said.contains(&part), "{what} says {part}: {said}");
        }
    }
    assert!(
        !said.contains("\"private\""),
        "{what} names the mark: {said}"
    );
}

/// How an operation that leaves private notes out is put to the test.
enum How {
    /// Asked this, its answer has the open note and nothing of the others.
    Rows(fn() -> Value),
    /// Its rows are the server's: whatever comes from there goes through one gate
    /// (`keeper-private`'s tests), and here nothing passes beside it.
    Server(fn() -> Value),
    /// Its own test, by name.
    Elsewhere(&'static str),
}

const EXECUTION: &str = "run";

fn leaves_out() -> BTreeMap<&'static str, How> {
    use How::{Elsewhere, Rows, Server};
    let compared = || of(json!({"entry": id("open"), "from": "1", "to": "1"}));
    BTreeMap::from([
        ("graph.river", Rows(|| of(json!({"focus": node("folder")})))),
        (
            "graph.view_node",
            Rows(|| of(json!({"node": node("open")}))),
        ),
        (
            "graph.find",
            Rows(|| of(json!({"collection": node("folder")}))),
        ),
        ("graph.search", Rows(|| of(json!({"text": "needle"})))),
        (
            "graph.cypher",
            Rows(|| {
                of(json!({"query": "MATCH (f)-[:contains]->(n) \
                    RETURN n.title AS title, count(n) AS many ORDER BY title"}))
            }),
        ),
        ("graph.vocabulary", Rows(|| of(json!({})))),
        (
            "graph.level",
            Rows(|| of(json!({"node": node("folder"), "level": 2}))),
        ),
        (
            "graph.notes",
            Rows(|| of(json!({"drive": "notes", "folder": "folder"}))),
        ),
        ("graph.rules", Server(|| of(json!({"node": node("open")})))),
        (
            "graph.watch",
            Elsewhere("a_stream_is_looked_through_like_an_answer"),
        ),
        ("graph.pending", Server(|| of(json!({})))),
        (
            "graph.inspect",
            Server(|| of(json!({"entity": "node", "id": node("open")}))),
        ),
        ("graph.history", Server(|| of(json!({})))),
        ("graph.unreviewed", Server(|| of(json!({})))),
        ("graph.outline", Server(|| of(json!({})))),
        (
            "graph.neighbours",
            Server(|| of(json!({"node": node("open")}))),
        ),
        (
            "graph.proposal",
            Server(|| of(json!({"proposal_id": id("p")}))),
        ),
        ("graph.proposals", Server(|| of(json!({})))),
        (
            "graph.preview_reversal",
            Server(|| of(json!({"event_id": id("e")}))),
        ),
        (
            "graph.context_map",
            Server(|| of(json!({"execution_id": EXECUTION, "limit": 8}))),
        ),
        (
            "graph.context_query",
            Server(|| {
                of(json!({
                    "execution_id": EXECUTION,
                    "template": "related",
                    "root": node("open"),
                    "revision": "00000000-0000-4000-8000-000000000001",
                    "relation": "contains",
                    "direction": "out",
                    "limit": 8
                }))
            }),
        ),
        ("files.drives", Rows(|| of(json!({})))),
        (
            "files.ls",
            Rows(|| of(json!({"drive": "notes", "path": "folder"}))),
        ),
        ("files.get", Rows(|| of(json!({"entry": id("open")})))),
        ("files.text", Rows(|| of(json!({"entry": id("open")})))),
        (
            "files.versions",
            Server(|| of(json!({"entry": id("open")}))),
        ),
        ("files.compare", Server(compared)),
        ("files.old_versions", Server(|| of(json!({})))),
        ("files.history", Server(|| of(json!({})))),
        ("files.unreviewed", Server(|| of(json!({})))),
        ("files.proposals", Server(|| of(json!({})))),
        ("files.proposal", Server(|| of(json!({"id": id("p")})))),
        (
            "files.preview_reversal",
            Server(|| of(json!({"event_id": id("e")}))),
        ),
        (
            "files.context_read",
            Server(|| of(json!({"execution_id": EXECUTION, "entry_id": id("open")}))),
        ),
        (
            "files.context_check",
            Server(|| {
                of(
                    json!({"execution_id": EXECUTION, "entry_id": id("open"), "revision": "1",
                    "content_id": content_of("open")}),
                )
            }),
        ),
        (
            "files.context_evidence",
            Server(|| {
                of(json!({"execution_id": EXECUTION,
                    "request": {"action": "search", "query": "needle", "limit": 5, "budget": 512}}))
            }),
        ),
        (
            "files.view_selection",
            Server(|| of(json!({"execution_id": EXECUTION, "revision": null}))),
        ),
        (
            "files.live_follow",
            Elsewhere("a_stream_is_looked_through_like_an_answer"),
        ),
        ("notes.vaults", Rows(|| json!({}))),
        ("notes.list", Rows(|| json!({"vault": vault()}))),
        (
            "notes.query",
            Rows(|| json!({"vault": vault(), "query": "needle"})),
        ),
        (
            "notes.search",
            Rows(|| json!({"vault": vault(), "text": "needle"})),
        ),
        (
            "notes.read",
            Rows(|| json!({"vault": vault(), "note": "note-open"})),
        ),
        (
            "notes.history",
            Rows(|| json!({"vault": vault(), "note": "note-open"})),
        ),
        ("notes.tags", Rows(|| json!({"vault": vault()}))),
        ("jobs.ls", Rows(|| of(json!({})))),
        ("jobs.show", Rows(|| of(json!({"job_id": id("jopen")})))),
        ("rooms.list", Rows(|| of(json!({})))),
        ("rooms.read", Rows(|| of(json!({"room_id": "room-open"})))),
        ("rooms.page", Server(|| of(json!({"room_id": "room-open"})))),
        (
            "rooms.follow",
            Elsewhere("a_stream_is_looked_through_like_an_answer"),
        ),
        (
            "calendar.days",
            Elsewhere("tests_calendar: what_is_private_is_no_meeting"),
        ),
        (
            "calendar.event",
            Elsewhere("tests_calendar: what_is_private_is_no_meeting"),
        ),
        (
            "calendar.page",
            Elsewhere("tests_calendar: what_is_private_is_no_meeting"),
        ),
        (
            "calendar.meetings",
            Elsewhere("tests_calendar: what_is_private_is_no_meeting"),
        ),
        (
            "sessions.approvals",
            Elsewhere("keeper-private: a_sentence_that_names_a_place"),
        ),
        (
            "agents.grants",
            Elsewhere("keeper-private: a_sentence_that_names_a_place"),
        ),
        (
            "window.show",
            Elsewhere("window/show.rs: what_is_private_is_not_shown"),
        ),
    ])
}

/// Every operation of every module, whether this composition has it or not.
fn all() -> Vec<OperationSpec> {
    let modules = [
        "files",
        "graph",
        "accounts",
        "jobs",
        "calendar",
        "notes",
        "sessions",
        "rooms",
        "agents",
        "hq",
        "link",
        "companion",
        "messages",
        "window",
    ];
    let mut all: Vec<OperationSpec> = modules
        .iter()
        .flat_map(|module| crate::headless::catalogue(module).expect("a module"))
        .copied()
        .collect();
    all.extend(keeper_app_api::OPERATIONS);
    all.extend(keeper_a2ui_api::catalogue::OPERATIONS);
    all.extend(keeper_daemon_api::catalogue::OPERATIONS);
    all.sort_by_key(|spec| spec.id);
    all.dedup_by_key(|spec| spec.id);
    all
}

/// The guard: an operation that says nothing about private notes is not let in, and
/// one that says it leaves them out is shown to.
#[test]
fn every_operation_says_what_it_does_about_a_private_note() {
    let tested = leaves_out();
    let mut leaves = BTreeSet::new();
    for spec in all() {
        let local = matches!(spec.effect, Effect::Decide | Effect::Secret);
        match spec.private {
            Private::Undeclared => panic!("{} does not say", spec.id),
            Private::NotReached => assert!(local, "{} is reached", spec.id),
            private => assert!(!local, "{} is {private:?}, and nobody reaches it", spec.id),
        }
        if spec.effect == Effect::Write && spec.id != "messages.draft" {
            assert_eq!(spec.private, Private::Proposes, "{}", spec.id);
        }
        if spec.private == Private::LeavesOut {
            leaves.insert(spec.id);
        }
    }
    for (operation, how) in &tested {
        if let How::Elsewhere(test) = how {
            assert!(!test.is_empty(), "{operation} names its test");
        }
    }
    let shown: BTreeSet<&str> = tested.keys().copied().collect();
    assert_eq!(
        leaves, shown,
        "each that leaves them out has its line in the table"
    );
    for operation in keeper_wire::CONTEXT_OPERATIONS {
        assert_ne!(operation.private, Private::Undeclared, "{}", operation.id);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_leaves_private_notes_out_says_nothing_of_them() {
    let world = World::new();
    // What the server answers names all five, in a form of its own.
    let row = |name: &str| {
        let row = json!({"id": node(name), "node_id": node(name), "entry_id": id(name),
            "title": format!("title-{name}"), "lifecycle": "active",
            "path": format!("folder/{name}.md")});
        row.as_object().expect("a row").clone()
    };
    *world
        .tables
        .remote
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = FIVE.map(row).to_vec();
    for (operation, how) in leaves_out() {
        match how {
            How::Rows(input) => {
                let answer = world.call(operation, input()).await;
                let answer = answer.unwrap_or_else(|error| panic!("{operation}: {error}"));
                let said = answer.to_string();
                quiet(operation, &said);
                let whole = ["graph.vocabulary", "files.drives", "notes.vaults"];
                if !whole.contains(&operation) {
                    assert!(
                        said.contains("open"),
                        "{operation} shows the open one: {said}"
                    );
                }
            }
            How::Server(input) => match world.call(operation, input()).await {
                Ok(answer) => quiet(operation, &answer.to_string()),
                Err(error) => {
                    assert_ne!(
                        error.code,
                        ErrorCode::InvalidArgument,
                        "{operation}: {error}"
                    );
                    quiet(operation, &format!("{error} {:?}", error.data));
                }
            },
            How::Elsewhere(_) => {}
        }
    }
    // Counts are of what is shown.
    let vaults = world.call("notes.vaults", json!({})).await.expect("vaults");
    assert_eq!(vaults["vaults"][0]["notes"], 1);
    let listed = of(json!({"drive": "notes", "path": "folder"}));
    let listed = world.call("files.ls", listed).await.expect("a folder");
    assert_eq!(listed["entries"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        listed["unread"], 1,
        "and one is not listed for being unread"
    );
    // Veiled folder loses its model-generated description and summary in graph.inspect.
    *world
        .tables
        .remote
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = vec![json!({
        "id": node("folder"),
        "kind": "Collection",
        "title": "title-folder",
        "description": "words-folder",
        "description_source_id": null,
        "properties": {
            "okf:summary": "secret-folder-summary",
            "okf:generated_title": "secret-folder-title"
        },
        "lifecycle": "active",
        "merged_into_id": null,
        "revision": "1",
        "lifecycle_revision": "1",
        "tags": []
    })
    .as_object()
    .expect("node row")
    .clone()];
    let inspected = world
        .call(
            "graph.inspect",
            of(json!({"entity": "node", "id": node("folder")})),
        )
        .await
        .expect("inspect veiled folder");
    assert_eq!(inspected["rows"]["image"]["id"], node("folder"));
    assert!(
        inspected["rows"]["image"]["description"].is_null(),
        "veiled folder description must be nulled: {inspected}"
    );
    assert!(
        inspected["generated"].is_null(),
        "veiled folder generated reading must be nulled: {inspected}"
    );
    let inspect_str = inspected.to_string();
    assert!(
        !inspect_str.contains("words-folder")
            && !inspect_str.contains("secret-folder-summary")
            && !inspect_str.contains("secret-folder-title"),
        "graph.inspect included veiled folder description: {inspect_str}"
    );
}

/// Who asks for one by its path, entry or node hears one sentence, whichever way it is
/// private; the person hears everything.
#[tokio::test(flavor = "multi_thread")]
async fn one_that_is_asked_for_is_refused_in_the_same_words() {
    let world = World::new();
    for name in LEFT {
        for (operation, input) in [
            ("files.text", json!({"entry": id(name)})),
            (
                "files.get",
                json!({"drive": "Notes", "path": format!("Folder/{name}.md")}),
            ),
            ("files.versions", json!({"entry": id(name)})),
            ("files.history", json!({"entity": id(name)})),
            ("graph.view_node", json!({"node": node(name)})),
            ("graph.level", json!({"node": node(name), "level": 1})),
            ("graph.neighbours", json!({"node": node(name)})),
        ] {
            let refused = world.call(operation, of(input)).await.expect_err(operation);
            assert_eq!(refused.code, ErrorCode::Refused, "{operation} {name}");
            assert_eq!(refused.reason, "private", "{operation} {name}");
            quiet(operation, &format!("{refused} {:?}", refused.data));
        }
        for operation in ["notes.read", "notes.history"] {
            let input = json!({"vault": vault(), "note": format!("note-{name}")});
            // Of the two ways the map alone knows of, the answer is looked through.
            let refused = world.call(operation, input).await.expect_err(operation);
            assert_eq!(refused.reason, "private", "{operation} {name}");
        }
        let own = of(json!({"node": node(name)}));
        let own = world
            .local
            .call("graph.view_node", own)
            .await
            .expect("the person's");
        assert!(own.to_string().contains(&format!("title-{name}")));
    }
    let absent = of(json!({"drive": "notes", "path": "folder/nothing.md"}));
    let absent = world
        .call("files.text", absent)
        .await
        .expect_err("not there");
    assert_eq!(absent.code, ErrorCode::NotFound);
}

/// Under `apply`, where any other change lands at once, one that touches a private
/// note is a proposal, or is refused where it cannot be one.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_a_private_note_never_happens_at_once() {
    let world = World::new();
    let untag = |name: &str| {
        of(json!({"change": {"ops": [{"op": "remove_tag", "id": node(name), "text": "private"}]}}))
    };
    for (operation, input) in [
        (
            "files.mkdir",
            json!({"drive": "notes", "path": "folder/props.md/new"}),
        ),
        (
            "files.copy",
            json!({"entry": id("text"), "name": "copy.md"}),
        ),
        (
            "files.restore",
            json!({"entry": id("node"), "revision": "1", "over": "1"}),
        ),
        (
            "graph.annotate",
            json!({"entry_id": id("node"), "note": "a"}),
        ),
        (
            "rooms.create",
            json!({"title": "a", "entry_id": id("unread")}),
        ),
        (
            "jobs.submit",
            json!({"kind": "files.extract", "input": {"refs": [{"entry_id": id("text")}]}}),
        ),
    ] {
        let refused = world.call(operation, of(input)).await.expect_err(operation);
        assert_eq!(refused.reason, "private", "{operation}: {refused}");
    }
    // By its text, and by its node, of which the vault itself knows nothing.
    for name in ["props", "node"] {
        let note = format!("note-{name}");
        for (operation, input) in [
            ("notes.trash", json!({"vault": vault(), "note": note})),
            (
                "notes.rename",
                json!({"vault": vault(), "note": note, "title": "other"}),
            ),
            (
                "notes.create",
                json!({"vault": vault(), "title": "Copy", "template": format!("{name}.md")}),
            ),
        ] {
            let refused = world.call(operation, input).await.expect_err(operation);
            assert_eq!(refused.reason, "private", "{operation} {name}: {refused}");
        }
    }
    // Creating a note inside a private folder (or nested subfolder) is refused.
    world.tables.put(
        "files_entries",
        json!({"id": id("privdir"), "parent_id": id("root"), "name": "secret-dir",
            "name_fold": "secret-dir", "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "revision": "1", "updated_seq": "1", "mode": "normal",
            "mtime_ms": 1, "kind": "dir"}),
    );
    world.tables.put(
        "kg_nodes",
        json!({"id": node("privdir"), "graph": DOMAIN, "kind": "Collection",
            "title": "secret-dir", "description": "",
            "properties": {"okf:directory": format!("files:{DOMAIN}/{}", id("privdir"))},
            "lifecycle": "active", "revision": "1", "lifecycle_revision": "1"}),
    );
    world.tables.put(
        "kg_file_refs",
        json!({"entry_id": id("privdir"), "graph": DOMAIN, "node_id": node("privdir"),
            "node_kind": "Collection"}),
    );
    world.tables.put(
        "kg_node_tags",
        json!({"id": "privdir/private", "graph": DOMAIN, "node_id": node("privdir"),
            "tag_id": id("tprivate")}),
    );
    for dest in ["secret-dir", "secret-dir/nested"] {
        let refused = world
            .call(
                "notes.create",
                json!({"vault": vault(), "title": "New", "dest": dest}),
            )
            .await
            .expect_err(dest);
        assert_eq!(refused.reason, "private", "notes.create {dest}: {refused}");
    }
    // Each that has a proposal form went that way: nothing was committed here.
    for (operation, input) in [
        ("graph.apply", untag("node")),
        (
            "files.move",
            of(json!({"entry": id("props"), "to": "open.md"})),
        ),
        (
            "files.move",
            of(json!({"entry": id("folder"), "to": "other"})),
        ),
        ("files.delete", of(json!({"entry": id("text")}))),
        (
            "files.put",
            of(json!({"entry": id("text"), "content": "b3Blbgo="})),
        ),
    ] {
        let spec = all().into_iter().find(|spec| spec.id == operation);
        assert_ne!(spec.expect("an operation").proposal, ProposalForm::None);
        match world.call(operation, input).await {
            Ok(answer) => {
                quiet(operation, &answer.to_string());
                assert_ne!(answer["outcome"], "accepted", "{operation}: {answer}");
            }
            Err(error) => quiet(operation, &format!("{} {}", error.reason, error.detail)),
        }
    }
    let entries = world
        .tables
        .query("SELECT count(*) AS many FROM files_entries", &[]);
    assert_eq!(entries.expect("entries")[0]["many"], 8);
}

/// A stream says nothing before it is known whether it may, and each event is looked
/// through.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_is_looked_through_like_an_answer() {
    let world = World::new();
    let first = |operation: &'static str, input: Value| {
        let mut stream = world.wire.watch(Door::Cli, operation, input);
        async move {
            let next = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx));
            tokio::time::timeout(std::time::Duration::from_secs(10), next)
                .await
                .expect("an event in time")
                .expect("an event")
        }
    };
    let followed = first("rooms.follow", of(json!({"room_id": "room-open"}))).await;
    quiet("rooms.follow", &followed.expect("followed").to_string());
    let live = first("files.live_follow", of(json!({"entry_id": id("props")}))).await;
    assert_eq!(live.expect_err("private").reason, "private");
    let mut watch = world.wire.watch(Door::Cli, "graph.watch", of(json!({})));
    world.tables.run(&format!(
        "UPDATE kg_nodes SET revision = '2' WHERE id IN ('{}', '{}')",
        node("props"),
        node("open")
    ));
    let next = std::future::poll_fn(|cx| watch.as_mut().poll_next(cx));
    let event = tokio::time::timeout(std::time::Duration::from_secs(10), next)
        .await
        .expect("a watch event in time")
        .expect("a watch event")
        .expect("watch ok");
    let said = event.to_string();
    quiet("graph.watch", &said);
    assert!(said.contains(&node("open")), "graph.watch: {said}");
}

#[test]
fn the_state_of_the_judgements_holds_no_text_and_no_name() {
    let world = World::new();
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let listed = of(json!({"drive": "notes", "path": "folder"}));
    runtime
        .block_on(world.call("files.ls", listed))
        .expect("listed");
    let kept = |path: &Path| std::fs::read(path).unwrap_or_default();
    let mut bytes = kept(&world._dir.path().join("private.db"));
    bytes.extend(kept(&world._dir.path().join("private.db-wal")));
    assert!(!bytes.is_empty());
    quiet("private.db", &String::from_utf8_lossy(&bytes));
}

/// Daemon hosting mode: the window holds no domain replicas (`NotesDoor` has
/// empty `sources`), while `keeperd`'s `GraphWireHost` holds the replica and
/// resolves both the synced vault's `notes` role subfolder and its configured
/// `default_template` (via `ShellLink` / `WindowVaults`). Creating a note in an
/// initially empty private role folder (with or without explicit `dest` or
/// `template`) OR in an open role folder whose `default_template` is marked
/// private only on its graph node is refused before reaching the vault.
#[tokio::test(flavor = "multi_thread")]
async fn daemon_create_in_initially_empty_private_role_folder_is_refused() {
    struct RecordingVault {
        creates: Arc<AtomicUsize>,
        vaults: Vec<String>,
    }
    impl NotesVaults for RecordingVault {
        fn vaults(&self) -> Vec<String> {
            self.vaults.clone()
        }
        fn search(&self, _: &str, _: &str, _: usize) -> Result<Vec<NoteHit>, VaultError> {
            Ok(Vec::new())
        }
        fn read(&self, _: &str, _: &str) -> Result<NoteBody, VaultError> {
            Err(VaultError::NotFound)
        }
        fn name(&self, _: &str) -> Option<String> {
            Some("Notes".to_owned())
        }
        fn index(&self, _: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
            Ok(IndexBuilder::from_entries(Vec::new()).snapshot())
        }
        fn source(&self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn history(&self, _: &str, _: &str, _: u32) -> Result<Vec<Revision>, VaultError> {
            Ok(Vec::new())
        }
        fn siblings(&self, _: &str, _: &str) -> Result<Vec<String>, VaultError> {
            Ok(Vec::new())
        }
        fn today(&self) -> String {
            "2026-12-26".to_owned()
        }
        fn now_ms(&self) -> i64 {
            1
        }
        fn create(&self, _: &str, _: &CreateInput) -> Result<CreateAnswer, VaultError> {
            self.creates.fetch_add(1, Ordering::SeqCst);
            Err(VaultError::Refused("must not reach vault".to_owned()))
        }
        fn trash(&self, _: &str, _: &str) -> Result<(), VaultError> {
            Err(VaultError::NotFound)
        }
        fn rename(&self, _: &str, _: &str, _: &str) -> Result<(), VaultError> {
            Err(VaultError::NotFound)
        }
    }

    let dir = tempfile::tempdir().expect("dir");
    let tables = Arc::new(five());
    // An initially empty folder under drive `notes` marked private on its node.
    tables.put(
        "files_entries",
        json!({"id": id("emptyrole"), "parent_id": id("root"), "name": "SecretRole",
            "name_fold": "secretrole", "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "revision": "1", "updated_seq": "1", "mode": "normal",
            "mtime_ms": 1, "kind": "dir"}),
    );
    tables.put(
        "kg_nodes",
        json!({"id": node("emptyrole"), "graph": DOMAIN, "kind": "Collection",
            "title": "SecretRole", "description": "",
            "properties": {"okf:directory": format!("files:{DOMAIN}/{}", id("emptyrole"))},
            "lifecycle": "active", "revision": "1", "lifecycle_revision": "1"}),
    );
    tables.put(
        "kg_file_refs",
        json!({"entry_id": id("emptyrole"), "graph": DOMAIN, "node_id": node("emptyrole"),
            "node_kind": "Collection"}),
    );
    tables.put(
        "kg_node_tags",
        json!({"id": "emptyrole/private", "graph": DOMAIN, "node_id": node("emptyrole"),
            "tag_id": id("tprivate")}),
    );

    // A second synced vault rooted at an OPEN role folder (`OpenRole`) whose
    // configured `default_template` (`node-tpl.md`) has clean open bytes on
    // disk and carries the `private` tag ONLY on its graph node.
    let open_tpl_body = b"Clean template without inline tag\n";
    let open_tpl_cid = format!("sha256:{:x}", Sha256::digest(open_tpl_body));
    tables.put(
        "files_entries",
        json!({"id": id("openrole"), "parent_id": id("root"), "name": "OpenRole",
            "name_fold": "openrole", "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "revision": "1", "updated_seq": "1", "mode": "normal",
            "mtime_ms": 1, "kind": "dir"}),
    );
    tables.put(
        "files_entries",
        json!({"id": id("opentpldir"), "parent_id": id("openrole"), "name": "templates",
            "name_fold": "templates", "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "revision": "1", "updated_seq": "1", "mode": "normal",
            "mtime_ms": 1, "kind": "dir"}),
    );
    tables.put(
        "files_entries",
        json!({"id": id("nodetpl"), "parent_id": id("opentpldir"), "name": "node-tpl.md",
            "name_fold": "node-tpl.md", "domain": DOMAIN, "drive_key": "mine/notes",
            "content_id": open_tpl_cid, "size": open_tpl_body.len(),
            "lifecycle": "live", "revision": "1", "updated_seq": "1", "mode": "normal",
            "mtime_ms": 1, "kind": "file"}),
    );
    tables.put(
        "kg_nodes",
        json!({"id": node("nodetpl"), "graph": DOMAIN, "kind": "Resource",
            "title": "Node Private Template", "description": "",
            "properties": {"$locator": {"locator": format!("files:{DOMAIN}/{}", id("nodetpl"))}},
            "lifecycle": "active", "revision": "1", "lifecycle_revision": "1"}),
    );
    tables.put(
        "kg_file_refs",
        json!({"entry_id": id("nodetpl"), "graph": DOMAIN, "node_id": node("nodetpl"),
            "node_kind": "Resource"}),
    );
    tables.put(
        "kg_node_tags",
        json!({"id": "nodetpl/private", "graph": DOMAIN, "node_id": node("nodetpl"),
            "tag_id": id("tprivate")}),
    );

    let source = Source {
        database: DOMAIN.to_owned(),
        replica: Arc::clone(&tables) as _,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let layout = Layout::under(&dir.path().join("files"));
    let open = {
        let (source, layout) = (source.clone(), layout.clone());
        move || Files::new(URL, source.clone(), None, &layout).map_err(|e| e.to_string())
    };
    open()
        .expect("files")
        .stage_bytes(open_tpl_body)
        .expect("stage open template");
    let files = FilesModule::new(vec![FilesBinding {
        server: URL.to_owned(),
        domain: DOMAIN.to_owned(),
        open: Arc::new(open),
    }]);
    let door = files.door(Some(&dir.path().join("private.db")));

    let open_vault = format!("{}-open-role", vault());
    let all_vaults = vec![vault(), open_vault.clone()];

    // Attach a real ShellLink with `vault_default_templates` so `WindowVaults`
    // supplies the configured default template end to end.
    let link = crate::shell::ShellLink::new();
    let reservation = link.reserve().expect("reserve");
    let (tx_in, rx_in) = tokio::sync::mpsc::unbounded_channel();
    let (tx_out, _rx_out) = tokio::sync::mpsc::unbounded_channel();
    let attach = json!({
        "type": "attach",
        "wire": keeper_wire_api::WIRE_V1,
        "modules": ["notes"],
        "domains": [],
        "vaults": all_vaults,
        "vault_default_templates": { open_vault.clone(): "node-tpl.md" },
    });
    tx_in
        .send(serde_json::to_vec(&attach).expect("attach json"))
        .expect("send attach");
    link.attach_lines(
        reservation,
        rx_in,
        tx_out,
        std::time::Duration::from_secs(2),
    )
    .await
    .expect("attach_lines");
    let window_vaults: Arc<dyn NotesVaults> = Arc::new(crate::ports::WindowVaults(link));
    assert_eq!(
        window_vaults.default_template(&open_vault).as_deref(),
        Some("node-tpl.md")
    );

    let creates = Arc::new(AtomicUsize::new(0));
    // Replica-less window: `NotesDoor` has empty `sources`, matching daemon mode.
    let window_shut = Arc::new(NotesDoor {
        door: door.clone(),
        server: URL.to_owned(),
        sources: Vec::new(),
        role_subfolder: None,
    });
    let notes = NotesModule::new(
        Arc::new(RecordingVault {
            creates: Arc::clone(&creates),
            vaults: all_vaults.clone(),
        }),
        {
            let all_vaults = all_vaults.clone();
            Arc::new(move || all_vaults.clone())
        },
    )
    .behind(window_shut);

    let domain = DomainRef::new(URL, DOMAIN);
    let policy = WirePolicy {
        domains: vec![domain.clone()],
        writes: WriteMode::Apply,
        ..WirePolicy::closed(Listener::App)
    };
    let host = GraphWireHost::new(
        move || policy.clone(),
        vec![HeldDomain {
            domain: domain.clone(),
            source,
        }],
        |_| Ok(()),
        dir.path().to_path_buf(),
        Arc::new(keeper_runtime::system_now_ms),
    )
    .with_vaults(move || all_vaults.clone())
    .with_drives({
        let open_vault = open_vault.clone();
        move |v| {
            let subfolder = if v == open_vault {
                "OpenRole"
            } else {
                "SecretRole"
            };
            Some(VaultPlace {
                domain: domain.clone(),
                drive: "notes".to_owned(),
                subfolder: subfolder.to_owned(),
                default_template: window_vaults.default_template(v),
            })
        }
    })
    .behind(door);
    let info = AppInfo {
        version: "test".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (runtime, _) =
        Runtime::build(info, vec![Arc::new(notes) as Arc<dyn Module>]).expect("runtime");
    let wire = runtime.wire_dispatcher(Arc::new(host));

    for (i, (label, input)) in [
        (
            "private role root without dest or template",
            json!({"vault": vault(), "title": "New Note"}),
        ),
        (
            "private role root with explicit dest",
            json!({"vault": vault(), "title": "New Note", "dest": "sub/nested"}),
        ),
        (
            "private role root with explicit template",
            json!({"vault": vault(), "title": "New Note", "template": "open.md"}),
        ),
        (
            "open role folder with graph-only private default_template",
            json!({"vault": open_vault, "title": "From Default Template"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let err = wire
            .call(Door::Cli, &format!("c{i}"), "notes.create", input)
            .await
            .expect_err(label);
        assert_eq!(err.code, ErrorCode::Refused, "{label}: {err}");
        assert_eq!(err.reason, "private", "{label}: {err}");
    }
    assert_eq!(
        creates.load(Ordering::SeqCst),
        0,
        "notes.create must be refused by daemon host before reaching window vault"
    );
}

/// Mixed open + private `context.evidence_snapshot` through `Lesser` and
/// `keeper_notes::evidence::assemble`: removing a snapshot-only private node
/// also removes its linked file, edges, and citing memories so the snapshot
/// remains valid and returns all open evidence intact.
#[tokio::test(flavor = "multi_thread")]
async fn mixed_evidence_snapshot_assembles_open_items_without_private_references() {
    let world = World::new();
    let open_node = id("evopennode");
    let snap_priv_node = id("evprivnode");
    let open_entry = id("evopenentry");
    let snap_priv_entry = id("evpriventry");
    let open_body = "Harbour timetable opens at dawn";
    let open_cid = format!("sha256:{:x}", Sha256::digest(open_body));
    let open_chunk = &keeper_notes::chunk::chunk_body(open_body)[0];
    let open_input = keeper_notes::chunk::embedding_text("Harbour", open_chunk);
    let priv_body = "Harbour internal draft without inline hash";
    let priv_cid = format!("sha256:{:x}", Sha256::digest(priv_body));
    let priv_chunk = &keeper_notes::chunk::chunk_body(priv_body)[0];
    let priv_input = keeper_notes::chunk::embedding_text("Secret", priv_chunk);

    let profile = keeper_notes::derivation::V1;
    let budget = keeper_files_api::evidence::MAX_BUDGET;
    let snapshot = json!({
        "version": 1,
        "domain": DOMAIN,
        "revision": "1".repeat(64),
        "partition": "default",
        "profile": profile,
        "query_enabled": false,
        "max_tokens": budget,
        "graph": {
            "domain": DOMAIN,
            "revision": "00000000-0000-4000-8000-000000000001",
            "nodes": [
                {"id": open_node, "revision": "1", "kind": "Concept", "title": "Harbour", "description": "Open schedule", "tags": ["work"]},
                {"id": snap_priv_node, "revision": "1", "kind": "Concept", "title": "Secret", "description": "Confidential", "tags": ["private"]},
                {"id": node("folder"), "revision": "1", "kind": "Collection", "title": "Folder", "description": "words-folder", "tags": []}
            ],
            "edges": [
                {"id": id("evepriv"), "revision": "1", "from_id": node("folder"), "to_id": snap_priv_node, "type": "contains"},
                {"id": id("eveopen"), "revision": "1", "from_id": node("folder"), "to_id": open_node, "type": "contains"}
            ],
            "vocabulary": []
        },
        "files": [
            {
                "entry_id": open_entry,
                "node_id": open_node,
                "source": {
                    "partition": "default", "profile": profile, "excerpt": open_body,
                    "citation": {"domain": DOMAIN, "entry_id": open_entry, "revision": "1", "content_id": open_cid, "byte_start": 0, "byte_end": open_body.len()}
                },
                "manifest": {
                    "version": 1, "domain": DOMAIN, "partition": "default", "entry_id": open_entry,
                    "revision": "1", "content_id": open_cid, "title": "Harbour", "profile": profile,
                    "can_publish": false,
                    "bindings": [{"ordinal": 1, "byte_start": 0, "byte_end": open_body.len(),
                        "input_digest": format!("{:x}", Sha256::digest(open_input)),
                        "status": "missing", "vector_digest": null, "vector": null}]
                }
            },
            {
                "entry_id": snap_priv_entry,
                "node_id": snap_priv_node,
                "source": {
                    "partition": "default", "profile": profile, "excerpt": priv_body,
                    "citation": {"domain": DOMAIN, "entry_id": snap_priv_entry, "revision": "1", "content_id": priv_cid, "byte_start": 0, "byte_end": priv_body.len()}
                },
                "manifest": {
                    "version": 1, "domain": DOMAIN, "partition": "default", "entry_id": snap_priv_entry,
                    "revision": "1", "content_id": priv_cid, "title": "Secret", "profile": profile,
                    "can_publish": false,
                    "bindings": [{"ordinal": 1, "byte_start": 0, "byte_end": priv_body.len(),
                        "input_digest": format!("{:x}", Sha256::digest(priv_input)),
                        "status": "missing", "vector_digest": null, "vector": null}]
                }
            }
        ],
        "memories": [
            {
                "id": "00000000-0000-4000-8000-000000000010",
                "kind": "preference",
                "topic": "harbour",
                "statement": "Open harbour note.",
                "citation": {"entry_id": open_entry, "revision": "1", "content_id": open_cid, "byte_start": 0, "byte_end": 7}
            },
            {
                "id": "00000000-0000-4000-8000-000000000011",
                "kind": "preference",
                "topic": "harbour",
                "statement": "Private harbour memory.",
                "citation": {"entry_id": snap_priv_entry, "revision": "1", "content_id": priv_cid, "byte_start": 0, "byte_end": 7}
            }
        ]
    });
    *world
        .tables
        .remote
        .lock()
        .unwrap_or_else(PoisonError::into_inner) =
        vec![snapshot.as_object().expect("snapshot object").clone()];

    let source = Source {
        database: DOMAIN.to_owned(),
        replica: Arc::clone(&world.tables) as _,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let door = keeper_private::Door::unread();
    let lesser = door.source(URL, &source);
    let rows = lesser
        .replica
        .remote_query("context.evidence_snapshot", json!({}))
        .expect("lesser remote_query");
    assert_eq!(rows.len(), 1, "one filtered snapshot row");
    let filtered_row = Value::Object(rows.into_iter().next().expect("row"));
    let filtered_str = filtered_row.to_string();
    assert!(
        !filtered_str.contains("words-folder"),
        "veiled folder description must be stripped before assembly: {filtered_str}"
    );

    let request = keeper_files_api::evidence::Request::Assemble {
        query: "harbour".to_owned(),
        limit: 5,
        budget,
    };
    let packet = keeper_notes::evidence::assemble(DOMAIN, EXECUTION, &request, filtered_row)
        .expect("mixed snapshot must assemble cleanly for open items");
    let said = json!(packet).to_string();
    assert!(
        said.contains(&open_entry) && said.contains("Harbour timetable"),
        "open evidence item missing: {said}"
    );
    assert!(
        said.contains("Open harbour note."),
        "open memory missing: {said}"
    );
    for forbidden in [
        snap_priv_node.as_str(),
        snap_priv_entry.as_str(),
        "Confidential",
        "Private harbour memory.",
        "Harbour internal draft",
        "words-folder",
    ] {
        assert!(!said.contains(forbidden), "forbidden {forbidden}: {said}");
    }
}
