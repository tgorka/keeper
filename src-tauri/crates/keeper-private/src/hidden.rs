//! Which nodes, files, tags and rooms of a domain are left out, worked out of
//! one reading of its rows.
//!
//! **Marked**: a node with the tag, a text that has it, a node whose own words
//! have it. **And with it**: the file a node is of and the nodes that are of a
//! file, what a node was merged into and out of, all that lies in a folder or a
//! collection, and a recording whole when any file of it is marked. A file that
//! can hold a tag and was not read yet counts as marked until it is.
//!
//! A folder is not private for what is in it. The words a model wrote about it
//! are left out, for they were made of its members' words.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use keeper_graph_protocol::private::{is_private, judge, Judged};
use keeper_paths::names::name_fold;
use sha2::{Digest as _, Sha256};

use crate::judged::{Judgements, MOST, PANEL_MAX_BYTES};
use crate::rows::{Entry, Rows, RowsMeta};

/// The ends of the names of plain-text/markup files that can hold a tag.
pub(crate) const READ: [&str; 7] = [".md", ".markdown", ".txt", ".org", ".rst", ".html", ".htm"];

/// A path no real tree is as deep as: a row that is its own ancestor ends here.
const DEEPEST: usize = 1_024;

/// Whether `name` is a recording metadata JSON file (`manifest.json` or `recording.json`).
#[must_use]
pub fn is_recording_document(name: &str) -> bool {
    let base = name_fold(name.rsplit('/').next().unwrap_or(name));
    base == "manifest.json" || base == "recording.json"
}

/// Whether `name` is a saved panel JSON file (`*.panel.json` or a copy of one,
/// matching `keeper_files_api::drive_file::is_a_saved_panel`).
#[must_use]
pub fn is_saved_panel(name: &str) -> bool {
    let base = name_fold(name.rsplit('/').next().unwrap_or(name));
    base.ends_with(".json")
        && base.match_indices(".panel").any(|(at, word)| {
            let next = base[at + word.len()..].chars().next();
            next.is_some_and(|c| !c.is_ascii_alphanumeric())
        })
}

/// Whether `name` is a JSON document whose bytes must parse as a JSON object to be open.
#[must_use]
pub fn is_json_document(name: &str) -> bool {
    is_recording_document(name) || is_saved_panel(name)
}

/// The largest byte size read for judging `name`; a larger file fails closed.
#[must_use]
pub fn max_bytes_for(name: &str) -> u64 {
    if is_saved_panel(name) {
        PANEL_MAX_BYTES
    } else {
        MOST
    }
}

/// Whether a file called `name` can hold a tag. Of any other its node and its
/// folders decide.
#[must_use]
pub fn can_hold_a_tag(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    READ.iter().any(|end| base.ends_with(end)) || is_json_document(&base)
}

/// The set of filename-derived classification roles a content held across an
/// entry's history (plain text/markup, recording JSON, saved panel JSON).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Roles {
    pub(crate) text: bool,
    pub(crate) recording: bool,
    pub(crate) panel: bool,
}

impl Roles {
    pub(crate) const NONE: Self = Self {
        text: false,
        recording: false,
        panel: false,
    };

    pub(crate) fn of_name(name: &str) -> Self {
        if is_saved_panel(name) {
            Self {
                panel: true,
                ..Self::NONE
            }
        } else if is_recording_document(name) {
            Self {
                recording: true,
                ..Self::NONE
            }
        } else if can_hold_a_tag(name) {
            Self {
                text: true,
                ..Self::NONE
            }
        } else {
            Self::NONE
        }
    }

    pub(crate) fn union(&mut self, other: Self) {
        self.text |= other.text;
        self.recording |= other.recording;
        self.panel |= other.panel;
    }

    pub(crate) fn is_none(self) -> bool {
        !self.text && !self.recording && !self.panel
    }

    pub(crate) fn max_bytes(self) -> u64 {
        if self.text || self.recording {
            MOST
        } else if self.panel {
            PANEL_MAX_BYTES
        } else {
            0
        }
    }
}

