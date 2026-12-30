//! A drive's notes with their titles, tags and dates on their nodes (graph-modules
//! E06 S3), over a real vault folder and a real on-disk replica. Edits go
//! through keeper's own graph module to a server that judges them by the
//! contract's rules (`keeper_testkit::graph`). [`World::synced`] stands for the
//! drive's write-back, which the drive's own tests hold. The fixture is
//! fictional.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph::ui::{DocumentFacts, DocumentRules};
use keeper_notes::node_facts;
use keeper_notes::vm::NoteFieldsReq;
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_runtime_api::BoxFuture;
use keeper_testkit::graph::GraphServer;
use serde_json::{json, Map, Value};

use super::*;
use crate::core_ipc::CoreError;
use crate::notes_nodes::{self, content_of, Place};
use crate::notes_vault::bench::Bench;
use crate::notes_vault::VaultConfig;

const DB: &str = "work";
const SERVER: &str = "https://hq.example";

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

fn upsert(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

/// Keeper's operations over the world's own runtime.
struct Runs(keeper_runtime::LocalDispatcher);

impl notes_nodes::Map for Runs {
    fn call(
        &self,
        operation: &'static str,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, CoreError>> {
        Box::pin(async move {
            let answer = self.0.call(operation, input).await;
            answer.map_err(|error| CoreError::from(&error))
        })
    }
}

/// The files of the drive, by entry, as they lie in its folder.
struct Disk {
    drive: PathBuf,
    server: Arc<GraphServer>,
}

impl keeper_graph_api::EntryTexts for Disk {
    fn text(&self, _: &str, _: &str, entry: &str, _: u64) -> keeper_graph_api::EntryText {
        let (mut names, mut at) = (Vec::new(), entry.to_owned());
        while at != id(E + DRIVE) {
            let row = "SELECT parent_id, name FROM files_entries WHERE id = ?1";
            let row = &json!(self.server.query(row, &[json!(at)]).expect("read"))[0];
            names.push(row["name"].as_str().expect("a name").to_owned());
            at = row["parent_id"].as_str().expect("a folder").to_owned();
        }
        let path = names
            .iter()
            .rev()
            .fold(self.drive.clone(), |at, name| at.join(name));
        match std::fs::read_to_string(path) {
            Ok(text) => keeper_graph_api::EntryText::Text(text),
            Err(error) => keeper_graph_api::EntryText::Unreadable(error.to_string()),
        }
    }
}

/// What a document says, as far as these tests write one: the composition
/// root's reader is held to the format by its own tests.
fn reads(path: &str, text: &str, _: &DocumentRules) -> DocumentFacts {
    let (fm, at) = Frontmatter::parse(text);
    let mut facts = DocumentFacts::default();
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_end_matches(".md");
    facts.title = naming::note_title(fm.as_string("title"), &text[at..], stem);
    facts.description = fm.as_string("description").map(str::to_owned);
    facts.tags = tags::normalise_all(fm.as_list("tags").iter().flatten().map(String::as_str))
        .into_iter()
        .collect::<BTreeSet<_>>();
    let known = ["title", "description", "tags"];
    let extra: Map<String, Value> = fm
        .keys()
        .filter(|key| !known.contains(key))
        .filter_map(|key| Some((key.to_owned(), json!(fm.get(key)?.index_string()))))
        .collect();
    if !extra.is_empty() {
        facts
            .properties
            .insert("okf:extra".to_owned(), json!(extra));
    }
    facts
}

struct World {
    bench: Bench,
    replica: Arc<dyn Replica>,
    server: Arc<GraphServer>,
    map: Runs,
    /// Entry ids given, by the path in the vault, with each one's revision.
    entries: BTreeMap<String, (u32, u32)>,
    next: u32,
    /// The folder of the drive the vault is.
    top: u32,
    /// The events of the drive so far, as `GraphServer` counts the graph's.
    drive: std::sync::atomic::AtomicU32,
    _dir: tempfile::TempDir,
}

const DRIVE: u32 = 2;
const WIKI: u32 = 3;
const E: u32 = 5_000;

impl World {
    /// The drive `main` with its vault in `wiki`, both on the map, and `files`
    /// in the vault before keeper is started.
    async fn new(files: &[(&str, &str)]) -> Self {
        Self::of("wiki", files).await
    }

    /// The same where the vault is the drive's folder `folder`, or all of it.
    async fn of(folder: &str, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let home = dir.path().canonicalize().expect("canonical");
        std::fs::create_dir_all(home.join("main/wiki")).expect("a drive");
        let root = home
            .join("main")
            .join(folder)
            .components()
            .collect::<PathBuf>();
        std::fs::create_dir_all(&root).expect("a vault");
        for (rel, text) in files {
            let file = root.join(rel);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
            std::fs::write(file, text).expect("written");
        }
        let vault = Vault {
            id: format!("files-{}", crate::ids::new_ulid()),
            name: "main".to_owned(),
            root,
            local_path: home.join("main"),
            config: VaultConfig {
                subfolder: folder.to_owned(),
                ..VaultConfig::default()
            },
            excludes: Arc::new(keeper_folder::exclude::ExcludeSet::new(&[]).expect("excludes")),
        };
        let replica = crate::hq_ipc::replica_for_test(ReplicaSpec {
            database: DB.to_owned(),
            path: home.join("replica.sqlite"),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        });
        let server = GraphServer::new(Arc::clone(&replica), DB, "ana", "dev1");
        let map = Self::composed(&home, &server);
        notes_nodes::placed_at(
            &vault,
            Place {
                server: SERVER.to_owned(),
                domain: DB.to_owned(),
                drive: "main".to_owned(),
            },
        );
        let mut world = Self {
            bench: Bench::open(vault).await,
            replica,
            server,
            map,
            entries: BTreeMap::new(),
            next: 100,
            top: if folder.is_empty() { DRIVE } else { WIKI },
            drive: std::sync::atomic::AtomicU32::new(0),
            _dir: dir,
        };
        world.seeded();
        for (rel, _) in files {
            world.synced(rel);
        }
        world
    }

    fn composed(state: &Path, server: &Arc<GraphServer>) -> Runs {
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(server) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let texts = Arc::new(Disk {
            drive: state.join("main"),
            server: Arc::clone(server),
        });
        let module = GraphModule::composed(
            GraphConfig {
                state: state.to_path_buf(),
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
                source: Ok(source),
            }],
            Some(reads),
            None,
            Some(texts),
        );
        let info = keeper_runtime::AppInfo {
            version: "test".into(),
            build: "test".into(),
            snapshot_digest: String::new(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let built = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]);
        Runs(built.expect("starts").1)
    }

    fn vault(&self) -> &Vault {
        &self.bench.vault
    }

    fn seeded(&self) {
        let drives = json!([{"name": "main", "root_id": id(E + DRIVE)}]);
        let by = |mut row: Value| {
            row["author_actor"] = json!("server");
            row["author_client"] = json!("server");
            row
        };
        let mut rows = vec![upsert(
            "files_head",
            by(
                json!({"id": DB, "domain": DB, "seq": "1", "event_id": "e", "digest": "",
                "drives": drives.to_string()}),
            ),
        )];
        let node = |n: u32, title: &str, properties: Value| {
            let row = json!({"graph": DB, "id": id(n), "kind": "Collection", "title": title,
                "description": null, "description_source_id": null,
                "properties": properties.to_string(), "lifecycle": "active",
                "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
                "created_event_id": "e", "updated_event_id": "e"});
            upsert("kg_nodes", by(row))
        };
        rows.push(node(1, DB, json!({"okf:profile_version": 5})));
        for (n, parent, name) in [(DRIVE, DRIVE, "main"), (WIKI, DRIVE, "wiki")] {
            let names = format!("files:{DB}/{}", id(E + n));
            rows.push(node(n, name, json!({"okf:directory": names})));
            rows.push(upsert(
                "kg_edges",
                by(json!({"graph": DB, "id": id(900 + n),
                    "from_id": id(if n == DRIVE { 1 } else { parent }), "to_id": id(n),
                    "type": "contains", "properties": "{}", "lifecycle": "active",
                    "revision": "1", "created_event_id": "e", "updated_event_id": "e"})),
            ));
            rows.push(upsert(
                "kg_file_refs",
                json!({"entry_id": id(E + n), "graph": DB, "node_id": id(n),
                    "node_kind": "Collection"}),
            ));
            rows.push(self.entry(E + n, E + parent, name, None, 1, "dev1"));
        }
        self.commit(rows);
    }

    /// An entry's row: a file when it holds something.
    fn entry(
        &self,
        n: u32,
        parent: u32,
        name: &str,
        held: Option<(&str, i64)>,
        revision: u32,
        client: &str,
    ) -> RowOp {
        // After every event of the graph up to now, and before its next.
        let at = self.drive.fetch_add(1, AtomicOrdering::SeqCst);
        let last = self
            .server
            .events()
            .last()
            .map(|event| event.event.id.clone());
        let last = last.unwrap_or_else(|| format!("01JH{:022}", 0));
        let event = format!("{last}.{at:06}");
        upsert(
            "files_entries",
            json!({"id": id(n), "domain": DB, "drive_key": format!("{DB}/main"),
                "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
                "kind": if held.is_some() { "file" } else { "dir" },
                "content_id": held.map(|(content, _)| content), "size": 1, "media_type": null,
                "mtime_ms": held.map(|(_, at)| at), "mode": "normal",
                "revision": revision.to_string(), "lifecycle": "live", "created_event_id": "e",
                "updated_event_id": event, "updated_seq": "1", "author_actor": "ana",
                "author_client": client}),
        )
    }

    /// The drive takes the file at `rel` as it is here.
    fn synced(&mut self, rel: &str) {
        self.synced_by(rel, "dev1");
    }

    /// Commits `rows`, and waits until the replica has said so: its state is
    /// published just after the commit returns, and until then the map answers
    /// that nothing moved.
    fn commit(&self, rows: Vec<RowOp>) {
        let before = self.replica.state().rows;
        self.replica.mutate(rows).expect("committed");
        let started = std::time::Instant::now();
        while self.replica.state().rows == before {
            assert!(started.elapsed() < Duration::from_secs(10), "published");
            std::thread::yield_now();
        }
    }

    /// The file at `rel` is the version device `client` gave the drive.
    fn synced_by(&mut self, rel: &str, client: &str) {
        let bytes = std::fs::read(self.vault().root.join(rel)).expect("the file");
        self.holds(rel, &bytes, client);
    }

    /// The drive has `bytes` at `rel` from device `client`, whatever lies there
    /// here.
    fn holds(&mut self, rel: &str, bytes: &[u8], client: &str) {
        let file = self.vault().root.join(rel);
        let at = std::fs::metadata(&file).and_then(|meta| meta.modified());
        let at = at.expect("a time").duration_since(std::time::UNIX_EPOCH);
        let at = i64::try_from(at.expect("a time").as_millis()).expect("a time");
        let (folder, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        let parent = self.folder(folder, client);
        let mut rows = Vec::new();
        let (n, revision) = match self.entries.get(rel) {
            Some((n, revision)) => (*n, revision + 1),
            None => {
                self.next += 1;
                (E + self.next, 1)
            }
        };
        self.entries.insert(rel.to_owned(), (n, revision));
        let content = content_of(bytes);
        rows.push(self.entry(n, parent, name, Some((&content, at)), revision, client));
        self.commit(rows);
    }

    /// The entry of the folder `rel` of the vault, made with those above it.
    fn folder(&mut self, rel: &str, client: &str) -> u32 {
        if rel.is_empty() {
            return E + self.top;
        }
        if let Some((n, _)) = self.entries.get(rel) {
            return *n;
        }
        let (above, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        let above = self.folder(above, client);
        self.next += 1;
        let n = E + self.next;
        self.entries.insert(rel.to_owned(), (n, 1));
        let made = self.entry(n, above, name, None, 1, client);
        self.commit(vec![made]);
        n
    }

    /// The drive has the file of `from` at `to` now.
    fn moved(&mut self, from: &str, to: &str) {
        let held = self.entries.remove(from).expect("an entry");
        self.entries.insert(to.to_owned(), held);
        self.synced(to);
    }

    /// The file of `from` lies at `to` now, here and on the drive.
    async fn carried(&mut self, from: &str, to: &str) {
        let root = self.vault().root.clone();
        std::fs::rename(root.join(from), root.join(to)).expect("carried");
        self.bench.look(&[from, to]).await;
        self.moved(from, to);
        self.told().await;
    }

    /// As the import makes a node: what the file says of itself, all of it.
    async fn imported(&mut self, rel: &str) -> String {
        let text = self.text(rel);
        let entry = id(self.entries[rel].0);
        let edit = json!({"kind": "add_entry", "entry_id": entry, "text": text});
        let answer = self.edit(edit).await;
        self.told().await;
        answer["created_node"].as_str().expect("a node").to_owned()
    }

    async fn edit(&self, edit: Value) -> Value {
        let input = json!({"target": {"server": SERVER, "domain": DB}, "edit": edit});
        let answer = notes_nodes::Map::call(&self.map, "graph.edit", input).await;
        let answer = answer.expect("an answer");
        assert_eq!(answer["ok"], true, "{answer}");
        answer
    }

    /// One round of the map's, and the index laid out by it.
    async fn told(&mut self) {
        notes_nodes::round(&self.map, &self.bench.vault).await;
        self.bench.lay().await;
    }

    /// [`World::told`] when everything held still, twice: what the first round
    /// sent is in the second's answer.
    async fn settled(&mut self) {
        for _ in 0..2 {
            notes_nodes::hold_still(self.vault());
            self.told().await;
        }
    }

    fn text(&self, rel: &str) -> String {
        std::fs::read_to_string(self.vault().root.join(rel)).expect("the file")
    }

    async fn write(&mut self, rel: &str, text: &str) {
        std::fs::write(self.vault().root.join(rel), text).expect("written");
        self.bench.look(&[rel]).await;
    }

    async fn set(&mut self, note: &str, fields: NoteFieldsReq) -> Result<(), String> {
        let vault = self.vault().clone();
        let set = set_fields(&self.map, &vault, note, &fields, None).await;
        self.bench.lay().await;
        set.map(drop).map_err(|error| error.message)
    }

    /// The operations of every change the server was sent.
    fn sent(&self) -> Vec<Vec<Value>> {
        self.server.changes()
    }

    fn node_row(&self, node: &str) -> Value {
        let rows = self
            .replica
            .query("SELECT * FROM kg_nodes WHERE id = ?1", &[json!(node)])
            .expect("read");
        json!(rows)[0].clone()
    }

    /// An editor on the note, as `notes_open` makes one.
    fn open(&self, note: &str, rel: &str) -> String {
        let text = self.text(rel);
        let rev = notes_vault::content_rev(&text);
        let sub = Arc::new(BodySub {
            vault_id: self.vault().id.clone(),
            note_id: note.to_owned(),
            channel: Channel::new(|_| Ok(())),
            state: Mutex::new(LiveEditor::opened(rel.to_owned(), text, rev)),
            released: Mutex::new(false),
            node: Mutex::new(None),
        });
        register(Some(sub), tauri::async_runtime::spawn(async {}))
    }

    /// The editor saves `body`.
    fn save(&self, editor: &str, body: &str) -> NoteWriteVm {
        let sub = body_sub(editor).expect("an editor");
        let rev = lock_body(&sub).rev.clone();
        save_gated(editor, &sub, self.vault(), body, &rev, None).expect("saved")
    }
}

impl Drop for World {
    fn drop(&mut self) {
        notes_nodes::forget(&self.bench.vault);
    }
}

fn title(text: &str) -> NoteFieldsReq {
    NoteFieldsReq {
        title: Some(text.to_owned()),
        ..NoteFieldsReq::default()
    }
}

/// A block no program would write alike twice: a byte order mark, CRLF line
/// ends, comments, odd quoting and spacing, a list on one line, a key keeper
/// does not know.
const COMMENTED: &str = "\u{feff}---\r\n# mine, do not sort\r\ntitle:   'Sea  lanes'  # old\r\n\
    tags: [ \"Sea\",harbour ]\r\nwind:\r\n    - \"NW: 4\"\r\ncreated: 2024-05-06\r\n\
    pinned: true\r\n---\r\n\r\n# Sea lanes\r\n\r\nSee #tide.\r\n";

/// E06-REQ-09, -11: the title and a tag set together are one change of two
/// operations; the file has the same content id and the same name; the index
/// says what the node says, and undoing it is the server's (INV-4).
#[tokio::test(flavor = "multi_thread")]
async fn a_note_is_retitled_and_retagged_and_its_file_stays_as_it_is() {
    let mut w = World::new(&[("2024-05-06-sea-lanes.md", COMMENTED)]).await;
    let rel = "2024-05-06-sea-lanes.md";
    let node = w.imported(rel).await;
    let before = std::fs::read(w.vault().root.join(rel)).expect("bytes");
    let was = w.bench.note(rel);
    assert_eq!((was.title.as_str(), was.on_node()), ("Sea  lanes", true));
    assert_eq!(was.tags, ["harbour", "sea", "tide"]);
    assert!(was.has_flag("pinned"), "the file's own key");
    let sent = w.sent().len();

    let fields = NoteFieldsReq {
        title: Some("Tides".to_owned()),
        add_tags: vec!["Night/Watch".to_owned()],
        ..NoteFieldsReq::default()
    };
    w.set(&was.id, fields).await.expect("set");
    assert_eq!(w.sent().len(), sent + 1, "one change");
    assert_eq!(w.sent()[sent].len(), 2, "of two operations");
    let after = std::fs::read(w.vault().root.join(rel)).expect("bytes");
    assert_eq!(content_of(&after), content_of(&before));
    let note = w.bench.note(rel);
    assert_eq!(
        (note.id.as_str(), note.title.as_str()),
        (was.id.as_str(), "Tides")
    );
    assert_eq!(note.tags, ["harbour", "night/watch", "sea", "tide"]);

    let fields = NoteFieldsReq {
        remove_tags: vec!["sea".to_owned()],
        description: Some("What the water does.".to_owned()),
        ..NoteFieldsReq::default()
    };
    w.set(&was.id, fields).await.expect("set");
    let query = |text: &str| {
        let parsed = query::parse(text).expect("a query");
        query::eval(&parsed, &w.bench.note(rel), &mut String::new, 0)
    };
    assert!(query("tag:night") && query("text:tides") && query("tag:tide"));
    assert!(!query("tag:sea") && !query("text:\"sea  lanes\""));
    assert!(query("date:created=2024-05-06"));

    let event = w.server.events().last().expect("an event").event.id.clone();
    let undo = json!({"target": {"server": SERVER, "domain": DB}, "event_id": event});
    let undone = notes_nodes::Map::call(&w.map, "graph.reverse", undo).await;
    assert_eq!(undone.expect("an answer")["ok"], true);
    w.told().await;
    assert!(w.bench.note(rel).tags.contains(&"sea".to_owned()));
    let after = std::fs::read(w.vault().root.join(rel)).expect("bytes");
    assert_eq!(after, before);
    assert_eq!(w.node_row(&node)["title"], "Tides");
    // Nothing of it goes back into the file by itself.
    w.settled().await;
    assert_eq!(
        std::fs::read(w.vault().root.join(rel)).expect("bytes"),
        before
    );

    let refused = w.set(&was.id, title("   ")).await;
    assert_eq!(refused, Err("A note needs a title.".to_owned()));
}

/// E06-REQ-09, offline: the edit is kept and shown as set, also by the next run
/// of keeper; it is sent when the device is online.
#[tokio::test(flavor = "multi_thread")]
async fn a_title_set_offline_is_shown_and_sent_later() {
    let mut w = World::new(&[("a.md", "---\ntitle: Old\n---\nText.\n")]).await;
    w.imported("a.md").await;
    w.server.set_online(false);
    let note = w.bench.note("a.md").id;
    w.set(&note, title("New")).await.expect("kept");
    let shown = NoteNodeVm::of(&w.bench.note("a.md")).expect("a node");
    assert_eq!((shown.title.as_str(), shown.waiting), ("New", true));

    // The next run lays its index out before it reaches the map at all.
    let vault = w.vault().clone();
    notes_nodes::forget(&vault);
    w.bench.start().await;
    assert_eq!(w.bench.note("a.md").title, "New");

    w.server.set_online(true);
    let resume = json!({"target": {"server": SERVER, "domain": DB}});
    let resumed = notes_nodes::Map::call(&w.map, "graph.resume", resume).await;
    resumed.expect("sent");
    notes_nodes::placed_at(
        &vault,
        Place {
            server: SERVER.to_owned(),
            domain: DB.to_owned(),
            drive: "main".to_owned(),
        },
    );
    w.told().await;
    let shown = NoteNodeVm::of(&w.bench.note("a.md")).expect("a node");
    assert_eq!((shown.title.as_str(), shown.waiting), ("New", false));
    assert_eq!(w.text("a.md"), "---\ntitle: Old\n---\nText.\n");
}

fn create(vault: &Vault, req: NoteCreateReq, seed: &seed::Seed) -> NoteRefVm {
    create_note(vault, &req, seed, None, &mut Vec::new()).expect("a note")
}

fn asked() -> NoteCreateReq {
    NoteCreateReq {
        title: None,
        body: None,
        template: None,
        dest: None,
        tags: Vec::new(),
        space: None,
        space_vault_id: None,
    }
}

/// E06-REQ-10: a new note, one from a template and a quick capture are their
/// text alone, from the first byte; each has a node with its title and tags once
/// the drive has the file, and one change made it.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_note_is_its_text_alone_and_its_node_has_the_rest() {
    let template = "---\nid: 01JFT000000000000000000001\ntags: [template, brief]\n---\n\
        # {{title}}\n{{cursor}}Agenda\n";
    let mut w = World::new(&[("templates/brief.md", template)]).await;
    w.told().await;
    let vault = w.vault().clone();
    let plain = create(
        &vault,
        NoteCreateReq {
            title: Some("Shopping".to_owned()),
            tags: vec!["Home".to_owned()],
            ..asked()
        },
        &seed::Seed::default(),
    );
    let templated = create(
        &vault,
        NoteCreateReq {
            title: Some("Launch".to_owned()),
            template: Some("brief.md".to_owned()),
            ..asked()
        },
        &seed::Seed::default(),
    );
    let captured = create(
        &vault,
        NoteCreateReq {
            body: Some("# A thought\nmore".to_owned()),
            ..asked()
        },
        &seed::capture(Some("inbox")),
    );
    assert_eq!(w.text(&plain.path), "");
    assert_eq!(w.text(&templated.path), "# Launch\nAgenda\n");
    assert_eq!(take_caret(&templated.id), Some(9), "in the text itself");
    assert_eq!(w.text(&captured.path), "# A thought\nmore");

    let all = [
        (&plain, "Shopping", vec!["home"]),
        (&templated, "Launch", vec!["brief"]),
        (&captured, "A thought", vec!["inbox"]),
    ];
    // At once, before its drive has heard of it.
    for (note, title, tags) in &all {
        w.bench.look(&[&note.path]).await;
        let entry = w.bench.note(&note.path);
        assert_eq!((&entry.id, entry.title.as_str()), (&note.id, *title));
        assert_eq!(&entry.tags, tags);
    }
    assert!(w.bench.note(&captured.path).has_flag("capture"));
    let from = template_update::provenance_from_index(&w.bench.note(&templated.path).fields);
    assert_eq!(from.path.as_deref(), Some("templates/brief.md"));
    assert_eq!(from.id.as_deref(), Some("01JFT000000000000000000001"));

    w.settled().await;
    assert!(
        w.sent().is_empty(),
        "no node before its file is in the drive"
    );
    for (note, _, _) in &all {
        w.synced(&note.path);
    }
    w.settled().await;
    assert_eq!(w.sent().len(), 3, "one change each: {:?}", w.sent());
    for (note, title, tags) in &all {
        let entry = w.bench.note(&note.path);
        assert_eq!(entry.id, id(w.entries[&note.path].0), "its entry's id");
        assert_eq!(entry.title, *title);
        assert_eq!(&entry.tags, tags);
        assert!(!entry.has_flag("unstable_identity"));
        let shown = NoteNodeVm::of(&entry).expect("a node");
        assert!(!shown.waiting);
        // What it was opened under goes on finding it.
        let snapshot = notes_vault::snapshot(&vault.id).expect("an index");
        assert_eq!(snapshot.by_id(&note.id).map(|e| &e.path), Some(&note.path));
    }
    assert!(w.bench.note(&captured.path).has_flag("capture"));
    assert_eq!(w.text(&templated.path), "# Launch\nAgenda\n");
}

/// What only a file can hold is in the file: a pin a space asks for, and a key
/// of a template's own. Its title and tags are not beside it.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_no_node_holds_is_written_into_the_file() {
    let template = "---\nstatus: draft\ndescription: One line\n---\nAgenda\n";
    let mut w = World::new(&[("templates/brief.md", template)]).await;
    w.told().await;
    let vault = w.vault().clone();
    let pinned = seed::Seed {
        pinned: true,
        ..seed::Seed::default()
    };
    let req = NoteCreateReq {
        title: Some("Launch".to_owned()),
        template: Some("brief.md".to_owned()),
        ..asked()
    };
    let note = create(&vault, req, &pinned);
    assert_eq!(
        w.text(&note.path),
        "---\npinned: true\nstatus: draft\n---\n\nAgenda\n"
    );
    w.bench.look(&[&note.path]).await;
    let entry = w.bench.note(&note.path);
    assert!(entry.has_flag("pinned"));
    assert_eq!(entry.fields["status"], "draft");
    assert_eq!(entry.fields["description"], "One line");
}

