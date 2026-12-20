//! Conventions every stream of the catalogue shares (KD/AD-9).
//!
//! A stream whose first events form an opening set — `a2ui.state_watch`'s
//! full batch per live surface (A2UI/AD-12) — marks the end of that set with
//! one ordinary event whose output is `{"opening_complete":{"count":n}}`,
//! `n` being how many events came before it. Every channel relays it
//! unchanged (the shell's `core_watch`, the socket), so a follower anywhere
//! tells the opening from the live changes after it. The key is reserved: no
//! operation's own output is an object whose one key is
//! [`OPENING_COMPLETE`]. An operation's output schema does not name the
//! boundary; it is a convention of the stream, not of the operation.

use serde_json::{json, Value};

/// The reserved key of the opening boundary event.
pub const OPENING_COMPLETE: &str = "opening_complete";

/// The boundary event after `count` opening events.
#[must_use]
pub fn opening_complete(count: u64) -> Value {
    json!({ OPENING_COMPLETE: { "count": count } })
}

/// The count `output` carries when it is the boundary event, else `None`:
/// an object whose one key is [`OPENING_COMPLETE`] holding `{"count": n}`.
#[must_use]
pub fn opening_count(output: &Value) -> Option<u64> {
    let object = output.as_object()?;
    if object.len() != 1 {
        return None;
    }
    let inner = object.get(OPENING_COMPLETE)?.as_object()?;
    if inner.len() != 1 {
        return None;
    }
    inner.get("count")?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boundary_carries_its_count_and_reads_back() {
        let boundary = opening_complete(3);
        assert_eq!(boundary, json!({"opening_complete": {"count": 3}}));
        assert_eq!(opening_count(&boundary), Some(3));
        assert_eq!(opening_count(&opening_complete(0)), Some(0));
    }

    #[test]
    fn nothing_else_reads_as_the_boundary() {
        for other in [
            json!({"surfaceId": "orders", "revision": 1, "messages": []}),
            json!({"opening_complete": {"count": 1}, "revision": 2}),
            json!({"opening_complete": {"count": -1}}),
            json!({"opening_complete": {"count": 1, "extra": true}}),
            json!({"opening_complete": 1}),
            json!("opening_complete"),
            json!(null),
        ] {
            assert_eq!(opening_count(&other), None, "{other}");
        }
    }
}
