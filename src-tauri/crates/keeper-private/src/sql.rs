//! A statement over a domain's rows without what is left out of them.
//!
//! In front of the statement stands, for each table it names, a table of the same
//! name that lacks those rows. A name of a `WITH` clause is looked up before one
//! of the file, so the statement reads the lesser one and cannot tell; the
//! file's own is `main.<name>`. Nothing in the statement itself changes, and what
//! it counts, joins or searches is what is there for it.

use std::collections::HashSet;

use serde_json::json;

use crate::hidden::{Hidden, READ};
use crate::rows::TABLES;

/// What a statement also needs to know that only some tables ask for.
pub(crate) trait Told {
    /// Every content judged to be open as plain text/markup.
    fn open_text_contents(&self) -> Vec<String>;
    /// Every content judged to be open as a recording JSON document.
    fn open_recording_contents(&self) -> Vec<String>;
    /// Every content judged to be open as a saved panel JSON document.
    fn open_panel_contents(&self) -> Vec<String>;
    /// The rows of `table` whose JSON names nothing that is left out.
    fn telling_nothing(&self, table: &str) -> Vec<String>;
}

/// Whether `sql` names `table`.
fn names(sql: &str, table: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    sql.match_indices(table).any(|(at, _)| {
        !word(sql[..at].chars().next_back()) && !word(sql[at + table.len()..].chars().next())
    })
}

/// Whether `sql` reads any table that may be the lesser one.
pub(crate) fn concerns(sql: &str) -> bool {
    TABLES.iter().any(|table| names(sql, table))
}

/// `sql` over the lesser tables, or `None` where it is no statement that reads.
pub(crate) fn over(sql: &str, hidden: &Hidden, told: &dyn Told) -> Option<String> {
    let mut tables: Vec<&str> = TABLES
        .into_iter()
        .filter(|table| names(sql, table) && hidden.meta.columns.contains_key(*table))
        .collect();
    // An event is there for its operations.
    for (events, ops) in [
        ("kg_events", "kg_event_ops"),
        ("files_events", "files_event_ops"),
    ] {
        if tables.contains(&events)
            && !tables.contains(&ops)
            && hidden.meta.columns.contains_key(ops)
        {
            tables.push(ops);
        }
    }
    let lesser: Vec<(&str, String)> = tables
        .iter()
        .filter_map(|table| Some((*table, body(table, hidden)?)))
        .collect();
    if lesser.is_empty() {
        return Some(sql.to_owned());
    }
    let mut parts: Vec<String> = Vec::new();
    for (name, ids) in lists(hidden, told, &lesser) {
        parts.push(format!(
            "{name}(id) AS MATERIALIZED (SELECT value FROM json_each({}))",
            literal(&json!(ids).to_string())
        ));
    }
    if lesser.iter().any(|(_, body)| names(body, ONCE)) {
        parts.push(format!("{ONCE}(id) AS MATERIALIZED ({})", once_marked()));
    }
    for (table, body) in &lesser {
        parts.push(format!("{table} AS NOT MATERIALIZED ({body})"));
    }
    let parts = parts.join(", ");
    let sql = sql.trim_start();
    let starts = |word: &str| {
        sql.get(..word.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(word))
            && sql[word.len()..].starts_with(char::is_whitespace)
    };
    if starts("WITH RECURSIVE") {
        return Some(format!(
            "WITH RECURSIVE {parts}, {}",
            &sql["WITH RECURSIVE".len()..]
        ));
    }
    if starts("WITH") {
        return Some(format!("WITH {parts}, {}", &sql["WITH".len()..]));
    }
    starts("SELECT").then(|| format!("WITH {parts} {sql}"))
}

/// `text` as SQL writes it.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

const NODES: &str = "private_nodes";
const ENTRIES: &str = "private_entries";
const CONTENTS: &str = "private_contents";
const TAGS: &str = "private_tags";
const MARKS: &str = "private_marks";
const VEILED: &str = "private_veiled";
const ROOMS: &str = "private_rooms";
const OPEN_TEXT: &str = "open_text_contents";
const OPEN_RECORDING: &str = "open_recording_contents";
const OPEN_PANEL: &str = "open_panel_contents";
/// Nodes that had the mark once.
const ONCE: &str = "private_once";

