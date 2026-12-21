//! Online, execution-bound view references, highlight proposals and receipts.
use crate::{catalogue::DomainTarget, evidence::is_memory_id, ids::is_ulid, memory::decode};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MAX_INTENT_MS: i64 = 15_000;

// Explicit null asks for the initial selection. Missing is invalid.
fn revision_schema(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<Option<String>>()
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectionInput {
    pub target: DomainTarget,
    pub execution_id: String,
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(schema_with = "revision_schema")]
    pub revision: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresentInput {
    pub target: DomainTarget,
    pub execution_id: String,
    pub intent: Intent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    Journey,
    Notes,
    Atlas,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub pair: String,
    pub device: String,
    pub window: String,
    pub surface: Surface,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub entry_id: String,
    #[schemars(regex(pattern = "^[0-9]{1,64}$"))]
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SelectionStatus {
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    status: SelectionStatus,
    pub target: Target,
    pub revision: String,
    #[schemars(length(max = 16))]
    pub items: Vec<Reference>,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub request_id: String,
    pub revision: String,
    #[schemars(regex(pattern = "^[0-7][0-9A-HJKMNP-TV-Z]{25}$"))]
    pub entry_id: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PresentationStatus {
    Highlighted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    status: PresentationStatus,
    pub target: Target,
    pub revision: String,
    pub request_id: String,
    pub entry_id: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Failure {
    Stale,
    Closed,
    Expired,
    Offline,
    Declined,
}

/// No failure carries the old or replacement selection.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Reply<T> {
    Accepted(T),
    Refused { status: Failure },
}

impl Selection {
    /// Both sides of the socket require the same closed, named objects.
    pub fn checked(row: &Value, expected: Option<&str>, now: i64) -> Option<Reply<Self>> {
        let reply: Reply<Self> = decode(row)?;
        let Reply::Accepted(s) = &reply else {
            return Some(reply);
        };
        let t = &s.target;
        if now <= 0
            || ![&t.pair, &t.device, &t.window, &s.revision]
                .iter()
                .all(|id| is_memory_id(id))
            || !(1..=MAX_SAFE_INTEGER).contains(&s.expires_at_ms)
            || s.items.len() > 16
            || s.items.iter().enumerate().any(|(i, item)| {
                !is_ulid(&item.entry_id)
                    || !(1..=64).contains(&item.revision.len())
                    || !item.revision.bytes().all(|b| b.is_ascii_digit())
                    || s.items[..i]
                        .iter()
                        .any(|prior| prior.entry_id == item.entry_id)
            })
        {
            return None;
        }
        if expected.is_some_and(|id| id != s.revision) {
            return Some(Reply::Refused {
                status: Failure::Stale,
            });
        }
        if now >= s.expires_at_ms {
            return Some(Reply::Refused {
                status: Failure::Expired,
            });
        }
        Some(reply)
    }
}

impl Intent {
    /// Never rewrite a deadline on retry. A key identifies one immutable intent.
    pub fn valid(&self, now: i64) -> bool {
        now > 0
            && is_memory_id(&self.request_id)
            && is_memory_id(&self.revision)
            && is_ulid(&self.entry_id)
            && (1..=MAX_SAFE_INTEGER).contains(&self.expires_at_ms)
            && self.expires_at_ms <= now.saturating_add(MAX_INTENT_MS)
    }

    pub fn refusal(&self, selection: &Selection, now: i64) -> Option<Failure> {
        if now >= selection.expires_at_ms || now >= self.expires_at_ms {
            Some(Failure::Expired)
        } else if self.revision != selection.revision
            || !selection
                .items
                .iter()
                .any(|item| item.entry_id == self.entry_id)
        {
            Some(Failure::Stale)
        } else {
            None
        }
    }

    /// Command acceptance by itself says nothing about the visible effect.
    pub fn receipt(
        &self,
        row: &Value,
        selection: &Selection,
        now: i64,
    ) -> Option<Reply<Presentation>> {
        let reply: Reply<Presentation> = decode(row)?;
        if let Reply::Accepted(p) = &reply {
            if !self.valid(now)
                || p.target != selection.target
                || p.revision != self.revision
                || p.request_id != self.request_id
                || p.entry_id != self.entry_id
            {
                return None;
            }
            if let Some(status) = self.refusal(selection, now) {
                return Some(Reply::Refused { status });
            }
        }
        Some(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "12345678-0000-4000-8000-000000000001";
    const ENTRY: &str = "01J00000000000000000000000";

    fn ready() -> Value {
        json!({"status":"ready", "target":{"pair":ID,"window":ID,"device":ID,"surface":"journey"},
            "revision":ID,"items":[{"entry_id":ENTRY,"revision":"7"}],"expires_at_ms":20000})
    }

    #[test]
    fn selection_requires_bounded_named_references_and_a_live_target() {
        let mut row = ready();
        let checked = |row: &Value| Selection::checked(row, Some(ID), 1);
        assert!(matches!(checked(&row), Some(Reply::Accepted(_))));
        for (path, bad) in [
            (
                "/target/device",
                json!("12345678-0000-4000-C000-000000000001"),
            ),
            (
                "/target/pair",
                json!("12345678-0000-1000-8000-000000000001"),
            ),
            ("/target/window", json!("other")),
            ("/target/surface", json!("node")),
            ("/target", json!([ID, ID, ID, "journey"])),
            ("/revision", json!("not a revision")),
            ("/items/0/entry_id", json!("81J00000000000000000000000")),
            ("/items/0/revision", json!("draft")),
            ("/items/0", json!([ENTRY, "7"])),
            ("/expires_at_ms", json!(MAX_SAFE_INTEGER + 1)),
        ] {
            let mut invalid = row.clone();
            *invalid.pointer_mut(path).expect("field") = bad;
            assert!(checked(&invalid).is_none(), "{path}");
        }
        row["items"]
            .as_array_mut()
            .expect("items")
            .push(json!({"entry_id":ENTRY,"revision":"8"}));
        assert!(checked(&row).is_none());
        row["items"] = json!([]);
        assert!(matches!(checked(&row), Some(Reply::Accepted(_))));
        row["items"] = json!((0..17)
            .map(|i| json!({"entry_id":format!("{i:026}"),"revision":"1"}))
            .collect::<Vec<_>>());
        assert!(checked(&row).is_none());
        row["items"].as_array_mut().expect("items").pop();
        assert!(matches!(checked(&row), Some(Reply::Accepted(_))));
        assert_eq!(
            Selection::checked(&row, None, 20000),
            Some(Reply::Refused {
                status: Failure::Expired
            })
        );
        row["revision"] = json!("12345678-0000-4000-8000-000000000002");
        assert_eq!(
            checked(&row),
            Some(Reply::Refused {
                status: Failure::Stale
            })
        );
    }

    #[test]
    fn failures_contain_only_a_known_status() {
        for status in ["closed", "offline", "declined", "expired", "stale"] {
            let row = json!({"status":status});
            assert!(matches!(
                Selection::checked(&row, None, 1),
                Some(Reply::Refused { .. })
            ));
            assert!(matches!(
                decode::<Reply<Presentation>>(&row),
                Some(Reply::Refused { .. })
            ));
            let extra = json!({"status":status,"target":ready()["target"]});
            assert!(Selection::checked(&extra, None, 1).is_none());
            assert!(decode::<Reply<Presentation>>(&extra).is_none());
        }
        assert!(Selection::checked(&json!({"status":"pending"}), None, 1).is_none());
    }

    #[test]
    fn highlight_receipt_must_match_every_identity_and_both_deadlines() {
        let selection: Selection = decode(&ready()).expect("selection");
        let mut intent = Intent {
            request_id: ID.into(),
            revision: ID.into(),
            entry_id: ENTRY.into(),
            expires_at_ms: 15001,
        };
        let row = json!({"status":"highlighted","target":selection.target,"request_id":ID,"revision":ID,"entry_id":ENTRY});
        assert!(matches!(
            intent.receipt(&row, &selection, 1),
            Some(Reply::Accepted(_))
        ));
        for path in [
            "/target/device",
            "/target/pair",
            "/target/window",
            "/request_id",
            "/entry_id",
            "/revision",
        ] {
            let mut bad = row.clone();
            *bad.pointer_mut(path).expect("field") = json!("12345678-0000-4000-8000-000000000002");
            assert!(intent.receipt(&bad, &selection, 1).is_none(), "{path}");
        }
        assert_eq!(
            intent.receipt(&row, &selection, 15001),
            Some(Reply::Refused {
                status: Failure::Expired
            })
        );
        intent.expires_at_ms = 20001;
        assert!(!intent.valid(1));
        assert_eq!(
            intent.receipt(&row, &selection, 20000),
            Some(Reply::Refused {
                status: Failure::Expired
            })
        );
    }
}