/// Today's journal is its text as well, at the place its path says.
#[tokio::test(flavor = "multi_thread")]
async fn a_journal_page_is_its_text_alone() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let req = NoteCreateReq {
        title: Some("2026-12-23".to_owned()),
        ..asked()
    };
    let rel = "journal/2026-12-23.md";
    let note = create_journal(&vault, rel, &req).expect("a page");
    assert_eq!(
        (note.path.as_str(), w.text(rel)),
        (rel, "# 2026-12-23\n".to_owned())
    );
    w.synced(rel);
    w.settled().await;
    assert_eq!(w.sent().len(), 1);
    w.bench.look(&[rel]).await;
    assert_eq!(w.bench.note(rel).title, "2026-12-23");
}

/// A new note takes its title from the first line that is typed, as ever: on
/// its node, once it holds still, and never in the file. A title somebody gave
/// stays whatever the heading says.
#[tokio::test(flavor = "multi_thread")]
async fn a_title_follows_its_heading_on_the_node() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let note = create(&vault, asked(), &seed::Seed::default());
    assert_eq!(note.title, UNTITLED);
    // As every new note, until its editor is closed.
    remember_pristine(None, &vault, &note);
    w.bench.look(&[&note.path]).await;
    let editor = w.open(&note.id, &note.path);
    w.save(&editor, "# Sea\n");
    w.synced(&note.path);
    w.bench.look(&[&note.path]).await;
    assert_eq!(w.bench.note(&note.path).title, "Sea");
    w.told().await;
    assert!(w.sent().is_empty(), "still being typed");
    w.settled().await;
    assert_eq!(w.sent().len(), 1, "one change made it: {:?}", w.sent());
    let entry = w.bench.note(&note.path);
    assert_eq!(
        entry.id, note.id,
        "it is open under the id it was made with"
    );
    assert_eq!(entry.title, "Sea");

    // Typed on: three saves, one change when it holds still.
    assert_eq!(w.text(&note.path), "# Sea\n", "no block came with its node");
    for body in ["# Sea l\n", "# Sea lane\n", "# Sea lanes\n"] {
        w.save(&editor, body);
        w.bench.look(&[&note.path]).await;
        w.told().await;
    }
    assert_eq!(w.bench.note(&note.path).title, "Sea lanes");
    assert_eq!(w.sent().len(), 1);
    w.settled().await;
    assert_eq!(w.sent().len(), 2);
    assert_eq!(w.text(&note.path), "# Sea lanes\n");

    w.set(&note.id, title("Charts")).await.expect("set");
    w.save(&editor, "# Another heading\n");
    w.bench.look(&[&note.path]).await;
    w.settled().await;
    assert_eq!(w.bench.note(&note.path).title, "Charts");
    assert_eq!(w.sent().len(), 3);

    // Let go of, it goes by its entry's id, and answers to both.
    let marks = tempfile::tempdir().expect("a folder");
    registry::notes_read_mark_set(marks.path(), &note.id, "r1").expect("acknowledged");
    unregister(&editor);
    w.told().await;
    let entry = w.bench.note(&note.path);
    assert_ne!(entry.id, note.id);
    assert!(
        notes_vault::is_acknowledged(marks.path(), &entry, "r1"),
        "its mark holds"
    );
    assert!(!notes_vault::is_acknowledged(marks.path(), &entry, "r2"));
    assert_eq!(entry.id, id(w.entries[&note.path].0));
    let snapshot = notes_vault::snapshot(&vault.id).expect("an index");
    assert_eq!(snapshot.by_id(&note.id).map(|e| &e.id), Some(&entry.id));
}

