//! `graph.level`: one node at the level its caller names, with its members
//! beside it, from the device's own rows as they are now.
//!
//! | level | what it is | where it is read |
//! | --- | --- | --- |
//! | 0 | one sentence: what this is | the node's `description` |
//! | 1 | an overview: what is in it | the content `okf:summary` names, or a short file's own text |
//! | 2 | the thing itself | the file's text, or the notes a person wrote on the node |
//!
//! **A level is never filled with another.** One that is missing, stale or
//! unreadable says so ([`GraphLevelState`]) in a sentence. Whether a text is
//! generated, and whether it still holds, is
//! [`crate::protocol::generated::read_node`]'s to say and nobody else's.
//!
//! **A module has no overview of its own**: its members' sentences are it,
//! and a summary stored on one is not read ([`Place`]). An overview is
//! written one step below a module; further down it is a person's choice, so
//! its absence is no gap there.
//!
//! **A live module is told by what is so now** ([`crate::live`], D-78): the
//! levels of `activity`, of `settings` and of their parts are made at each
//! reading, and a description or a summary stored on one is not read. The map's
//! frame does not say them ([`on_stones`]): it stands while the map is open.
//!
//! **One domain.** Every statement is bound to the asked domain's graph and
//! files. An entry another domain holds, and a summary another node owns, are
//! as if the node named none.
//!
//! **Pages**: the text first, then the members, so that `after` is
//! `text:<characters>` or `members:<offset>`. The page the text ends on has
//! the first members.

use std::collections::{HashMap, HashSet};

use keeper_graph_api::live::Live;
use keeper_graph_api::{
    node_link, EntryText, EntryTexts, GraphLevelMemberVm, GraphLevelNodeVm, GraphLevelState,
    GraphLevelVm, GraphNodeTextVm, Level, LEVEL_LIMITS,
};
use keeper_ports::Source;
use keeper_runtime_api::OpError;
use serde_json::{json, Map, Value};

use crate::folder;
use crate::module::river_error;
use crate::protocol::file_ref;
use crate::protocol::generated::{
    is_from_members, is_note, names_content, read_node, revision_text, source_doc, summary_ref,
    Reading,
};
use crate::protocol::walk::GeneratedField;
use crate::river::{self, Reader, RiverError, ACTIVE};
use crate::ui::{Graph, ReadError};

/// The property that marks a collection as a module (AD-1 of the graph's
/// modules).
const MODULE: &str = "keeper:module";
/// The largest file read whole for level 2.
const MOST_BYTES: u64 = 2 * 1024 * 1024;
/// A character is at most four bytes, so a larger file is no short one.
const SHORT_BYTES: u64 = 4 * LEVEL_LIMITS.short as u64;
/// How many ids one statement is given.
const BATCH: usize = 200;

type Row = Map<String, Value>;

/// Where a page starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    Text(usize),
    Members(usize),
}

impl At {
    fn parse(after: Option<&str>) -> Option<Self> {
        let Some(after) = after else {
            return Some(Self::Text(0));
        };
        let (what, number) = after.split_once(':')?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let number = usize::try_from(number.parse::<u32>().ok()?).ok()?;
        match what {
            "text" => Some(Self::Text(number)),
            "members" => Some(Self::Members(number)),
            _ => None,
        }
    }
}

/// A level as it stands.
struct Said {
    state: GraphLevelState,
    text: Option<String>,
    generated: bool,
    /// Generated, and from what people said.
    conversation: bool,
    note: Option<String>,
    /// Made at this reading: the next page's may be another.
    live: bool,
}

impl Said {
    fn current(text: String) -> Self {
        Self {
            state: GraphLevelState::Current,
            text: Some(text),
            generated: false,
            conversation: false,
            note: None,
            live: false,
        }
    }

