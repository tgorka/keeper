//! The file of a saved state of a panel, `*.panel.json` (D-125): one JSON
//! object, never changed once it is written. `a2ui.state_export` makes its
//! text, `a2ui.state_check` and `a2ui.surface_restore` read it, and
//! `syncular/a2ui-saved.vectors.json` pins how. The rules are `keeper-a2ui`'s;
//! this module only says what is in such a file.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The format this keeper writes, and the highest it draws.
pub const FORMAT: u64 = 1;

/// Every member of a file of format [`FORMAT`]. One with any other member was
/// written by a newer keeper.
pub const MEMBERS: [&str; 12] = [
    "format",
    "panel_id",
    "title",
    "saved_at_ms",
    "catalog_id",
    "catalog_digest",
    "slot",
    "components",
    "state",
    "origin",
    "typed",
    "digest",
];

/// What a saved state holds, in the order the file has it. It never holds an
/// owner token, an action, or a surface's id or counters on this device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SavedPanel {
    /// The file's format, 1.
    pub format: u64,
    /// The panel's own id, 32 lowercase hex characters, which a copy restored
    /// from this file keeps. More than one panel may have it.
    pub panel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When it was saved, in ms since the epoch.
    pub saved_at_ms: u64,
    pub catalog_id: String,
    /// The digest of the catalog it was drawn from; absent, that catalog's
    /// first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_digest: Option<String>,
    /// The slot the panel stood in, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    pub components: Vec<Map<String, Value>>,
    /// The whole `/state`.
    pub state: Map<String, Value>,
    /// Who drew the panel, as it was told. keeper writes none yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Map<String, Value>>,
    /// What the person had typed and not sent. keeper writes none yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<Map<String, Value>>,
    /// The SHA-256, lowercase hex, of the canonical JSON (keys sorted, no
    /// whitespace) of every other member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list of members is the file's, in its order.
    #[test]
    fn the_members_are_the_files() {
        let whole = SavedPanel {
            format: FORMAT,
            panel_id: "0".repeat(32),
            title: Some("Harbour trip".to_owned()),
            saved_at_ms: 1,
            catalog_id: crate::CATALOG_ID.to_owned(),
            catalog_digest: Some("0".repeat(64)),
            slot: Some("graph/place/v1".to_owned()),
            components: Vec::new(),
            state: Map::new(),
            origin: Some(Map::new()),
            typed: Some(Map::new()),
            digest: Some("0".repeat(64)),
        };
        let text = serde_json::to_string(&whole).expect("JSON");
        let read: Map<String, Value> = serde_json::from_str(&text).expect("an object");
        assert_eq!(read.len(), MEMBERS.len());
        let mut from = 0;
        for member in MEMBERS {
            let key = format!("\"{member}\":");
            let at = text[from..].find(&key).map(|at| from + at);
            from = at.unwrap_or_else(|| panic!("{member} is not in its place in {text}"));
        }
        assert_eq!(
            serde_json::from_str::<SavedPanel>(&text).expect("read"),
            whole
        );
    }
}
