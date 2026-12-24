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

use keeper_files_api::retention::{Folder, Layer, Scope, Setting};
use toml::{Table, Value};

use crate::connections::read_all;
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

/// The whole document that says `setting`; the folders with days of their own are
/// no part of it.
#[must_use]
pub fn render(setting: &Setting) -> String {
    let scope = match setting.scope() {
        Scope::Media => "media",
        Scope::All => "all",
    };
    format!(
        "version = {VERSION}\nkeep_days = {}\nscope = \"{scope}\"\n",
        setting.keep_days()
    )
}

/// The setting a domain goes by, and the layer it is from: the domain's own
/// document wins whole over the general domain's, and each of its `connections`
/// (`<name>` of `connections/<name>.toml` and the text) gives its folder days of
/// its own. A layer without a setting is a document that cannot be followed,
/// this one or a connection's. None is passed over, for it may be the one that
/// keeps something: nothing goes until all can be followed. One that is there
/// and cannot be read is given as an empty text.
#[must_use]
pub fn chosen<'a>(
    own: Option<&str>,
    general: Option<&str>,
    connections: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> (Option<Layer>, Option<Setting>) {
    let layer = own.map(|_| Layer::Drive);
    let layer = layer.or(general.map(|_| Layer::General));
    let said = own.or(general).and_then(|text| parse(text).ok());
    let setting = said.and_then(|said| {
        let folders = read_all(connections).into_values().map(|read| {
            read.map(|connection| Folder {
                path: connection.target,
                keep_days: connection.keep_days,
            })
        });
        let mut folders = folders.collect::<Result<Vec<_>, _>>().ok()?;
        folders.sort_by(|one, other| one.path.cmp(&other.path));
        Setting::new(said.keep_days(), said.scope(), folders)
    });
    (layer, setting)
}
