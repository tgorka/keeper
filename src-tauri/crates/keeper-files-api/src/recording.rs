//! A recording made elsewhere, as its folder's `recording.json` tells it (D-66;
//! `docs/recording.md`, *A recording made by another program*).
//!
//! Any program may write one: a folder below a drive's recordings folder with an
//! audio file and this document beside it. keeper's own recordings have a
//! `manifest.json`, and a folder with one is never read by this rule.
//!
//! The document is data from outside: every text is cut at [`MAX_TEXT`] bytes, a
//! key this build does not know is passed over, and [`parse`] never fails on
//! what it holds. It says one of three things ([`Parsed`]), since a document that
//! is no recording and one that could not be read are not the same to an index.

use keeper_paths::epoch_ms_from_rfc3339;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::names::{admit_name, media_type};

/// The document's name in a recording's folder. It is written last: a folder
/// without it is no recording yet.
pub const DOCUMENT: &str = "recording.json";

/// What makes a folder a recording of keeper's own.
pub const MANIFEST: &str = "manifest.json";

/// keeper's own text beside a recording's audio: the transcript, and the same for
/// reading.
pub const TRANSCRIPT_JSON: &str = "transcript.json";
pub const TRANSCRIPT_MD: &str = "transcript.md";

/// The one `schema` this rule reads.
pub const SCHEMA: &str = "keeper.recording.v1";

/// A longer document is none.
pub const MAX_DOCUMENT: u64 = 1024 * 1024;

/// How many bytes of one text are kept.
pub const MAX_TEXT: usize = 256;

/// The key keeper writes a person's title under.
pub const TITLE: &str = "title";

/// What a `recording.json` says, as far as keeper uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideRecording {
    /// Who wrote it, shown as it stands. With `source_id` its identity.
    pub source: String,
    pub source_id: String,
    /// Rises when the source corrects the same recording.
    pub revision: u32,
    /// The audio file's name in the folder: one plain name, of a type
    /// [`media_type`] calls audio.
    pub audio: String,
    /// When it was heard, RFC 3339 with an offset, as the document writes it.
    pub recorded_at: String,
    pub ended_at: String,
    /// [`Self::recorded_at`] as an instant, ms since the Unix epoch.
    pub recorded_ms: i64,
    pub duration_ms: u64,
    /// The source does not vouch for the time.
    pub time_uncertain: bool,
    /// The device's name, else its model.
    pub device: Option<String>,
    /// What a person called it in keeper.
    pub title: Option<String>,
}

/// What [`parse`] made of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Recording(Box<OutsideRecording>),
    /// Whole, and no recording by this rule: another `schema`, or without what a
    /// recording has to say.
    Other,
    /// No JSON: what it is cannot be told.
    Unreadable,
}

/// What a surface shows of a recording made elsewhere beside its time and its
/// length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OutsideRecordingVm {
    /// Who wrote it, as it stands in the document.
    pub source: String,
    /// The device it was heard with.
    pub device: Option<String>,
    /// The source does not vouch for its time.
    pub time_uncertain: bool,
    /// Which revision of it this is.
    pub revision: u32,
    /// Whether its audio is on this device; else it is on the server.
    pub here: bool,
}

/// `text` without its margins and control characters, cut at [`MAX_TEXT`] bytes
/// where a character ends; `None` where nothing is left.
#[must_use]
pub fn cut(text: &str) -> Option<String> {
    let mut out = String::new();
    for ch in text.trim().chars().filter(|ch| !ch.is_control()) {
        if out.len() + ch.len_utf8() > MAX_TEXT {
            break;
        }
        out.push(ch);
    }
    let kept = out.trim_end().len();
    out.truncate(kept);
    (!out.is_empty()).then_some(out)
}

/// The one id keeper knows it by: `source` and `source_id` together, so that no
/// two pairs share one and none is an id of keeper's own recordings. It stands as
/// the host of the address a player reads (`keeper-recording://`), so whatever is
/// not a letter, a digit, `-` or `_` is written as `~` and its byte.
#[must_use]
pub fn identity(source: &str, source_id: &str) -> String {
    let plain = |text: &str| -> String {
        text.bytes()
            .map(|byte| match byte {
                b'-' | b'_' => char::from(byte).to_string(),
                _ if byte.is_ascii_alphanumeric() => char::from(byte).to_string(),
                _ => format!("~{byte:02X}"),
            })
            .collect()
    };
    format!("outside.{}.{}", plain(source), plain(source_id))
}

