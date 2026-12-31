//! `graph.export` through the real dispatcher, over a real on-disk replica and
//! into a real folder (graph-modules E06 S6). What was written is read back from
//! the disk: by a checker of OKF 0.3's conformance rules written here from the
//! format's text, and by the reader the import has. The drive is fictional.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use keeper_graph_api::{EntryText, GraphExportVm};
use keeper_ported::okf::links::{lead, Link};
use keeper_ported::okf::yaml::{self, Schema, Value as Yaml};
use keeper_ported::okf::{declared_version, Doc, Facts};
use keeper_ports::{LinkState, Replica, RowOp};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{ErrorCode, OpError};
use tempfile::tempdir;

#[path = "../../keeper-daemon/src/okf_files.rs"]
mod okf_files;

use super::super::{DocumentFacts, DocumentLink};
use super::*;
use crate::journey_tests::Recording;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::river_tests::{id, open, target, upsert, Seed, DB, SERVER};

const ROOT: u32 = 1;
const DRIVE: u32 = 2;
const HARBOUR: u32 = 10;
const TIDE: u32 = 11;
const NEW_TIDE: u32 = 12;
const CHARTS: u32 = 13;
const REPORT: u32 = 14;
const SITE: u32 = 15;
const PLAN: u32 = 16;
const GONE: u32 = 17;
const AWAY: u32 = 18;
const SAME_A: u32 = 19;
const SAME_B: u32 = 20;
const VARIANT: u32 = 21;
const RULE: u32 = 22;
const MAIL: u32 = 23;
const JOURNAL: u32 = 24;
const SECRET_PLAN: u32 = 25;
const BOATS: u32 = 26;
const EVIL: u32 = 27;
/// An entry stands [`E`] past its node.
const E: u32 = 5_000;
const LOOSE: u32 = 6_001;
const PHOTO: u32 = 6_002;

fn entry(n: u32, parent: u32, name: &str, dir: bool, live: bool) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(n), "domain": DB, "drive_key": format!("{DB}/main"),
            "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
            "kind": if dir { "dir" } else { "file" }, "content_id": null, "size": 1,
            "media_type": if name.ends_with(".md") { json!("text/markdown") } else { json!(null) },
            "mtime_ms": 1, "mode": "normal", "revision": "1",
            "lifecycle": if live { "live" } else { "deleted" },
            "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
            "author_actor": "ana", "author_client": "dev1",
        }),
    )
}

fn reference(n: u32, kind: &str) -> RowOp {
    upsert(
        "kg_file_refs",
        json!({"entry_id": id(E + n), "graph": DB, "node_id": id(n), "node_kind": kind}),
    )
}

fn with(mut row: RowOp, values: Value) -> RowOp {
    if let (RowOp::Upsert { values: held, .. }, Value::Object(more)) = (&mut row, values) {
        held.extend(more);
    }
    row
}

fn file(n: u32, more: Value) -> Value {
    let mut properties = json!({"$locator": {"kind": "internal", "management": "managed",
        "locator": format!("files:{DB}/{}", id(E + n)),
        "selector": null, "version": null, "format": null}});
    if let (Some(all), Value::Object(more)) = (properties.as_object_mut(), more) {
        all.extend(more);
    }
    properties
}

fn directory(n: u32) -> Value {
    json!({"okf:directory": format!("files:{DB}/{}", id(E + n))})
}

fn content(n: u32, owner: u32, text: &str, by: Option<&str>) -> RowOp {
    upsert(
        "kg_contents",
        json!({
            "graph": DB, "id": id(n), "owner_node_id": id(owner), "revision": "1",
            "body": json!({"inline_text": text}).to_string(), "generated_by": by,
            "created_event_id": "e",
            "updated_event_id": ulid::Ulid::from_parts(THEN.unsigned_abs(), 0).to_string(),
            "author_actor": "server", "author_client": "server",
        }),
    )
}

/// 2026-02-03T04:05:06Z.
const THEN: i64 = 1_770_091_506_000;

const TIDE_TEXT: &str = "---\ntitle: Old words\ntags: [old, private/ana]\ntype: Metric\n\
    status: deprecated\nsuperseded_by: later/tide.md\nverified:\n  - by: human:ben\n    \
    at: 2026-01-02\n  - by: process:nightly\n    at: 2026-01-02\nsources:\n  \
    - resource: charts/report.pdf\n    title: Report\n    usage_count: 3\n  \
    - resource: ../journal/day.md\n  - all queries of the harbour\n  \
    - https://example.org/tides\nversion: 1.10\nowner: ana\non: no\ncreated: 2026-01-01\n---\n\
    # Tide\r\nSee [charts](charts/), [the new one](later/tide.md) and [day](../journal/day.md).\n\
    ---\nnot a block\n---\nno end of line";

/// `main/harbour` with two folders and one of each thing that may lie in one,
/// and `main/journal` beside it, which nobody exports.
fn harbour(replica: &SyncularReplica) {
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "root",
        json!({"okf:profile_version": 5, "okf:profile_nodes": {}}),
    );
    let folder = |s: &mut Seed, owner, n, title: &str, more: Value| {
        let mut held = directory(n);
        if let (Some(all), Value::Object(more)) = (held.as_object_mut(), more) {
            all.extend(more);
        }
        s.member(owner, n, "Collection", title, held, None);
        s.ops.push(reference(n, "Collection"));
    };
    folder(
        &mut s,
        ROOT,
        DRIVE,
        "main",
        json!({"okf:drive_okf_version": "0.2"}),
    );
    folder(&mut s, DRIVE, HARBOUR, "Harbour", json!({}));
    folder(
        &mut s,
        HARBOUR,
        CHARTS,
        "Charts",
        json!({"keeper:priority": 5}),
    );
    folder(&mut s, DRIVE, JOURNAL, "Journal", json!({}));
    let page = |s: &mut Seed, owner, n, title: &str, more: Value| {
        s.member(owner, n, "Resource", title, file(n, more), None);
        s.ops.push(reference(n, "Resource"));
    };
    let old = json!({"okf:type": "Metric", "okf:status": "deprecated",
        "okf:extra": {"version": 1.1, "owner": "ben", "on": false, "created": "2025-12-31",
                      "place": "pier"}});
    page(&mut s, HARBOUR, TIDE, "Tide: a table", old);
    page(
        &mut s,
        HARBOUR,
        NEW_TIDE,
        "Tide",
        json!({"okf:type": "Metric"}),
    );
    page(&mut s, CHARTS, REPORT, "The report", json!({}));
    page(&mut s, HARBOUR, PLAN, "Plan", json!({}));
    page(&mut s, HARBOUR, GONE, "Gone", json!({}));
    page(&mut s, HARBOUR, AWAY, "Away", json!({}));
    page(
        &mut s,
        HARBOUR,
        VARIANT,
        "Tide for Ana",
        json!({"okf:integrity": "untrusted"}),
    );
    page(&mut s, DRIVE, SECRET_PLAN, "My secret plan", json!({}));
    let site = json!({"$locator": {"kind": "https", "management": "external",
        "locator": "https://example.org/pier?a=1", "selector": null, "version": null,
        "format": null}});
    s.member(HARBOUR, SITE, "Resource", "Pier", site, None);
    s.member(
        HARBOUR,
        SAME_A,
        "Concept",
        "Rope",
        json!({"okf:type": "topic"}),
        None,
    );
    s.member(HARBOUR, SAME_B, "Concept", "rope", json!({}), None);
    s.member(
        HARBOUR,
        EVIL,
        "Concept",
        "../../../evil/.\u{7}x",
        json!({"acme:owner": "ana"}),
        None,
    );
    s.node(RULE, "Guidance", "Rules of Charts", json!({}));
    s.edge("guidance_scope", RULE, CHARTS, json!({}));
    s.ops.push(content(900, RULE, "Name every chart.\n", None));
    // What one page has to do with another.
    s.edge("okf:superseded_by", TIDE, NEW_TIDE, json!({}));
    s.edge("okf:links_to", TIDE, CHARTS, json!({}));
    s.edge("okf:links_to", TIDE, NEW_TIDE, json!({}));
    s.edge("okf:links_to", TIDE, PLAN, json!({}));
    s.edge("okf:links_to", TIDE, JOURNAL, json!({}));
    s.edge("sources", TIDE, REPORT, json!({}));
    s.edge(
        "sources",
        TIDE,
        SITE,
        json!({"okf:source_title": "The pier"}),
    );
    s.edge("keeper:variant_of", VARIANT, TIDE, json!({}));
    s.edge("acme:asks_for", PLAN, REPORT, json!({}));
    s.edge("acme:asks_for", PLAN, SECRET_PLAN, json!({}));
    s.tag(700, "sea/tide/spring", &[TIDE, REPORT]);
    s.tag(701, "sea", &[SITE]);
    s.ops.push(upsert(
        "files_head",
        json!({"id": DB, "domain": DB, "seq": "1", "event_id": "e", "digest": "",
               "drives": json!([{"name": "main", "root_id": id(E + DRIVE)}]).to_string(),
               "author_actor": "server", "author_client": "server"}),
    ));
    s.ops.extend([
        entry(E + DRIVE, E + DRIVE, "", true, true),
        entry(E + HARBOUR, E + DRIVE, "harbour", true, true),
        entry(E + CHARTS, E + HARBOUR, "charts", true, true),
        entry(E + JOURNAL, E + DRIVE, "journal", true, true),
        entry(7_000, E + JOURNAL, "day.md", false, true),
        entry(E + SECRET_PLAN, E + DRIVE, "secret plan.md", false, true),
        entry(E + TIDE, E + HARBOUR, "tide.md", false, true),
        entry(6_000, E + HARBOUR, "later", true, true),
        entry(E + NEW_TIDE, 6_000, "tide.md", false, true),
        entry(E + REPORT, E + CHARTS, "report.pdf", false, true),
        entry(E + PLAN, E + HARBOUR, "a plan (1).md", false, true),
        entry(E + GONE, E + HARBOUR, "gone.md", false, false),
        entry(E + AWAY, E + HARBOUR, "away.md", false, true),
        entry(E + VARIANT, E + HARBOUR, "tide-ana.md", false, true),
        entry(LOOSE, 6_000, "loose.md", false, true),
        entry(PHOTO, E + CHARTS, "photo.png", false, true),
        entry(6_003, E + HARBOUR, "index.md", false, true),
        entry(6_004, E + HARBOUR, ".hidden", true, true),
    ]);
    replica.mutate(s.ops).expect("seeded");
}

