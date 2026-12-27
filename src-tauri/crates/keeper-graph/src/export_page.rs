//! One page of a bundle: what its node says and what its file's own block says,
//! as the keys of OKF 0.3 (graph-modules E06 S6, D-96).
//!
//! **The node's word goes first** (D-75): its title, description, tags and dates
//! are the page's, also where the file says something else, and a description a
//! person took off is gone. What the node does not give is the file's own, and a
//! key neither OKF nor keeper knows is written as it was.
//!
//! **The text is not touched.** So a path in it leads where it led only while
//! its page and its target stand as they do in the drive. A path in the block is
//! written anew where it would lead somewhere else, and one to something outside
//! the bundle so that it leads out of it.
//!
//! **What OKF has no key for** stands under one that begins with `x-keeper-`: a
//! relation of the map, a note on a node, the mark of outside content.

use std::collections::{BTreeMap, HashSet};

use keeper_files_api::drive_file::{in_a_zone, is_untrusted};
use keeper_files_api::outside::{self, judge, Verdict};
use serde_json::{json, Map, Value};

use super::super::entry_edits::{is_marked, DOCUMENT_RELATIONS, INTEGRITY, SOURCES, UNTRUSTED};
use super::super::notes::written_at;
use super::super::{object, text, EXTRA};
use super::port::{Block, Key};
use super::{
    Bundle, DocumentRules, Graph, Known, Member, Of, ReadError, Tie, What, CONTAINS, VERSION,
};
use crate::protocol::assertion;
use crate::protocol::change::ChangeOp;
use crate::protocol::file_ref::{DIRECTORY, PROFILE_VERSION, PROVENANCE, SUMMARY};
use crate::protocol::generated::{
    is_note, names_content, read_node, summary_ref, GENERATED_TITLE, GENERATOR,
};
use crate::protocol::locator;
use crate::protocol::okf::{PRIORITY, RESOURCE, STALE_AFTER, SUPERSEDED_BY, VERSIONS, WRITTEN};
use crate::protocol::private::{self, is_private, Judged};
use crate::protocol::tag::normalise;
use crate::protocol::walk::GeneratedField;

const LINKS_TO: &str = DOCUMENT_RELATIONS[0];
/// What a key of keeper's own begins with (OKF 0.3, section 4.1).
const OWN: &str = "x-keeper-";
/// The keys of OKF this module gives a value of its own.
const KEYS: [&str; 11] = [
    "type",
    "title",
    "description",
    "resource",
    "tags",
    "status",
    "superseded_by",
    "stale_after",
    "sources",
    "generated",
    "verified",
];
/// The properties that are written under a key of OKF, or say how the map and
/// the drive are kept and nothing of what is in them.
const NOT_CARRIED: [&str; 23] = [
    TYPE,
    STATUS,
    STALE_AFTER,
    RESOURCE,
    EXTRA,
    GENERATED_BY,
    GENERATED_AT,
    VERIFIED,
    INTEGRITY,
    DIRECTORY,
    SUMMARY,
    GENERATED_TITLE,
    WRITTEN,
    // They name revisions, which stay in the drive with the history.
    VERSIONS,
    PROFILE_VERSION,
    "okf:profile_nodes",
    "okf:drive_okf_version",
    "okf:bundle",
    "okf:entry",
    "okf:listed",
    "okf:index",
    "okf:log",
    "okf:no_index",
];
const TYPE: &str = "okf:type";
const STATUS: &str = "okf:status";
const GENERATED_BY: &str = "okf:generated_by";
const GENERATED_AT: &str = "okf:generated_at";
const VERIFIED: &str = "okf:verified";

/// How a page names the longer text of a node among those a model wrote.
const OVERVIEW: &str = "overview";

const KEPT_ELSEWHERE: &str =
    "A longer text of it is kept elsewhere, and only its name is on the map.";
const BROKEN: &str = "Its own frontmatter could not be read, so it stands at the top of the text \
     as it was, and the page says what the map knows.";

/// What the documents of one drive are read against.
#[derive(Clone, Debug, Default)]
pub(super) struct Drive {
    rules: DocumentRules,
    /// The folders it calls outside content beside those of every drive;
    /// `None` where that cannot be read.
    zones: Option<Vec<String>>,
}

/// Where a file lies: the top folder of its drive, and its path from there.
pub(super) struct Lies {
    root: String,
    pub(super) path: String,
}

/// What a file's own block says, and the text below it.
struct Own<'t> {
    said: Block,
    /// Its drive's paths are read by the rules before OKF 0.3.
    older: bool,
    body: &'t str,
}

impl Own<'_> {
    fn key(&self, name: &str) -> Option<&Key> {
        self.said.keys.iter().find(|key| key.name == name)
    }

    fn get(&self, name: &str) -> Option<&Value> {
        self.key(name).map(|key| &key.value)
    }
}

/// A content of a node, as a reader of its marks needs it.
struct Content {
    row: Map<String, Value>,
    text: String,
    /// It has no text of its own, only a word of where that is.
    elsewhere: bool,
    /// When it was written, in ms since 1970.
    at: Option<i64>,
}

impl Content {
    fn says(&mut self, body: &Map<String, Value>) {
        let text = body.get("inline_text").and_then(Value::as_str);
        self.elsewhere = text.is_none();
        self.text = text.unwrap_or_default().to_owned();
    }
}

