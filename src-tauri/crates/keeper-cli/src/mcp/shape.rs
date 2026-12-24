//! The result shape (SR-8, m9): what a tool answers, how a long answer is
//! paged and what its cursor holds.
//!
//! 123.1's W7 (b) observed no client handing a `structuredContent`-only
//! value to the model (the report records Claude Code, Cursor and VS Code as
//! owed), so the data goes in the text block, as the specification's
//! backwards-compatibility rule asks: every result carries
//! `structuredContent`, valid against its tool's `outputSchema`, and the same
//! value as compact JSON in its one text block. The ceilings count the text.
//!
//! A cursor is the door's own and holds no state: the page's position and a
//! digest of the call it belongs to. Asking for the next page runs the read
//! again and cuts the next slice, so a cursor works only for a read and only
//! with the call that produced it.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use keeper_wire_api::Detail;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// `concise` keeps at most this many items of a list (MA/AD-8).
pub const CONCISE_ITEMS: usize = 10;
/// The bytes of a `concise` page's `result`: B4's 8 000 bytes less the
/// envelope around it.
pub const CONCISE_BYTES: usize = 7_000;
/// The bytes of a `full` page's `result`: B4's 40 000 bytes less the
/// envelope around it.
pub const FULL_BYTES: usize = 38_000;

/// Where the next page starts: an item of the list at `pointer`, a byte of
/// the string at `pointer`, or, for an operation that pages itself, the
/// operation's own cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "m", rename_all = "snake_case")]
pub enum Position {
    Items {
        p: String,
        o: usize,
    },
    /// `d` is the digest of the whole string, so that no page is of another one.
    Text {
        p: String,
        o: usize,
        d: String,
    },
    Op {
        c: Value,
    },
}

#[derive(Serialize, Deserialize)]
struct Token {
    v: u8,
    k: String,
    #[serde(flatten)]
    at: Position,
}

/// The digest a cursor carries: the call it pages, and nothing else.
#[must_use]
pub fn call_key(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    hash.finalize()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A cursor for `at` in the call `key`.
#[must_use]
pub fn encode(key: &str, at: &Position) -> String {
    let token = Token {
        v: 1,
        k: key.to_owned(),
        at: at.clone(),
    };
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(&token).unwrap_or_default())
}

/// The position `cursor` holds when it was given for the call `key`.
#[must_use]
pub fn decode(key: &str, cursor: &str) -> Option<Position> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let token: Token = serde_json::from_slice(&bytes).ok()?;
    (token.v == 1 && token.k == key).then_some(token.at)
}

/// One page of an answer.
#[derive(Debug, PartialEq)]
pub struct Page {
    pub result: Value,
    pub next: Option<Position>,
}