/// Lightweight metadata of one entry row kept for role-aware history filtering.
#[derive(Clone, Debug)]
pub(crate) struct EntryMeta {
    pub(crate) name: String,
    pub(crate) file: bool,
    pub(crate) content: Option<String>,
    pub(crate) size: Option<u64>,
}

/// A file that is left out for want of having been read.
#[derive(Clone, Debug)]
pub(crate) struct Unread {
    pub(crate) entry: String,
    pub(crate) drive: Option<String>,
    pub(crate) parent: Option<String>,
    pub(crate) content: String,
    pub(crate) size: Option<u64>,
    pub(crate) max_bytes: u64,
}

/// What is left out of one domain, for whoever calls over the socket.
#[derive(Default)]
pub(crate) struct Hidden {
    pub(crate) nodes: HashSet<String>,
    pub(crate) entries: HashSet<String>,
    /// The contents that are private, unread, or of no file that is shown.
    pub(crate) contents: HashSet<String>,
    /// The tags that are the mark.
    pub(crate) marks: HashSet<String>,
    /// The mark, and the tags only something left out has.
    pub(crate) tags: HashSet<String>,
    /// Folders with something left out in them, whose words a model wrote.
    pub(crate) veiled: HashSet<String>,
    pub(crate) rooms: HashSet<String>,
    /// Every folder with something left out in it.
    pub(crate) holding: HashSet<String>,
    /// The place of each entry left out, by drive and folded path.
    pub(crate) paths: HashMap<String, HashMap<String, String>>,
    /// Live files left out for being unread and for nothing else.
    pub(crate) unread: Vec<Unread>,
    /// The entries left out for good: marked, or private with something marked, whatever else is
    /// unread. What is left out and not here may turn out to be open.
    pub(crate) private: HashSet<String>,
    /// The nodes of each unread file.
    pub(crate) of_entry: HashMap<String, Vec<String>>,
    /// Judgement-independent snapshot metadata shared from `Rows`.
    pub(crate) meta: Arc<RowsMeta>,
}

impl Hidden {
    /// The sum of what is left out, each with its kind.
    pub(crate) fn digest(&self) -> String {
        let mut all: Vec<(u8, &str)> = Vec::new();
        for (kind, ids) in [
            (0, &self.nodes),
            (1, &self.entries),
            (2, &self.contents),
            (3, &self.marks),
            (4, &self.tags),
            (5, &self.veiled),
            (6, &self.rooms),
        ] {
            all.extend(ids.iter().map(|id| (kind, id.as_str())));
        }
        all.sort_unstable();
        let mut sum = Sha256::new();
        for (kind, id) in all {
            sum.update([kind]);
            sum.update(id.as_bytes());
            sum.update([0]);
        }
        hex::encode(sum.finalize())
    }

    /// Whether all that `now` leaves out is left out here, too.
    pub(crate) fn covers(&self, now: &Hidden) -> bool {
        now.nodes.is_subset(&self.nodes)
            && now.entries.is_subset(&self.entries)
            && now.contents.is_subset(&self.contents)
            && now.marks.is_subset(&self.marks)
            && now.tags.is_subset(&self.tags)
            && now.veiled.is_subset(&self.veiled)
            && now.rooms.is_subset(&self.rooms)
    }
}

/// What leads to what, by number.
#[derive(Default)]
struct Ways<'a> {
    of: HashMap<&'a str, usize>,
    ids: Vec<&'a str>,
    /// Who is private with whom.
    with: Vec<Vec<usize>>,
    /// Who lies in whom, one step up.
    above: Vec<Vec<usize>>,
}

impl<'a> Ways<'a> {
    fn at(&mut self, id: &'a str) -> usize {
        *self.of.entry(id).or_insert_with(|| {
            self.ids.push(id);
            self.with.push(Vec::new());
            self.above.push(Vec::new());
            self.ids.len() - 1
        })
    }

    fn with(&mut self, one: &'a str, other: &'a str) {
        let (one, other) = (self.at(one), self.at(other));
        self.with[one].push(other);
    }

    fn above(&mut self, one: &'a str, other: &'a str) {
        let (one, other) = (self.at(one), self.at(other));
        self.above[one].push(other);
    }

