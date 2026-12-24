//! What the map says of a note, laid over what its file says (graph-modules
//! E06 S3, D-75).
//!
//! A note's title, description, tags and dates live on its node. The shell
//! reads them from the drive's graph and hands them over as the plain values
//! below: this crate knows no graph. [`IndexEntry::under`] lays them over the
//! entry its file gave, and every surface of the index follows: the list,
//! `tag:`, `date:`, `text:`, the sort, links and search.
//!
//! **Only those move.** `pinned`, `archived`, `status`, `order` and every other
//! key are read from the file as ever, and so is everything of a note without a
//! node. A saved space is a definition keeper's own editor writes into its file,
//! so nothing is laid over one. A file that says `private` of itself is private
//! whatever its node says: the two can differ for a while, and a note shown that
//! must not be cannot be taken back.
//!
//! **A bare note** has no frontmatter, so its id is that of its drive entry,
//! which a move keeps. What else it was once called still finds it
//! ([`FIELD_ALSO`]).

use serde::{Deserialize, Serialize};

use crate::notes::index::{IndexEntry, FIELD_LIST_SEPARATOR};
use crate::notes::note_recording::RECORDING_TAG;
use crate::notes::query::stamp_ms;
use crate::notes::service_files::SPACE_FLAG;
use crate::notes::tags::is_private;
use crate::notes::template_update::keeper_field;
use crate::notes::templates::{
    FROM_TEMPLATE_ID_KEY, FROM_TEMPLATE_KEY, TEMPLATES_DIR, TEMPLATE_TAG,
};
use keeper_graph_protocol::tag::normalise;

/// The `IndexEntry.fields` key with the id of the note's node; empty while the
/// node of a note just made is on its way. Absent: the note has none.
pub const FIELD_NODE: &str = "keeper.node";

/// The `IndexEntry.fields` key set while an edit of the note's node waits on
/// this device to be sent.
pub const FIELD_WAITING: &str = "keeper.waiting";

/// The `IndexEntry.fields` key with the other ids a note answers to, a list:
/// the one by its path, and the one it was made and opened under before its
/// drive had an entry for it.
pub const FIELD_ALSO: &str = "keeper.also";

/// What a node says of its note: a row of `graph.notes`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeFacts {
    /// Empty for a note whose node is still to be made.
    #[serde(default)]
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Canonical texts.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The file's own `created`, as the node keeps it.
    #[serde(default)]
    pub created: Option<String>,
    #[serde(default)]
    pub waiting: bool,
    #[serde(default)]
    pub captured: bool,
    #[serde(default)]
    pub from_template: Option<String>,
    #[serde(default)]
    pub from_template_id: Option<String>,
}

/// What a drive and its map say of one file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFacts {
    /// Its entry's id; empty while the drive has none yet.
    #[serde(default)]
    pub entry: String,
    /// What its newest version holds: `sha256:<hex>`.
    #[serde(default)]
    pub content: Option<String>,
    /// When that version was written.
    #[serde(default)]
    pub changed_ms: Option<i64>,
    /// This device sent that version.
    #[serde(default)]
    pub here: bool,
    #[serde(default)]
    pub node: Option<NodeFacts>,
    /// The id the note was made under, while something still holds it by that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called: Option<String>,
    /// Other ids it was held by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
}

/// What the index keeps of a file beside its entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filed {
    /// The file's bytes, as the drive names a content: `sha256:<hex>`.
    pub content: String,
    /// The `#tags` of its text, which stay the note's whatever its node says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline_tags: Vec<String>,
    /// Its frontmatter block, as it is; empty when it has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub block: String,
}

