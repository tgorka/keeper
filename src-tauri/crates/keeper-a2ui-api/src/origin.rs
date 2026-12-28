//! Who drew a panel and in which conversation, as it was told (A2UI/AD-19).
//!
//! Nobody can know it: an agent says of itself what it likes, and may start a
//! program with any environment. So an origin says who told it, it is shown in
//! those words and never as confirmed, and it is no right: nothing is allowed,
//! found or refused by it. It stays on this device but for a file the person
//! saves ([`crate::saved`]). The rules are `keeper-a2ui`'s; this module says
//! what there is.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Who told in which conversation a panel was drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum A2uiToldBy {
    /// T3, in the environment of the program the agent called keeper with.
    T3,
    /// The agent itself.
    Agent,
}

/// What was told of a panel's origin. Where nothing was, there is none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct A2uiPanelOrigin {
    /// Who told the conversation; `agent` where there is only a name.
    pub told_by: A2uiToldBy,
    /// What the agent calls itself: always its own word, whoever told the
    /// conversation. One line of plain text, at most `a2uiOriginNameMaxBytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent: Option<String>,
    /// The T3 environment that holds the conversation, where that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub t3_environment: Option<String>,
    /// The conversation's id in T3; there whenever `told_by` is `t3`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub t3_thread: Option<String>,
}

/// What an agent says of itself as it draws a panel (`a2ui.surface_upsert`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceOriginInput {
    /// The name you go by, one line of at most `a2uiOriginNameMaxBytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The T3 environment of `t3_thread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t3_environment: Option<String>,
    /// The T3 conversation you draw it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t3_thread: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_origin_reads_as_a_file_has_it() {
        let whole = A2uiPanelOrigin {
            told_by: A2uiToldBy::T3,
            agent: Some("Sedge".to_owned()),
            t3_environment: Some("environment-1".to_owned()),
            t3_thread: Some("thread-1".to_owned()),
        };
        let written = json!({
            "told_by": "t3",
            "agent": "Sedge",
            "t3_environment": "environment-1",
            "t3_thread": "thread-1",
        });
        assert_eq!(serde_json::to_value(&whole).expect("JSON"), written);
        let read: A2uiPanelOrigin = serde_json::from_value(written).expect("an origin");
        assert_eq!(read, whole);
        let named = A2uiPanelOrigin {
            told_by: A2uiToldBy::Agent,
            t3_environment: None,
            t3_thread: None,
            ..whole
        };
        assert_eq!(
            serde_json::to_value(&named).expect("JSON"),
            json!({"told_by": "agent", "agent": "Sedge"})
        );
    }
}
