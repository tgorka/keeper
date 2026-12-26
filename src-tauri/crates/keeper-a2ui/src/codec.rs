//! `LoroCodec`, the one [`StateCodec`] (A2UI/AD-3, AD-4): a surface's state
//! is one `LoroDoc` whose root map `"state"` is the data model's `/state`.
//!
//! A JSON pointer maps onto containers: a JSON object is a nested
//! `LoroMap`, an array a `LoroList` (elements recursively), a scalar a
//! value. No `LoroText`: a string is a value, replaced whole.
//!
//! Every blob it returns starts with [`CODEC_HEADER`], so a backend or
//! keeper-hq's server tells which codec wrote it without decoding it.

use keeper_a2ui_api::{strip_header, PeerId, PortError, StateCodec, CODEC_HEADER};
use loro::{
    Container, ExportMode, LoroDoc, LoroList, LoroMap, LoroValue, ValueOrContainer, VersionVector,
};
use serde_json::{Map, Value};

/// The root map that holds `/state`.
pub(crate) const STATE_ROOT: &str = "state";

/// Why a pointer is no RFC 6901 pointer keeper takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerError {
    /// It is not empty and does not start with `/`.
    NoSlash,
    /// A segment is empty.
    EmptySegment,
    /// A `~` not followed by `0` or `1`.
    BadEscape,
}

/// The decoded segments of `pointer` (`""` has none).
pub(crate) fn segments(pointer: &str) -> Result<Vec<String>, PointerError> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    let rest = pointer.strip_prefix('/').ok_or(PointerError::NoSlash)?;
    rest.split('/').map(decode_segment).collect()
}

fn decode_segment(raw: &str) -> Result<String, PointerError> {
    if raw.is_empty() {
        return Err(PointerError::EmptySegment);
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            match chars.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                _ => return Err(PointerError::BadEscape),
            }
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// The value `segments` address in `value`, if any.
pub(crate) fn lookup<'a>(value: &'a Value, segments: &[String]) -> Option<&'a Value> {
    segments.iter().try_fold(value, |at, segment| match at {
        Value::Object(map) => map.get(segment),
        Value::Array(items) => segment.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    })
}

/// The codec of a surface's state: Loro 1.21.1 (pinned, A2UI/AD-4).
#[derive(Clone, Copy, Debug, Default)]
pub struct LoroCodec;

fn codec_error(detail: impl std::fmt::Display) -> PortError {
    PortError::Codec(detail.to_string())
}

fn headed(bytes: Vec<u8>) -> Vec<u8> {
    let mut blob = Vec::with_capacity(CODEC_HEADER.len() + bytes.len());
    blob.extend_from_slice(CODEC_HEADER);
    blob.extend_from_slice(&bytes);
    blob
}

/// Where a pointer's parent lives.
enum Parent {
    Map(LoroMap),
    List(LoroList),
}

/// A list segment: an index of an element, or the end (`len` or `-`).
fn list_index(segment: &str, len: usize, allow_end: bool) -> Result<usize, PortError> {
    if allow_end && segment == "-" {
        return Ok(len);
    }
    let canonical = segment == "0" || (!segment.starts_with('0') && !segment.starts_with('+'));
    let index = segment
        .parse::<usize>()
        .ok()
        .filter(|_| canonical)
        .ok_or_else(|| codec_error("a list segment that is no index"))?;
    if index < len || (allow_end && index == len) {
        Ok(index)
    } else {
        Err(codec_error("a list index past the end"))
    }
}

/// Convert a JSON scalar into a [`LoroValue`] without silent loss of precision:
/// integers past `i64::MAX` (`u64` only) cannot be stored in Loro as integers
/// and are refused rather than coerced to an imprecise `f64`.
fn scalar_value(value: &Value) -> Result<LoroValue, PortError> {
    match value {
        Value::Null => Ok(LoroValue::Null),
        Value::Bool(b) => Ok(LoroValue::Bool(*b)),
        Value::String(s) => Ok(LoroValue::String(s.clone().into())),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(LoroValue::I64(i))
            } else if n.is_u64() {
                Err(codec_error(
                    "an integer past i64::MAX cannot be stored without loss",
                ))
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                Ok(LoroValue::Double(f))
            } else {
                Err(codec_error("a number that cannot be stored"))
            }
        }
        Value::Array(_) | Value::Object(_) => Err(codec_error("expected a scalar value")),
    }
}

