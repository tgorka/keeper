//! What a result handed in is tied to once the person approved it (D-80). A
//! file's proposal has no room for it, so the device whose socket made the
//! proposal keeps it beside its record of it.

use serde::{Deserialize, Serialize};

/// What a hand-in is tied to once its file is there: nodes, by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct HandIn {
    /// The entry the file gets.
    pub entry_id: String,
    /// The collection it is meant for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// The nodes it was made from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
}
