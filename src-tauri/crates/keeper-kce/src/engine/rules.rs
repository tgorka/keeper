//! The rules a person wrote for a place and for those above it (D-92): the one
//! part of an answer that is no data. They are said beside a node, those of the
//! root first and those of the nearest place last.
//!
//! They count towards the bound of the answer they stand in. One whose text does
//! not fit is named by its title with the place it is written on, where all of it
//! is read: a text is whole or it is not there.
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::sync::{RULES_BY_PLACE, RULES_TABLE};

/// As deep as the contract lets collections lie in each other.
const LEVELS: usize = 64;

/// What this device's own rows say of places and the snapshot does not.
pub trait Places {
    /// Every topic, by node, with the tag it defines.
    fn topics(&self) -> HashMap<String, String>;
    /// The node of the nearest folder above a file.
    fn folder(&self, entry: &str) -> Option<String>;
}

/// The snapshot alone: a topic holds what lies in it, and a file without a node
/// lies nowhere.
pub struct Snapshot;

impl Places for Snapshot {
    fn topics(&self) -> HashMap<String, String> {
        HashMap::new()
    }
    fn folder(&self, _: &str) -> Option<String> {
        None
    }
}

/// Where something stands: its own node, and the folder its file lies in, which
/// need not hold that node on the map.
#[derive(Clone, Debug, Default)]
pub(super) struct Stand {
    pub node: Option<String>,
    pub folder: Option<String>,
}

impl Stand {
    pub fn node(id: &str) -> Self {
        Self {
            node: Some(id.to_owned()),
            folder: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Rule {
    /// The node it is written on, of several the nearest.
    place: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// What `rules` cost in one representation of an answer.
pub(super) fn cost(rules: &[Rule]) -> Result<usize> {
    Ok(match rules {
        [] => 0,
        rules => serde_json::to_vec(rules)?.len(),
    })
}

/// Take the texts out of `rules`, which leaves their names.
pub(super) fn named(rules: &mut [Rule]) -> Vec<Option<String>> {
    rules.iter_mut().map(|rule| rule.text.take()).collect()
}

/// `rules` in `room` bytes: every name that fits, and then the texts, from the
/// nearest place up, that fit as well.
pub(super) fn within(mut rules: Vec<Rule>, room: usize) -> Result<Vec<Rule>> {
    let mut texts = named(&mut rules);
    while cost(&rules)? > room {
        rules.remove(0);
        texts.remove(0);
    }
    for at in (0..rules.len()).rev() {
        rules[at].text = texts[at].take();
        if cost(&rules)? > room {
            rules[at].text = None;
        }
    }
    Ok(rules)
}

/// The rules of `starts` and of every place above them, each once; `None` when
/// the server the snapshot is of knows no rules, or when there is no place to
/// start from.
pub(super) fn above(
    (db, places): (&Connection, &dyn Places),
    starts: &[Stand],
) -> Result<Option<Vec<Rule>>> {
    let known: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name=?)",
        [RULES_TABLE],
        |row| row.get(0),
    )?;
    let mut level = BTreeSet::new();
    let mut lies: HashMap<&str, Vec<&str>> = HashMap::new();
    for Stand { node, folder } in starts {
        if let (Some(node), Some(folder)) = (node, folder) {
            lies.entry(node).or_default().push(folder);
        }
        level.extend(node.as_ref().or(folder.as_ref()).cloned());
    }
    if !known || level.is_empty() {
        return Ok(None);
    }
    let mut written: HashMap<String, Vec<String>> = HashMap::new();
    let mut rows = db.prepare(&format!("SELECT node_id,rule_id FROM {RULES_BY_PLACE}"))?;
    let mut rows = rows.query([])?;
    while let Some(row) = rows.next()? {
        written.entry(row.get(0)?).or_default().push(row.get(1)?);
    }
    if written.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let topics = Topics {
        tags: places.topics(),
        above: RefCell::default(),
    };

    // The longest way up decides: so a place always stands after every place it
    // lies in, also where a page lies in two.
    let mut far: HashMap<String, usize> = HashMap::new();
    let mut up: HashMap<String, Vec<String>> = HashMap::new();
    for depth in 0..=LEVELS {
        let mut next = BTreeSet::new();
        for node in level {
            if !up.contains_key(&node) {
                let mut holders = holders(db, &topics, &node)?;
                let folders = lies.get(node.as_str()).into_iter().flatten();
                holders.extend(folders.map(|folder| (*folder).to_owned()));
                up.insert(node.clone(), holders);
            }
            next.extend(up[&node].iter().cloned());
            far.insert(node, depth);
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }

    // One written on several of them is a rule of the nearest.
    let mut nearest: HashMap<&str, (usize, &str)> = HashMap::new();
    for (place, rules) in &written {
        let Some(&depth) = far.get(place) else {
            continue;
        };
        for rule in rules {
            let at = nearest.entry(rule).or_insert((depth, place));
            *at = (*at).min((depth, place));
        }
    }
    let mut order: Vec<_> = nearest.into_iter().collect();
    order.sort_unstable_by(|(a, (near, on)), (b, (other, beside))| {
        other.cmp(near).then_with(|| (on, a).cmp(&(beside, b)))
    });
    let mut read = db.prepare(&format!("SELECT title,text FROM {RULES_TABLE} WHERE id=?"))?;
    let mut rules = Vec::with_capacity(order.len());
    for (rule, (_, place)) in order {
        let (title, text): (String, String) =
            read.query_row([rule], |row| Ok((row.get(0)?, row.get(1)?)))?;
        if !text.trim().is_empty() {
            rules.push(Rule {
                place: place.to_owned(),
                title,
                text: Some(text),
            });
        }
    }
    Ok(Some(rules))
}

/// The topics, and what each lies in, looked up once.
struct Topics {
    tags: HashMap<String, String>,
    above: RefCell<HashMap<String, HashSet<String>>>,
}

impl Topics {
    /// Whether `topic` lies somewhere in `node`: then it does not hold it, also
    /// where that folder has the topic's tag (D-58).
    fn lies_in(&self, db: &Connection, topic: &str, node: &str) -> Result<bool> {
        if let Some(above) = self.above.borrow().get(topic) {
            return Ok(above.contains(node));
        }
        let mut above = HashSet::new();
        let mut next = collections(db, topic)?;
        while let Some(holder) = next.pop() {
            if above.insert(holder.clone()) {
                next.extend(collections(db, &holder)?);
            }
        }
        let lies = above.contains(node);
        self.above.borrow_mut().insert(topic.to_owned(), above);
        Ok(lies)
    }
}

/// The collections `node` lies in.
fn collections(db: &Connection, node: &str) -> Result<Vec<String>> {
    Ok(db
        .prepare_cached("SELECT DISTINCT from_id FROM edges WHERE to_id=?1 AND type='contains'")?
        .query_map([node], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// What holds `node`: the collections it lies in, and the topics of its tags.
fn holders(db: &Connection, topics: &Topics, node: &str) -> Result<Vec<String>> {
    let mut holders = collections(db, node)?;
    let tags: Option<String> = db
        .prepare_cached("SELECT tags FROM nodes WHERE id=?")?
        .query_row([node], |row| row.get(0))
        .optional()?;
    let tags: Vec<String> =
        tags.map_or_else(|| Ok(Vec::new()), |tags| serde_json::from_str(&tags))?;
    for (topic, defines) in &topics.tags {
        let has = tags.iter().any(|tag| {
            tag.strip_prefix(defines.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        if has && !topics.lies_in(db, topic, node)? {
            holders.push(topic.clone());
        }
    }
    holders.retain(|holder| holder != node);
    Ok(holders)
}
