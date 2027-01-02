//! `graph.find` (RJ/AD-3; feature `module`): the river view's search panel
//! and a collection's full ordered list, over the domain's local replica.
//!
//! **The replica only** (INV-18): no `remote_*` call, no wait for the
//! link, no fence, as `graph.river`'s reads ([`crate::river`]).
//!
//! **What matches.** With `text`, a case-insensitive substring (ASCII
//! letters fold, SQLite's `LIKE`) of a node's title, description or any
//! text value of its properties; under `collection`, among its active
//! `contains` descendants, however deep, else among the domain's
//! active nodes. Without `text`, `collection`'s own active members. Every filter
//! given narrows it further: the kind, every tag held, itself or one below it
//! ([`crate::river::lies_under`]), a priority band among those asked for
//! ([`crate::river::band_sql`]), an active edge of each incoming and outgoing
//! type, and each property read as text.
//!
//! **A topic's members** ([`crate::river::held`]) are what carries its tag too,
//! so they are listed with it, and lie under it and under what it lies in. In
//! its list each says which module it lies in ([`Reader::modules`]), and whether
//! it is there by its tag alone (`tagged`).
//!
//! **A collection's list is its rows**: a variant stands under its main file and
//! is none of them ([`crate::river::is_a_row`], D-90), and the main file says how
//! many it has. Whatever is searched or filtered is found as itself.
//!
//! **Order and pages.** Priority (lower first, none last), then the sort,
//! then title, then id. Without a sort a search is by `updated` (most recently
//! updated first), and a collection's own members stand as its stone lists them
//! ([`Reader::sort_of`]), whichever page is asked for; a page is at most `graphFindPage` hits, and `next` is the offset of the
//! following one. Hits are grouped by the collection holding them, in the
//! order of each group's first hit, each with its path from the root.
//!
//! `graph.search` ([`crate::search`]) narrows what an index ranked by the
//! same scope and filters ([`among`]) and draws a node where it sits by the
//! same rule ([`placed`]).

use std::collections::{HashMap, HashSet};

use keeper_graph_api::{
    Find, GraphFindGroupVm, GraphFindHitVm, GraphFindVm, GraphPlacedNodeVm, GraphRiverNodeVm,
    Until, RIVER_LIMITS,
};
use keeper_ports::Source;
use keeper_runtime_api::OpError;
use serde_json::{json, Value};

use crate::protocol::tag::normalise;
use crate::protocol::value::property_key;
use crate::river::{
    self, Item, Reader, RiverError, Sort, ACTIVE, BY_NUMBER, ENTRY_ID, NUMBER, ULID_TS_FILE,
    ULID_TS_NODE,
};
use crate::ui::{self, Graph};

/// The longest text searched for, in characters, once trimmed.
pub const MAX_TEXT: usize = 200;
/// The most entries each list filter (`tags`, `excluded_tags`, `priorities`,
/// `incoming`, `outgoing`, `properties`) takes.
pub const MAX_FILTERS: usize = 16;

/// A `graph.find` input checked: what the query binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    text: Option<String>,
    collection: Option<String>,
    direct: bool,
    kind: Option<String>,
    tags: Vec<String>,
    excluded_tags: Vec<String>,
    bands: Vec<i64>,
    incoming: Vec<String>,
    outgoing: Vec<String>,
    properties: Vec<(String, String)>,
    /// Whether the `Vocabulary` definitions are among what is found: they
    /// name the graph's words, and are nothing a person kept in it.
    definitions: bool,
    /// The sort asked for, if one was.
    sort: Option<Sort>,
    pub(crate) limit: usize,
    pub(crate) offset: usize,
}

impl Parsed {
    /// Without the graph's own definitions, as `graph.search` finds.
    pub(crate) fn no_definitions(self) -> Self {
        Self {
            definitions: false,
            ..self
        }
    }

    /// Whether it asks for all that a collection lists, and searches nothing.
    fn lists(&self) -> bool {
        self.direct
            && self.text.is_none()
            && self.kind.is_none()
            && self.tags.is_empty()
            && self.excluded_tags.is_empty()
            && self.bands.is_empty()
            && self.incoming.is_empty()
            && self.outgoing.is_empty()
            && self.properties.is_empty()
    }

    /// Whether it asks for something only a node of the map can be or have.
    pub(crate) fn of_nodes(&self) -> bool {
        self.collection.is_some()
            || self.kind.is_some()
            || !self.tags.is_empty()
            || !self.bands.is_empty()
            || !self.incoming.is_empty()
            || !self.outgoing.is_empty()
            || !self.properties.is_empty()
    }

    /// Whether any filter narrows what an index ranked (including tag exclusions,
    /// which drop matching nodes after ranking without excluding un-noded files).
    pub(crate) fn has_filters(&self) -> bool {
        self.of_nodes() || !self.excluded_tags.is_empty()
    }
}