/// Runs as a file is asked for.
type Look = Box<dyn Fn(&str) + Send>;

/// The files of the drive, by entry, on this computer.
struct Shelf {
    dir: tempfile::TempDir,
    held: Mutex<BTreeMap<String, PathBuf>>,
    look: Mutex<Option<Look>>,
}

impl Shelf {
    fn put(&self, n: u32, bytes: &[u8]) {
        let path = self.dir.path().join(id(n));
        std::fs::write(&path, bytes).expect("written");
        self.held.lock().expect("held").insert(id(n), path);
    }
}

impl keeper_graph_api::EntryTexts for Shelf {
    fn text(&self, server: &str, domain: &str, entry: &str, _: u64) -> EntryText {
        match self.file(server, domain, entry) {
            EntryFile::Here(path) => {
                EntryText::Text(std::fs::read_to_string(path).unwrap_or_default())
            }
            EntryFile::Unreadable(why) => EntryText::Unreadable(why),
        }
    }

    fn file(&self, server: &str, domain: &str, entry: &str) -> EntryFile {
        assert_eq!((server, domain), (SERVER, DB), "one drive at a time");
        if let Some(look) = &*self.look.lock().expect("look") {
            look(entry);
        }
        match self.held.lock().expect("held").get(entry) {
            Some(path) => EntryFile::Here(path.clone()),
            None => EntryFile::Unreadable("the server is not reached.".to_owned()),
        }
    }
}

/// The links of a text, as the composition root's reader finds them.
fn reads(path: &str, text: &str, rules: &DocumentRules) -> DocumentFacts {
    let doc = Doc::read_in(path, text, rules.okf_version.as_deref());
    let links = targets(&doc.body).into_iter().filter_map(|to| {
        match lead(path, &to, doc.facts.older).link {
            Link::Path(path) => Some(DocumentLink {
                relation: "okf:links_to",
                path,
                from_root: None,
                properties: Map::new(),
            }),
            _ => None,
        }
    });
    DocumentFacts {
        title: doc.title(),
        links: links.collect(),
        ..DocumentFacts::default()
    }
}

/// The targets of the inline links in `text`.
fn targets(text: &str) -> Vec<String> {
    let found = text.split("](").skip(1);
    found
        .filter_map(|rest| Some(rest.split_once(')')?.0.to_owned()))
        .collect()
}

struct World {
    dir: tempfile::TempDir,
    replica: Arc<SyncularReplica>,
    recording: Arc<Recording>,
    shelf: Arc<Shelf>,
    d: keeper_runtime::LocalDispatcher,
}

fn drives() -> Vec<String> {
    vec![format!("{DB}/main")]
}

/// A device that holds all of the drive; keeper's own window stands in front of it
/// with `window`.
fn composed(window: bool, seed: impl FnOnce(&SyncularReplica)) -> World {
    holding(window, seed, vec![DB.to_owned()], drives())
}

/// One that has pulled all of `graphs` and the files of `drives`.
fn holding(
    window: bool,
    seed: impl FnOnce(&SyncularReplica),
    graphs: Vec<String>,
    drives: Vec<String>,
) -> World {
    let dir = tempdir().expect("dir");
    std::fs::create_dir(dir.path().join("state")).expect("state");
    std::fs::create_dir(dir.path().join("out")).expect("out");
    let replica = open(&dir.path().join("state"));
    seed(&replica);
    let mut recording = Recording::new(Arc::clone(&replica), LinkState::Offline);
    recording.graphs = graphs;
    recording.drives = drives;
    let recording = Arc::new(recording);
    let shelf = Arc::new(Shelf {
        dir: tempdir().expect("dir"),
        held: Mutex::default(),
        look: Mutex::default(),
    });
    let module = GraphModule::composed(
        GraphConfig {
            state: dir.path().join("state"),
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
                replica: Arc::clone(&recording) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
        Some(reads),
        None,
        Some(Arc::clone(&shelf) as Arc<dyn keeper_graph_api::EntryTexts>),
    );
    let module = module.exporting(Arc::new(okf_files::OkfFiles));
    let module = match window {
        true => module.editing(Arc::new(|_, _| Some("personal".to_owned()))),
        false => module,
    };
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, d) = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    World {
        dir,
        replica,
        recording,
        shelf,
        d,
    }
}

const PDF: &[u8] = b"%PDF-1.7\n\0\xff\xfe binary\r\n";

fn world() -> World {
    let w = composed(true, harbour);
    w.shelf.put(E + TIDE, TIDE_TEXT.as_bytes());
    w.shelf
        .put(E + NEW_TIDE, b"\xef\xbb\xbf# The new table\r\n");
    w.shelf.put(E + REPORT, PDF);
    w.shelf.put(E + PLAN, b"---\ntitle: [open\n---\nPlan\n");
    w.shelf.put(E + VARIANT, b"For Ana.");
    w.shelf
        .put(LOOSE, b"---\ntype: Log\ntags: one\n---\n# Loose\n");
    w.shelf.put(PHOTO, b"\x89PNG");
    w
}

impl World {
    fn out(&self) -> PathBuf {
        self.dir.path().join("out")
    }

    /// What is private goes along, as in most of what is tested here.
    async fn ask(&self, collection: u32, folder: &Path) -> Result<GraphExportVm, OpError> {
        self.ask_for(collection, folder, json!({"private": true}))
            .await
    }

    async fn ask_for(
        &self,
        collection: u32,
        folder: &Path,
        more: Value,
    ) -> Result<GraphExportVm, OpError> {
        let mut run = None;
        loop {
            let mut input = json!({"target": target(), "collection": id(collection),
                "folder": folder.display().to_string(), "run": run});
            for (key, value) in more.as_object().into_iter().flatten() {
                input[key] = value.clone();
            }
            let answer = self.d.call("graph.export", input).await?;
            let answer: GraphExportVm = serde_json::from_value(answer).expect("its shape");
            if answer.run.is_none() {
                return Ok(answer);
            }
            run = answer.run;
        }
    }

    async fn export(&self, collection: u32) -> (GraphExportVm, Written) {
        let answer = self.ask(collection, &self.out()).await.expect("an answer");
        (answer, Written::at(&self.out()))
    }

    /// The export without what is private, as it is when nobody says otherwise.
    async fn export_without(&self, collection: u32) -> (GraphExportVm, Written) {
        let answer = self.ask_for(collection, &self.out(), json!({})).await;
        (answer.expect("an answer"), Written::at(&self.out()))
    }

    /// All the device holds of the drive and its map.
    fn rows(&self) -> Vec<Value> {
        let tables = [
            "kg_nodes",
            "kg_edges",
            "kg_node_tags",
            "kg_contents",
            "kg_file_refs",
            "files_entries",
        ];
        let all = |table: &str| {
            let sql = format!("SELECT * FROM {table} ORDER BY 1");
            json!(self.replica.query(&sql, &[]).expect("read"))
        };
        tables.into_iter().map(all).collect()
    }
}

/// Everything in a folder, by its path from there.
struct Written(BTreeMap<String, Vec<u8>>);

