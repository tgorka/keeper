//! How long a drive keeps old versions (D-76): the document
//! `drive/versions.toml` of its shared configuration.
//!
//! ```toml
//! version = 1
//! keep_days = 90      # 0 keeps everything; else 30, 90, 180 or 365
//! scope = "media"     # audio and video; "all" is every file
//! ```
//!
//! All three keys, and no other. What is removed by it cannot be brought back,
//! so a document that says anything else is refused whole, and nothing goes by
//! one that cannot be read: which versions may go is
//! [`keeper_files_api::retention`]'s.

use keeper_files_api::retention::{Layer, Scope, Setting};
use toml::{Table, Value};

use crate::Refusal;

/// The key of a drive's document.
pub const VERSIONS_KEY: &str = "drive/versions.toml";

const VERSION: i64 = 1;

/// Reads a document. The folders with days of their own are no part of it: the
/// setting it gives has none.
///
/// # Errors
/// `config.malformed` for any other key, value or version, and for a document
/// that leaves one of the three out.
pub fn parse(text: &str) -> Result<Setting, Refusal> {
    let refused = Refusal::ConfigMalformed;
    if crate::home::too_deep(text) {
        return Err(refused);
    }
    let doc: Table = toml::from_str(text).map_err(|_| refused)?;
    let known = ["version", "keep_days", "scope"];
    if doc.keys().any(|key| !known.contains(&key.as_str()))
        || doc.get("version") != Some(&Value::Integer(VERSION))
    {
        return Err(refused);
    }
    let days = doc.get("keep_days").and_then(Value::as_integer);
    let days = days.and_then(|days| u32::try_from(days).ok());
    let scope = match doc.get("scope").and_then(Value::as_str) {
        Some("media") => Scope::Media,
        Some("all") => Scope::All,
        _ => return Err(refused),
    };
    days.and_then(|days| Setting::new(days, scope, Vec::new()))
        .ok_or(refused)
}

/// The layer that speaks for a domain, and what it says: the domain's own
/// document wins whole over the general domain's. `None` for the setting beside
/// a layer is a document that cannot be followed. It is never passed over for
/// the other: nothing goes until it can. One that is there and cannot be read
/// is given as an empty text.
#[must_use]
pub fn chosen(own: Option<&str>, general: Option<&str>) -> (Option<Layer>, Option<Setting>) {
    let of = |layer, text: &str| (Some(layer), parse(text).ok());
    match (own, general) {
        (Some(own), _) => of(Layer::Drive, own),
        (None, Some(general)) => of(Layer::General, general),
        (None, None) => (None, None),
    }
}