/// E06-REQ-14: a note saved ten times is ten versions and no change of the
/// graph; nothing is stamped into the file; the time shown is the tenth's.
#[tokio::test(flavor = "multi_thread")]
async fn ten_saves_are_ten_versions_and_no_change_of_the_graph() {
    let own = "---\ntitle: Log\nupdated: 2020-01-01T00:00:00Z\n---\nStart\n";
    let mut w = World::new(&[("log.md", own)]).await;
    w.imported("log.md").await;
    let sent = w.sent().len();
    let editor = w.open(&w.bench.note("log.md").id, "log.md");
    let mut versions = BTreeSet::new();
    for n in 1..=10 {
        w.save(&editor, &format!("Start\nline {n}\n"));
        w.synced("log.md");
        versions.insert(content_of(w.text("log.md").as_bytes()));
        w.bench.look(&["log.md"]).await;
        w.settled().await;
    }
    assert_eq!(versions.len(), 10);
    assert_eq!(w.entries["log.md"].1, 11);
    assert_eq!(w.sent().len(), sent, "no change of the graph");
    let block = "---\ntitle: Log\nupdated: 2020-01-01T00:00:00Z\n---\n";
    assert_eq!(w.text("log.md"), format!("{block}Start\nline 10\n"));

    // On another device the file is as old as its fetch; its version is not.
    let file = w.vault().root.join("log.md");
    let at = std::time::UNIX_EPOCH + Duration::from_millis(1_800_000_000_123);
    let set = std::fs::File::options().write(true).open(&file);
    set.and_then(|file| file.set_modified(at)).expect("a time");
    w.synced("log.md");
    let fetched = std::time::UNIX_EPOCH + Duration::from_millis(1_900_000_000_000);
    let set = std::fs::File::options().write(true).open(&file);
    set.and_then(|file| file.set_modified(fetched))
        .expect("a time");
    w.bench.look(&["log.md"]).await;
    w.told().await;
    let shown = NoteNodeVm::of(&w.bench.note("log.md")).expect("a node");
    assert_eq!(shown.changed_ms, 1_800_000_000_123);
    unregister(&editor);
}

