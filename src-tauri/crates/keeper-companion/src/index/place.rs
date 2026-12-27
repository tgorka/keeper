//! Where a row stands on its shelf, and the cursor of the page that ends
//! there. A page goes on after the last row it gave, not after a count of
//! them: a row that comes or leaves above it neither skips nor repeats one.

use std::cmp::Reverse;
use std::fmt::Write as _;

use keeper_companion_api::Shelf;

/// How a pinned conversation sorts within its group: keyed pins come first,
/// ascending by the server's `pinOrderKey`; keyless pins (and unpinned rows)
/// follow in recency order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PinKey<'a> {
    Key(&'a str),
    None,
}

/// A row's place on its shelf, first to last: its group, its pin order key
/// when pinned, the newest first, then the machine it is on and its id: two
/// machines may hold the same one. This device's own has an empty name here. A row
/// with no time comes last in its group.
pub(super) type Place<'a> = (u8, PinKey<'a>, Reverse<Option<u64>>, &'a str, &'a str);

/// The place a page ended at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    group: u8,
    pin_key: Option<String>,
    at_ms: Option<u64>,
    environment: String,
    id: String,
}

/// A shelf's own letter: no shelf reads another's cursor.
fn letter(shelf: Shelf) -> &'static str {
    match shelf {
        Shelf::Active => "a",
        Shelf::Settled => "s",
        Shelf::Archived => "r",
    }
}

fn digits(text: &str) -> Option<u64> {
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

fn encode_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.as_bytes() {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_hex(text: &str) -> Option<String> {
    let (pairs, rem) = text.as_bytes().as_chunks::<2>();
    if pairs.is_empty() || !rem.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(pairs.len());
    for &[hi, lo] in pairs {
        bytes.push((hex_nibble(hi)? << 4) | hex_nibble(lo)?);
    }
    String::from_utf8(bytes).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

impl Mark {
    pub fn of((group, pin_key, Reverse(at_ms), environment, id): Place<'_>) -> Self {
        Self {
            group,
            pin_key: match pin_key {
                PinKey::Key(key) => Some(key.to_owned()),
                PinKey::None => None,
            },
            at_ms,
            environment: environment.to_owned(),
            id: id.to_owned(),
        }
    }

    pub fn place(&self) -> Place<'_> {
        let pin_key = match self.pin_key.as_deref() {
            Some(key) => PinKey::Key(key),
            None => PinKey::None,
        };
        (
            self.group,
            pin_key,
            Reverse(self.at_ms),
            &self.environment,
            &self.id,
        )
    }

    /// The cursor a page of `shelf` answers.
    pub fn cursor(&self, shelf: Shelf) -> String {
        let at_ms = self.at_ms.map(|at| at.to_string()).unwrap_or_default();
        let pin_hex = self.pin_key.as_deref().map(encode_hex).unwrap_or_default();
        let environment = encode_hex(&self.environment);
        let (letter, group) = (letter(shelf), self.group);
        format!(
            "{letter}.{group}.{at_ms}.{pin_hex}.{environment}.{}",
            self.id
        )
    }

    /// What [`Mark::cursor`] wrote for the same shelf; `None` for anything
    /// else.
    pub fn read(shelf: Shelf, cursor: &str) -> Option<Self> {
        let mut parts = cursor.splitn(6, '.');
        let (of, group, at_ms, pin_hex, environment, id) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        if of != letter(shelf) || id.is_empty() {
            return None;
        }
        let pin_key = if pin_hex.is_empty() {
            None
        } else {
            Some(decode_hex(pin_hex)?)
        };
        Some(Self {
            group: u8::try_from(digits(group)?).ok()?,
            pin_key,
            at_ms: match at_ms {
                "" => None,
                at_ms => Some(digits(at_ms)?),
            },
            environment: match environment {
                "" => String::new(),
                environment => decode_hex(environment)?,
            },
            id: id.to_owned(),
        })
    }
}