impl Written {
    fn at(root: &Path) -> Self {
        fn walk(at: &Path, under: &str, all: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(at).expect("a folder") {
                let entry = entry.expect("an entry");
                let name = entry.file_name().into_string().expect("a name");
                let path = format!("{under}{name}");
                if entry.file_type().expect("a type").is_symlink() {
                    all.insert(format!("{path}@"), Vec::new());
                } else if entry.file_type().expect("a type").is_dir() {
                    all.insert(format!("{path}/"), Vec::new());
                    walk(&entry.path(), &format!("{path}/"), all);
                } else {
                    all.insert(path, std::fs::read(entry.path()).expect("read"));
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(root, "", &mut all);
        Written(all)
    }

    fn names(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }

    fn text(&self, path: &str) -> &str {
        let bytes = self
            .0
            .get(path)
            .unwrap_or_else(|| panic!("{path}: {:?}", self.names()));
        std::str::from_utf8(bytes).expect("UTF-8")
    }

    /// The page at `path` as the reader of OKF has it, by the bundle's version.
    fn read(&self, path: &str) -> (Facts, Yaml, String) {
        let version = declared_version(None, Some(self.text("index.md")));
        assert_eq!(version.as_deref(), Some("0.3"));
        let doc = Doc::read_in(path, self.text(path), version.as_deref());
        assert_eq!(doc.error, None, "{path}");
        (doc.facts, doc.meta, doc.body)
    }

    fn holds(&self, path: &str) -> bool {
        self.0.contains_key(path) || self.0.contains_key(&format!("{path}/"))
    }

    /// Section 11.1 of OKF 0.3, with sections 3, 4, 8 and 9, which it names.
    fn assert_conformant(&self) {
        for (path, bytes) in &self.0 {
            let name = path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .expect("a name");
            assert!(!name.starts_with('.'), "{path}: hidden");
            if !path.ends_with(".md") {
                continue;
            }
            let text = std::str::from_utf8(bytes).unwrap_or_else(|_| panic!("{path}: UTF-8"));
            let block = text.strip_prefix("---\n").map(|rest| {
                let end = rest
                    .find("\n---\n")
                    .unwrap_or_else(|| panic!("{path}: no end"));
                let block = yaml::parse_as(&rest[..end + 1], Schema::Core);
                let Ok(Yaml::Map(keys)) = block else {
                    panic!("{path}: {block:?}\n{text}");
                };
                let lines = rest[..end].lines();
                let top: Vec<&str> = lines
                    .filter(|line| !line.starts_with(' '))
                    .filter_map(|line| line.split_once(':'))
                    .map(|(key, _)| key)
                    .collect();
                let once: BTreeSet<&&str> = top.iter().collect();
                assert_eq!(once.len(), top.len(), "{path}: a key twice");
                (keys, &rest[end + 5..])
            });
            match name {
                "index.md" => {
                    let body = match block {
                        Some((keys, body)) => {
                            assert_eq!(path, "index.md", "only the root's has a block");
                            assert_eq!(keys[0], ("okf_version".into(), Yaml::Str("0.3".into())));
                            body
                        }
                        None => text,
                    };
                    let mut sections = 0;
                    for line in body.lines().filter(|line| !line.is_empty()) {
                        if line.starts_with("# ") {
                            sections += 1;
                            continue;
                        }
                        assert!(
                            line.starts_with("* [") && line.contains("]("),
                            "{path}: {line}"
                        );
                        let to = line.split_once("](").expect("a link").1;
                        let to = to.split_once(')').expect("its end").0;
                        let Link::Path(to) = lead(path, to, false).link else {
                            panic!("{path}: {line}");
                        };
                        assert!(self.holds(&to), "{path} lists {to}, which is not there");
                    }
                    assert!(sections > 0, "{path}: no section");
                }
                "log.md" => {
                    assert!(block.is_none(), "a log has no block");
                    let mut days: Vec<&str> = Vec::new();
                    for line in text.lines().filter(|line| !line.is_empty()) {
                        if let Some(day) = line.strip_prefix("## ") {
                            assert!(keeper_ported::okf::facts::instant(day).is_some(), "{day}");
                            assert!(days.last().is_none_or(|last| *last > day), "newest first");
                            days.push(day);
                        } else {
                            assert!(line == "# Log" || line.starts_with("* **"), "{line}");
                        }
                    }
                    assert!(!days.is_empty());
                }
                _ => {
                    let (keys, _) = block.unwrap_or_else(|| panic!("{path}: no block"));
                    let kind = keys.iter().find(|(key, _)| key == "type");
                    assert!(matches!(kind, Some((_, Yaml::Str(kind))) if !kind.is_empty()));
                }
            }
        }
    }
}

fn s(text: &str) -> Yaml {
    Yaml::Str(text.to_owned())
}

/// E06-REQ-19: two folders, a tag of three levels, a deprecated page, a PDF and a
/// web page's node leave as a bundle the format calls conformant, and the drive
/// is as it was.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_leaves_as_a_conformant_bundle() {
    let w = world();
    let before = w.rows();
    let (answer, bundle) = w.export(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    assert_eq!(
        bundle.names(),
        [
            "Pier.md",
            "Rope.md",
            "a plan (1).md",
            "charts/",
            "charts/Rules of Charts.md",
            "charts/index.md",
            "charts/photo.png",
            "charts/report.pdf",
            "charts/report.pdf.md",
            "evil-. x.md",
            "index.md",
            "later/",
            "later/index.md",
            "later/loose.md",
            "later/tide.md",
            "rope 2.md",
            "tide-ana.md",
            "tide.md",
        ]
    );
    assert_eq!((answer.pages, answer.assets, answer.of), (11, 2, 13));
    let real = std::fs::canonicalize(w.out()).expect("real");
    assert_eq!(answer.folder, real.display().to_string());
    assert_eq!(w.rows(), before, "it only reads");
    assert!(w.recording.commands().is_empty(), "and asks for no change");
    let state = std::fs::read_dir(w.dir.path()).expect("list").count();
    assert_eq!(state, 2, "nothing was made beside the folder");

    let index = bundle.text("index.md");
    assert_eq!(
        index,
        "---\nokf_version: \"0.3\"\ntitle: Harbour\n---\n\n\
         # Folders\n\n* [Charts](charts/)\n* [later](later/)\n\n# Pages\n\n\
         * [../../../evil/.x](evil-.%20x.md)\n* [Pier](Pier.md)\n\
         * [Plan](a%20plan%20%281%29.md)\n* [Rope](Rope.md)\n* [rope](rope%202.md)\n\
         * [Tide](later/tide.md)\n* [Tide for Ana](tide-ana.md)\n* [Tide: a table](tide.md)\n"
    );
}

/// E06-REQ-22, D-75: what the reader finds is what the node says, and what the
/// node does not say is what the file said.
#[tokio::test(flavor = "current_thread")]
async fn a_bundle_reads_back_as_the_facts_it_was_made_from() {
    let w = world();
    let (answer, bundle) = w.export(HARBOUR).await;
    let (tide, meta, body) = bundle.read("tide.md");
    assert_eq!(tide.title.as_deref(), Some("Tide: a table"));
    assert_eq!(tide.kind.as_deref(), Some("Metric"));
    assert_eq!(tide.status.as_deref(), Some("deprecated"));
    // The node's tags, and the one of the file that hides it.
    assert_eq!(tide.tags, ["private/ana", "sea/tide/spring"]);
    assert_eq!(answer.private, 1);
    // Every way out of the page leads to what it led to.
    let leads = |value: &str| lead("tide.md", value, false).link;
    let path = |to: &str| Link::Path(to.to_owned());
    let replaced = tide.superseded_by.as_deref().expect("replaced");
    assert_eq!(leads(replaced), path("later/tide.md"));
    let linked: Vec<Link> = targets(&body).iter().map(|to| leads(to)).collect();
    let day = Link::External("../journal/day.md".to_owned());
    assert_eq!(linked, [path("charts"), path("later/tide.md"), day.clone()]);
    let sources: Vec<(Link, Option<&str>)> = tide
        .sources
        .iter()
        .map(|source| (leads(&source.resource), source.title.as_deref()))
        .collect();
    assert_eq!(
        sources,
        [
            (path("charts/report.pdf"), Some("Report")),
            (day, None),
            (path("all queries of the harbour"), None),
            (Link::External("https://example.org/tides".to_owned()), None),
            (path("Pier.md"), Some("The pier")),
        ]
    );
    assert_eq!(tide.sources[0].usage_count, Some(3), "an entry is whole");
    // A link the map alone knows is said beside the text, and none of the text's.
    assert_eq!(
        meta.get("x-keeper-links-to"),
        Some(&s("/a%20plan%20%281%29.md"))
    );
    // Keys nobody knows: the node's word, else the file's, with its digits.
    assert_eq!(meta.get("owner"), Some(&s("ben")));
    assert_eq!(meta.get("place"), Some(&s("pier")));
    assert_eq!(meta.get("created"), Some(&s("2025-12-31")));
    assert_eq!(meta.get("on"), Some(&Yaml::Bool(false)));
    assert!(bundle.text("tide.md").contains("\nversion: 1.10\n"));

    let (plan, meta, body) = bundle.read("a plan (1).md");
    assert_eq!(
        (plan.title.as_deref(), plan.kind.as_deref()),
        (Some("Plan"), Some("Note"))
    );
    assert_eq!(
        meta.get("x-keeper-acme-asks-for"),
        Some(&s("/charts/report.pdf"))
    );
    assert_eq!(
        body, "---\ntitle: [open\n---\nPlan\n",
        "a block nobody reads stays"
    );
    let everything = bundle.0.values().flatten().copied().collect::<Vec<u8>>();
    let everything = String::from_utf8_lossy(&everything);
    assert!(
        !everything.contains("secret plan"),
        "nor what lies outside it"
    );
    assert_eq!(answer.ties_left, 2, "the journal and the secret plan");

    let (site, _, body) = bundle.read("Pier.md");
    assert_eq!(
        site.resource.as_deref(),
        Some("https://example.org/pier?a=1")
    );
    assert_eq!((site.tags, body.as_str()), (vec!["sea".to_owned()], ""));
    let (rope, ..) = bundle.read("Rope.md");
    assert_eq!(rope.kind.as_deref(), Some("topic"));
    let (evil, meta, _) = bundle.read("evil-. x.md");
    assert_eq!(evil.title.as_deref(), Some("../../../evil/.\u{7}x"));
    assert_eq!(meta.get("x-keeper-acme-owner"), Some(&s("ana")));
    // A file without a node says what it says itself.
    let (loose, ..) = bundle.read("later/loose.md");
    assert_eq!((loose.kind.as_deref(), loose.title), (Some("Log"), None));
    assert_eq!(loose.tags, ["one"]);
    assert!(bundle
        .text("later/index.md")
        .contains("* [Loose](loose.md)"));
}

/// D-90, D-92 and outside content: each leaves as what it is.
#[tokio::test(flavor = "current_thread")]
async fn a_variant_a_rule_and_outside_content_say_what_they_are() {
    let w = world();
    let (_, bundle) = w.export(HARBOUR).await;
    let (variant, meta, body) = bundle.read("tide-ana.md");
    assert_eq!(variant.title.as_deref(), Some("Tide for Ana"));
    assert_eq!(meta.get("x-keeper-variant-of"), Some(&s("/tide.md")));
    assert_eq!(meta.get("x-keeper-outside"), Some(&Yaml::Bool(true)));
    assert_eq!(body, "For Ana.");
    let (rule, meta, body) = bundle.read("charts/Rules of Charts.md");
    assert_eq!(rule.kind.as_deref(), Some("Guidance"));
    assert_eq!(meta.get("x-keeper-guidance-scope"), Some(&s("/charts/")));
    assert_eq!(body, "Name every chart.\n");
    for path in ["tide.md", "charts/Rules of Charts.md", "later/loose.md"] {
        assert_eq!(bundle.read(path).1.get("x-keeper-outside"), None, "{path}");
    }
    // The page beside the PDF says what a file cannot.
    let (about, ..) = bundle.read("charts/report.pdf.md");
    assert_eq!(about.resource.as_deref(), Some("/charts/report.pdf"));
    assert_eq!(about.tags, ["sea/tide/spring"]);
}

/// The one event that gave `entry` its bytes, its person's own.
fn written_by_ana(entry: u32) -> [RowOp; 2] {
    [
        upsert(
            "files_events",
            json!({"id": "f1", "domain": DB, "seq": "1", "page_key": "p", "descriptor": "d",
                "request_id": "r", "request_digest": "", "actor_id": "ana",
                "client_id": "dev1", "origin_class": "human", "origin_actor": null,
                "origin_chain": null, "context_id": null, "approval_id": null,
                "approval_basis": json!({"basis": "direct"}).to_string(),
                "proposal_id": null, "change_set_id": null, "job_id": null,
                "job_ordinal": null, "job_attempt_id": null, "reverses_event_id": null,
                "event_time_ms": null, "recorded_at_ms": THEN,
                "op_count": 1, "delta_digest": "", "author_actor": "server",
                "author_client": "server"}),
        ),
        upsert(
            "files_event_ops",
            json!({"id": "f1/0", "domain": DB, "event_id": "f1", "ordinal": 0,
                "page_key": "p", "entity_type": "entry", "entity_id": id(entry),
                "operation": "create", "before_revision": null, "after_revision": "1",
                "before_value": null, "after_value": null, "before_content_id": null,
                "after_content_id": null, "author_actor": "server",
                "author_client": "server"}),
        ),
    ]
}

/// Nothing from outside leaves without a word: neither what lies in an inbox
/// with no node, nor a picture there; a note its person wrote in keeper is no
/// such thing, as long as every one of its bytes is known to be theirs.
#[tokio::test(flavor = "current_thread")]
async fn what_waits_in_the_inbox_says_whose_it_is() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let written = file(MAIL, json!({"keeper:written": true}));
        s.member(DRIVE, MAIL, "Resource", "Mine", written, None);
        s.ops.push(reference(MAIL, "Resource"));
        s.ops.extend([
            entry(8_000, E + DRIVE, "inbox", true, true),
            entry(E + MAIL, 8_000, "mine.md", false, true),
            entry(8_001, 8_000, "theirs.md", false, true),
            entry(8_002, 8_000, "photo.jpg", false, true),
        ]);
        s.ops.extend(written_by_ana(E + MAIL));
        replica.mutate(s.ops).expect("an inbox");
    });
    for (n, text) in [(E + MAIL, "Mine."), (8_001, "Theirs."), (8_002, "jpg")] {
        w.shelf.put(n, text.as_bytes());
    }
    let (answer, bundle) = w.export(DRIVE).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    let outside = |path: &str| bundle.read(path).1.get("x-keeper-outside").cloned();
    assert_eq!(outside("inbox/theirs.md"), Some(Yaml::Bool(true)));
    assert_eq!(outside("inbox/photo.jpg.md"), Some(Yaml::Bool(true)));
    assert_eq!(outside("inbox/mine.md"), None);
    // The one event this device holds is the one day of the log.
    assert_eq!(
        bundle.text("log.md"),
        "# Log\n\n## 2026-02-03\n* **Creation**: [Mine](inbox/mine.md)\n"
    );