/// `input` checked, or the member it is refused at (`InvalidArgument`).
///
/// # Errors
///
/// The first member out of its bounds: `/text`, `/limit`, `/sort`, `/after`,
/// `/kind`, `/tags`, `/excluded_tags`, `/priorities`, `/incoming`, `/outgoing`
/// or `/properties`.
pub fn parse(input: &Find) -> Result<Parsed, OpError> {
    let text = match input.text.as_deref().map(str::trim) {
        None => None,
        Some(text) if (1..=MAX_TEXT).contains(&text.chars().count()) => Some(text.to_owned()),
        Some(_) => {
            return Err(OpError::invalid_argument(
                "/text",
                format!("1 to {MAX_TEXT} characters"),
            ))
        }
    };
    for (pointer, len) in [
        ("/tags", input.tags.len()),
        ("/excluded_tags", input.excluded_tags.len()),
        ("/priorities", input.priorities.len()),
        ("/incoming", input.incoming.len()),
        ("/outgoing", input.outgoing.len()),
        ("/properties", input.properties.len()),
    ] {
        if len > MAX_FILTERS {
            return Err(OpError::invalid_argument(
                pointer,
                format!("at most {MAX_FILTERS}"),
            ));
        }
    }
    let page = RIVER_LIMITS.find_page;
    if !(1..=page).contains(&input.limit) {
        return Err(OpError::invalid_argument("/limit", format!("1 to {page}")));
    }
    let direct = input.collection.is_some() && input.direct.unwrap_or(text.is_none());
    let sort = match input.sort.as_deref() {
        None => None,
        Some(sort) => Some(Sort::parse(sort).ok_or_else(|| {
            OpError::invalid_argument("/sort", "updated, order, title, date or a property key")
        })?),
    };
    let offset = match input.after.as_deref() {
        None => 0,
        Some(after) => after
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| after.parse::<usize>().ok())
            .flatten()
            .ok_or_else(|| OpError::invalid_argument("/after", "a page's `next`"))?,
    };
    if input.kind.as_deref().is_some_and(|k| k.trim().is_empty()) {
        return Err(OpError::invalid_argument("/kind", "a node kind"));
    }
    let tags = input
        .tags
        .iter()
        .map(|tag| normalise(tag).ok_or_else(|| OpError::invalid_argument("/tags", "not a tag")))
        .collect::<Result<Vec<_>, _>>()?;
    let excluded_tags = input
        .excluded_tags
        .iter()
        .map(|tag| {
            normalise(tag).ok_or_else(|| OpError::invalid_argument("/excluded_tags", "not a tag"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (pointer, relations) in [
        ("/incoming", &input.incoming),
        ("/outgoing", &input.outgoing),
    ] {
        if relations.iter().any(|r| r.trim().is_empty()) {
            return Err(OpError::invalid_argument(pointer, "an edge type"));
        }
    }
    let properties = input
        .properties
        .iter()
        .map(|pair| {
            pair.split_once('=')
                .filter(|(key, _)| property_key(key) && !key.contains(['"', '\\']))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .ok_or_else(|| OpError::invalid_argument("/properties", "key=value"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut bands: Vec<i64> = input.priorities.iter().map(|p| river::rank(*p)).collect();
    bands.sort_unstable();
    bands.dedup();
    Ok(Parsed {
        text,
        collection: input.collection.clone(),
        direct,
        kind: input.kind.clone(),
        tags,
        excluded_tags,
        bands,
        incoming: input.incoming.iter().map(|r| r.trim().to_owned()).collect(),
        outgoing: input.outgoing.iter().map(|r| r.trim().to_owned()).collect(),
        properties,
        definitions: true,
        sort,
        limit: usize::try_from(input.limit).unwrap_or(usize::MAX),
        offset,
    })
}

/// A statement being written: its text and, in order, what it binds.
#[derive(Default)]
struct Sql {
    text: String,
    params: Vec<Value>,
}

impl Sql {
    fn push(&mut self, text: &str, params: impl IntoIterator<Item = Value>) {
        self.text.push_str(text);
        self.params.extend(params);
    }
}

/// The collection a search goes under.
pub(crate) struct Scope {
    collection: Item,
    /// The ids of the collection and of all that lies under it, as one JSON
    /// array: read once for every statement of the search. Empty when its own
    /// members alone are asked for.
    under: String,
}

/// The ids of `collection` and of all that lies under it, as one JSON array:
/// what it contains, what carries its tag when it is a topic, and theirs. The
/// joins are `CROSS` so that each step starts at what the last one reached,
/// and never at every node of the domain.
fn under(reader: &Reader<'_>, collection: &Item) -> Result<String, RiverError> {
    // Each topic as its id, its tag and the tag as `LIKE` takes it.
    let topics = reader.topics_light()?;
    if topics.is_empty() {
        let sql = "WITH RECURSIVE \
             scope(id) AS (SELECT ?2 \
               UNION SELECT c.to_id FROM scope s CROSS JOIN kg_edges c \
                 ON c.from_id = s.id \
               CROSS JOIN kg_nodes m ON m.graph = c.graph AND m.id = c.to_id \
               WHERE c.graph = ?1 AND c.type = 'contains' AND c.lifecycle = 'active' \
               AND m.lifecycle = 'active' AND m.merged_into_id IS NULL) \
             SELECT json_group_array(id) AS ids FROM scope";
        let rows = reader.query(sql, &[json!(reader.domain), json!(collection.id())])?;
        return Ok(rows
            .first()
            .and_then(|row| river::text(row, "ids"))
            .unwrap_or_else(|| "[]".to_owned()));
    }
    let topics = topics
        .iter()
        .map(|(id, tag)| json!([id, tag, ui::like(tag)]));
    let sql = format!(
        "WITH RECURSIVE \
         topics(id, tag, escaped) AS MATERIALIZED (SELECT json_extract(value, '$[0]'), \
           json_extract(value, '$[1]'), json_extract(value, '$[2]') FROM json_each(?1)), \
         tagged(owner, node) AS MATERIALIZED (SELECT p.id, nt.node_id \
           FROM topics p CROSS JOIN kg_tags t \
             ON {} \
           CROSS JOIN kg_node_tags nt ON nt.graph = t.graph AND nt.tag_id = t.id \
           WHERE t.graph = ?2 AND {}), \
         scope(id) AS (SELECT ?3 \
           UNION SELECT c.to_id FROM scope s CROSS JOIN kg_edges c \
             ON c.from_id = s.id \
           CROSS JOIN kg_nodes m ON m.graph = c.graph AND m.id = c.to_id \
           WHERE c.graph = ?2 AND c.type = 'contains' AND c.lifecycle = 'active' \
           AND m.lifecycle = 'active' AND m.merged_into_id IS NULL \
           UNION SELECT g.node FROM scope s CROSS JOIN tagged g \
             ON g.owner = s.id \
           CROSS JOIN kg_nodes m ON m.graph = ?2 AND m.id = g.node \
           WHERE m.lifecycle = 'active' AND m.merged_into_id IS NULL) \
         SELECT json_group_array(id) AS ids FROM scope",
        river::lies_under("p.tag", "p.escaped"),
        river::may_join("p.id")
    );
    let rows = reader.query(
        &sql,
        &[
            json!(topics.collect::<Value>().to_string()),
            json!(reader.domain),
            json!(collection.id()),
        ],
    )?;
    Ok(rows
        .first()
        .and_then(|row| river::text(row, "ids"))
        .unwrap_or_else(|| "[]".to_owned()))
}

/// The scope, joins and filters of `parsed` over `domain`: the `FROM …
/// WHERE …` every statement of the search shares, `n` the node and (when
/// `need_edge` is true) `e` a `contains` edge ending on it (the listed
/// collection's when listing).
///
/// What stands for a text from outside is never among them ([`Graph::texts_from_outside`]).
fn body(
    reader: &Reader<'_>,
    parsed: &Parsed,
    scope: Option<&Scope>,
    need_edge: bool,
    use_order_index: bool,
) -> Sql {
    let domain = reader.domain;
    let mut from = Sql::default();
    match scope {
        Some(Scope { collection, .. }) if parsed.direct => {
            let (held, mut bound) = river::held(collection, domain);
            bound.push(json!(collection.id()));
            from.push(
                &format!(
                    " FROM {held} e CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                     WHERE {ACTIVE} AND n.id <> ?"
                ),
                bound,
            );
        }
        Some(scope) => {
            let edge_join = if need_edge {
                " LEFT JOIN kg_edges e ON e.graph = n.graph \
                  AND e.to_id = n.id AND e.type = 'contains' AND e.lifecycle = 'active'"
            } else {
                ""
            };
            // Drive from the `under()` id set into `_keeper_kg_nodes_active_id`
            // via `CROSS JOIN`, avoiding table lookups on `kg_nodes` for Sort::Updated/Title.
            from.push(
                &format!(
                    " FROM json_each(?) sc CROSS JOIN kg_nodes n \
                       ON n.graph = ? AND n.id = sc.value{edge_join} \
                     WHERE {ACTIVE} AND n.id <> ?"
                ),
                [
                    json!(scope.under),
                    json!(domain),
                    json!(scope.collection.id()),
                ],
            );
        }
        None => {
            let edge_join = if need_edge {
                " LEFT JOIN kg_edges e ON e.graph = n.graph \
                  AND e.to_id = n.id AND e.type = 'contains' AND e.lifecycle = 'active'"
            } else {
                ""
            };
            let order_hint = if use_order_index {
                "(length(n.id) >= 0) = 1 AND "
            } else {
                ""
            };
            from.push(
                &format!(" FROM kg_nodes n{edge_join} WHERE {order_hint}n.graph = ? AND {ACTIVE}"),
                [json!(domain)],
            );
        }
    }
    let (left_out, outside) = ui::left_out("n.id", reader.graph.texts_from_outside());
    from.push(&left_out, outside);
    if let Some(text) = &parsed.text {
        let pattern = json!(format!("%{}%", ui::like(text)));
        from.push(
            " AND (n.title LIKE ? ESCAPE '\\' OR n.description LIKE ? ESCAPE '\\' \
             OR EXISTS (SELECT 1 FROM json_tree(CASE WHEN json_valid(n.properties) \
               THEN n.properties ELSE '{}' END) t \
             WHERE t.type = 'text' AND t.atom LIKE ? ESCAPE '\\'))",
            [pattern.clone(), pattern.clone(), pattern],
        );
    }
    if let Some(kind) = &parsed.kind {
        from.push(" AND n.kind = ?", [json!(kind)]);
    }
    if !parsed.definitions {
        from.push(" AND n.kind <> 'Vocabulary'", []);
    }
    for tag in &parsed.tags {
        let (carrying, bound) = river::carrying(domain, tag);
        from.push(
            &format!(" AND n.id IN (SELECT nt.node_id {carrying})"),
            bound,
        );
    }
    for tag in &parsed.excluded_tags {
        let (carrying, bound) = river::carrying(domain, tag);
        from.push(
            &format!(" AND NOT EXISTS (SELECT 1 {carrying} AND nt.node_id = n.id)"),
            bound,
        );
    }
    if !parsed.bands.is_empty() {
        from.push(
            &format!(
                " AND {} IN ({})",
                river::band_sql(),
                river::placeholders(parsed.bands.len())
            ),
            parsed.bands.iter().map(|b| json!(b)),
        );
    }
    for (relations, near, far) in [
        (&parsed.incoming, "to_id", "from_id"),
        (&parsed.outgoing, "from_id", "to_id"),
    ] {
        for relation in relations {
            from.push(
                &format!(
                    " AND EXISTS (SELECT 1 FROM kg_edges l JOIN kg_nodes o \
                       ON o.graph = l.graph AND o.id = l.{far} \
                     WHERE l.graph = n.graph AND l.{near} = n.id AND l.type = ? \
                     AND l.lifecycle = 'active' AND o.lifecycle = 'active' \
                     AND o.merged_into_id IS NULL)"
                ),
                [json!(relation)],
            );
        }
    }
    // `true` and `false` match the JSON booleans only; any other value a
    // text or a number read as text, never a boolean.
    for (key, value) in &parsed.properties {
        let path = json!(format!("$.\"{key}\""));
        if matches!(value.as_str(), "true" | "false") {
            from.push(" AND json_type(n.properties, ?) = ?", [path, json!(value)]);
        } else {
            from.push(
                " AND json_type(n.properties, ?) NOT IN ('true', 'false') \
                 AND CAST(json_extract(n.properties, ?) AS TEXT) = ?",
                [path.clone(), path, json!(value)],
            );
        }
    }
    from
}

/// One page of `parsed` over `source`'s replica.
///
/// # Errors
///
/// [`RiverError::Unknown`] for a `collection` that is not an active
/// collection here; [`RiverError::NotHere`] when the domain's graph rows
/// are not on this device; [`RiverError::Replica`] when they cannot be read.
pub fn find(source: &Source, parsed: &Parsed) -> Result<GraphFindVm, RiverError> {
    let Some(found) = find_until(source, parsed, None)? else {
        return Err(RiverError::Replica("search cancelled".to_owned()));
    };
    Ok(found)
}

/// [`find`], stopping early and returning `Ok(None)` when `until` has passed.
pub(crate) fn find_until(
    source: &Source,
    parsed: &Parsed,
    until: Option<&Until>,
) -> Result<Option<GraphFindVm>, RiverError> {
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let reader = Reader {
        graph: &graph,
        domain: &source.database,
    };
    let revision = source.replica.state().rows.to_string();
    let scope = scope(&reader, parsed)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let sort = match (&parsed.sort, &scope) {
        (Some(sort), _) => sort.clone(),
        (None, Some(scope)) if parsed.direct && parsed.text.is_none() => {
            reader.sort_of(&scope.collection)
        }
        (None, _) => Sort::Updated,
    };
    let schema = reader.graph.updated_schema()?;
    let direct_scope = scope.is_some() && parsed.direct;
    let need_edge = direct_scope || matches!(sort, Sort::Order);
    let use_order_index = scope.is_none()
        && !need_edge
        && schema.nodes
        && matches!(sort, Sort::Updated | Sort::Title)
        && parsed.kind.is_none()
        && parsed.tags.is_empty()
        && parsed.text.is_none()
        && parsed.incoming.is_empty()
        && parsed.outgoing.is_empty()
        && parsed.properties.is_empty();
    let mut from = body(&reader, parsed, scope.as_ref(), need_edge, use_order_index);
    if let Some(scope) = scope.as_ref().filter(|_| parsed.lists()) {
        let (row, bound) = reader.folded_filter_for_owner(&scope.collection)?;
        from.push(&row, bound);
    }
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let page_limit = river::limit(parsed.limit.saturating_add(1));
    let page_offset = river::limit(parsed.offset);
    // Phase 1: select only the winning page's node ids without evaluating full
    // `NODE` hydration (`place_sql` correlated subqueries, extra JSON extracts)
    // on discarded rows. Both direct and subtree scopes use the covering-index
    // `SELECT DISTINCT` subquery so SQLite reads `number`, `node_ts`, `entry_id`
    // directly from `_keeper_kg_nodes_active_id` without touching `kg_nodes`.
    let covering_subquery = scope.is_some();
    let mut page = Sql::default();
    match &sort {
        Sort::Updated => {
            if covering_subquery {
                match (schema.nodes, schema.files) {
                    (true, true) => {
                        page.push(
                            &format!(
                                "SELECT b.id AS id FROM (SELECT DISTINCT n.id AS id, \
                                 n.graph AS graph, n.title AS title, {NUMBER} AS number, \
                                 {ULID_TS_NODE} AS node_ts, {ENTRY_ID} AS entry_id"
                            ),
                            [],
                        );
                        page.push(&from.text, from.params.iter().cloned());
                        page.push(
                            &format!(
                                ") b ORDER BY b.number IS NULL, b.number, \
                                 NULLIF(MAX(COALESCE(b.node_ts, ''), COALESCE( \
                                   (SELECT {ULID_TS_FILE} FROM files_entries f \
                                    WHERE f.domain = b.graph AND f.id = b.entry_id), \
                                   '' \
                                 )), '') DESC NULLS LAST, b.title, b.id LIMIT ? OFFSET ?"
                            ),
                            [page_limit, page_offset],
                        );
                    }
                    (true, false) => {
                        page.push(
                            &format!(
                                "SELECT b.id AS id FROM (SELECT DISTINCT n.id AS id, \
                                 n.title AS title, {NUMBER} AS number, {ULID_TS_NODE} AS node_ts"
                            ),
                            [],
                        );
                        page.push(&from.text, from.params.iter().cloned());
                        page.push(
                            ") b ORDER BY b.number IS NULL, b.number, b.node_ts DESC NULLS LAST, \
                             b.title, b.id LIMIT ? OFFSET ?",
                            [page_limit, page_offset],
                        );
                    }
                    (false, true) => {
                        page.push(
                            &format!(
                                "SELECT b.id AS id FROM (SELECT DISTINCT n.id AS id, \
                                 n.graph AS graph, n.title AS title, {NUMBER} AS number, \
                                 {ENTRY_ID} AS entry_id"
                            ),
                            [],
                        );
                        page.push(&from.text, from.params.iter().cloned());
                        page.push(
                            &format!(
                                ") b ORDER BY b.number IS NULL, b.number, \
                                 (SELECT {ULID_TS_FILE} FROM files_entries f \
                                  WHERE f.domain = b.graph AND f.id = b.entry_id) DESC NULLS LAST, \
                                 b.title, b.id LIMIT ? OFFSET ?"
                            ),
                            [page_limit, page_offset],
                        );
                    }
                    (false, false) => {
                        page.push(
                            &format!(
                                "SELECT b.id AS id FROM (SELECT DISTINCT n.id AS id, \
                                 n.title AS title, {NUMBER} AS number"
                            ),
                            [],
                        );
                        page.push(&from.text, from.params.iter().cloned());
                        page.push(
                            ") b ORDER BY b.number IS NULL, b.number, b.title, b.id LIMIT ? OFFSET ?",
                            [page_limit, page_offset],
                        );
                    }
                }
            } else {
                let updated = river::updated_ts_sql(schema);
                page.push("SELECT n.id AS id", []);
                page.push(&from.text, from.params.iter().cloned());
                page.push(
                    &format!(
                        " ORDER BY ({NUMBER} IS NULL), {NUMBER}, {updated} DESC NULLS LAST, \
                         n.title, n.id LIMIT ? OFFSET ?"
                    ),
                    [page_limit, page_offset],
                );
            }
        }
        Sort::Order => {
            let (key, direction, path) = sort.sql().unwrap_or(("n.title", "ASC", None));
            page.push(
                &format!("SELECT n.id AS id, {NUMBER} AS number, MIN({key}) AS sort_key"),
                path.map(Value::String),
            );
            page.push(&from.text, from.params.iter().cloned());
            page.push(
                &format!(
                    " GROUP BY n.id ORDER BY {BY_NUMBER}, sort_key IS NULL, sort_key {direction}, \
                     n.title, n.id LIMIT ? OFFSET ?"
                ),
                [page_limit, page_offset],
            );
        }
        Sort::Title => {
            if covering_subquery {
                page.push(
                    &format!(
                        "SELECT b.id AS id FROM (SELECT DISTINCT n.id AS id, \
                         {NUMBER} AS number, n.title AS title"
                    ),
                    [],
                );
                page.push(&from.text, from.params.iter().cloned());
                page.push(
                    ") b ORDER BY b.number IS NULL, b.number, b.title IS NULL, b.title ASC, \
                     b.id LIMIT ? OFFSET ?",
                    [page_limit, page_offset],
                );
            } else {
                page.push("SELECT n.id AS id", []);
                page.push(&from.text, from.params.iter().cloned());
                page.push(
                    &format!(
                        " ORDER BY ({NUMBER} IS NULL), {NUMBER}, n.title IS NULL, n.title ASC, \
                         n.id LIMIT ? OFFSET ?"
                    ),
                    [page_limit, page_offset],
                );
            }
        }
        Sort::Date | Sort::Property(_) => {
            let (key, direction, path) = sort.sql().unwrap_or(("n.title", "ASC", None));
            if covering_subquery {
                page.push(
                    &format!(
                        "SELECT b.id AS id FROM (SELECT DISTINCT n.id AS id, \
                         {NUMBER} AS number, {key} AS sort_key, n.title AS title"
                    ),
                    path.map(Value::String),
                );
                page.push(&from.text, from.params.iter().cloned());
                page.push(
                    &format!(
                        ") b ORDER BY b.number IS NULL, b.number, b.sort_key IS NULL, \
                         b.sort_key {direction}, b.title, b.id LIMIT ? OFFSET ?"
                    ),
                    [page_limit, page_offset],
                );
            } else {
                page.push(
                    &format!("SELECT n.id AS id, {key} AS sort_key"),
                    path.map(Value::String),
                );
                page.push(&from.text, from.params.iter().cloned());
                page.push(
                    &format!(
                        " ORDER BY ({NUMBER} IS NULL), {NUMBER}, sort_key IS NULL, \
                         sort_key {direction}, n.title, n.id LIMIT ? OFFSET ?"
                    ),
                    [page_limit, page_offset],
                );
            }
        }
    }
    let mut picked_ids: Vec<String> = reader
        .query(&page.text, &page.params)?
        .iter()
        .filter_map(|row| river::text(row, "id"))
        .collect();
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let more = picked_ids.len() > parsed.limit;
    picked_ids.truncate(parsed.limit);
    let count = if !more && (parsed.offset == 0 || !picked_ids.is_empty()) {
        river::len(parsed.offset.saturating_add(picked_ids.len()))
    } else if direct_scope {
        let mut total = Sql::default();
        total.push("SELECT COUNT(DISTINCT n.id) AS n", []);
        total.push(&from.text, from.params);
        reader
            .query(&total.text, &total.params)?
            .first()
            .map_or(0, |row| river::count(row, "n"))
    } else if need_edge {
        // `Sort::Order` joined `kg_edges`; drop that join for an exact `COUNT(*)`.
        let count_use_order = scope.is_none()
            && schema.nodes
            && parsed.kind.is_none()
            && parsed.tags.is_empty()
            && parsed.text.is_none()
            && parsed.incoming.is_empty()
            && parsed.outgoing.is_empty()
            && parsed.properties.is_empty();
        let count_from = body(&reader, parsed, scope.as_ref(), false, count_use_order);
        let mut total = Sql::default();
        total.push("SELECT COUNT(*) AS n", []);
        total.push(&count_from.text, count_from.params);
        reader
            .query(&total.text, &total.params)?
            .first()
            .map_or(0, |row| river::count(row, "n"))
    } else {
        let mut total = Sql::default();
        total.push("SELECT COUNT(*) AS n", []);
        total.push(&from.text, from.params);
        reader
            .query(&total.text, &total.params)?
            .first()
            .map_or(0, |row| river::count(row, "n"))
    };
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    // Phase 2: hydrate only the returned page rows.
    let mut hydrated = reader.hydrate_ids(&picked_ids)?;
    let hits: Vec<Item> = picked_ids
        .into_iter()
        .filter_map(|id| hydrated.remove(&id))
        .collect();
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let ids: Vec<String> = hits.iter().map(|hit| hit.node.id.clone()).collect();
    let incoming = reader.links_in(&ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let variants = reader.variants_of(&ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let mut extensions = file_extensions(&reader, &ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let holders = shown_in(&reader, parsed, scope.as_ref(), &ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    // Of a topic's list: the module of each, and which of them it contains; what
    // else is in it carries its tag.
    let topic = scope.as_ref().map(|scope| &scope.collection);
    let (mut modules, contained) =
        match topic.filter(|topic| parsed.direct && topic.node.tag.is_some()) {
            Some(topic) => {
                let own = holders_in(&reader, &json!([topic.id()]).to_string(), &ids)?;
                (reader.modules(&ids)?, Some(own))
            }
            None => (HashMap::new(), None),
        };
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let root = reader.root()?;
    let distinct_holders: Vec<&Item> = {
        let mut seen: HashSet<&str> = HashSet::new();
        hits.iter()
            .filter_map(|hit| holders.get(hit.id()))
            .filter(|h| seen.insert(h.id()))
            .collect()
    };
    let Some(mut holder_paths) = reader.paths_until(root.as_ref(), &distinct_holders, until)?
    else {
        return Ok(None);
    };
    let mut groups: Vec<GraphFindGroupVm> = Vec::new();
    let mut at: HashMap<Option<String>, usize> = HashMap::new();
    for hit in hits {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        let holder = holders.get(hit.id());
        let key = holder.map(|h| h.node.id.clone());
        let index = match at.get(&key) {
            Some(index) => *index,
            None => {
                let path: Vec<GraphRiverNodeVm> = match holder {
                    Some(holder) => holder_paths
                        .remove(holder.id())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|item| item.node)
                        .collect(),
                    None => Vec::new(),
                };
                groups.push(GraphFindGroupVm {
                    collection: holder.map(|h| h.node.clone()),
                    path,
                    hits: Vec::new(),
                });
                at.insert(key, groups.len() - 1);
                groups.len() - 1
            }
        };
        groups[index].hits.push(GraphFindHitVm {
            incoming: incoming.get(hit.id()).copied().unwrap_or(0),
            variants: variants.get(hit.id()).copied(),
            file_extension: extensions.remove(hit.id()),
            module: modules.remove(hit.id()),
            tagged: contained
                .as_ref()
                .is_some_and(|contained| !contained.contains_key(hit.id())),
            node: hit.node,
        });
    }
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    Ok(Some(GraphFindVm {
        ok: true,
        domain: source.database.clone(),
        revision,
        groups,
        count,
        next: more.then(|| parsed.offset.saturating_add(parsed.limit).to_string()),
    }))
}

/// The collection a search goes under, which must be an active one here.
pub(crate) fn scope(reader: &Reader<'_>, parsed: &Parsed) -> Result<Option<Scope>, RiverError> {
    let Some(id) = &parsed.collection else {
        return Ok(None);
    };
    let collection = reader.node(id)?.filter(Item::collection);
    let collection = collection.ok_or(RiverError::Unknown)?;
    let under = match parsed.direct {
        true => String::new(),
        false => under(reader, &collection)?,
    };
    Ok(Some(Scope { collection, under }))
}

/// The collection each of `ids`, hits of `parsed`, is shown in.
fn shown_in(
    reader: &Reader<'_>,
    parsed: &Parsed,
    scope: Option<&Scope>,
    ids: &[String],
) -> Result<HashMap<String, Item>, RiverError> {
    Ok(match scope {
        // A collection's direct members: every hit is its member.
        Some(Scope { collection, .. }) if parsed.direct => ids
            .iter()
            .map(|id| (id.clone(), collection.clone()))
            .collect(),
        // Under a collection: a holder inside the scope, else the first.
        Some(scope) => {
            let mut inside = holders_in(reader, &scope.under, ids)?;
            let outside: Vec<String> = ids
                .iter()
                .filter(|id| !inside.contains_key(*id))
                .cloned()
                .collect();
            for (child, holder) in reader.holders(&outside)? {
                inside.entry(child).or_insert(holder);
            }
            inside
        }
        None => reader.holders(ids)?,
    })
}

/// How many ids one statement is given.
const AMONG: usize = 500;

/// Those of `ids` that are nodes `parsed` lets through under `scope`, stopping
/// early with `Ok(None)` when `until` has passed.
pub(crate) fn among(
    reader: &Reader<'_>,
    parsed: &Parsed,
    scope: Option<&Scope>,
    ids: &[String],
    until: Option<&Until>,
) -> Result<Option<HashSet<String>>, RiverError> {
    let from = body(reader, parsed, scope, false, false);
    let mut through = HashSet::with_capacity(ids.len());
    for part in ids.chunks(AMONG) {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        let mut sql = Sql::default();
        sql.push("SELECT DISTINCT n.id AS id", []);
        sql.push(&from.text, from.params.iter().cloned());
        sql.push(
            " AND n.id IN (SELECT value FROM json_each(?))",
            [json!(json!(part).to_string())],
        );
        let rows = reader.query(&sql.text, &sql.params)?;
        through.extend(rows.iter().filter_map(|row| river::text(row, "id")));
    }
    Ok(Some(through))
}

/// The nodes `ids`, hits of `parsed` under `scope`, with where each sits.
/// Returns `Ok(None)` when `until` has passed.
pub(crate) fn placed(
    reader: &Reader<'_>,
    parsed: &Parsed,
    scope: Option<&Scope>,
    ids: &[String],
    until: Option<&Until>,
) -> Result<Option<HashMap<String, GraphPlacedNodeVm>>, RiverError> {
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    if ids.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    let node_sql = reader.node_sql()?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {node_sql} FROM kg_nodes n WHERE n.graph = ? AND {ACTIVE} AND n.id IN ({})",
        river::placeholders(ids.len())
    );
    let params: Vec<Value> = std::iter::once(json!(reader.domain))
        .chain(river::ids(ids))
        .collect();
    let nodes = reader.items(&reader.query(&sql, &params)?);
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let holders = shown_in(reader, parsed, scope, ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let incoming = reader.links_in(ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let mut extensions = file_extensions(reader, ids)?;
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    let root = reader.root()?;
    let distinct_holders: Vec<&Item> = {
        let mut seen: HashSet<&str> = HashSet::new();
        nodes
            .iter()
            .filter_map(|item| holders.get(item.id()))
            .filter(|h| seen.insert(h.id()))
            .collect()
    };
    let Some(holder_paths) = reader.paths_until(root.as_ref(), &distinct_holders, until)? else {
        return Ok(None);
    };
    let paths: HashMap<&str, Vec<GraphRiverNodeVm>> = holder_paths
        .iter()
        .map(|(id, items)| {
            (
                id.as_str(),
                items.iter().map(|item| item.node.clone()).collect(),
            )
        })
        .collect();
    let mut placed = HashMap::with_capacity(nodes.len());
    for item in nodes {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        let holder = holders.get(item.id());
        placed.insert(
            item.node.id.clone(),
            GraphPlacedNodeVm {
                incoming: incoming.get(item.id()).copied().unwrap_or(0),
                file_extension: extensions.remove(item.id()),
                collection: holder.map(|holder| holder.node.clone()),
                path: holder
                    .and_then(|holder| paths.get(holder.id()).cloned())
                    .unwrap_or_default(),
                node: item.node,
            },
        );
    }
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    Ok(Some(placed))
}

/// A display title often drops the extension. Look up only this page's live
/// files, in one local read. A graph-only replica still answers the search.
/// Neither the path nor the original filename goes onto the wire.
fn file_extensions(
    reader: &Reader<'_>,
    ids: &[String],
) -> Result<HashMap<String, String>, RiverError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT r.node_id, f.name FROM kg_file_refs r \
         JOIN files_entries f ON f.domain = r.graph AND f.id = r.entry_id \
         WHERE r.graph = ? AND r.node_kind = 'Resource' \
         AND f.kind = 'file' AND f.lifecycle = 'live' AND r.node_id IN ({}) \
         ORDER BY r.node_id, r.entry_id",
        river::placeholders(ids.len())
    );
    let mut params = vec![json!(reader.domain)];
    params.extend(river::ids(ids));
    let mut rows = match reader.query(&sql, &params) {
        Ok(rows) => rows,
        Err(ui::ReadError::NotHere) => return Ok(HashMap::new()),
        Err(error) => return Err(error.into()),
    };
    // Match the inspector's entry order, even if the first live file has no suffix.
    rows.dedup_by(|a, b| a.get("node_id") == b.get("node_id"));
    Ok(rows
        .iter()
        .filter_map(|row| {
            let extension = extension_of(row.get("name")?.as_str()?)?;
            Some((river::text(row, "node_id")?, extension))
        })
        .collect())
}

/// The lowercase extension of a file called `name`; `page` for a page of
/// Keeperbook (`*.page.html`), whose node is called as the page is, so that
/// nothing else in a row says what it is. A hidden basename or an arbitrary
/// suffix is not a format hint.
pub(crate) fn extension_of(name: &str) -> Option<String> {
    if keeper_files_api::names::is_page(name) {
        return Some("page".to_owned());
    }
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty()
        && (1..=12).contains(&ext.len())
        && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
    .then(|| ext.to_ascii_lowercase())
}

/// Each of `ids`' holder among the collections `under` lists: the active
/// collection holding it by an active `contains` edge, the earliest order key
/// first, then title, id.
fn holders_in(
    reader: &Reader<'_>,
    under: &str,
    ids: &[String],
) -> Result<HashMap<String, Item>, RiverError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let node_sql = reader.node_sql()?;
    let sql = format!(
        "SELECT e.to_id AS child, {node_sql}, \
           MIN(json_extract(e.properties, '$.order_key')) AS order_key \
         FROM kg_edges e CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.from_id \
         WHERE e.graph = ? AND e.type = 'contains' AND e.lifecycle = 'active' \
         AND n.kind = 'Collection' AND {ACTIVE} \
         AND +e.from_id IN (SELECT value FROM json_each(?)) AND e.to_id IN ({}) \
         GROUP BY e.to_id, n.id \
         ORDER BY e.to_id, order_key IS NULL, order_key, n.title, n.id",
        river::placeholders(ids.len())
    );
    let params: Vec<Value> = [json!(reader.domain), json!(under)]
        .into_iter()
        .chain(river::ids(ids))
        .collect();
    let mut out = HashMap::new();
    for row in reader.query(&sql, &params)? {
        if let (Some(child), Some(item)) =
            (river::text(&row, "child"), Item::of(&row, reader.domain))
        {
            out.entry(child).or_insert(item);
        }
    }
    Ok(out)
}
