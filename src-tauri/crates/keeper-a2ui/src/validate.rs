//! The one enforcement point for A2UI payloads (A2UI/AD-6): pure checks of
//! ids, pointers, strings, slots, the `keeper:a2ui/v1` and `keeper:graph/v1`
//! catalogs and the `a2ui*` bounds, each refusing with a
//! `keeper_a2ui_api::reason` constant.
//!
//! Component names, properties, functions and input bindings are read only
//! from the compiled catalog files (INV-1); numbers only from [`LIMITS`] and
//! the catalogs' schemas. One [`Validator`] per catalog, chosen by the
//! definition's catalog id. A graph catalog's *reference* components, the
//! ones v1 lacks, show only what keeper resolves (INV-12): one carrying its
//! own `label` or `title`, or an array past its schema's `maxItems`, is
//! refused `a2ui_definition` before the schema runs.

use std::collections::BTreeSet;
use std::sync::{LazyLock, OnceLock};

use keeper_a2ui_api::{reason, Catalog, CATALOG_ID, GRAPH_CATALOG_ID, LIMITS};
use serde_json::{Map, Value};

use crate::codec::{lookup, segments, PointerError, STATE_ROOT};
use crate::error::A2uiError;

/// Keys and pointer segments that would reach a JavaScript prototype.
const FORBIDDEN: &[&str] = &["__proto__", "constructor", "prototype"];

/// The prefix of every input binding (A2UI/AD-5).
const DRAFT_PREFIX: &str = "/draft/";

/// The Crockford base32 alphabet of a ULID.
const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A compiled schema, or why it did not compile.
type Compiled = Result<jsonschema::Validator, String>;

/// One catalog and its closed component schema, compiled once per process
/// on first use (a compile is slow).
pub(crate) struct Validator {
    catalog: Catalog,
    /// The catalog's components `keeper:a2ui/v1` lacks: the reference
    /// components of `keeper:graph/v1`, none for v1 itself.
    references: BTreeSet<String>,
    /// `#/$defs/anyComponent` of the catalog's schema: every component of
    /// the catalog, each composing `ComponentCommon` under
    /// `unevaluatedProperties: false`, so an unknown property, `@metadata`, a
    /// `@catalogId` naming another catalog or a legacy bare mixin is refused.
    any_component: OnceLock<Compiled>,
}

/// Every catalog this build draws, each with its validator.
pub(crate) struct Validators {
    v1: Validator,
    graph: Validator,
}

impl Validators {
    fn load() -> Result<Self, String> {
        let v1 = Catalog::v1().map_err(|e| e.to_string())?;
        let graph = Catalog::graph_v1().map_err(|e| e.to_string())?;
        if v1.catalog_id != CATALOG_ID || graph.catalog_id != GRAPH_CATALOG_ID {
            return Err("a catalog file names another catalog id".to_owned());
        }
        let references = graph
            .components
            .iter()
            .filter(|name| !v1.has_component(name))
            .cloned()
            .collect();
        Ok(Self {
            v1: Validator::new(v1, BTreeSet::new()),
            graph: Validator::new(graph, references),
        })
    }

    /// The validator of the catalog `catalog_id` names, when this build
    /// draws it.
    pub(crate) fn by_id(&self, catalog_id: &str) -> Option<&Validator> {
        if catalog_id == CATALOG_ID {
            Some(&self.v1)
        } else if catalog_id == GRAPH_CATALOG_ID {
            Some(&self.graph)
        } else {
            None
        }
    }

    /// The catalog `catalog_id` names, when this build draws it.
    pub(crate) fn catalog(&self, catalog_id: &str) -> Option<&Catalog> {
        self.by_id(catalog_id).map(Validator::catalog)
    }
}

static VALIDATORS: LazyLock<Result<Validators, String>> = LazyLock::new(Validators::load);

/// The process's validators, one per catalog.
pub(crate) fn validators() -> Result<&'static Validators, A2uiError> {
    VALIDATORS
        .as_ref()
        .map_err(|e| A2uiError::internal(format!("the a2ui catalogs do not load: {e}")))
}

/// The `keeper:a2ui/v1` validator.
#[cfg(test)]
pub(crate) fn validator() -> Result<&'static Validator, A2uiError> {
    Ok(&validators()?.v1)
}

/// The `keeper:a2ui/v1` catalog this build was compiled with: its digest
/// and history.
#[cfg(test)]
pub(crate) fn catalog() -> Result<&'static Catalog, A2uiError> {
    Ok(&validator()?.catalog)
}

/// The prefixes of keeper's own catalog ids, each followed by `v<N>`.
const CATALOG_ID_PREFIXES: [&str; 2] = ["keeper:a2ui/v", "keeper:graph/v"];

/// `^keeper:(a2ui|graph)/v[1-9][0-9]{0,5}$` with N above 1: a later
/// catalog of keeper's own, which a newer keeper may draw from (E03-REQ-33).
/// Any other id is no catalog of keeper's and stays refused
/// (`a2ui_not_in_catalog`).
pub(crate) fn newer_catalog_id(id: &str) -> bool {
    CATALOG_ID_PREFIXES.iter().any(|prefix| {
        let Some(version) = id.strip_prefix(prefix) else {
            return false;
        };
        let bytes = version.as_bytes();
        (1..=6).contains(&bytes.len())
            && bytes[0] != b'0'
            && bytes.iter().all(u8::is_ascii_digit)
            && version != "1"
    })
}

/// A slot id's grammar, as `keeper-runtime`'s contributions check
/// (`valid_slot_id`) reads one a module declares (RJ/AD-7):
/// `<host module>/<place>/v<n>`, the host `^[a-z][a-z0-9]*$`, the place
/// any non-empty text without `/`, the version `v` and one or more ASCII
/// digits, at most `a2uiStringMaxBytes` in all (`a2ui_slot` otherwise). Whether a module declares it is the upsert's
/// question.
pub(crate) fn slot_id(id: &str) -> Result<(), A2uiError> {
    let refused = || {
        refuse(
            reason::SLOT,
            "a slot is <host module>/<place>/v<n>, declared by a module",
        )
    };
    if u64::try_from(id.len()).unwrap_or(u64::MAX) > LIMITS.string_max_bytes {
        return Err(refused());
    }
    let mut parts = id.split('/');
    let (Some(host), Some(place), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(refused());
    };
    let host_ok = host.starts_with(|c: char| c.is_ascii_lowercase())
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let place_ok = !place.is_empty();
    let version_ok = version
        .strip_prefix('v')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    if host_ok && place_ok && version_ok {
        Ok(())
    } else {
        Err(refused())
    }
}

/// A definition's recorded catalog digest: SHA-256, 64 lowercase hex
/// characters (`a2ui_definition` otherwise).
pub(crate) fn catalog_digest(digest: &str) -> Result<(), A2uiError> {
    let well_formed = digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if well_formed {
        Ok(())
    } else {
        Err(refuse(
            reason::DEFINITION,
            "a catalog digest is 64 lowercase hex characters",
        ))
    }
}

/// A definition holds at most `a2uiMaxComponents` components.
pub(crate) fn component_count(components: &[Map<String, Value>]) -> Result<(), A2uiError> {
    if u64::try_from(components.len()).unwrap_or(u64::MAX) > LIMITS.max_components {
        return Err(refuse(
            reason::COMPONENTS,
            "more components than a2uiMaxComponents",
        ));
    }
    Ok(())
}

/// Where in a component the schema failed: its JSON pointer, `/` for the
/// component itself.
fn instance_pointer(pointer: &str) -> &str {
    if pointer.is_empty() {
        "/"
    } else {
        pointer
    }
}