    // One step of its history that is not here, and nobody can say so.
    let row = with(
        entry(E + MAIL, 8_000, "mine.md", false, true),
        json!({"revision": "2"}),
    );
    w.replica.mutate(vec![row]).expect("changed");
    std::fs::create_dir(w.dir.path().join("again")).expect("made");
    let again = w.dir.path().join("again");
    assert!(w.ask(DRIVE, &again).await.expect("an answer").ok);
    let meta = Written::at(&again).read("inbox/mine.md").1;
    assert_eq!(meta.get("x-keeper-outside"), Some(&Yaml::Bool(true)));
}

/// A saved panel leaves with the word that it is outside content: from the
/// person's own folder, from the inbox though its person wrote all of it, and
/// whatever the case of its name. A note beside it leaves as a note.
#[tokio::test(flavor = "current_thread")]
async fn a_saved_panel_leaves_as_outside_content() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let written = file(MAIL, json!({"keeper:written": true}));
        s.member(DRIVE, MAIL, "Resource", "Mine", written, None);
        s.ops.push(reference(MAIL, "Resource"));
        s.ops.extend([
            entry(8_000, E + DRIVE, "inbox", true, true),
            entry(E + MAIL, 8_000, "mine.panel.md", false, true),
            entry(8_003, E + DRIVE, "panels", true, true),
            entry(8_004, 8_003, "trip.panel.md", false, true),
            entry(8_005, 8_003, "Later.PANEL.md", false, true),
            entry(8_006, 8_003, "packing.md", false, true),
            entry(8_007, 8_003, "solar.panels.md", false, true),
            entry(8_009, 8_003, "trip.panel 2.md", false, true),
            entry(8_008, 8_003, "before.panel.json", false, true),
        ]);
        s.ops.extend(written_by_ana(E + MAIL));
        replica.mutate(s.ops).expect("saved panels");
    });
    for n in [E + MAIL, 8_004, 8_005, 8_006, 8_007, 8_008, 8_009] {
        w.shelf.put(n, b"Words.");
    }
    let (answer, bundle) = w.export(DRIVE).await;
    assert!(answer.ok, "{answer:?}");
    let outside = |path: &str| bundle.read(path).1.get("x-keeper-outside").cloned();
    for (path, is) in [
        ("inbox/mine.panel.md", true),
        ("panels/trip.panel.md", true),
        ("panels/Later.PANEL.md", true),
        ("panels/before.panel.json.md", true),
        ("panels/packing.md", false),
        ("panels/trip.panel 2.md", true),
        ("panels/solar.panels.md", false),
    ] {
        assert_eq!(outside(path), is.then_some(Yaml::Bool(true)), "{path}");
    }
}

/// The second sign of a saved panel (A2UI/AD-20), which goes with its file through a new name: keeper's
/// node says that it is a panel's and not to be trusted. The type alone is any page's word on itself:
/// a person's note on a solar panel is theirs.
#[tokio::test(flavor = "current_thread")]
async fn a_renamed_panel_is_told_by_its_node_and_a_note_of_that_type_is_not() {
    const RENAMED: u32 = 3_001;
    const SOLAR: u32 = 3_002;
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let sign = json!({"okf:type": "Panel", "okf:integrity": "untrusted"});
        for (n, title, says) in [
            (RENAMED, "Trip", sign),
            (SOLAR, "The roof", json!({"okf:type": "Panel"})),
        ] {
            s.member(DRIVE, n, "Resource", title, file(n, says), None);
            s.ops.push(reference(n, "Resource"));
        }
        s.ops.extend([
            entry(8_002, E + DRIVE, "panels", true, true),
            entry(E + RENAMED, 8_002, "trip.md", false, true),
            entry(E + SOLAR, 8_002, "solar.md", false, true),
        ]);
        replica.mutate(s.ops).expect("a panel and a note");
    });
    for n in [E + RENAMED, E + SOLAR] {
        w.shelf.put(n, b"Words.");
    }
    let (answer, bundle) = w.export(DRIVE).await;
    assert!(answer.ok, "{answer:?}");
    // Where the map holds them.
    for (path, is) in [("trip.md", true), ("solar.md", false)] {
        let outside = bundle.read(path).1.get("x-keeper-outside").cloned();
        assert_eq!(outside, is.then_some(Yaml::Bool(true)), "{path}");
    }
}

/// E06-REQ-19: a folder with a file in it, one inside a drive and one that is not
/// there are refused with a sentence, and nothing is written.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_that_will_not_do_is_refused() {
    let w = world();
    let full = w.dir.path().join("full");
    let drive = w.dir.path().join("drive");
    std::fs::create_dir(&full).expect("made");
    std::fs::write(full.join("mine.txt"), "mine").expect("written");
    std::fs::create_dir_all(drive.join(".keeper-sync")).expect("made");
    std::fs::create_dir(drive.join("empty")).expect("made");
    for (folder, holds, says) in [
        (
            full.clone(),
            vec!["mine.txt"],
            "not empty: it holds “mine.txt”",
        ),
        (drive.join("empty"), vec![], "lies in a drive"),
    ] {
        let answer = w.ask(HARBOUR, &folder).await.expect("an answer");
        assert!(!answer.ok && answer.sentence.contains(says), "{answer:?}");
        assert_eq!((answer.pages, answer.assets), (0, 0));
        assert_eq!(Written::at(&folder).names(), holds);
    }
    let none = w.dir.path().join("none");
    assert!(!w.ask(HARBOUR, &none).await.expect("an answer").ok);
    assert!(!none.exists(), "no folder is made");
    let state = w.dir.path().join("state");
    assert!(!w.ask(HARBOUR, &state).await.expect("an answer").ok);
    // A page is no collection, and a place nobody has is none.
    for (n, says) in [(TIDE, NO_PLACE), (4_444, crate::ui::NO_NODE)] {
        assert_eq!(w.ask(n, &w.out()).await.expect("an answer").sentence, says);
    }
    assert!(Written::at(&w.out()).names().is_empty());
}