    /// All that is reached from `seeds` by `steps`, the seeds among them.
    fn reach(steps: &[Vec<usize>], seeds: impl IntoIterator<Item = usize>) -> Vec<bool> {
        let mut reached = vec![false; steps.len()];
        let mut next: Vec<usize> = seeds.into_iter().collect();
        while let Some(at) = next.pop() {
            if !std::mem::replace(&mut reached[at], true) {
                next.extend(steps[at].iter().filter(|to| !reached[**to]));
            }
        }
        reached
    }
}

impl Hidden {
    pub(crate) fn of(rows: &Rows, judged: &Judgements) -> Self {
        let mut ways = Ways::default();
        // Every entry and node has its number, also one nothing leads to.
        let entries: HashMap<&str, &Entry> =
            rows.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        for entry in &rows.entries {
            ways.at(&entry.id);
            if let Some(parent) = entry.parent.as_deref().filter(|p| *p != entry.id) {
                ways.with(parent, &entry.id);
                ways.above(&entry.id, parent);
            }
        }
        recordings(rows, &mut ways);
        for node in &rows.nodes {
            ways.at(&node.id);
            if let Some(into) = &node.merged_into {
                ways.with(&node.id, into);
                ways.with(into, &node.id);
            }
            if let Some(entry) = &node.entry {
                ways.with(entry, &node.id);
                ways.above(entry, &node.id);
                ways.above(&node.id, entry);
            }
        }
        for (entry, node) in &rows.bound {
            ways.with(entry, node);
            ways.with(node, entry);
            ways.above(entry, node);
            ways.above(node, entry);
        }
        let collections: HashSet<&str> = rows
            .nodes
            .iter()
            .filter(|node| node.collection)
            .map(|node| node.id.as_str())
            .collect();
        for (from, to) in &rows.contains {
            if collections.contains(from.as_str()) {
                ways.with(from, to);
            }
            ways.above(to, from);
        }

        let marks: HashSet<String> = rows
            .tags
            .iter()
            .filter(|(_, text)| is_private(text))
            .map(|(id, _)| id.clone())
            .collect();
        let (marked, waits) = seeds(rows, judged, &marks, &ways.of);
        let private = Ways::reach(&ways.with, marked.iter().copied());
        // A node of a file whose row has not come here: nobody can tell of it.
        let named = rows.nodes.iter().filter_map(|node| node.entry.as_deref());
        let named = named.chain(rows.bound.iter().map(|(entry, _)| entry.as_str()));
        let absent: Vec<usize> = named
            .filter(|entry| !entries.contains_key(entry))
            .filter_map(|entry| ways.of.get(entry).copied())
            .collect();
        let out = Ways::reach(
            &ways.with,
            marked
                .iter()
                .copied()
                .chain(waits.iter().map(|(at, _)| *at))
                .chain(absent),
        );
        let above = Ways::reach(&ways.above, (0..out.len()).filter(|at| out[*at]));

        let is_out = |id: &str| ways.of.get(id).is_some_and(|at| out[*at]);
        let is_above = |id: &str| ways.of.get(id).is_some_and(|at| above[*at] && !out[*at]);
        let left = |ids: &mut dyn Iterator<Item = &String>| -> HashSet<String> {
            ids.filter(|id| is_out(id)).cloned().collect()
        };
        let mut hidden = Self {
            nodes: left(&mut rows.nodes.iter().map(|node| &node.id)),
            entries: left(&mut rows.entries.iter().map(|entry| &entry.id)),
            veiled: rows
                .nodes
                .iter()
                .filter(|node| node.made && is_above(&node.id))
                .map(|node| node.id.clone())
                .collect(),
            holding: rows
                .entries
                .iter()
                .filter(|entry| !entry.file && is_above(&entry.id))
                .map(|entry| entry.id.clone())
                .chain(
                    rows.nodes
                        .iter()
                        .filter(|node| node.collection && is_above(&node.id))
                        .map(|node| node.id.clone()),
                )
                .collect(),
            rooms: rows
                .rooms
                .iter()
                .filter(|(_, entry)| is_out(entry) || !entries.contains_key(entry.as_str()))
                .map(|(room, _)| room.clone())
                .collect(),
            private: rows
                .entries
                .iter()
                .filter(|entry| ways.of.get(&*entry.id).is_some_and(|at| private[*at]))
                .map(|entry| entry.id.clone())
                .collect(),
            unread: waits
                .into_iter()
                .filter(|(at, entry)| !private[*at] && entry.live)
                .filter_map(|(_, entry)| {
                    Some(Unread {
                        entry: entry.id.clone(),
                        drive: entry.drive.clone(),
                        parent: entry.parent.clone(),
                        content: entry.content.clone()?,
                        size: entry.size,
                        max_bytes: max_bytes_for(&entry.name),
                    })
                })
                .collect(),
            tags: marks.clone(),
            marks,
            meta: Arc::clone(&rows.meta),
            ..Self::default()
        };
        let waiting: HashSet<&str> = hidden.unread.iter().map(|u| u.entry.as_str()).collect();
        let mut of_entry: HashMap<String, Vec<String>> = HashMap::new();
        for (entry, node) in rows
            .bound
            .iter()
            .filter(|(e, _)| waiting.contains(e.as_str()))
        {
            of_entry
                .entry(entry.clone())
                .or_default()
                .push(node.clone());
        }
        for node in &rows.nodes {
            if let Some(entry) = node.entry.as_deref().filter(|e| waiting.contains(e)) {
                of_entry
                    .entry(entry.to_owned())
                    .or_default()
                    .push(node.id.clone());
            }
        }
        hidden.of_entry = of_entry;
        hidden.leave_contents(rows, judged);
        hidden.leave_tags(rows);
        hidden.place(&entries);
        hidden
    }