/// The lists the bodies of `lesser` ask for.
fn lists(
    hidden: &Hidden,
    told: &dyn Told,
    lesser: &[(&str, String)],
) -> Vec<(String, Vec<String>)> {
    let of = |ids: &HashSet<String>| -> Vec<String> { ids.iter().cloned().collect() };
    let asked = |name: &str| {
        lesser.iter().any(|(_, body)| names(body, name)) || {
            // The nodes that had the mark once are found by its tags.
            name == MARKS && lesser.iter().any(|(_, body)| names(body, ONCE))
        }
    };
    let mut lists = Vec::new();
    for (name, ids) in [
        (NODES, &hidden.nodes),
        (ENTRIES, &hidden.entries),
        (CONTENTS, &hidden.contents),
        (TAGS, &hidden.tags),
        (MARKS, &hidden.marks),
        (VEILED, &hidden.veiled),
        (ROOMS, &hidden.rooms),
    ] {
        if asked(name) {
            lists.push((name.to_owned(), of(ids)));
        }
    }
    if asked(OPEN_TEXT) {
        lists.push((OPEN_TEXT.to_owned(), told.open_text_contents()));
    }
    if asked(OPEN_RECORDING) {
        lists.push((OPEN_RECORDING.to_owned(), told.open_recording_contents()));
    }
    if asked(OPEN_PANEL) {
        lists.push((OPEN_PANEL.to_owned(), told.open_panel_contents()));
    }
    for table in ["kg_proposals", "files_proposals", "jobs"] {
        let name = format!("open_{table}");
        if asked(&name) {
            lists.push((name, told.telling_nothing(table)));
        }
    }
    lists
}

/// What an operation of an event says of its entity, before or after.
const IMAGE: &str = "coalesce(after_value, before_value)";

fn once_marked() -> String {
    format!(
        "SELECT DISTINCT json_extract({IMAGE}, '$.node_id') FROM main.kg_event_ops \
         WHERE entity_type = 'node_tag' AND json_valid({IMAGE}) \
         AND json_extract({IMAGE}, '$.tag_id') IN (SELECT id FROM {MARKS}) \
         AND json_extract({IMAGE}, '$.node_id') IS NOT NULL"
    )
}