impl IndexEntry {
    /// This entry, which a file alone gave, under what the drive's map says of
    /// the file: `graph.notes`' answer is laid over it, never the other way.
    #[must_use]
    pub fn under(&self, filed: &Filed, facts: &FileFacts) -> Self {
        let mut entry = self.clone();
        entry.called_by(facts);
        if self.has_flag(SPACE_FLAG) {
            return entry;
        }
        let Some(node) = &facts.node else {
            return entry;
        };
        entry.fields.insert(FIELD_NODE.to_owned(), node.id.clone());
        if node.waiting {
            entry
                .fields
                .insert(FIELD_WAITING.to_owned(), "true".to_owned());
        }
        if !node.title.trim().is_empty() {
            entry.title = node.title.trim().to_owned();
        }
        entry.fields.insert("title".to_owned(), entry.title.clone());
        entry.say("description", node.description.clone());
        let own = |tag: &&String| !filed.inline_tags.contains(tag);
        let private = self.tags.iter().filter(own).filter(|tag| is_private(tag));
        let tags: Vec<String> = node.tags.iter().chain(private).cloned().collect();
        // keeper's own mark in the file of a note that records on a device.
        let marked = self.tags.iter().filter(|tag| records(tag));
        let kept: Vec<String> = filed.inline_tags.iter().chain(marked).cloned().collect();
        entry.tagged(&tags, &kept);
        entry.dated(filed, facts, node);
        if node.captured {
            entry.mark("capture", true);
        }
        // Where the note came from, as the file's own `keeper:` map reads. One
        // in the file is keeper's word there and stays.
        if !entry.fields.contains_key(keeper_field()) {
            let from = [
                (FROM_TEMPLATE_KEY, &node.from_template),
                (FROM_TEMPLATE_ID_KEY, &node.from_template_id),
            ];
            let mut lines: Vec<String> = from
                .into_iter()
                .filter_map(|(key, value)| Some(format!("{key}: {}", value.as_ref()?)))
                .collect();
            if node.captured {
                lines.push("capture: true".to_owned());
            }
            if !lines.is_empty() {
                let map = lines.join(&FIELD_LIST_SEPARATOR.to_string());
                entry.fields.insert(keeper_field().to_owned(), map);
            }
        }
        entry
    }

    /// The id a bare note goes by: its entry's, or the one it was made under
    /// while something holds it by that. One the file names is the note's.
    fn called_by(&mut self, facts: &FileFacts) {
        let named = self
            .fields
            .get("id")
            .is_some_and(|id| !id.trim().is_empty());
        let id = facts.called.as_deref().unwrap_or(&facts.entry);
        if named || id.is_empty() {
            return;
        }
        let mut also = vec![std::mem::replace(&mut self.id, id.to_owned())];
        also.push(facts.entry.clone());
        also.extend(facts.also.iter().cloned());
        also.retain(|other| !other.is_empty() && *other != self.id);
        also.dedup();
        self.mark("unstable_identity", false);
        self.fields.insert(
            FIELD_ALSO.to_owned(),
            also.join(&FIELD_LIST_SEPARATOR.to_string()),
        );
    }

    /// The other ids this note answers to.
    pub fn also(&self) -> impl Iterator<Item = &str> {
        self.fields
            .get(FIELD_ALSO)
            .into_iter()
            .flat_map(|also| also.split(FIELD_LIST_SEPARATOR))
            .filter(|id| !id.is_empty())
    }

    /// Whether the note's title, tags and dates live on its node.
    #[must_use]
    pub fn on_node(&self) -> bool {
        self.fields.contains_key(FIELD_NODE)
    }

    fn say(&mut self, key: &str, value: Option<String>) {
        match value.filter(|value| !value.trim().is_empty()) {
            Some(value) => drop(self.fields.insert(key.to_owned(), value)),
            None => drop(self.fields.remove(key)),
        }
    }

    fn mark(&mut self, flag: &str, on: bool) {
        match (self.has_flag(flag), on) {
            (false, true) => self.flags.push(flag.to_owned()),
            (true, false) => self.flags.retain(|held| held != flag),
            _ => {}
        }
    }

    /// The node's tags and those `kept` of the file, with what follows from a
    /// tag: a private note and a template are known by theirs.
    fn tagged(&mut self, tags: &[String], kept: &[String]) {
        let mut own: Vec<String> = tags.iter().filter_map(|tag| normalise(tag)).collect();
        own.sort();
        own.dedup();
        self.fields.remove("tag");
        self.say("tags", Some(own.join(&FIELD_LIST_SEPARATOR.to_string())));
        let template = own.iter().any(|tag| tag == TEMPLATE_TAG)
            || self.path.starts_with(&format!("{TEMPLATES_DIR}/"));
        self.mark("template", template);
        own.extend(kept.iter().cloned());
        own.sort();
        own.dedup();
        self.mark("private", own.iter().any(|tag| is_private(tag)));
        self.tags = own;
    }