    fn leave_contents(&mut self, rows: &Rows, judged: &Judgements) {
        let mut shown: HashSet<&str> = HashSet::new();
        let mut of_left: HashSet<&str> = HashSet::new();
        for entry in rows.entries.iter().filter(|entry| entry.file) {
            let Some(content) = entry.content.as_deref() else {
                continue;
            };
            if self.entries.contains(&entry.id) {
                of_left.insert(content);
            } else {
                shown.insert(content);
            }
            if can_hold_a_tag(&entry.name)
                && judged.open_for(&entry.name, content, entry.size) != Some(true)
            {
                self.contents.insert(content.to_owned());
            }
        }
        let alone = of_left
            .difference(&shown)
            .map(|content| (*content).to_owned());
        self.contents.extend(alone);
    }

    fn leave_tags(&mut self, rows: &Rows) {
        let mut shown: HashSet<&str> = HashSet::new();
        for (node, tag) in &rows.tagged {
            if !self.nodes.contains(node) {
                shown.insert(tag);
            }
        }
        for (node, tag) in &rows.tagged {
            if self.nodes.contains(node) && !shown.contains(tag.as_str()) {
                self.tags.insert(tag.clone());
            }
        }
    }

    /// Where each entry that is left out lies.
    fn place(&mut self, entries: &HashMap<&str, &Entry>) {
        for id in &self.entries {
            let Some(entry) = entries.get(id.as_str()).filter(|entry| entry.live) else {
                continue;
            };
            let mut names: Vec<String> = Vec::new();
            let mut at = *entry;
            let root = loop {
                match at.parent.as_deref() {
                    // A drive's root is its own parent, and no part of a path.
                    Some(parent) if parent == at.id => break true,
                    Some(parent) if names.len() < DEEPEST => {
                        names.push(name_fold(&at.name));
                        match entries.get(parent) {
                            Some(above) => at = above,
                            None => break false,
                        }
                    }
                    _ => break false,
                }
            };
            if let (true, Some(drive)) = (root, &entry.drive) {
                names.reverse();
                self.paths
                    .entry(name_fold(drive))
                    .or_default()
                    .insert(names.join("/"), id.clone());
            }
        }
    }

    /// Whether nothing at all is left out.
    pub(crate) fn nothing(&self) -> bool {
        self.nodes.is_empty()
            && self.entries.is_empty()
            && self.contents.is_empty()
            && self.tags.is_empty()
            && self.rooms.is_empty()
    }