/// E06-REQ-19, *Not for programs*: a local caller that is not at keeper's own
/// window, as the command line is, is told what it is told of an operation
/// nobody has; and it learns nothing of the folder.
#[tokio::test(flavor = "current_thread")]
async fn only_keepers_own_window_exports() {
    let w = composed(false, harbour);
    for folder in [w.out(), w.dir.path().join("none")] {
        let refused = w.ask(HARBOUR, &folder).await.expect_err("refused");
        assert_eq!(
            (
                refused.code,
                refused.reason.as_str(),
                refused.detail.as_str()
            ),
            (
                ErrorCode::NotFound,
                "unknown_operation",
                "no such operation, domain or entity"
            )
        );
    }
    assert!(Written::at(&w.out()).names().is_empty());
}

/// E06-REQ-20: each text is, byte for byte, what followed the file's own block,
/// and each file what it was.
#[tokio::test(flavor = "current_thread")]
async fn every_byte_of_a_body_is_the_drives() {
    let w = world();
    let (_, bundle) = w.export(HARBOUR).await;
    let after = |path: &str| bundle.read(path).2;
    let (_, body) = TIDE_TEXT[4..].split_once("---\n").expect("its block");
    assert_eq!(after("tide.md"), body);
    assert_eq!(after("later/tide.md"), "\u{feff}# The new table\r\n");
    assert_eq!(after("later/loose.md"), "# Loose\n");
    assert_eq!(bundle.0["charts/report.pdf"], PDF);
    assert_eq!(bundle.0["charts/photo.png"], b"\x89PNG");
}

/// E06-REQ-21: a file that is not here, a deleted one, a listing of the drive and
/// what is hidden are named with their reasons; the second of a name is numbered.
#[tokio::test(flavor = "current_thread")]
async fn what_is_left_out_is_named_with_its_reason() {
    let w = world();
    let (answer, bundle) = w.export(HARBOUR).await;
    let mut left: Vec<(&str, &str)> = answer
        .left_out
        .iter()
        .map(|left| (left.name.as_str(), left.why.as_str()))
        .collect();
    left.sort_unstable();
    let broken = "Its own frontmatter could not be read, so it stands at the top of the text \
                  as it was, and the page says what the map knows.";
    assert_eq!(
        left,
        [
            (".hidden", HIDDEN),
            ("Gone", DELETED),
            ("a plan (1).md", broken),
            (
                "away.md",
                "Its file could not be had: the server is not reached."
            ),
            ("index.md", OWN_LISTING),
            (
                "rope.md",
                "Its name was taken, so it is called “rope 2.md” here."
            ),
        ]
    );
    assert!(!bundle.holds("away.md") && !bundle.text("index.md").contains("Away"));
    assert_eq!(
        answer.sentence,
        "11 pages and 2 files are in the bundle. 1 of them is private. \
         2 relations to something outside it were not written."
    );
    assert_eq!(bundle.read("Rope.md").0.title.as_deref(), Some("Rope"));
    assert_eq!(bundle.read("rope 2.md").0.title.as_deref(), Some("rope"));

    // A text that is none is told from one that is away.
    let w = world();
    w.shelf.put(E + AWAY, b"caf\xe9");
    let (answer, _) = w.export(HARBOUR).await;
    let away = answer.left_out.iter().find(|left| left.name == "away.md");
    assert_eq!(away.expect("named").why, NOT_UTF8);
}

/// Half way: what somebody put in the way stays as it is, nothing is written
/// through it, and the answer says what stands there.
#[tokio::test(flavor = "current_thread")]
async fn an_export_that_stops_says_what_stands_there() {
    let w = world();
    let beside = w.dir.path().join("beside");
    std::fs::create_dir(&beside).expect("made");
    let (out, to) = (w.out(), beside.clone());
    // The folder was empty when it was chosen; the files take a while.
    let look = move |entry: &str| {
        if entry == id(PHOTO) && !out.join("later").is_symlink() {
            symlink(&to, out.join("later")).expect("a link");
        }
    };
    *w.shelf.look.lock().expect("look") = Some(Box::new(look));
    let (answer, bundle) = w.export(HARBOUR).await;
    assert!(!answer.ok && answer.run.is_none());
    assert_eq!(
        answer.sentence,
        "The export stopped: something else stands at “later” in the folder by now. No page and \
         no file stands in the folder. Empty the folder before you export into it again."
    );
    assert_eq!(bundle.names(), ["later@"], "nothing is written beside it");
    assert!(answer.left_out.iter().any(|left| left.name == "away.md"));
    assert_eq!(std::fs::read_dir(&beside).expect("list").count(), 0);

    // While it is written: the page's own file went, so it is asked for again.
    let w = world();
    let (out, held) = (w.out(), w.shelf.dir.path().join(id(E + TIDE)));
    let look = move |entry: &str| {
        if entry == id(PHOTO) {
            std::fs::remove_file(&held).expect("let go of");
        }
        if entry == id(E + TIDE) && !held.exists() {
            std::fs::write(&held, TIDE_TEXT).expect("back again");
            std::fs::write(out.join("tide.md"), "theirs").expect("in the way");
        }
    };
    *w.shelf.look.lock().expect("look") = Some(Box::new(look));
    let (answer, bundle) = w.export(HARBOUR).await;
    assert!(
        !answer.ok && answer.sentence.contains("“tide.md”"),
        "{answer:?}"
    );
    assert_eq!(bundle.text("tide.md"), "theirs");
    assert!(!bundle.holds("index.md"), "no listing, so no whole bundle");
    let stand = bundle.names().into_iter();
    let stand = stand.filter(|name| name.ends_with(".md")).count();
    assert_eq!(usize::try_from(answer.pages).expect("few"), stand - 1);
    assert!(answer.pages > 0 && answer.of > answer.pages);
    let says = format!(
        "{} and {} stand",
        many(answer.pages, "page"),
        many(answer.assets, "file")
    );
    assert!(answer.sentence.contains(&says), "{}", answer.sentence);
}

/// Two exports never write into one folder: the second is refused while the first
/// is at work, also before that one has written anything.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_takes_one_export_at_a_time() {
    let w = world();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let look = move |entry: &str| {
        if entry == id(PHOTO) {
            let _ = wait.recv();
        }
    };
    *w.shelf.look.lock().expect("look") = Some(Box::new(look));
    let folder = w.out().display().to_string();
    let input = |collection: u32, run: Option<&str>| json!({"target": target(), "collection": id(collection), "folder": folder, "run": run});
    let first = w.d.call("graph.export", input(HARBOUR, None)).await;
    let first = first.expect("an answer");
    let run = first["run"].as_str().expect("at work").to_owned();
    assert_eq!((&first["ok"], &first["pages"]), (&json!(false), &json!(0)));
    let second = w.d.call("graph.export", input(JOURNAL, None)).await;
    assert_eq!(second.expect("an answer")["sentence"], AT_WORK);
    // A look writes nothing, so it is in nobody's way.
    let looked = w.ask_for(CHARTS, &w.out(), json!({"look": true})).await;
    assert!(looked.expect("an answer").looked);
    drop(go);
    let done = loop {
        let answer = w.d.call("graph.export", input(HARBOUR, Some(&run))).await;
        let answer = answer.expect("an answer");
        if answer.get("run").is_none() {
            break answer;
        }
    };
    assert_eq!(done["ok"], true);
    Written::at(&w.out()).assert_conformant();
    // It is told once, and the folder is full now.
    let gone = w.d.call("graph.export", input(HARBOUR, Some(&run))).await;
    assert_eq!(gone.expect_err("over").reason, "unknown_run");
    let full = w.d.call("graph.export", input(JOURNAL, None)).await;
    let full = full.expect("an answer");
    assert!(full["sentence"]
        .as_str()
        .expect("said")
        .contains("not empty"));
}

/// A drive whose files have not all arrived is not exported: what is missing
/// could not even be named.
#[tokio::test(flavor = "current_thread")]
async fn a_drive_that_is_not_here_yet_waits() {
    for (graphs, drives) in [(vec![DB.to_owned()], vec![]), (vec![], drives())] {
        let w = holding(true, harbour, graphs, drives);
        let answer = w.ask(HARBOUR, &w.out()).await.expect("an answer");
        assert!(!answer.ok);
        assert_eq!(answer.sentence, NOT_WHOLE);
        assert!(Written::at(&w.out()).names().is_empty());
    }
}

/// A file of the drive keeps its name and its folder, whatever the map alone has
/// of the same name; the second is numbered, and named.
#[tokio::test(flavor = "current_thread")]
async fn what_is_on_the_map_alone_takes_no_files_name() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        s.member(HARBOUR, 40, "Concept", "Anchor", json!({}), None);
        s.member(HARBOUR, 41, "Collection", "Later", json!({}), None);
        s.ops
            .push(entry(6_010, E + HARBOUR, "anchor.md", false, true));
        replica.mutate(s.ops).expect("more");
    });
    w.shelf.put(6_010, b"The file.\n");
    w.shelf.put(LOOSE, b"Loose.\n");
    let (answer, bundle) = w.export(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    assert_eq!(bundle.read("anchor.md").2, "The file.\n");
    assert_eq!(bundle.read("later/loose.md").2, "Loose.\n");
    assert!(bundle.holds("Later 2/index.md"));
    let title = bundle.read("Anchor 2.md").0.title;
    assert_eq!(title.as_deref(), Some("Anchor"));
    for (name, called) in [("Anchor.md", "Anchor 2.md"), ("Later", "Later 2")] {
        let left = answer.left_out.iter().find(|left| left.name == name);
        let why = format!("Its name was taken, so it is called “{called}” here.");
        assert_eq!(left.expect("named").why, why);
    }
}

