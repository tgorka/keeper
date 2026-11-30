//! `files.resolve`'s `revision` and a byte grant's version check (story 121.2, ruling C-121.2-1).

use super::helpers::event_visible;
use super::Manifest;
use crate::caller::Caller;

/// Returns the content id entry `entry_id` held at `revision`, as `files.resolve` answers it to
/// `caller` (story 121.2, ruling C-121.2-1).
///
/// Returns `None` when the entry is unknown or `revision` is missing for `caller` (including when
/// `revision` is named only by ops on events not visible to `caller`). Returns `Some(content_id)`
/// when `revision` matches the entry's current revision or the first matching op on an event
/// visible to `caller`.
#[must_use]
pub fn revision_content<'a>(
    m: &'a Manifest,
    caller: &Caller,
    entry_id: &str,
    revision: &str,
) -> Option<Option<&'a str>> {
    let entry = m.entries.get(entry_id)?;
    if entry.revision == revision {
        return Some(entry.content_id.as_deref());
    }
    m.events
        .values()
        .filter(|(event, _)| event_visible(caller, event))
        .flat_map(|(_, ops)| ops.iter())
        .find_map(|op| {
            if op.entity_id != entry_id {
                return None;
            }
            if op.after_revision.as_deref() == Some(revision) {
                Some(op.after_content_id.as_deref())
            } else if op.before_revision.as_deref() == Some(revision) {
                Some(op.before_content_id.as_deref())
            } else {
                None
            }
        })
}

/// Reports whether a byte grant for `content_id` on entry `entry_id` names a version `caller` may
/// read.
///
/// Returns `false` for unknown entries and for content ids named only by ops on events not visible
/// to `caller`. Returns `true` when the entry's current `content_id` equals `content_id` or an op
/// of a visible event for `entry_id` names it as `before_content_id` or `after_content_id`.
#[must_use]
pub fn holds_version(m: &Manifest, caller: &Caller, entry_id: &str, content_id: &str) -> bool {
    let Some(entry) = m.entries.get(entry_id) else {
        return false;
    };
    if entry.content_id.as_deref() == Some(content_id) {
        return true;
    }
    m.events
        .values()
        .filter(|(event, _)| event_visible(caller, event))
        .flat_map(|(_, ops)| ops.iter())
        .any(|op| {
            op.entity_id == entry_id
                && (op.before_content_id.as_deref() == Some(content_id)
                    || op.after_content_id.as_deref() == Some(content_id))
        })
}
