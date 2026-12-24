//! `graph.rules`: what a person wrote on a place for whoever works there
//! (graph-modules E06 S5, D-92). Data only: every decision is `keeper-graph`'s,
//! read from the domain's local replica.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{GraphEditVm, Target};

/// The most characters of one place's rules.
pub const MAX_RULES_CHARS: usize = 8000;

/// `graph.rules`: one place's rules, with this device's own edits of them that
/// still wait.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub target: Target,
    /// The place: a folder, a topic, a module or the drive's root.
    pub node: String,
    /// Read the text of the `AGENTS.md` in its folder too: nothing is written.
    #[serde(default)]
    pub copy: bool,
}

/// `graph.set_rules`: the rules of one place, written whole. A person's are
/// kept in this device's queue; a program's become a proposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetRules {
    pub target: Target,
    /// The place: a folder, a topic, a module or the drive's root.
    pub node: String,
    /// All they say, at most 8000 characters. Blank takes them away.
    pub rules: String,
    /// What they said when they were read (`graph.rules`), empty when there
    /// were none: refused where they say something else by now.
    #[serde(default)]
    pub before: Option<String>,
}

impl SetRules {
    /// As the edit it is.
    #[must_use]
    pub fn edit(self) -> (Target, GraphEditVm) {
        let edit = GraphEditVm::SetRules {
            node_id: self.node,
            rules: self.rules,
            before: self.before,
        };
        (self.target, edit)
    }
}

/// The rules of one place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphRulesVm {
    /// Always `true`, as in `graph.notes`' page.
    pub ok: bool,
    /// The place's own; absent where nobody wrote any, or they were taken away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<GraphRuleVm>,
    /// The titles of further rules that hold here and are not this place's own:
    /// written on several places at once, or beside its own.
    pub others: Vec<String>,
    /// The `AGENTS.md` in the place's folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<GraphRulesFileVm>,
    /// The most characters a place's rules may have.
    pub most: u32,
    /// Why nothing can be written here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// One place's own rules: a `Guidance` node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphRuleVm {
    pub id: String,
    pub title: String,
    /// All they say.
    pub text: String,
    /// An edit of them waits on this device.
    pub waiting: bool,
}

/// A file whose text may be copied into the rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphRulesFileVm {
    pub entry_id: String,
    pub name: String,
    /// What it says, when that was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Why its text, asked for, could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<String>,
}
