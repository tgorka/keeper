//! Step 7: who may make this change, and the basis it lands on.

use keeper_accounts_api::grant::GrantMode;
use keeper_accounts_api::Role;

use super::{Manifest, Request};
use crate::caller::{self, Caller, FileClass, FilePartItem};
use crate::names;
use crate::refusal::{Code, Refusal};
use crate::rows::ApprovalBasis;
use crate::wire::WireOp;

/// Step 7. `ops` are the request's operations (for `files.reverse`, the
/// inverse operations); `reverses` the reversed event's id.
pub(crate) fn authorize(
    m: &Manifest,
    caller: &Caller,
    request: &Request,
    ops: &[WireOp],
    reverses: Option<&str>,
) -> Result<ApprovalBasis, Refusal> {
    for (idx, op) in ops.iter().enumerate() {
        if let WireOp::Create {
            parent_id: None,
            name,
            ..
        } = op
        {
            // The reserved drive is the admin path's to create alone (story 121.2).
            if !matches!(caller, Caller::Admin { .. })
                && names::fold(name) == names::fold(crate::RESERVED_DRIVE)
            {
                return Err(Refusal::new(Code::ReservedName));
            }
            match caller {
                Caller::Person { role, .. } => {
                    if !matches!(role, Role::Owner) {
                        return Err(Refusal::new(Code::Forbidden));
                    }
                }
                Caller::Agent { .. } | Caller::Tool { .. } | Caller::Job { .. } => {
                    return Err(Refusal::new(Code::Forbidden));
                }
                Caller::Import { .. } => {
                    if idx != 0 || request.descriptor != "files.import" {
                        return Err(Refusal::new(Code::Forbidden));
                    }
                }
                Caller::Admin { .. } => {}
            }
        }
    }

    match caller {
        Caller::Person {
            role,
            domain_person,
            ..
        } => {
            if matches!(role, Role::Reader) {
                return Err(Refusal::new(Code::Forbidden));
            }
            if matches!(role, Role::Editor)
                && reverses.is_some_and(|event_id| !owns(m, event_id, caller.actor_id()))
            {
                return Err(Refusal::new(Code::Forbidden));
            }
            // The reserved logs drive is the domain's own person's alone, never by
            // role (story 121.2, ruling O-121.2-READERS-1).
            if !domain_person && touches_reserved_drive(m, ops) {
                return Err(Refusal::new(Code::Forbidden));
            }
            Ok(ApprovalBasis::Direct)
        }
        Caller::Import { .. } => {
            if reverses.is_some() {
                return Err(Refusal::new(Code::Forbidden));
            }
            Ok(ApprovalBasis::Import)
        }
        Caller::Admin { .. } => {
            if reverses.is_some()
                || ops.iter().any(|op| {
                    !matches!(
                        op,
                        WireOp::Create {
                            parent_id: None,
                            ..
                        }
                    )
                })
            {
                return Err(Refusal::new(Code::Forbidden));
            }
            Ok(ApprovalBasis::Direct)
        }
        Caller::Agent { grant, files, .. }
        | Caller::Tool { grant, files, .. }
        | Caller::Job { grant, files, .. } => {
            let items = caller::parse_file_part(files)?;
            // A reversal lands by the `write` class's mode; `reverse_own` only gates
            // whose events may be reversed (decision 3).
            if let Some(event_id) = reverses {
                if !owns(m, event_id, caller.actor_id()) {
                    return Err(Refusal::new(Code::Forbidden));
                }
            }

            let mut change_mode: Option<GrantMode> = None;
            let mut check_location = |op_idx: usize, raw_id: &str| -> Result<(), Refusal> {
                let resolved = resolve_location(ops, op_idx, raw_id)
                    .ok_or_else(|| Refusal::new(Code::OutsideRoots))?;
                if reverses.is_some() {
                    let _ = location_mode(m, &items, FileClass::ReverseOwn, resolved)?;
                }
                let mode = location_mode(m, &items, FileClass::Write, resolved)?;
                change_mode = Some(match change_mode {
                    Some(current) => stricter(current, mode),
                    None => mode,
                });
                Ok(())
            };

            for (idx, op) in ops.iter().enumerate() {
                match op {
                    WireOp::Create { parent_id, .. } => {
                        let parent = parent_id
                            .as_deref()
                            .ok_or_else(|| Refusal::new(Code::Forbidden))?;
                        check_location(idx, parent)?;
                    }
                    WireOp::Replace { id, .. }
                    | WireOp::Delete { id, .. }
                    | WireOp::Restore { id, .. } => {
                        check_location(idx, id)?;
                    }
                    WireOp::Move { id, parent_id, .. } => {
                        check_location(idx, id)?;
                        check_location(idx, parent_id)?;
                    }
                }
            }

            let mode = change_mode.ok_or_else(|| Refusal::new(Code::OutsideRoots))?;
            if matches!(mode, GrantMode::Propose) {
                return Err(Refusal::new(Code::ProposeRequired));
            }
            // A person approved this exact call (story 120.2): the server derived
            // its binding from the session's domain before judging the change.
            if let Some(approval_id) = &request.approval_id {
                return Ok(ApprovalBasis::Approval {
                    approval_id: approval_id.clone(),
                });
            }
            // An agent's change or reversal in `ask` mode lands only on a person's
            // approval of this exact call (story 120.2): never on the grant alone.
            if matches!(caller, Caller::Agent { .. }) && matches!(mode, GrantMode::Ask) {
                return Err(Refusal::new(Code::ApprovalRequired));
            }
            Ok(ApprovalBasis::Grant {
                grant_id: grant.grant_id.clone(),
                grant_revision: grant.grant_revision.clone(),
                mode,
            })
        }
    }
}