/// Reads a document. Another `schema` is no recording; a value of a wrong kind
/// where a recording needs one makes it none either.
#[must_use]
pub fn parse(bytes: &[u8]) -> Parsed {
    let Ok(document) = serde_json::from_slice::<Value>(bytes) else {
        return Parsed::Unreadable;
    };
    match document.as_object().and_then(read) {
        Some(recording) => Parsed::Recording(Box::new(recording)),
        None => Parsed::Other,
    }
}

fn read(document: &Map<String, Value>) -> Option<OutsideRecording> {
    let raw = |key: &str| document.get(key).and_then(Value::as_str);
    let text = |key: &str| raw(key).and_then(cut);
    if raw("schema") != Some(SCHEMA) {
        return None;
    }
    // A cut name would be another file's: this one is taken whole or not at all.
    let audio = raw("audio")
        .filter(|name| admit_name(name).is_ok() && media_type(name).starts_with("audio/"))?;
    let (recorded_at, ended_at) = (text("recorded_at")?, text("ended_at")?);
    let recorded_ms = epoch_ms_from_rfc3339(&recorded_at)?;
    epoch_ms_from_rfc3339(&ended_at)?;
    let device = document.get("device").and_then(Value::as_object);
    let of_device = |key: &str| device?.get(key)?.as_str().and_then(cut);
    Some(OutsideRecording {
        source: text("source")?,
        source_id: text("source_id")?,
        revision: u32::try_from(document.get("revision")?.as_u64()?).ok()?,
        audio: audio.to_owned(),
        recorded_ms,
        recorded_at,
        ended_at,
        duration_ms: document.get("duration_ms")?.as_u64()?,
        // A word this build does not know vouches for nothing.
        time_uncertain: !matches!(raw("time_quality"), Some("good" | "corrected")),
        device: of_device("name").or_else(|| of_device("model")),
        title: text(TITLE),
    })
}

/// `bytes` with a person's title in it, or without one for `None`; every other
/// key stays as it is. `None` when the document is no recording.
#[must_use]
pub fn with_title(bytes: &[u8], title: Option<&str>) -> Option<Vec<u8>> {
    let mut document = serde_json::from_slice::<Map<String, Value>>(bytes).ok()?;
    read(&document)?;
    match title.and_then(cut) {
        Some(title) => document.insert(TITLE.to_owned(), Value::String(title)),
        None => document.remove(TITLE),
    };
    let mut out = serde_json::to_vec_pretty(&document).ok()?;
    out.push(b'\n');
    Some(out)
}

impl OutsideRecording {
    /// [`identity`] of this one.
    #[must_use]
    pub fn id(&self) -> String {
        identity(&self.source, &self.source_id)
    }