    /// What a live module says now, or why that is not known.
    fn live(told: Result<String, String>) -> Self {
        let said = match told {
            Ok(text) => Self::current(text),
            Err(why) => {
                let note = format!("What it says now could not be read here: {why}.");
                Self::without(GraphLevelState::Unreadable, &note)
            }
        };
        Self { live: true, ..said }
    }

    /// No text, for the reason `note` gives.
    fn without(state: GraphLevelState, note: &str) -> Self {
        Self {
            state,
            text: None,
            generated: false,
            conversation: false,
            note: Some(note.to_owned()),
            live: false,
        }
    }

    /// A stored text, generated or a person's, by `reading`.
    fn stored(text: String, field: GeneratedField, reading: &Reading) -> Self {
        let generated = reading.has(field);
        let (state, note) = match (generated, reading.stale) {
            (false, _) | (true, Some(false)) => (GraphLevelState::Current, None),
            (true, Some(true)) => (
                GraphLevelState::Stale,
                Some("What this text was made from has changed since."),
            ),
            (true, None) => (
                GraphLevelState::Unchecked,
                Some("Whether this text still fits what it was made from is not known here."),
            ),
        };
        Self {
            state,
            text: Some(text),
            generated,
            conversation: generated && reading.conversation,
            note: note.map(str::to_owned),
            live: false,
        }
    }

    /// The text as the map shows it, when there is one.
    fn shown(self) -> Option<GraphNodeTextVm> {
        let stale = match self.state {
            GraphLevelState::Current => Some(false),
            GraphLevelState::Stale => Some(true),
            _ => None,
        };
        let (generated, conversation) = (self.generated, self.conversation);
        self.text.map(|text| GraphNodeTextVm {
            text,
            generated,
            stale,
            conversation,
        })
    }

    fn unreadable(why: &str) -> Self {
        let why = why.trim_end_matches('.');
        let note = format!("Its text could not be read here now: {why}.");
        Self::without(GraphLevelState::Unreadable, &note)
    }
}

/// What a collection is to the levels, until modules are marked: the root, a
/// drive's own collection, one with [`MODULE`], and all directly below the
/// root or a drive's own are modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Module,
    /// Directly below a module: its overview is written.
    Directory,
    /// Any other: its members tell it, unless a person asked for more.
    Folder,
}

/// The file a node is of.
enum File {
    /// The node names no file of this domain.
    No,
    /// It names one, and no live row of it is on this device.
    Away,
    Here {
        entry: String,
        size: u64,
        image: bool,
    },
}