/// E06-REQ-12: another program changes a file's frontmatter here. Its node is
/// told what the map tells on a save, once the drive has that version; what
/// another device changed is that device's to tell.
#[tokio::test(flavor = "multi_thread")]
async fn a_block_changed_by_another_program_reaches_the_node() {
    let own = |title: &str, more: &str| format!("---\ntitle: {title}\n{more}---\nText.\n");
    let mut w = World::new(&[("a.md", &own("Old", "")), ("b.md", &own("Old", ""))]).await;
    for rel in ["a.md", "b.md"] {
        w.imported(rel).await;
    }
    let sent = w.sent().len();
    w.write("a.md", &own("New", "tags: [sea]\nmood: calm\n"))
        .await;
    w.settled().await;
    assert_eq!(w.sent().len(), sent, "the drive has not this version yet");
    assert_eq!(w.bench.note("a.md").title, "Old");
    w.synced("a.md");
    w.settled().await;
    assert_eq!(w.sent().len(), sent + 1, "{:?}", w.sent());
    let note = w.bench.note("a.md");
    assert_eq!(
        (note.title.as_str(), note.tags),
        ("New", vec!["sea".to_owned()])
    );
    assert_eq!(note.fields["mood"], "calm");

    // A person's own title stays, and what they did not set is taken.
    w.set(&w.bench.note("a.md").id.clone(), title("Mine"))
        .await
        .expect("set");
    w.write("a.md", &own("Newer", "tags: [tide]\nmood: calm\n"))
        .await;
    w.synced("a.md");
    w.settled().await;
    let note = w.bench.note("a.md");
    assert_eq!(
        (note.title.as_str(), note.tags),
        ("Mine", vec!["tide".to_owned()])
    );

    // Another device's change is that device's to tell, and what a person said
    // since is not overwritten with it.
    let b = w.bench.note("b.md").id;
    w.write("b.md", &own("Theirs", "")).await;
    w.synced_by("b.md", "dev2");
    let node = w.bench.note("b.md").fields[node_facts::FIELD_NODE].clone();
    w.edit(json!({"kind": "sync_document", "node_id": node,
        "before": own("Old", ""), "text": own("Theirs", "")}))
        .await;
    w.edit(json!({"kind": "set_fields", "node_id": node, "title": "Old"}))
        .await;
    let sent = w.sent().len();
    w.settled().await;
    assert_eq!(w.sent().len(), sent, "told by the device that made it");
    assert_eq!(w.bench.note("b.md").title, "Old");
    w.set(&b, title("Theirs")).await.expect("set");
    let sent = w.sent().len();
    // Text alone is no news either.
    w.write("b.md", &own("Theirs", "").replace("Text.", "More #sky."))
        .await;
    w.synced("b.md");
    w.settled().await;
    assert_eq!(w.sent().len(), sent);
    assert_eq!(
        w.bench.note("b.md").tags,
        ["sky"],
        "a tag in the text is the note's"
    );
}