/// The lesser `table`; `None` where it is the same.
fn body(table: &str, hidden: &Hidden) -> Option<String> {
    let nodes = !hidden.nodes.is_empty();
    let entries = !hidden.entries.is_empty();
    let tags = !hidden.tags.is_empty();
    let rooms = !hidden.rooms.is_empty();
    let has = |column: &str| {
        hidden
            .meta
            .columns
            .get(table)
            .is_some_and(|all| all.iter().any(|name| name == column))
    };
    let without = |column: &str, list: &str| format!("{column} NOT IN (SELECT id FROM {list})");
    let from = |conditions: &[String]| {
        format!(
            "SELECT * FROM main.{table} WHERE {}",
            conditions.join(" AND ")
        )
    };
    match table {
        "kg_nodes" => {
            let veiled = !hidden.veiled.is_empty();
            if !nodes && !veiled {
                return None;
            }
            if !veiled {
                return Some(from(&[without("id", NODES)]));
            }
            let columns = hidden.meta.columns.get(table)?;
            let shown: Vec<String> = columns
                .iter()
                .map(|column| match column.as_str() {
                    "description" => format!(
                        "CASE WHEN id IN (SELECT id FROM {VEILED}) THEN NULL ELSE description END \
                         AS description"
                    ),
                    "properties" => format!(
                        "CASE WHEN id IN (SELECT id FROM {VEILED}) AND json_valid(properties) \
                         THEN json_remove(properties, '$.\"okf:summary\"', \
                           '$.\"okf:generated_title\"') ELSE properties END AS properties"
                    ),
                    column => format!("\"{column}\""),
                })
                .collect();
            Some(format!(
                "SELECT {} FROM main.kg_nodes WHERE {}",
                shown.join(", "),
                without("id", NODES)
            ))
        }
        "kg_edges" => nodes.then(|| from(&[without("from_id", NODES), without("to_id", NODES)])),
        "kg_tags" => tags.then(|| from(&[without("id", TAGS)])),
        "kg_node_tags" => {
            (nodes || tags).then(|| from(&[without("node_id", NODES), without("tag_id", TAGS)]))
        }
        "kg_contents" => {
            let mut only = vec![without("owner_node_id", NODES)];
            if !hidden.veiled.is_empty() {
                let made = if has("generated_by") {
                    "generated_by IS NULL OR "
                } else {
                    ""
                };
                only.push(format!("({made}{})", without("owner_node_id", VEILED)));
            }
            (nodes || only.len() > 1).then(|| from(&only))
        }
        "kg_file_refs" => (nodes || entries)
            .then(|| from(&[without("node_id", NODES), without("entry_id", ENTRIES)])),
        "kg_event_ops" => {
            (nodes || tags || !hidden.veiled.is_empty()).then(|| from(&graph_operations(hidden)))
        }
        "kg_events" => {
            body("kg_event_ops", hidden).map(|_| with_operations(table, "kg_event_ops", hidden))
        }
        "kg_proposals" | "files_proposals" | "jobs" => {
            Some(from(&[format!("id IN (SELECT id FROM open_{table})")]))
        }
        "kg_proposal_reviewers" | "files_proposal_reviewers" => {
            let proposals = table.strip_suffix("_proposal_reviewers")?;
            let proposals = format!("{proposals}_proposals");
            hidden.meta.columns.contains_key(&proposals).then(|| {
                from(&[format!(
                    "NOT EXISTS (SELECT 1 FROM main.{proposals} p \
                       WHERE p.proposal_id = main.{table}.proposal_id \
                       AND p.revision = main.{table}.revision \
                       AND p.id NOT IN (SELECT id FROM open_{proposals}))"
                )])
            })
        }
        "files_entries" | "files_entry_sources" | "files_live" => {
            entries.then(|| from(&[without("id", ENTRIES)]))
        }
        "files_head" => {
            if !entries {
                return None;
            }
            let columns = hidden.meta.columns.get(table)?;
            let shown: Vec<String> = columns
                .iter()
                .map(|column| match column.as_str() {
                    "drives" => format!(
                        "CASE WHEN json_valid(drives) THEN (SELECT json_group_array(json(d.value)) \
                         FROM json_each(drives) d \
                         WHERE coalesce(json_extract(d.value, '$.root_id'), '') \
                           NOT IN (SELECT id FROM {ENTRIES})) ELSE drives END AS drives"
                    ),
                    column => format!("\"{column}\""),
                })
                .collect();
            Some(format!("SELECT {} FROM main.files_head", shown.join(", ")))
        }
        "files_event_ops" => Some(from(&file_operations())),
        "files_events" => Some(with_operations(table, "files_event_ops", hidden)),
        "files_facts" => {
            (!hidden.contents.is_empty()).then(|| from(&[without("content_id", CONTENTS)]))
        }
        "rooms" => rooms.then(|| from(&[without("id", ROOMS)])),
        "room_members" | "room_messages" => rooms.then(|| from(&[without("room_id", ROOMS)])),
        _ => None,
    }
}

/// An event with those of its operations that are shown, and none without any.
fn with_operations(table: &str, operations: &str, hidden: &Hidden) -> String {
    let shown: Vec<String> = hidden
        .meta
        .columns
        .get(table)
        .into_iter()
        .flatten()
        .map(|column| match column.as_str() {
            "op_count" => {
                format!("(SELECT count(*) FROM {operations} o WHERE o.event_id = e.id) AS op_count")
            }
            column => format!("e.\"{column}\""),
        })
        .collect();
    format!(
        "SELECT {} FROM main.{table} e \
         WHERE EXISTS (SELECT 1 FROM {operations} o WHERE o.event_id = e.id)",
        shown.join(", ")
    )
}