    /// Made when the file says so as its node keeps it, else when its entry
    /// was; changed when its newest version was written, or the file since.
    fn dated(&mut self, filed: &Filed, facts: &FileFacts, node: &NodeFacts) {
        let said = |text: &String| stamp_ms(text).map(|ms| (text.clone(), ms));
        let own = node.created.as_ref().and_then(said);
        let own = own.or_else(|| self.fields.get("created").and_then(said));
        match own {
            Some((text, ms)) => {
                self.fields.insert("created".to_owned(), text);
                self.created_ms = ms;
            }
            None => {
                self.fields.remove("created");
                if let Some(ms) = made_ms(&facts.entry) {
                    self.created_ms = ms;
                }
            }
        }
        self.fields.remove("updated");
        let accepted = facts.content.as_deref() == Some(filed.content.as_str());
        self.updated_ms = match facts.changed_ms.filter(|_| accepted) {
            Some(ms) => ms,
            // Saved here since, or its version is on its way.
            None => i64::try_from(self.mtime_ns / 1_000_000).unwrap_or(self.updated_ms),
        };
    }
}

/// Whether `tag` says which device a note records on.
fn records(tag: &str) -> bool {
    let device = tag.strip_prefix(RECORDING_TAG);
    device.is_some_and(|device| device.starts_with('/'))
}

/// The time in an entry's id, a ULID; `None` for any other text.
fn made_ms(entry: &str) -> Option<i64> {
    let id = ulid::Ulid::from_string(entry).ok()?;
    i64::try_from(id.timestamp_ms()).ok()
}

/// A note keeper made in a drive as its text alone, and what was said of it:
/// its title and tags are nowhere else until its node says them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MadeNote {
    /// The id it was made and opened under.
    pub id: String,
    /// Where it lies in its vault, as far as keeper moved it.
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub captured: bool,
    #[serde(default)]
    pub from_template: Option<String>,
    #[serde(default)]
    pub from_template_id: Option<String>,
    /// What the file held when nobody had written in it, for a page that is
    /// kept ready: such a page has no node until somebody does.
    #[serde(default)]
    pub blank: Option<String>,
    /// The entry its file became on the drive. A path alone does not say it:
    /// another device's file may be there.
    #[serde(default)]
    pub of: Option<String>,
    /// What its file held at the last look, until that entry is known.
    #[serde(default)]
    pub held: Option<String>,
    /// What its node was told last, until the node is seen with it.
    #[serde(default)]
    pub told: Option<NodeFacts>,
    /// Its entry, once it has a node: what is left of this then is that both
    /// ids name one note.
    #[serde(default)]
    pub entry: Option<String>,
}

impl MadeNote {
    /// As its node will say it.
    #[must_use]
    pub fn facts(&self) -> NodeFacts {
        NodeFacts {
            id: String::new(),
            title: self.title.clone(),
            description: self.description.clone(),
            tags: self.tags.clone(),
            created: None,
            waiting: true,
            captured: self.captured,
            from_template: self.from_template.clone(),
            from_template_id: self.from_template_id.clone(),
        }
    }
}

/// The title a note takes from its first line when its text goes from `was` to
/// `now`: only where the two said the same before, as a title that differs from
/// the heading is one somebody chose. `None`: it keeps the one it has.
#[must_use]
pub fn title_after(title: &str, was: &str, now: &str) -> Option<String> {
    let (was, now) = (heading(was), heading(now));
    (was == title.trim() && now != was).then_some(now)
}

/// The title a text gives itself by its first line.
#[must_use]
pub fn heading(body: &str) -> String {
    let line = super::naming::title_from_body(body);
    match line.trim() {
        "" => UNTITLED.to_owned(),
        line => line.to_owned(),
    }
}