/// What this device changed is told though another one wrote more text below it
/// before that, or changed the block itself first. What another device changed
/// is never told from here, however long ago and whatever became of the node.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_this_device_changed_is_told() {
    let own = |title: &str, tag: &str, text: &str| {
        format!("---\ntitle: {title}\ntags: [{tag}]\n---\n{text}\n")
    };
    let mut w = World::new(&[("a.md", &own("Old", "sea", "Text."))]).await;
    w.imported("a.md").await;
    w.write("a.md", &own("Mine", "tide", "Text.")).await;
    w.synced("a.md");
    w.told().await;
    w.write("a.md", &own("Mine", "tide", "More from the phone."))
        .await;
    w.synced_by("a.md", "phone");
    w.settled().await;
    let note = w.bench.note("a.md");
    assert_eq!(
        (note.title.as_str(), &note.tags[..]),
        ("Mine", &["tide".to_owned()][..])
    );

    // Another desktop set a tag in the file and told it; the person took it off
    // again, and typed on over there. This device was away all the while.
    let node = note.fields[node_facts::FIELD_NODE].clone();
    w.write("a.md", &own("Mine", "tide, moon", "Typed on."))
        .await;
    w.edit(json!({"kind": "sync_document", "node_id": node,
        "before": own("Mine", "tide", "Typed on."),
        "text": own("Mine", "tide, moon", "Typed on.")}))
        .await;
    w.edit(json!({"kind": "set_fields", "node_id": node, "remove_tags": ["moon"]}))
        .await;
    w.synced_by("a.md", "dev2");
    let sent = w.sent().len();
    w.settled().await;
    assert_eq!(w.sent().len(), sent);
    assert_eq!(w.bench.note("a.md").tags, ["tide"], "it stays off");

    // Theirs, told by them, and this device's change right over it.
    w.write("a.md", &own("Theirs", "tide", "Typed on.")).await;
    w.synced_by("a.md", "dev2");
    w.edit(json!({"kind": "set_fields", "node_id": node, "title": "Theirs"}))
        .await;
    notes_nodes::ask(&w.map, &w.bench.vault).await;
    w.write("a.md", &own("Here", "wind", "Typed on.")).await;
    w.synced("a.md");
    w.settled().await;
    let note = w.bench.note("a.md");
    assert_eq!(
        (note.title.as_str(), &note.tags[..]),
        ("Here", &["wind".to_owned()][..])
    );
}

/// A note made here and written on by another device before this one saw its
/// entry is the same note, also after a stop: its title and tags are told.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_note_somebody_wrote_on_keeps_what_was_said_of_it() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let req = NoteCreateReq {
        title: Some("Shopping".to_owned()),
        body: Some("Milk\n".to_owned()),
        tags: vec!["home".to_owned()],
        ..asked()
    };
    let note = create(&vault, req, &seed::Seed::default());
    w.bench.look(&[&note.path]).await;
    notes_nodes::forget(&vault);
    std::fs::write(vault.root.join(&note.path), "Milk\nBread\n").expect("fetched");
    w.synced_by(&note.path, "phone");
    w.bench.start().await;
    notes_nodes::placed_at(
        &vault,
        Place {
            server: SERVER.to_owned(),
            domain: DB.to_owned(),
            drive: "main".to_owned(),
        },
    );
    w.told().await;
    assert!(notes_nodes::on_node(&vault, &note.path));
    w.settled().await;
    let entry = w.bench.note(&note.path);
    assert_eq!(
        (entry.title.as_str(), &entry.tags[..]),
        ("Shopping", &["home".to_owned()][..])
    );
    assert_eq!(w.text(&note.path), "Milk\nBread\n");
}

/// D-64: a block may be any program's, so telling its node of it never says that
/// keeper's editor wrote these bytes over the ones that were there.
#[tokio::test(flavor = "multi_thread")]
async fn a_block_that_is_told_says_nothing_of_who_wrote_it() {
    struct Hears<'a>(&'a Runs, Mutex<Vec<Value>>);
    impl notes_nodes::Map for Hears<'_> {
        fn call(
            &self,
            operation: &'static str,
            input: Value,
        ) -> BoxFuture<'_, Result<Value, CoreError>> {
            self.1.lock().expect("held").push(input["edit"].clone());
            self.0.call(operation, input)
        }
    }
    let (was, is) = (
        "---\ntitle: Old\n---\nText.\n",
        "---\ntitle: New\n---\nText.\n",
    );
    let mut w = World::new(&[("a.md", was)]).await;
    w.imported("a.md").await;
    w.write("a.md", is).await;
    w.synced("a.md");
    w.told().await;
    notes_nodes::hold_still(w.vault());
    let hears = Hears(&w.map, Mutex::default());
    notes_nodes::round(&hears, &w.bench.vault).await;
    let heard = hears.1.into_inner().expect("held");
    let told = heard.iter().find(|edit| edit["kind"] == "sync_document");
    let told = told.expect("told");
    assert_eq!(told["text"], is);
    assert_ne!(told["before"], was);
    w.told().await;
    assert_eq!(w.bench.note("a.md").title, "New");
}

/// D-74, D-75: a note of the inbox retitled and tagged in the panel, one with a
/// block of its own and one captured as its text alone, is filed, put back and
/// filed again. The person's words stay on the node, the text's come and go beside
/// them, and not a byte of either file changes.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_panel_set_outlasts_filing_and_its_undo() {
    let own = "---\ntitle: Theirs\ntags: [stale]\nmood: calm\n---\n# Theirs\n";
    let mail = "inbox/new/mail.md";
    let mut w = World::of("", &[(mail, own), ("10-notes/plan.md", "# Plan\n")]).await;
    w.imported("10-notes/plan.md").await;
    w.imported(mail).await;
    let vault = w.vault().clone();
    let asked = NoteCreateReq {
        body: Some("# A thought\nmore\n".to_owned()),
        ..asked()
    };
    let captured = create(&vault, asked, &seed::capture(None)).path;
    assert!(captured.starts_with("inbox/new/"), "{captured}");
    w.bench.look(&[&captured]).await;
    w.synced(&captured);
    w.settled().await;
    let (notes, new) = (w.entries["10-notes"].0, w.entries["inbox/new"].0);
    for (rel, given) in [(mail, vec!["sea", "stale"]), (&captured, vec!["sea"])] {
        let fields = NoteFieldsReq {
            title: Some("Tides".to_owned()),
            add_tags: vec!["sea".to_owned()],
            ..NoteFieldsReq::default()
        };
        w.set(&w.bench.note(rel).id.clone(), fields)
            .await
            .expect("set");
        let bytes = w.text(rel);
        let there = format!("10-notes/{}", rel.rsplit('/').next().expect("a name"));
        for _ in 0..2 {
            w.carried(rel, &there).await;
            let entry = id(w.entries[&there].0);
            let filing = json!({"kind": "file_entry", "entry_id": entry, "folder": id(notes)});
            let filed = w.edit(filing).await;
            assert_eq!(filed.get("note"), None, "{filed}");
            w.settled().await;
            let note = w.bench.note(&there);
            assert_eq!(
                (note.title.as_str(), &note.tags),
                (
                    "Tides",
                    &given.iter().map(|tag| (*tag).to_owned()).collect()
                )
            );
            assert_eq!(w.text(&there), bytes);

            w.carried(&there, rel).await;
            let undo = json!({"kind": "unfile_entry", "entry_id": entry, "folder": id(new),
                "filed": filed["filed"]});
            w.edit(undo).await;
            w.settled().await;
            let note = w.bench.note(rel);
            assert_eq!(
                (note.title.as_str(), &note.tags[..]),
                ("Tides", &["sea".to_owned()][..])
            );
            assert_eq!(w.text(rel), bytes);
        }
    }
}