/// Whether `actor` owns event `event_id`'s effect: an approved proposal's
/// proposer, else the event's actor (story 116.6).
fn owns(m: &Manifest, event_id: &str, actor: &str) -> bool {
    m.events.get(event_id).is_some_and(|(event, _)| {
        let owner = match &event.approval_basis {
            ApprovalBasis::Proposal { proposer_actor, .. } => proposer_actor,
            _ => &event.actor_id,
        };
        owner == actor
    })
}

/// Whether any location `ops` touch (a create's parent, a replaced, deleted,
/// restored or moved entry, a move's new parent) lies in the reserved drive.
fn touches_reserved_drive(m: &Manifest, ops: &[WireOp]) -> bool {
    let reserved = |idx: usize, raw: &str| {
        resolve_location(ops, idx, raw).is_some_and(|loc| super::helpers::in_reserved_drive(m, loc))
    };
    ops.iter().enumerate().any(|(idx, op)| match op {
        WireOp::Create { parent_id, .. } => parent_id
            .as_deref()
            .is_some_and(|parent| reserved(idx, parent)),
        WireOp::Replace { id, .. } | WireOp::Delete { id, .. } | WireOp::Restore { id, .. } => {
            reserved(idx, id)
        }
        WireOp::Move { id, parent_id, .. } => reserved(idx, id) || reserved(idx, parent_id),
    })
}

/// Resolves `id` through any earlier `Create` in `ops` to a pre-change id.
fn resolve_location<'a>(ops: &'a [WireOp], op_idx: usize, mut id: &'a str) -> Option<&'a str> {
    let mut limit = op_idx;
    for _ in 0..=ops.len() {
        let found = ops[..limit]
            .iter()
            .enumerate()
            .find_map(|(i, op)| match op {
                WireOp::Create {
                    id: created_id,
                    parent_id,
                    ..
                } if created_id == id => Some((i, parent_id.as_deref())),
                _ => None,
            });
        match found {
            Some((i, Some(parent))) => {
                id = parent;
                limit = i;
            }
            Some((_, None)) => return None,
            None => return Some(id),
        }
    }
    None
}

fn location_mode(
    m: &Manifest,
    items: &[FilePartItem],
    needed: FileClass,
    location: &str,
) -> Result<GrantMode, Refusal> {
    let mut mode: Option<GrantMode> = None;
    for item in items {
        if !item.classes.contains(&needed) {
            continue;
        }
        if item
            .roots
            .iter()
            .any(|root| super::helpers::is_inside(m, location, root))
        {
            mode = Some(match mode {
                Some(current) => stricter(current, item.mode),
                None => item.mode,
            });
        }
    }
    mode.ok_or_else(|| Refusal::new(Code::OutsideRoots))
}

const fn stricter(a: GrantMode, b: GrantMode) -> GrantMode {
    if caller::strictness(a) >= caller::strictness(b) {
        a
    } else {
        b
    }
}