fn size(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// The bytes and the item cap of a page at `detail`.
fn bounds(detail: Detail) -> (usize, Option<usize>) {
    match detail {
        Detail::Concise => (CONCISE_BYTES, Some(CONCISE_ITEMS)),
        Detail::Full => (FULL_BYTES, None),
    }
}

/// For an operation that pages itself: how many leading items of the
/// answer's longest list fit the page at `detail`, when that is fewer than
/// it holds (at least one); `None` when the answer fits as it is.
#[must_use]
pub fn fitting(answer: &Value, detail: Detail) -> Option<usize> {
    let (budget, cap) = bounds(detail);
    let pointer = longest_list(answer)?;
    let items = answer.pointer(&pointer)?.as_array()?;
    let over = cap.is_some_and(|cap| items.len() > cap) || size(answer) > budget;
    if !over || items.len() <= 1 {
        return None;
    }
    let max = cap.map_or(items.len(), |cap| cap.min(items.len()));
    let n = largest(max, |n| {
        size(&with_items(answer, &pointer, &items[..n])) <= budget
    });
    (n < items.len()).then_some(n)
}

/// The list to page: the answer itself, or the longest list among its
/// members and its members' members.
fn longest_list(value: &Value) -> Option<String> {
    if value.is_array() {
        return Some(String::new());
    }
    let mut best: Option<(usize, String)> = None;
    let mut consider = |pointer: String, candidate: &Value| {
        if let Value::Array(items) = candidate {
            if best.as_ref().is_none_or(|(len, _)| items.len() > *len) {
                best = Some((items.len(), pointer));
            }
        }
    };
    let Value::Object(members) = value else {
        return None;
    };
    for (key, member) in members {
        let pointer = format!("/{}", escape(key));
        consider(pointer.clone(), member);
        if let Value::Object(inner) = member {
            for (key, value) in inner {
                consider(format!("{pointer}/{}", escape(key)), value);
            }
        }
    }
    best.map(|(_, pointer)| pointer)
}

/// The longest string anywhere in the answer.
fn longest_string(value: &Value, pointer: &str, best: &mut Option<(usize, String)>) {
    match value {
        Value::String(text) => {
            if best.as_ref().is_none_or(|(len, _)| text.len() > *len) {
                *best = Some((text.len(), pointer.to_owned()));
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                longest_string(item, &format!("{pointer}/{i}"), best);
            }
        }
        Value::Object(members) => {
            for (key, member) in members {
                longest_string(member, &format!("{pointer}/{}", escape(key)), best);
            }
        }
        _ => {}
    }
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// The largest `n` in `1..=max` for which `fits(n)` holds, `fits` being
/// monotone; `1` when none does.
fn largest(max: usize, fits: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (1, max);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if fits(mid) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

fn with_items(answer: &Value, pointer: &str, items: &[Value]) -> Value {
    let mut page = answer.clone();
    if let Some(slot) = page.pointer_mut(pointer) {
        *slot = Value::Array(items.to_vec());
    }
    page
}

fn with_text(answer: &Value, pointer: &str, text: &str) -> Value {
    let mut page = answer.clone();
    if let Some(slot) = page.pointer_mut(pointer) {
        *slot = Value::String(text.to_owned());
    }
    page
}

/// One page of `answer` at `at` (the first when `None`): `concise` keeps at
/// most [`CONCISE_ITEMS`] items of the longest list; either detail keeps the
/// page within its bytes, cutting the list, or else the longest string, by
/// the cursor. `None` when `at` does not fit `answer`.
#[must_use]
pub fn page(answer: Value, detail: Detail, at: Option<&Position>) -> Option<Page> {
    let (budget, cap) = bounds(detail);
    let list = match at {
        Some(Position::Items { p, .. }) => Some(p.clone()),
        Some(Position::Text { .. }) => None,
        // Only an operation that pages itself is resumed by its cursor.
        Some(Position::Op { .. }) => return None,
        None => longest_list(&answer),
    };
    if let Some(pointer) = list {
        let offset = match at {
            Some(Position::Items { o, .. }) => *o,
            _ => 0,
        };
        let items = answer.pointer(&pointer)?.as_array()?;
        if at.is_some() && offset >= items.len() {
            return None;
        }
        let rest = &items[offset.min(items.len())..];
        let over = cap.is_some_and(|cap| rest.len() > cap) || size(&answer) > budget;
        if at.is_some() || over {
            let max = cap.map_or(rest.len(), |cap| cap.min(rest.len()));
            let n = if max == 0 {
                0
            } else {
                largest(max, |n| {
                    size(&with_items(&answer, &pointer, &rest[..n])) <= budget
                })
            };
            let next = (offset + n < items.len()).then(|| Position::Items {
                p: pointer.clone(),
                o: offset + n,
            });
            return Some(Page {
                result: with_items(&answer, &pointer, &rest[..n]),
                next,
            });
        }
        return Some(Page {
            result: answer,
            next: None,
        });
    }
    let (pointer, offset) = match at {
        Some(Position::Text { p, o, .. }) => (p.clone(), *o),
        _ => {
            if size(&answer) <= budget {
                return Some(Page {
                    result: answer,
                    next: None,
                });
            }
            let mut best = None;
            longest_string(&answer, "", &mut best);
            match best {
                Some((_, pointer)) => (pointer, 0),
                None => {
                    return Some(Page {
                        result: answer,
                        next: None,
                    })
                }
            }
        }
    };
    let text = answer.pointer(&pointer)?.as_str()?;
    let digest = call_key(&[text]);
    if matches!(at, Some(Position::Text { d, .. }) if *d != digest) {
        return None;
    }
    if !text.is_char_boundary(offset) || (at.is_some() && offset >= text.len()) {
        return None;
    }
    let rest = &text[offset..];
    // The byte lengths a slice may end at: char boundaries of `rest`.
    let ends: Vec<usize> = rest.char_indices().map(|(i, c)| i + c.len_utf8()).collect();
    let n = if ends.is_empty() {
        0
    } else {
        ends[largest(ends.len(), |k| {
            size(&with_text(&answer, &pointer, &rest[..ends[k - 1]])) <= budget
        }) - 1]
    };
    let next = (offset + n < text.len()).then(|| Position::Text {
        p: pointer.clone(),
        o: offset + n,
        d: digest,
    });
    Some(Page {
        result: with_text(&answer, &pointer, &rest[..n]),
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A string cut in pages is one string: where it became another one meanwhile,
    /// the cursor of the page before leads nowhere.
    #[test]
    fn a_page_of_a_text_is_of_the_text_the_page_before_was_of() {
        let answer = |of: &str| json!({"text": of.repeat(FULL_BYTES)});
        let first = page(answer("a"), Detail::Concise, None).expect("a page");
        let next = first.next.expect("more");
        let second = page(answer("a"), Detail::Concise, Some(&next)).expect("a page");
        assert!(second.result["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
        assert_eq!(page(answer("b"), Detail::Concise, Some(&next)), None);
    }
}
