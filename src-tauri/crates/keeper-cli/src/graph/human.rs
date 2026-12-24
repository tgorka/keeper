//! The human rendering of a graph verb's answer: what `--json` prints, said
//! as sentences. Rendered from the very document `--json` prints, so the two
//! can never tell different stories.

use std::fmt::Write as _;

use keeper_graph::protocol::{generated, okf};
use keeper_graph::search::MOST;
use serde_json::{Map, Value};

/// A scalar as a person reads it: strings bare, `null` as `none`, and
/// [`shown`] either way.
pub(super) fn text(value: &Value) -> String {
    match value {
        Value::Null => "none".to_owned(),
        Value::String(s) => shown(s),
        other => shown(&other.to_string()),
    }
}

/// Text another party wrote (a proposer, a model, a path), made safe for the
/// reader's terminal (closing review K-M2): every control character (ESC
/// and so every CSI/OSC sequence, CR, LF, tab…) and every bidirectional
/// format character is written as its `\u{…}` escape, so the text can
/// neither move the cursor, erase or forge a line, nor reorder what is shown.
fn shown(s: &str) -> String {
    let unsafe_char = |c: char| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if !s.chars().any(unsafe_char) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if unsafe_char(c) {
            let _ = write!(out, "{}", c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

fn count(value: &Value) -> usize {
    value.as_array().map_or(0, Vec::len)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The sentence for `verb`'s `answer`.
pub fn sentence(verb: &str, answer: &Value) -> String {
    if answer["ok"] != true {
        return failure(answer);
    }
    match verb {
        "apply" | "annotate" | "propose" | "decide" | "acknowledge" | "reverse" => applied(answer),
        "enqueue" => format!(
            "Queued request {} ({}); nothing was sent.",
            text(&answer["request_id"]),
            text(&answer["state"])
        ),
        "discard" => format!(
            "Withdrew request {} ({}); it will never be sent.",
            text(&answer["request_id"]),
            text(&answer["state"])
        ),
        "pending" | "resume" => entries(verb, answer),
        "sync" => format!(
            "The projection is at graph seq {}: {} ({}).",
            text(&answer["graph_seq"]),
            if answer["built"] == true {
                "a new generation was built"
            } else {
                "nothing new to build"
            },
            text(&answer["completeness"])
        ),
        "query" => rows(answer),
        "cypher" => table(answer),
        "inspect" => inspected(answer),
        "history" | "unreviewed" => page(verb, answer),
        "proposals" => proposals(answer),
        "proposal" => revisions(answer),
        "outline" | "neighbours" => walk(answer),
        "search" => found(answer),
        "preview-reversal" => preview(&answer["preview"]),
        "status" => status(answer),
        _ => answer.to_string(),
    }
}

/// A refused or failed run: its stable code and what it said.
pub(crate) fn failure(answer: &Value) -> String {
    let mut out = format!(
        "Failed: {} ({}).",
        text(&answer["error"]),
        text(&answer["detail"])
    );
    if answer["preview"].is_object() {
        out.push('\n');
        out.push_str(&preview(&answer["preview"]));
    }
    out
}

/// A command's request and the server's outcome.
fn applied(answer: &Value) -> String {
    let o = &answer["outcome"];
    let what = match o["outcome"].as_str().unwrap_or_default() {
        "accepted" => format!(
            "accepted as event {} at graph seq {}",
            text(&o["event_id"]),
            text(&o["graph_seq"])
        ),
        "proposed" => "proposed: it waits for its reviewers".to_owned(),
        "conflict" => "a conflict: nothing was written".to_owned(),
        "rejected" => format!("rejected: {}", text(&o["reason"])),
        "pending_visibility" => format!(
            "accepted at commit {}, not yet visible here",
            text(&o["commit_seq"])
        ),
        "pending" if o["cause"].is_string() => format!("pending: {}", text(&o["cause"])),
        _ => format!(
            "pending: {}",
            text(
                &o.get("error")
                    .or_else(|| o.get("state"))
                    .cloned()
                    .unwrap_or_default()
            )
        ),
    };
    let mut out = format!(
        "Request {} ({}): {}.",
        text(&answer["request_id"]),
        text(&answer["descriptor"]),
        what
    );
    match &answer["fenced"] {
        Value::Bool(true) => out.push_str(" The domain is now fenced."),
        Value::Bool(false) => out.push_str(" The domain could not be fenced."),
        _ => {}
    }
    out
}

/// The queue's entries (`pending`) or what `resume` did with each.
fn entries(verb: &str, answer: &Value) -> String {
    let list = answer["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut out = if verb == "pending" {
        format!("{} in the queue.", plural(list.len(), "entry", "entries"))
    } else {
        format!("Resumed {}.", plural(list.len(), "entry", "entries"))
    };
    for e in list {
        out.push_str(&format!(
            "\n  {} {}",
            text(&e["request_id"]),
            text(&e["state"])
        ));
        for key in ["attempts", "cause", "age_ms", "error"] {
            if let Some(value) = e.get(key).filter(|v| !v.is_null()) {
                out.push_str(&format!(" {}={}", key, text(value)));
            }
        }
    }
    out
}

fn footer(answer: &Value) -> String {
    format!(
        "at graph seq {} ({}, projection {}, engine {})",
        text(&answer["graph_seq"]),
        text(&answer["completeness"]),
        text(&answer["projection_version"]),
        text(&answer["engine"])
    )
}

fn rows(answer: &Value) -> String {
    let n = count(&answer["rows"]);
    let mut out = format!("{} {}.", plural(n, "row", "rows"), footer(answer));
    for row in answer["rows"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        out.push_str(&format!("\n  {}", shown(&row.to_string())));
    }
    out
}

/// `graph.cypher`'s table (JS/AD-4), its columns side by side, or what is
/// wrong with the query and where, in characters as an editor counts them.
fn table(answer: &Value) -> String {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    if let Some(problem) = answer["problem"].as_object() {
        let mut out = format!(
            "{} (characters {} to {})",
            text(&problem["message"]),
            text(&problem["start"]),
            text(&problem["end"])
        );
        if let Some(replacement) = problem["replacement"].as_str() {
            let _ = write!(out, "\nWrite {} there.", shown(replacement));
        }
        return out;
    }
    let columns: Vec<String> = list(&answer["columns"]).iter().map(text).collect();
    if columns.is_empty() {
        return "The query can run.".to_owned();
    }
    let rows: Vec<Vec<String>> = list(&answer["rows"])
        .iter()
        .map(|row| list(row).iter().map(|cell| text(&cell["text"])).collect())
        .collect();
    // A cell wider than this stands out of its column, and the others stay
    // where they are.
    const WIDEST: usize = 60;
    let widths: Vec<usize> = (0..columns.len())
        .map(|at| {
            let cells = rows
                .iter()
                .filter_map(|row| row.get(at))
                .chain(columns.get(at));
            let wide = cells.map(|cell| cell.chars().count()).max();
            wide.unwrap_or(0).min(WIDEST)
        })
        .collect();
    let line = |cells: &[String]| {
        let cells = cells.iter().zip(&widths);
        let padded: Vec<String> = cells
            .map(|(cell, width)| {
                let short = width.saturating_sub(cell.chars().count());
                format!("{cell}{}", " ".repeat(short))
            })
            .collect();
        padded.join("  ").trim_end().to_owned()
    };
    let rule: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    let mut out = vec![line(&columns), line(&rule)];
    out.extend(rows.iter().map(|row| line(row)));
    out.push(format!(
        "{}{}.",
        plural(rows.len(), "row", "rows"),
        if answer["truncated"] == true {
            ", and there are more"
        } else {
            ""
        }
    ));
    if !answer["note"].is_null() {
        out.push(text(&answer["note"]));
    }
    out.join("\n")
}

/// A run of a hit's title or passage in one line, what matched in it as
/// `«water»`: a terminal's own marks would not outlive a pipe.
fn marked(parts: &Value) -> String {
    let parts = parts.as_array().map_or(&[][..], Vec::as_slice);
    let part = |part: &Value| match (text(&part["text"]), part["hit"] == true) {
        (words, true) => format!("«{words}»"),
        (words, false) => words,
    };
    parts.iter().map(part).collect()
}

/// Why a hit was found, strongest first, as the person says it.
fn why(hit: &Value) -> String {
    let reasons = hit["reasons"].as_array().map_or(&[][..], Vec::as_slice);
    let reasons: Vec<String> = reasons.iter().map(text).collect();
    match reasons.is_empty() {
        true => String::new(),
        false => format!("  by {}", reasons.join(", ")),
    }
}

/// `graph.search`'s hits (JS/AD-1), best first: what each is, where and why
/// it was found, the passage that matched with its words marked (E05-REQ-06),
/// then how many there are and how far the index is.
fn found(answer: &Value) -> String {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for hit in list(&answer["hits"]) {
        let file = &hit["file"];
        let place = match file.is_null() {
            true => {
                let above = list(&hit["placed"]["path"]);
                let above: Vec<String> = above.iter().map(|node| text(&node["title"])).collect();
                above.join(" › ")
            }
            false => text(&file["folder"]),
        };
        let place = match place.as_str() {
            "" => String::new(),
            place => format!("  ({place})"),
        };
        out.push(format!("{}{place}{}", marked(&hit["title"]), why(&hit)));
        let passage = marked(&hit["passage"]);
        if !passage.is_empty() {
            out.push(format!("    {passage}"));
        }
    }
    let index = &answer["index"];
    // One more than are ever shown says that there are more, not how many.
    let mut end = match answer["count"].as_u64() {
        Some(count) if count > MOST as u64 => format!("More than {MOST} found."),
        _ => format!("{} found.", text(&answer["count"])),
    };
    if let Some(next) = answer["next"].as_str() {
        let _ = write!(end, " For more, add --after {}.", shown(next));
    }
    match index["words"].as_str() {
        Some("building") => {
            let _ = write!(
                end,
                " The index is still being built: {} of {} files are read.",
                text(&index["indexed"]),
                text(&index["total"])
            );
        }
        Some("absent") => end.push_str(
            " Names, descriptions and properties alone were searched: there is no index here.",
        ),
        // The words are all here; what they mean may not be.
        _ => match index["meaning"].as_str() {
            Some("absent") => {
                end.push_str(" Only the words were looked for: there is no meaning model here.")
            }
            // Of some files, or for this question: the model may be busy.
            Some("building") => end.push_str(
                " What they mean was not looked for everywhere: the index or its model is not ready.",
            ),
            _ => {}
        },
    }
    out.push(end);
    out.join("\n")
}

fn inspected(answer: &Value) -> String {
    match &answer["rows"] {
        Value::Null => format!("Not found {}.", footer(answer)),
        found => {
            let mut out = format!("Found {}:\n  {}", footer(answer), shown(&found.to_string()));
            if let Some(gen) = answer["generated"].as_object() {
                let fields = gen
                    .get("fields")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice);
                if !fields.is_empty() {
                    out.push_str("\n  generated: ");
                    for (i, field) in fields.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        out.push_str(&text(field));
                    }
                    if let Some(model) = gen.get("model").and_then(Value::as_str) {
                        let _ = write!(out, " (model {})", shown(model));
                    }
                    if let Some(rev) = gen
                        .get("source")
                        .and_then(|s| s.get("revision"))
                        .and_then(generated::revision_text)
                    {
                        let _ = write!(out, ", from revision {rev}");
                    } else if gen.get("source").is_some_and(|s| s["members"].is_string()) {
                        out.push_str(", from what its members say");
                    }
                    if gen.get("conversation").and_then(Value::as_bool) == Some(true) {
                        out.push_str(", from a conversation");
                    }
                    if gen.get("stale").and_then(Value::as_bool) == Some(true) {
                        out.push_str(", stale");
                    }
                } else if let Some(in_use) = gen.get("in_use").and_then(Value::as_bool) {
                    // The mark is the owner's generated summary now; the origin
                    // alone (edited by a person since, or named another way) is
                    // said apart and never as "generated".
                    let summary = gen.get("summary").and_then(Value::as_bool) == Some(true);
                    out.push_str(match (summary, in_use) {
                        (true, _) => "\n  generated",
                        (false, true) => "\n  model-written, not the approved summary",
                        (false, false) => "\n  generated, not in use",
                    });
                    if gen.get("conversation").and_then(Value::as_bool) == Some(true) {
                        out.push_str(", from a conversation");
                    }
                }
            }
            out
        }
    }
}

/// One page of history or of the unreviewed feed.
fn page(verb: &str, answer: &Value) -> String {
    let page = &answer["page"];
    let events = page["events"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut out = format!(
        "{} {}, scanned through graph seq {}.",
        plural(events.len(), "event", "events"),
        if verb == "history" {
            "of retained history"
        } else {
            "unreviewed"
        },
        text(&page["scanned_through"])
    );
    for e in events {
        let h = &e["event"];
        out.push_str(&format!(
            "\n  {} {} {} by {} ({} ops, delta {})",
            text(&h["graph_seq"]),
            text(&h["id"]),
            text(&h["descriptor"]),
            text(&h["actor_id"]),
            text(&h["op_count"]),
            text(&h["delta_digest"])
        ));
    }
    out
}

fn proposer_label(answer: &Value, actor: &Value) -> String {
    if let Some(id) = actor.as_str() {
        if let Some(name) = answer["actors"]
            .get(id)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return shown(name);
        }
    }
    text(actor)
}

fn proposals(answer: &Value) -> String {
    let page = &answer["page"];
    let list = page["proposals"].as_array().map_or(&[][..], Vec::as_slice);
    if list.is_empty() {
        return String::from("No proposals are waiting for you.");
    }
    let mut out = format!(
        "{} waiting for you:",
        plural(list.len(), "proposal", "proposals")
    );
    for item in list {
        let ops = item["op_count"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        let _ = write!(
            out,
            "\n  {}: {} from {}",
            text(&item["id"]),
            plural(ops, "operation", "operations"),
            proposer_label(answer, &item["proposer_actor"]),
        );
    }
    if let Some(next) = page["next"].as_str() {
        let _ = write!(out, "\nMore: --after {}", shown(next));
    }
    out
}

fn op_entity(op: &Value) -> String {
    for key in ["id", "node_id", "target_id"] {
        if let Some(id) = op[key].as_str() {
            return shown(id);
        }
    }
    text(&op["id"])
}

fn update_node_properties(op: &Value) -> Option<&Map<String, Value>> {
    op.get("set_properties").and_then(Value::as_object)
}

fn revisions(answer: &Value) -> String {
    let list = answer["revisions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut out = format!("{}.", plural(list.len(), "revision", "revisions"));
    for r in list {
        let _ = write!(
            out,
            "\n  {} revision {} {} by {}, digest {}",
            text(&r["proposal_id"]),
            text(&r["revision"]),
            text(&r["status"]),
            proposer_label(answer, &r["proposer_actor"]),
            text(&r["digest"]),
        );
        for op in r["change"]["ops"].as_array().map_or(&[][..], Vec::as_slice) {
            let kind = text(&op["op"]);
            let _ = write!(out, "\n    {kind} {}", op_entity(op));
            match kind.as_str() {
                "update_node" => {
                    if let Some(set) = op["set"].as_object() {
                        for (field, val) in set {
                            match (field.as_str(), val.as_str()) {
                                ("title" | "description", Some(s)) => {
                                    let _ = write!(out, "\n      {}: {}", shown(field), shown(s));
                                }
                                _ => {
                                    let _ = write!(
                                        out,
                                        "\n      {}: {}",
                                        shown(field),
                                        shown(&val.to_string())
                                    );
                                }
                            }
                        }
                    }
                    if let Some(props) = update_node_properties(op) {
                        let is_describe =
                            props.get(generated::GENERATOR_NAME).and_then(Value::as_str)
                                == Some(generated::GENERATOR);
                        if is_describe {
                            let model = props
                                .get(generated::MODEL_NAME)
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("an unknown model");
                            let source =
                                props.get(generated::SOURCE_NAME).and_then(Value::as_object);
                            let entry_id = source
                                .and_then(|s| s.get("entry_id"))
                                .and_then(Value::as_str);
                            let path = entry_id
                                .map_or("none", |id| answer["sources"][id].as_str().unwrap_or(id));
                            let folder = source.is_some_and(|s| s.contains_key("members"));
                            let _ = write!(
                                out,
                                "\n      generated by {} from {}{}",
                                shown(model),
                                if folder {
                                    "what the members say of "
                                } else {
                                    ""
                                },
                                shown(path),
                            );
                            if let Some(rev) = source
                                .and_then(|s| s.get("revision"))
                                .and_then(generated::revision_text)
                            {
                                let _ = write!(out, " at revision {rev}");
                            }
                            if props
                                .get(okf::SOURCE_KIND)
                                .is_some_and(okf::admits_source_kind)
                            {
                                out.push_str(", from a conversation");
                            }
                        }
                    }
                }
                "create_content" | "update_content" => {
                    if let Some(inline) = op["body"]["inline_text"].as_str() {
                        let _ = write!(out, "\n      text: {}", shown(inline));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn preview(p: &Value) -> String {
    let mut out = format!(
        "Reversing event {}: {}",
        text(&p["target_event_id"]),
        text(&p["outcome"])
    );
    if !p["reason"].is_null() {
        out.push_str(&format!(" ({})", text(&p["reason"])));
    }
    out.push_str(&format!(
        "; {} expected.",
        plural(count(&p["expected"]), "revision", "revisions")
    ));
    out
}

fn status(answer: &Value) -> String {
    let checkpoint = &answer["checkpoint"];
    let queue = answer["queue"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(state, n)| format!("{state} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "empty".to_owned());
    format!(
        "Replica head {}; checkpoint {} at {}.\nRuntime: {}.\nFence: {}.\nQueue: {}.",
        text(&answer["head"]),
        text(&checkpoint["scope"]),
        text(&checkpoint["cursor"]),
        text(&answer["runtime"]),
        text(&answer["fence"]),
        queue
    )
}

fn walk(answer: &Value) -> String {
    let page = &answer["page"];
    if page["no_root"].as_bool() == Some(true) {
        return String::from("The domain has no root collection.");
    }

    let rows = page["rows"].as_array().map_or(&[][..], Vec::as_slice);
    let mut out = format!("{}.", plural(rows.len(), "row", "rows"));

    for row in rows {
        out.push('\n');
        let depth = row["depth"].as_u64().unwrap_or(1).max(1);
        for _ in 0..depth {
            out.push_str("  ");
        }

        let node = &row["node"];
        let _ = write!(out, "{} ({})", text(&node["title"]), text(&node["kind"]));

        let edge = &row["edge"];
        if let Some(edge_type) = edge["type"].as_str().filter(|&t| t != "contains") {
            let _ = write!(
                out,
                " via {} {}",
                shown(edge_type),
                text(&edge["direction"])
            );
        }

        let tags = node["tags"].as_array().map_or(&[][..], Vec::as_slice);
        if !tags.is_empty() {
            out.push_str(" [");
            for (i, tag) in tags.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&text(tag));
            }
            if node["more"].as_bool() == Some(true) {
                out.push_str(", …");
            }
            out.push(']');
        }

        if let Some(withheld) = node["withheld"].as_str() {
            let _ = write!(out, " — {}", shown(withheld));
        } else if node["lifecycle"].as_str() == Some("deleted") {
            out.push_str(" — deleted");
        } else if let (Some(drive), Some(path)) = (node["drive"].as_str(), node["path"].as_str()) {
            let _ = write!(out, " — {}:{}", shown(drive), shown(path));
        } else if node["locator"].is_object() {
            let _ = write!(
                out,
                " — {}:{}",
                text(&node["locator"]["kind"]),
                text(&node["locator"]["locator"]),
            );
        }

        if row["repeat"].as_bool() == Some(true) {
            out.push_str(" (repeat)");
        }
        if let Some(gen) = node["generated"].as_object() {
            let fields = gen
                .get("fields")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            if !fields.is_empty() {
                out.push_str(" [generated: ");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&text(field));
                }
                if gen.get("conversation").and_then(Value::as_bool) == Some(true) {
                    out.push_str("; from a conversation");
                }
                if gen.get("stale").and_then(Value::as_bool) == Some(true) {
                    out.push_str("; stale");
                }
                out.push(']');
            }
        }
    }

    if let Some(after) = page["after"].as_str() {
        let _ = write!(out, "\nMore: --after {}", shown(after));
    }

    out
}

#[cfg(test)]
mod walk_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_root() {
        let answer = json!({
            "ok": true,
            "page": {
                "rows": [],
                "after": null,
                "no_root": true
            }
        });
        assert_eq!(walk(&answer), "The domain has no root collection.");
    }

    #[test]
    fn outline_rows() {
        let answer = json!({
            "ok": true,
            "page": {
                "rows": [
                    {
                        "depth": 1,
                        "edge": {
                            "id": "01J00000000000000000000001",
                            "type": "contains",
                            "direction": "out",
                            "order_key": null
                        },
                        "node": {
                            "id": "01J00000000000000000000010",
                            "kind": "Collection",
                            "title": "Projects",
                            "description": "",
                            "cut": false,
                            "tags": ["a", "b"],
                            "more": true,
                            "okf:importance": 0,
                            "has_members": true
                        },
                        "repeat": false
                    },
                    {
                        "depth": 2,
                        "edge": {
                            "id": "01J00000000000000000000002",
                            "type": "contains",
                            "direction": "out",
                            "order_key": null
                        },
                        "node": {
                            "id": "01J00000000000000000000011",
                            "kind": "Resource",
                            "title": "Note A",
                            "description": "",
                            "cut": false,
                            "tags": [],
                            "more": false,
                            "okf:importance": 0,
                            "entry": "01J00000000000000000000020",
                            "lifecycle": "live",
                            "drive": "tgdrive",
                            "path": "notes/a.md",
                            "withheld": null
                        },
                        "repeat": false
                    }
                ],
                "after": null,
                "no_root": false
            }
        });
        let expected = concat!(
            "2 rows.\n",
            "  Projects (Collection) [a, b, …]\n",
            "    Note A (Resource) — tgdrive:notes/a.md",
        );
        assert_eq!(walk(&answer), expected);
    }

    #[test]
    fn neighbours_rows() {
        let answer = json!({
            "ok": true,
            "page": {
                "rows": [
                    {
                        "edge": {
                            "id": "01J00000000000000000000003",
                            "type": "contains",
                            "direction": "out"
                        },
                        "node": {
                            "id": "01J00000000000000000000012",
                            "kind": "Resource",
                            "title": "Old Spec",
                            "description": "",
                            "cut": false,
                            "tags": [],
                            "more": false,
                            "okf:importance": 0,
                            "lifecycle": "deleted",
                            "withheld": null
                        },
                        "repeat": false
                    },
                    {
                        "edge": {
                            "id": "01J00000000000000000000004",
                            "type": "contains",
                            "direction": "out"
                        },
                        "node": {
                            "id": "01J00000000000000000000013",
                            "kind": "Resource",
                            "title": "External",
                            "description": "",
                            "cut": false,
                            "tags": [],
                            "more": false,
                            "okf:importance": 0,
                            "withheld": "outside content"
                        },
                        "repeat": false
                    },
                    {
                        "edge": {
                            "id": "01J00000000000000000000005",
                            "type": "okf:related_to",
                            "direction": "out"
                        },
                        "node": {
                            "id": "01J00000000000000000000014",
                            "kind": "Concept",
                            "title": "Graph",
                            "description": "",
                            "cut": false,
                            "tags": [],
                            "more": false,
                            "okf:importance": 0
                        },
                        "repeat": true
                    }
                ],
                "after": "w1.x",
                "no_root": false
            }
        });
        let expected = concat!(
            "3 rows.\n",
            "  Old Spec (Resource) — deleted\n",
            "  External (Resource) — outside content\n",
            "  Graph (Concept) via okf:related_to out (repeat)\n",
            "More: --after w1.x",
        );
        assert_eq!(walk(&answer), expected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proposals_lists_each_waiting_revision() {
        let empty = json!({
            "ok": true,
            "page": {
                "proposals": [],
                "next": null
            }
        });
        assert_eq!(
            sentence("proposals", &empty),
            "No proposals are waiting for you."
        );

        let page = json!({
            "ok": true,
            "page": {
                "proposals": [
                    {
                        "id": "p1/1",
                        "proposal_id": "p1",
                        "revision": "1",
                        "digest": "d1",
                        "reviewers": ["reviewer"],
                        "expires_at_ms": null,
                        "proposer_actor": "agent:describe",
                        "created_at_ms": 1000,
                        "op_count": 1
                    },
                    {
                        "id": "p2/3",
                        "proposal_id": "p2",
                        "revision": "3",
                        "digest": "d2",
                        "reviewers": ["reviewer"],
                        "expires_at_ms": 9000,
                        "proposer_actor": "agent:other",
                        "created_at_ms": 2000,
                        "op_count": 2
                    }
                ],
                "next": "p2/3"
            }
        });
        let expected = concat!(
            "2 proposals waiting for you:\n",
            "  p1/1: 1 operation from agent:describe\n",
            "  p2/3: 2 operations from agent:other\n",
            "More: --after p2/3",
        );
        assert_eq!(sentence("proposals", &page), expected);

        let with_directory = json!({
            "ok": true,
            "actors": {
                "proposer-alpha": "Inbox Triage Proposer"
            },
            "page": {
                "proposals": [
                    {
                        "id": "p3/1",
                        "proposal_id": "p3",
                        "revision": "1",
                        "digest": "d3",
                        "reviewers": ["reviewer"],
                        "expires_at_ms": null,
                        "proposer_actor": "proposer-alpha",
                        "created_at_ms": 3000,
                        "op_count": 2
                    }
                ],
                "next": null
            }
        });
        assert_eq!(
            sentence("proposals", &with_directory),
            "1 proposal waiting for you:\n  p3/1: 2 operations from Inbox Triage Proposer"
        );
    }

    #[test]
    fn proposal_prints_operation_text_and_the_generated_source() {
        let answer = json!({
            "ok": true,
            "sources": {
                "01E00000000000000000000001": "tgdrive/notes/spec.md"
            },
            "revisions": [
                {
                    "proposal_id": "p1",
                    "revision": "1",
                    "status": "pending",
                    "proposer_actor": "agent:describe",
                    "digest": "abc",
                    "change": {
                        "ops": [
                            {
                                "op": "create_content",
                                "id": "01C00000000000000000000001",
                                "owner_node_id": "01N00000000000000000000001",
                                "body": {"inline_text": "A generated summary."}
                            },
                            {
                                "op": "update_node",
                                "id": "01N00000000000000000000001",
                                "set": {
                                    "title": "Spec Title",
                                    "description": "Short description."
                                },
                                "set_properties": {
                                    "okf:generator": "okf.describe",
                                    "okf:model": "claude-sonnet",
                                    "okf:source_content_id": {
                                        "entry_id": "01E00000000000000000000001",
                                        "revision": "7"
                                    }
                                }
                            }
                        ]
                    }
                },
                {
                    "proposal_id": "p1",
                    "revision": "2",
                    "status": "pending",
                    "proposer_actor": "agent:describe",
                    "digest": "def",
                    "change": {
                        "ops": [
                            {
                                "op": "update_content",
                                "id": "01C00000000000000000000001",
                                "body": {"inline_text": "Updated summary."}
                            },
                            {
                                "op": "update_node",
                                "id": "01N00000000000000000000001",
                                "set": {
                                    "description": "Revised description."
                                },
                                "set_properties": {
                                    "okf:generator": "okf.describe",
                                    "okf:source_content_id": {
                                        "entry_id": "01E00000000000000000000002",
                                        "revision": "9"
                                    },
                                    "keeper:source_kind": "conversation"
                                }
                            }
                        ]
                    }
                }
            ]
        });
        let rendered = sentence("proposal", &answer);
        assert!(rendered.contains("    create_content 01C00000000000000000000001\n"));
        assert!(rendered.contains("      text: A generated summary.\n"));
        assert!(rendered.contains("    update_node 01N00000000000000000000001\n"));
        assert!(rendered.contains("      title: Spec Title\n"));
        assert!(rendered.contains("      description: Short description.\n"));
        assert!(rendered.contains(
            "      generated by claude-sonnet from tgdrive/notes/spec.md at revision 7\n"
        ));
        assert_eq!(rendered.matches("from a conversation").count(), 1);
        assert!(rendered.contains("    update_content 01C00000000000000000000001\n"));
        assert!(rendered.contains("      text: Updated summary.\n"));
        assert!(rendered.contains(
            "      generated by an unknown model from 01E00000000000000000000002 at revision 9, from a conversation"
        ));
    }

    /// D-84: a folder's text was made from what its members say, at no
    /// revision; and a source of no known shape names none either.
    #[test]
    fn proposal_says_that_a_folder_is_described_from_its_members() {
        let folder = "01E00000000000000000000001";
        let answer = |source: Value| {
            json!({
                "ok": true,
                "sources": {folder: "notes/plans"},
                "revisions": [{
                    "proposal_id": "p1", "revision": "1", "status": "open",
                    "proposer_actor": "agent:describe", "digest": "abc",
                    "change": {"ops": [{
                        "op": "update_node", "id": "01N00000000000000000000001",
                        "set": {"description": "What is planned."},
                        "set_properties": {
                            "okf:generator": "okf.describe",
                            "okf:model": "test-model",
                            "okf:source_content_id": source
                        }
                    }]}
                }]
            })
        };
        let members = "ab".repeat(32);
        let told = sentence(
            "proposal",
            &answer(json!({"entry_id": folder, "members": members})),
        );
        assert!(
            told.ends_with(
                "\n      generated by test-model from what the members say of notes/plans"
            ),
            "{told}"
        );
        let told = sentence("proposal", &answer(json!({"entry_id": folder})));
        assert!(
            told.ends_with("\n      generated by test-model from notes/plans"),
            "{told}"
        );
    }

    #[test]
    fn inspect_says_that_a_folder_is_described_from_its_members() {
        let answer = json!({
            "ok": true,
            "graph_seq": 12,
            "completeness": "complete",
            "projection_version": 1,
            "engine": "sqlite",
            "rows": {"id": "01N1", "title": "Plans"},
            "generated": {
                "fields": ["description", "summary"],
                "stale": true,
                "source": {"entry_id": "01E1", "members": "ab".repeat(32)}
            }
        });
        let told = sentence("inspect", &answer);
        assert!(
            told.ends_with("\n  generated: description, summary, from what its members say, stale"),
            "{told}"
        );
    }

    /// Closing review K-M2: a proposer's text cannot drive the reviewer's
    /// terminal. ESC (CSI erase, cursor up, OSC title), CR, an embedded
    /// newline forging an operation line, and bidi overrides all print as
    /// escapes, and nothing a proposer wrote starts a line.
    #[test]
    fn proposal_text_cannot_drive_the_terminal() {
        let hostile =
            "ok\u{1b}[1A\u{1b}[2K\u{1b}]0;title\u{7}\r\n    delete_node 01N9\u{202e}gpj.exe";
        let answer = json!({
            "ok": true,
            "sources": {"01E00000000000000000000001": hostile},
            "revisions": [{
                "proposal_id": "p1",
                "revision": "1",
                "status": "open",
                "proposer_actor": hostile,
                "digest": "abc",
                "change": {"ops": [
                    {"op": "create_content", "id": "01C00000000000000000000001",
                     "owner_node_id": "01N00000000000000000000001",
                     "body": {"inline_text": hostile}},
                    {"op": "update_node", "id": "01N00000000000000000000001",
                     "expected_revision": "1",
                     "set": {"title": hostile, "description": hostile},
                     "set_properties": {
                        "okf:generator": "okf.describe",
                        "okf:model": hostile,
                        "okf:source_content_id": {
                            "entry_id": "01E00000000000000000000001", "revision": "7"
                        }
                     }}
                ]}
            }]
        });
        let rendered = sentence("proposal", &answer);
        for bad in ['\u{1b}', '\r', '\u{7}', '\u{202e}'] {
            assert!(!rendered.contains(bad), "{bad:?} reached the terminal");
        }
        assert!(!rendered.contains("\n    delete_node"));
        assert!(rendered.contains("ok\\u{1b}[1A\\u{1b}[2K"));
        assert!(rendered.contains("\\u{d}\\u{a}    delete_node 01N9\\u{202e}gpj.exe"));
        // The renderer's own lines stay: one per operation.
        assert!(rendered.contains("\n    create_content 01C00000000000000000000001\n"));
        assert!(rendered.contains("\n    update_node 01N00000000000000000000001\n"));
    }

    #[test]
    fn inspect_marks_a_generated_node_and_stale() {
        let answer = json!({
            "ok": true,
            "graph_seq": 12,
            "completeness": "complete",
            "projection_version": 1,
            "engine": "sqlite",
            "rows": {"id": "01N1", "title": "Spec"},
            "generated": {
                "fields": ["description", "summary"],
                "stale": true,
                "model": "claude-sonnet",
                "source": {"entry_id": "01E1", "revision": "4"},
                "summary_id": "01C1"
            }
        });
        let rendered = sentence("inspect", &answer);
        assert!(rendered.contains(
            "\n  generated: description, summary (model claude-sonnet), from revision 4, stale"
        ));
    }

    #[test]
    fn inspect_says_a_text_comes_from_a_conversation() {
        let answer = |conversation: bool| {
            json!({
                "ok": true,
                "graph_seq": 12,
                "completeness": "complete",
                "projection_version": 1,
                "engine": "sqlite",
                "rows": {"id": "01N1", "title": "Standup"},
                "generated": {
                    "fields": ["description"],
                    "stale": true,
                    "source": {"entry_id": "01E1", "revision": "4"},
                    "conversation": conversation
                }
            })
        };
        assert!(sentence("inspect", &answer(true))
            .ends_with("\n  generated: description, from revision 4, from a conversation, stale"));
        assert!(!sentence("inspect", &answer(false)).contains("conversation"));
    }

    #[test]
    fn inspect_marks_a_content_not_in_use() {
        let unused = json!({
            "ok": true,
            "graph_seq": 12,
            "completeness": "complete",
            "projection_version": 1,
            "engine": "sqlite",
            "rows": {"id": "01C1", "owner_node_id": "01N1"},
            "generated": {"in_use": false, "summary": false}
        });
        assert!(sentence("inspect", &unused).ends_with("\n  generated, not in use"));

        let content = |in_use: bool, summary: bool| {
            json!({
                "ok": true,
                "graph_seq": 12,
                "completeness": "complete",
                "projection_version": 1,
                "engine": "sqlite",
                "rows": {"id": "01C1", "owner_node_id": "01N1"},
                "generated": {"in_use": in_use, "summary": summary}
            })
        };
        let current = sentence("inspect", &content(true, true));
        assert!(current.ends_with("\n  generated"));
        assert!(!current.contains("not in use"));
        let mut spoken = content(true, true);
        spoken["generated"]["conversation"] = json!(true);
        assert!(sentence("inspect", &spoken).ends_with("\n  generated, from a conversation"));
        // K-M1: a summary a person edited since approval is in use and is
        // model-written, but never labelled "generated".
        let edited = sentence("inspect", &content(true, false));
        assert!(edited.ends_with("\n  model-written, not the approved summary"));
        assert!(!edited.contains("generated"));
    }

    #[test]
    fn walk_rows_print_the_mark() {
        let answer = json!({
            "ok": true,
            "page": {
                "rows": [
                    {
                        "depth": 1,
                        "edge": {"id": "e1", "type": "contains", "direction": "out"},
                        "node": {
                            "id": "n1",
                            "kind": "Resource",
                            "title": "Fresh",
                            "tags": [],
                            "generated": {"fields": ["description", "summary"], "stale": false}
                        },
                        "repeat": false
                    },
                    {
                        "depth": 1,
                        "edge": {"id": "e2", "type": "contains", "direction": "out"},
                        "node": {
                            "id": "n2",
                            "kind": "Resource",
                            "title": "Moved",
                            "tags": [],
                            "generated": {"fields": ["title"], "stale": true}
                        },
                        "repeat": false
                    },
                    {
                        "depth": 1,
                        "edge": {"id": "e3", "type": "contains", "direction": "out"},
                        "node": {
                            "id": "n3",
                            "kind": "Collection",
                            "title": "Standup",
                            "tags": [],
                            "generated": {
                                "fields": ["description"], "stale": true, "conversation": true
                            }
                        },
                        "repeat": false
                    }
                ],
                "after": null,
                "no_root": false
            }
        });
        let expected = concat!(
            "3 rows.\n",
            "  Fresh (Resource) [generated: description, summary]\n",
            "  Moved (Resource) [generated: title; stale]\n",
            "  Standup (Collection) [generated: description; from a conversation; stale]",
        );
        assert_eq!(sentence("outline", &answer), expected);
    }

    /// A search's hits: what each is, where, and what of it matched, with
    /// nothing that could drive the terminal; then how far the index is.
    #[test]
    fn search_prints_what_was_found_and_where() {
        let part = |text: &str, hit: bool| json!({"text": text, "hit": hit});
        let mut answer = json!({
            "ok": true, "count": 12, "next": "2",
            "index": {"words": "building", "meaning": "absent", "indexed": 3, "total": 40},
            "hits": [
                {"file": null, "placed": {"node": {"title": "Tide\u{1b}[2J table"},
                    "path": [{"title": "Harbour"}, {"title": "Notes"}]},
                 "title": [part("Tide", true), part("\u{1b}[2J table", false)],
                 "reasons": ["words", "name", "meaning"],
                 "passage": [part("when the ", false), part("wa\u{1b}ter", true), part(" turns", false)]},
                {"placed": null, "file": {"name": "umowa.txt", "folder": ""},
                 "title": [part("umowa.txt", false)],
                 "reasons": ["meaning"], "passage": []},
            ],
        });
        assert_eq!(
            sentence("search", &answer),
            "«Tide»\\u{1b}[2J table  (Harbour › Notes)  by words, name, meaning\n    \
             when the «wa\\u{1b}ter» turns\numowa.txt  by meaning\n\
             12 found. For more, add --after 2. \
             The index is still being built: 3 of 40 files are read."
        );
        answer["hits"] = json!([]);
        (answer["count"], answer["next"]) = (json!(0), Value::Null);
        answer["index"]["words"] = json!("ready");
        assert_eq!(
            sentence("search", &answer),
            "0 found. Only the words were looked for: there is no meaning model here."
        );
        answer["index"]["meaning"] = json!("ready");
        assert_eq!(sentence("search", &answer), "0 found.");
        answer["count"] = json!(1_000);
        assert_eq!(sentence("search", &answer), "1000 found.");
        answer["count"] = json!(1_001);
        assert_eq!(sentence("search", &answer), "More than 1000 found.");
        answer["index"]["meaning"] = json!("building");
        assert_eq!(
            sentence("search", &answer),
            "More than 1000 found. What they mean was not looked for everywhere: \
             the index or its model is not ready."
        );
    }

    /// A query's table: columns side by side, how many rows, and nothing
    /// that could drive the terminal; a mistake with its place and what to
    /// write there.
    #[test]
    fn cypher_prints_a_table_or_the_mistake() {
        let cell = |text: &str| json!({"kind": "text", "text": text, "value": text});
        let answer = json!({"ok": true, "columns": ["folder", "files"], "truncated": true, "problem": null,
            "rows": [[cell("Zażółć"), cell("3")], [cell("a\u{1b}[2J"), cell("")]]});
        assert_eq!(
            sentence("cypher", &answer),
            "folder      files\n----------  -----\nZażółć      3\na\\u{1b}[2J\n2 rows, and there are more."
        );
        // What the table cannot say stands under it.
        let mut answer = json!({"ok": true, "columns": ["n"], "truncated": false, "problem": null,
            "rows": [[cell("1")]], "note": "Still being built."});
        assert_eq!(
            sentence("cypher", &answer),
            "n\n-\n1\n1 row.\nStill being built."
        );
        answer["note"] = Value::Null;
        assert_eq!(sentence("cypher", &answer), "n\n-\n1\n1 row.");
        // A cell of any length: a list of a whole drive is one.
        let long = "x".repeat(70_000);
        let answer = json!({"ok": true, "columns": ["all", "n"], "truncated": false, "problem": null,
            "rows": [[cell(&long), cell("1")], [cell("y"), cell("2")]]});
        let printed = sentence("cypher", &answer);
        assert_eq!(printed.lines().nth(2), Some(format!("{long}  1").as_str()));
        assert_eq!(
            printed.lines().nth(3),
            Some(format!("y{}  2", " ".repeat(59)).as_str())
        );
        let answer = json!({"ok": true, "columns": [], "rows": [], "truncated": false, "problem":
            {"message": "No property is called `titel`.", "start": 18, "end": 23,
             "unfinished": false, "replacement": "title"}});
        assert_eq!(
            sentence("cypher", &answer),
            "No property is called `titel`. (characters 18 to 23)\nWrite title there."
        );
        let answer =
            json!({"ok": true, "columns": [], "rows": [], "truncated": false, "problem": null});
        assert_eq!(sentence("cypher", &answer), "The query can run.");
    }
}
