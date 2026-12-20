//! Story 117.5's two walking reads, `graph.outline` and `graph.neighbours`: their params, their page envelope `{rows, after, no_root}` and the page bound every answer keeps.

use std::fmt;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::vocabulary::stored_edge_type;
use crate::{is_ulid, Refusal, CONTRACT_VERSION};

mod row;

pub use row::{
    parse_row, EdgeDirection, EntryLifecycle, Generated, GeneratedField, Locator, WalkEdge,
    WalkNode, WalkRow, Withheld,
};

/// Method name for `graph.outline`.
pub const OUTLINE: &str = "graph.outline";

/// Method name for `graph.neighbours`.
pub const NEIGHBOURS: &str = "graph.neighbours";

/// Maximum UTF-8 byte length of a canonical page envelope, cursor included.
pub const MAX_PAGE_BYTES: usize = 1_048_576;

/// Maximum UTF-8 byte length of a node description in walking reads.
pub const MAX_DESCRIPTION_BYTES: usize = 512;

/// Maximum number of tags carried by a walking-read row.
pub const MAX_TAGS: usize = 32;

/// Valid depth range for `graph.outline`.
pub const OUTLINE_DEPTH: RangeInclusive<u32> = 1..=8;

/// Default depth for `graph.outline`.
pub const DEFAULT_OUTLINE_DEPTH: u32 = 2;

/// Valid row limit range for `graph.outline`.
pub const OUTLINE_LIMIT: RangeInclusive<u32> = 1..=500;

/// Default row limit for `graph.outline`.
pub const DEFAULT_OUTLINE_LIMIT: u32 = 100;

/// Valid row limit range for `graph.neighbours`.
pub const NEIGHBOURS_LIMIT: RangeInclusive<u32> = 1..=200;

/// Default row limit for `graph.neighbours`.
pub const DEFAULT_NEIGHBOURS_LIMIT: u32 = 50;

/// Synthetic edge type name for tag membership in `graph.neighbours`.
pub const HAS_TAG: &str = "HAS_TAG";

/// Edge traversal direction for `graph.neighbours`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Outgoing edges from the subject.
    Out,
    /// Incoming edges into the subject.
    In,
    /// Edges in either direction.
    #[default]
    Both,
}

/// Subject selector for `graph.neighbours`: either a node ULID or a tag name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject<'a> {
    /// Neighbours of a node identified by its ULID.
    Node(&'a str),
    /// Nodes carrying a given tag text.
    Tag(&'a str),
}

/// Builds validated request params for `graph.outline`.
///
/// # Errors
///
/// Returns [`Refusal::InvalidChange`] if `collection` is not a ULID, `depth` or `limit` is out of range, or `after` is empty.
pub fn outline_params(
    context_id: Option<&str>,
    collection: Option<&str>,
    depth: u32,
    after: Option<&str>,
    limit: u32,
) -> Result<Value, Refusal> {
    if collection.is_some_and(|id| !is_ulid(id))
        || !OUTLINE_DEPTH.contains(&depth)
        || !OUTLINE_LIMIT.contains(&limit)
        || after.is_some_and(str::is_empty)
    {
        return Err(Refusal::InvalidChange);
    }

    Ok(json!({
        "version": CONTRACT_VERSION,
        "context_id": context_id,
        "collection": collection,
        "depth": depth,
        "after": after,
        "limit": limit,
    }))
}

/// Builds validated request params for `graph.neighbours`.
///
/// # Errors
///
/// Returns [`Refusal::InvalidChange`] if `subject`, any entry in `types`, `after`, or `limit` violates the contract.
pub fn neighbours_params(
    context_id: Option<&str>,
    subject: Subject<'_>,
    direction: Direction,
    types: &[String],
    after: Option<&str>,
    limit: u32,
) -> Result<Value, Refusal> {
    match subject {
        Subject::Node(id) => {
            if !is_ulid(id) {
                return Err(Refusal::InvalidChange);
            }
        }
        Subject::Tag(text) => {
            if text.is_empty() || text.len() > 256 || text.chars().any(char::is_control) {
                return Err(Refusal::InvalidChange);
            }
        }
    }

    for edge_type in types {
        if edge_type != HAS_TAG && stored_edge_type(edge_type).is_err() {
            return Err(Refusal::InvalidChange);
        }
    }

    if !NEIGHBOURS_LIMIT.contains(&limit) || after.is_some_and(str::is_empty) {
        return Err(Refusal::InvalidChange);
    }

    let mut params = Map::new();
    params.insert("version".to_owned(), json!(CONTRACT_VERSION));
    params.insert("context_id".to_owned(), json!(context_id));
    match subject {
        Subject::Node(id) => {
            params.insert("node".to_owned(), json!(id));
        }
        Subject::Tag(text) => {
            params.insert("tag".to_owned(), json!(text));
        }
    }
    params.insert("direction".to_owned(), json!(direction));
    if !types.is_empty() {
        params.insert("types".to_owned(), json!(types));
    }
    params.insert("after".to_owned(), json!(after));
    params.insert("limit".to_owned(), json!(limit));

    Ok(Value::Object(params))
}

/// Canonical page envelope returned by walking reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    /// Page rows in canonical order.
    pub rows: Vec<Map<String, Value>>,
    /// Opaque resume cursor, or `None` when no further rows remain.
    pub after: Option<String>,
    /// Whether the requested root collection does not exist.
    pub no_root: bool,
}

