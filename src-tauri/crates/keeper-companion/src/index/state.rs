//! A row's state, its shelf and how it shows (CO/AD-7).

use std::collections::HashMap;

use keeper_companion_api::{
    Shelf, ThreadGroupVm, ThreadMachineVm, ThreadNeeds, ThreadProjectVm, ThreadRowVm, ThreadState,
};
use keeper_ports::companion::{Pending, ProjectRecord, ThreadRecord};

use crate::settings::{project_key, project_vm};
use crate::Companion;

/// The state `row` shows at `now`: the first that holds. `archived` is
/// whether it was read from the archive.
#[must_use]
pub fn state(row: &ThreadRecord, now_ms: u64, archived: bool) -> ThreadState {
    if archived || row.archived_at_ms.is_some() {
        ThreadState::Archived
    } else if row.pending.is_some() {
        ThreadState::NeedsYou
    } else if row.active {
        ThreadState::Working
    } else if snoozed(row, now_ms) {
        ThreadState::Snoozed
    } else if row.settled {
        ThreadState::Settled
    } else if row.status == "failed" {
        ThreadState::Failed
    } else {
        ThreadState::Idle
    }
}

/// Whether `row` is snoozed at `now`: a snooze that passed is not.
#[must_use]
pub fn snoozed(row: &ThreadRecord, now_ms: u64) -> bool {
    row.snoozed_until_ms.is_some_and(|until| until > now_ms)
}

/// The shelf a row in that state stands on.
#[must_use]
pub fn shelf_of(state: ThreadState) -> Shelf {
    match state {
        ThreadState::Archived => Shelf::Archived,
        ThreadState::Settled => Shelf::Settled,
        _ => Shelf::Active,
    }
}

/// Where a row of the active shelf goes: pinned first (CO/AD-7), then needs
/// you, then working, then the rest.
#[must_use]
pub fn rank(row: &ThreadRecord, state: ThreadState) -> u8 {
    if row.pinned_at_ms.is_some() {
        0
    } else if state == ThreadState::NeedsYou {
        1
    } else if state == ThreadState::Working {
        2
    } else {
        3
    }
}

/// How many subagents each conversation of `rows` has, counted once.
pub fn subagent_counts<'a>(rows: impl Iterator<Item = &'a ThreadRecord>) -> HashMap<String, u32> {
    let mut counts = HashMap::new();
    for root in rows.filter_map(|row| row.subagent_of.as_ref()) {
        let count: &mut u32 = counts.entry(root.clone()).or_default();
        *count = count.saturating_add(1);
    }
    counts
}

/// What a waiting conversation asks for; `None` where its server says only that
/// it waits.
#[must_use]
pub(crate) fn needs_of(pending: Pending) -> Option<ThreadNeeds> {
    match pending {
        Pending::Question => Some(ThreadNeeds::Question),
        Pending::Approval => Some(ThreadNeeds::Approval),
        Pending::Unsaid => None,
    }
}

/// One row as a page shows it, every text through the redactor. `machine` holds
/// it, and its environment is the home its list is of
/// ([`crate::Listing::environment`]).
#[must_use]
pub fn row_vm(
    companion: &Companion,
    machine: &ThreadMachineVm,
    row: &ThreadRecord,
    project: Option<&ProjectRecord>,
    subagents: u32,
    now_ms: u64,
    archived: bool,
) -> ThreadRowVm {
    let environment = machine.environment_id.as_str();
    let state = state(row, now_ms, archived);
    let needs = (state == ThreadState::NeedsYou)
        .then_some(row.pending)
        .flatten()
        .and_then(needs_of);
    let project = project.map_or_else(
        || ThreadProjectVm {
            id: row.project_id.clone(),
            key: project_key(environment, &row.project_id),
            title: String::new(),
            folder: None,
            pinned_at_ms: None,
        },
        |project| project_vm(companion, environment, project),
    );
    let error = (state == ThreadState::Failed)
        .then(|| row.last_error.as_deref().map(|text| companion.clean(text)))
        .flatten();
    let pinned = row.pinned_at_ms.is_some();
    let pin_order_key = pinned.then(|| row.pin_order_key.clone()).flatten();
    let group = row.group.as_ref().map(|group| ThreadGroupVm {
        id: group.id.clone(),
        name: companion.clean(&group.name),
    });
    let tags = row.tags.iter().map(|tag| companion.clean(tag)).collect();
    ThreadRowVm {
        id: row.id.clone(),
        machine: machine.clone(),
        title: companion.clean(&row.title),
        project,
        state,
        needs,
        pinned,
        pin_order_key,
        group,
        tags,
        updated_at_ms: row.updated_at_ms,
        snoozed_until_ms: row.snoozed_until_ms.filter(|until| *until > now_ms),
        working: row.active,
        subagents,
        model: row.model.as_deref().map(|model| companion.clean(model)),
        // keeper keeps this device's conversations alone, by an id another
        // machine's may have too.
        saved: machine.here.then(|| companion.saved(&row.id)).flatten(),
        error,
    }
}