fn refuse(reason: &'static str, message: impl Into<String>) -> A2uiError {
    A2uiError::refuse(reason, message)
}

/// A string's bytes against `a2uiStringMaxBytes`.
fn string_length(text: &str) -> Result<(), A2uiError> {
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > LIMITS.string_max_bytes {
        return Err(refuse(
            reason::STRING_LENGTH,
            "a string is longer than a2uiStringMaxBytes",
        ));
    }
    Ok(())
}

fn forbidden(segment: &str) -> bool {
    FORBIDDEN.contains(&segment)
}

/// Every segment of a binding pointer, absolute or relative, decoded
/// where it can be.
fn pointer_is_safe(pointer: &str) -> bool {
    pointer.split('/').all(|raw| {
        let decoded = raw.replace("~1", "/").replace("~0", "~");
        !forbidden(raw) && !forbidden(&decoded)
    })
}

/// Walk `value`: no forbidden key, no string past the bound, and, when
/// `bindings`, no forbidden segment in an `@path` or `path` pointer.
pub(crate) fn scan(value: &Value, bindings: bool) -> Result<(), A2uiError> {
    match value {
        Value::String(text) => string_length(text),
        Value::Array(items) => items.iter().try_for_each(|item| scan(item, bindings)),
        Value::Object(map) => scan_map(map, bindings),
        _ => Ok(()),
    }
}

pub(crate) fn scan_map(map: &Map<String, Value>, bindings: bool) -> Result<(), A2uiError> {
    for (key, value) in map {
        if forbidden(key) {
            return Err(refuse(
                reason::FORBIDDEN_SEGMENT,
                format!("the key {key} is forbidden"),
            ));
        }
        string_length(key)?;
        if bindings && (key == "@path" || key == "path") {
            if let Value::String(pointer) = value {
                if !pointer_is_safe(pointer) {
                    return Err(refuse(
                        reason::FORBIDDEN_SEGMENT,
                        "a pointer with a forbidden segment",
                    ));
                }
            }
        }
        scan(value, bindings)?;
    }
    Ok(())
}

/// How many containers a definition's stored document holds around each
/// component: the envelope object and its `components` array.
pub(crate) const COMPONENT_DEPTH: u64 = 2;

/// `map`, an object under `above` containers of its JSON cell, nests at
/// most `a2uiJsonMaxDepth` containers in all: syncular refuses a deeper
/// cell (a definition, an action's context), so a store refuses it first.
/// Walks no deeper than the bound.
pub(crate) fn json_depth(map: &Map<String, Value>, above: u64) -> Result<(), A2uiError> {
    fn deeper(value: &Value, above: u64) -> bool {
        let children: Box<dyn Iterator<Item = &Value>> = match value {
            Value::Array(items) => Box::new(items.iter()),
            Value::Object(map) => Box::new(map.values()),
            _ => return false,
        };
        let depth = above + 1;
        depth > LIMITS.json_max_depth || children.into_iter().any(|child| deeper(child, depth))
    }
    let depth = above + 1;
    if depth > LIMITS.json_max_depth || map.values().any(|value| deeper(value, depth)) {
        return Err(refuse(
            reason::JSON_DEPTH,
            "JSON nested deeper than a2uiJsonMaxDepth containers",
        ));
    }
    Ok(())
}

/// `^[a-z][a-z0-9_]{2,55}$`.
pub(crate) fn surface_id(id: &str) -> Result<(), A2uiError> {
    let bytes = id.as_bytes();
    let well_formed = (3..=56).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
    if well_formed {
        Ok(())
    } else {
        Err(refuse(
            reason::SURFACE_ID,
            "a surface id is ^[a-z][a-z0-9_]{2,55}$",
        ))
    }
}

/// A UAX #31 identifier (a leading `_` allowed).
fn component_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || unicode_ident::is_xid_start(c))
        && chars.all(unicode_ident::is_xid_continue)
}

/// A pointer a patch or a read may name: `/state` or under it, RFC 6901,
/// no forbidden segment. Its decoded segments, `state` first.
pub(crate) fn state_pointer(pointer: &str) -> Result<Vec<String>, A2uiError> {
    let outside = || refuse(reason::OUTSIDE_STATE, "a data-model path outside /state");
    if pointer != "/state" && !pointer.starts_with("/state/") {
        return Err(outside());
    }
    let decoded = segments(pointer).map_err(|e| {
        refuse(
            reason::PATH,
            match e {
                PointerError::EmptySegment => "a pointer with an empty segment",
                PointerError::BadEscape => "a pointer with a bad ~ escape",
                PointerError::NoSlash => "a pointer that does not start with /",
            },
        )
    })?;
    if decoded.iter().any(|segment| forbidden(segment)) {
        return Err(refuse(
            reason::FORBIDDEN_SEGMENT,
            "a pointer with a forbidden segment",
        ));
    }
    Ok(decoded)
}

/// An `a2ui.action_poll` cursor: the decimal sequence number of the last
/// action read.
pub(crate) fn cursor(cursor: &str) -> Result<u64, A2uiError> {
    let digits = !cursor.is_empty() && cursor.bytes().all(|b| b.is_ascii_digit());
    digits
        .then(|| cursor.parse::<u64>().ok())
        .flatten()
        .ok_or_else(|| refuse(reason::CURSOR, "a cursor is a decimal sequence number"))
}

/// A 26-character Crockford ULID.
pub(crate) fn action_id(id: &str) -> Result<(), A2uiError> {
    let bytes = id.as_bytes();
    let ulid = bytes.len() == 26 && bytes[0] <= b'7' && bytes.iter().all(|b| CROCKFORD.contains(b));
    if ulid {
        Ok(())
    } else {
        Err(refuse(reason::ACTION, "an action id is a ULID"))
    }
}