/// One page of `input` over `source`; a file's text is read through `texts`, and
/// what a live module says now through `live`.
///
/// # Errors
///
/// `/level`, `/limit`, `/chars` or `/after` out of its bounds; a node that is
/// not here, in the words of a domain out of reach; rows not on this device.
pub fn level(
    source: &Source,
    input: &Level,
    texts: Option<&dyn EntryTexts>,
    live: Option<&Live>,
) -> Result<GraphLevelVm, OpError> {
    let limits = LEVEL_LIMITS;
    if input.level > 2 {
        return Err(OpError::invalid_argument("/level", "0, 1 or 2"));
    }
    if input.limit > limits.max_members {
        return Err(OpError::invalid_argument(
            "/limit",
            format!("0 to {}", limits.max_members),
        ));
    }
    if !(1..=limits.max_chars).contains(&input.chars) {
        return Err(OpError::invalid_argument(
            "/chars",
            format!("1 to {}", limits.max_chars),
        ));
    }
    let not_ours = || OpError::invalid_argument("/after", "the `next` of this node's page before");
    let at = At::parse(input.after.as_deref()).ok_or_else(not_ours)?;
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let levels = Levels {
        reader: Reader {
            graph: &graph,
            domain: &source.database,
        },
        server: &input.target.server,
        texts,
        live,
    };
    let revision = source.replica.state().rows.to_string();
    let node = levels.node(input.node.as_deref()).map_err(river_error)?;
    let said = match (levels.now(&node, input.level), input.level) {
        (Some(said), 2) => levels.with_notes(&node, said),
        (Some(said), _) => Ok(said),
        (None, 0) => levels.sentence(&node),
        (None, 1) => levels.overview(&node),
        (None, _) => levels.whole(&node),
    }
    .map_err(river_error)?;

    let size = usize::try_from(input.chars).unwrap_or(usize::MAX);
    let limit = usize::try_from(input.limit).unwrap_or(usize::MAX);
    let (mut text, mut note, mut next) = (None, said.note, None);
    // Where the members of this page start; none while the text goes on.
    let members_at = match at {
        At::Text(from) => {
            let whole = said.text.as_deref().map_or(0, |text| text.chars().count());
            // A text that went since the page before is no wrong cursor: how
            // the level stands now is the answer.
            let past = said.text.is_some() && from > 0 && from >= whole;
            if past && !said.live {
                return Err(not_ours());
            }
            if past {
                note = Some("What it says has changed since the page before.".to_owned());
            }
            text = said
                .text
                .filter(|_| !past)
                .map(|text| text.chars().skip(from).take(size).collect());
            let end = from.saturating_add(size);
            if end < whole {
                next = Some(format!("text:{end}"));
                None
            } else {
                Some(0)
            }
        }
        At::Members(from) => {
            if said.text.is_some() && note.is_none() {
                note = Some("Its text is on the pages before this one.".to_owned());
            }
            Some(from)
        }
    };
    let id = text_of(&node, "id");
    let (members, count) = levels
        .members(
            &id,
            members_at.map_or(0, |_| limit),
            members_at.unwrap_or(0),
        )
        .map_err(river_error)?;
    if let (Some(from), false) = (members_at, members.is_empty()) {
        let end = from.saturating_add(limit);
        if river::len(end) < count {
            next = Some(format!("members:{end}"));
        }
    }
    Ok(GraphLevelVm {
        ok: true,
        domain: source.database.clone(),
        revision,
        node: GraphLevelNodeVm {
            link: node_link(&source.database, &id),
            kind: text_of(&node, "kind"),
            title: text_of(&node, "title"),
            id,
        },
        level: input.level,
        state: said.state,
        text,
        generated: said.generated,
        note,
        members,
        count,
        next,
    })
}

/// What the map writes on stones.
#[derive(Default)]
pub(crate) struct OnStones {
    /// Level 0 of each node that has one, by its id.
    pub(crate) sentences: HashMap<String, GraphNodeTextVm>,
    /// Level 1 of the stone somebody opened, when it has one of its own.
    pub(crate) overview: Option<GraphNodeTextVm>,
}

/// The texts on the stones `ids`, `opened` the one of them somebody opened. One
/// statement reads the nodes; more are asked only of those that have a text.
pub(crate) fn on_stones(
    reader: &Reader<'_>,
    ids: &[String],
    opened: Option<&str>,
) -> Result<OnStones, RiverError> {
    let levels = Levels {
        reader: Reader {
            graph: reader.graph,
            domain: reader.domain,
        },
        server: "",
        // A collection's texts are rows: no file is opened for them.
        texts: None,
        live: None,
    };
    // Archived and merged ones too: the Inspector shows those.
    let images: Vec<Row> = levels.nodes(ids, "")?.into_values().collect();
    let readings = levels.readings(&images)?;
    let said = images.iter().zip(&readings).filter_map(|(node, reading)| {
        let text = sentence(node, reading).shown()?;
        Some((text_of(node, "id"), text))
    });
    let sentences = said.collect();
    let overview = match images
        .iter()
        .find(|node| Some(text_of(node, "id").as_str()) == opened)
        .filter(|node| collection(node) && summary_ref(node).is_some())
    {
        Some(node) => levels.overview(node)?.shown(),
        None => None,
    };
    Ok(OnStones {
        sentences,
        overview,
    })
}