/// Validate every scalar in `root` recursively before mutating a [`LoroDoc`],
/// so a refused write never clears or partially modifies the document.
fn validate_value(root: &Value) -> Result<(), PortError> {
    let mut stack = vec![root];
    while let Some(value) = stack.pop() {
        match value {
            Value::Null | Value::Bool(_) | Value::String(_) => {}
            Value::Number(_) => {
                let _ = scalar_value(value)?;
            }
            Value::Array(items) => stack.extend(items),
            Value::Object(fields) => stack.extend(fields.values()),
        }
    }
    Ok(())
}

/// Write `value` into the map `map` at `key`, objects and arrays as
/// containers.
fn put_in_map(map: &LoroMap, key: &str, value: &Value) -> Result<(), PortError> {
    match value {
        Value::Object(fields) => {
            let child = map
                .insert_container(key, LoroMap::new())
                .map_err(codec_error)?;
            fill_map(&child, fields)
        }
        Value::Array(items) => {
            let child = map
                .insert_container(key, LoroList::new())
                .map_err(codec_error)?;
            fill_list(&child, items)
        }
        scalar => map.insert(key, scalar_value(scalar)?).map_err(codec_error),
    }
}

/// Write `value` into `list` at `index`, objects and arrays as containers.
fn put_in_list(list: &LoroList, index: usize, value: &Value) -> Result<(), PortError> {
    match value {
        Value::Object(fields) => {
            let child = list
                .insert_container(index, LoroMap::new())
                .map_err(codec_error)?;
            fill_map(&child, fields)
        }
        Value::Array(items) => {
            let child = list
                .insert_container(index, LoroList::new())
                .map_err(codec_error)?;
            fill_list(&child, items)
        }
        scalar => list
            .insert(index, scalar_value(scalar)?)
            .map_err(codec_error),
    }
}

fn fill_map(map: &LoroMap, fields: &Map<String, Value>) -> Result<(), PortError> {
    for (key, value) in fields {
        if !value.is_null() {
            put_in_map(map, key, value)?;
        }
    }
    Ok(())
}

fn fill_list(list: &LoroList, items: &[Value]) -> Result<(), PortError> {
    for (index, value) in items.iter().enumerate() {
        put_in_list(list, index, value)?;
    }
    Ok(())
}

/// The container `slot` holds, as a parent of the next segment.
fn as_parent(slot: Option<ValueOrContainer>) -> Result<Option<Parent>, PortError> {
    match slot {
        None => Ok(None),
        Some(ValueOrContainer::Container(Container::Map(map))) => Ok(Some(Parent::Map(map))),
        Some(ValueOrContainer::Container(Container::List(list))) => Ok(Some(Parent::List(list))),
        Some(_) => Err(codec_error(
            "a segment under a value that holds no children",
        )),
    }
}

impl LoroCodec {
    /// Walk `path` (the segments after `state`) to the parent of its last
    /// segment, creating missing maps unless `value` deletes. `None`: a
    /// delete under a missing place, which changes nothing.
    fn parent_of(
        doc: &LoroDoc,
        path: &[String],
        create: bool,
    ) -> Result<Option<Parent>, PortError> {
        let mut parent = Parent::Map(doc.get_map(STATE_ROOT));
        let Some((_, intermediate)) = path.split_last() else {
            return Ok(Some(parent));
        };
        for segment in intermediate {
            let next = match &parent {
                Parent::Map(map) => match as_parent(map.get(segment))? {
                    Some(found) => found,
                    None if create => Parent::Map(
                        map.insert_container(segment, LoroMap::new())
                            .map_err(codec_error)?,
                    ),
                    None => return Ok(None),
                },
                Parent::List(list) => {
                    let index = list_index(segment, list.len(), false)?;
                    match as_parent(list.get(index))? {
                        Some(found) => found,
                        None => return Err(codec_error("a list index past the end")),
                    }
                }
            };
            parent = next;
        }
        Ok(Some(parent))
    }