impl Bundle<'_> {
    /// Whether a text the map holds of node `id` has the mark in it.
    pub(super) fn holds_a_marked_text(&self, id: &str) -> Result<bool, ReadError> {
        let contents = self.contents(id)?;
        Ok(contents
            .iter()
            .any(|content| private::judge(&content.text) != Judged::Open))
    }

    /// The text of the page that is item `at`; `text` is its file's.
    pub(super) fn page(&mut self, at: usize, text: Option<&str>) -> Result<String, ReadError> {
        let (what, known, folder) = {
            let item = &self.items[at];
            (item.what.clone(), item.known.clone(), item.folder)
        };
        let entry = match &what {
            What::Page(entry) => Some(entry.clone()),
            What::About(of) => match &self.items[*of].what {
                What::Asset(entry) => Some(entry.clone()),
                _ => None,
            },
            _ => None,
        };
        let lies = match &entry {
            Some(entry) => self.lies(entry)?,
            None => None,
        };
        let drive = match &lies {
            Some(lies) => self.drive(&lies.root)?,
            None => Drive::default(),
        };
        let version = drive.rules.okf_version.as_deref();
        let whole = text.unwrap_or_default();
        let path = lies.as_ref().map_or("", |lies| lies.path.as_str());
        let block = self.asked.okf.block(path, whole, version);
        let own = Own {
            body: whole.get(block.body..).unwrap_or(whole),
            older: self.asked.okf.is_older(version),
            said: block,
        };
        if own.said.broken {
            let name = self.items[at].name.clone();
            self.leave(folder, &name, BROKEN, Of::Member(Member::Item(at)));
        }
        if known.is_none() && text.is_some() {
            self.items[at].title.clone_from(&own.said.called);
            self.items[at].description.clone_from(&own.said.description);
        }
        let contents = match &known {
            Some(known) if !matches!(what, What::Rules(_)) => self.contents(&known.node.id)?,
            _ => Vec::new(),
        };
        if contents.iter().any(|content| content.elsewhere) {
            let name = self.items[at].name.clone();
            self.leave(folder, &name, KEPT_ELSEWHERE, Of::Member(Member::Item(at)));
        }
        let node = known.as_ref().map(|known| known.node.image());
        let notes: Vec<&str> = node
            .iter()
            .flat_map(|node| notes(node, &contents))
            .collect();
        let summary = node.as_ref().and_then(|node| summary(node, &contents));
        let body = match &what {
            What::Page(_) => own.body.to_owned(),
            What::Rules(said) => said.clone(),
            What::Bare => notes.join("\n\n"),
            What::Overview => summary.map(|one| one.text.clone()).unwrap_or_default(),
            What::About(_) | What::Asset(_) => String::new(),
        };
        let ties = match &known {
            Some(known) => self.ties(&known.node.id)?,
            None => Vec::new(),
        };

        let mut keys = Vec::new();
        let mut kept = Vec::new();
        self.plain_keys(at, &what, known.as_ref(), &own, &mut keys);
        if let Some((key, spare)) = self.resource(at, &what, known.as_ref(), &own, lies.as_ref())? {
            keys.push(key);
            kept.extend(spare);
        }
        if let Some(to) = self.replaced_by(at, &ties, &own, lies.as_ref())? {
            keys.push(Key::new("superseded_by", to));
        }
        if let Some(sources) = self.sources(at, &ties, &own, lies.as_ref())? {
            keys.push(sources);
        }
        let assertion = known.as_ref().and_then(|k| k.property(assertion::MEMBER));
        let made = self.generated(known.as_ref(), &own, assertion);
        let described = node
            .as_ref()
            .and_then(|node| self.described(node, summary, &contents));
        // When the text changed last, as the page will say it; a page of 0.1 says it
        // under another key.
        let when = |made: &Value| made.get("at").and_then(said);
        let before = own.said.changed.clone();
        // `generated` says who made the text of the page. Where a model wrote but its
        // title or its sentence, that is said beside it.
        let overview = |by: &Value| {
            let of = by.get(format!("{OWN}of")).and_then(Value::as_array);
            of.is_some_and(|of| of.contains(&json!(OVERVIEW)))
        };
        let (whole, part) = match described {
            Some(by) if made.is_none() => {
                let all = body.trim().is_empty() || (what == What::Overview && overview(&by));
                if all {
                    (Some(by), None)
                } else {
                    (None, Some(by))
                }
            }
            by => (None, by),
        };
        let made = made.or(whole);
        let changed = made.as_ref().map(when).or(before);
        keys.extend(made.map(|made| Key::new("generated", made)));
        kept.extend(part.map(|by| Key::new(format!("{OWN}generated"), by)));
        let changed = changed.as_ref().map(Option::as_deref);
        let (verified, claimed) = self.verified(known.as_ref(), &own, assertion, changed);
        keys.extend(verified.map(|checks| Key::new("verified", checks)));
        kept.extend(claimed.map(|checks| Key::new(format!("{OWN}verified"), checks)));

        if self.outside(known.as_ref(), entry.as_deref(), lies.as_ref(), &drive)? {
            kept.push(Key::new(format!("{OWN}outside"), true));
        }
        if let (false, Some(summary)) = (what == What::Overview, summary) {
            kept.push(Key::new(format!("{OWN}overview"), summary.text.clone()));
        }
        if what != What::Bare && !notes.is_empty() {
            kept.push(Key::new(format!("{OWN}notes"), json!(notes)));
        }
        kept.extend(self.related(at, known.as_ref(), &ties, &body));
        kept.extend(known.iter().flat_map(properties));

        kept.extend(unread(&own));
        keys.retain(|key| !is_nothing(&key.value));
        kept.retain(|key| !is_nothing(&key.value));
        // Those stay as they were, also where they say nothing.
        keys.extend(unknown(&what, known.as_ref(), &own, &kept));
        keys.extend(kept);
        Ok(self.asked.okf.page(&keys, &body))
    }

    /// The keys that hold a text or a list and need nothing but the page.
    fn plain_keys(
        &mut self,
        at: usize,
        what: &What,
        known: Option<&Known>,
        own: &Own<'_>,
        keys: &mut Vec<Key>,
    ) {
        let said = |name: &str| known.and_then(|known| string(known.property(name)));
        let kind = said(TYPE).or_else(|| own.said.kind.clone());
        let kind = match (what, known) {
            (What::Overview, _) => "Overview".to_owned(),
            (What::Rules(_), _) => "Guidance".to_owned(),
            (_, Some(known)) if known.node.kind == "Guidance" => "Guidance".to_owned(),
            _ => kind.unwrap_or_else(|| "Note".to_owned()),
        };
        keys.push(Key::new("type", kind));
        let (title, description) = match known {
            Some(known) => (
                Some(known.node.title.clone()),
                known.node.description.clone(),
            ),
            None => (own.said.title.clone(), own.said.description.clone()),
        };
        keys.extend(title.map(|title| Key::new("title", title)));
        keys.extend(description.map(|said| Key::new("description", said)));

        // A file that says it is private is, whatever its node says (D-75).
        let tags: Vec<String> = match known {
            Some(known) => {
                let own = own.said.tags.iter().filter_map(|tag| normalise(tag));
                let mut tags = known.tags.clone();
                tags.extend(own.filter(|tag| is_private(tag)));
                tags.into_iter().collect()
            }
            None => own.said.tags.clone(),
        };
        keys.push(Key::new("tags", json!(tags)));

        let status = said(STATUS).or_else(|| own.said.status.clone());
        keys.extend(status.map(|status| Key::new("status", status)));
        let time = |name: &str| {
            let held = known?.property(assertion::MEMBER)?.get(name)?.as_i64();
            held.and_then(|at| self.asked.okf.time(at))
        };
        let stale = said(STALE_AFTER)
            .or_else(|| own.said.stale_after.clone())
            .or_else(|| time("stale_after"));
        keys.extend(stale.map(|stale| Key::new("stale_after", stale)));
        // The name of what stands beside its file is no title of a page of its own.
        if let What::About(of) = what {
            let name = self.items[*of].name.clone();
            if known.is_none() {
                self.items[at].title.clone_from(&name);
                keys.push(Key::new("title", name));
            }
        }
    }

    /// Whether the file `entry` says that its `text` is private: in its own block or
    /// in its words. A text that cannot be read to tell is kept back as well.
    pub(super) fn says_private(&mut self, entry: &str, text: &str) -> Result<bool, ReadError> {
        let lies = self.lies(entry)?;
        let drive = match &lies {
            Some(lies) => self.drive(&lies.root)?,
            None => Drive::default(),
        };
        let path = lies.as_ref().map_or("", |lies| lies.path.as_str());
        let version = drive.rules.okf_version.as_deref();
        let said = self.asked.okf.block(path, text, version);
        Ok(private::judge(text) != Judged::Open || said.tags.iter().any(|tag| is_private(tag)))
    }

    /// `resource`, and the node's own where another one takes the key.
    fn resource(
        &self,
        at: usize,
        what: &What,
        known: Option<&Known>,
        own: &Own<'_>,
        lies: Option<&Lies>,
    ) -> Result<Option<(Key, Option<Key>)>, ReadError> {
        let held = known.and_then(|known| string(known.property(RESOURCE)));
        let first = match what {
            What::About(of) => {
                let path = self.path(Member::Item(*of));
                path.map(|path| format!("/{}", self.asked.okf.reference(&path)))
            }
            What::Bare => known.and_then(|known| {
                let locator = known.property(locator::MEMBER)?;
                let outside = locator.get("kind")? != "internal";
                string(locator.get("locator")).filter(|_| outside)
            }),
            _ => None,
        };
        if let Some(first) = first {
            let spare = held.map(|held| Key::new(format!("{OWN}resource"), held));
            return Ok(Some((Key::new("resource", first), spare)));
        }
        // The map holds it as the file wrote it, a path of the drive too.
        let said = match held.or_else(|| own.said.resource.clone()) {
            Some(said) => self.field(at, own, lies, &said)?.0,
            None => None,
        };
        Ok(said.map(|said| (Key::new("resource", said), None)))
    }

    fn replaced_by(
        &mut self,
        at: usize,
        ties: &[Tie],
        own: &Own<'_>,
        lies: Option<&Lies>,
    ) -> Result<Option<String>, ReadError> {
        let mut ties = ties.iter().filter(|tie| tie.relation == SUPERSEDED_BY);
        if let Some(path) = ties.clone().find_map(|tie| self.leads_to(&tie.to)) {
            return Ok(Some(path));
        }
        match own.said.superseded_by.as_deref() {
            Some(said) => Ok(self.field(at, own, lies, said)?.0),
            None => {
                if let Some(tie) = ties.next() {
                    self.misses(&tie.to);
                }
                Ok(None)
            }
        }
    }

    /// The sources the file names, whole, and those only the map knows.
    fn sources(
        &mut self,
        at: usize,
        ties: &[Tie],
        own: &Own<'_>,
        lies: Option<&Lies>,
    ) -> Result<Option<Key>, ReadError> {
        let mut all = Vec::new();
        let mut named = HashSet::new();
        for item in items(own.get("sources")) {
            let mut entry = match item {
                Value::Object(entry) => entry.clone(),
                // A bare text can only be an entry's `resource`.
                one => match said(one) {
                    Some(text) => Map::from_iter([("resource".to_owned(), json!(text))]),
                    None => continue,
                },
            };
            if let Some(text) = entry.get("resource").and_then(said) {
                let (moved, leads) = self.field(at, own, lies, &text)?;
                named.extend(leads);
                let Some(moved) = moved else {
                    continue;
                };
                entry.insert("resource".to_owned(), json!(moved));
            }
            all.push(Value::Object(entry));
        }
        for tie in ties.iter().filter(|tie| tie.relation == SOURCES) {
            let files = self.graph.entries_of(&tie.to)?;
            if files.iter().any(|entry| named.contains(entry)) {
                continue;
            }
            let Some(path) = self.leads_to(&tie.to) else {
                self.misses(&tie.to);
                continue;
            };
            let mut entry = Map::from_iter([("resource".to_owned(), json!(path))]);
            for (name, key) in [
                ("okf:source_id", "id"),
                ("okf:source_title", "title"),
                ("okf:source_author", "author"),
            ] {
                let said = string(tie.properties.get(name));
                entry.extend(said.map(|said| (key.to_owned(), json!(said))));
            }
            all.push(Value::Object(entry));
        }
        Ok((!all.is_empty()).then(|| Key::new("sources", all)))
    }

    /// The checks that hold now, and what else the file says of checks.
    ///
    /// A person's is one the graph calls current, and no other: any program can
    /// write `human:` into a file. What the file says of theirs is kept beside
    /// it, under a key that gives a page no more trust than it has.
    fn verified(
        &self,
        known: Option<&Known>,
        own: &Own<'_>,
        assertion: Option<&Value>,
        changed: Option<Option<&str>>,
    ) -> (Option<Value>, Option<Value>) {
        let (mut hold, mut others) = (Vec::new(), Vec::new());
        let checked = known.filter(|known| assertion::is_current(&Now(self.graph), &known.node.id));
        if let (Some(_), Some(assertion)) = (checked, assertion) {
            let by = string(assertion.get("verified_by"));
            let at = assertion.get("verified_at").and_then(Value::as_i64);
            if let (Some(by), Some(at)) = (by, at.and_then(|at| self.asked.okf.time(at))) {
                hold.push(json!({"by": format!("human:{by}"), "at": at}));
            }
        }
        for check in items(own.get("verified")) {
            let of = |key: &str| check.get(key).and_then(said);
            let by = of("by").unwrap_or_default();
            let person =
                self.asked.okf.is_person(&by) || (own.older && by.trim().starts_with("user:"));
            if !person && !by.is_empty() && self.asked.okf.holds(of("at").as_deref(), changed) {
                hold.push(check.clone());
            } else {
                others.push(check.clone());
            }
        }
        if own.get("verified").is_none() {
            let text = known.and_then(|known| string(known.property(VERIFIED)));
            others.extend(text.map(Value::String));
        }
        let list = |all: Vec<Value>| (!all.is_empty()).then_some(Value::Array(all));
        (list(hold), list(others))
    }

    /// The relations OKF has no key for, each kind under one of keeper's: the
    /// paths of what they lead to. A link that stands in the text and leads
    /// there is said by the text.
    fn related(&mut self, at: usize, known: Option<&Known>, ties: &[Tie], body: &str) -> Vec<Key> {
        let linked = match ties.iter().any(|tie| tie.relation == LINKS_TO) {
            true => self.linked(at, body),
            false => HashSet::new(),
        };
        let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for tie in ties {
            let elsewhere = [CONTAINS, SOURCES, SUPERSEDED_BY];
            if elsewhere.contains(&tie.relation.as_str())
                || known.is_some_and(|known| known.node.id == tie.to)
            {
                continue;
            }
            let Some(path) = self.leads_to(&tie.to) else {
                self.misses(&tie.to);
                continue;
            };
            if tie.relation == LINKS_TO && linked.contains(path.trim_end_matches('/')) {
                continue;
            }
            let paths = all.entry(key_of(&tie.relation)).or_default();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        all.into_iter()
            .map(|(key, mut paths)| match paths.len() {
                1 => Key::new(key, paths.remove(0)),
                _ => Key::new(key, json!(paths)),
            })
            .collect()
    }

    /// Where the links of `body` lead from item `at`, each as [`Bundle::leads_to`]
    /// writes it. Nothing where no reader of documents is linked: then each
    /// relation is said beside the text.
    fn linked(&self, at: usize, body: &str) -> HashSet<String> {
        let (Some(read), Some(path)) = (self.asked.documents, self.path(Member::Item(at))) else {
            return HashSet::new();
        };
        let rules = DocumentRules {
            okf_version: Some(VERSION.to_owned()),
            ..DocumentRules::default()
        };
        let page = self.asked.okf.page(&[Key::new("type", "Note")], body);
        let links = read(&path, &page, &rules).links.into_iter();
        links
            .filter(|link| link.relation == LINKS_TO)
            .map(|link| {
                format!(
                    "/{}",
                    self.asked.okf.reference(link.path.trim_end_matches('/'))
                )
            })
            .collect()
    }

    /// Count a relation to `id`, which is not in the bundle, where it lies outside the
    /// collection. What was left out of it is named in the answer already.
    fn misses(&mut self, id: &str) {
        let below = self.nodes.contains_key(id) || self.left.contains(id);
        self.ties_left += u32::from(!below);
    }

    /// Node `id` as a path of the bundle, from its root.
    fn leads_to(&self, id: &str) -> Option<String> {
        let path = self.path(*self.nodes.get(id)?)?;
        Some(format!("/{}", self.asked.okf.reference(&path)))
    }

    /// The path field `value` of item `at`, which lies at `lies` in its drive, as
    /// it leads to the same thing in the bundle; and the entry it names. No path
    /// where that is private and left out: its name is a word of it.
    fn field(
        &self,
        at: usize,
        own: &Own<'_>,
        lies: Option<&Lies>,
        value: &str,
    ) -> Result<(Option<String>, Option<String>), ReadError> {
        let (Some(lies), Some(here)) = (lies, self.path(Member::Item(at))) else {
            return Ok((Some(value.to_owned()), None));
        };
        let anchor = value.find('#').map_or("", |at| &value[at..]);
        let as_it_is = self.asked.okf.leads(&here, value, false).into_iter().next();
        for path in self.asked.okf.leads(&lies.path, value, own.older) {
            let entry = self.graph.entry_at(&lies.root, &path);
            let Some(entry) = entry.map_err(ReadError::Replica)? else {
                continue;
            };
            let to = self.entries.get(&entry).copied();
            if to.is_some_and(|to| self.hides(to)) {
                return Ok((None, Some(entry)));
            }
            let to = to.and_then(|to| self.path(to));
            let moved = match to {
                Some(to) if as_it_is.as_deref() == Some(to.trim_end_matches('/')) => {
                    value.to_owned()
                }
                Some(to) => format!("/{}{anchor}", self.asked.okf.reference(&to)),
                None => self.outward(&here, value, as_it_is.as_deref()),
            };
            return Ok((Some(moved), Some(entry)));
        }
        // It names nothing in the drive: then it names nothing in the bundle.
        let moved = match &as_it_is {
            Some(path) if self.paths.contains(path) => self.outward(&here, value, Some(path)),
            _ => value.to_owned(),
        };
        Ok((Some(moved), None))
    }

    /// `value`, which names something the bundle does not hold and would lead to
    /// `within` it from the page `here`, so that it leads out: nobody takes it for a
    /// file of the bundle. One that leads out already stays, and no folder is named
    /// that it does not name itself.
    fn outward(&self, here: &str, value: &str, within: Option<&str>) -> String {
        let Some(path) = within else {
            return value.to_owned();
        };
        let up = "../".repeat(here.matches('/').count() + 1);
        let anchor = value.find('#').map_or("", |at| &value[at..]);
        format!("{up}{}{anchor}", self.asked.okf.reference(path))
    }

    // ── What it is read from ──────────────────────────────────────────────

    /// Where `entry` lies in its drive; `None` where a folder above it is not
    /// known here.
    pub(super) fn lies(&mut self, entry: &str) -> Result<Option<Lies>, ReadError> {
        let mut names = Vec::new();
        let mut at = entry.to_owned();
        for _ in 0..=keeper_files_api::MAX_DEPTH {
            let above = match self.parents.get(&at) {
                Some(above) => above.clone(),
                None => {
                    let Some(file) = self.file(&at)? else {
                        return Ok(None);
                    };
                    let above = file.parent.map(|parent| (parent, file.name));
                    self.parents.insert(at.clone(), above.clone());
                    above
                }
            };
            match above {
                Some((parent, name)) => {
                    names.push(name);
                    at = parent;
                }
                None => {
                    names.reverse();
                    let path = names.join("/");
                    return Ok(Some(Lies { root: at, path }));
                }
            }
        }
        Ok(None)
    }

    fn drive(&mut self, root: &str) -> Result<Drive, ReadError> {
        if let Some(drive) = self.drives.get(root) {
            return Ok(drive.clone());
        }
        let rules = self.graph.document_rules(self.overlay, root);
        let rules = rules.map_err(ReadError::Replica)?;
        let read = |entry: &str| match &self.asked.files {
            Some(files) => files.text(&self.asked.server, self.graph.domain, entry, 64 * 1024),
            None => keeper_graph_api::EntryText::NotText,
        };
        let zones = self.graph.item(root, &read).zones;
        let drive = Drive { rules, zones };
        self.drives.insert(root.to_owned(), drive.clone());
        Ok(drive)
    }

    /// Whether it is somebody else's text or file: its node says so, or the
    /// folder it lies in does and it is not its person's own note (D-59).
    fn outside(
        &mut self,
        known: Option<&Known>,
        entry: Option<&str>,
        lies: Option<&Lies>,
        drive: &Drive,
    ) -> Result<bool, ReadError> {
        let said = known.and_then(|known| known.property(INTEGRITY));
        if said.and_then(Value::as_str) == Some(UNTRUSTED) {
            return Ok(true);
        }
        let Some(entry) = entry else {
            return Ok(false);
        };
        let (Some(lies), Some(zones)) = (lies, &drive.zones) else {
            return Ok(true);
        };
        if self.lies_in_a_marked_folder(entry)? {
            return Ok(true);
        }
        if !in_a_zone(&lies.path) && !is_untrusted(zones, &lies.path) {
            return Ok(false);
        }
        let file = self.file(entry)?;
        let facts = outside::Facts {
            path: Some(lies.path.clone()),
            untrusted: Some(zones.clone()),
            domain: Some(outside::Domain {
                kind: self
                    .asked
                    .kind
                    .as_ref()
                    .and_then(|kind| serde_json::from_value(json!(kind)).ok()),
                // Asked of a personal domain alone, which has one person.
                person: Some(self.asked.source.actor.clone()),
            }),
            media_type: file.as_ref().and_then(|file| file.media_type.clone()),
            node: known.map(|known| outside::Node {
                lifecycle: Some("active".to_owned()),
                written: known.property(WRITTEN).and_then(Value::as_bool),
            }),
            writes: self.writes(entry, file.and_then(|file| file.revision))?,
        };
        Ok(judge(&facts) == Verdict::Outside)
    }

    /// Whether a folder above `entry` is marked as outside content on the map: what a
    /// connection that is not trusted brings lies in such a one.
    fn lies_in_a_marked_folder(&mut self, entry: &str) -> Result<bool, ReadError> {
        let mut at = entry;
        // As far as [`Self::lies`] went up.
        while let Some(Some((above, _))) = self.parents.get(at) {
            let marked = match self.marked.get(above) {
                Some(marked) => *marked,
                None => {
                    let marked = is_marked(self.graph, self.overlay, above);
                    let marked = marked.map_err(ReadError::Replica)?;
                    self.marked.insert(above.clone(), marked);
                    marked
                }
            };
            if marked {
                return Ok(true);
            }
            at = above;
        }
        Ok(false)
    }

    /// Who gave `entry` each of its bytes; `None` unless every step up to
    /// `revision` is on this device.
    fn writes(
        &self,
        entry: &str,
        revision: Option<String>,
    ) -> Result<Option<Vec<outside::Write>>, ReadError> {
        let sql = "SELECT o.operation AS did, o.after_revision AS revision, \
               e.origin_class AS origin_class, e.approval_basis AS basis, e.actor_id AS actor_id \
             FROM files_event_ops o JOIN files_events e ON e.id = o.event_id \
             WHERE o.domain = ?1 AND o.entity_id = ?2";
        let rows = match self
            .graph
            .query(sql, &[json!(self.graph.domain), json!(entry)])
        {
            Ok(rows) => rows,
            Err(ReadError::NotHere) => return Ok(None),
            Err(error) => return Err(error),
        };
        let steps: HashSet<u64> = rows
            .iter()
            .filter_map(|row| text(row, "revision")?.parse().ok())
            .collect();
        let all = revision.and_then(|revision| revision.parse::<u64>().ok());
        if !all.is_some_and(|all| all > 0 && (1..=all).all(|step| steps.contains(&step))) {
            return Ok(None);
        }
        let writes = rows
            .iter()
            .filter(|row| matches!(text(row, "did").as_deref(), Some("create" | "replace")))
            .map(|row| {
                outside::Write::from(Map::from_iter([
                    ("origin_class".to_owned(), json!(text(row, "origin_class"))),
                    (
                        "basis".to_owned(),
                        object(row.get("basis")).remove("basis").unwrap_or_default(),
                    ),
                    ("actor_id".to_owned(), json!(text(row, "actor_id"))),
                ]))
            });
        Ok(Some(writes.collect()))
    }

    fn contents(&self, node: &str) -> Result<Vec<Content>, ReadError> {
        let rows = self.graph.query(
            "SELECT id, owner_node_id, revision, body, generated_by, updated_event_id AS event \
             FROM kg_contents WHERE graph = ?1 AND owner_node_id = ?2 ORDER BY id",
            &[json!(self.graph.domain), json!(node)],
        )?;
        let mut contents: Vec<Content> = rows
            .into_iter()
            .map(|row| {
                let body = object(row.get("body"));
                let mut content = Content {
                    text: String::new(),
                    elsewhere: true,
                    at: text(&row, "event").and_then(|event| written_at(&event)),
                    row,
                };
                content.says(&body);
                content
            })
            .collect();
        // What waits on this device to be sent is what its person wrote.
        for (op, _) in self.overlay.open_ops() {
            match op {
                ChangeOp::CreateContent {
                    id,
                    owner_node_id,
                    body,
                } if owner_node_id == node => {
                    let mut content = Content {
                        row: Map::from_iter([
                            ("id".to_owned(), json!(id)),
                            ("owner_node_id".to_owned(), json!(node)),
                        ]),
                        text: String::new(),
                        elsewhere: true,
                        at: None,
                    };
                    content.says(&object(Some(body)));
                    contents.push(content);
                }
                ChangeOp::UpdateContent { id, body, .. } => {
                    let held = contents
                        .iter_mut()
                        .find(|one| one.row.get("id").and_then(Value::as_str) == Some(id));
                    if let Some(content) = held {
                        content.says(&object(Some(body)));
                    }
                }
                _ => {}
            }
        }
        Ok(contents)
    }

    /// Whether the node of a folder, or of a file that is no text, says more
    /// than its line in a listing.
    pub(super) fn says_more(&self, known: &Known, folder: bool) -> Result<bool, ReadError> {
        if !known.tags.is_empty() {
            return Ok(true);
        }
        let ties = self.ties(&known.node.id)?;
        if ties.iter().any(|tie| tie.relation != CONTAINS) {
            return Ok(true);
        }
        let node = known.node.image();
        let contents = self.contents(&known.node.id)?;
        if contents.iter().any(|content| content.elsewhere)
            || summary(&node, &contents).is_some()
            || notes(&node, &contents).next().is_some()
        {
            return Ok(true);
        }
        if folder {
            return Ok(false);
        }
        let of_okf = [TYPE, STATUS, STALE_AFTER, RESOURCE];
        let extra = known.property(EXTRA).and_then(Value::as_object);
        Ok(
            extra.is_some_and(|extra| extra.keys().any(|key| key != "keeper"))
                || of_okf.iter().any(|name| known.property(name).is_some())
                || properties(known).any(|key| key.name != key_of(PRIORITY)),
        )
    }

    /// Whether the file `entry` of `known` came from outside.
    pub(super) fn came_from_outside(
        &mut self,
        known: Option<&Known>,
        entry: &str,
    ) -> Result<bool, ReadError> {
        let lies = self.lies(entry)?;
        let drive = match &lies {
            Some(lies) => self.drive(&lies.root)?,
            None => Drive::default(),
        };
        self.outside(known, Some(entry), lies.as_ref(), &drive)
    }

    /// Who wrote the texts of the node that a model wrote, and which they are.
    fn described(
        &self,
        node: &Map<String, Value>,
        summary: Option<&Content>,
        contents: &[Content],
    ) -> Option<Value> {
        let named = summary_ref(node).map(|(id, _)| id);
        // Named, and empty: a folder described in one sentence has such a one.
        let held = summary.or_else(|| {
            contents
                .iter()
                .find(|one| one.row.get("id").and_then(Value::as_str) == named.as_deref())
        });
        let reading = read_node(node, held.map(|one| &one.row), None, None);
        if !reading.any() {
            return None;
        }
        let of = reading.fields.iter().map(|field| match field {
            GeneratedField::Description => "description",
            GeneratedField::Summary => OVERVIEW,
            GeneratedField::Title => "title",
        });
        let mut made = json!({
            "by": match &reading.model {
                Some(model) => format!("{GENERATOR}/{model}"),
                None => format!("process:{GENERATOR}"),
            },
            format!("{OWN}of"): of.collect::<Vec<_>>(),
        });
        let at = held.and_then(|one| one.at);
        if let Some(at) = at.and_then(|at| self.asked.okf.time(at)) {
            made["at"] = json!(at);
        }
        if reading.conversation {
            made[format!("{OWN}from")] = json!("conversation");
        }
        Some(made)
    }

    /// `generated` as the node gives it, else as the file does.
    fn generated(
        &self,
        known: Option<&Known>,
        own: &Own<'_>,
        assertion: Option<&Value>,
    ) -> Option<Value> {
        let of = |name: &str| known.and_then(|known| string(known.property(name)));
        let mut made = match items(own.get("generated")) {
            [Value::Object(entries)] => entries.clone(),
            _ => Map::new(),
        };
        made.extend(of(GENERATED_BY).map(|by| ("by".to_owned(), json!(by))));
        let at = of(GENERATED_AT).or_else(|| {
            let at = assertion?.get("generated_at")?.as_i64()?;
            self.asked
                .okf
                .time(at)
                .filter(|_| made.get("at").and_then(said).is_none())
        });
        made.extend(at.map(|at| ("at".to_owned(), json!(at))));
        (!made.is_empty()).then_some(Value::Object(made))
    }
}