/// The same while keeper was not running: what was read last is known.
#[tokio::test(flavor = "multi_thread")]
async fn a_block_changed_while_keeper_was_away_is_told_too() {
    let mut w = World::new(&[("a.md", "---\ntitle: Old\n---\nText.\n")]).await;
    w.imported("a.md").await;
    w.bench.look(&["a.md"]).await;
    let sent = w.sent().len();
    let changed = "---\ntitle: New\n---\nText.\n";
    std::fs::write(w.vault().root.join("a.md"), changed).expect("written");
    w.bench.start().await;
    w.synced("a.md");
    w.settled().await;
    assert_eq!(w.sent().len(), sent + 1);
    assert_eq!(w.bench.note("a.md").title, "New");
}

/// E06-REQ-10: a bare note renamed, in keeper or by another program, is the same
/// note while the drive has yet to hear of it, and after.
#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_bare_note_is_the_same_one_all_along() {
    let mut w = World::new(&[("a.md", "Text, and enough of it.\n")]).await;
    let vault = w.vault().clone();
    w.imported("a.md").await;
    let note = w.bench.note("a.md");
    assert_eq!(note.id, id(w.entries["a.md"].0));
    w.set(&note.id, title("Named")).await.expect("set");
    // Pinned as a person pins it: the key is the file's.
    let pin = |text: &str| Some(Frontmatter::set_in(text, "pinned", FieldValue::Bool(true)));
    assert!(amend_block(&vault, "a.md", pin).expect("pinned"));
    w.synced("a.md");
    w.bench.look(&["a.md"]).await;

    notes_vault::rename_note(&vault, "a.md", "b.md").expect("renamed");
    w.bench.look(&["a.md", "b.md"]).await;
    w.told().await;
    let moved = w.bench.note("b.md");
    assert_eq!((&moved.id, moved.title.as_str()), (&note.id, "Named"));
    w.moved("a.md", "b.md");
    w.told().await;
    assert_eq!(w.bench.note("b.md").id, note.id);

    let (from, to) = (vault.root.join("b.md"), vault.root.join("c.md"));
    std::fs::rename(from, to).expect("renamed elsewhere");
    w.bench.look(&["b.md", "c.md"]).await;
    let moved = w.bench.note("c.md");
    assert_eq!((&moved.id, moved.title.as_str()), (&note.id, "Named"));
    assert!(moved.has_flag("pinned"));
    assert_eq!(
        w.text("c.md"),
        "---\npinned: true\n---\nText, and enough of it.\n"
    );
}

/// A note renamed offline has its node after a stop of keeper too, before the
/// drive has heard of the new name: a save writes no block into it.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_renamed_offline_keeps_its_node_over_a_stop() {
    let mut w = World::new(&[("a.md", "Text, and enough of it.\n")]).await;
    let vault = w.vault().clone();
    w.imported("a.md").await;
    let note = w.bench.note("a.md").id;
    w.set(&note, title("Named")).await.expect("set");
    std::fs::rename(vault.root.join("a.md"), vault.root.join("b.md")).expect("renamed");
    w.bench.look(&["a.md", "b.md"]).await;
    for _ in 0..2 {
        notes_nodes::forget(&vault);
        w.bench.start().await;
        let moved = w.bench.note("b.md");
        assert_eq!((&moved.id, moved.title.as_str()), (&note, "Named"));
        notes_nodes::placed_at(
            &vault,
            Place {
                server: SERVER.to_owned(),
                domain: DB.to_owned(),
                drive: "main".to_owned(),
            },
        );
        w.told().await;
    }
    // Nor is the old name free for a new note until the drive has let go of it.
    assert!(notes_nodes::names_in(&vault, "").contains(&"a.md".to_owned()));
    let editor = w.open(&note, "b.md");
    w.save(&editor, "Other text.\n");
    unregister(&editor);
    assert_eq!(w.text("b.md"), "Other text.\n");
    w.moved("a.md", "b.md");
    w.settled().await;
    let moved = w.bench.note("b.md");
    assert_eq!((&moved.id, moved.title.as_str()), (&note, "Named"));
    assert_eq!(notes_nodes::names_in(&vault, ""), ["b.md"]);

    // Moved again and deleted before the drive saw it: what lies at the place
    // the drive still has it at is that file to the drive.
    notes_vault::rename_note(&vault, "b.md", "c.md").expect("renamed");
    std::fs::remove_file(vault.root.join("c.md")).expect("gone");
    notes_nodes::gone(&vault, "c.md");
    assert!(notes_nodes::names_in(&vault, "").contains(&"b.md".to_owned()));
    w.told().await;
    assert!(notes_nodes::on_node(&vault, "b.md") && !notes_nodes::on_node(&vault, "c.md"));
}

/// E06-REQ-13: a drive whose folder is not on the map, and a note without a
/// node: a new note has its block, and a save stamps it, as ever.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_node_the_file_says_it() {
    let own = "---\ntitle: Sea\n---\n# Sea\n";
    let mut w = World::new(&[("a.md", own)]).await;
    let vault = w.vault().clone();
    // On no map yet: nothing was asked.
    let note = create(&vault, asked(), &seed::Seed::default());
    let text = w.text(&note.path);
    assert!(
        text.starts_with(&format!("---\nid: {}\n", note.id)),
        "{text}"
    );
    w.told().await;
    assert!(!w.bench.note("a.md").on_node());
    let editor = w.open(&w.bench.note("a.md").id, "a.md");
    w.save(&editor, "# Sea lanes\n");
    let text = w.text("a.md");
    assert!(
        text.contains("title: Sea lanes\n") && text.contains("updated: "),
        "{text}"
    );
    let refused = w.set(&w.bench.note("a.md").id.clone(), title("X")).await;
    assert!(refused.is_err(), "its block says it");
    w.settled().await;
    assert!(w.sent().is_empty());
    unregister(&editor);
}

/// A new note nobody wrote in goes with its editor, and never had a node.
#[tokio::test(flavor = "multi_thread")]
async fn an_untouched_new_note_leaves_no_node() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let note = create(&vault, asked(), &seed::Seed::default());
    remember_pristine(None, &vault, &note);
    let editor = w.open(&note.id, &note.path);
    w.synced(&note.path);
    w.settled().await;
    assert!(w.sent().is_empty(), "an empty page has no node");
    let known = vault.clone();
    let release = NoteReleaseReq {
        text: None,
        base_rev: String::new(),
        discard: true,
    };
    let gone = release_subscription(None, &editor, Some(release), move |_| Some(known.clone()));
    assert!(gone.expect("released"));
    assert!(!vault.root.join(&note.path).exists());
    assert!(!notes_nodes::on_node(&vault, &note.path));
    w.settled().await;
    assert!(w.sent().is_empty());
    // Its name is the drive's until the drive has let go of the file.
    let next = create(&vault, asked(), &seed::Seed::default());
    assert_ne!(next.path, note.path);
}

/// Two devices make the same page while one is offline. The note of each keeps
/// its own title and tags: nothing said here goes to the other's node, neither
/// before the drive moves this one aside nor after.
#[tokio::test(flavor = "multi_thread")]
async fn two_devices_with_one_path_have_two_notes() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    // Dots in the page's name and in the device's.
    let rel = "2026.12.23.md";
    let req = NoteCreateReq {
        title: Some("Mine".to_owned()),
        ..asked()
    };
    let mine = create_journal(&vault, rel, &req).expect("a page");
    w.bench.look(&[rel]).await;
    let set = NoteFieldsReq {
        add_tags: vec!["here".to_owned()],
        ..NoteFieldsReq::default()
    };
    w.set(&mine.id, set).await.expect("kept");

    let theirs = "# Theirs\nand their text\n";
    w.holds(rel, theirs.as_bytes(), "dev2");
    let entry = id(w.entries[rel].0);
    let node = w
        .edit(json!({"kind": "add_entry", "entry_id": entry, "text": theirs}))
        .await;
    let node = node["created_node"].as_str().expect("a node").to_owned();
    let sent = w.sent().len();
    w.settled().await;
    assert_eq!(w.sent().len(), sent, "that node is another note's");
    let note = w.bench.note(rel);
    assert_eq!(
        (note.id.as_str(), note.title.as_str()),
        (mine.id.as_str(), "Mine")
    );

    // The drive moves the file here aside and puts theirs in its place.
    let copy = "2026.12.23.sync-conflict-20261223T120000Z-desk.lan.md";
    std::fs::rename(vault.root.join(rel), vault.root.join(copy)).expect("aside");
    std::fs::write(vault.root.join(rel), theirs).expect("fetched");
    // The map may be asked before the index looks at the folder.
    w.settled().await;
    w.bench.look(&[rel, copy]).await;
    w.synced(copy);
    w.settled().await;
    let (own, other) = (w.bench.note(copy), w.bench.note(rel));
    assert_eq!(
        (own.title.as_str(), &own.tags[..]),
        ("Mine", &["here".to_owned()][..])
    );
    assert_eq!((other.title.as_str(), other.tags.len()), ("Theirs", 0));
    assert_eq!(own.id, id(w.entries[copy].0));
    assert_eq!(w.node_row(&node)["title"], "Theirs");
    assert_eq!(w.sent().len(), sent + 1, "one node made, none changed");
    assert_eq!(w.text(rel), theirs);
}