/// The operations of the graph's history that say nothing of what is left out:
/// not of its nodes, their relations, texts and tags, and nothing a node said
/// while it had the mark.
fn graph_operations(hidden: &Hidden) -> Vec<String> {
    let has = |table: &str| hidden.meta.columns.contains_key(table);
    let image = |key: &str| {
        format!(
            "coalesce(CASE WHEN json_valid({IMAGE}) THEN json_extract({IMAGE}, '$.{key}') END, '')"
        )
    };
    let mut only = vec![
        format!("entity_id NOT IN (SELECT id FROM {NODES})"),
        format!("NOT (entity_type = 'tag' AND entity_id IN (SELECT id FROM {TAGS}))"),
        format!(
            "NOT (entity_type = 'node_tag' AND {} IN (SELECT id FROM {TAGS}))",
            image("tag_id")
        ),
        format!("entity_id NOT IN (SELECT id FROM {ONCE})"),
        format!("{} NOT IN (SELECT id FROM {ONCE})", image("owner_node_id")),
        format!(
            "NOT (entity_id IN (SELECT id FROM {VEILED}) \
               AND (instr(coalesce(after_value, ''), '\"description\"') > 0 \
                 OR instr(coalesce(before_value, ''), '\"description\"') > 0))"
        ),
    ];
    for key in ["node_id", "owner_node_id", "from_id", "to_id"] {
        only.push(format!("{} NOT IN (SELECT id FROM {NODES})", image(key)));
    }
    // An earlier text, title or description that had the mark in its words.
    for value in ["before_value", "after_value"] {
        only.push(format!(
            "instr(lower(coalesce({value}, '')), '#private') = 0"
        ));
        only.push(format!(
            "NOT (entity_type = 'content' AND instr(lower(coalesce({value}, '')), 'private') > 0)"
        ));
    }
    if has("kg_edges") {
        only.push(format!(
            "NOT (entity_type = 'edge' AND entity_id IN (SELECT id FROM main.kg_edges \
               WHERE from_id IN (SELECT id FROM {NODES}) OR to_id IN (SELECT id FROM {NODES})))"
        ));
    }
    if has("kg_contents") {
        only.push(format!(
            "NOT (entity_type = 'content' AND entity_id IN (SELECT id FROM main.kg_contents \
               WHERE owner_node_id IN (SELECT id FROM {NODES}) \
                 OR owner_node_id IN (SELECT id FROM {ONCE}) \
                 OR owner_node_id IN (SELECT id FROM {VEILED})))"
        ));
    }
    only
}