/// The graph as this device has it now, for whether a check still holds.
struct Now<'a>(&'a Graph<'a>);

impl assertion::Current for Now<'_> {
    fn node(&self, id: &str) -> Option<Map<String, Value>> {
        let node = self.0.node(id).ok()??;
        let mut image = node.image();
        image.insert("revision".to_owned(), json!(node.revision));
        image.insert("lifecycle".to_owned(), json!(node.lifecycle));
        Some(image)
    }

    fn content(&self, id: &str) -> Option<Map<String, Value>> {
        let sql =
            "SELECT id, owner_node_id, revision FROM kg_contents WHERE graph = ?1 AND id = ?2";
        let rows = self.0.query(sql, &[json!(self.0.domain), json!(id)]).ok()?;
        let mut row = rows.into_iter().next()?;
        let revision = crate::protocol::generated::revision_text(row.get("revision")?)?;
        row.insert("revision".to_owned(), json!(revision));
        Some(row)
    }

    fn sources_from(&self, id: &str, limit: usize) -> Vec<Map<String, Value>> {
        let sql = "SELECT id, to_id, properties FROM kg_edges WHERE graph = ?1 AND from_id = ?2 \
             AND type = ?3 AND lifecycle = 'active' ORDER BY id LIMIT ?4";
        let params = [
            json!(self.0.domain),
            json!(id),
            json!(SOURCES),
            crate::river::limit(limit),
        ];
        // One that cannot be read holds no check: `is_current` asks for a source.
        let mut rows = self.0.query(sql, &params).unwrap_or_default();
        for row in &mut rows {
            let properties = object(row.get("properties"));
            row.insert("properties".to_owned(), Value::Object(properties));
        }
        rows
    }
}

