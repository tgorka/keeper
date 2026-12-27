//! What is left out of the snapshot for being marked private: it is read by programs
//! alone. A node with the mark, all that lies in a collection that has it, the file a
//! node is of, and a file whose text has it or cannot be read to tell; and what cites
//! or rules any of them.
//!
//! The server keeps back what it knows of, the folders of a drive among them. This is
//! the device's own look, where the text and the tags of its node first stand together.

use std::collections::HashSet;

use keeper_graph_protocol::private::is_private;
use serde_json::Value;

use super::projection::Manifest;

/// What is left out of one manifest.
pub(super) struct Left {
    pub(super) entries: HashSet<String>,
    pub(super) nodes: HashSet<String>,
}

impl Left {
    /// What the tags of `doc` tell, and the texts judged before (`withheld`, by their
    /// contents).
    pub(super) fn of(doc: &Manifest, withheld: &HashSet<String>) -> Self {
        let marked = doc.nodes.iter();
        let marked = marked.filter(|node| node.tags.iter().any(|tag| is_private(tag)));
        let mut left = Self {
            entries: HashSet::new(),
            nodes: marked.map(|node| node.id.clone()).collect(),
        };
        left.add_texts(doc, withheld);
        left
    }

    /// The files of `doc` whose contents are `withheld`, their nodes, and all that
    /// follows from both.
    pub(super) fn add_texts(&mut self, doc: &Manifest, withheld: &HashSet<String>) {
        for file in &doc.files {
            if withheld.contains(&file.pin.content_id) {
                self.entries.insert(file.pin.entry_id.clone());
                self.nodes.extend(file.pin.node_id.clone());
            }
        }
        let collections: HashSet<&str> = doc
            .nodes
            .iter()
            .filter(|node| node.kind == "Collection")
            .map(|node| node.id.as_str())
            .collect();
        loop {
            let had = self.nodes.len();
            for edge in doc.edges.iter().filter(|edge| edge.kind == "contains") {
                let within = collections.contains(edge.from_id.as_str());
                if within && self.nodes.contains(&edge.from_id) {
                    self.nodes.insert(edge.to_id.clone());
                }
            }
            if self.nodes.len() == had {
                break;
            }
        }
        for file in &doc.files {
            if file
                .pin
                .node_id
                .as_ref()
                .is_some_and(|node| self.nodes.contains(node))
            {
                self.entries.insert(file.pin.entry_id.clone());
            }
        }
    }

    /// Take all of it out of `doc`.
    pub(super) fn take_from(&self, doc: &mut Manifest) {
        doc.files
            .retain(|file| !self.entries.contains(&file.pin.entry_id));
        doc.nodes.retain(|node| !self.nodes.contains(&node.id));
        doc.edges.retain(|edge| {
            !self.nodes.contains(&edge.from_id) && !self.nodes.contains(&edge.to_id)
        });
        doc.memories.retain(|memory| {
            let cited = memory.pointer("/citation/entry_id").and_then(Value::as_str);
            cited.is_none_or(|entry| !self.entries.contains(entry))
        });
        if let Some(rules) = &mut doc.rules {
            rules.retain_mut(|rule| self.keeps(rule));
        }
    }

    /// Whether `rule` is still one of a place that is there, without the others.
    fn keeps(&self, rule: &mut Value) -> bool {
        let id = rule.get("id").and_then(Value::as_str);
        if id.is_some_and(|id| self.nodes.contains(id)) {
            return false;
        }
        let Some(places) = rule.get_mut("places").and_then(Value::as_array_mut) else {
            return true;
        };
        let had = places.len();
        places.retain(|place| {
            place
                .as_str()
                .is_none_or(|place| !self.nodes.contains(place))
        });
        had == 0 || !places.is_empty()
    }
}