    /// What a surface shows of it; `here` is asked of the disk.
    #[must_use]
    pub fn vm(&self, here: bool) -> OutsideRecordingVm {
        OutsideRecordingVm {
            source: self.source.clone(),
            device: self.device.clone(),
            time_uncertain: self.time_uncertain,
            revision: self.revision,
            here,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The contract's example, word for word.
    const EXAMPLE: &str = r#"{
  "schema": "keeper.recording.v1",
  "source": "omi",
  "source_id": "0192f0c4-6b1e-7d2a-9c3b-5e8f1a2b3c4d",
  "revision": 1,
  "audio": "audio.mp3",
  "recorded_at": "2026-10-20T14:03:07.480+02:00",
  "ended_at": "2026-10-20T14:41:55.120+02:00",
  "duration_ms": 2327640,
  "time_quality": "good",
  "device": { "name": "Omi", "model": "Omi CV 1" },
  "overlaps": []
}"#;

    fn with(change: impl FnOnce(&mut Map<String, Value>)) -> Vec<u8> {
        let mut document = serde_json::from_str(EXAMPLE).expect("the example");
        change(&mut document);
        serde_json::to_vec(&document).expect("json")
    }

    fn read_one(bytes: &[u8]) -> OutsideRecording {
        match parse(bytes) {
            Parsed::Recording(one) => *one,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_contracts_example_is_read() {
        let one = read_one(EXAMPLE.as_bytes());
        assert_eq!((one.source.as_str(), one.revision), ("omi", 1));
        assert_eq!(
            (one.audio.as_str(), one.duration_ms),
            ("audio.mp3", 2_327_640)
        );
        assert_eq!(one.device.as_deref(), Some("Omi"));
        assert_eq!((one.time_uncertain, one.title.as_deref()), (false, None));
        // 14:03:07.480 in a place two hours ahead.
        assert_eq!(
            Some(one.recorded_ms),
            epoch_ms_from_rfc3339("2026-10-20T12:03:07.480Z")
        );
        assert_eq!(one.id(), "outside.omi.0192f0c4-6b1e-7d2a-9c3b-5e8f1a2b3c4d");
    }

    /// What a runner adds for itself is no error, and an instant in UTC is one.
    #[test]
    fn an_unknown_key_and_a_time_in_utc_are_read() {
        let cloud = read_one(&with(|document| {
            document.insert("source".to_owned(), json!("omi-cloud"));
            document.insert("audio_sha256".to_owned(), json!("ab".repeat(32)));
            document.insert(
                "recorded_at".to_owned(),
                json!("2026-10-20T12:03:07.480+00:00"),
            );
        }));
        assert_eq!(cloud.source, "omi-cloud");
        assert_eq!(cloud.recorded_ms, read_one(EXAMPLE.as_bytes()).recorded_ms);
    }

    #[test]
    fn what_is_no_recording_and_what_cannot_be_read_are_told_apart() {
        assert_eq!(parse(b"{\"schema\": \"keeper.rec"), Parsed::Unreadable);
        assert_eq!(parse(b"[]"), Parsed::Other);
        for (key, value) in [
            ("schema", json!("keeper.recording.v2")),
            ("source", json!("  ")),
            ("source_id", json!(7)),
            ("revision", json!("1")),
            ("revision", json!(-1)),
            ("duration_ms", json!(null)),
            // Without an offset it names no instant.
            ("recorded_at", json!("2026-10-20T14:03:07")),
            ("ended_at", json!("later")),
            // One plain name of an audio file in this folder, and nothing else.
            ("audio", json!("../audio.mp3")),
            ("audio", json!("/audio.mp3")),
            ("audio", json!("sub/audio.mp3")),
            ("audio", json!("")),
            ("audio", json!("notes.md")),
            ("audio", json!("clip.mp4")),
        ] {
            let bytes = with(|document| {
                document.insert(key.to_owned(), value.clone());
            });
            assert_eq!(parse(&bytes), Parsed::Other, "{key}: {value}");
            let bytes = with(|document| {
                document.remove(key);
            });
            assert_eq!(parse(&bytes), Parsed::Other, "without {key}");
        }
    }

    /// Only a source that vouches for its time is taken at its word.
    #[test]
    fn a_time_nobody_vouches_for_is_uncertain() {
        for (quality, uncertain) in [
            (json!("good"), false),
            (json!("corrected"), false),
            (json!("uncertain"), true),
            (json!("guessed"), true),
            (json!(null), true),
        ] {
            let one = read_one(&with(|document| {
                document.insert("time_quality".to_owned(), quality.clone());
            }));
            assert_eq!(one.time_uncertain, uncertain, "{quality}");
        }
    }

    #[test]
    fn every_text_is_cut_at_256_bytes_where_a_character_ends() {
        let long = "ż".repeat(300);
        let one = read_one(&with(|document| {
            document.insert("source".to_owned(), json!(long));
            document.insert("source_id".to_owned(), json!(format!("x{long}")));
            document.insert("device".to_owned(), json!({ "model": long }));
            document.insert("title".to_owned(), json!(format!(" a\u{0}\n{long}")));
        }));
        assert_eq!(one.source, "ż".repeat(128));
        // One byte is left over: half a letter is none.
        assert_eq!(one.source_id, format!("x{}", "ż".repeat(127)));
        assert_eq!(one.device.as_deref(), Some("ż".repeat(128).as_str()));
        assert_eq!(one.title, Some(format!("a{}", "ż".repeat(127))));
        assert_eq!(cut(" \n"), None);
    }

    #[test]
    fn no_two_pairs_share_an_identity() {
        assert_ne!(identity("a.b", "c"), identity("a", "b.c"));
        assert_ne!(identity("a~2Eb", "c"), identity("a.b", "c"));
        assert_eq!(identity("my app", "ż/1"), "outside.my~20app.~C5~BC~2F1");
    }

    #[test]
    fn a_title_is_written_beside_every_other_key() {
        let bytes = with(|document| {
            document.insert("starred".to_owned(), json!({ "by": [1, 2] }));
        });
        let titled = with_title(&bytes, Some(" Harbor walk ")).expect("titled");
        assert_eq!(read_one(&titled).title.as_deref(), Some("Harbor walk"));
        let mut now: Map<String, Value> = serde_json::from_slice(&titled).expect("json");
        assert_eq!(now.remove(TITLE), Some(json!("Harbor walk")));
        assert_eq!(
            Value::Object(now),
            serde_json::from_slice::<Value>(&bytes).expect("json")
        );
        let cleared = with_title(&titled, None).expect("cleared");
        assert_eq!(read_one(&cleared).title, None);
        assert_eq!(with_title(b"{}", Some("x")), None);
    }
}