/// What a person wrote on the node, oldest first.
fn notes<'c>(
    node: &'c Map<String, Value>,
    contents: &'c [Content],
) -> impl Iterator<Item = &'c str> {
    contents
        .iter()
        .filter(|content| {
            let id = content.row.get("id").and_then(Value::as_str);
            is_note(&content.row) && !id.is_some_and(|id| names_content(node, id))
        })
        .map(|content| content.text.as_str())
        .filter(|text| !text.trim().is_empty())
}

/// The overview the node names, where it is its own and says something.
fn summary<'c>(node: &Map<String, Value>, contents: &'c [Content]) -> Option<&'c Content> {
    let (id, _) = summary_ref(node)?;
    contents
        .iter()
        .find(|content| content.row.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .filter(|content| !content.text.trim().is_empty())
}

/// The keys of OKF that the file has in a shape its reader makes nothing of: as
/// they were, under a key of keeper's.
fn unread<'o>(own: &'o Own<'_>) -> impl Iterator<Item = Key> + 'o {
    let said = &own.said;
    let read = |name: &str| match name {
        "type" => said.kind.is_some(),
        "title" => said.title.is_some(),
        "description" => said.description.is_some(),
        "resource" => said.resource.is_some(),
        "tags" => !said.tags.is_empty(),
        "status" => said.status.is_some(),
        "superseded_by" => said.superseded_by.is_some(),
        "stale_after" => said.stale_after.is_some(),
        "generated" => matches!(items(own.get(name)), [Value::Object(_)]),
        // Their entries are taken one by one, whatever they are.
        _ => true,
    };
    let keys = KEYS.iter().filter(move |name| !read(name));
    keys.filter_map(|name| {
        let key = own.key(name)?;
        Some(Key {
            name: format!("{OWN}file-{name}"),
            ..key.clone()
        })
    })
}

