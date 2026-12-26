//! `graph.export`: one collection with everything below it leaves as an OKF 0.3
//! bundle (graph-modules E06 S6, D-96). It reads the drive and writes into the
//! folder a person chose, and nowhere else.
//!
//! **What is in it.** What the map holds below the collection, and beside it
//! what the drive's folders hold that has no node. A topic brings the pages that
//! carry its tag. Each thing stands once; the listing of any other place that
//! has it leads there.
//!
//! **Where it stands.** A file in the folder it lies in in the drive and under
//! its name there, also where the map holds it elsewhere: the texts are copied
//! byte for byte, and so their links still lead where they did. What has no file
//! gets a name from its title, made [`plain`] first.
//!
//! **In three steps** ([`gather`], [`Bundle::fetch`], [`Bundle::write`]): what
//! there is and where it goes; which files can be had, so that no page names one
//! that cannot; then the writing, the listings last and the one at the root last
//! of all. A folder without that one holds no whole bundle.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_files_api::ids::drive_key;
use keeper_files_api::names::{admit_name, fold, split_ending};
use keeper_graph_api::{EntryFile, EntryTexts, GraphExportLeftVm, GraphExportVm};
use keeper_ports::Source;
use serde_json::{json, Map, Value};

use super::rules::Rule;
use super::{
    object, text, DocumentReader, DocumentRules, Graph, NodeRow, Overlay, ReadError, CHUNK,
};
use crate::protocol::file_ref;
use crate::protocol::generated::revision_text;
use crate::protocol::okf::PRIORITY;
use crate::protocol::private::{is_private, judge, Judged};
use crate::river::{self, Reader};

#[path = "export_folder.rs"]
mod folder;
#[path = "export_page.rs"]
mod page;
#[path = "export_port.rs"]
pub mod port;

use folder::{chosen, Dir, Lost};
use port::{Changed, Head, Line, Okf};

/// The version of OKF a bundle is written in.
const VERSION: &str = "0.3";
/// The two names OKF keeps for itself: a folder's listing and the log.
const RESERVED: [&str; 2] = ["index.md", "log.md"];
/// The relation a place holds what is in it by.
const CONTAINS: &str = "contains";
/// The most bytes a name made from a title has, before its ending and a number.
const TITLE_BYTES: usize = 120;

/// Said of a folder another export of this keeper has not left yet.
pub(crate) const AT_WORK: &str =
    "Another export is still at work on this folder. Choose another one.";
pub(crate) const NO_PLACE: &str = "Only a folder, a topic or a module can be exported.";
pub(crate) const NOT_WHOLE: &str =
    "This drive's map has not arrived whole on this device yet: try again in a moment.";
const ALL_PRIVATE: &str =
    "This place is private, by itself or by the folder it lies in: without what is \
     private nothing is left to export.";
const DELETED: &str = "Its file was deleted from the drive.";
const NOT_KNOWN: &str = "This device does not know its file yet.";
const ELSEWHERE: &str = "Its file lies in another drive.";
const HIDDEN: &str = "It is hidden, and what is hidden is no part of a bundle.";
const OWN_LISTING: &str = "The bundle has a listing of its own under this name.";
const NO_PAGE: &str = "It is a word of the map's own vocabulary, not a page.";
const NO_TEXT: &str = "The map holds no text of it here that could be written.";
const NOT_UTF8: &str = "Its text is not in UTF-8, which a page has to be.";
const NO_FILES: &str = "No files are open here.";

/// What a page of the bundle is about.
#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    /// A text of the drive, by its entry.
    Page(String),
    /// Any other file of the drive, by its entry, copied as it is.
    Asset(String),
    /// A node without a file.
    Bare,
    /// The rules of a place, and what they say.
    Rules(String),
    /// What the node of a folder says that its listing has no room for.
    Overview,
    /// The same of the file that is the item with this number.
    About(usize),
}

/// A node as the person sees it: this device's waiting edits laid over it.
#[derive(Clone, Debug)]
struct Known {
    node: NodeRow,
    tags: BTreeSet<String>,
}

impl Known {
    fn property(&self, key: &str) -> Option<&Value> {
        self.node.properties.get(key)
    }

    /// It has the tag, or its own words have it.
    fn private(&self) -> bool {
        let words = [
            Some(self.node.title.as_str()),
            self.node.description.as_deref(),
        ];
        self.tags.iter().any(|tag| is_private(tag))
            || words
                .into_iter()
                .flatten()
                .any(|text| judge(text) == Judged::Private)
    }

    /// The order a folder lists its members in: by priority, then by title.
    fn rank(&self) -> (u8, String, &str) {
        let number = self.property(PRIORITY).and_then(river::number);
        (
            number.unwrap_or(u8::MAX),
            fold(&self.node.title),
            &self.node.id,
        )
    }
}

/// A relation of a node.
#[derive(Clone, Debug)]
struct Tie {
    relation: String,
    to: String,
    properties: Map<String, Value>,
}

/// A row of the drive's manifest.
#[derive(Clone, Debug)]
struct File {
    id: String,
    parent: Option<String>,
    name: String,
    dir: bool,
    live: bool,
    media_type: Option<String>,
    revision: Option<String>,
}

/// One file of the bundle, a listing or the log aside.
struct Item {
    what: What,
    known: Option<Known>,
    folder: usize,
    name: String,
    /// As a listing says it; a page without a node says it itself.
    title: String,
    description: Option<String>,
    /// Where the bytes of its file stand.
    here: Option<PathBuf>,
    /// It cannot be had, so it will not be in the bundle.
    lost: bool,
    /// It is tagged so, by its node or in its own text, or its folder is private.
    private: bool,
}

/// One folder of the bundle.
struct Folder {
    known: Option<Known>,
    /// The drive's own folder it stands for.
    entry: Option<String>,
    above: Option<usize>,
    name: String,
    /// From the bundle's root, with a `/` at its end; empty for the root.
    path: String,
    title: String,
    description: Option<String>,
    /// The names in it, by their fold: a disk may take two of one fold for one.
    taken: HashSet<String>,
    /// The last number tried for a name and who has the first, by that name's fold.
    numbers: HashMap<String, (usize, Member)>,
    lists: Vec<Member>,
    listed: HashSet<Member>,
    /// It is tagged so, or lies in one that is.
    private: bool,
}

/// What a listing leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Member {
    Folder(usize),
    Item(usize),
}

/// Something the answer names, with the reason.
struct Left {
    folder: usize,
    name: String,
    why: String,
    of: Of,
}

/// What it is.
#[derive(Clone, Copy, Debug)]
enum Of {
    /// Something that has a place in the bundle.
    Member(Member),
    /// The same, called otherwise there, for the second had its name.
    Renamed(Member, Member),
    /// Something that has none, and whether it is private.
    Nothing(bool),
}

/// The nodes a folder lists that may stand elsewhere: looked at once everything in
/// the drive's own folders has its place. Folders come first, and of those the one
/// that lies least deep in its drive, so that whatever lies in one is found in it.
#[derive(Default)]
struct Later {
    folders: BTreeMap<(usize, usize), (usize, Known)>,
    others: VecDeque<(usize, Known)>,
}

impl Later {
    fn next(&mut self) -> Option<(usize, Known)> {
        let folder = self.folders.pop_first().map(|(_, folder)| folder);
        folder.or_else(|| self.others.pop_front())
    }
}