/// UTF-8 bytes of `value`'s compact JSON (`serde_json::to_string`; byte length is independent of key order).
#[must_use]
pub fn canonical_len(value: &impl Serialize) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |text| text.len())
}

/// Error returned when a row cannot fit inside `MAX_PAGE_BYTES` or cannot serialize as a JSON object.
#[derive(Debug, PartialEq, Eq)]
pub struct Unpageable;

impl fmt::Display for Unpageable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unpageable_row")
    }
}

impl std::error::Error for Unpageable {}

/// Encodes a bounded page envelope from remaining `items`, keeping the canonical JSON within `MAX_PAGE_BYTES`.
///
/// # Errors
///
/// Returns [`Unpageable`] if a row fails to serialize as a JSON object or even a single row exceeds `MAX_PAGE_BYTES`.
pub fn encode_page<T: Serialize>(
    items: &[T],
    limit: usize,
    no_root: bool,
    exclusive: impl Fn(usize) -> String,
    inclusive: impl Fn(usize) -> String,
) -> Result<Page, Unpageable> {
    if no_root || items.is_empty() {
        return Ok(Page {
            rows: Vec::new(),
            after: None,
            no_root,
        });
    }

    let n = limit.min(items.len());
    if n == 0 {
        return Err(Unpageable);
    }

    let empty = Page {
        rows: Vec::new(),
        after: None,
        no_root,
    };
    let base = canonical_len(&empty).saturating_sub(4);

    let mut rows = Vec::new();
    let mut prefix = vec![0usize];
    let mut sum = 0usize;

    for item in &items[..n] {
        let Value::Object(row) = serde_json::to_value(item).map_err(|_| Unpageable)? else {
            return Err(Unpageable);
        };
        let len = canonical_len(&row);
        sum = sum.saturating_add(len);
        if sum > MAX_PAGE_BYTES {
            break;
        }
        rows.push(row);
        prefix.push(sum);
    }

    let fits = |k: usize, after: &Option<String>| -> bool {
        let rows_bytes = prefix.get(k).copied().unwrap_or(usize::MAX);
        let commas = k.saturating_sub(1);
        let total = base
            .saturating_add(rows_bytes)
            .saturating_add(commas)
            .saturating_add(canonical_len(after));
        total <= MAX_PAGE_BYTES
    };

    if rows.len() == n {
        let after = if n == items.len() {
            None
        } else {
            Some(exclusive(n - 1))
        };
        if fits(n, &after) {
            return Ok(Page {
                rows,
                after,
                no_root,
            });
        }
    }

    let start = rows.len().min(n - 1);
    for k in (1..=start).rev() {
        let after = Some(inclusive(k));
        if fits(k, &after) {
            rows.truncate(k);
            return Ok(Page {
                rows,
                after,
                no_root,
            });
        }
    }

    Err(Unpageable)
}