/// What a note nobody named is called.
pub const UNTITLED: &str = "Untitled";

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::notes::index::{IndexBuilder, NoteDelta};
    use crate::notes::order::NoteOrder;

    const ENTRY: &str = "01JFZ000000000000000000001";
    const MADE: &str = "01JFZ0000000000000000000M1";

    /// A note as its file alone gives it.
    fn filed(path: &str, title: &str, fields: &[(&str, &str)]) -> IndexEntry {
        let named = fields.iter().find(|(key, _)| *key == "id");
        IndexEntry {
            id: named.map_or_else(|| format!("path:{path}"), |(_, id)| (*id).to_owned()),
            path: path.to_owned(),
            title: title.to_owned(),
            size: 1,
            mtime_ns: 5_000 * 1_000_000,
            ino: 1,
            created_ms: 1,
            updated_ms: 2,
            tags: Vec::new(),
            fields: fields
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            links: Vec::new(),
            link_predicates: BTreeMap::new(),
            flags: match named {
                Some(_) => Vec::new(),
                None => vec!["unstable_identity".to_owned()],
            },
            snippet: String::new(),
            order: NoteOrder::default(),
        }
    }

    fn bytes(content: &str) -> Filed {
        Filed {
            content: content.to_owned(),
            ..Filed::default()
        }
    }

    fn on_map(title: &str, tags: &[&str]) -> FileFacts {
        FileFacts {
            entry: ENTRY.to_owned(),
            content: Some("a".to_owned()),
            changed_ms: Some(9_000),
            here: true,
            node: Some(NodeFacts {
                id: "node".to_owned(),
                title: title.to_owned(),
                tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
                ..NodeFacts::default()
            }),
            ..FileFacts::default()
        }
    }

    /// E06-REQ-10: a renamed bare note is the same one by its id, so what is
    /// kept by that id holds, and a link to it finds it.
    #[test]
    fn a_renamed_bare_note_keeps_its_id_its_marks_and_its_links() {
        let facts = on_map("Tides", &[]);
        let mut index =
            IndexBuilder::from_entries(vec![
                filed("2026-01-01-tides.md", "Tides", &[]).under(&bytes("a"), &facts)
            ]);
        let mut from = filed("log.md", "Log", &[]);
        from.links = vec![ENTRY.to_owned(), "Tides".to_owned()];
        index.apply(NoteDelta::Upsert(Box::new(from)));
        let before = index.snapshot();
        let note = before.by_id(ENTRY).expect("by its entry");
        assert_eq!(note.id, ENTRY);
        assert!(!note.has_flag("unstable_identity"));
        assert_eq!(before.backlinks(ENTRY).len(), 1);

        index.apply(NoteDelta::Remove {
            path: "2026-01-01-tides.md".to_owned(),
        });
        // Pinned meanwhile: the pin is the file's own, and went with it.
        let mut moved = filed("sea/high-water.md", "Tides", &[("pinned", "true")]);
        moved.flags.push("pinned".to_owned());
        index.apply(NoteDelta::Upsert(Box::new(
            moved.under(&bytes("a"), &facts),
        )));
        let after = index.snapshot();
        let note = after.by_id(ENTRY).expect("still by its entry");
        assert_eq!(note.path, "sea/high-water.md");
        assert!(note.has_flag("pinned"));
        assert_eq!(after.backlinks(ENTRY)[0].path, "log.md");
        assert_eq!(after.forwardlinks("path:log.md").len(), 1);
        // The path it had names nothing now, the one it has does.
        assert!(after.by_id("path:2026-01-01-tides.md").is_none());
        assert_eq!(
            after.by_id("path:sea/high-water.md").map(|n| n.id.as_str()),
            Some(ENTRY)
        );
    }

    /// A note is made and opened before its drive has an entry for it: it goes
    /// by the id it was opened under while that is held, and answers to both.
    #[test]
    fn a_note_just_made_answers_to_the_id_it_was_opened_under() {
        let bare = filed("idea.md", "Idea", &[]);
        let made = MadeNote {
            id: MADE.to_owned(),
            title: "An idea".to_owned(),
            ..MadeNote::default()
        };
        let mut facts = FileFacts {
            called: Some(MADE.to_owned()),
            node: Some(made.facts()),
            ..FileFacts::default()
        };
        let entry = bare.under(&bytes("a"), &facts);
        assert_eq!((entry.id.as_str(), entry.title.as_str()), (MADE, "An idea"));
        assert_eq!(entry.fields[FIELD_NODE], "");
        assert!(entry.fields.contains_key(FIELD_WAITING));

        facts.entry = ENTRY.to_owned();
        let index = IndexBuilder::from_entries(vec![bare.under(&bytes("a"), &facts)]);
        assert_eq!(index.snapshot().by_id(ENTRY).expect("both").id, MADE);
        facts.called = None;
        facts.also = vec![MADE.to_owned()];
        let index = IndexBuilder::from_entries(vec![bare.under(&bytes("a"), &facts)]);
        assert_eq!(index.snapshot().by_id(MADE).expect("both").id, ENTRY);
    }

    /// An id in the file is the note's, whatever its entry's is.
    #[test]
    fn an_id_the_file_names_stays() {
        let facts = on_map("New", &[]);
        let own = filed("a.md", "Old", &[("id", MADE), ("title", "Old")]);
        let entry = own.under(&bytes("a"), &facts);
        assert_eq!((entry.id.as_str(), entry.title.as_str()), (MADE, "New"));
        assert_eq!(entry.also().count(), 0);
        assert_eq!(own.title, "Old", "the file's own is as it was");
    }

    /// E06-REQ-11, -14: created is the file's own as its node keeps it, else
    /// the entry's; changed is the newest version's time, never `updated`.
    #[test]
    fn a_noted_note_has_its_dates_from_its_entry_and_its_versions() {
        let own = filed(
            "a.md",
            "A",
            &[("created", "2020-01-02"), ("updated", "2020-01-03")],
        );
        let mut facts = on_map("A", &[]);
        if let Some(node) = &mut facts.node {
            node.created = Some("2019-05-04".to_owned());
        }
        let entry = own.under(&bytes("a"), &facts);
        assert_eq!(Some(entry.created_ms), stamp_ms("2019-05-04"));
        assert_eq!(entry.updated_ms, 9_000);
        assert!(!entry.fields.contains_key("updated"));
        // Saved since the newest version: the file's own time.
        assert_eq!(own.under(&bytes("b"), &facts).updated_ms, 5_000);

        let entry = filed("a.md", "A", &[]).under(&bytes("a"), &on_map("A", &[]));
        assert_eq!(Some(entry.created_ms), made_ms(ENTRY));
    }

    /// Tags written in the text stay; what a tag makes of a note follows the
    /// node; every other key is the file's.
    #[test]
    fn a_node_says_the_tags_and_the_file_the_rest() {
        let mut own = filed(
            "a.md",
            "A",
            &[("tags", "old\nprivate"), ("status", "draft")],
        );
        own.tags = vec!["old".to_owned(), "private".to_owned(), "sea".to_owned()];
        own.flags.push("private".to_owned());
        let text = Filed {
            content: "a".to_owned(),
            inline_tags: vec!["sea".to_owned()],
            block: String::new(),
        };
        let entry = own.under(&text, &on_map("A", &["New", "template"]));
        assert_eq!(entry.tags, ["new", "private", "sea", "template"]);
        assert_eq!(entry.fields["tags"], "new\nprivate\ntemplate");
        assert!(entry.has_flag("template") && entry.has_flag("private"));
        assert_eq!(entry.fields["status"], "draft");
        // The device it records on is keeper's word in the file.
        let mut records = own.clone();
        records.tags = vec!["recording".to_owned(), "recording/desk".to_owned()];
        let entry = records.under(&text, &on_map("A", &[]));
        assert_eq!(entry.tags, ["recording/desk", "sea"]);
        // Said private by its node alone, and by neither.
        let open = filed("a.md", "A", &[]);
        let said = |tags| open.under(&text, &on_map("A", tags)).has_flag("private");
        assert!(said(&["private"]) && !said(&["new"]));
        // A space is its own editor's.
        own.flags.push(SPACE_FLAG.to_owned());
        assert_eq!(own.under(&text, &on_map("B", &[])).title, "A");
        // Without a node, everything is the file's.
        let bare = FileFacts {
            node: None,
            ..on_map("B", &[])
        };
        own.flags.retain(|flag| flag != SPACE_FLAG);
        let entry = own.under(&text, &bare);
        assert_eq!((entry.title.as_str(), entry.updated_ms), ("A", 2));
        assert_eq!(entry.tags, own.tags);
    }

    #[test]
    fn a_bare_note_says_where_it_came_from() {
        let mut facts = on_map("A", &[]);
        if let Some(node) = &mut facts.node {
            node.captured = true;
            node.from_template = Some("templates/brief.md".to_owned());
        }
        let entry = filed("a.md", "A", &[]).under(&bytes("a"), &facts);
        assert!(entry.has_flag("capture"));
        let from = crate::notes::template_update::provenance_from_index(&entry.fields);
        assert_eq!(from.path.as_deref(), Some("templates/brief.md"));
    }

    #[test]
    fn a_title_follows_its_first_line_only_while_they_agree() {
        let after = |title, was, now| title_after(title, was, now);
        assert_eq!(after("Untitled", "", "# Sea\n").as_deref(), Some("Sea"));
        assert_eq!(
            after("Sea", "# Sea\n", "# Sea lanes\n").as_deref(),
            Some("Sea lanes")
        );
        assert_eq!(after("Chart", "# Sea\n", "# Sea lanes\n"), None);
        assert_eq!(after("Sea", "# Sea\n", "").as_deref(), Some("Untitled"));
        assert_eq!(after("Sea", "# Sea\n", "# Sea\nmore"), None);
        assert_eq!(after("Launch", "", "# Sea\n"), None, "a name somebody gave");
    }
}