/// A folder that carries a topic's tag is opened before a page of it that does
/// too, so that the page stands among its neighbours.
#[tokio::test(flavor = "current_thread")]
async fn a_page_of_a_folder_stands_in_it() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let topic = json!({"keeper:tag": "all"});
        s.member(DRIVE, BOATS, "Collection", "All", topic, None);
        s.tag(702, "all", &[NEW_TIDE, CHARTS, REPORT, HARBOUR, JOURNAL]);
        replica.mutate(s.ops).expect("a topic");
    });
    for (n, text) in [(E + NEW_TIDE, &b"New.\n"[..]), (E + REPORT, PDF)] {
        w.shelf.put(n, text);
    }
    let (answer, bundle) = w.export(BOATS).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    for path in ["harbour/later/tide.md", "harbour/charts/report.pdf"] {
        assert!(bundle.holds(path), "{path}: {:?}", bundle.names());
    }
    let index = bundle.text("index.md");
    assert!(index.contains("(harbour/charts/)") && index.contains("(harbour/later/tide.md)"));
}

/// What lies in a folder the map marks as outside content is that, with a node or
/// without one.
#[tokio::test(flavor = "current_thread")]
async fn a_marked_folder_marks_all_in_it() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut marked = directory(CHARTS);
        marked["okf:integrity"] = json!("untrusted");
        let node = crate::river_tests::node(CHARTS, "Collection", "Charts", marked);
        replica.mutate(vec![node]).expect("marked");
    });
    w.shelf.put(E + REPORT, PDF);
    w.shelf.put(PHOTO, b"\x89PNG");
    let (_, bundle) = w.export(HARBOUR).await;
    for path in ["charts/report.pdf.md", "charts/photo.png.md"] {
        let meta = bundle.read(path).1;
        assert_eq!(
            meta.get("x-keeper-outside"),
            Some(&Yaml::Bool(true)),
            "{path}"
        );
    }
}

/// Nothing a file or a node says goes without a word: a key in a shape its reader
/// makes nothing of, one that says nothing, a text that waits on this device or
/// is kept elsewhere, and a page that is not named private but by its folder.
#[tokio::test(flavor = "current_thread")]
async fn what_is_said_oddly_is_kept_or_named() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        s.tag(703, "private", &[CHARTS]);
        s.ops.push(with(
            content(903, NEW_TIDE, "", None),
            json!({"body": json!({"reference": {"kind": "s3"}}).to_string()}),
        ));
        let more = json!({"okf:type": "Metric", "okf:resource": "/harbour/charts/report.pdf"});
        let page = file(NEW_TIDE, more);
        s.ops
            .push(crate::river_tests::node(NEW_TIDE, "Resource", "Tide", page));
        replica.mutate(s.ops).expect("more");
    });
    let odd = "---\ntype: Log\ntitle: 2024\naliases: []\ndue:\ngenerated: agent/1\n---\n# Loose\n";
    w.shelf.put(LOOSE, odd.as_bytes());
    w.shelf.put(E + NEW_TIDE, b"New.\n");
    w.shelf.put(E + PLAN, b"Plan\n");
    w.shelf.put(E + REPORT, PDF);
    let waits = json!({"target": target(), "ops": [{"op": "create_content", "id": id(904),
        "owner_node_id": id(PLAN), "body": {"inline_text": "It waits."}}]});
    let kept = w.d.call("graph.enqueue", waits).await.expect("an answer");
    assert_eq!(kept["ok"], true, "{kept}");
    let (answer, bundle) = w.export(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    let (loose, meta, _) = bundle.read("later/loose.md");
    assert_eq!((loose.title, loose.generated), (None, None));
    assert_eq!(meta.get("aliases"), Some(&Yaml::List(Vec::new())));
    assert_eq!(meta.get("due"), Some(&Yaml::Null));
    assert_eq!(meta.get("x-keeper-file-title"), Some(&Yaml::Int(2024)));
    assert_eq!(meta.get("x-keeper-file-generated"), Some(&s("agent/1")));
    // The map holds a path as the file wrote it, from the top of the drive.
    let tide = bundle.read("later/tide.md").0;
    assert_eq!(tide.resource.as_deref(), Some("/charts/report.pdf"));
    let left = answer
        .left_out
        .iter()
        .find(|left| left.name == "later/tide.md");
    assert!(left.expect("named").why.contains("kept elsewhere"));
    let plan = bundle.read("a plan (1).md").1;
    let waiting = Yaml::List(vec![s("It waits.")]);
    assert_eq!(plan.get("x-keeper-notes"), Some(&waiting));
    // The folder's own page, which is where its tags stand.
    assert_eq!(bundle.read("charts/overview.md").0.tags, ["private"]);
    // With it the report and the photo, which lie in that folder (D-99).
    assert_eq!(answer.private, 3);
}

/// D-99: a look says how many private ones there are and writes nothing. Without a
/// word on them they are left out: neither written nor led to, counted in the
/// listing and in the answer, and named in neither.
#[tokio::test(flavor = "current_thread")]
async fn what_is_private_goes_along_only_when_asked_for() {
    let w = world();
    // It names the private page wherever a path may stand, and in its text.
    w.shelf.put(
        LOOSE,
        b"---\ntype: Log\nresource: ../tide.md\nsuperseded_by: ../tide.md\nsources:\n  \
          - resource: ../tide.md\n    title: Old words\n  - resource: tide.md\n---\n\
          # Loose\nSee [it](../tide.md).\n",
    );
    let looked = w
        .ask_for(HARBOUR, &w.out(), json!({"look": true}))
        .await
        .expect("an answer");
    assert!(looked.looked && !looked.ok, "{looked:?}");
    assert_eq!(looked.private_left, 1);
    assert_eq!(looked.sentence, "1 of the pages and files here is private.");
    assert!(looked.left_out.is_empty());
    assert!(
        Written::at(&w.out()).names().is_empty(),
        "nothing is written"
    );

    let (answer, bundle) = w.export_without(HARBOUR).await;
    assert!(answer.ok && !answer.looked, "{answer:?}");
    bundle.assert_conformant();
    assert_eq!((answer.private, answer.private_left), (0, 1));
    assert!(
        answer
            .sentence
            .starts_with("10 pages and 2 files are in the bundle. 1 private one was left out."),
        "{}",
        answer.sentence
    );
    assert!(!bundle.holds("tide.md"));
    let index = bundle.text("index.md");
    assert!(
        index.contains("\nx-keeper-left-out: \"1 private page or file\"\n"),
        "{index}"
    );
    let told = format!("{index}{:?}{}", answer.left_out, answer.sentence);
    assert!(
        !told.contains("a table") && !told.contains("(tide.md)"),
        "{told}"
    );
    // Another page's relation to it is not said, nor a path in another's block.
    assert_eq!(
        bundle.read("tide-ana.md").1.get("x-keeper-variant-of"),
        None
    );
    let (loose, meta, body) = bundle.read("later/loose.md");
    assert_eq!((loose.resource, loose.superseded_by), (None, None));
    let sources = meta.get("sources").map(|sources| format!("{sources:?}"));
    let sources = sources.expect("the other one");
    assert!(
        sources.contains("tide.md") && !sources.contains("Old words"),
        "{sources}"
    );
    // The words of a text are its author's.
    assert_eq!(body, "# Loose\nSee [it](../tide.md).\n");

    let again = w.dir.path().join("again");
    std::fs::create_dir(&again).expect("made");
    let along = w.ask(HARBOUR, &again).await.expect("an answer");
    assert_eq!((along.private, along.private_left), (1, 0));
    let along = Written::at(&again);
    assert!(along.holds("tide.md"));
    assert!(!along.text("index.md").contains("x-keeper-left-out"));
}

/// D-99: a folder's tag holds for all that lies in it, and what the map says is
/// private is not even fetched. Nothing of it is named, not what cannot be had
/// either. A place that is private itself has nothing left without it.
#[tokio::test(flavor = "current_thread")]
async fn a_private_folder_stays_with_all_that_is_in_it() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        s.tag(703, "private/charts", &[CHARTS, GONE]);
        s.tag(704, "private", &[JOURNAL]);
        replica.mutate(s.ops).expect("private");
    });
    w.shelf.put(E + TIDE, b"# Tide\n");
    w.shelf.put(E + NEW_TIDE, b"New.\n");
    w.shelf.put(E + PLAN, b"Plan\n");
    w.shelf.put(E + VARIANT, b"For Ana.");
    w.shelf.put(LOOSE, b"# Loose\n");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let hears = Arc::clone(&asked);
    *w.shelf.look.lock().expect("look") = Some(Box::new(move |entry| {
        hears.lock().expect("asked").push(entry.to_owned());
    }));
    let (answer, bundle) = w.export_without(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    // Its overview, its rules, the report, the photo and the page that was deleted.
    assert_eq!(answer.private_left, 5, "{answer:?}");
    assert!(bundle
        .names()
        .iter()
        .all(|path| !path.starts_with("charts")));
    for path in ["index.md", "tide.md"] {
        let text = bundle.text(path).to_lowercase();
        assert!(
            !text.contains("charts") && !text.contains("report"),
            "{text}"
        );
    }
    let named: Vec<&str> = answer
        .left_out
        .iter()
        .map(|left| left.name.as_str())
        .collect();
    assert!(!named.contains(&"Gone"), "{named:?}");
    assert!(named.contains(&"away.md"), "{named:?}");
    let asked = std::mem::take(&mut *asked.lock().expect("asked"));
    assert!(!asked.contains(&id(E + REPORT)) && !asked.contains(&id(PHOTO)));

    let empty = w.dir.path().join("again");
    std::fs::create_dir(&empty).expect("made");
    let looked = w.ask_for(JOURNAL, &empty, json!({"look": true})).await;
    assert!(looked.expect("an answer").private_left > 0);
    let refused = w.ask_for(JOURNAL, &empty, json!({})).await.expect("words");
    assert!(!refused.ok, "{refused:?}");
    assert_eq!(refused.sentence, ALL_PRIVATE);
    assert!(Written::at(&empty).names().is_empty());
}