    /// The entry left out that `path` of `drive`, or of any drive, names or lies
    /// below.
    pub(crate) fn at_path(&self, drive: Option<&str>, path: &str) -> Option<&String> {
        if path.contains("//") || path.split('/').any(|part| part == "..") {
            return None;
        }
        let parts: Vec<String> = path
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(name_fold)
            .collect();
        let drive = drive.map(name_fold);
        let drives = self
            .paths
            .iter()
            .filter(|(name, _)| drive.as_ref().is_none_or(|drive| drive == *name));
        for (_, places) in drives {
            for long in 0..=parts.len() {
                if let Some(entry) = places.get(&parts[..long].join("/")) {
                    return Some(entry);
                }
            }
        }
        None
    }

    /// Whether an entry of `drive` that is left out lies at `path`, or at any
    /// ancestor folder of `path`, below some folder of `drive`.
    pub(crate) fn ends_at_or_below(&self, drive: &str, path: &str) -> bool {
        let Some(places) = self.paths.get(&name_fold(drive)) else {
            return false;
        };
        if places.contains_key("") {
            return true;
        }
        let parts: Vec<String> = path
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(name_fold)
            .collect();
        for long in 1..=parts.len() {
            let prefix = parts[..long].join("/");
            let below = format!("/{prefix}");
            if places.contains_key(&prefix) || places.keys().any(|place| place.ends_with(&below)) {
                return true;
            }
        }
        false
    }

    /// Whether `sentence` has the path of a file that is left out in it: that path, and not the end
    /// of another file's. `a.md` is in `/home/Notes/a.md`, and neither in `data.md` nor in `work/a.md`.
    pub(crate) fn path_in(&self, sentence: &str) -> bool {
        let sentence = name_fold(sentence);
        self.paths.iter().any(|(drive, places)| {
            let mut files = places.keys().filter(|place| place.contains('.'));
            files.any(|place| {
                sentence.match_indices(place.as_str()).any(|(at, _)| {
                    begins_after(&sentence[..at], drive)
                        && ends_before(&sentence[at + place.len()..])
                })
            })
        })
    }

    /// Whether something left out lies below `path` of `drive`.
    pub(crate) fn below_path(&self, drive: Option<&str>, path: &str) -> bool {
        let parts: Vec<String> = path
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(name_fold)
            .collect();
        let folder = format!("{}/", parts.join("/"));
        let drive = drive.map(name_fold);
        self.paths
            .iter()
            .filter(|(name, _)| drive.as_ref().is_none_or(|drive| drive == *name))
            .any(|(_, places)| {
                places
                    .keys()
                    .any(|place| parts.is_empty() || place.starts_with(&folder))
            })
    }
}

/// Whether `letter` goes on with the word beside it, as its accent does. Where words are not set apart
/// by spaces a path may stand beside any letter.
fn joins(letter: char) -> bool {
    letter == '_'
        || ('\u{300}'..='\u{36f}').contains(&letter)
        || (letter < '\u{590}' && letter.is_alphanumeric())
}

/// Whether a path of `drive` may begin right after `before`, the beginning of a sentence.
fn begins_after(before: &str, drive: &str) -> bool {
    // `_a.md_` is `a.md` set apart, and `za_a.md` another file.
    let set_apart = |text: &str| !text.trim_end_matches('_').ends_with(joins);
    let mut back = before.chars().rev();
    match back.next() {
        // Of a drive's paths only the whole one is this file's, below its folder on a disk or its name.
        Some('/') => {
            let whole = |word: &str| {
                let begins = |c: char| c.is_alphanumeric() || c == '/' || c == '~';
                word.contains("://")
                    || word
                        .trim_start_matches(|c| !begins(c))
                        .starts_with(['/', '~'])
                    || word
                        .split([
                            '=', ':', '(', '[', '{', '<', '>', ',', ';', '|', '"', '\'', '`',
                        ])
                        .skip(1)
                        .any(|part| part.starts_with(['/', '~']))
            };
            before.split_whitespace().any(whole)
                || before[..before.len() - 1]
                    .strip_suffix(drive)
                    .is_some_and(set_apart)
        }
        Some('-' | '.') => set_apart(&before[..before.len() - 1]),
        Some('_') => set_apart(before),
        Some(letter) => !joins(letter),
        None => true,
    }
}