/// `/state`'s bytes and every template's items, after a change.
pub(crate) fn post_state(
    state: &Map<String, Value>,
    components: &[Map<String, Value>],
) -> Result<(), A2uiError> {
    let bytes = serde_json::to_vec(state).map_err(|e| A2uiError::internal(e.to_string()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > LIMITS.state_max_bytes {
        return Err(refuse(
            reason::STATE_BYTES,
            "/state is larger than a2uiStateMaxBytes",
        ));
    }
    let state = Value::Object(state.clone());
    let too_many = || {
        refuse(
            reason::TEMPLATE_ITEMS,
            "a template renders more than a2uiTemplateMaxItems items",
        )
    };
    for component in components {
        let Some(Value::Object(template)) = component.get("children") else {
            continue;
        };
        let Some(Value::String(path)) = template.get("path") else {
            continue;
        };
        // A relative path (a template inside a templated row) can reach any
        // array, so every array of `/state` takes the bound.
        if !path.starts_with('/') {
            if longest_array(&state) > LIMITS.template_max_items {
                return Err(too_many());
            }
            continue;
        }
        let Ok(decoded) = segments(path) else {
            continue;
        };
        let Some((STATE_ROOT, under)) = decoded.split_first().map(|(r, u)| (r.as_str(), u)) else {
            continue;
        };
        if let Some(Value::Array(items)) = lookup(&state, under) {
            if u64::try_from(items.len()).unwrap_or(u64::MAX) > LIMITS.template_max_items {
                return Err(too_many());
            }
        }
    }
    Ok(())
}

/// The length of the longest array anywhere in `value`.
fn longest_array(value: &Value) -> u64 {
    match value {
        Value::Array(items) => items
            .iter()
            .map(longest_array)
            .fold(u64::try_from(items.len()).unwrap_or(u64::MAX), u64::max),
        Value::Object(map) => map.values().map(longest_array).max().unwrap_or(0),
        _ => 0,
    }
}

/// Every `@call` under `value` names a catalog function, and a call that
/// names its catalog (`catalogId`, which the catalog's `FunctionCommon`
/// admits as any string, or `@catalogId`) names `catalog`'s own id.
fn calls_in_catalog(catalog: &Catalog, value: &Value) -> Result<(), A2uiError> {
    match value {
        Value::Array(items) => items.iter().try_for_each(|v| calls_in_catalog(catalog, v)),
        Value::Object(map) => {
            if let Some(call) = map.get("@call") {
                let known = call.as_str().is_some_and(|name| catalog.has_function(name));
                let elsewhere = ["catalogId", "@catalogId"]
                    .iter()
                    .filter_map(|key| map.get(*key))
                    .any(|id| id.as_str() != Some(catalog.catalog_id.as_str()));
                if !known || elsewhere {
                    return Err(refuse(
                        reason::NOT_IN_CATALOG,
                        "a function outside the definition's catalog",
                    ));
                }
            }
            map.values().try_for_each(|v| calls_in_catalog(catalog, v))
        }
        _ => Ok(()),
    }
}

/// An input's binding: `/draft/` and at least one RFC 6901 segment
/// (`INPUT_UNDER_STATE` anywhere else, `PATH` for an empty segment or a bad
/// `~` escape).
fn draft_binding(name: &str, property: &str, path: &Value) -> Result<(), A2uiError> {
    let Some(pointer) = path.as_str().filter(|p| p.starts_with(DRAFT_PREFIX)) else {
        return Err(refuse(
            reason::INPUT_UNDER_STATE,
            format!("{name}.{property} binds under /draft/"),
        ));
    };
    segments(pointer).map(|_| ()).map_err(|e| {
        refuse(
            reason::PATH,
            match e {
                PointerError::EmptySegment => "an input binding with an empty segment",
                PointerError::BadEscape => "an input binding with a bad ~ escape",
                PointerError::NoSlash => "an input binding that does not start with /",
            },
        )
    })
}

/// Encode decoded RFC 6901 segments back into their canonical pointer form.
fn encode_pointer(segs: &[String]) -> String {
    let mut out = String::new();
    for seg in segs {
        out.push('/');
        out.push_str(&seg.replace('~', "~0").replace('/', "~1"));
    }
    out
}

/// Whether `component` is marked as a secret input whose bound `/draft/...`
/// text must never be persisted to `a2ui.db`, `kept_typed`, or `*.panel.json`.
///
/// Canonical predicate shared with the frontend:
/// - explicit `secret: true` boolean property, OR
/// - `inputType`, `type`, or `variant` equal (case-insensitively) to
///   `"password"`, `"secret"`, or `"obscured"`, OR
/// - component name containing `"password"` or `"secret"` (case-insensitively).
pub(crate) fn is_secret_component(component: &Map<String, Value>) -> bool {
    if component.get("secret").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    for key in ["inputType", "type", "variant"] {
        if let Some(val) = component.get(key).and_then(Value::as_str) {
            if val.eq_ignore_ascii_case("password")
                || val.eq_ignore_ascii_case("secret")
                || val.eq_ignore_ascii_case("obscured")
            {
                return true;
            }
        }
    }
    if let Some(name) = component.get("component").and_then(Value::as_str) {
        let lower = name.to_ascii_lowercase();
        if lower.contains("password") || lower.contains("secret") {
            return true;
        }
    }
    false
}

/// Collect every canonical `/draft` or `/draft/...` `@path` pointer reachable
/// inside `value`.
fn collect_secret_paths(value: &Value, paths: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(pointer) = map.get("@path").and_then(Value::as_str) {
                if pointer == "/draft" || pointer.starts_with(DRAFT_PREFIX) {
                    if let Ok(decoded) = segments(pointer) {
                        if !decoded.is_empty() && decoded[0] == "draft" {
                            paths.insert(encode_pointer(&decoded));
                        }
                    }
                }
            }
            for child in map.values() {
                collect_secret_paths(child, paths);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_secret_paths(item, paths);
            }
        }
        _ => {}
    }
}

/// Every canonical `/draft` or `/draft/...` pointer bound by a secret-marked
/// component in `components`.
pub(crate) fn secret_draft_paths(components: &[Map<String, Value>]) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for component in components {
        if !is_secret_component(component) {
            continue;
        }
        for value in component.values() {
            collect_secret_paths(value, &mut paths);
        }
    }
    paths
}

/// Whether `component`'s action definition for `event_name` references any
/// `/draft` or `/draft/...` pointer in its event context.
pub(crate) fn component_action_references_draft(
    component: &Map<String, Value>,
    event_name: &str,
) -> bool {
    let Some(event) = component
        .get("action")
        .and_then(Value::as_object)
        .and_then(|action| action.get("event"))
        .and_then(Value::as_object)
    else {
        return false;
    };
    if event.get("name").and_then(Value::as_str) != Some(event_name) {
        return false;
    }
    let Some(context) = event.get("context") else {
        return false;
    };
    let mut paths = BTreeSet::new();
    collect_secret_paths(context, &mut paths);
    !paths.is_empty()
}

/// Parse a canonical RFC 6901 array index (`"0"` or ASCII digits without a
/// leading zero).
fn parse_array_index(segment: &str) -> Option<usize> {
    if segment == "0" {
        return Some(0);
    }
    let bytes = segment.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    segment.parse::<usize>().ok()
}

/// Remove the nested key or array index addressed by `rest` from `value`,
/// returning `true` when a secret descendant was removed and left an empty
/// container behind.
fn remove_nested_path(value: &mut Value, rest: &[String]) -> bool {
    let Some((head, tail)) = rest.split_first() else {
        return true;
    };
    match value {
        Value::Object(map) => {
            if tail.is_empty() {
                let removed = map.remove(head).is_some();
                return removed && map.is_empty();
            }
            let prune = match map.get_mut(head) {
                Some(child) => remove_nested_path(child, tail),
                None => false,
            };
            if prune {
                map.remove(head);
                map.is_empty()
            } else {
                false
            }
        }
        Value::Array(items) => {
            let Some(index) = parse_array_index(head) else {
                return false;
            };
            let Some(item) = items.get_mut(index) else {
                return false;
            };
            if tail.is_empty() || remove_nested_path(item, tail) {
                *item = Value::Null;
                while items.last().is_some_and(Value::is_null) {
                    items.pop();
                }
                items.is_empty()
            } else {
                false
            }
        }
        _ => false,
    }
}

fn contains_array_null(value: &Value) -> bool {
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| item.is_null() || contains_array_null(item)),
        Value::Object(map) => map.values().any(contains_array_null),
        _ => false,
    }
}

fn entry_serialized_len(key: &str, value: &Value) -> Option<usize> {
    let key_len = serde_json::to_vec(key).ok()?.len();
    let val_len = serde_json::to_vec(value).ok()?.len();
    key_len.checked_add(1)?.checked_add(val_len)
}

fn entries_serialized_len(entries: &[(String, Value)]) -> Option<usize> {
    let mut total = 0usize;
    for (idx, (key, val)) in entries.iter().enumerate() {
        if idx > 0 {
            total = total.checked_add(1)?;
        }
        total = total.checked_add(entry_serialized_len(key, val)?)?;
    }
    Some(total)
}