/// What was said of a new note is there after a stop of keeper too, and told
/// when the drive has its file.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_said_of_a_new_note_outlives_a_stop() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let req = NoteCreateReq {
        title: Some("Shopping".to_owned()),
        body: Some("Milk\n".to_owned()),
        tags: vec!["home".to_owned()],
        ..asked()
    };
    let note = create(&vault, req, &seed::Seed::default());
    assert_eq!(w.text(&note.path), "Milk\n");
    notes_nodes::forget(&vault);
    w.bench.start().await;
    let entry = w.bench.note(&note.path);
    assert_eq!(
        (entry.id.as_str(), entry.title.as_str()),
        (note.id.as_str(), "Shopping")
    );
    notes_nodes::placed_at(
        &vault,
        Place {
            server: SERVER.to_owned(),
            domain: DB.to_owned(),
            drive: "main".to_owned(),
        },
    );
    w.synced(&note.path);
    w.settled().await;
    let entry = w.bench.note(&note.path);
    assert_eq!(
        (entry.title.as_str(), &entry.tags[..]),
        ("Shopping", &["home".to_owned()][..])
    );
    assert_eq!(w.sent().len(), 1);
}

/// Two devices made the same page with the same text: that is one file to the
/// drive and one note, which has what was said on either.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_page_from_two_devices_is_one_note() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let rel = "2026-12-23.md";
    let req = NoteCreateReq {
        title: Some("2026-12-23".to_owned()),
        tags: Vec::new(),
        ..asked()
    };
    let mine = create_journal(&vault, rel, &req).expect("a page");
    w.bench.look(&[rel]).await;
    let set = NoteFieldsReq {
        add_tags: vec!["here".to_owned()],
        ..NoteFieldsReq::default()
    };
    w.set(&mine.id, set).await.expect("kept");
    w.told().await;
    let text = w.text(rel);
    w.synced_by(rel, "dev2");
    let entry = id(w.entries[rel].0);
    let made = json!({"kind": "add_entry", "entry_id": entry, "text": text});
    w.edit(made).await;
    w.settled().await;
    let note = w.bench.note(rel);
    assert_eq!(
        (note.id.as_str(), &note.tags[..]),
        (entry.as_str(), &["here".to_owned()][..])
    );
    let snapshot = notes_vault::snapshot(&vault.id).expect("an index");
    assert_eq!(snapshot.by_id(&mine.id).map(|e| &e.path), Some(&note.path));
}

/// The import, or another device, made the node of a new note first. It is told
/// what the person said, but for a title somebody gave it since.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_made_first_is_told_what_was_said() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let make = |name: &str| {
        let req = NoteCreateReq {
            title: Some(name.to_owned()),
            tags: vec!["home".to_owned()],
            ..asked()
        };
        create(&vault, req, &seed::Seed::default())
    };
    let (plain, named) = (make("Shopping list"), make("Ideas"));
    let mut nodes = Vec::new();
    for note in [&plain, &named] {
        w.synced(&note.path);
        let entry = id(w.entries[&note.path].0);
        let made = json!({"kind": "add_entry", "entry_id": entry, "text": ""});
        let made = w.edit(made).await;
        nodes.push(made["created_node"].as_str().expect("a node").to_owned());
    }
    let theirs = json!({"kind": "set_fields", "node_id": nodes[1], "title": "Theirs"});
    w.edit(theirs).await;
    w.settled().await;
    for note in [&plain, &named] {
        w.bench.look(&[&note.path]).await;
    }
    let (plain, named) = (w.bench.note(&plain.path), w.bench.note(&named.path));
    assert_eq!(
        (plain.title.as_str(), &plain.tags[..]),
        ("Shopping list", &["home".to_owned()][..])
    );
    assert_eq!(
        (named.title.as_str(), &named.tags[..]),
        ("Theirs", &["home".to_owned()][..])
    );
    let sent = w.sent().len();
    w.settled().await;
    assert_eq!(w.sent().len(), sent, "and that once");
}

/// Between the change that makes a node and the map's next answer, the note is
/// its node's already: a save writes no block into the file, and what is taken
/// back in between is taken back on the node.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_stays_bare_while_its_node_is_made() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let req = NoteCreateReq {
        title: Some("Sea".to_owned()),
        body: Some("# Sea\n".to_owned()),
        tags: vec!["home".to_owned(), "wet".to_owned()],
        ..asked()
    };
    let note = create(&vault, req, &seed::Seed::default());
    w.bench.look(&[&note.path]).await;
    let editor = w.open(&note.id, &note.path);
    w.synced(&note.path);
    notes_nodes::hold_still(&vault);
    notes_nodes::ask(&w.map, &vault).await;
    assert!(
        notes_nodes::settle(&w.map, &vault).await,
        "its node is made"
    );
    w.save(&editor, "# Sea\nmore\n");
    assert_eq!(w.text(&note.path), "# Sea\nmore\n");
    let fields = NoteFieldsReq {
        remove_tags: vec!["wet".to_owned()],
        ..NoteFieldsReq::default()
    };
    notes_nodes::set(&w.map, &vault, &note.path, &fields)
        .await
        .expect("kept");
    w.settled().await;
    w.bench.look(&[&note.path]).await;
    assert_eq!(w.bench.note(&note.path).tags, ["home"]);
    assert_eq!(w.text(&note.path), "# Sea\nmore\n");
    unregister(&editor);
}

/// A title that waits outlives a stop of keeper and any time the graph cannot
/// be asked, and gives way to one somebody set meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_title_that_waits_is_kept_and_never_goes_over_a_newer_one() {
    struct Down;
    impl notes_nodes::Map for Down {
        fn call(&self, _: &'static str, _: Value) -> BoxFuture<'_, Result<Value, CoreError>> {
            Box::pin(async {
                Err(CoreError {
                    code: "UNAVAILABLE".to_owned(),
                    reason: "unreachable".to_owned(),
                    message: "keeper's service does not answer.".to_owned(),
                    retryable: true,
                })
            })
        }
    }
    let mut w = World::new(&[("a.md", "# Sea\n"), ("b.md", "# Sea\n")]).await;
    for rel in ["a.md", "b.md"] {
        w.imported(rel).await;
        let editor = w.open(&w.bench.note(rel).id, rel);
        w.save(&editor, "# Sea lanes\n");
        w.synced(rel);
        w.bench.look(&[rel]).await;
        unregister(&editor);
    }
    let vault = w.vault().clone();
    for _ in 0..10 {
        notes_nodes::hold_still(&vault);
        assert!(!notes_nodes::settle(&Down, &vault).await);
    }
    notes_nodes::forget(&vault);
    w.bench.start().await;
    notes_nodes::placed_at(
        &vault,
        Place {
            server: SERVER.to_owned(),
            domain: DB.to_owned(),
            drive: "main".to_owned(),
        },
    );
    assert_eq!(w.bench.note("a.md").title, "Sea lanes", "it waits still");
    let node = w.bench.note("b.md").fields[node_facts::FIELD_NODE].clone();
    w.edit(json!({"kind": "set_fields", "node_id": node, "title": "Charts"}))
        .await;
    let sent = w.sent().len();
    w.settled().await;
    assert_eq!(w.sent().len(), sent + 1);
    assert_eq!(w.bench.note("a.md").title, "Sea lanes");
    assert_eq!(w.bench.note("b.md").title, "Charts");
}

