//! OKF for `graph.export` (graph-modules E06 S6, D-96): what the graph module
//! asks of the format ([`Okf`]), answered by `keeper-ported`'s reader and writer.
//! It is composed here because the graph module links neither. It decides
//! nothing: the rules are OKF's, what is written is the graph module's.
//!
//! `keeper-graph`'s own tests read this file too, so that an export is proved
//! over the files it really writes.

use keeper_graph::ui::bundle::{Block, Changed, Head, Key, Line, Okf};
use keeper_ported::okf::config::is_older;
use keeper_ported::okf::doc::split_frontmatter;
use keeper_ported::okf::facts::{by_person, holds};
use keeper_ported::okf::links::{lead, Link};
use keeper_ported::okf::yaml::{self, Schema};
use keeper_ported::okf::{write, Doc};
use serde_json::{json, Number, Value};

/// OKF 0.3, as [`GraphModule::exporting`](keeper_graph::module::GraphModule::exporting)
/// takes it.
pub(crate) struct OkfFiles;

impl Okf for OkfFiles {
    fn block(&self, path: &str, text: &str, version: Option<&str>) -> Block {
        let doc = Doc::read_in(path, text, version);
        let called = doc.title();
        let Ok(Some((block, body))) = split_frontmatter(text) else {
            return Block {
                called,
                ..Block::default()
            };
        };
        let meta = match (&doc.error, doc.meta) {
            (None, yaml::Value::Map(meta)) => meta,
            // It is left where it is, and said nothing of.
            _ => {
                return Block {
                    called,
                    broken: true,
                    ..Block::default()
                }
            }
        };
        let written = yaml::parse_as(block, Schema::Text).unwrap_or(yaml::Value::Null);
        let facts = doc.facts;
        Block {
            keys: meta
                .iter()
                .map(|(name, value)| Key {
                    name: name.clone(),
                    value: json_of(value),
                    as_written: written.get(name).map(json_of),
                })
                .collect(),
            kind: facts.kind,
            title: facts.title,
            description: facts.description,
            resource: facts.resource,
            tags: facts.tags,
            status: facts.status,
            superseded_by: facts.superseded_by,
            stale_after: facts.stale_after,
            changed: facts.generated.map(|made| made.at),
            called,
            body: text.len() - body.len(),
            broken: false,
        }
    }

    fn is_older(&self, version: Option<&str>) -> bool {
        is_older(version)
    }

    fn leads(&self, file: &str, value: &str, older: bool) -> Vec<String> {
        let lead = lead(file, value, older);
        let own = match lead.link {
            Link::Path(path) => Some(path),
            _ => None,
        };
        let named = own.into_iter().chain(lead.from_root);
        named
            .filter(|path| !path.is_empty() && path != ".")
            .collect()
    }

    fn is_person(&self, actor: &str) -> bool {
        by_person(actor)
    }

    fn holds(&self, at: Option<&str>, changed: Option<Option<&str>>) -> bool {
        holds(at, changed)
    }

    fn page(&self, keys: &[Key], body: &str) -> String {
        let keys: Vec<write::Key> = keys
            .iter()
            .map(|key| write::Key {
                name: key.name.clone(),
                value: yaml_of(&key.value),
                as_written: key.as_written.as_ref().map(yaml_of),
            })
            .collect();
        write::page(&keys, body)
    }

    fn index(&self, head: Option<&Head>, sections: &[(&str, Vec<Line>)]) -> String {
        let head = head.map(|head| write::Head {
            title: head.title.clone(),
            description: head.description.clone(),
            left_out: head.left_out.clone(),
        });
        let sections: Vec<(&str, Vec<write::Entry>)> = sections
            .iter()
            .map(|(heading, lines)| {
                let entry = |line: &Line| write::Entry {
                    title: line.title.clone(),
                    link: line.link.clone(),
                    description: line.description.clone(),
                };
                (*heading, lines.iter().map(entry).collect())
            })
            .collect();
        write::index(head.as_ref(), &sections)
    }

    fn log(&self, days: &[(String, Vec<Changed>)]) -> Option<String> {
        let days: Vec<(String, Vec<write::Change>)> = days
            .iter()
            .map(|(day, all)| {
                let change = |one: &Changed| write::Change {
                    made: one.made,
                    title: one.title.clone(),
                    link: one.link.clone(),
                };
                (day.clone(), all.iter().map(change).collect())
            })
            .collect();
        write::log(&days)
    }

    fn reference(&self, path: &str) -> String {
        write::reference(path)
    }

    fn day(&self, ms: i64) -> Option<String> {
        write::day(ms)
    }

    fn time(&self, ms: i64) -> Option<String> {
        write::time(ms)
    }
}

/// A value of YAML as JSON has it.
pub(crate) fn json_of(value: &yaml::Value) -> Value {
    match value {
        yaml::Value::Null => Value::Null,
        yaml::Value::Bool(b) => Value::Bool(*b),
        yaml::Value::Int(n) => json!(n),
        yaml::Value::Float(n) => Number::from_f64(*n).map_or(Value::Null, Value::Number),
        yaml::Value::Str(text) => Value::String(text.clone()),
        yaml::Value::List(items) => Value::Array(items.iter().map(json_of).collect()),
        yaml::Value::Map(pairs) => {
            Value::Object(pairs.iter().map(|(k, v)| (k.clone(), json_of(v))).collect())
        }
    }
}

fn yaml_of(value: &Value) -> yaml::Value {
    match value {
        Value::Null => yaml::Value::Null,
        Value::Bool(b) => yaml::Value::Bool(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(n), _) => yaml::Value::Int(n),
            (None, Some(f)) => yaml::Value::Float(f),
            _ => yaml::Value::Str(n.to_string()),
        },
        Value::String(text) => yaml::Value::Str(text.clone()),
        Value::Array(items) => yaml::Value::List(items.iter().map(yaml_of).collect()),
        Value::Object(entries) => yaml::Value::Map(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), yaml_of(value)))
                .collect(),
        ),
    }
}
