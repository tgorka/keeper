//! The bytes of a command that takes a file, in whichever shape this system's web view handed them over.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::Value;
use tauri::ipc::InvokeBody;

/// A body that holds bytes, not copied yet.
///
/// The page sends a raw body, and everywhere but on Android that is what arrives. Tauri cannot read a
/// request's body there and hands over JSON alone ([`InvokeBody`]), so the page sends `{"base64": "…"}`
/// (`src/lib/ipc/binary-body.ts`). Where Tauri's own protocol fails on another system, it goes the way it
/// goes on Android and makes a list of numbers of a raw body.
#[derive(Debug)]
pub(crate) enum BinaryBody<'a> {
    Raw(&'a [u8]),
    Base64(&'a str),
    Numbers(&'a [Value]),
}

impl<'a> BinaryBody<'a> {
    /// `None` for a body of any other shape.
    pub(crate) fn of(body: &'a InvokeBody) -> Option<Self> {
        match body {
            InvokeBody::Raw(bytes) => Some(Self::Raw(bytes)),
            InvokeBody::Json(Value::Array(numbers)) => Some(Self::Numbers(numbers)),
            InvokeBody::Json(json) => json.get("base64")?.as_str().map(Self::Base64),
        }
    }

    /// How many bytes [`Self::read`] gives, known without making them.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Raw(bytes) => bytes.len(),
            Self::Numbers(numbers) => numbers.len(),
            Self::Base64(text) => {
                let padding = text.bytes().rev().take_while(|byte| *byte == b'=').count();
                (text.len() / 4 * 3).saturating_sub(padding)
            }
        }
    }

    /// A copy of the bytes; `None` where the text or the numbers are none.
    pub(crate) fn read(&self) -> Option<Vec<u8>> {
        match self {
            Self::Raw(bytes) => Some(bytes.to_vec()),
            Self::Base64(text) => STANDARD.decode(text).ok(),
            Self::Numbers(numbers) => numbers
                .iter()
                .map(|number| u8::try_from(number.as_u64()?).ok())
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(body: &InvokeBody) -> Option<Vec<u8>> {
        let body = BinaryBody::of(body)?;
        let bytes = body.read()?;
        assert_eq!(body.len(), bytes.len(), "the length told before");
        Some(bytes)
    }

    #[test]
    fn the_same_bytes_are_read_from_every_shape_they_arrive_in() {
        // Every length of the last group of base64, and every value of a byte.
        for length in [0, 1, 2, 3, 4, 256] {
            let bytes: Vec<u8> = (0..=255).take(length).collect();
            let text = STANDARD.encode(&bytes);
            for body in [
                InvokeBody::Raw(bytes.clone()),
                InvokeBody::Json(json!({ "base64": text })),
                InvokeBody::Json(json!(bytes)),
            ] {
                assert_eq!(read(&body).as_ref(), Some(&bytes), "{body:?}");
            }
        }
    }

    #[test]
    fn what_holds_no_bytes_is_refused() {
        for json in [
            json!(null),
            json!({}),
            json!("dGVh"),
            json!({ "base64": 7 }),
            json!({ "base64": "no base64!" }),
            json!({ "base64": "dGV" }),
            json!([1, 256]),
            json!([-1]),
            json!([1.5]),
            json!(["1"]),
        ] {
            assert_eq!(read(&InvokeBody::Json(json.clone())), None, "{json}");
        }
    }
}