/// The mark a many-paged answer is kept under is the first page's: what moves
/// while the others are read is asked for again.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_of_many_pages_is_known_by_its_first() {
    #[derive(Default)]
    struct Pages(Mutex<Vec<Value>>);
    impl notes_nodes::Map for Pages {
        fn call(&self, _: &'static str, input: Value) -> BoxFuture<'_, Result<Value, CoreError>> {
            let second = input["after"].is_string();
            self.0.lock().expect("held").push(input);
            let note = |path: &str| json!({"path": path, "entry": id(1)});
            let answer = match second {
                false => json!({"mark": "one", "unchanged": false, "placed": true,
                    "notes": [note("a.md")], "next": id(1)}),
                true => json!({"mark": "two", "unchanged": false, "placed": true,
                    "notes": [note("b.md")], "next": null}),
            };
            Box::pin(async { Ok(answer) })
        }
    }
    let w = World::new(&[]).await;
    let pages = Pages::default();
    notes_nodes::ask(&pages, w.vault()).await;
    assert_eq!(notes_nodes::in_drive(w.vault()).len(), 2);
    notes_nodes::ask(&pages, w.vault()).await;
    let asked = pages.0.lock().expect("held");
    assert_eq!(
        (&asked[1]["known"], &asked[2]["known"]),
        (&Value::Null, &json!("one"))
    );
}

/// Of two creates at one path the second is refused, and the first note keeps
/// what was said of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_that_is_refused_takes_nothing_from_the_note_that_is_there() {
    let mut w = World::new(&[]).await;
    w.told().await;
    let vault = w.vault().clone();
    let write = |id: &str, title: &str, body: &str| {
        let made = MadeNote {
            id: id.to_owned(),
            path: "a.md".to_owned(),
            title: title.to_owned(),
            ..MadeNote::default()
        };
        write_bare(&vault, made, Vec::new(), Vec::new(), body, false, true)
    };
    write(&id(1), "First", "one\n").expect("written");
    write(&id(2), "Second", "two\n").expect_err("something is there");
    w.bench.look(&["a.md"]).await;
    assert_eq!(w.text("a.md"), "one\n");
    assert_eq!(w.bench.note("a.md").title, "First");
}

/// A file that says `private` of itself stays private, and the panel says why
/// it cannot be taken back there.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_private_by_its_file_stays_private() {
    let own = |tags: &str| format!("---\ntags: [{tags}]\n---\nText.\n");
    let mut w = World::new(&[("a.md", &own("sea"))]).await;
    w.imported("a.md").await;
    w.write("a.md", &own("sea, private/diary")).await;
    assert!(w.bench.note("a.md").has_flag("private"), "at once");
    w.synced("a.md");
    w.settled().await;
    let note = w.bench.note("a.md");
    let fields = NoteFieldsReq {
        remove_tags: vec!["private/diary".to_owned()],
        ..NoteFieldsReq::default()
    };
    let refused = w.set(&note.id, fields).await.expect_err("its file says so");
    assert!(refused.contains("private"), "{refused}");
    assert!(w.bench.note("a.md").has_flag("private"));
    // One the node alone says is taken back as any other.
    w.write("a.md", &own("sea")).await;
    w.synced("a.md");
    w.settled().await;
    assert!(!w.bench.note("a.md").has_flag("private"));
}

/// A folder of notes, each written its own way, all retitled and retagged: not a
/// byte of one moves. `KEEPER_NOTES_RUN=300` runs it over a few hundred.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_of_notes_is_retitled_and_not_a_byte_moves() {
    let asked = std::env::var("KEEPER_NOTES_RUN").ok();
    let count: usize = asked.and_then(|n| n.parse().ok()).unwrap_or(40);
    let ends = ["\n", "\r\n"];
    let files: Vec<(String, String)> = (0..count)
        .map(|n| {
            let nl = ends[n % 2];
            let mark = if n % 3 == 0 { "\u{feff}" } else { "" };
            let block = match n % 5 {
                0 => String::new(),
                1 => format!("---{nl}title: \"Note: {n}\"{nl}tags: [a, 'b{n}']{nl}---{nl}"),
                2 => format!(
                    "---{nl}# {n}{nl}tags:{nl}- c{nl}  # why{nl}- d{nl}title: N{n}{nl}---{nl}"
                ),
                3 => format!("---{nl}aliases: [x{n}]{nl}keeper:{nl}  capture: true{nl}---{nl}{nl}"),
                _ => format!("---{nl}title: 'It''s {n}'{nl}odd key : 1{nl}---{nl}"),
            };
            let body = format!("# Note {n}{nl}{nl}Text #t{n}  {nl}");
            (format!("n{}/{n}.md", n % 7), format!("{mark}{block}{body}"))
        })
        .collect();
    let given: Vec<(&str, &str)> = files
        .iter()
        .map(|(rel, text)| (rel.as_str(), text.as_str()))
        .collect();
    let mut w = World::new(&given).await;
    for (rel, _) in &files {
        let entry = id(w.entries[rel].0);
        let text = w.text(rel);
        w.edit(json!({"kind": "add_entry", "entry_id": entry, "text": text}))
            .await;
    }
    w.told().await;
    let made = w.sent().len();
    let vault = w.vault().clone();
    for (n, (rel, _)) in files.iter().enumerate() {
        let fields = NoteFieldsReq {
            title: Some(format!("Renamed {n}")),
            add_tags: vec![format!("new/{n}")],
            ..NoteFieldsReq::default()
        };
        notes_nodes::set(&w.map, &vault, rel, &fields)
            .await
            .expect("set");
    }
    w.settled().await;
    assert_eq!(w.sent().len(), made + count, "one change each");
    for (n, (rel, text)) in files.iter().enumerate() {
        let path: PathBuf = vault.root.join(rel);
        let held = std::fs::read(path).expect("bytes");
        assert_eq!(content_of(&held), content_of(text.as_bytes()), "{rel}");
        let note = w.bench.note(rel);
        assert_eq!(note.title, format!("Renamed {n}"));
        assert!(note.tags.contains(&format!("new/{n}")) && note.tags.contains(&format!("t{n}")));
    }
}

/// Deleting notes with persisted `following` / `owed` edits while keeper is stopped
/// reconciles those pending edits on cold startup so idle polling does not stay pinned
/// at 3 s forever.
#[tokio::test(flavor = "multi_thread")]
async fn offline_deletion_of_pending_edits_reconciles_on_cold_start() {
    let mut w = World::new(&[
        ("a.md", "# Old\n"),
        ("b.md", "---\ntitle: Old\n---\nText.\n"),
    ])
    .await;
    w.imported("a.md").await;
    w.imported("b.md").await;

    // Create a pending `following` edit on `a.md` and a pending `owed` edit on `b.md`,
    // persisted to `DUE_FILE` before shutdown without settling them to the graph.
    let editor = w.open(&w.bench.note("a.md").id, "a.md");
    w.save(&editor, "# New Heading\n");
    unregister(&editor);
    w.write("b.md", "---\ntitle: New Block\n---\nText.\n").await;
    let vault = w.vault().clone();
    notes_nodes::keep_due(&vault);

    let pending_before = notes_nodes::pending_paths(&vault);
    assert!(pending_before.contains(&"a.md".to_owned()));
    assert!(pending_before.contains(&"b.md".to_owned()));

    // Stop keeper and delete both files on disk while stopped.
    notes_nodes::forget(&vault);
    std::fs::remove_file(vault.root.join("a.md")).expect("delete a.md offline");
    std::fs::remove_file(vault.root.join("b.md")).expect("delete b.md offline");

    // Cold startup must reconcile both confirmed offline deletions after rename detection
    // and rewrite `DUE_FILE` so subsequent restarts stay clean too.
    w.bench.start().await;
    assert!(
        notes_nodes::pending_paths(&vault).is_empty(),
        "cold startup must clear pending following/owed edits for offline-deleted files"
    );
    notes_nodes::forget(&vault);
    notes_nodes::load(&vault);
    assert!(
        notes_nodes::pending_paths(&vault).is_empty(),
        "cleaned DUE_FILE must remain empty across a subsequent restart"
    );

    // An in-progress `write_bare()` creation registered before the file hits disk must
    // NOT be erased by a concurrent cold-start vault scan (`w.bench.start()`).
    let creating_id = "01JF0000000000000000000095";
    notes_nodes::made(
        &vault,
        node_facts::MadeNote {
            id: creating_id.to_owned(),
            path: "in-flight.md".to_owned(),
            title: "Brand New Title".to_owned(),
            description: Some("Only lives in made".to_owned()),
            tags: vec!["keep".to_owned()],
            captured: false,
            from_template: None,
            from_template_id: None,
            held: None,
            blank: None,
            of: None,
            entry: None,
            told: None,
        },
    );
    w.bench.start().await;
    let shown = notes_nodes::facts(&vault, "in-flight.md").expect("in-flight made preserved");
    assert_eq!(shown.called.as_deref(), Some(creating_id));
    assert_eq!(
        shown.node.as_ref().map(|n| n.title.as_str()),
        Some("Brand New Title")
    );
    notes_nodes::made_is(&vault, creating_id, true);
}
