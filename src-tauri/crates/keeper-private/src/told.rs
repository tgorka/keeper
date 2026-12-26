//! Whether a value names something that is left out, and the value without it:
//! for what does not come from the replica's rows, the server's answers and what
//! an operation is asked and answers.

use std::collections::HashSet;

use keeper_graph_protocol::is_ulid;
use keeper_graph_protocol::private::{is_private, judge, Judged};
use serde_json::{Map, Value};

use crate::hidden::Hidden;
use crate::judged::Judgements;

/// Where a list goes on: an id there names nothing to a reader.
const PAGING: [&str; 5] = ["after", "before", "cursor", "next", "previous"];

/// Sentences keeper or an agent wrote, which name a file by its path in words.
const SENTENCES: [&str; 5] = ["detail", "error_sentence", "note", "sentence", "summary"];

/// The longest text looked at for an id inside of it: a locator, a link.
const LOCATOR: usize = 512;

/// The longest id.
const LONGEST_ID: usize = 128;

/// What in `text` may be an id: `text` itself, when it is one word, and every ULID
/// in it.
pub(crate) fn ids(text: &str) -> Vec<&str> {
    if text.is_empty() || text.len() > LOCATOR || text.contains(char::is_whitespace) {
        return Vec::new();
    }
    let whole = (text.len() <= LONGEST_ID).then_some(text);
    let parts = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| part.len() < text.len() && is_ulid(part));
    whole.into_iter().chain(parts).collect()
}

/// Every id anywhere in `value`.
pub(crate) fn all_ids(value: &Value, found: &mut HashSet<String>) {
    match value {
        Value::String(text) => found.extend(ids(text).into_iter().map(str::to_owned)),
        Value::Array(all) => all.iter().for_each(|value| all_ids(value, found)),
        Value::Object(fields) => fields.values().for_each(|value| all_ids(value, found)),
        _ => {}
    }
}

/// Whether a text of a proposal or of the server's own answer has the mark.
fn has_the_mark(text: &str) -> bool {
    let properties = text.starts_with("---\n") || text.starts_with("---\r\n");
    if properties {
        return judge(text) != Judged::Open;
    }
    text.as_bytes()
        .windows(8)
        .any(|part| part.eq_ignore_ascii_case(b"#private"))
        && judge(text) != Judged::Open
}

/// Looks at values with what is left out of one domain.
pub(crate) struct Sight<'a> {
    pub(crate) hidden: &'a Hidden,
    pub(crate) judged: &'a Judgements,
    /// Relations and texts of the map that belong to what is left out.
    pub(crate) also: HashSet<String>,
    /// The value was made elsewhere: whatever it names that is not known here
    /// is left out as well, and its texts are judged.
    pub(crate) from_elsewhere: bool,
}

