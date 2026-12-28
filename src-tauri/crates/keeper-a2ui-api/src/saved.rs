//! The file of a saved state of a panel, `*.panel.json` (D-125): one JSON
//! object, never changed once it is written. `a2ui.state_export` makes its
//! text, `a2ui.state_check` and `a2ui.surface_restore` read it, and
//! `syncular/a2ui-saved.vectors.json` pins how. The rules are `keeper-a2ui`'s;
//! this module only says what is in such a file.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::origin::A2uiPanelOrigin;

/// The format this keeper writes, and the highest it draws.
pub const FORMAT: u64 = 1;

/// Every member of a file of format [`FORMAT`]. One with any other member was
/// written by a newer keeper.
pub const MEMBERS: [&str; 13] = [
    "format",
    "panel_id",
    "title",
    "tags",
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
    /// The tags the person gave the file, each in its canonical text; absent when
    /// there are none. They are the file's and no panel's: a kept state has none,
    /// and a panel restored from the file gets none. What an agent writes under
    /// `/state/tags` is no tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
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
    /// Who drew the panel, as it was told; absent, that is not known. A file's
    /// is what the file says: what no origin has is left out of it as it is
    /// read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<A2uiPanelOrigin>,
    /// What the person had typed and not sent, keyed by `/draft/...` pointers;
    /// written only when the person chooses to include it, never including
    /// secret fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<Map<String, Value>>,
    /// The SHA-256, lowercase hex, of the canonical JSON (keys sorted, no
    /// whitespace) of every other member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// Why keeper kept a panel's state by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum KeptWhy {
    /// Another panel needed its place.
    Evicted,
    /// It did not pass keeper's check when keeper started, or could not be read.
    Refused,
    /// It was removed on another device.
    RemovedElsewhere,
    /// A panel drawn anew on another device took its place.
    ReplacedElsewhere,
    /// Another device changed it. Kept at most once an hour for each panel.
    ChangedElsewhere,
    /// An agent replaced its components or its whole `/state` on this device.
    /// Kept at most once an hour for each panel.
    Replaced,
    /// The person replaced them.
    ReplacedByPerson,
    /// The person put a saved state in its place.
    RestoredOver,
    /// The person dismissed it.
    Dismissed,
    /// Its agent deleted it.
    Deleted,
    /// The person saved it, on this device alone (`a2ui.state_keep`): the panel
    /// stays as it is.
    Saved,
}

impl KeptWhy {
    /// Every one.
    pub const ALL: [Self; 11] = [
        Self::Evicted,
        Self::Refused,
        Self::RemovedElsewhere,
        Self::ReplacedElsewhere,
        Self::ChangedElsewhere,
        Self::Replaced,
        Self::ReplacedByPerson,
        Self::RestoredOver,
        Self::Dismissed,
        Self::Deleted,
        Self::Saved,
    ];

    /// Its word, as JSON and a store have it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Evicted => "evicted",
            Self::Refused => "refused",
            Self::RemovedElsewhere => "removed_elsewhere",
            Self::ReplacedElsewhere => "replaced_elsewhere",
            Self::ChangedElsewhere => "changed_elsewhere",
            Self::Replaced => "replaced",
            Self::ReplacedByPerson => "replaced_by_person",
            Self::RestoredOver => "restored_over",
            Self::Dismissed => "dismissed",
            Self::Deleted => "deleted",
            Self::Saved => "saved",
        }
    }

    /// What gives way under a bound, the lowest first and among equals the oldest:
    /// 0, the panel was only changed; 1, its own agent deleted it; 2, it was lost,
    /// which an agent can bring about here (it draws until others give way) and on
    /// another device; 3, a person's act left it. One place of the order that
    /// `Change::KeepState` has: [`Self::Saved`] stands on a shelf of its own, and has no
    /// weight of its own, for an older keeper reads none above 3.
    #[must_use]
    pub const fn weight(self) -> u8 {
        match self {
            Self::Replaced | Self::ChangedElsewhere => 0,
            Self::Deleted => 1,
            Self::Evicted | Self::Refused | Self::RemovedElsewhere | Self::ReplacedElsewhere => 2,
            Self::ReplacedByPerson | Self::RestoredOver | Self::Dismissed | Self::Saved => 3,
        }
    }

    /// The one whose word is `word`.
    #[must_use]
    pub fn of(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|why| why.as_str() == word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_why_has_one_word() {
        for why in KeptWhy::ALL {
            assert_eq!(serde_json::json!(why), why.as_str());
            assert_eq!(KeptWhy::of(why.as_str()), Some(why));
        }
        assert_eq!(KeptWhy::of("lost"), None);
    }

    /// The list of members is the file's, in its order.
    #[test]
    fn the_members_are_the_files() {
        let whole = SavedPanel {
            format: FORMAT,
            panel_id: "0".repeat(32),
            title: Some("Harbour trip".to_owned()),
            tags: Some(vec!["private".to_owned()]),
            saved_at_ms: 1,
            catalog_id: crate::CATALOG_ID.to_owned(),
            catalog_digest: Some("0".repeat(64)),
            slot: Some("graph/place/v1".to_owned()),
            components: Vec::new(),
            state: Map::new(),
            origin: Some(A2uiPanelOrigin {
                told_by: crate::A2uiToldBy::Agent,
                agent: Some("Sedge".to_owned()),
                t3_environment: None,
                t3_thread: None,
            }),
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