/// Which of the collection `ids` gather proposed texts below them: each is an
/// OKF directory, or a module, for what lies in one directly. A deeper
/// folder's belong to the directory above it.
///
/// Batched across all `ids`: resolves two parent hops, node images, drive
/// roots, and domain root once for the entire batch rather than repeating six
/// SQL queries per collection.
pub(crate) fn gathers_many(
    reader: &Reader<'_>,
    ids: &[String],
) -> Result<HashSet<String>, ReadError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let levels = Levels {
        reader: Reader {
            graph: reader.graph,
            domain: reader.domain,
        },
        server: "",
        texts: None,
        live: None,
    };
    let mut unique: Vec<String> = Vec::with_capacity(ids.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.as_str()) {
            unique.push(id.clone());
        }
    }
    let above_pairs = levels.reader.parents(&unique)?;
    let mut above_by_child: HashMap<String, Vec<String>> = HashMap::new();
    let mut above_ids: Vec<String> = Vec::new();
    let mut seen_above: HashSet<String> = HashSet::new();
    for (child, up) in &above_pairs {
        let up_id = up.id().to_owned();
        above_by_child
            .entry(child.clone())
            .or_default()
            .push(up_id.clone());
        if seen_above.insert(up_id.clone()) {
            above_ids.push(up_id);
        }
    }
    let above_them_pairs = if above_ids.is_empty() {
        Vec::new()
    } else {
        levels.reader.parents(&above_ids)?
    };
    let mut above_them_by_child: HashMap<String, Vec<String>> = HashMap::new();
    let mut all_set: HashSet<String> = unique.iter().cloned().collect();
    all_set.extend(above_ids.iter().cloned());
    for (child, up) in &above_them_pairs {
        let up_id = up.id().to_owned();
        above_them_by_child
            .entry(child.clone())
            .or_default()
            .push(up_id.clone());
        all_set.insert(up_id);
    }
    let all: Vec<String> = all_set.into_iter().collect();
    let images = levels.images(&all)?;
    let tops = levels.tops(&images)?;
    let marked = |id: &str| {
        images
            .get(id)
            .and_then(|node| node.get("properties"))
            .and_then(|p| p.get(MODULE))
            .is_some_and(|module| !module.is_null())
    };
    let is_module = |id: &str, parents: &HashMap<String, Vec<String>>| {
        tops.contains(id)
            || marked(id)
            || parents
                .get(id)
                .is_some_and(|ups| ups.iter().any(|up| tops.contains(up)))
    };
    let mut gathered = HashSet::new();
    for id in &unique {
        let place = if is_module(id, &above_by_child) {
            Place::Module
        } else if above_by_child
            .get(id)
            .is_some_and(|ups| ups.iter().any(|up| is_module(up, &above_them_by_child)))
        {
            Place::Directory
        } else {
            Place::Folder
        };
        if place != Place::Folder {
            gathered.insert(id.clone());
        }
    }
    Ok(gathered)
}

struct Levels<'a> {
    reader: Reader<'a>,
    server: &'a str,
    texts: Option<&'a dyn EntryTexts>,
    live: Option<&'a Live>,
}