/// The operations of the drives' history that say nothing of what is left out. A
/// version of a file that can hold a tag is shown once its bytes were judged open
/// under every filename role it held (text/markup, recording JSON, or saved panel).
fn file_operations() -> Vec<String> {
    let is_text = |name: &str| {
        let ends = READ.map(|end| format!("lower({name}) LIKE '%{end}'"));
        format!("({})", ends.join(" OR "))
    };
    let is_recording = |name: &str| {
        format!(
            "(lower({name}) IN ('manifest.json', 'recording.json') \
              OR lower({name}) LIKE '%/manifest.json' \
              OR lower({name}) LIKE '%/recording.json')"
        )
    };
    let is_panel = |name: &str| {
        format!("(lower({name}) LIKE '%.json' AND instr(lower({name}), '.panel') > 0)")
    };
    let slot_open = |content: &str, name: &str| {
        format!(
            "(CASE \
               WHEN {} THEN {content} IN (SELECT id FROM {OPEN_TEXT}) \
               WHEN {} THEN {content} IN (SELECT id FROM {OPEN_RECORDING}) \
               WHEN {} THEN {content} IN (SELECT id FROM {OPEN_PANEL}) \
               ELSE 1 \
             END)",
            is_text(name),
            is_recording(name),
            is_panel(name),
        )
    };
    let said = |value: &str| {
        format!(
            "coalesce(CASE WHEN json_valid({value}) THEN json_extract({value}, '$.name') END, '')"
        )
    };
    let before_name = said("before_value");
    let after_name = said("after_value");
    let mut only = vec![format!("entity_id NOT IN (SELECT id FROM {ENTRIES})")];
    for content in ["before_content_id", "after_content_id"] {
        let entry_ok = format!(
            "(EXISTS (SELECT 1 FROM main.files_entries f \
                WHERE f.id = main.files_event_ops.entity_id AND {}) \
              OR (NOT EXISTS (SELECT 1 FROM main.files_entries f \
                WHERE f.id = main.files_event_ops.entity_id) \
                AND {content} IN (SELECT id FROM {OPEN_TEXT})))",
            slot_open(content, "f.name")
        );
        only.push(format!(
            "({content} IS NULL OR ({entry_ok} AND {} AND {}))",
            slot_open(content, &before_name),
            slot_open(content, &after_name),
        ));
    }
    only
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    struct Nothing;
    impl Told for Nothing {
        fn open_text_contents(&self) -> Vec<String> {
            Vec::new()
        }
        fn open_recording_contents(&self) -> Vec<String> {
            Vec::new()
        }
        fn open_panel_contents(&self) -> Vec<String> {
            Vec::new()
        }
        fn telling_nothing(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
    }

    fn hidden() -> Hidden {
        let columns = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        Hidden {
            nodes: HashSet::from(["it's".to_owned()]),
            meta: std::sync::Arc::new(crate::rows::RowsMeta {
                columns: [
                    ("kg_nodes".to_owned(), columns(&["id", "title"])),
                    ("kg_edges".to_owned(), columns(&["id", "from_id", "to_id"])),
                ]
                .into(),
                ..crate::rows::RowsMeta::default()
            }),
            ..Hidden::default()
        }
    }

    #[test]
    fn a_table_is_named_by_a_whole_word() {
        assert!(names("SELECT 1 FROM kg_nodes n", "kg_nodes"));
        assert!(names("SELECT kg_nodes.id FROM kg_nodes", "kg_nodes"));
        assert!(!names("SELECT 1 FROM kg_nodes_fts", "kg_nodes"));
        assert!(!names("SELECT 1 FROM my_kg_nodes", "kg_nodes"));
        assert!(!concerns("SELECT 1 FROM actors"));
    }

    #[test]
    fn a_statement_reads_the_lesser_tables_however_it_begins() {
        let hidden = hidden();
        let over = |sql: &str| over(sql, &hidden, &Nothing).expect("a statement that reads");
        assert_eq!(over("SELECT 1 FROM actors"), "SELECT 1 FROM actors");
        let plain = over("  SELECT id FROM kg_nodes");
        assert!(plain.starts_with("WITH private_nodes(id) AS MATERIALIZED"));
        assert!(plain.contains("[\"it''s\"]"), "{plain}");
        assert!(plain.ends_with(") SELECT id FROM kg_nodes"));
        let with = over("with a AS (SELECT id FROM kg_nodes) SELECT * FROM a");
        assert!(
            with.contains("),  a AS (SELECT id FROM kg_nodes)"),
            "{with}"
        );
        let recursive = over("WITH RECURSIVE a (id) AS (SELECT id FROM kg_edges) SELECT * FROM a");
        assert!(recursive.starts_with("WITH RECURSIVE private_nodes(id)"));
        assert!(!recursive.contains("main.kg_nodes"), "only what is named");
    }

    #[test]
    fn what_does_not_read_is_refused() {
        assert_eq!(
            super::over("DELETE FROM kg_nodes", &hidden(), &Nothing),
            None
        );
        assert_eq!(
            super::over("EXPLAIN SELECT 1 FROM kg_nodes", &hidden(), &Nothing),
            None
        );
    }
}