/// D-99: a private folder above the place that leaves, or beside it for what a topic
/// brings, holds for what lies in it too; and nothing is said of a name that a
/// private one has.
#[tokio::test(flavor = "current_thread")]
async fn a_private_folder_of_the_drive_counts_from_anywhere() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let topic = |tag: &str| json!({"keeper:tag": tag});
        s.member(DRIVE, BOATS, "Collection", "Sea", topic("sea"), None);
        s.tag(703, "private", &[CHARTS]);
        s.tag(704, "private", &[SAME_A]);
        replica.mutate(s.ops).expect("private");
    });
    w.shelf.put(E + TIDE, b"# Tide\n");
    w.shelf.put(E + REPORT, PDF);
    w.shelf.put(PHOTO, b"\x89PNG");
    let (answer, bundle) = w.export_without(BOATS).await;
    assert!(answer.ok, "{answer:?}");
    assert!(bundle.holds("tide.md"), "{:?}", bundle.names());
    assert!(!bundle.holds("report.pdf"), "{:?}", bundle.names());
    assert_eq!(answer.private_left, 1);

    let folder = |name: &str| {
        let folder = w.dir.path().join(name);
        std::fs::create_dir(&folder).expect("made");
        folder
    };
    let named = folder("named");
    let answer = w.ask_for(HARBOUR, &named, json!({})).await;
    let answer = answer.expect("an answer");
    assert!(answer.ok && Written::at(&named).holds("rope 2.md"));
    let told = format!("{:?}", answer.left_out).to_lowercase();
    assert!(!told.contains("rope"), "{told}");

    // The whole of the drive becomes private: so does any place in it.
    let mut s = Seed::new();
    s.tag(705, "private", &[DRIVE]);
    w.replica.mutate(s.ops).expect("private");
    let empty = folder("empty");
    let looked = w.ask_for(HARBOUR, &empty, json!({"look": true})).await;
    assert!(looked.expect("an answer").private_left > 10);
    let refused = w.ask_for(HARBOUR, &empty, json!({})).await.expect("words");
    assert_eq!(
        (refused.ok, refused.sentence.as_str()),
        (false, ALL_PRIVATE)
    );
    assert!(Written::at(&empty).names().is_empty());
}

/// An inline `#private` mark in a file's text leaves it out of an export without
/// `private: true`, even when neither its node nor its frontmatter carries the tag.
#[tokio::test(flavor = "current_thread")]
async fn an_inline_mark_in_text_leaves_the_page_out_of_export() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let topic = |tag: &str| json!({"keeper:tag": tag});
        s.member(DRIVE, BOATS, "Collection", "Sea", topic("sea"), None);
        replica.mutate(s.ops).expect("sea");
    });
    w.shelf
        .put(E + TIDE, b"# Tide\nKeep this #private/notes.\n");
    w.shelf.put(E + REPORT, PDF);
    let (answer, bundle) = w.export_without(BOATS).await;
    assert!(answer.ok, "{answer:?}");
    assert!(!bundle.holds("tide.md"), "{:?}", bundle.names());
    assert!(bundle.holds("report.pdf"), "{:?}", bundle.names());
    assert_eq!(answer.private_left, 1);
}