/// The keys neither OKF nor this module knows: as the file wrote them where the
/// node says the same, else as the node does.
fn unknown(what: &What, known: Option<&Known>, own: &Own<'_>, kept: &[Key]) -> Vec<Key> {
    let none = Map::new();
    let extra = known.and_then(|known| known.property(EXTRA)?.as_object());
    let extra = extra.unwrap_or(&none);
    let free = |name: &str| !KEYS.contains(&name) && !kept.iter().any(|key| key.name == name);
    let mut keys: Vec<Key> = own
        .said
        .keys
        .iter()
        .filter(|key| free(&key.name))
        .map(|key| match extra.get(&key.name) {
            Some(held) if !same(&key.value, held) => Key::new(&key.name, held.clone()),
            _ => key.clone(),
        })
        .collect();
    let folder = *what == What::Overview;
    for (name, held) in extra.iter().filter(|(name, _)| free(name)) {
        // How a folder's stone is shown is the map's.
        if own.get(name).is_none() && !(folder && name == "keeper") {
            keys.push(Key::new(name, held.clone()));
        }
    }
    keys
}

/// The properties of a node that are nobody's key: keeper's own that say
/// something of the thing itself, and those a person gave it.
fn properties(known: &Known) -> impl Iterator<Item = Key> + '_ {
    known
        .node
        .properties
        .iter()
        .filter(|(name, _)| {
            !name.starts_with('$')
                && !NOT_CARRIED.contains(&name.as_str())
                && !PROVENANCE.contains(&name.as_str())
        })
        .map(|(name, value)| Key::new(key_of(name), value.clone()))
}

/// `x-keeper-` and the name of a relation or a property, without the namespace
/// where it is one of keeper's two.
fn key_of(name: &str) -> String {
    let name = name
        .strip_prefix("okf:")
        .or_else(|| name.strip_prefix("keeper:"))
        .unwrap_or(name);
    let signs = |c: char| if c.is_alphanumeric() { c } else { '-' };
    format!("{OWN}{}", name.chars().map(signs).collect::<String>())
}

fn string(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// The text of a scalar that says something.
fn said(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        Value::Null | Value::Array(_) | Value::Object(_) => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

/// A list's items, and one item where a list belongs.
fn items(value: Option<&Value>) -> &[Value] {
    match value {
        None | Some(Value::Null) => &[],
        Some(Value::Array(items)) => items,
        Some(one) => std::slice::from_ref(one),
    }
}

/// Whether a value says nothing, which OKF reads as no key.
fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(entries) => entries.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// Whether `held`, as the graph keeps it, is what the file says: the graph writes
/// `1.0` as `1`.
fn same(own: &Value, held: &Value) -> bool {
    match (own, held) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
        }
        _ => own == held,
    }
}
