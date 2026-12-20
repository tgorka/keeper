//! An agent's own drive write (story 120.2; `syncular/README.md`, *The
//! drive*, *An agent's write*): the qualified approval an agent names in the
//! envelope's `approval_id`, the outcome the server marks on the approval in
//! the session's domain, the three reads (`files.consumption`,
//! `files.authority`, `files.releases`) and the session label's drive part.
//! The server derives, records and enforces; this module is the shape both
//! sides share.

use std::fmt;

use keeper_accounts_api::grant::GrantMode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::history::LIMIT_MAX;
use crate::ids;
use crate::refusal::{Code, Refusal};

/// The binding tuple failed: another source, agent, holder, target or
/// operation than the approval binds. A server reason outside the closed
/// code set; nothing is recorded for it.
pub const APPROVAL_BINDING: &str = "approval_binding";
/// A release that no longer holds at acceptance (its sources, its person,
/// or the approval itself). A server reason, recorded `refused`.
pub const RELEASE_REFUSED: &str = "release_refused";
/// KG1's request binding left the command's outcome open: settled only by
/// `files.consumption`, never by authorising again. A server reason.
pub const OUTCOME_UNRESOLVED: &str = "outcome_unresolved";

/// The approval state the server marks when the target refused the write.
pub const STATE_REFUSED: &str = "refused";
/// The approval kind of a release (`approvals.kind`); an ordinary approval
/// has none.
pub const KIND_RELEASE: &str = "release";

/// The most entry ids one `files.authority` read names (one change's bound).
pub const TOUCHED_MAX: usize = crate::CHANGE_LIMIT;

/// Whether `name` is a domain name: lowercase ASCII letters and digits,
/// starting with a letter, 3 to 56 bytes (the accounts contract's grammar).
#[must_use]
pub fn is_domain_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=56).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// A qualified approval id, `<origin>/<approval>`: the session's domain and
/// the approval row's ULID there. A domain name holds no `/`, so it splits
/// one way only.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QualifiedApproval {
    pub origin: String,
    pub approval: String,
}

impl QualifiedApproval {
    /// Parses `<origin>/<approval>`; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (origin, approval) = text.split_once('/')?;
        (is_domain_name(origin) && ids::is_ulid(approval)).then(|| Self {
            origin: origin.to_owned(),
            approval: approval.to_owned(),
        })
    }
}

impl fmt::Display for QualifiedApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.origin, self.approval)
    }
}

/// `approvals.outcome`: what the target recorded of a `drive_write`
/// approval's use, copied into the session's domain by the server's own
/// client. Absent while unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApprovalOutcome {
    /// State `consumed`.
    Accepted {
        domain: String,
        event_id: String,
        release_id: Option<String>,
    },
    /// State `refused`.
    Refused { domain: String, reason: String },
}

impl ApprovalOutcome {
    /// The approval state this outcome goes with.
    #[must_use]
    pub const fn state(&self) -> &'static str {
        match self {
            Self::Accepted { .. } => "consumed",
            Self::Refused { .. } => STATE_REFUSED,
        }
    }
}

/// `files.consumption`'s params: the use record of one approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumptionParams {
    pub version: u32,
    pub origin: String,
    pub approval: String,
}

/// `files.consumption`'s answer. `None`: no record, so no effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum Consumption {
    Accepted {
        event_id: String,
        release_id: Option<String>,
    },
    Refused {
        reason: String,
    },
    None,
}

/// `files.authority`'s params: an agent's, by its context over the entries
/// a change touches, or a person's device's, for a pending approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorityParams {
    Context {
        context_id: String,
        drive: String,
        touched: Vec<String>,
    },
    Approval {
        approval: QualifiedApproval,
    },
}

/// The release answer of `files.authority`: the domains whose content
/// would leave, T's readers it would reach, and who may release it (empty:
/// nobody, so the write is refused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseAnswer {
    pub sources: Vec<String>,
    pub audience: Vec<String>,
    pub releasers: Vec<String>,
}

/// `files.authority`'s answer (M-4's read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    pub approvers: Vec<String>,
    pub mode: Option<GrantMode>,
    pub graph_mode: Option<GrantMode>,
    pub release: Option<ReleaseAnswer>,
}

/// `files.releases`' params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasesParams {
    pub version: u32,
    pub after: String,
    pub limit: u32,
}

/// Where a release came from, shown only to a caller who opens every source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseOrigin {
    pub sources: Vec<String>,
    pub session_id: String,
    pub approval: String,
}

/// One release as a member of the target domain reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseItem {
    pub seq: String,
    pub id: String,
    pub drive: String,
    pub entry_id: String,
    pub revision: String,
    pub event_id: String,
    pub released_by_actor: String,
    pub released_at_ms: i64,
    /// `None`: "released by <person> from a domain you cannot open".
    pub origin: Option<ReleaseOrigin>,
}

/// One page of `files.releases`, ascending by `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasesPage {
    pub releases: Vec<ReleaseItem>,
    pub scanned_through: String,
}

/// `graph.session_sources`' answer: the graph part (`sources`, KG1's whole
/// rule) and the drive part (`drives`, an input to Context and to a
/// release's sources, no sink rule of its own), each ascending and distinct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSources {
    pub session: String,
    pub sources: Vec<String>,
    pub drives: Vec<String>,
}