/// How far an export is, for whoever asks meanwhile.
#[derive(Default)]
pub(crate) struct Run {
    pub(crate) folder: String,
    /// It writes nothing, so it is in nobody's way.
    look: bool,
    pages: AtomicU32,
    assets: AtomicU32,
    of: AtomicU32,
    done: Mutex<Option<GraphExportVm>>,
    pub(crate) ended: tokio::sync::Notify,
}

impl Run {
    pub(crate) fn of(folder: String, look: bool) -> Self {
        Self {
            folder,
            look,
            ..Self::default()
        }
    }

    pub(crate) fn end(&self, answer: GraphExportVm) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        self.ended.notify_waiters();
    }

    /// What came of it, once it is over.
    pub(crate) fn answer(&self) -> Option<GraphExportVm> {
        let done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        done.clone()
    }

    /// How it stands before it is over.
    pub(crate) fn now(&self, run: &str) -> GraphExportVm {
        let (pages, assets, of) = self.counts();
        GraphExportVm {
            run: Some(run.to_owned()),
            sentence: match of {
                0 => "Looking at what is there…".to_owned(),
                of => format!("{} of {of} written", pages.saturating_add(assets)),
            },
            folder: self.folder.clone(),
            pages,
            assets,
            of,
            ..GraphExportVm::default()
        }
    }

    fn counts(&self) -> (u32, u32, u32) {
        let of = |count: &AtomicU32| count.load(Ordering::Relaxed);
        (of(&self.pages), of(&self.assets), of(&self.of))
    }

    /// Of one that ended before its end, in whatever way.
    pub(crate) fn stopped(&self, why: &str, left_out: Vec<GraphExportLeftVm>) -> GraphExportVm {
        let (pages, assets, of) = self.counts();
        let stands = match (pages, assets) {
            (0, 0) => "No page and no file stands in the folder".to_owned(),
            _ => format!(
                "{} and {} stand in the folder, whole, without the listing that makes a bundle of them",
                many(pages, "page"),
                many(assets, "file")
            ),
        };
        GraphExportVm {
            sentence: format!(
                "The export stopped: {}. {stands}. Empty the folder before you export into it again.",
                why.trim_end_matches('.')
            ),
            folder: self.folder.clone(),
            pages,
            assets,
            of,
            left_out,
            ..GraphExportVm::default()
        }
    }
}

fn many(n: u32, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

/// What an export is made with.
pub(crate) struct Asked {
    pub(crate) source: Source,
    pub(crate) server: String,
    /// Where this device keeps the domain's state.
    pub(crate) state: PathBuf,
    pub(crate) collection: String,
    /// What is private goes along.
    pub(crate) private: bool,
    /// Only how many private ones there are is asked.
    pub(crate) look: bool,
    pub(crate) documents: Option<DocumentReader>,
    pub(crate) files: Option<Arc<dyn EntryTexts>>,
    pub(crate) okf: Arc<dyn Okf>,
    /// The kind of the domain (`personal`, …), where it is known.
    pub(crate) kind: Option<String>,
}

/// The folder an export was given, open and looked at.
pub(crate) struct Chosen {
    root: Dir,
    pub(crate) path: String,
}

/// `folder` for the export `asked`, or why nothing is written into it.
pub(crate) fn admit(asked: &Asked, folder: &str) -> Result<Chosen, String> {
    if let Some(why) = refused(asked).map_err(|error| error.sentence())? {
        return Err(why.to_owned());
    }
    let (root, path) = chosen(folder, &asked.state)?;
    Ok(Chosen {
        root,
        path: path.display().to_string(),
    })
}

/// Why there is nothing to export at the collection.
fn refused(asked: &Asked) -> Result<Option<&'static str>, ReadError> {
    let graph = Graph::new(asked.source.replica.as_ref(), &asked.source.database);
    let overlay = river::overlay(&graph, &asked.source, &asked.state, &asked.server);
    if !graph.whole() || !files_are_here(&graph)? {
        return Ok(Some(match graph.ready() {
            true => NOT_WHOLE,
            false => super::NOT_HERE,
        }));
    }
    let node = super::find(&graph, &overlay, &asked.collection)?;
    Ok(match node.filter(|node| node.active()) {
        None => Some(super::NO_NODE),
        Some(node) if node.kind != "Collection" => Some(NO_PLACE),
        Some(_) => None,
    })
}

/// Whether the rows of every drive of the domain are here: a file without a node
/// is known by those alone, and nobody could name one that has not arrived.
fn files_are_here(graph: &Graph<'_>) -> Result<bool, ReadError> {
    let granted = |table: &str, variable: &str| {
        let granted = graph.replica.granted(table, variable);
        granted.map_err(|error| ReadError::Replica(error.to_string()))
    };
    let head = "SELECT drives FROM files_head WHERE id = ?1";
    let head = match graph.query(head, &[json!(graph.domain)]) {
        Ok(rows) => rows,
        // A device that follows no files says of each that it does not know it.
        Err(ReadError::NotHere) => return Ok(true),
        Err(error) => return Err(error),
    };
    let Some(drives) = head.first().and_then(|row| row.get("drives")) else {
        // A domain may have no drive; else its head is on its way.
        let known = granted("files_head", "files_domain")?;
        return Ok(known.iter().any(|domain| domain == graph.domain));
    };
    let drives = match drives {
        Value::String(raw) => serde_json::from_str(raw).unwrap_or_default(),
        drives => drives.clone(),
    };
    let here = granted("files_entries", "files_drive")?;
    let names = drives.as_array().into_iter().flatten();
    let mut names = names.filter_map(|drive| drive.get("name")?.as_str());
    Ok(names.all(|name| here.contains(&drive_key(graph.domain, name))))
}

/// Write the bundle, saying in `run` how far it is.
pub(crate) fn export(asked: &Asked, chosen: &Chosen, run: &Run) -> GraphExportVm {
    let mut graph = Graph::new(asked.source.replica.as_ref(), &asked.source.database);
    graph = graph.reading(asked.documents);
    let overlay = river::overlay(&graph, &asked.source, &asked.state, &asked.server);
    let mut bundle = Bundle {
        asked,
        graph: &graph,
        overlay: &overlay,
        folders: Vec::new(),
        items: Vec::new(),
        nodes: HashMap::new(),
        entries: HashMap::new(),
        parents: HashMap::new(),
        drives: HashMap::new(),
        marked: HashMap::new(),
        secret: HashMap::new(),
        left_out: Vec::new(),
        left: HashSet::new(),
        put_off: 0,
        paths: HashSet::new(),
        ties_left: 0,
    };
    // Nothing is named before it is known what is private.
    if let Err(error) = gather(&mut bundle).and_then(|()| bundle.mark()) {
        return run.stopped(&error.sentence(), Vec::new());
    }
    // It went between the look at it and this.
    if bundle.folders.is_empty() {
        return run.stopped(super::NO_NODE, Vec::new());
    }
    if !asked.look && bundle.hides(Member::Folder(0)) {
        return GraphExportVm {
            sentence: ALL_PRIVATE.to_owned(),
            folder: chosen.path.clone(),
            private_left: bundle.left_private(),
            ..GraphExportVm::default()
        };
    }
    if let Err(error) = bundle.fetch() {
        return run.stopped(&error.sentence(), bundle.told());
    }
    if asked.look {
        let private = bundle.left_private();
        return GraphExportVm {
            looked: true,
            sentence: match private {
                0 => "Nothing here is private.".to_owned(),
                1 => "1 of the pages and files here is private.".to_owned(),
                n => format!("{n} of the pages and files here are private."),
            },
            folder: chosen.path.clone(),
            private_left: private,
            ..GraphExportVm::default()
        };
    }
    bundle.paths = bundle.all_paths();
    let all = (0..bundle.items.len()).filter(|at| bundle.stands(*at));
    run.of.store(river::len(all.count()), Ordering::Relaxed);
    if let Err(why) = bundle.write(&chosen.root, run) {
        return run.stopped(&why, bundle.told());
    }
    let (pages, assets, of) = run.counts();
    let (private, private_left) = match asked.private {
        true => (bundle.private_in(), 0),
        false => (0, bundle.left_private()),
    };
    GraphExportVm {
        ok: true,
        sentence: bundle.sentence((pages, assets), (private, private_left)),
        folder: chosen.path.clone(),
        pages,
        assets,
        of,
        private,
        private_left,
        ties_left: bundle.ties_left,
        left_out: bundle.told(),
        ..GraphExportVm::default()
    }
}