/// Taggable non-Markdown assets (`.txt`, `.htm`, `manifest.json`, saved panels)
/// are judged before copying when private inclusion is off, and oversized
/// saved panels (> 2 MiB) fail closed.
#[tokio::test(flavor = "current_thread")]
async fn taggable_assets_and_oversized_panels_are_judged_before_export() {
    const PRIV_TXT: u32 = 8_101;
    const OPEN_TXT: u32 = 8_102;
    const PRIV_HTM: u32 = 8_103;
    const PRIV_MANIFEST: u32 = 8_104;
    const PRIV_PANEL: u32 = 8_105;
    const BIG_PANEL: u32 = 8_106;
    const OPEN_PANEL: u32 = 8_107;
    let w = composed(true, |replica| {
        harbour(replica);
        let ops = vec![
            entry(E + PRIV_TXT, E + CHARTS, "secret.txt", false, true),
            entry(E + OPEN_TXT, E + CHARTS, "open.txt", false, true),
            entry(E + PRIV_HTM, E + CHARTS, "note.htm", false, true),
            entry(E + PRIV_MANIFEST, E + CHARTS, "manifest.json", false, true),
            entry(E + PRIV_PANEL, E + CHARTS, "secret.panel.json", false, true),
            entry(E + BIG_PANEL, E + CHARTS, "huge.panel.json", false, true),
            entry(E + OPEN_PANEL, E + CHARTS, "open.panel.json", false, true),
        ];
        replica.mutate(ops).expect("assets");
    });
    w.shelf.put(E + PRIV_TXT, b"Notes #private\n");
    w.shelf.put(E + OPEN_TXT, b"Public note\n");
    w.shelf.put(E + PRIV_HTM, b"<p>Hidden #private</p>");
    w.shelf.put(
        E + PRIV_MANIFEST,
        br#"{"title":"Call","meta":{"tags":["private"]}}"#,
    );
    w.shelf.put(
        E + PRIV_PANEL,
        br#"{"format":1,"panel_id":"p1","tags":["private"],"state":{}}"#,
    );
    let pad = "x".repeat(keeper_private::PANEL_MAX_BYTES as usize + 64);
    let huge = format!(r#"{{"format":1,"panel_id":"p2","tags":[],"pad":"{pad}"}}"#);
    w.shelf.put(E + BIG_PANEL, huge.as_bytes());
    w.shelf.put(
        E + OPEN_PANEL,
        br#"{"format":1,"panel_id":"p3","tags":["work"],"state":{"tags":["private"]}}"#,
    );

    let (answer, bundle) = w.export_without(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    assert!(bundle.holds("charts/open.txt"), "{:?}", bundle.names());
    assert!(
        bundle.holds("charts/open.panel.json"),
        "{:?}",
        bundle.names()
    );
    for left in [
        "charts/secret.txt",
        "charts/note.htm",
        "charts/manifest.json",
        "charts/secret.panel.json",
        "charts/huge.panel.json",
    ] {
        assert!(
            !bundle.holds(left),
            "{left} should be omitted: {:?}",
            bundle.names()
        );
    }
}

/// The same panel-shaped JSON payload with `#private` and nested private tags
/// is judged strictly by each file's filename role during export: only the
/// saved panel (`*.panel.json`) is exported, while `.md`, `.htm`,
/// `manifest.json`, and `recording.json` stay omitted.
#[tokio::test(flavor = "current_thread")]
async fn export_judges_panel_shaped_json_by_filename_role() {
    const P_MD: u32 = 8_201;
    const P_HTM: u32 = 8_202;
    const P_MANIFEST: u32 = 8_203;
    const P_RECORDING: u32 = 8_204;
    const P_PANEL: u32 = 8_205;
    let payload = br##"{"format":1,"panel_id":"p1","tags":["work"],"meta":{"tags":["private"]},"body":"#private"}"##;
    let w = composed(true, |replica| {
        harbour(replica);
        let ops = vec![
            entry(E + P_MD, E + CHARTS, "panel_note.md", false, true),
            entry(E + P_HTM, E + CHARTS, "panel_page.htm", false, true),
            entry(E + P_MANIFEST, E + CHARTS, "manifest.json", false, true),
            entry(E + P_RECORDING, E + CHARTS, "recording.json", false, true),
            entry(E + P_PANEL, E + CHARTS, "board.panel.json", false, true),
        ];
        replica.mutate(ops).expect("role entries");
    });
    for n in [P_MD, P_HTM, P_MANIFEST, P_RECORDING, P_PANEL] {
        w.shelf.put(E + n, payload);
    }

    let (answer, bundle) = w.export_without(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    assert!(
        bundle.holds("charts/board.panel.json"),
        "saved panel should be exported: {:?}",
        bundle.names()
    );
    for omitted in [
        "charts/panel_note.md",
        "charts/panel_page.htm",
        "charts/manifest.json",
        "charts/recording.json",
    ] {
        assert!(
            !bundle.holds(omitted),
            "{omitted} must be omitted: {:?}",
            bundle.names()
        );
    }
}

/// A topic brings what carries its tag; each page stands once, and every listing
/// that has it leads there.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_brings_the_pages_that_carry_its_tag() {
    let w = composed(true, |replica| {
        harbour(replica);
        let mut s = Seed::new();
        let topic = |tag: &str| json!({"keeper:tag": tag});
        s.member(DRIVE, BOATS, "Collection", "Sea", topic("sea"), None);
        s.member(BOATS, 28, "Collection", "Tides", topic("sea/tide"), None);
        replica.mutate(s.ops).expect("a topic");
    });
    for (n, text) in [(E + TIDE, TIDE_TEXT.as_bytes()), (E + REPORT, PDF)] {
        w.shelf.put(n, text);
    }
    let (answer, bundle) = w.export(BOATS).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    assert_eq!(
        bundle.names(),
        [
            "Pier.md",
            "Tides/",
            "Tides/index.md",
            "index.md",
            "report.pdf",
            "report.pdf.md",
            "tide.md",
        ]
    );
    let listed = bundle.text("Tides/index.md");
    assert!(
        listed.contains("(../tide.md)") && listed.contains("(../report.pdf)"),
        "{listed}"
    );
    // The page stands elsewhere than in its drive: what its text cannot say any
    // more is said beside it, and its block leads where it led.
    let (tide, ..) = bundle.read("tide.md");
    assert_eq!(tide.sources[0].resource, "/report.pdf");
    // And one that leads out leads out, by no name the file did not say itself.
    assert_eq!(tide.sources[1].resource, "../journal/day.md");
}

/// The notes of the story: a person checked it only where the graph calls the
/// check current, and what a model wrote is never the person's.
#[tokio::test(flavor = "current_thread")]
async fn a_check_is_the_graphs_and_a_models_text_a_models() {
    let checked = |revision: &str| {
        let sources = json!({"checked": {"$ref": {"entity_type": "node", "id": id(PLAN),
            "revision": revision}}});
        move |replica: &SyncularReplica| {
            harbour(replica);
            let mut s = Seed::new();
            let assertion = json!({"$assertion": {"generated_at": null, "observed_at": null,
                "stale_after": 1_790_000_000_000_i64, "status": "verified",
                "verified_at": THEN, "verified_by": "ana"}});
            s.member(HARBOUR, 30, "Concept", "Depth", assertion, None);
            s.edge("sources", 30, PLAN, sources);
            // A folder a model described, and its overview.
            let mut told = directory(CHARTS);
            told["okf:generator"] = json!("okf.describe");
            told["okf:model"] = json!("gemma");
            told["okf:summary"] = json!({"$ref": {"entity_type": "content", "id": id(901),
                "revision": "1"}});
            let charts = crate::river_tests::node(CHARTS, "Collection", "Charts", told);
            s.ops.push(with(
                charts,
                json!({"description": "Every chart.", "description_source_id": id(901)}),
            ));
            s.ops
                .push(content(901, CHARTS, "Two charts.\n", Some("okf.describe")));
            s.ops.push(content(902, PLAN, "Ask Ben first.", None));
            // A person's own page, of which a model wrote the sentence alone.
            let summary = json!({"$ref": {"entity_type": "content", "id": id(905),
                "revision": "1"}});
            let page = file(
                TIDE,
                json!({"okf:generator": "okf.describe", "okf:model": "gemma",
                       "okf:summary": summary}),
            );
            let page = crate::river_tests::node(TIDE, "Resource", "Tide: a table", page);
            s.ops.push(with(
                page,
                json!({"description": "The tides.", "description_source_id": id(905)}),
            ));
            s.ops.push(content(905, TIDE, "", Some("okf.describe")));
            replica.mutate(s.ops).expect("checked");
        }
    };
    let put = |w: &World| {
        w.shelf.put(E + TIDE, TIDE_TEXT.as_bytes());
        w.shelf.put(E + PLAN, b"Plan\n");
    };
    let w = composed(true, checked("1"));
    put(&w);
    let (answer, bundle) = w.export(HARBOUR).await;
    assert!(answer.ok, "{answer:?}");
    bundle.assert_conformant();
    let (depth, ..) = bundle.read("Depth.md");
    let checks: Vec<(&str, Option<&str>, bool)> = depth
        .verified
        .iter()
        .map(|check| {
            (
                check.by.as_str(),
                check.at.as_deref(),
                depth.is_current(check),
            )
        })
        .collect();
    assert_eq!(checks, [("human:ana", Some("2026-02-03T04:05:06Z"), true)]);
    assert_eq!(depth.stale_after.as_deref(), Some("2026-09-21T14:13:20Z"));
    // What a file says of a person's check is kept, and gives no trust.
    let (tide, meta, _) = bundle.read("tide.md");
    let by: Vec<&str> = tide
        .verified
        .iter()
        .map(|check| check.by.as_str())
        .collect();
    assert_eq!(by, ["process:nightly"]);
    // The text stays its author's, and the check that holds for it holds.
    assert_eq!(tide.generated, None);
    assert!(tide.is_current(&tide.verified[0]));
    let sentence = meta.get("x-keeper-generated").expect("said");
    assert_eq!(sentence.get("by"), Some(&s("okf.describe/gemma")));
    assert_eq!(tide.description.as_deref(), Some("The tides."));
    let claimed = meta.get("x-keeper-verified").and_then(Yaml::as_list);
    assert_eq!(claimed.expect("kept")[0].get("by"), Some(&s("human:ben")));

    let (charts, meta, body) = bundle.read("charts/overview.md");
    assert_eq!(
        (charts.kind.as_deref(), body.as_str()),
        (Some("Overview"), "Two charts.\n")
    );
    let made = charts.generated.expect("made");
    assert_eq!(made.by, "okf.describe/gemma");
    assert_eq!(made.at.as_deref(), Some("2026-02-03T04:05:06Z"));
    let of = meta
        .get("generated")
        .and_then(|made| made.get("x-keeper-of"));
    assert_eq!(of, Some(&Yaml::List(vec![s("description"), s("overview")])));
    assert!(bundle
        .text("index.md")
        .contains("* [Charts](charts/) - Every chart.\n"));
    let (_, meta, _) = bundle.read("a plan (1).md");
    assert_eq!(
        meta.get("x-keeper-notes"),
        Some(&Yaml::List(vec![s("Ask Ben first.")]))
    );

    // What it was checked against has moved: nobody checked this.
    let w = composed(true, checked("7"));
    put(&w);
    let (_, bundle) = w.export(HARBOUR).await;
    assert!(bundle.read("Depth.md").0.verified.is_empty());
}

/// An edit that still waits on this device is what its person sees, and leaves.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_that_waits_leaves_as_set() {
    let w = world();
    let edit = json!({"kind": "set_fields", "node_id": id(NEW_TIDE), "title": "Newest tide",
        "add_tags": ["moon"]});
    let input = json!({"target": target(), "edit": edit});
    w.d.call("graph.edit", input).await.expect("kept");
    let (_, bundle) = w.export(HARBOUR).await;
    let (tide, ..) = bundle.read("later/tide.md");
    assert_eq!(tide.title.as_deref(), Some("Newest tide"));
    assert_eq!(tide.tags, ["moon"]);
}

/// A name made of a title is one step, whatever the title is.
#[test]
fn a_name_from_a_title_is_a_plain_one() {
    for (title, name) in [
        ("Tide", "Tide"),
        ("../../etc/passwd", "etc-passwd"),
        ("/", "untitled"),
        ("..", "untitled"),
        (" . ", "untitled"),
        ("", "untitled"),
        (".git", "git"),
        ("a\0b\nc", "a b c"),
        ("C:\\x", "C--x"),
        ("end. ", "end"),
        ("ż/ó", "ż-ó"),
    ] {
        let made = plain(title);
        assert_eq!(made, name, "{title:?}");
        assert!(admit_name(&made).is_ok() && !made.starts_with('.'));
    }
    let long = plain(&"ż".repeat(500));
    assert!(long.len() <= TITLE_BYTES && long.chars().all(|c| c == 'ż'));
    for (from, to, way) in [
        ("", "a.md", "a.md"),
        ("", "a/", "a/"),
        ("a/", "a/b.md", "b.md"),
        ("a/", "b.md", "../b.md"),
        ("a/b/", "a/c/", "../c/"),
        ("a/", "", "../"),
        ("a/b/", "a/", "../"),
    ] {
        assert_eq!(relative(from, to), way, "{from} to {to}");
    }
}

/// The code of keeper: each source by its path from the repository, without its
/// tests and its comments.
fn sources(under: &str, endings: &[&str], all: &mut Vec<(String, String)>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for entry in std::fs::read_dir(root.join(under)).expect("a folder") {
        let entry = entry.expect("an entry");
        let name = entry.file_name().into_string().expect("a name");
        let path = format!("{under}/{name}");
        if entry.file_type().expect("a type").is_dir() {
            if !matches!(
                name.as_str(),
                "tests" | "target" | "test" | "gen" | "examples"
            ) {
                sources(&path, endings, all);
            }
        } else if endings.iter().any(|ending| name.ends_with(ending)) && !name.contains("test") {
            let text = std::fs::read_to_string(entry.path()).expect("read");
            let code = text
                .split("\n#[cfg(test)]\nmod ")
                .next()
                .unwrap_or_default();
            let code: Vec<&str> = code
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect();
            all.push((path, code.join("\n")));
        }
    }
}

/// E06-REQ-23: nothing else of keeper writes a listing or a log. The only code
/// that names the two files by themselves lists names to be read past, or is this
/// module; the format's writer is asked by one file, which only this module is
/// given; and this module's one way to a disk is the folder a person chose
/// ([`folder`]).
#[test]
fn no_other_code_of_keeper_writes_a_listing_or_a_log() {
    assert_eq!(RESERVED, keeper_ported::okf::doc::RESERVED);
    assert_eq!(VERSION, keeper_ported::okf::write::VERSION);
    let mut all = Vec::new();
    sources("src-tauri/crates", &[".rs"], &mut all);
    sources("src", &[".ts", ".tsx"], &mut all);
    assert!(all.len() > 1_000, "{} sources", all.len());
    let naming = |words: &[&str]| -> Vec<&str> {
        let found = all
            .iter()
            .filter(|(_, code)| words.iter().any(|word| code.contains(word)));
        let mut found: Vec<&str> = found.map(|(path, _)| path.as_str()).collect();
        found.sort_unstable();
        found
    };
    let quoted = ["index.md", "log.md"].map(|name| format!("\"{name}"));
    assert_eq!(
        naming(&[&quoted[0], &quoted[1]]),
        [
            // The names a search and the notes leave aside, and OKF's own two.
            "src-tauri/crates/keeper-graph/src/export.rs",
            "src-tauri/crates/keeper-notes/src/lib.rs",
            "src-tauri/crates/keeper-notes/src/service_files.rs",
            "src-tauri/crates/keeper-ported/src/okf/doc.rs",
            "src-tauri/crates/keeper-settings-api/src/keys.rs",
        ]
    );
    let adapter = "src-tauri/crates/keeper-daemon/src/okf_files.rs";
    assert_eq!(naming(&["write::index(", "write::log("]), [adapter]);
    assert_eq!(
        naming(&["OkfFiles"]),
        ["src-tauri/crates/keeper-daemon/src/desktop.rs", adapter]
    );
}