    fn set_inner(doc: &LoroDoc, pointer: &str, value: &Value) -> Result<(), PortError> {
        let all = segments(pointer).map_err(|e| codec_error(format!("{e:?}")))?;
        let Some((root, path)) = all.split_first() else {
            return Err(codec_error("a pointer outside /state"));
        };
        if root != STATE_ROOT {
            return Err(codec_error("a pointer outside /state"));
        }
        validate_value(value)?;
        let Some((last, _)) = path.split_last() else {
            // `/state` itself: an object replaces every key.
            let Value::Object(fields) = value else {
                return Err(codec_error("/state takes an object"));
            };
            let state = doc.get_map(STATE_ROOT);
            state.clear().map_err(codec_error)?;
            return fill_map(&state, fields);
        };
        let Some(parent) = Self::parent_of(doc, path, !value.is_null())? else {
            return Ok(());
        };
        match parent {
            Parent::Map(map) => {
                if value.is_null() {
                    if map.get(last).is_some() {
                        map.delete(last).map_err(codec_error)?;
                    }
                    Ok(())
                } else {
                    put_in_map(&map, last, value)
                }
            }
            Parent::List(list) => {
                let index = list_index(last, list.len(), !value.is_null())?;
                if index < list.len() {
                    list.delete(index, 1).map_err(codec_error)?;
                }
                if value.is_null() {
                    Ok(())
                } else {
                    put_in_list(&list, index, value)
                }
            }
        }
    }
}

impl StateCodec for LoroCodec {
    type Doc = LoroDoc;

    fn header(&self) -> &'static [u8] {
        CODEC_HEADER
    }

    fn empty(&self, peer: PeerId) -> Result<LoroDoc, PortError> {
        let doc = LoroDoc::new();
        doc.set_peer_id(peer.0).map_err(codec_error)?;
        Ok(doc)
    }

    /// `doc.fork()` gives a new random peer, so the fork takes `doc`'s back;
    /// remote changes still waiting for a dependency come along.
    fn fork(&self, doc: &LoroDoc) -> Result<LoroDoc, PortError> {
        let fork = doc.fork();
        fork.set_peer_id(doc.peer_id()).map_err(codec_error)?;
        if let Some(pending) = doc.export_pending_updates().map_err(codec_error)? {
            fork.import(&pending).map_err(codec_error)?;
        }
        Ok(fork)
    }

    /// A refused set writes nothing: every refusal of [`Self::set_inner`]
    /// comes before its first write (a missing map is created only on a
    /// path that then cannot fail). Loro has no rollback, so committing only
    /// on `Ok` would not undo a write either: an uncommitted op is committed
    /// by the next export. The store applies every call to a fork it drops
    /// on any refusal.
    fn set(&self, doc: &mut LoroDoc, pointer: &str, value: &Value) -> Result<(), PortError> {
        let outcome = Self::set_inner(doc, pointer, value);
        if outcome.is_ok() {
            doc.commit();
        }
        outcome
    }

    fn snapshot(&self, doc: &LoroDoc) -> Result<Vec<u8>, PortError> {
        doc.commit();
        doc.export(ExportMode::Snapshot)
            .map(headed)
            .map_err(codec_error)
    }

    fn delta(&self, doc: &LoroDoc, since: &[u8]) -> Result<Vec<u8>, PortError> {
        doc.commit();
        let since = VersionVector::decode(since).map_err(codec_error)?;
        doc.export(ExportMode::updates(&since))
            .map(headed)
            .map_err(codec_error)
    }

    fn version(&self, doc: &LoroDoc) -> Result<Vec<u8>, PortError> {
        doc.commit();
        Ok(doc.oplog_vv().encode())
    }

    fn import(&self, doc: &mut LoroDoc, blob: &[u8]) -> Result<(), PortError> {
        doc.import(strip_header(blob)?)
            .map(|_| ())
            .map_err(codec_error)
    }

    fn value(&self, doc: &LoroDoc) -> Result<Value, PortError> {
        let mut whole = match Value::from(doc.get_deep_value()) {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        whole
            .entry(STATE_ROOT)
            .or_insert_with(|| Value::Object(Map::new()));
        Ok(Value::Object(whole))
    }
}

/// What an import changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Imported {
    /// Changes were applied to the document.
    pub(crate) applied: bool,
    /// Changes wait for a dependency.
    pub(crate) pending: bool,
}

impl LoroCodec {
    /// [`StateCodec::import`], saying what it changed.
    pub(crate) fn import_status(doc: &LoroDoc, blob: &[u8]) -> Result<Imported, PortError> {
        let status = doc.import(strip_header(blob)?).map_err(codec_error)?;
        Ok(Imported {
            applied: !status.success.is_empty(),
            pending: status.pending.is_some_and(|range| !range.is_empty()),
        })
    }