struct Bundle<'a> {
    asked: &'a Asked,
    graph: &'a Graph<'a>,
    overlay: &'a Overlay,
    folders: Vec<Folder>,
    items: Vec<Item>,
    /// Where each node stands.
    nodes: HashMap<String, Member>,
    /// Where each entry of the drive does.
    entries: HashMap<String, Member>,
    /// The folder above each entry met on the way up, and its name.
    parents: HashMap<String, Option<(String, String)>>,
    drives: HashMap<String, page::Drive>,
    /// Whether each folder of the drive is marked as outside content on the map.
    marked: HashMap<String, bool>,
    /// Whether each is private there.
    secret: HashMap<String, bool>,
    left_out: Vec<Left>,
    /// The nodes below the collection that are not in the bundle.
    left: HashSet<String>,
    /// How many were put off ([`Later`]), so that each has its turn.
    put_off: usize,
    /// Every path of the bundle, a folder's without its last `/`.
    paths: HashSet<String>,
    ties_left: u32,
}

/// What there is below the collection, and where each of it goes.
fn gather(bundle: &mut Bundle<'_>) -> Result<(), ReadError> {
    let mut found = bundle.known(std::slice::from_ref(&bundle.asked.collection))?;
    let Some(root) = found.pop() else {
        return Ok(());
    };
    let mut queue = VecDeque::new();
    let mut later = Later::default();
    bundle.open(None, String::new(), Some(root), &mut queue)?;
    loop {
        while let Some(at) = queue.pop_front() {
            bundle.fill(at, &mut queue, &mut later)?;
        }
        let Some((at, known)) = later.next() else {
            break;
        };
        match bundle.nodes.get(&known.node.id).copied() {
            Some(member) => bundle.list(at, member),
            None => {
                let entry = bundle.entry_of(&known)?;
                bundle.place(at, known, entry, &mut queue)?;
            }
        }
    }
    bundle.add_rules()?;
    bundle.add_words()
}