impl Levels<'_> {
    /// The image of the node asked for; the domain's root when none is named.
    fn node(&self, id: Option<&str>) -> Result<Row, RiverError> {
        let item = match id {
            Some(id) => river::named(&self.reader, id)?,
            None => river::root_of(&self.reader, self.reader.root()?)?,
        };
        let id = item.id().to_owned();
        // It may have gone since.
        self.images(std::slice::from_ref(&id))?
            .remove(&id)
            .ok_or(RiverError::Unknown)
    }

    /// `level` of a live module as it is now; `None` for any other node.
    fn now(&self, node: &Row, level: u32) -> Option<Said> {
        let module = node.get("properties")?.get(MODULE)?.as_str()?;
        if !collection(node) {
            return None;
        }
        let of = (self.server, self.reader.domain);
        crate::live::told(self.live?, of, module, level).map(Said::live)
    }

    /// Level 2 of a live module: after what it says, what a person wrote on it,
    /// which is there also while the rest cannot be read.
    fn with_notes(&self, node: &Row, mut said: Said) -> Result<Said, RiverError> {
        let notes = self.notes(node)?;
        if notes.is_empty() {
            return Ok(said);
        }
        if let (None, Some(note)) = (&said.text, &mut said.note) {
            note.push_str(" The text is what a person wrote on it.");
        }
        let texts: Vec<String> = said.text.take().into_iter().chain(notes).collect();
        said.text = Some(texts.join("\n\n"));
        Ok(said)
    }

    /// Level 0. It never opens a file.
    fn sentence(&self, node: &Row) -> Result<Said, RiverError> {
        let reading = self.readings(std::slice::from_ref(node))?.remove(0);
        Ok(sentence(node, &reading))
    }

    /// Level 1.
    fn overview(&self, node: &Row) -> Result<Said, RiverError> {
        let mut absent = Said::without(
            GraphLevelState::None,
            "There is no overview of a node like this.",
        );
        if collection(node) {
            match self.place(node)? {
                Place::Module => {
                    return Ok(Said::without(
                        GraphLevelState::Members,
                        "A module is told by its members: read theirs.",
                    ))
                }
                Place::Directory => {
                    absent = Said::without(
                        GraphLevelState::Missing,
                        "Nobody has written an overview of this folder yet.",
                    );
                }
                Place::Folder => {
                    absent = Said::without(
                        GraphLevelState::Members,
                        "A folder this deep is told by its members: read theirs.",
                    );
                }
            }
        } else {
            match self.file(node)? {
                File::No => {}
                File::Away => absent = Said::unreadable("its file is not on this device"),
                File::Here { entry, size, image } => {
                    if size <= SHORT_BYTES {
                        match self.read(&entry, SHORT_BYTES) {
                            EntryText::Text(text) if short(&text) => {
                                return Ok(Said::current(text))
                            }
                            EntryText::Unreadable(why) => return Ok(Said::unreadable(&why)),
                            _ => {}
                        }
                    }
                    if !image {
                        absent = Said::without(
                            GraphLevelState::Missing,
                            "Nobody has written an overview of this file yet.",
                        );
                    }
                }
            }
        }
        let Some(summary) = self.summary(node)? else {
            return Ok(absent);
        };
        let reading = self.readings(std::slice::from_ref(node))?.remove(0);
        Ok(Said::stored(summary, GeneratedField::Summary, &reading))
    }

    /// Level 2.
    fn whole(&self, node: &Row) -> Result<Said, RiverError> {
        match self.file(node)? {
            File::Away => return Ok(Said::unreadable("its file is not on this device")),
            File::Here { entry, .. } => {
                return Ok(match self.read(&entry, MOST_BYTES) {
                    EntryText::Text(text) => Said::current(text),
                    EntryText::Unreadable(why) => Said::unreadable(&why),
                    EntryText::NotText => Said::without(
                        GraphLevelState::None,
                        "This file is no text: files.get brings it as it is.",
                    ),
                    EntryText::TooLarge => Said::without(
                        GraphLevelState::None,
                        "This file is too large to read here: files.get brings it whole.",
                    ),
                })
            }
            File::No => {}
        }
        let notes = self.notes(node)?;
        Ok(if !notes.is_empty() {
            Said::current(notes.join("\n\n"))
        } else if collection(node) {
            Said::without(
                GraphLevelState::Members,
                "Nobody wrote a note on this folder: read its members.",
            )
        } else {
            Said::without(
                GraphLevelState::None,
                "This node has no text of its own here.",
            )
        })
    }

    /// A page of `owner`'s members with their level 0, and how many there are.
    fn members(
        &self,
        owner: &str,
        limit: usize,
        from: usize,
    ) -> Result<(Vec<GraphLevelMemberVm>, u32), RiverError> {
        let (items, count) = self.reader.listed(owner, limit, from)?;
        let ids: Vec<String> = items.iter().map(|item| item.id().to_owned()).collect();
        let mut images = self.images(&ids)?;
        let images: Vec<Row> = ids.iter().filter_map(|id| images.remove(id)).collect();
        let readings = self.readings(&images)?;
        let variants = self.reader.variants_of(&ids)?;
        let member = |(node, reading): (&Row, &Reading)| {
            let said = self.now(node, 0);
            let said = said.unwrap_or_else(|| sentence(node, reading));
            GraphLevelMemberVm {
                id: text_of(node, "id"),
                kind: text_of(node, "kind"),
                title: text_of(node, "title"),
                text: said.text,
                state: said.state,
                generated: said.generated,
                variants: variants.get(&text_of(node, "id")).copied(),
            }
        };
        Ok((images.iter().zip(&readings).map(member).collect(), count))
    }

    fn read(&self, entry: &str, most: u64) -> EntryText {
        match self.texts {
            Some(texts) => texts.text(self.server, self.reader.domain, entry, most),
            None => EntryText::Unreadable("no files are open in this program".to_owned()),
        }
    }

    // ── Rows ──────────────────────────────────────────────────────────────

    /// The rows of `sql` for each batch of `ids`, given after the domain as
    /// one JSON array.
    fn rows(&self, sql: &str, ids: &[String]) -> Result<Vec<Row>, ReadError> {
        let mut rows = Vec::new();
        for part in ids.chunks(BATCH) {
            let ids = json!(part).to_string();
            rows.extend(
                self.reader
                    .query(sql, &[json!(self.reader.domain), json!(ids)])?,
            );
        }
        Ok(rows)
    }

    /// The images of those of `ids` that are active nodes, by id.
    fn images(&self, ids: &[String]) -> Result<HashMap<String, Row>, ReadError> {
        self.nodes(ids, &format!("AND {ACTIVE}"))
    }

    /// The images of those of `ids` that are nodes `n` of which `only` holds.
    fn nodes(&self, ids: &[String], only: &str) -> Result<HashMap<String, Row>, ReadError> {
        let sql = format!(
            "SELECT n.id AS id, n.kind AS kind, n.title AS title, \
               n.description AS description, n.description_source_id AS description_source_id, \
               n.properties AS properties FROM kg_nodes n \
             WHERE n.graph = ?1 {only} AND n.id IN (SELECT value FROM json_each(?2))"
        );
        let rows = self.rows(&sql, ids)?.into_iter();
        Ok(rows
            .map(|mut row| {
                decode(&mut row, "properties");
                (text_of(&row, "id"), row)
            })
            .collect())
    }

    /// The rows of those of `entries` this domain has, by id, whatever their
    /// lifecycle. A replica with a graph alone has no files.
    fn entries(&self, entries: &[String]) -> Result<HashMap<String, Row>, ReadError> {
        let sql = "SELECT f.id AS id, f.parent_id AS parent_id, f.kind AS kind, f.size AS size, \
             f.media_type AS media_type, f.lifecycle AS lifecycle, f.revision AS revision \
             FROM files_entries f \
             WHERE f.domain = ?1 AND f.id IN (SELECT value FROM json_each(?2))";
        match self.rows(sql, entries) {
            Ok(rows) => Ok(rows
                .into_iter()
                .map(|row| (text_of(&row, "id"), row))
                .collect()),
            Err(ReadError::NotHere) => Ok(HashMap::new()),
            Err(error) => Err(error),
        }
    }

    /// What of each of `nodes`' texts is generated, and whether it still holds.
    fn readings(&self, nodes: &[Row]) -> Result<Vec<Reading>, ReadError> {
        let summaries: Vec<String> = nodes
            .iter()
            .filter_map(|node| summary_ref(node).map(|(id, _)| id))
            .collect();
        let sql = "SELECT c.id AS id, c.owner_node_id AS owner_node_id, c.revision AS revision \
             FROM kg_contents c \
             WHERE c.graph = ?1 AND c.id IN (SELECT value FROM json_each(?2))";
        let contents: HashMap<String, Row> = self
            .rows(sql, &summaries)?
            .into_iter()
            .map(|row| (text_of(&row, "id"), row))
            .collect();
        let sources: Vec<String> = nodes
            .iter()
            .filter_map(|node| source_doc(node).map(|doc| doc.entry_id))
            .collect();
        let documents = self.entries(&sources)?;
        let folders: Vec<String> = nodes
            .iter()
            .filter(|node| is_from_members(node))
            .map(|node| text_of(node, "id"))
            .collect();
        let digests = self.digests(&folders)?;
        let reading = |node: &Row| {
            let summary = summary_ref(node).and_then(|(id, _)| contents.get(&id));
            let document = source_doc(node)
                .and_then(|doc| documents.get(&doc.entry_id)?.get("revision"))
                .and_then(revision_text);
            let members = digests.get(&text_of(node, "id")).and_then(Option::as_deref);
            read_node(node, summary, document.as_deref(), members)
        };
        Ok(nodes.iter().map(reading).collect())
    }

    /// What the members of each of `folders` say now, by folder; `None` or
    /// nothing for one not all of whose members are known here.
    fn digests(&self, folders: &[String]) -> Result<HashMap<String, Option<String>>, ReadError> {
        if folders.is_empty() || !self.reader.graph.whole() {
            return Ok(HashMap::new());
        }
        let rows = self.rows(&folder::members("SELECT value FROM json_each(?2)"), folders)?;
        Ok(folder::digests(folders, &rows))
    }

    /// The text of the content `node`'s `okf:summary` names, when the node
    /// owns it and there is any.
    fn summary(&self, node: &Row) -> Result<Option<String>, ReadError> {
        let Some((id, _)) = summary_ref(node) else {
            return Ok(None);
        };
        Ok(self
            .contents(node)?
            .iter()
            .find(|content| text_of(content, "id") == id)
            .and_then(inline))
    }

    /// What a person wrote on `node`, oldest first: its contents that no
    /// describe made and nothing of the node names.
    fn notes(&self, node: &Row) -> Result<Vec<String>, ReadError> {
        Ok(self
            .contents(node)?
            .iter()
            .filter(|content| is_note(content) && !names_content(node, &text_of(content, "id")))
            .filter_map(inline)
            .collect())
    }

    /// The contents `node` owns, oldest first.
    fn contents(&self, node: &Row) -> Result<Vec<Row>, ReadError> {
        let sql = "SELECT c.id AS id, c.body AS body, c.generated_by AS generated_by \
             FROM kg_contents c WHERE c.graph = ?1 AND c.owner_node_id = ?2 ORDER BY c.id";
        let mut rows = self.reader.query(
            sql,
            &[json!(self.reader.domain), json!(text_of(node, "id"))],
        )?;
        rows.iter_mut().for_each(|row| decode(row, "body"));
        Ok(rows)
    }

    /// The file `node`, which is no collection, is of.
    fn file(&self, node: &Row) -> Result<File, ReadError> {
        let named = file_ref::named(node).filter(|_| !collection(node));
        let Some(target) = named.filter(|target| target.domain == self.reader.domain) else {
            return Ok(File::No);
        };
        let entries = self.entries(std::slice::from_ref(&target.entry_id))?;
        let live = |row: &&Row| text_of(row, "lifecycle") == "live";
        let Some(row) = entries.get(&target.entry_id).filter(live) else {
            return Ok(File::Away);
        };
        if text_of(row, "kind") != "file" {
            return Ok(File::No);
        }
        let media_type = text_of(row, "media_type");
        Ok(File::Here {
            size: row.get("size").and_then(Value::as_u64).unwrap_or(u64::MAX),
            // A drawing in SVG is a text.
            image: media_type.starts_with("image/") && media_type != "image/svg+xml",
            entry: target.entry_id,
        })
    }

    /// What the collection `node` is to the levels.
    fn place(&self, node: &Row) -> Result<Place, ReadError> {
        let id = text_of(node, "id");
        let ids = |pairs: &[(String, river::Item)]| -> Vec<String> {
            pairs.iter().map(|(_, up)| up.id().to_owned()).collect()
        };
        let above = self.reader.parents(std::slice::from_ref(&id))?;
        let above_them = self.reader.parents(&ids(&above))?;
        let mut all: HashSet<String> = HashSet::from([id.clone()]);
        all.extend(ids(&above));
        all.extend(ids(&above_them));
        let all: Vec<String> = all.into_iter().collect();
        let images = self.images(&all)?;
        let tops = self.tops(&images)?;
        let marked = |id: &str| {
            let properties = images.get(id).and_then(|node| node.get("properties"));
            properties
                .and_then(|p| p.get(MODULE))
                .is_some_and(|module| !module.is_null())
        };
        let module = |id: &str, above: &[(String, river::Item)]| {
            tops.contains(id)
                || marked(id)
                || above
                    .iter()
                    .any(|(child, up)| child == id && tops.contains(up.id()))
        };
        Ok(if module(&id, &above) {
            Place::Module
        } else if above.iter().any(|(_, up)| module(up.id(), &above_them)) {
            Place::Directory
        } else {
            Place::Folder
        })
    }

    /// Those of `images` that are the domain's root or bound to a drive's own
    /// root folder.
    fn tops(&self, images: &HashMap<String, Row>) -> Result<HashSet<String>, ReadError> {
        let mut bound: HashMap<String, String> = HashMap::new();
        for (id, node) in images {
            if let Some(target) = file_ref::named(node).filter(|t| t.domain == self.reader.domain) {
                bound.insert(target.entry_id, id.clone());
            }
        }
        let folders: Vec<String> = bound.keys().cloned().collect();
        let mut tops: HashSet<String> = self
            .entries(&folders)?
            .into_iter()
            // A drive's root is its own parent.
            .filter(|(id, row)| text_of(row, "parent_id") == *id)
            .filter_map(|(id, _)| bound.remove(&id))
            .collect();
        tops.extend(self.reader.root()?.map(|root| root.id().to_owned()));
        Ok(tops)
    }
}

/// `node`'s level 0 by `reading`.
fn sentence(node: &Row, reading: &Reading) -> Said {
    match river::text(node, "description").filter(|text| !text.trim().is_empty()) {
        Some(text) => Said::stored(text, GeneratedField::Description, reading),
        None => Said::without(
            GraphLevelState::Missing,
            "Nobody has written what this is yet.",
        ),
    }
}

fn collection(node: &Row) -> bool {
    text_of(node, "kind") == "Collection"
}

/// Whether `text` is its own overview.
fn short(text: &str) -> bool {
    river::len(text.chars().count()) <= LEVEL_LIMITS.short
}

/// The text a content holds itself, unless it is blank.
fn inline(content: &Row) -> Option<String> {
    let text = content.get("body")?.get("inline_text")?.as_str()?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

fn text_of(row: &Row, key: &str) -> String {
    river::text(row, key).unwrap_or_default()
}

/// A JSON column as its value: a replica answers it as text.
fn decode(row: &mut Row, column: &str) {
    if let Some(Value::String(raw)) = row.get(column) {
        let value = serde_json::from_str(raw).unwrap_or(Value::Null);
        row.insert(column.to_owned(), value);
    }
}

#[cfg(test)]
#[path = "level_tests.rs"]
mod tests;
