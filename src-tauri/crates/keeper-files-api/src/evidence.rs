//! Evidence packet contract shared by the service and the restricted reader.
//! A handle identifies a range in one approved snapshot. It grants no access.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_BUDGET: u32 = 8192;
pub const MAX_HITS: u32 = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub root: String,
    pub relation: String,
    pub direction: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Search {
        query: String,
        limit: u32,
        budget: u32,
    },
    Assemble {
        query: String,
        limit: u32,
        budget: u32,
    },
    Related {
        predicate: Relation,
        budget: u32,
    },
    Expand {
        handle: String,
        budget: u32,
    },
}

pub fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Request {
    pub fn budget(&self) -> u32 {
        match self {
            Self::Search { budget, .. }
            | Self::Assemble { budget, .. }
            | Self::Expand { budget, .. }
            | Self::Related { budget, .. } => *budget,
        }
    }

    pub fn valid(&self) -> bool {
        let text = |s: &str, max: usize| {
            !s.trim().is_empty() && s.len() <= max && !s.contains(char::is_control)
        };
        self.budget() > 0
            && match self {
                Self::Search { query, limit, .. } | Self::Assemble { query, limit, .. } => {
                    text(query, 512) && (1..=MAX_HITS).contains(limit)
                }
                Self::Expand { handle, .. } => is_digest(handle),
                Self::Related { predicate: p, .. } => {
                    text(&p.root, 64)
                        && text(&p.relation, 128)
                        && matches!(p.direction.as_str(), "in" | "out")
                }
            }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Citation {
    pub entry_id: String,
    pub revision: String,
    pub content_id: String,
    pub byte_start: u32,
    pub byte_end: u32,
}

impl Citation {
    pub fn handle(&self, snapshot: &str) -> Option<String> {
        let bytes = serde_json::to_vec(&(snapshot, self)).ok()?;
        Some(format!("{:x}", Sha256::digest(bytes)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub citation: Citation,
    pub handle: String,
    pub title: String,
    pub reasons: Vec<String>,
    pub excerpt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Exact {
    pub predicate: Relation,
    pub edge_count: u32,
    pub neighbour_count: u32,
    pub edge_ids: Vec<String>,
    pub neighbour_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Omission {
    QueryEncoder,
    MissingVectors,
    QuarantinedVectors,
    ResultLimit,
    ExcerptBudget,
    SourceBudget,
    GraphIdBudget,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub domain: String,
    pub revision: String,
    pub graph_revision: String,
    pub profile: String,
    pub budget: u32,
    pub complete: bool,
    pub omissions: Vec<Omission>,
    pub items: Vec<Item>,
    pub exact: Option<Exact>,
}

impl Packet {
    /// Compact UTF-8 bytes bound the token count for a byte-level tokenizer.
    /// Include both the escaped text and structured data, with the larger
    /// protocol envelope. The CLI checks this layout against rmcp itself.
    pub fn serialized_cost(&self) -> Option<usize> {
        let text = serde_json::to_string(self).ok()?;
        let result = serde_json::json!({
            "resultType": "complete",
            "content": [{"type":"text","text":text}],
            "structuredContent":self,
            "isError":false,
        });
        Some(serde_json::to_vec(&result).ok()?.len())
    }

    pub fn fits(&self) -> bool {
        self.serialized_cost()
            .is_some_and(|cost| cost <= self.budget as usize)
    }
}
