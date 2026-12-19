//! The one enforcement point for A2UI payloads (A2UI/AD-6): pure checks of
//! ids, pointers, strings, the `keeper:a2ui/v1` catalog and the `a2ui*`
//! bounds, each refusing with a `keeper_a2ui_api::reason` constant.
//!
//! Component names, properties, functions and input bindings are read only
//! from the compiled catalog file (INV-1); numbers only from [`LIMITS`].

use std::collections::BTreeSet;
use std::sync::{LazyLock, OnceLock};

use keeper_a2ui_api::{reason, Catalog, CATALOG_ID, LIMITS};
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

/// The catalog and its closed component schema, compiled once per process
/// on first use (a compile is slow).
pub(crate) struct Validator {
    catalog: Catalog,
    /// `#/$defs/anyComponent` of the catalog's schema: every component of
    /// `keeper:a2ui/v1`, each composing `ComponentCommon` under
    /// `unevaluatedProperties: false`, so an unknown property, `@metadata`, a
    /// `@catalogId` naming another catalog or a legacy bare mixin is refused.
    any_component: OnceLock<Compiled>,
}

static VALIDATOR: LazyLock<Result<Validator, String>> = LazyLock::new(Validator::load);

/// The process's validator.
pub(crate) fn validator() -> Result<&'static Validator, A2uiError> {
    VALIDATOR
        .as_ref()
        .map_err(|e| A2uiError::internal(format!("the a2ui catalog does not load: {e}")))
}

/// The catalog this build was compiled with: its digest and history.
pub(crate) fn catalog() -> Result<&'static Catalog, A2uiError> {
    Ok(&validator()?.catalog)
}

/// The prefix of every `keeper:a2ui/vN` catalog id.
const CATALOG_ID_PREFIX: &str = "keeper:a2ui/v";

/// `^keeper:a2ui/v[1-9][0-9]{0,5}$` with N above 1: a later catalog of
/// keeper's own, which a newer keeper may draw from (E03-REQ-33). Any other
/// id is no catalog of keeper's and stays refused (`a2ui_not_in_catalog`).
pub(crate) fn newer_catalog_id(id: &str) -> bool {
    let Some(version) = id.strip_prefix(CATALOG_ID_PREFIX) else {
        return false;
    };
    let bytes = version.as_bytes();
    (1..=6).contains(&bytes.len())
        && bytes[0] != b'0'
        && bytes.iter().all(u8::is_ascii_digit)
        && version != "1"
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
/// admits as any string, or `@catalogId`) names `keeper:a2ui/v1`.
fn calls_in_catalog(catalog: &Catalog, value: &Value) -> Result<(), A2uiError> {
    match value {
        Value::Array(items) => items.iter().try_for_each(|v| calls_in_catalog(catalog, v)),
        Value::Object(map) => {
            if let Some(call) = map.get("@call") {
                let known = call.as_str().is_some_and(|name| catalog.has_function(name));
                let elsewhere = ["catalogId", "@catalogId"]
                    .iter()
                    .filter_map(|key| map.get(*key))
                    .any(|id| id.as_str() != Some(CATALOG_ID));
                if !known || elsewhere {
                    return Err(refuse(
                        reason::NOT_IN_CATALOG,
                        "a function outside keeper:a2ui/v1",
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

impl Validator {
    fn load() -> Result<Self, String> {
        let catalog = Catalog::v1().map_err(|e| e.to_string())?;
        Ok(Self {
            catalog,
            any_component: OnceLock::new(),
        })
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
                    "a component outside keeper:a2ui/v1 at {}",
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
                "a component name outside keeper:a2ui/v1",
            ));
        }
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
        if catalog_id != CATALOG_ID {
            return Err(refuse(
                reason::NOT_IN_CATALOG,
                "a definition draws from keeper:a2ui/v1",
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
}
