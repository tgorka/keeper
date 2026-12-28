//! The bytes of a command that takes a file, in whichever shape this system's web view handed them over.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use tauri::ipc::InvokeBody;

/// A body that holds bytes, not copied yet.
///
/// The page sends a raw body, and everywhere but on Android that is what arrives. Tauri cannot read a
/// request's body there and hands over JSON alone ([`InvokeBody`]), so the page sends `{"base64": "…"}`
/// (`src/lib/ipc/binary-body.ts`). That is the one exception to the rule that no media crosses as base64
/// (`AGENTS.md`), so it is refused on every other system, and goes once Tauri hands over raw bodies there.
///
/// A list of numbers is refused. Tauri makes one of a raw body when it could not read the first answer of
/// a call and makes the call once more: the file may have been taken by then, and would go out twice.
#[derive(Debug)]
pub(crate) enum BinaryBody<'a> {
    Raw(&'a [u8]),
    Base64 { text: &'a str, length: usize },
}

impl<'a> BinaryBody<'a> {
    /// `None` for a body of any other shape, or of one that has no place on this system.
    pub(crate) fn of(body: &'a InvokeBody) -> Option<Self> {
        Self::on(cfg!(target_os = "android"), body)
    }

    /// [`Self::of`] on Android, or on any other system.
    pub(crate) fn on(android: bool, body: &'a InvokeBody) -> Option<Self> {
        match body {
            InvokeBody::Raw(bytes) => Some(Self::Raw(bytes)),
            InvokeBody::Json(_) if !android => None,
            InvokeBody::Json(json) => {
                let text = json.get("base64")?.as_str()?;
                let length = decoded_length(text)?;
                Some(Self::Base64 { text, length })
            }
        }
    }

    /// How many bytes [`Self::read`] gives, known without making them.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Raw(bytes) => bytes.len(),
            Self::Base64 { length, .. } => *length,
        }
    }

    /// A copy of the bytes; `None` where the text is no base64.
    pub(crate) fn read(&self) -> Option<Vec<u8>> {
        match self {
            Self::Raw(bytes) => Some(bytes.to_vec()),
            Self::Base64 { text, .. } => STANDARD.decode(text).ok(),
        }
    }
}

/// How many bytes `text` stands for. `None` where it cannot be whole base64: a length that padding could
/// talk down would let a text of any size past a bound.
fn decoded_length(text: &str) -> Option<usize> {
    let padding = text.bytes().rev().take_while(|byte| *byte == b'=').count();
    (text.len().is_multiple_of(4) && padding <= 2).then(|| text.len() / 4 * 3 - padding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(body: &InvokeBody) -> Option<Vec<u8>> {
        let body = BinaryBody::on(true, body)?;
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
            json!({ "base64": "=" }),
            json!({ "base64": "====" }),
            json!({ "base64": "dGVh====" }),
        ] {
            assert_eq!(read(&InvokeBody::Json(json.clone())), None, "{json}");
        }
    }

    #[test]
    fn no_padding_talks_a_long_text_down() {
        let json = InvokeBody::Json(json!({ "base64": "=".repeat(4096) }));
        assert!(BinaryBody::on(true, &json).is_none());
    }

    #[test]
    fn a_call_that_tauri_makes_once_more_is_refused() {
        let again = InvokeBody::Json(json!([137, 80, 78, 71]));
        assert!(BinaryBody::on(true, &again).is_none());
    }

    #[test]
    fn base64_is_taken_on_android_alone() {
        let text = InvokeBody::Json(json!({ "base64": "dGVh" }));
        assert!(BinaryBody::on(true, &text).is_some());
        assert!(BinaryBody::on(false, &text).is_none());
        // The system this runs on, as the commands ask.
        assert_eq!(BinaryBody::of(&text).is_some(), cfg!(target_os = "android"));
        assert!(BinaryBody::on(false, &InvokeBody::Raw(b"tea".to_vec())).is_some());
    }
}