/// Find the smallest valid pointer-map representation of `(segs, value)`,
/// promoting sparse `null`-padded arrays (and enclosing objects) to direct
/// child pointers whenever doing so strictly shrinks the serialized bytes.
fn minimal_pointer_entries(segs: &[String], value: &Value) -> Option<Vec<(String, Value)>> {
    let direct_key = encode_pointer(segs);
    let mut best = if draft_pointer(&direct_key).is_ok() {
        let cost = entry_serialized_len(&direct_key, value)?;
        Some((cost, vec![(direct_key, value.clone())]))
    } else {
        None
    };

    let expanded = match value {
        Value::Array(items)
            if items
                .iter()
                .any(|item| item.is_null() || contains_array_null(item)) =>
        {
            let mut out = Vec::new();
            let mut ok = true;
            for (idx, item) in items.iter().enumerate() {
                if item.is_null() {
                    continue;
                }
                let mut child_segs = segs.to_vec();
                child_segs.push(idx.to_string());
                match minimal_pointer_entries(&child_segs, item) {
                    Some(parts) => out.extend(parts),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            (ok && !out.is_empty()).then_some(out)
        }
        Value::Object(map) if map.values().any(contains_array_null) => {
            let mut out = Vec::new();
            let mut ok = true;
            for (child_key, child) in map {
                let mut child_segs = segs.to_vec();
                child_segs.push(child_key.clone());
                match minimal_pointer_entries(&child_segs, child) {
                    Some(parts) => out.extend(parts),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            (ok && !out.is_empty()).then_some(out)
        }
        _ => None,
    };

    if let Some(candidate) = expanded {
        if let Some(cost) = entries_serialized_len(&candidate) {
            if best.as_ref().is_none_or(|(best_cost, _)| cost < *best_cost) {
                best = Some((cost, candidate));
            }
        }
    }
    best.map(|(_, entries)| entries)
}

/// Count every `Value::Null` slot nested inside any `Value::Array` under `value`.
pub(crate) fn count_array_nulls(value: &Value) -> u64 {
    match value {
        Value::Array(items) => items.iter().fold(0_u64, |acc, item| {
            let here = u64::from(item.is_null());
            acc.saturating_add(here)
                .saturating_add(count_array_nulls(item))
        }),
        Value::Object(map) => map
            .values()
            .fold(0_u64, |acc, val| acc.saturating_add(count_array_nulls(val))),
        _ => 0,
    }
}

/// Effective byte weight of a stored or post-strip typed map: replacing any
/// JSON array element (length >= 1) with `null` (4 bytes) increases raw JSON
/// length by at most 3 bytes per array `null`, so `effective_typed_bytes` never
/// exceeds the original caller-submitted byte count.
pub(crate) fn effective_typed_bytes(raw_bytes: u64, typed: &Map<String, Value>) -> u64 {
    let array_nulls = typed
        .values()
        .fold(0_u64, |acc, val| acc.saturating_add(count_array_nulls(val)));
    raw_bytes.saturating_sub(array_nulls.saturating_mul(3))
}

/// Compact sparse `null`-padded array entries into smaller child pointer
/// entries when `null` placeholder substitution pushed `typed` past
/// `a2uiTypedMaxBytes`, while guaranteeing compaction never violates
/// `effective_typed_bytes <= a2uiTypedMaxBytes`.
fn compact_stripped_typed(typed: &mut Map<String, Value>) {
    let Ok(initial_bytes) = serde_json::to_vec(typed) else {
        return;
    };
    let mut cur_raw = u64::try_from(initial_bytes.len()).unwrap_or(u64::MAX);
    let mut cur_nulls = typed
        .values()
        .fold(0_u64, |acc, val| acc.saturating_add(count_array_nulls(val)));
    let keys: Vec<String> = typed.keys().cloned().collect();
    for key in keys {
        let Some(val) = typed.get(&key) else {
            continue;
        };
        if !contains_array_null(val) {
            continue;
        }
        let Ok(segs) = segments(&key) else {
            continue;
        };
        let Some(current_len) = entry_serialized_len(&key, val) else {
            continue;
        };
        let Some(replacement) = minimal_pointer_entries(&segs, val) else {
            continue;
        };
        if replacement.len() == 1 && replacement[0].0 == key {
            continue;
        }
        let Some(new_len) = entries_serialized_len(&replacement) else {
            continue;
        };
        if new_len >= current_len {
            continue;
        }
        let old_nulls = count_array_nulls(val);
        let new_nulls = replacement.iter().fold(0_u64, |acc, (_, v)| {
            acc.saturating_add(count_array_nulls(v))
        });
        let delta_raw = u64::try_from(current_len - new_len).unwrap_or(u64::MAX);
        let next_raw = cur_raw.saturating_sub(delta_raw);
        let next_nulls = cur_nulls
            .saturating_sub(old_nulls)
            .saturating_add(new_nulls);
        if next_raw.saturating_sub(next_nulls.saturating_mul(3)) > LIMITS.typed_max_bytes {
            continue;
        }
        let mut unique = BTreeSet::new();
        let safe = replacement.iter().all(|(new_key, _)| {
            unique.insert(new_key.as_str())
                && (new_key == &key || !typed.contains_key(new_key))
                && draft_pointer(new_key).is_ok()
        });
        if !safe {
            continue;
        }
        typed.remove(&key);
        for (new_key, new_val) in replacement {
            typed.insert(new_key, new_val);
        }
        cur_raw = next_raw;
        cur_nulls = next_nulls;
    }
}

/// Strip every entry (exact path, root `/draft`, descendant path, or nested
/// object/array descendant under an ancestor pointer) matching `secret_paths`
/// from `typed`. Interior secret array slots cleanly remain `null` (trailing
/// `null`s are popped), and sparse `null`-padded arrays are compacted into
/// child pointers whenever doing so shrinks raw bytes without violating
/// `effective_typed_bytes <= a2uiTypedMaxBytes`.
pub(crate) fn strip_secret_typed(typed: &mut Map<String, Value>, secret_paths: &BTreeSet<String>) {
    if secret_paths.is_empty() || typed.is_empty() {
        return;
    }
    let secrets: Vec<Vec<String>> = secret_paths
        .iter()
        .filter_map(|p| segments(p).ok())
        .filter(|s| !s.is_empty() && s[0] == "draft")
        .collect();
    if secrets.is_empty() {
        return;
    }
    let mut nested_array_touched = false;
    typed.retain(|key, value| {
        let Ok(key_segs) = segments(key) else {
            return false;
        };
        for sec in &secrets {
            if key_segs.len() >= sec.len() && key_segs[..sec.len()] == sec[..] {
                return false;
            }
            if key_segs.len() < sec.len() && sec[..key_segs.len()] == key_segs[..] {
                if remove_nested_path(value, &sec[key_segs.len()..]) {
                    return false;
                }
                if contains_array_null(value) {
                    nested_array_touched = true;
                }
            }
        }
        true
    });
    if nested_array_touched {
        let is_oversized = |map: &Map<String, Value>| {
            serde_json::to_vec(map).ok().is_some_and(|b| {
                u64::try_from(b.len()).unwrap_or(u64::MAX) > LIMITS.typed_max_bytes
            })
        };
        if is_oversized(typed) {
            compact_stripped_typed(typed);
        }
    }
}

/// A pointer key in a panel's unsent typed map: `/draft/` and at least one
/// valid RFC 6901 segment, no forbidden segment, within `a2uiStringMaxBytes`.
pub(crate) fn draft_pointer(pointer: &str) -> Result<Vec<String>, A2uiError> {
    if !pointer.starts_with(DRAFT_PREFIX) {
        return Err(refuse(
            reason::TYPED,
            "a typed value key is a pointer under /draft/",
        ));
    }
    string_length(pointer)?;
    let decoded = segments(pointer)
        .map_err(|_| refuse(reason::TYPED, "a typed value key is not a valid pointer"))?;
    if decoded.len() < 2 || decoded[0] != "draft" {
        return Err(refuse(
            reason::TYPED,
            "a typed value key is a pointer under /draft/",
        ));
    }
    if decoded.iter().any(|segment| forbidden(segment)) {
        return Err(refuse(
            reason::FORBIDDEN_SEGMENT,
            "a pointer with a forbidden segment",
        ));
    }
    Ok(decoded)
}

/// Lossless, non-null validation for values inside a panel's unsent typed map.
fn typed_value(value: &Value, top_level: bool) -> Result<(), A2uiError> {
    match value {
        Value::Null if top_level => Err(refuse(reason::TYPED, "a typed value cannot be null")),
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(()),
        Value::Number(n) => {
            if n.is_i64() || (!n.is_u64() && n.as_f64().is_some_and(f64::is_finite)) {
                Ok(())
            } else {
                Err(refuse(
                    reason::TYPED,
                    "a typed value holds a number that cannot be kept unchanged",
                ))
            }
        }
        Value::Array(items) => items.iter().try_for_each(|item| typed_value(item, false)),
        Value::Object(map) => {
            for val in map.values() {
                if val.is_null() {
                    return Err(refuse(
                        reason::TYPED,
                        "a typed object member cannot be null",
                    ));
                }
                typed_value(val, false)?;
            }
            Ok(())
        }
    }
}

fn typed_map_structure(typed: &Map<String, Value>) -> Result<u64, A2uiError> {
    json_depth(typed, 0)?;
    scan_map(typed, false)?;
    for (key, value) in typed {
        draft_pointer(key)?;
        typed_value(value, true)?;
    }
    let bytes = serde_json::to_vec(typed).map_err(|e| A2uiError::internal(e.to_string()))?;
    Ok(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}

/// Validate a caller-submitted unsent typed map (BEFORE secret stripping)
/// against `/draft/` pointers, forbidden segments, string length, nesting
/// depth, lossless non-null values, and strict `raw_bytes <= a2uiTypedMaxBytes`.
/// Never quotes typed text in error messages (AD-18).
pub(crate) fn typed_map(typed: &Map<String, Value>) -> Result<(), A2uiError> {
    let raw_bytes = typed_map_structure(typed)?;
    if raw_bytes > LIMITS.typed_max_bytes {
        return Err(refuse(
            reason::TYPED_BYTES,
            "unsent typed text is larger than a2uiTypedMaxBytes",
        ));
    }
    Ok(())
}

/// Hard raw-byte cap for a stored or post-strip typed map: `(5 * a2uiTypedMaxBytes) / 2`
/// (163,840 bytes).
///
/// Proof: in any compact JSON typed map originally `<= 65,536` bytes, each stripped 1-byte array
/// element (`0` -> `null`) expands by +3 bytes while occupying at least 2 bytes originally
/// (`raw >= 5*N + 8` and `effective = raw - 3*N >= 2*N + 8 <= 65,536`, so `N <= 32,764` and
/// `raw <= 163,828 < 163,840`).
pub(crate) const STORED_TYPED_RAW_MAX_BYTES: u64 = (LIMITS.typed_max_bytes * 5) / 2;

/// Validate a stored or post-strip unsent typed map: enforces all structural,
/// depth, pointer, and lossless checks, `effective_typed_bytes <= a2uiTypedMaxBytes`
/// (accounting for interior `null` placeholders left by secret-slot stripping in
/// arrays), and the exact mathematical raw cap [`STORED_TYPED_RAW_MAX_BYTES`].
pub(crate) fn typed_map_stored(typed: &Map<String, Value>) -> Result<(), A2uiError> {
    let raw_bytes = typed_map_structure(typed)?;
    if raw_bytes > STORED_TYPED_RAW_MAX_BYTES
        || effective_typed_bytes(raw_bytes, typed) > LIMITS.typed_max_bytes
    {
        return Err(refuse(
            reason::TYPED_BYTES,
            "unsent typed text is larger than a2uiTypedMaxBytes",
        ));
    }
    Ok(())
}

/// Whether replacing `old` with `new` removes, shortens, or replaces any
/// previously persisted value so the old bytes must be physically erased from
/// SQLite pages and the WAL (Story 1.4, AD-18).
fn value_removed_or_replaced(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::Null, Value::Null) => false,
        (Value::Bool(a), Value::Bool(b)) => a != b,
        (Value::Number(a), Value::Number(b)) => a != b,
        (Value::String(a), Value::String(b)) => !b.starts_with(a.as_str()),
        (Value::Array(a), Value::Array(b)) => {
            b.len() < a.len()
                || a.iter()
                    .zip(b.iter())
                    .any(|(old_item, new_item)| value_removed_or_replaced(old_item, new_item))
        }
        (Value::Object(a), Value::Object(b)) => a.iter().any(|(key, old_val)| {
            b.get(key)
                .is_none_or(|new_val| value_removed_or_replaced(old_val, new_val))
        }),
        _ => true,
    }
}

/// Whether updating a stored typed map from `old` to `new` removes, shortens,
/// or replaces any previously persisted field or value.
pub(crate) fn typed_removed_or_replaced(
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    old.iter().any(|(key, old_val)| {
        new.get(key)
            .is_none_or(|new_val| value_removed_or_replaced(old_val, new_val))
    })
}

impl Validator {
    fn new(catalog: Catalog, references: BTreeSet<String>) -> Self {
        Self {
            catalog,
            references,
            any_component: OnceLock::new(),
        }
    }

    /// The catalog it validates against.
    pub(crate) fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// A reference component shows only what keeper resolves (INV-12,
    /// E03-REQ-05): its own `label` or `title`, or an array longer than its
    /// property's schema `maxItems` (a `NodeList` past its bound), is
    /// refused `a2ui_definition`. The bound is read from the catalog's
    /// schema, never written here.
    fn reference(&self, name: &str, component: &Map<String, Value>) -> Result<(), A2uiError> {
        if !self.references.contains(name) {
            return Ok(());
        }
        if ["label", "title"]
            .iter()
            .any(|key| component.contains_key(*key))
        {
            return Err(refuse(
                reason::DEFINITION,
                "a reference component carries no label or title of its own",
            ));
        }
        // Nor an accessible name or description (Neon review): the
        // catalog's schema refuses `@accessibility` on a reference, and a
        // legacy bare `accessibility` is promoted to it.
        if ["@accessibility", "accessibility"]
            .iter()
            .any(|key| component.contains_key(*key))
        {
            return Err(refuse(
                reason::DEFINITION,
                "a reference component carries no accessibility text of its own",
            ));
        }
        let properties = &self.catalog.validation_schema["components"][name]["properties"];
        for (key, value) in component {
            let Value::Array(items) = value else {
                continue;
            };
            let bound = properties
                .get(key)
                .and_then(|property| property.get("maxItems"))
                .and_then(Value::as_u64);
            if bound.is_some_and(|max| u64::try_from(items.len()).unwrap_or(u64::MAX) > max) {
                return Err(refuse(
                    reason::DEFINITION,
                    "a reference component names more nodes than its catalog allows",
                ));
            }
        }
        Ok(())
    }

    /// The catalog's schema with `pointer` as its root.
    fn compile(&self, pointer: &str) -> Compiled {
        let mut root = self.catalog.validation_schema.clone();
        let Value::Object(fields) = &mut root else {
            return Err("the catalog's schema is no object".to_owned());
        };
        fields.insert("$ref".to_owned(), Value::String(pointer.to_owned()));
        jsonschema::draft202012::new(&root).map_err(|e| e.to_string())
    }

    fn compiled<'a>(
        &self,
        slot: &'a OnceLock<Compiled>,
        pointer: &str,
    ) -> Result<&'a jsonschema::Validator, A2uiError> {
        slot.get_or_init(|| self.compile(pointer))
            .as_ref()
            .map_err(|e| {
                A2uiError::internal(format!("the a2ui catalog schema does not compile: {e}"))
            })
    }

    /// `instance` against the schema at `pointer`: the first error, if any.
    fn check(
        &self,
        slot: &OnceLock<Compiled>,
        pointer: &str,
        instance: &Value,
    ) -> Result<(), A2uiError> {
        let schema = self.compiled(slot, pointer)?;
        match schema.iter_errors(instance).next() {
            None => Ok(()),
            // The schema's own text embeds the instance verbatim; the
            // message is logged as the error's detail, so it names only
            // where in the component the schema failed (audit C1).
            Some(error) => Err(refuse(
                reason::NOT_IN_CATALOG,
                format!(
                    "a component outside {} at {}",
                    self.catalog.catalog_id,
                    instance_pointer(&error.instance_path.to_string())
                ),
            )),
        }
    }

    fn component(&self, component: &Map<String, Value>) -> Result<(), A2uiError> {
        let Some(name) = component.get("component").and_then(Value::as_str) else {
            return Err(refuse(
                reason::NOT_IN_CATALOG,
                "a component names no catalog component",
            ));
        };
        if !self.catalog.has_component(name) {
            return Err(refuse(
                reason::NOT_IN_CATALOG,
                "a component name outside the definition's catalog",
            ));
        }
        self.reference(name, component)?;
        // The label ban runs before the schema, which refuses both forms too,
        // so the refusal names the override (C2): `@accessibility.label`, or a
        // legacy bare `accessibility.label` @a2ui/web_core would promote.
        for key in ["@accessibility", "accessibility"] {
            if let Some(Value::Object(a11y)) = component.get(key) {
                if a11y.contains_key("label") {
                    return Err(refuse(
                        reason::ACCESSIBILITY_LABEL,
                        "an accessibility label override",
                    ));
                }
            }
        }
        let whole = Value::Object(component.clone());
        calls_in_catalog(&self.catalog, &whole)?;
        self.check(&self.any_component, "#/$defs/anyComponent", &whole)?;
        if let Some(property) = self.catalog.input_binding(name) {
            if let Some(Value::Object(binding)) = component.get(property) {
                if let Some(path) = binding.get("@path") {
                    draft_binding(name, property, path)?;
                }
            }
        }
        Ok(())
    }

    /// A whole definition: the catalog id, the bound, then each component in
    /// order, then the `root`.
    pub(crate) fn definition(
        &self,
        catalog_id: &str,
        components: &[Map<String, Value>],
    ) -> Result<(), A2uiError> {
        if catalog_id != self.catalog.catalog_id {
            return Err(refuse(
                reason::NOT_IN_CATALOG,
                "a definition draws from its validator's catalog",
            ));
        }
        component_count(components)?;
        let mut seen = BTreeSet::new();
        for component in components {
            let id = component
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| component_id(id))
                .ok_or_else(|| {
                    refuse(
                        reason::COMPONENT_ID,
                        "a component id is a UAX #31 identifier",
                    )
                })?;
            if !seen.insert(id) {
                return Err(refuse(reason::DEFINITION, "a component id given twice"));
            }
            self.component(component)?;
        }
        if !seen.contains("root") {
            return Err(refuse(
                reason::DEFINITION,
                "a definition has a root component",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn components(value: Value) -> Vec<Map<String, Value>> {
        serde_json::from_value(value).expect("components")
    }

    fn definition(value: Value) -> Result<(), A2uiError> {
        let components = components(value);
        for component in &components {
            scan_map(component, true)?;
        }
        validator()
            .expect("validator")
            .definition(CATALOG_ID, &components)
    }

    fn reason_of(outcome: Result<(), A2uiError>) -> Option<&'static str> {
        outcome.err().and_then(|e| e.reason())
    }

    /// A refusal's message names where, never what (audit C1): the
    /// runtime logs it as the error's detail, so a component's payload, a
    /// caller's unknown component name or component id never reaches it.
    #[test]
    fn a_refusal_message_carries_no_payload() {
        const MARK: &str = "LEAKMARK01J0000000000000000A";
        for value in [
            // The schema's own error embeds the instance verbatim.
            json!([{"id": "root", "component": "Text", "text": "x", "colour": MARK}]),
            json!([{"id": "root", "component": "Text", "text": 3, "x": MARK}]),
            json!([{"id": "root", "component": MARK, "text": "x"}]),
            json!([{"id": MARK, "component": "Text", "text": "x"},
                   {"id": MARK, "component": "Divider"}]),
        ] {
            let error = definition(value.clone()).expect_err("refused");
            assert!(
                !error.message().contains("LEAKMARK"),
                "{value}: {}",
                error.message()
            );
        }
        let error = definition(json!([{"id": "root", "component": "Text", "text": 3}]))
            .expect_err("refused");
        assert!(
            error
                .message()
                .starts_with("a component outside keeper:a2ui/v1 at "),
            "{}",
            error.message()
        );
    }

    /// E03-REQ-33: a newer catalog is `keeper:a2ui/vN` with N above 1, no
    /// leading zero and at most six digits; a digest is 64 lowercase hex.
    #[test]
    fn newer_catalog_ids_and_digests_follow_their_grammar() {
        for newer in ["keeper:a2ui/v2", "keeper:a2ui/v10", "keeper:a2ui/v999999"] {
            assert!(newer_catalog_id(newer), "{newer}");
        }
        for other in [
            CATALOG_ID,
            "keeper:a2ui/v0",
            "keeper:a2ui/v01",
            "keeper:a2ui/v1000000",
            "keeper:a2ui/v",
            "keeper:a2ui/v2a",
            "keeper:a2ui/v-2",
            "keeper:a2ui/V2",
            "other:x",
            "",
        ] {
            assert!(!newer_catalog_id(other), "{other}");
        }
        assert_eq!(catalog_digest(&"a".repeat(64)), Ok(()));
        assert_eq!(catalog_digest(&"0123456789abcdef".repeat(4)), Ok(()));
        for bad in [
            "ZZ".to_owned(),
            "A".repeat(64),
            "a".repeat(63),
            "a".repeat(65),
            String::new(),
            format!("{}g", "a".repeat(63)),
        ] {
            assert_eq!(
                catalog_digest(&bad).err().and_then(|e| e.reason()),
                Some(reason::DEFINITION),
                "{bad}"
            );
        }
    }

    #[test]
    fn surface_ids_follow_the_grammar() {
        for good in ["ord", "orders_2026", &format!("s{}", "x".repeat(55))] {
            assert!(surface_id(good).is_ok(), "{good}");
        }
        for bad in [
            "ab",
            "Order",
            "a-b",
            "../../etc",
            "1abc",
            "",
            &format!("s{}", "x".repeat(56)),
        ] {
            assert_eq!(
                reason_of(surface_id(bad)),
                Some(reason::SURFACE_ID),
                "{bad}"
            );
        }
    }

    #[test]
    fn component_ids_are_uax_31() {
        for good in ["root", "orderTitle_2", "_x", "żółw"] {
            assert!(component_id(good), "{good}");
        }
        for bad in ["", "order-title", "2nd", "a b", "$keeper_chrome"] {
            assert!(!component_id(bad), "{bad}");
        }
    }

    #[test]
    fn pointers_stay_under_state() {
        assert_eq!(state_pointer("/state"), Ok(vec!["state".to_owned()]));
        assert!(state_pointer("/state/a~1b").is_ok());
        for (pointer, expected) in [
            ("", reason::OUTSIDE_STATE),
            ("/draft/x", reason::OUTSIDE_STATE),
            ("/stateful", reason::OUTSIDE_STATE),
            ("state/x", reason::OUTSIDE_STATE),
            ("/state//x", reason::PATH),
            ("/state/a~2", reason::PATH),
            ("/state/__proto__/x", reason::FORBIDDEN_SEGMENT),
            ("/state/prototype", reason::FORBIDDEN_SEGMENT),
        ] {
            assert_eq!(
                state_pointer(pointer).err().and_then(|e| e.reason()),
                Some(expected),
                "{pointer}"
            );
        }
    }

    #[test]
    fn cursors_and_action_ids() {
        assert_eq!(cursor("12"), Ok(12));
        for bad in ["", "-1", "1.5", "x", "99999999999999999999999"] {
            assert!(cursor(bad).is_err(), "{bad}");
        }
        assert!(action_id("01J0000000000000000000000A").is_ok());
        for bad in [
            "",
            "01j0000000000000000000000a",
            "81J0000000000000000000000A",
            "01J000000000000000000000IL",
        ] {
            assert!(action_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_catalog_closes_components() {
        let ok = json!([
            {"id": "root", "component": "Column", "children": ["t"]},
            {"id": "t", "component": "Text", "text": "hi", "@catalogId": CATALOG_ID, "@accessibility": {"live": "polite", "hidden": false, "description": {"@path": "/state/d"}}},
        ]);
        assert_eq!(definition(ok), Ok(()));
        for (value, expected) in [
            (
                json!([{"id": "root", "component": "Image", "url": "x"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "colour": "red"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "@catalogId": "other"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "@metadata": {"x": 1}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Button", "label": "Pay", "action": {"event": {"name": "pay"}}, "onClick": "pay()"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": 3}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": {"@call": "openUrl", "args": {}}}]),
                reason::NOT_IN_CATALOG,
            ),
            (json!([{"id": "root"}]), reason::NOT_IN_CATALOG),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "accessibility": {"label": "y"}}]),
                reason::ACCESSIBILITY_LABEL,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "accessibility": {"live": "off"}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "@accessibility": {"label": {"@path": "/state/l"}}}]),
                reason::ACCESSIBILITY_LABEL,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "@accessibility": {"live": "loud"}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "@accessibility": {"hidden": "yes"}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x", "@accessibility": {"role": "button"}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "a", "component": "Text", "text": "x"}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": "x"}, {"id": "root", "component": "Divider"}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "order-title", "component": "Text", "text": "x"}]),
                reason::COMPONENT_ID,
            ),
            (
                json!([{"id": "root", "component": "Text", "text": {"@path": "/state/__proto__"}}]),
                reason::FORBIDDEN_SEGMENT,
            ),
            (
                json!([{"id": "root", "component": "List", "children": {"componentId": "r", "path": "/state/constructor"}}]),
                reason::FORBIDDEN_SEGMENT,
            ),
            (
                json!([{"id": "root", "component": "TextField", "label": "n", "value": {"@path": "/state/n"}}]),
                reason::INPUT_UNDER_STATE,
            ),
            (
                json!([{"id": "root", "component": "TextField", "label": "n", "value": {"@path": "draft/n"}}]),
                reason::INPUT_UNDER_STATE,
            ),
            (
                json!([{"id": "root", "component": "CheckBox", "label": "n", "value": {"@path": "/draftx"}}]),
                reason::INPUT_UNDER_STATE,
            ),
        ] {
            assert_eq!(
                reason_of(definition(value.clone())),
                Some(expected),
                "{value}"
            );
        }
        assert_eq!(
            definition(
                json!([{"id": "root", "component": "TextField", "label": "n", "value": "literal"}])
            ),
            Ok(())
        );
        assert_eq!(
            definition(
                json!([{"id": "root", "component": "TextField", "label": "n", "value": {"@path": "/draft/a~1b/c~0d/0"}}])
            ),
            Ok(())
        );
    }

    /// A function call may name its catalog (`catalogId`, which the
    /// catalog's `FunctionCommon` admits as any string): only
    /// `keeper:a2ui/v1` (Review 2, finding 2).
    #[test]
    fn a_function_call_draws_from_this_catalog_only() {
        let call = |extra: Value| {
            let mut call = json!({"@call": "formatString", "args": {"value": "x"}});
            if let (Value::Object(call), Value::Object(extra)) = (&mut call, extra) {
                call.extend(extra);
            }
            json!([{"id": "root", "component": "Text", "text": call}])
        };
        assert_eq!(definition(call(json!({}))), Ok(()));
        assert_eq!(definition(call(json!({"catalogId": CATALOG_ID}))), Ok(()));
        for extra in [
            json!({"catalogId": "other"}),
            json!({"catalogId": ""}),
            json!({"catalogId": 3}),
            json!({"@catalogId": "other"}),
        ] {
            assert_eq!(
                reason_of(definition(call(extra.clone()))),
                Some(reason::NOT_IN_CATALOG),
                "{extra}"
            );
        }
    }

    /// An input binds a place under `/draft`: at least one segment, each
    /// RFC 6901 (Review 2, m2).
    #[test]
    fn an_input_binds_a_place_under_draft() {
        for (path, expected) in [
            ("/draft/", reason::PATH),
            ("/draft//x", reason::PATH),
            ("/draft/x/", reason::PATH),
            ("/draft/a~2", reason::PATH),
            ("/draft/a~", reason::PATH),
            ("/draft", reason::INPUT_UNDER_STATE),
        ] {
            assert_eq!(
                reason_of(definition(
                    json!([{"id": "root", "component": "TextField", "label": "n", "value": {"@path": path}}])
                )),
                Some(expected),
                "{path}"
            );
        }
        assert_eq!(
            reason_of(validator().expect("v").definition("other", &[])),
            Some(reason::NOT_IN_CATALOG)
        );
    }

    #[test]
    fn the_state_and_its_templates_are_bounded() {
        let list = components(json!([
            {"id": "root", "component": "List", "children": {"componentId": "row", "path": "/state/rows"}},
            {"id": "row", "component": "Text", "text": {"@path": "name"}},
        ]));
        let rows = |n: u64| {
            json!({"rows": vec![json!({}); usize::try_from(n).expect("n")]})
                .as_object()
                .cloned()
                .expect("map")
        };
        assert_eq!(post_state(&rows(LIMITS.template_max_items), &list), Ok(()));
        assert_eq!(
            reason_of(post_state(&rows(LIMITS.template_max_items + 1), &list)),
            Some(reason::TEMPLATE_ITEMS)
        );
        // A List inside a templated row binds relative to the row: every
        // array of `/state` takes the bound.
        let nested = components(json!([
            {"id": "root", "component": "List", "children": {"componentId": "row", "path": "/state/rows"}},
            {"id": "row", "component": "List", "children": {"componentId": "cell", "path": "cells"}},
            {"id": "cell", "component": "Text", "text": {"@path": "name"}},
        ]));
        let over = usize::try_from(LIMITS.template_max_items + 1).expect("n");
        let deep = json!({"rows": [{"cells": vec![json!({}); over]}]})
            .as_object()
            .cloned()
            .expect("map");
        assert_eq!(
            reason_of(post_state(&deep, &nested)),
            Some(reason::TEMPLATE_ITEMS)
        );
        assert_eq!(post_state(&deep, &list), Ok(()), "no relative template");
        let big = json!({"b": "x".repeat(usize::try_from(LIMITS.state_max_bytes).expect("n"))});
        assert_eq!(
            reason_of(post_state(big.as_object().expect("map"), &list)),
            Some(reason::STATE_BYTES)
        );
        let long =
            json!({"s": "x".repeat(usize::try_from(LIMITS.string_max_bytes + 1).expect("n"))});
        assert_eq!(reason_of(scan(&long, false)), Some(reason::STRING_LENGTH));
        assert_eq!(
            reason_of(scan(&json!({"a": {"prototype": 1}}), false)),
            Some(reason::FORBIDDEN_SEGMENT)
        );
        assert_eq!(scan(&json!({"path": "/state/__proto__"}), false), Ok(()));
    }

    const NODE: &str = "keeper://d/tgdrive/node/harbor_walk";

    fn graph(value: Value) -> Result<(), A2uiError> {
        let components = components(value);
        for component in &components {
            scan_map(component, true)?;
        }
        validators()
            .expect("validators")
            .by_id(GRAPH_CATALOG_ID)
            .expect("the graph validator")
            .definition(GRAPH_CATALOG_ID, &components)
    }

    /// RJ/AD-6: a graph definition draws v1's primitives and the three
    /// references, and its validator is chosen by id.
    #[test]
    fn a_graph_definition_draws_references_and_primitives() {
        let ok = json!([
            {"id": "root", "component": "Column", "children": ["one", "many", "trail", "go"]},
            {"id": "one", "component": "NodeRef", "node": NODE},
            {"id": "many", "component": "NodeList", "nodes": [NODE, "keeper://d/tgdrive/node/x%20y"]},
            {"id": "trail", "component": "PathTrail", "node": NODE, "@catalogId": GRAPH_CATALOG_ID},
            {"id": "go", "component": "Button", "label": "Go", "action": {"event": {"name": "go"}}},
        ]);
        assert_eq!(graph(ok), Ok(()));
        let validators = validators().expect("validators");
        assert!(validators.by_id(CATALOG_ID).is_some());
        assert!(validators.by_id("keeper:graph/v2").is_none());
        assert_eq!(
            validators
                .catalog(GRAPH_CATALOG_ID)
                .map(|c| c.components.len()),
            Some(15)
        );
        // A reference is no v1 component, and a v1 envelope is no graph one.
        assert_eq!(
            reason_of(definition(
                json!([{"id": "root", "component": "NodeRef", "node": NODE}])
            )),
            Some(reason::NOT_IN_CATALOG)
        );
        assert_eq!(
            reason_of(graph(
                json!([{"id": "root", "component": "Text", "text": "x", "@catalogId": CATALOG_ID}])
            )),
            Some(reason::NOT_IN_CATALOG)
        );
        assert_eq!(
            reason_of(
                validators
                    .by_id(GRAPH_CATALOG_ID)
                    .expect("graph")
                    .definition(CATALOG_ID, &[])
            ),
            Some(reason::NOT_IN_CATALOG)
        );
    }

    /// E03-REQ-05: an agent never labels a reference, and a `NodeList`
    /// names at most its schema's `maxItems` nodes; both are refused
    /// `a2ui_definition` before the schema runs. Anything else off the
    /// schema stays `a2ui_not_in_catalog`.
    #[test]
    fn a_reference_takes_no_agent_label_and_a_bounded_list() {
        let max = validators()
            .expect("validators")
            .catalog(GRAPH_CATALOG_ID)
            .expect("graph")
            .validation_schema["components"]["NodeList"]["properties"]["nodes"]["maxItems"]
            .as_u64()
            .expect("NodeList's maxItems");
        let nodes = |n: u64| vec![json!(NODE); usize::try_from(n).expect("n")];
        assert_eq!(
            graph(json!([{"id": "root", "component": "NodeList", "nodes": nodes(max)}])),
            Ok(())
        );
        for (value, expected) in [
            (
                json!([{"id": "root", "component": "NodeRef", "node": NODE, "label": "Bank details"}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": NODE, "title": "Bank details"}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "PathTrail", "node": NODE, "label": {"@path": "/state/l"}}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "NodeList", "nodes": [NODE], "title": "x"}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "NodeList", "nodes": nodes(max + 1)}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": NODE, "action": {"event": {"name": "x"}}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": "https://evil.example/"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": "keeper://d/tgdrive/path/a"}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": {"@path": "/state/n"}}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "NodeList", "nodes": []}]),
                reason::NOT_IN_CATALOG,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": NODE, "@accessibility": {"label": "x"}}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "NodeRef", "node": NODE, "@accessibility": {"description": "Bank details"}}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "NodeList", "nodes": [NODE], "accessibility": {"description": "x"}}]),
                reason::DEFINITION,
            ),
            (
                json!([{"id": "root", "component": "PathTrail", "node": NODE, "@accessibility": {"hidden": true}}]),
                reason::DEFINITION,
            ),
        ] {
            assert_eq!(reason_of(graph(value.clone())), Some(expected), "{value}");
        }
    }

    /// A graph definition's function calls name the graph catalog, never
    /// v1's.
    #[test]
    fn a_graph_function_call_names_the_graph_catalog() {
        let call = |catalog: &str| {
            json!([{"id": "root", "component": "Text", "text":
                {"@call": "formatString", "args": {"value": "x"}, "catalogId": catalog}}])
        };
        assert_eq!(graph(call(GRAPH_CATALOG_ID)), Ok(()));
        assert_eq!(
            reason_of(graph(call(CATALOG_ID))),
            Some(reason::NOT_IN_CATALOG)
        );
    }

    /// E03-REQ-33: a later graph catalog is a newer catalog too.
    #[test]
    fn newer_graph_catalog_ids() {
        for newer in ["keeper:graph/v2", "keeper:graph/v10"] {
            assert!(newer_catalog_id(newer), "{newer}");
        }
        for other in [
            GRAPH_CATALOG_ID,
            "keeper:graph/v0",
            "keeper:graph/v02",
            "keeper:grap/v2",
        ] {
            assert!(!newer_catalog_id(other), "{other}");
        }
    }

    /// RJ/AD-7, E03-REQ-15: a slot id is `<host>/<place>/v<n>`.
    #[test]
    fn slot_ids_follow_the_grammar() {
        for good in [
            "graph/journey-finder-agent/v1",
            "graph/journey-inspector-agent/v1",
            "graph/nope/v1",
            "app2/x/v10",
            "graph/Journey_Finder/v1",
            "graph/a b/v1",
            "graph/x/v1234567",
        ] {
            assert_eq!(slot_id(good), Ok(()), "{good}");
        }
        let long = format!("graph/{}/v1", "a".repeat(9000));
        for bad in [
            "",
            "graph",
            "graph/x",
            "graph/x/1",
            "graph/x/v",
            "graph/x/v1/y",
            "Graph/x/v1",
            "1graph/x/v1",
            "graph//v1",
            "graph/x/v1a",
            "graph/x/V1",
            "../x/v1",
            long.as_str(),
        ] {
            assert_eq!(reason_of(slot_id(bad)), Some(reason::SLOT), "{bad}");
        }
    }
}