/// Validates and decodes a walking-read response row into a bounded [`Page`].
///
/// # Errors
///
/// Returns [`Refusal::UnsupportedVersion`] if `rows` does not contain a single valid [`Page`] within `limit` and `MAX_PAGE_BYTES`, or if any of its rows is not a [`WalkRow`] ([`parse_row`]).
pub fn decode_page(limit: u32, rows: Vec<Map<String, Value>>) -> Result<Page, Refusal> {
    let mut iter = rows.into_iter();
    let (Some(row), None) = (iter.next(), iter.next()) else {
        return Err(Refusal::UnsupportedVersion);
    };

    if canonical_len(&row) > MAX_PAGE_BYTES {
        return Err(Refusal::UnsupportedVersion);
    }

    let page: Page =
        serde_json::from_value(Value::Object(row)).map_err(|_| Refusal::UnsupportedVersion)?;

    let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);
    if page.rows.len() > limit_usize {
        return Err(Refusal::UnsupportedVersion);
    }

    if page.no_root && (!page.rows.is_empty() || page.after.is_some()) {
        return Err(Refusal::UnsupportedVersion);
    }

    if page.after.as_deref().is_some_and(str::is_empty) {
        return Err(Refusal::UnsupportedVersion);
    }
    if page.rows.iter().any(|row| parse_row(row).is_err()) {
        return Err(Refusal::UnsupportedVersion);
    }

    Ok(page)
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map, Value};

    use super::{
        decode_page, encode_page, neighbours_params, outline_params, Direction, Subject,
        Unpageable, DEFAULT_NEIGHBOURS_LIMIT, DEFAULT_OUTLINE_DEPTH, DEFAULT_OUTLINE_LIMIT,
        MAX_PAGE_BYTES, NEIGHBOURS_LIMIT, OUTLINE_DEPTH, OUTLINE_LIMIT,
    };
    use crate::Refusal;

    #[test]
    fn params_refuse_out_of_range_depth_and_limit() {
        assert!(matches!(
            outline_params(
                None,
                None,
                *OUTLINE_DEPTH.start() - 1,
                None,
                DEFAULT_OUTLINE_LIMIT
            ),
            Err(Refusal::InvalidChange)
        ));
        assert!(matches!(
            outline_params(
                None,
                None,
                *OUTLINE_DEPTH.end() + 1,
                None,
                DEFAULT_OUTLINE_LIMIT
            ),
            Err(Refusal::InvalidChange)
        ));
        assert!(matches!(
            outline_params(
                None,
                None,
                DEFAULT_OUTLINE_DEPTH,
                None,
                *OUTLINE_LIMIT.start() - 1
            ),
            Err(Refusal::InvalidChange)
        ));
        assert!(matches!(
            outline_params(
                None,
                None,
                DEFAULT_OUTLINE_DEPTH,
                None,
                *OUTLINE_LIMIT.end() + 1
            ),
            Err(Refusal::InvalidChange)
        ));
        assert!(matches!(
            neighbours_params(
                None,
                Subject::Tag("topic"),
                Direction::Both,
                &[],
                None,
                *NEIGHBOURS_LIMIT.start() - 1,
            ),
            Err(Refusal::InvalidChange)
        ));
        assert!(matches!(
            neighbours_params(
                None,
                Subject::Tag("topic"),
                Direction::Both,
                &[],
                None,
                *NEIGHBOURS_LIMIT.end() + 1,
            ),
            Err(Refusal::InvalidChange)
        ));
    }

    #[test]
    fn neighbours_params_refuses_empty_tag_and_unknown_reserved_type() {
        assert!(matches!(
            neighbours_params(
                None,
                Subject::Tag(""),
                Direction::Both,
                &[],
                None,
                DEFAULT_NEIGHBOURS_LIMIT,
            ),
            Err(Refusal::InvalidChange)
        ));
        assert!(matches!(
            neighbours_params(
                None,
                Subject::Tag("topic"),
                Direction::Both,
                &["Tag".to_owned()],
                None,
                DEFAULT_NEIGHBOURS_LIMIT,
            ),
            Err(Refusal::InvalidChange)
        ));
    }

    #[test]
    fn encode_page_returns_unpageable_for_oversized_row() {
        let items = [json!({ "body": "a".repeat(MAX_PAGE_BYTES) })];
        let result = encode_page(
            &items,
            10,
            false,
            |i| format!("ex:{i}"),
            |i| format!("in:{i}"),
        );
        assert_eq!(result, Err(Unpageable));
    }

    #[test]
    fn decode_page_refuses_rows_exceeding_limit() {
        let mut envelope = Map::new();
        envelope.insert("rows".to_owned(), json!([{ "id": 1 }, { "id": 2 }]));
        envelope.insert("after".to_owned(), Value::Null);
        envelope.insert("no_root".to_owned(), Value::Bool(false));

        assert!(matches!(
            decode_page(1, vec![envelope]),
            Err(Refusal::UnsupportedVersion)
        ));
    }
}