impl Sight<'_> {
    fn is_out(&self, id: &str) -> bool {
        self.hidden.nodes.contains(id) || self.hidden.entries.contains(id) || self.also.contains(id)
    }

    /// Whether a text under `key` names something left out.
    fn text(&self, key: &str, text: &str) -> bool {
        if PAGING.contains(&key) {
            return false;
        }
        ids(text).into_iter().any(|id| self.is_out(id))
            || self.hidden.contents.contains(text)
            || (SENTENCES.contains(&key) && self.hidden.path_in(text))
            || (self.from_elsewhere && has_the_mark(text))
    }

    /// Whether the fields of one object say something of what is left out,
    /// without its own lists and objects.
    fn object(&self, fields: &Map<String, Value>) -> bool {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        for (key, value) in fields {
            match value {
                Value::String(text) if self.text(key, text) => return true,
                Value::Array(tags) if key == "tags" || key == "tag" => {
                    let mut tags = tags.iter().filter_map(Value::as_str);
                    if tags.any(is_private) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        if let Some(path) = of("path") {
            if self.hidden.at_path(of("drive"), path).is_some() {
                return true;
            }
        }
        if self.from_elsewhere {
            let unheard = |key: &str| {
                of(key).is_some_and(|id| is_ulid(id) && !self.hidden.known.contains(id))
            };
            let image = fields.contains_key("title") && fields.contains_key("lifecycle");
            let operation = of("entity_type") == Some("node") && unheard("entity_id");
            if unheard("node_id") || unheard("entry_id") || operation || (image && unheard("id")) {
                return true;
            }
            return self.unread_version(fields);
        }
        false
    }

    /// Whether the object is of a version nobody has judged, of a file that can
    /// hold a tag.
    fn unread_version(&self, fields: &Map<String, Value>) -> bool {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        let entry = of("entry_id")
            .or_else(|| of("entity_id"))
            .or_else(|| of("id"));
        let holds_none = entry.is_some_and(|entry| {
            self.hidden.known.contains(entry) && !self.hidden.readable.contains(entry)
        });
        if holds_none {
            return false;
        }
        ["content_id", "before_content_id", "after_content_id"]
            .into_iter()
            .filter_map(of)
            .any(|content| self.judged.open(content) != Some(true))
    }

    /// Whether anything in `value` says something of what is left out.
    pub(crate) fn tells(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.text("", text),
            Value::Array(all) => all.iter().any(|value| self.tells(value)),
            Value::Object(fields) => {
                self.object(fields)
                    || fields.iter().any(|(key, value)| match value {
                        Value::String(_) => false,
                        value => !PAGING.contains(&key.as_str()) && self.tells(value),
                    })
            }
            _ => false,
        }
    }

    /// `value` without the members of its lists that say something of what is
    /// left out; `None` when it is itself about that.
    pub(crate) fn without(&self, value: Value) -> Option<Value> {
        match value {
            Value::String(text) if self.text("", &text) => None,
            Value::Array(all) => Some(Value::Array(
                all.into_iter()
                    .filter_map(|value| self.without(value))
                    .collect(),
            )),
            Value::Object(fields) => {
                if self.object(&fields) {
                    return None;
                }
                self.fields(fields).map(Value::Object)
            }
            other => Some(other),
        }
    }

    fn fields(&self, fields: Map<String, Value>) -> Option<Map<String, Value>> {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        // Generated content owned by a veiled folder (whose members include
        // something private) is left out as a whole.
        if of("owner_node_id").is_some_and(|id| self.hidden.veiled.contains(id))
            && fields.get("generated_by").is_some_and(|v| !v.is_null())
        {
            return None;
        }
        let veiled = of("id")
            .or_else(|| of("node_id"))
            .is_some_and(|id| self.hidden.veiled.contains(id));
        let inspect_veiled = fields
            .get("rows")
            .and_then(|rows| rows.get("image"))
            .and_then(|image| image.get("id"))
            .and_then(Value::as_str)
            .is_some_and(|id| self.hidden.veiled.contains(id));
        let mut kept = Map::new();
        // An event is there for its operations, and says how many it has.
        let mut operations = None;
        for (key, value) in fields {
            if PAGING.contains(&key.as_str()) {
                kept.insert(key, value);
                continue;
            }
            if inspect_veiled && key == "generated" {
                kept.insert(key, Value::Null);
                continue;
            }
            if veiled {
                if matches!(key.as_str(), "description" | "summary" | "generated_title") {
                    kept.insert(key, Value::Null);
                    continue;
                }
                if key == "properties" {
                    let stripped = strip_generated_properties(value);
                    kept.insert(key, self.without(stripped)?);
                    continue;
                }
            }
            let had = value.as_array().map(Vec::len);
            let value = self.without(value)?;
            if let (true, Some(had), Some(now)) = (
                key == "ops" || key == "operations",
                had,
                value.as_array().map(Vec::len),
            ) {
                if had > 0 && now == 0 {
                    return None;
                }
                operations = (now < had).then_some(now);
            }
            kept.insert(key, value);
        }
        if let (Some(count), true) = (operations, kept.contains_key("op_count")) {
            kept.insert("op_count".to_owned(), Value::from(count));
        }
        Some(kept)
    }
}

/// Remove model-generated folder summary/title keys from a veiled node's
/// `properties` (whether already parsed as an object or still a JSON string).
fn strip_generated_properties(value: Value) -> Value {
    match value {
        Value::Object(mut map) => {
            map.remove("okf:summary");
            map.remove("okf:generated_title");
            Value::Object(map)
        }
        Value::String(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(mut map)) => {
                map.remove("okf:summary");
                map.remove("okf:generated_title");
                serde_json::to_string(&Value::Object(map)).map_or(Value::String(raw), Value::String)
            }
            _ => Value::String(raw),
        },
        other => other,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    const LEFT: &str = "01J0000000000000000000000A";
    const OPEN: &str = "01J0000000000000000000000B";
    const NEW: &str = "01J0000000000000000000000C";

    fn look(from_elsewhere: bool, check: impl FnOnce(&Sight<'_>)) {
        let hidden = Hidden {
            nodes: HashSet::from([LEFT.to_owned()]),
            known: HashSet::from([LEFT.to_owned(), OPEN.to_owned()]),
            ..Hidden::default()
        };
        check(&Sight {
            hidden: &hidden,
            judged: &Judgements::at(None),
            also: HashSet::new(),
            from_elsewhere,
        });
    }

    #[test]
    fn an_id_is_found_in_a_link_and_not_in_a_sentence() {
        assert_eq!(ids(LEFT), [LEFT]);
        let has = |text: &str| ids(text).contains(&LEFT);
        assert!(has(&format!("keeper://d/mine/node/{LEFT}")));
        assert!(has(&format!("files:mine/{LEFT}")));
        assert!(!has(&format!("see {LEFT}")) && !has(&format!("X{LEFT}")));
    }

    #[test]
    fn a_list_loses_what_names_it_and_an_answer_about_it_is_none() {
        look(false, |sight| {
            let page = json!({"rows": [{"id": LEFT, "title": "a"}, {"id": OPEN}], "next": LEFT});
            assert_eq!(
                sight.without(page),
                Some(json!({"rows": [{"id": OPEN}], "next": LEFT}))
            );
            assert_eq!(sight.without(json!({"node": {"id": LEFT}})), None);
            assert_eq!(
                sight.without(json!([{"tags": ["work", "Private/a"]}, {"tags": ["work"]}])),
                Some(json!([{"tags": ["work"]}]))
            );
            assert_eq!(sight.without(json!({"id": NEW})), Some(json!({"id": NEW})));
        });
    }

    #[test]
    fn an_event_keeps_the_operations_that_are_shown_and_counts_them() {
        look(true, |sight| {
            let event = |ids: &[&str]| {
                let ops: Vec<Value> = ids
                    .iter()
                    .map(|id| json!({"entity_type": "node", "entity_id": id}))
                    .collect();
                json!({"op_count": ops.len(), "ops": ops})
            };
            assert_eq!(
                sight.without(json!([event(&[LEFT]), event(&[LEFT, OPEN]), event(&[NEW])])),
                Some(json!([event(&[OPEN])]))
            );
        });
    }

    #[test]
    fn a_sentence_that_names_a_place_is_as_private_as_the_place() {
        let hidden = Hidden {
            paths: [(
                "notes".to_owned(),
                [
                    ("folder/plan.md".to_owned(), LEFT.to_owned()),
                    ("folder".to_owned(), NEW.to_owned()),
                ]
                .into(),
            )]
            .into(),
            ..Hidden::default()
        };
        let sight = Sight {
            hidden: &hidden,
            judged: &Judgements::at(None),
            also: HashSet::new(),
            from_elsewhere: false,
        };
        let approvals = json!({"approvals": [
            {"id": "1", "summary": "Write Folder/plan.md in notes"},
            {"id": "2", "summary": "Write other/plan.md in notes"},
            {"id": "3", "scope": {"drive": "Notes", "path": "folder/new.md"}},
            {"id": "4", "scope": {"drive": "Notes", "path": "other/new.md"}},
        ]});
        let told = sight.without(approvals).expect("the list itself");
        let kept: Vec<&str> = told["approvals"]
            .as_array()
            .expect("a list")
            .iter()
            .filter_map(|one| one["id"].as_str())
            .collect();
        assert_eq!(kept, ["2", "4"]);
    }

    #[test]
    fn what_comes_from_elsewhere_is_judged_and_known_here() {
        look(true, |sight| {
            assert!(sight.tells(&json!({"node_id": NEW})));
            assert!(sight.tells(&json!({"description": "Words. #private"})));
            assert!(sight.tells(&json!({"text": "---\ntags: [a\n"})));
            assert!(!sight.tells(&json!({"description": "Words. #privateer"})));
            assert!(!sight.tells(&json!({"node_id": OPEN})));
        });
    }

    #[test]
    fn a_veiled_folder_loses_its_generated_description_and_properties() {
        let hidden = Hidden {
            veiled: HashSet::from([OPEN.to_owned()]),
            known: HashSet::from([OPEN.to_owned()]),
            ..Hidden::default()
        };
        let sight = Sight {
            hidden: &hidden,
            judged: &Judgements::at(None),
            also: HashSet::new(),
            from_elsewhere: false,
        };
        let inspect = json!({
            "rows": {
                "image": {
                    "id": OPEN,
                    "title": "Folder",
                    "description": "Derived from private descendant",
                    "properties": {
                        "okf:summary": "Secret summary",
                        "okf:generated_title": "Secret title",
                        "okf:directory": "files:mine/01J0000000000000000000000D"
                    }
                },
                "tags": []
            }
        });
        let filtered = sight.without(inspect).expect("veiled node stays");
        assert_eq!(filtered["rows"]["image"]["description"], Value::Null);
        assert_eq!(filtered["rows"]["image"]["title"], "Folder");
        assert!(filtered["rows"]["image"]["properties"]
            .get("okf:summary")
            .is_none());
        assert!(filtered["rows"]["image"]["properties"]
            .get("okf:generated_title")
            .is_none());
        assert_eq!(
            filtered["rows"]["image"]["properties"]["okf:directory"],
            "files:mine/01J0000000000000000000000D"
        );
        // Generated content row owned by a veiled folder is omitted.
        let content = json!({
            "rows": [
                {"id": "c1", "owner_node_id": OPEN, "generated_by": "model", "body": "secret"},
                {"id": "c2", "owner_node_id": OPEN, "generated_by": null, "body": "authored"}
            ]
        });
        let filtered_content = sight.without(content).expect("list stays");
        assert_eq!(filtered_content["rows"].as_array().expect("rows").len(), 1);
        assert_eq!(filtered_content["rows"][0]["id"], "c2");
    }
}
