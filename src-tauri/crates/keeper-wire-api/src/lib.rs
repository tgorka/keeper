//! keeper's local socket envelope, `keeper.wire.v1` (story 123.3; MA/AD-3 as
//! amended by O-123-WIRE-1, MA/AD-4).
//!
//! - [`frame`]: the frames, one JSON object per line, `serde` types and no
//!   generated code; [`schema`] commits their JSON Schema and checks a change
//!   against the last release's.
//! - [`error`]: keeper's fixed sentence for each code and error kind (m1).
//! - [`place`]: `<data dir>/wire/wire.sock`, the path-length check and the
//!   directory checks; [`lock`]: the data directory's lock.
//! - [`client`]: a client that refuses a listener that is not its user's,
//!   says `hello`, carries many calls on one connection and sends `cancel`
//!   when its caller drops a call; [`client::RawLink`] carries lines as they
//!   are, for the native-messaging host.
//! - [`browser`]: the browser door's host name, pinned extension id, message
//!   limit and host manifests (KD/AD-6).
//!
//! Role `transport` (MA-G3): no first-party edge, and none of `tonic`,
//! `prost`, `hyper` or `tower`.

pub mod browser;
pub mod client;
pub mod error;
pub mod frame;
pub mod lock;
pub mod place;
pub mod schema;

pub use error::sentence;
pub use frame::*;
pub use lock::{admit, Admission, DataLock, LockError};
pub use place::{socket_path, PlaceError};

/// Whether `id` is a ULID in its canonical spelling: 26 characters of
/// Crockford base32, upper case, the first at most `7`. Any other spelling
/// is not a call id here.
#[must_use]
pub fn is_call_id(id: &str) -> bool {
    id.len() == 26
        && id.as_bytes()[0] <= b'7'
        && id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'))
}

/// The most bytes of a T3 conversation's id ([`is_t3_thread`]): as many as
/// keeper reads of one from T3 itself. T3 nests them, one of a delegated
/// conversation holding its parent's.
pub const T3_THREAD_MAX_BYTES: usize = 512;

/// Whether `id` has the shape of a T3 conversation's id: at most
/// [`T3_THREAD_MAX_BYTES`] ASCII letters, digits and `-._~:%`, beginning with a
/// letter or a digit. What has another shape is not handed on, whatever it is:
/// it may be anybody's text.
#[must_use]
pub fn is_t3_thread(id: &str) -> bool {
    id.len() <= T3_THREAD_MAX_BYTES
        && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && id.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':' | b'%')
        })
}

/// A fresh call id.
#[must_use]
pub fn new_call_id() -> String {
    ulid::Ulid::new().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_t3_thread_is_a_short_word_of_few_letters() {
        for id in [
            "a",
            "0b7c2f4e-1111-4222-8333-944455556666",
            "thread:delegated%3Amcp%3Alaunch_1.2~x",
            &"a".repeat(T3_THREAD_MAX_BYTES),
        ] {
            assert!(is_t3_thread(id), "{id}");
        }
        for id in [
            "",
            " a",
            "a ",
            "a b",
            "-a",
            "%3A",
            "a/b",
            "a\nb",
            "a\0",
            "a\u{202e}b",
            "w\u{105}tek",
            "a=b",
            "\"a\"",
            &"a".repeat(T3_THREAD_MAX_BYTES + 1),
        ] {
            assert!(!is_t3_thread(id), "{id:?}");
        }
    }
}