impl Bundle<'_> {
    // ── What there is ─────────────────────────────────────────────────────

    /// The active nodes of `ids`, as set: this device's waiting edits over them,
    /// and those only such an edit makes.
    fn known(&self, ids: &[String]) -> Result<Vec<Known>, ReadError> {
        let mut nodes = self.graph.nodes(ids)?;
        let mut tags = self.graph.tags_among(ids)?;
        for node in self.overlay.created_nodes() {
            if ids.contains(&node.id) {
                nodes.entry(node.id.clone()).or_insert(node);
            }
        }
        let shown = nodes
            .into_values()
            .filter(|node| node.active() && !self.overlay.archiving(&node.id));
        Ok(shown
            .map(|node| {
                let mut tags = tags.remove(&node.id).unwrap_or_default();
                let node = self.overlay.shown_as(node, &mut tags);
                Known { node, tags }
            })
            .collect())
    }

    /// The relations of node `id` to others, as set.
    fn ties(&self, id: &str) -> Result<Vec<Tie>, ReadError> {
        let (gone, back) = (self.overlay.archived_edges(), self.overlay.restored_edges());
        let rows = self.graph.query(
            "SELECT id, to_id, type, properties, lifecycle FROM kg_edges \
             WHERE graph = ?1 AND from_id = ?2 ORDER BY type, id",
            &[json!(self.graph.domain), json!(id)],
        )?;
        let mut ties = Vec::new();
        for row in &rows {
            let read = |key: &str| text(row, key).unwrap_or_default();
            let edge = read("id");
            let holds = match read("lifecycle") == "active" {
                true => !gone.contains(edge.as_str()),
                false => back.contains(edge.as_str()),
            };
            if holds {
                ties.push(Tie {
                    relation: read("type"),
                    to: read("to_id"),
                    properties: object(row.get("properties")),
                });
            }
        }
        let made = self.overlay.created_edges().into_iter();
        ties.extend(made.filter(|edge| edge.from == id).map(|edge| Tie {
            relation: edge.relation,
            to: edge.to,
            properties: Map::new(),
        }));
        Ok(ties)
    }

    /// The manifest's rows where `clause` holds of `f`; none where this device
    /// follows no files of the domain.
    fn files(&self, clause: &str, bound: Value) -> Result<Vec<(File, Option<String>)>, ReadError> {
        let sql = format!(
            "SELECT f.id AS id, f.parent_id AS parent, f.name AS name, f.kind AS kind, \
               f.lifecycle AS lifecycle, f.media_type AS media_type, f.revision AS revision, \
               r.node_id AS node \
             FROM files_entries f LEFT JOIN kg_file_refs r \
               ON r.entry_id = f.id AND r.graph = f.domain \
             WHERE f.domain = ?1 AND {clause} GROUP BY f.id ORDER BY f.name_fold, f.id"
        );
        let rows = match self.graph.query(&sql, &[json!(self.graph.domain), bound]) {
            Ok(rows) => rows,
            Err(ReadError::NotHere) => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(rows
            .iter()
            .filter_map(|row| {
                let id = text(row, "id")?;
                let file = File {
                    parent: text(row, "parent").filter(|parent| *parent != id),
                    name: text(row, "name").unwrap_or_default(),
                    dir: text(row, "kind")? == "dir",
                    live: text(row, "lifecycle")? == "live",
                    media_type: text(row, "media_type"),
                    revision: row.get("revision").and_then(revision_text),
                    id,
                };
                Some((file, text(row, "node")))
            })
            .collect())
    }

    fn file(&self, entry: &str) -> Result<Option<File>, ReadError> {
        let found = self.files("f.id = ?2", json!(entry))?;
        Ok(found.into_iter().next().map(|(file, _)| file))
    }

    /// The entry `known` names: none, or one of another domain, or one this
    /// device does or does not know.
    fn entry_of(&self, known: &Known) -> Result<Entry, ReadError> {
        let Some(named) = file_ref::named(&known.node.image_with_kind()) else {
            return Ok(Entry::None);
        };
        if named.domain != self.graph.domain {
            return Ok(Entry::Elsewhere);
        }
        let file = self.file(&named.entry_id)?;
        Ok(file.map_or(Entry::Unknown, Entry::File))
    }

    // ── Where it goes ─────────────────────────────────────────────────────

    fn open(
        &mut self,
        above: Option<usize>,
        name: String,
        known: Option<Known>,
        queue: &mut VecDeque<usize>,
    ) -> Result<usize, ReadError> {
        let entry = match known.as_ref().map(|known| self.entry_of(known)) {
            Some(entry) => match entry? {
                Entry::File(file) if file.live && file.dir => Some(file.id),
                _ => None,
            },
            None => None,
        };
        Ok(self.open_at(above, name, known, entry, queue))
    }

    fn open_at(
        &mut self,
        above: Option<usize>,
        name: String,
        known: Option<Known>,
        entry: Option<String>,
        queue: &mut VecDeque<usize>,
    ) -> usize {
        let at = self.folders.len();
        let path = match above {
            Some(above) => format!("{}{name}/", self.folders[above].path),
            None => String::new(),
        };
        if let Some(known) = &known {
            self.nodes.insert(known.node.id.clone(), Member::Folder(at));
        }
        if let Some(entry) = &entry {
            let first = self.entries.entry(entry.clone());
            first.or_insert(Member::Folder(at));
        }
        let title = known.as_ref().map(|known| known.node.title.clone());
        self.folders.push(Folder {
            title: title.unwrap_or_else(|| name.clone()),
            description: known
                .as_ref()
                .and_then(|known| known.node.description.clone()),
            known,
            entry,
            above,
            name,
            path,
            taken: RESERVED.iter().map(|name| fold(name)).collect(),
            numbers: HashMap::new(),
            lists: Vec::new(),
            listed: HashSet::new(),
            private: false,
        });
        if let Some(above) = above {
            self.list(above, Member::Folder(at));
        }
        queue.push_back(at);
        at
    }

    fn list(&mut self, at: usize, member: Member) {
        let folder = &mut self.folders[at];
        if member != Member::Folder(at) && folder.listed.insert(member) {
            folder.lists.push(member);
        }
    }

    fn leave(&mut self, at: usize, name: &str, why: impl Into<String>, of: Of) {
        self.left_out.push(Left {
            folder: at,
            name: name.to_owned(),
            why: why.into(),
            of,
        });
    }

    /// What the answer names. Nothing private is among it unless that was to go
    /// along: it is counted.
    fn told(&self) -> Vec<GraphExportLeftVm> {
        let hidden = |left: &Left| {
            self.hides(Member::Folder(left.folder))
                || match left.of {
                    Of::Member(member) => self.hides(member),
                    // A number says enough of what is not there.
                    Of::Renamed(member, first) => self.hides(member) || self.hides(first),
                    Of::Nothing(private) => private && !self.asked.private,
                }
        };
        let named = self.left_out.iter().filter(|left| !hidden(left));
        named
            .map(|left| GraphExportLeftVm {
                name: format!("{}{}", self.folders[left.folder].path, left.name),
                why: left.why.clone(),
            })
            .collect()
    }

    // ── What is private ───────────────────────────────────────────────────

    /// Mark what the map says is private: whoever has the tag, and all that lies in
    /// a folder that has it, one of the bundle or one of the drive above what is
    /// exported. What a file says itself is read with its text.
    fn mark(&mut self) -> Result<(), ReadError> {
        for at in 0..self.folders.len() {
            let folder = &self.folders[at];
            // The folder above stands before it.
            let above = folder.above.map(|above| self.folders[above].private);
            let tagged = folder.known.as_ref().is_some_and(Known::private);
            let entry = folder.entry.clone();
            self.folders[at].private =
                tagged || above == Some(true) || self.is_below_private(entry.as_deref())?;
        }
        for at in 0..self.items.len() {
            let item = &self.items[at];
            let tagged = item.known.as_ref().is_some_and(Known::private);
            let above = self.folders[item.folder].private;
            let entry = match &item.what {
                What::Page(entry) | What::Asset(entry) => Some(entry.clone()),
                What::About(of) => {
                    self.items[at].private = self.items[*of].private;
                    continue;
                }
                _ => None,
            };
            let known = self.items[at]
                .known
                .as_ref()
                .map(|known| known.node.id.clone());
            let holds = match known {
                Some(id) if !tagged => self.holds_a_marked_text(&id)?,
                _ => false,
            };
            self.items[at].private =
                tagged || holds || above || self.is_below_private(entry.as_deref())?;
        }
        Ok(())
    }

    /// Whether a folder of the drive above `entry` is private.
    fn is_below_private(&mut self, entry: Option<&str>) -> Result<bool, ReadError> {
        let Some(entry) = entry else {
            return Ok(false);
        };
        // It reads the way up.
        self.lies(entry)?;
        let mut at = entry.to_owned();
        while let Some(Some((above, _))) = self.parents.get(&at) {
            at.clone_from(above);
            let private = match self.secret.get(&at) {
                Some(private) => *private,
                None => {
                    let node = self.graph.bound(self.overlay, &at);
                    let node = node.map_err(ReadError::Replica)?;
                    let ids: Vec<String> = node.into_iter().map(|node| node.id).collect();
                    let private = self.known(&ids)?.iter().any(Known::private);
                    self.secret.insert(at.clone(), private);
                    private
                }
            };
            if private {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `member` is private and does not go along.
    fn hides(&self, member: Member) -> bool {
        let private = match member {
            Member::Folder(at) => self.folders[at].private,
            Member::Item(at) => self.items[at].private,
        };
        private && !self.asked.private
    }

    /// Whether item `at` is in the bundle.
    fn stands(&self, at: usize) -> bool {
        !self.items[at].lost && !self.hides(Member::Item(at))
    }

    /// The private pages and files, one that has a page beside it once.
    fn private(&self) -> impl Iterator<Item = &Item> {
        let beside = |item: &&Item| !matches!(item.what, What::About(_));
        let private = self.items.iter().filter(|item| item.private);
        private.filter(beside)
    }

    fn private_in(&self) -> u32 {
        river::len(self.private().filter(|item| !item.lost).count())
    }

    /// How many private ones are not in a bundle without them, those among them that
    /// have no place in any.
    fn left_private(&self) -> u32 {
        let nowhere = self.left_out.iter();
        let nowhere = nowhere.filter(|left| matches!(left.of, Of::Nothing(true)));
        river::len(self.private().count() + nowhere.count())
    }

    /// Leave the node `known` out for good: a relation to it leads to something that
    /// is named already.
    fn pass_over(&mut self, at: usize, known: &Known, why: &str) {
        self.left.insert(known.node.id.clone());
        self.leave(at, &known.node.title, why, Of::Nothing(known.private()));
    }

    /// What stands in folder `at`: first what is a file or a folder of the drive,
    /// under the very name it has there; then what gets a name from its title.
    fn fill(
        &mut self,
        at: usize,
        queue: &mut VecDeque<usize>,
        later: &mut Later,
    ) -> Result<(), ReadError> {
        let held = self.folders[at].known.clone();
        let mut members = Vec::new();
        if let Some(place) = &held {
            let ties = self.ties(&place.node.id)?;
            let held = ties.into_iter().filter(|tie| tie.relation == CONTAINS);
            let ids: BTreeSet<String> = held.map(|tie| tie.to).collect();
            let ids: Vec<String> = ids.into_iter().collect();
            for known in self.known(&ids)? {
                let entry = self.entry_of(&known)?;
                members.push((known, entry));
            }
        }
        members.sort_by(|(a, _), (b, _)| a.rank().cmp(&b.rank()));
        let folder = self.folders[at].entry.clone();
        let mut unfiled = Vec::new();
        for (known, entry) in members {
            let elsewhere = match &entry {
                Entry::File(file) => file.live && file.parent != folder,
                _ => false,
            };
            match self.nodes.get(&known.node.id).copied() {
                Some(member) => self.list(at, member),
                None if elsewhere => self.put_off(at, known, later)?,
                None => match entry {
                    Entry::File(_) => self.place(at, known, entry, queue)?,
                    entry => unfiled.push((known, entry)),
                },
            }
        }
        if let Some(topic) = &held {
            for known in self.carried(&topic.node.id)? {
                self.put_off(at, known, later)?;
            }
        }
        if let Some(folder) = folder {
            self.fill_from_drive(at, &folder, queue)?;
        }
        // Last: what is on the map alone takes no file's name.
        for (known, entry) in unfiled {
            match self.nodes.get(&known.node.id).copied() {
                Some(member) => self.list(at, member),
                None => self.place(at, known, entry, queue)?,
            }
        }
        Ok(())
    }

    /// Look at `known` of folder `at` again later.
    fn put_off(&mut self, at: usize, known: Known, later: &mut Later) -> Result<(), ReadError> {
        if known.node.kind != "Collection" {
            later.others.push_back((at, known));
            return Ok(());
        }
        let depth = match self.entry_of(&known)? {
            Entry::File(file) => {
                let lies = self.lies(&file.id)?;
                lies.map_or(0, |lies| lies.path.matches('/').count() + 1)
            }
            _ => 0,
        };
        self.put_off += 1;
        later.folders.insert((depth, self.put_off), (at, known));
        Ok(())
    }

    /// What lies in the drive's `folder`, which folder `at` stands for.
    fn fill_from_drive(
        &mut self,
        at: usize,
        folder: &str,
        queue: &mut VecDeque<usize>,
    ) -> Result<(), ReadError> {
        let lying = self.files(
            "f.parent_id = ?2 AND f.id <> ?2 AND f.lifecycle = 'live'",
            json!(folder),
        )?;
        let nodes: Vec<String> = lying.iter().filter_map(|(_, node)| node.clone()).collect();
        let mut nodes: HashMap<String, Known> = self
            .known(&nodes)?
            .into_iter()
            .map(|known| (known.node.id.clone(), known))
            .collect();
        for (file, node) in lying {
            if self.entries.contains_key(&file.id) {
                continue;
            }
            let known = node.and_then(|node| nodes.remove(&node));
            self.place_file(at, file, known, queue);
        }
        Ok(())
    }

    /// Every active node with the tag of the topic `id`, in its order.
    fn carried(&self, id: &str) -> Result<Vec<Known>, ReadError> {
        let reader = Reader {
            graph: self.graph,
            domain: self.graph.domain,
        };
        let Some(topic) = reader.node(id)?.and_then(|item| item.node.tag) else {
            return Ok(Vec::new());
        };
        let (carrying, bound) = river::carrying(self.graph.domain, &topic);
        let sql = format!(
            "SELECT DISTINCT nt.node_id AS id {carrying} AND {}",
            river::may_join("?")
        );
        let mut params = bound.to_vec();
        params.extend([json!(id), json!(id)]);
        let rows = self.graph.query(&sql, &params)?;
        let ids: Vec<String> = rows.iter().filter_map(|row| text(row, "id")).collect();
        let mut found = self.known(&ids)?;
        found.sort_by(|a, b| a.rank().cmp(&b.rank()));
        Ok(found)
    }

    /// Give node `known` its place in folder `at`.
    fn place(
        &mut self,
        at: usize,
        known: Known,
        entry: Entry,
        queue: &mut VecDeque<usize>,
    ) -> Result<(), ReadError> {
        let title = known.node.title.clone();
        if matches!(known.node.kind.as_str(), "Vocabulary" | "Tag") {
            self.pass_over(at, &known, NO_PAGE);
            return Ok(());
        }
        let folder = known.node.kind == "Collection";
        match entry {
            Entry::File(file) if file.live && (folder == file.dir) => {
                self.place_file(at, file, Some(known), queue);
            }
            // A folder of the map alone, whatever became of the drive's.
            _ if folder => {
                let next = Member::Folder(self.folders.len());
                let name = self.name(at, &plain(&title), "", next);
                self.open(Some(at), name, Some(known), queue)?;
            }
            Entry::File(file) if !file.live => self.pass_over(at, &known, DELETED),
            Entry::Unknown => self.pass_over(at, &known, NOT_KNOWN),
            Entry::Elsewhere => self.pass_over(at, &known, ELSEWHERE),
            Entry::None | Entry::File(_) => {
                self.add(at, What::Bare, Some(known), &plain(&title), ".md");
            }
        }
        Ok(())
    }

    /// Give a live entry of the drive its place in folder `at`, with its node
    /// where it has one.
    fn place_file(
        &mut self,
        at: usize,
        file: File,
        known: Option<Known>,
        queue: &mut VecDeque<usize>,
    ) {
        // A drive admits no other name; a row is what a server sent.
        let named = match admit_name(&file.name) {
            Ok(()) => file.name,
            // The top of a drive has none.
            Err(_) => plain(match &known {
                Some(known) if file.name.is_empty() => &known.node.title,
                _ => &file.name,
            }),
        };
        if named.starts_with('.') {
            let private = known.as_ref().is_some_and(Known::private);
            self.left.extend(known.map(|known| known.node.id));
            self.leave(at, &named, HIDDEN, Of::Nothing(private));
            return;
        }
        if file.dir {
            let next = Member::Folder(self.folders.len());
            let name = self.name(at, &named, "", next);
            self.open_at(Some(at), name, known, Some(file.id), queue);
            return;
        }
        let lower = named.to_ascii_lowercase();
        if known.is_none() && RESERVED.contains(&lower.as_str()) {
            self.leave(at, &named, OWN_LISTING, Of::Nothing(false));
            return;
        }
        let entry = file.id;
        let item = match named
            .len()
            .checked_sub(3)
            .filter(|_| lower.ends_with(".md"))
        {
            // Only `.md` in small letters names a page.
            Some(stem) => self.add(at, What::Page(entry.clone()), known, &named[..stem], ".md"),
            None => {
                let (stem, ending) = split_ending(&named);
                self.add(at, What::Asset(entry.clone()), known, stem, ending)
            }
        };
        self.entries.entry(entry).or_insert(Member::Item(item));
    }

    /// A file of the bundle in folder `at`, called `stem` and `ending`.
    fn add(
        &mut self,
        at: usize,
        what: What,
        known: Option<Known>,
        stem: &str,
        ending: &str,
    ) -> usize {
        let item = self.items.len();
        let name = self.name(at, stem, ending, Member::Item(item));
        let node = known.as_ref().map(|known| &known.node);
        let title = node.map_or_else(|| name.clone(), |node| node.title.clone());
        let description = node.and_then(|node| node.description.clone());
        // What only adds to a folder or a file does not stand for its node.
        if !matches!(what, What::Overview | What::About(_)) {
            if let Some(node) = node {
                self.nodes.insert(node.id.clone(), Member::Item(item));
            }
        }
        self.items.push(Item {
            what,
            known,
            folder: at,
            name,
            title,
            description,
            here: None,
            lost: false,
            private: false,
        });
        self.list(at, Member::Item(item));
        item
    }

    /// A name nothing in folder `at` has, for `of`. The second of one name is
    /// numbered, and named in the answer: a link to it by that name leads to the
    /// first.
    fn name(&mut self, at: usize, stem: &str, ending: &str, of: Member) -> String {
        let folder = &mut self.folders[at];
        let asked = format!("{stem}{ending}");
        let numbers = folder.numbers.entry(fold(&asked));
        let (number, first) = numbers.or_insert((0, of));
        let first = *first;
        let name = loop {
            *number += 1;
            let counted = match *number {
                1 => String::new(),
                n => format!(" {n}"),
            };
            let room =
                keeper_files_api::MAX_NAME_BYTES.saturating_sub(counted.len() + ending.len());
            let name = format!("{}{counted}{ending}", cut(stem, room));
            if folder.taken.insert(fold(&name)) {
                break name;
            }
        };
        if *number > 1 {
            let why = format!("Its name was taken, so it is called “{name}” here.");
            self.leave(at, &asked, why, Of::Renamed(of, first));
        }
        name
    }

    /// The rules of every place of the bundle, each a page in the first of its
    /// places.
    fn add_rules(&mut self) -> Result<(), ReadError> {
        for at in 0..self.folders.len() {
            let Some(place) = self.folders[at].known.as_ref().map(|k| k.node.id.clone()) else {
                continue;
            };
            for rule in super::rules::scoped(self.graph, self.overlay, &place)? {
                let Rule { id, content, .. } = rule;
                if self.nodes.contains_key(&id) || self.left.contains(&id) {
                    continue;
                }
                let said = content.map(|(_, _, text)| text).unwrap_or_default();
                // A rule taken away is not among them.
                for known in self.known(std::slice::from_ref(&id))? {
                    if said.trim().is_empty() {
                        self.pass_over(at, &known, NO_TEXT);
                        continue;
                    }
                    let stem = plain(&known.node.title);
                    self.add(at, What::Rules(said.clone()), Some(known), &stem, ".md");
                }
            }
        }
        Ok(())
    }

    /// A page beside each folder and each file whose node says what a listing
    /// has no room for.
    fn add_words(&mut self) -> Result<(), ReadError> {
        for at in 0..self.folders.len() {
            let Some(known) = self.folders[at].known.clone() else {
                continue;
            };
            if self.says_more(&known, true)? {
                self.add(at, What::Overview, Some(known), "overview", ".md");
            }
        }
        for at in 0..self.items.len() {
            let item = &self.items[at];
            let (folder, known, name) = (item.folder, item.known.clone(), item.name.clone());
            let What::Asset(entry) = item.what.clone() else {
                continue;
            };
            let more = match &known {
                Some(known) => self.says_more(known, false)?,
                None => false,
            };
            // What came from outside never leaves without a word that it did.
            if more || self.came_from_outside(known.as_ref(), &entry)? {
                self.add(folder, What::About(at), known, &name, ".md");
            }
        }
        Ok(())
    }

    // ── What can be had ───────────────────────────────────────────────────

    /// Ask for every file, so that nothing written names one that is not there. What
    /// is left out is not asked for, and for a look only what may say it is private.
    fn fetch(&mut self) -> Result<(), ReadError> {
        for at in 0..self.items.len() {
            let (entry, page) = match &self.items[at].what {
                What::Page(entry) => (entry.clone(), true),
                What::Asset(entry) => (entry.clone(), false),
                // Beside its file, which stands before it, or not at all.
                What::About(of) => {
                    let of = *of;
                    self.items[at].lost = self.items[of].lost;
                    self.items[at].private |= self.items[of].private;
                    continue;
                }
                _ => continue,
            };
            let taggable = keeper_private::can_hold_a_tag(&self.items[at].name);
            let judge_asset = !page && taggable && !self.asked.private;
            if self.hides(Member::Item(at)) || (self.asked.look && !page && !judge_asset) {
                continue;
            }
            let max_bytes = keeper_private::max_bytes_for(&self.items[at].name);
            match self.bytes(&entry) {
                // A page is read here already: one that names it may be written first.
                Ok(here) if page => {
                    if !self.asked.private
                        && std::fs::metadata(&here).map_or(true, |meta| meta.len() > max_bytes)
                    {
                        self.items[at].private = true;
                        continue;
                    }
                    match read_bounded(&here, max_bytes, !self.asked.private) {
                        Ok(None) => self.items[at].private = true,
                        Ok(Some(bytes)) => match String::from_utf8(bytes) {
                            Ok(text) => {
                                self.items[at].private |= self.says_private(&entry, &text)?;
                                self.items[at].here = Some(here);
                            }
                            Err(_) => self.lose(at, NOT_UTF8.to_owned()),
                        },
                        Err(error) => self.lose(at, away(&error.to_string())),
                    }
                }
                Ok(here) if judge_asset => {
                    match read_bounded(&here, max_bytes, true) {
                        Ok(Some(bytes))
                            if keeper_private::judge_bytes(&self.items[at].name, &bytes) =>
                        {
                            self.items[at].here = Some(here);
                        }
                        // Oversized, unreadable, non-UTF-8, or marked: fail closed.
                        Ok(Some(_) | None) | Err(_) => {
                            self.items[at].private = true;
                        }
                    }
                }
                Ok(here) => self.items[at].here = Some(here),
                Err(why) => self.lose(at, away(&why)),
            }
        }
        Ok(())
    }

    fn bytes(&self, entry: &str) -> Result<PathBuf, String> {
        let Some(files) = &self.asked.files else {
            return Err(NO_FILES.to_owned());
        };
        match files.file(&self.asked.server, self.graph.domain, entry) {
            EntryFile::Here(path) => Ok(path),
            EntryFile::Unreadable(why) => Err(why),
        }
    }

    fn lose(&mut self, at: usize, why: String) {
        let (folder, name) = (self.items[at].folder, self.items[at].name.clone());
        self.items[at].lost = true;
        self.leave(folder, &name, why, Of::Member(Member::Item(at)));
    }

    fn all_paths(&self) -> HashSet<String> {
        let folders = (0..self.folders.len()).map(Member::Folder);
        let items = (0..self.items.len()).map(Member::Item);
        let paths = folders.chain(items).filter_map(|member| self.path(member));
        paths
            .map(|path| path.trim_end_matches('/').to_owned())
            .collect()
    }

    /// The bundle's path of `member`, without the `/` before it; `None` where it
    /// is not in the bundle.
    fn path(&self, member: Member) -> Option<String> {
        match member {
            _ if self.hides(member) => None,
            Member::Folder(at) => Some(self.folders[at].path.clone()),
            Member::Item(at) => {
                let item = &self.items[at];
                (!item.lost).then(|| format!("{}{}", self.folders[item.folder].path, item.name))
            }
        }
    }

    // ── Writing ───────────────────────────────────────────────────────────

    fn write(&mut self, root: &Dir, run: &Run) -> Result<(), String> {
        // It was empty when it was chosen, and the files may have taken a while.
        match root.first() {
            Ok(None) => {}
            Ok(Some(name)) => return Err(taken_by(&name)),
            Err(error) => return Err(format!("the folder could not be read ({error})")),
        }
        let into = |at: usize, folders: &[Folder]| -> Result<Option<Dir>, String> {
            let mut steps = Vec::new();
            let mut up = Some(at);
            while let Some(folder) = up {
                up = folders[folder].above;
                if up.is_some() {
                    steps.push(folder);
                }
            }
            let mut dir: Option<Dir> = None;
            for step in steps.into_iter().rev() {
                let next = dir.as_ref().unwrap_or(root).child(&folders[step].name);
                dir = Some(next.map_err(|error| not_written(&folders[step].path, &error))?);
            }
            Ok(dir)
        };
        for at in 0..self.folders.len() {
            let Some(above) = self.folders[at].above else {
                continue;
            };
            if self.hides(Member::Folder(at)) {
                continue;
            }
            let dir = into(above, &self.folders)?;
            let made = dir.as_ref().unwrap_or(root).make(&self.folders[at].name);
            made.map_err(|error| not_written(&self.folders[at].path, &error))?;
        }
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        order.retain(|at| self.stands(*at));
        order.sort_by_key(|at| self.items[*at].folder);
        let mut open: Option<(usize, Option<Dir>)> = None;
        for at in order {
            let folder = self.items[at].folder;
            if open.as_ref().is_none_or(|(held, _)| *held != folder) {
                open = Some((folder, into(folder, &self.folders)?));
            }
            let dir = open.as_ref().and_then(|(_, dir)| dir.as_ref());
            self.write_item(at, dir.unwrap_or(root), run)?;
        }
        let put = |dir: &Dir, path: &str, name: &str, text: &str| match dir
            .put(name, &mut text.as_bytes())
        {
            Ok(()) => Ok(()),
            Err(Lost::Source(error) | Lost::Folder(error)) => {
                Err(not_written(&format!("{path}{name}"), &error))
            }
        };
        if let Some(log) = self
            .asked
            .okf
            .log(&self.days().map_err(|error| error.sentence())?)
        {
            put(root, "", RESERVED[1], &log)?;
        }
        // The one at the root says that the bundle is whole.
        for at in (0..self.folders.len()).rev() {
            if self.hides(Member::Folder(at)) {
                continue;
            }
            let dir = into(at, &self.folders)?;
            let dir = dir.as_ref().unwrap_or(root);
            put(dir, &self.folders[at].path, RESERVED[0], &self.listing(at))?;
        }
        Ok(())
    }

    fn write_item(&mut self, at: usize, dir: &Dir, run: &Run) -> Result<(), String> {
        if self.items[at].lost {
            return Ok(());
        }
        let name = self.items[at].name.clone();
        let whole = format!("{}{name}", self.folders[self.items[at].folder].path);
        let written = match self.items[at].what.clone() {
            What::Asset(entry) => {
                if !self.asked.private && keeper_private::can_hold_a_tag(&name) {
                    let max_bytes = keeper_private::max_bytes_for(&name);
                    match self
                        .opened(at, &entry)
                        .and_then(|from| read_stream_bounded(from, max_bytes))
                    {
                        Err(error) => Err(Lost::Source(error)),
                        Ok(None) => {
                            self.items[at].private = true;
                            return Ok(());
                        }
                        Ok(Some(bytes)) => {
                            if !keeper_private::judge_bytes(&name, &bytes) {
                                self.items[at].private = true;
                                return Ok(());
                            }
                            dir.put(&name, &mut bytes.as_slice())
                        }
                    }
                } else {
                    let from = self.opened(at, &entry);
                    from.map_err(Lost::Source)
                        .and_then(|mut from| dir.put(&name, &mut from))
                }
            }
            What::Page(entry) => {
                let max_bytes = keeper_private::max_bytes_for(&name);
                let read = self.opened(at, &entry).and_then(|from| {
                    if self.asked.private {
                        let mut bytes = Vec::new();
                        let mut from = from;
                        std::io::Read::read_to_end(&mut from, &mut bytes)?;
                        Ok(Some(bytes))
                    } else {
                        read_stream_bounded(from, max_bytes)
                    }
                });
                match read {
                    Err(error) => Err(Lost::Source(error)),
                    Ok(None) => {
                        self.items[at].private = true;
                        return Ok(());
                    }
                    Ok(Some(bytes)) => match String::from_utf8(bytes) {
                        Err(_) => Err(Lost::Source(std::io::Error::other(NOT_UTF8))),
                        Ok(text) => {
                            // It may be another text by now.
                            let private = self.says_private(&entry, &text);
                            self.items[at].private |= private.map_err(|e| e.sentence())?;
                            if self.hides(Member::Item(at)) {
                                return Ok(());
                            }
                            let page = self.page(at, Some(&text)).map_err(|e| e.sentence())?;
                            dir.put(&name, &mut page.as_bytes())
                        }
                    },
                }
            }
            _ => {
                let page = self.page(at, None).map_err(|error| error.sentence())?;
                dir.put(&name, &mut page.as_bytes())
            }
        };
        let asset = matches!(self.items[at].what, What::Asset(_));
        match written {
            Ok(()) => {
                let count = if asset { &run.assets } else { &run.pages };
                count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(Lost::Folder(error)) => Err(not_written(&whole, &error)),
            // It went between the asking and the reading.
            Err(Lost::Source(error)) => {
                self.lose(at, away(&error.to_string()));
                Ok(())
            }
        }
    }

    /// The bytes of `entry`; asked for once more where what stood here went.
    fn opened(&self, at: usize, entry: &str) -> std::io::Result<std::fs::File> {
        let here = self.items[at].here.as_deref();
        if let Some(Ok(file)) = here.map(std::fs::File::open) {
            return Ok(file);
        }
        std::fs::File::open(self.bytes(entry).map_err(std::io::Error::other)?)
    }

    /// Where a listing has `member`: what is said of the folder itself first, then
    /// by priority, then by title, as the map lists them.
    fn rank(&self, member: Member) -> (bool, u8, String) {
        let (first, known, title) = match member {
            Member::Folder(at) => {
                let folder = &self.folders[at];
                (false, &folder.known, &folder.title)
            }
            Member::Item(at) => {
                let item = &self.items[at];
                (item.what == What::Overview, &item.known, &item.title)
            }
        };
        let number = known.as_ref().map_or(u8::MAX, |known| known.rank().0);
        (!first, number, fold(title))
    }

    /// The listing of folder `at`.
    fn listing(&self, at: usize) -> String {
        let here = &self.folders[at];
        let mut sections = [
            ("Folders", Vec::new()),
            ("Pages", Vec::new()),
            ("Files", Vec::new()),
        ];
        let mut lists: Vec<(Member, String)> = here
            .lists
            .iter()
            .filter_map(|member| Some((*member, self.path(*member)?)))
            .collect();
        lists.sort_by_cached_key(|(member, path)| (self.rank(*member), path.clone()));
        for (member, path) in &lists {
            let (section, title, description) = match member {
                Member::Folder(at) => {
                    let folder = &self.folders[*at];
                    (0, &folder.title, &folder.description)
                }
                Member::Item(at) => {
                    let item = &self.items[*at];
                    let asset = matches!(item.what, What::Asset(_));
                    (if asset { 2 } else { 1 }, &item.title, &item.description)
                }
            };
            sections[section].1.push(Line {
                title: title.clone(),
                link: self.asked.okf.reference(&relative(&here.path, path)),
                description: description.clone(),
            });
        }
        let head = here.above.is_none().then(|| Head {
            title: here.title.clone(),
            description: here.description.clone(),
            left_out: match self.left_private() {
                _ if self.asked.private => None,
                0 => None,
                1 => Some("1 private page or file".to_owned()),
                n => Some(format!("{n} private pages or files")),
            },
        });
        self.asked.okf.index(head.as_ref(), &sections)
    }

    /// The days on which a page of the bundle changed, by the events this device
    /// holds of its file and its node.
    fn days(&self) -> Result<Vec<(String, Vec<Changed>)>, ReadError> {
        let mut of: HashMap<&str, (usize, bool)> = HashMap::new();
        for (at, item) in self.items.iter().enumerate() {
            if !self.stands(at) {
                continue;
            }
            let filed = match &item.what {
                What::Page(entry) => {
                    of.insert(entry, (at, true));
                    true
                }
                What::Asset(_) | What::Overview | What::About(_) => continue,
                What::Bare | What::Rules(_) => false,
            };
            if let Some(known) = &item.known {
                // A node is made for a page that was there already.
                of.insert(&known.node.id, (at, !filed));
            }
        }
        let ids: Vec<&str> = of.keys().copied().collect();
        let mut days: BTreeMap<String, BTreeMap<usize, bool>> = BTreeMap::new();
        for part in ids.chunks(CHUNK) {
            for sql in [
                "SELECT o.entity_id AS id, o.operation AS did, e.recorded_at_ms AS at \
                 FROM files_event_ops o JOIN files_events e ON e.id = o.event_id \
                 WHERE o.domain = ?1 AND o.entity_id IN (SELECT value FROM json_each(?2))",
                "SELECT o.entity_id AS id, o.operation AS did, e.recorded_at_ms AS at \
                 FROM kg_event_ops o JOIN kg_events e ON e.id = o.event_id \
                 WHERE o.graph = ?1 AND o.entity_id IN (SELECT value FROM json_each(?2))",
            ] {
                let params = [json!(self.graph.domain), json!(json!(part).to_string())];
                let rows = match self.graph.query(sql, &params) {
                    Ok(rows) => rows,
                    Err(ReadError::NotHere) => continue,
                    Err(error) => return Err(error),
                };
                for row in &rows {
                    let day = row
                        .get("at")
                        .and_then(Value::as_i64)
                        .and_then(|at| self.asked.okf.day(at));
                    let found = text(row, "id").and_then(|id| of.get(id.as_str()).copied());
                    if let (Some(day), Some((at, makes))) = (day, found) {
                        let made = makes && text(row, "did").as_deref() == Some("create");
                        *days.entry(day).or_default().entry(at).or_default() |= made;
                    }
                }
            }
        }
        let change = |(at, made): (usize, bool)| {
            Some(Changed {
                made,
                title: self.items[at].title.clone(),
                link: self.asked.okf.reference(&self.path(Member::Item(at))?),
            })
        };
        Ok(days
            .into_iter()
            .map(|(day, all)| (day, all.into_iter().filter_map(change).collect()))
            .collect())
    }

    /// What is said of a bundle that stands.
    fn sentence(&self, (pages, assets): (u32, u32), (private, left): (u32, u32)) -> String {
        let mut said = format!(
            "{} and {} are in the bundle.",
            many(pages, "page"),
            many(assets, "file")
        );
        match private {
            0 => {}
            1 => said.push_str(" 1 of them is private."),
            n => said.push_str(&format!(" {n} of them are private.")),
        }
        match left {
            0 => {}
            1 => said.push_str(" 1 private one was left out."),
            n => said.push_str(&format!(" {n} private ones were left out.")),
        }
        if self.ties_left > 0 {
            said.push_str(&format!(
                " {} to something outside it {} not written.",
                many(self.ties_left, "relation"),
                if self.ties_left == 1 { "was" } else { "were" }
            ));
        }
        said
    }
}

/// What a node names of the drive's files.
#[derive(Clone, Debug)]
enum Entry {
    None,
    Elsewhere,
    Unknown,
    File(File),
}

fn away(why: &str) -> String {
    format!("Its file could not be had: {}.", why.trim_end_matches('.'))
}

fn taken_by(path: &str) -> String {
    format!("something else stands at “{path}” in the folder by now")
}

fn not_written(path: &str, error: &std::io::Error) -> String {
    let path = path.trim_end_matches('/');
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => taken_by(path),
        _ => format!("“{path}” could not be written ({error})"),
    }
}

/// `text` cut to at most `most` bytes, between two characters.
fn cut(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `title` as the name of one file, on any computer: no step up, no folder, no
/// hidden file, and none of the signs a disk may refuse.
fn plain(title: &str) -> String {
    let signs = |c: char| match c {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
        c if c.is_control() || c == '\u{fffd}' => ' ',
        c => c,
    };
    let said: String = title.chars().map(signs).collect();
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let said = cut(said.trim_start_matches(['.', '-', ' ']), TITLE_BYTES);
    let said = said.trim_end_matches(['.', ' ']);
    match admit_name(said) {
        Ok(()) => said.to_owned(),
        Err(_) => "untitled".to_owned(),
    }
}

/// The way from the folder `from` to `to`, both from the bundle's root.
fn relative(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.split_terminator('/').collect();
    let steps: Vec<&str> = to.split('/').collect();
    // The last step is a name, or nothing after a folder's own `/`.
    let same = from
        .iter()
        .zip(&steps[..steps.len() - 1])
        .take_while(|(a, b)| a == b)
        .count();
    let way = format!(
        "{}{}",
        "../".repeat(from.len() - same),
        steps[same..].join("/")
    );
    if way.is_empty() {
        "./".to_owned()
    } else {
        way
    }
}

// ── The exports under way ──────────────────────────────────────────────

/// A call to keeper's window has a time limit and an export has none, so one is
/// asked again and again how far it is. They are this process's.
static RUNS: Mutex<BTreeMap<String, Arc<Run>>> = Mutex::new(BTreeMap::new());

fn runs() -> std::sync::MutexGuard<'static, BTreeMap<String, Arc<Run>>> {
    RUNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `run` under an id of its own; `None` while another one is for its folder.
/// Those that are over and nobody asked for go.
pub(crate) fn under_way(run: Arc<Run>) -> Option<String> {
    let id = ulid::Ulid::new().to_string();
    let mut runs = runs();
    runs.retain(|_, run| run.answer().is_none());
    let mut writing = runs.values().filter(|other| !other.look && !run.look);
    if writing.any(|other| other.folder == run.folder) {
        return None;
    }
    runs.insert(id.clone(), run);
    Some(id)
}

pub(crate) fn asked_again(id: &str) -> Option<Arc<Run>> {
    runs().get(id).cloned()
}

pub(crate) fn told(id: &str) {
    runs().remove(id);
}

/// Read `path` into memory, returning `Ok(None)` if `bounded` is true and the
/// file exceeds `max_bytes`.
fn read_bounded(
    path: &std::path::Path,
    max_bytes: u64,
    bounded: bool,
) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::open(path)?;
    if bounded {
        read_stream_bounded(file, max_bytes)
    } else {
        let mut bytes = Vec::new();
        let mut file = file;
        std::io::Read::read_to_end(&mut file, &mut bytes)?;
        Ok(Some(bytes))
    }
}

/// Read `reader` into memory up to `max_bytes`; returns `Ok(None)` when more
/// than `max_bytes` bytes are present.
fn read_stream_bounded(
    reader: impl std::io::Read,
    max_bytes: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if !u64::try_from(bytes.len()).is_ok_and(|len| len <= max_bytes) {
        return Ok(None);
    }
    Ok(Some(bytes))
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