/// A row of `files_entry_sources`: the graph sources an entry's content was
/// written from (the server writes it; never a person's row).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntrySources {
    pub id: String,
    pub domain: String,
    pub revision: String,
    pub sources: Vec<String>,
}

fn invalid() -> Refusal {
    Refusal::new(Code::InvalidChange)
}

fn check_version(params: &Value) -> Result<(), Refusal> {
    if params.get("version").and_then(Value::as_u64) == Some(1) {
        Ok(())
    } else {
        Err(Refusal::new(Code::UnsupportedVersion))
    }
}

fn is_decimal(text: &str) -> bool {
    text == "0"
        || (!text.is_empty() && !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `items` is ascending, distinct and each a domain name.
#[must_use]
pub fn is_domain_set(items: &[String]) -> bool {
    items.iter().all(|d| is_domain_name(d)) && items.windows(2).all(|w| w[0] < w[1])
}

/// Parses `files.consumption`'s params.
///
/// # Errors
/// `unsupported_version` for a version other than 1, `invalid_change` for
/// any other shape.
pub fn parse_consumption(params: &Value) -> Result<ConsumptionParams, Refusal> {
    check_version(params)?;
    let parsed: ConsumptionParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid())?;
    if !is_domain_name(&parsed.origin) || !ids::is_ulid(&parsed.approval) {
        return Err(invalid());
    }
    Ok(parsed)
}

/// Parses `files.authority`'s params.
///
/// # Errors
/// `unsupported_version` for a version other than 1, `invalid_change` for
/// any other shape.
pub fn parse_authority(params: &Value) -> Result<AuthorityParams, Refusal> {
    check_version(params)?;
    let object = params.as_object().ok_or_else(invalid)?;
    let has = |keys: &[&str]| object.keys().all(|key| keys.contains(&key.as_str()));
    match object.get("context_id") {
        Some(Value::String(context_id)) => {
            if !has(&["version", "context_id", "drive", "touched"]) || !ids::is_ulid(context_id) {
                return Err(invalid());
            }
            let drive = object
                .get("drive")
                .and_then(Value::as_str)
                .filter(|d| !d.is_empty())
                .ok_or_else(invalid)?;
            let touched: Vec<String> =
                serde_json::from_value(object.get("touched").cloned().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
            let mut distinct = touched.clone();
            distinct.sort();
            distinct.dedup();
            if touched.is_empty()
                || touched.len() > TOUCHED_MAX
                || distinct.len() != touched.len()
                || !touched.iter().all(|id| ids::is_ulid(id))
            {
                return Err(invalid());
            }
            Ok(AuthorityParams::Context {
                context_id: context_id.clone(),
                drive: drive.to_owned(),
                touched,
            })
        }
        Some(Value::Null) => {
            if !has(&["version", "context_id", "approval"]) {
                return Err(invalid());
            }
            let approval = object
                .get("approval")
                .and_then(Value::as_str)
                .and_then(QualifiedApproval::parse)
                .ok_or_else(invalid)?;
            Ok(AuthorityParams::Approval { approval })
        }
        _ => Err(invalid()),
    }
}

/// Parses `files.releases`' params.
///
/// # Errors
/// `unsupported_version` for a version other than 1, `invalid_change` for
/// any other shape.
pub fn parse_releases(params: &Value) -> Result<ReleasesParams, Refusal> {
    check_version(params)?;
    let parsed: ReleasesParams = serde_json::from_value(params.clone()).map_err(|_| invalid())?;
    if !is_decimal(&parsed.after) || !(1..=LIMIT_MAX).contains(&parsed.limit) {
        return Err(invalid());
    }
    Ok(parsed)
}

/// Whether an `approvals` row's `kind` and `release_sources` agree: both
/// absent, or `release` with a non-empty ascending distinct domain set.
#[must_use]
pub fn release_columns_valid(kind: Option<&str>, release_sources: Option<&[String]>) -> bool {
    match (kind, release_sources) {
        (None, None) => true,
        (Some(KIND_RELEASE), Some(sources)) => !sources.is_empty() && is_domain_set(sources),
        _ => false,
    }
}

/// Who writes a `drive_write` approval's state in the session's domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalWriter {
    /// The session's claim holder.
    Holder,
    /// The server's own client, copying the target's use record.
    Server,
}

/// V8 for an approval of a `drive_write` call: whether `writer` may move it
/// from state `from` to state `to`, given the target's use record as
/// `files.consumption` answers it. The target's acceptance wins over the
/// session's clock: the server's own client moves it to the record's state
/// from `approved` or `expired`; a holder only marks it `expired`, from
/// `pending` or `approved`, while the target has no record.
#[must_use]
pub fn drive_write_transition(
    writer: ApprovalWriter,
    from: &str,
    to: &str,
    record: &Consumption,
) -> bool {
    match writer {
        ApprovalWriter::Server => {
            let wanted = match record {
                Consumption::Accepted { .. } => "consumed",
                Consumption::Refused { .. } => STATE_REFUSED,
                Consumption::None => return false,
            };
            to == wanted && matches!(from, "approved" | "expired")
        }
        ApprovalWriter::Holder => {
            to == "expired"
                && matches!(from, "pending" | "approved")
                && matches!(record, Consumption::None)
        }
    }
}