    /// Remote changes `doc` holds that wait for a dependency, as a headed
    /// delta: what a compaction keeps beside its snapshot.
    pub(crate) fn pending(doc: &LoroDoc) -> Result<Option<Vec<u8>>, PortError> {
        Ok(doc
            .export_pending_updates()
            .map_err(codec_error)?
            .map(headed))
    }

    /// `/state` of `doc`, as JSON.
    pub(crate) fn state(doc: &LoroDoc) -> Map<String, Value> {
        match Value::from(doc.get_map(STATE_ROOT).get_deep_value()) {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc(peer: u64) -> LoroDoc {
        LoroCodec.empty(PeerId(peer)).expect("an empty doc")
    }

    fn set(doc: &mut LoroDoc, pointer: &str, value: Value) -> Result<(), PortError> {
        LoroCodec.set(doc, pointer, &value)
    }

    fn state(doc: &LoroDoc) -> Value {
        LoroCodec.value(doc).expect("a value")["state"].clone()
    }

    #[test]
    fn pointers_decode_per_rfc_6901() {
        assert_eq!(segments(""), Ok(vec![]));
        assert_eq!(
            segments("/state/a~1b/c~0d"),
            Ok(vec!["state".into(), "a/b".into(), "c~d".into()])
        );
        assert_eq!(segments("state"), Err(PointerError::NoSlash));
        assert_eq!(segments("/state//x"), Err(PointerError::EmptySegment));
        assert_eq!(segments("/state/a~2"), Err(PointerError::BadEscape));
        assert_eq!(segments("/state/a~"), Err(PointerError::BadEscape));
    }

    #[test]
    fn objects_become_maps_arrays_lists_and_null_deletes() {
        let mut d = doc(1);
        assert_eq!(state(&d), json!({}));
        set(
            &mut d,
            "/state",
            json!({"a": 1, "o": {"x": [1, {"y": true}]}}),
        )
        .expect("set");
        assert_eq!(state(&d), json!({"a": 1, "o": {"x": [1, {"y": true}]}}));
        set(&mut d, "/state/o/x/1/y", json!(false)).expect("deep set");
        set(&mut d, "/state/o/x/-", json!("end")).expect("push");
        set(&mut d, "/state/o/x/0", json!(9)).expect("replace");
        set(&mut d, "/state/new/deep", json!(2.5)).expect("created map");
        set(&mut d, "/state/a", Value::Null).expect("delete");
        set(&mut d, "/state/missing/x", Value::Null).expect("delete under nothing");
        assert_eq!(
            state(&d),
            json!({"o": {"x": [9, {"y": false}, "end"]}, "new": {"deep": 2.5}})
        );
        set(&mut d, "/state/o/x/1", Value::Null).expect("delete element");
        assert_eq!(state(&d)["o"]["x"], json!([9, "end"]));
        set(&mut d, "/state", json!({"only": "this"})).expect("replace all");
        assert_eq!(state(&d), json!({"only": "this"}));
    }

    #[test]
    fn unsettable_places_are_codec_errors() {
        let mut d = doc(1);
        set(&mut d, "/state", json!({"n": 1, "l": [1]})).expect("set");
        for (pointer, value) in [
            ("/state/n/x", json!(1)),
            ("/state/l/5", json!(1)),
            ("/state/l/01", json!(1)),
            ("/state/l/x", json!(1)),
            ("/state/l/-", Value::Null),
            ("/state", json!(3)),
            ("/draft/x", json!(1)),
            ("", json!({})),
        ] {
            let before = LoroCodec.version(&d).expect("version");
            assert!(
                matches!(set(&mut d, pointer, value), Err(PortError::Codec(_))),
                "{pointer}"
            );
            assert_eq!(
                LoroCodec.version(&d).expect("version"),
                before,
                "{pointer} wrote nothing"
            );
        }
        assert_eq!(state(&d), json!({"n": 1, "l": [1]}));
    }

    #[test]
    fn blobs_are_headed_and_round_trip() {
        let mut a = doc(7);
        set(&mut a, "/state/x", json!(1)).expect("set");
        let v1 = LoroCodec.version(&a).expect("version");
        set(&mut a, "/state/y", json!("two")).expect("set");
        let snapshot = LoroCodec.snapshot(&a).expect("snapshot");
        let delta = LoroCodec.delta(&a, &v1).expect("delta");
        assert!(snapshot.starts_with(CODEC_HEADER));
        assert!(delta.starts_with(CODEC_HEADER));

        let mut b = doc(8);
        LoroCodec.import(&mut b, &snapshot).expect("import");
        assert_eq!(state(&b), json!({"x": 1, "y": "two"}));
        LoroCodec.import(&mut b, &delta).expect("idempotent");
        assert_eq!(state(&b), json!({"x": 1, "y": "two"}));
        assert_eq!(
            LoroCodec.import(&mut b, &snapshot[CODEC_HEADER.len()..]),
            Err(PortError::Header)
        );
        assert!(LoroCodec.delta(&a, b"not a version").is_err());
    }

    #[test]
    fn a_fork_keeps_the_peer_and_is_independent() {
        let mut a = doc(42);
        set(&mut a, "/state/x", json!(1)).expect("set");
        let mut fork = LoroCodec.fork(&a).expect("fork");
        assert_eq!(fork.peer_id(), 42);
        set(&mut fork, "/state/x", json!(2)).expect("set");
        assert_eq!(state(&a), json!({"x": 1}));
        assert_eq!(state(&fork), json!({"x": 2}));
    }

    #[test]
    fn a_fork_carries_pending_remote_changes() {
        let mut source = doc(1);
        let v0 = LoroCodec.version(&source).expect("v");
        set(&mut source, "/state/a", json!(1)).expect("set");
        let first = LoroCodec.delta(&source, &v0).expect("delta");
        let v1 = LoroCodec.version(&source).expect("v");
        set(&mut source, "/state/b", json!(2)).expect("set");
        let second = LoroCodec.delta(&source, &v1).expect("delta");

        let mut receiver = doc(2);
        let status = LoroCodec::import_status(&receiver, &second).expect("import");
        assert!(status.pending && !status.applied);
        let mut fork = LoroCodec.fork(&receiver).expect("fork");
        LoroCodec.import(&mut fork, &first).expect("import");
        assert_eq!(state(&fork), json!({"a": 1, "b": 2}));
        LoroCodec.import(&mut receiver, &first).expect("import");
        assert_eq!(state(&receiver), json!({"a": 1, "b": 2}));
    }

    #[test]
    fn integers_past_i64_max_are_refused_by_codec() {
        let mut d = doc(1);
        let too_big: Value = serde_json::from_str("9223372036854775809").expect("u64");
        assert!(matches!(
            set(&mut d, "/state/big", too_big),
            Err(PortError::Codec(_))
        ));
        assert_eq!(state(&d), json!({}));
        // Boundaries that Loro represents losslessly still work.
        set(&mut d, "/state/max", json!(i64::MAX)).expect("i64::MAX");
        set(&mut d, "/state/min", json!(i64::MIN)).expect("i64::MIN");
        set(&mut d, "/state/neg_zero", json!(-0.0)).expect("-0.0");
        assert_eq!(state(&d)["max"], json!(i64::MAX));
        assert_eq!(state(&d)["min"], json!(i64::MIN));
    }

    /// LOW 2: a refused write (e.g. an unrepresentable integer anywhere inside
    /// the replacement value) validates before mutating or clearing the
    /// `LoroDoc`, leaving a populated document completely unchanged.
    #[test]
    fn refused_writes_never_mutate_or_clear_a_populated_document() {
        let mut d = doc(1);
        let initial = json!({
            "keep": 1,
            "list": [10, 20],
            "nested": {"x": "hi"},
        });
        set(&mut d, "/state", initial.clone()).expect("initial");
        let before_version = LoroCodec.version(&d).expect("version");
        let too_big: Value = serde_json::from_str("9223372036854775809").expect("u64");

        for (label, pointer, value) in [
            (
                "whole /state replacement",
                "/state",
                json!({"ok": 1, "bad": too_big.clone()}),
            ),
            (
                "new intermediate path",
                "/state/brand_new/deep",
                json!({"ok": 2, "bad": too_big.clone()}),
            ),
            (
                "list element replacement",
                "/state/list/0",
                json!([1, too_big.clone()]),
            ),
            (
                "nested map replacement",
                "/state/nested",
                json!({"ok": 3, "bad": too_big}),
            ),
        ] {
            assert!(
                matches!(set(&mut d, pointer, value), Err(PortError::Codec(_))),
                "{label}: must be refused"
            );
            assert_eq!(
                LoroCodec.version(&d).expect("version"),
                before_version,
                "{label}: oplog must remain unchanged"
            );
            assert_eq!(
                state(&d),
                initial,
                "{label}: document contents must remain unchanged"
            );
        }
    }
}