/// Whether a path may end right before `after`, the rest of a sentence.
fn ends_before(after: &str) -> bool {
    let mut on = after.chars();
    match on.next() {
        Some('.') => !on.as_str().trim_start_matches('_').starts_with(joins),
        Some('_') => !after.trim_start_matches('_').starts_with(joins),
        Some(letter) => !joins(letter),
        None => true,
    }
}

/// Who is marked, and the entries nobody has read yet, by their numbers.
fn seeds<'a>(
    rows: &'a Rows,
    judged: &Judgements,
    marks: &HashSet<String>,
    of: &HashMap<&str, usize>,
) -> (Vec<usize>, Vec<(usize, &'a Entry)>) {
    let mut marked: Vec<usize> = Vec::new();
    let mut waits = Vec::new();
    let at = |id: &str| of.get(id).copied();
    marked.extend(
        rows.tagged
            .iter()
            .filter(|(_, tag)| marks.contains(tag))
            .filter_map(|(node, _)| at(node)),
    );
    for node in &rows.nodes {
        let says = node.topic.as_deref().is_some_and(is_private)
            || node.words.iter().any(|text| judge(text) == Judged::Private);
        if says {
            marked.extend(at(&node.id));
        }
    }
    for text in &rows.texts {
        if text
            .text
            .as_deref()
            .is_some_and(|text| judge(text) != Judged::Open)
        {
            marked.extend(at(&text.owner));
        }
    }
    for entry in &rows.entries {
        if !entry.file || !can_hold_a_tag(&entry.name) {
            continue;
        }
        let said = entry
            .content
            .as_deref()
            .and_then(|content| judged.open_for(&entry.name, content, entry.size));
        match said {
            Some(true) => {}
            Some(false) => marked.extend(at(&entry.id)),
            None if entry
                .size
                .is_some_and(|size| size > max_bytes_for(&entry.name)) =>
            {
                marked.extend(at(&entry.id))
            }
            None => waits.extend(at(&entry.id).map(|at| (at, entry))),
        }
    }
    (marked, waits)
}

/// Live, taggable, size-bounded entries of `entries` whose content has not yet
/// been judged in `judged`. Used by quiet background warming without running a
/// full graph reachability pass.
pub(crate) fn unread_entries(entries: &[Entry], judged: &Judgements) -> Vec<Unread> {
    entries
        .iter()
        .filter(|entry| entry.file && entry.live && can_hold_a_tag(&entry.name))
        .filter_map(|entry| {
            let content = entry.content.as_deref()?;
            let max_bytes = max_bytes_for(&entry.name);
            if entry.size.is_some_and(|size| size > max_bytes) {
                return None;
            }
            if judged.open_for(&entry.name, content, entry.size).is_some() {
                return None;
            }
            Some(Unread {
                entry: entry.id.clone(),
                drive: entry.drive.clone(),
                parent: entry.parent.clone(),
                content: content.to_owned(),
                size: entry.size,
                max_bytes,
            })
        })
        .collect()
}

/// A recording is one thing: a folder with a manifest and with sound, a picture
/// or a transcript. Whatever of it is marked marks the folder.
fn recordings<'a>(rows: &'a Rows, ways: &mut Ways<'a>) {
    let mut manifests: HashSet<&str> = HashSet::new();
    let mut heard: HashSet<&str> = HashSet::new();
    let mut below: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for entry in &rows.entries {
        let Some(parent) = entry.parent.as_deref().filter(|p| *p != entry.id) else {
            continue;
        };
        below.entry(parent).or_default().push(entry);
        match entry.name.as_str() {
            "manifest.json" | "recording.json" => {
                manifests.insert(parent);
            }
            "transcript.json" | "transcript.md" => {
                heard.insert(parent);
            }
            _ => {
                let media = entry.media.as_deref().unwrap_or_default();
                if media.starts_with("audio/") || media.starts_with("video/") {
                    heard.insert(parent);
                }
            }
        }
    }
    for folder in manifests.intersection(&heard) {
        let mut next = vec![*folder];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(at) = next.pop() {
            if !seen.insert(at) {
                continue;
            }
            for entry in below.get(at).into_iter().flatten() {
                ways.with(&entry.id, folder);
                next.push(&entry.id);
            }
        }
    }
}
