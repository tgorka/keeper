//! Socket rung C's reads of a ticked vault: the vaults themselves, the
//! view's plain list, a query of the view's language, a note's history and
//! the tags. Each reads the published index (and, for a query's text terms,
//! the note's file) through the [`NotesVaults`] port; none writes anything,
//! marks a note read or rebuilds an index.

use std::cmp::Ordering;

use keeper_notes::index::IndexEntry;
use keeper_notes::query;
use keeper_notes_api::{
    HistoryAnswer, HistoryInput, ListInput, NoteRow, NotesPage, QueryInput, TagCount, TagsAnswer,
    TagsInput, VaultInfo, VaultsAnswer, DEFAULT_LIST_ROWS, MAX_HISTORY, MAX_LIST_ROWS,
};
use keeper_runtime_api::OpError;

use crate::not_found;
use crate::notes::{vault_error, NotesVaults, VaultError};

const DEFAULT_HISTORY: u32 = 50;

/// `notes.vaults`: each id of `reached` (in its order) that the port names,
/// with its name and its index's note count; an id the port does not hold
/// (or whose index cannot be read) is left out, except when every reachable
/// vault is still fetching changes from the server.
pub(crate) fn vaults(
    vaults: &dyn NotesVaults,
    reached: &[String],
) -> Result<VaultsAnswer, OpError> {
    let mut out = Vec::with_capacity(reached.len());
    let mut behind: Option<VaultError> = None;
    let skip_behind = reached.len() > 1
        && reached
            .iter()
            .any(|id| vaults.name(id).is_some() && !vaults.is_behind(id));
    for id in reached {
        let Some(name) = vaults.name(id) else {
            continue;
        };
        if (skip_behind || behind.is_some() || !out.is_empty()) && vaults.is_behind(id) {
            behind.get_or_insert_with(|| {
                VaultError::StillFetching(
                    "keeper is still fetching changes of this drive from the server, so it cannot tell yet what is private in it. This is no answer about what the drive holds: ask again in a moment."
                        .to_owned(),
                )
            });
            continue;
        }
        match vaults.index(id) {
            Ok(index) => out.push(VaultInfo {
                id: id.clone(),
                name,
                notes: saturating_u32(index.len()),
            }),
            Err(error @ VaultError::StillFetching(_)) => {
                behind.get_or_insert(error);
            }
            Err(_) => continue,
        }
    }
    if out.is_empty() {
        if let Some(error) = behind {
            return Err(vault_error(error));
        }
    }
    Ok(VaultsAnswer { vaults: out })
}

/// `notes.list`: the view's default lens over the vault's index.
pub(crate) fn list(vaults: &dyn NotesVaults, input: &ListInput) -> Result<NotesPage, OpError> {
    let index = vaults.index(&input.vault).map_err(vault_error)?;
    let mut selected: Vec<&IndexEntry> = index
        .entries()
        .iter()
        .filter(|entry| {
            !entry.has_flag("archived")
                && !entry.has_flag("conflict")
                && (input.include_private || !entry.has_flag("private"))
        })
        .collect();
    selected.sort_by(|a, b| list_order(a, b));
    Ok(page_entries(
        &input.vault,
        &selected,
        input.offset,
        input.limit,
    ))
}

/// `notes.query`: the notes the query selects, in the view's order.
pub(crate) fn query(vaults: &dyn NotesVaults, input: &QueryInput) -> Result<NotesPage, OpError> {
    let mut parsed =
        query::parse(&input.query).map_err(|e| OpError::invalid_argument("/query", e.message))?;
    let index = vaults.index(&input.vault).map_err(vault_error)?;
    query::bind_index(&mut parsed, &index);
    let now_ms = vaults.now_ms();
    let mut selected: Vec<&IndexEntry> = index
        .entries()
        .iter()
        .filter(|entry| {
            if !input.include_private && entry.has_flag("private") {
                return false;
            }
            let mut cached_body: Option<String> = None;
            let mut body = || {
                cached_body
                    .get_or_insert_with(|| {
                        vaults.source(&input.vault, &entry.path).unwrap_or_default()
                    })
                    .clone()
            };
            query::eval(&parsed, entry, &mut body, now_ms)
        })
        .collect();
    selected.sort_by(|a, b| list_order(a, b));
    Ok(page_entries(
        &input.vault,
        &selected,
        input.offset,
        input.limit,
    ))
}

/// `notes.history`: the note's revisions, newest first.
pub(crate) fn history(
    vaults: &dyn NotesVaults,
    input: &HistoryInput,
) -> Result<HistoryAnswer, OpError> {
    let index = vaults.index(&input.vault).map_err(vault_error)?;
    let entry = index.by_id(&input.note).ok_or_else(not_found)?;
    let limit = effective_history_limit(input.limit);
    let mut revisions = vaults
        .history(&input.vault, &entry.path, limit)
        .map_err(vault_error)?;
    revisions.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok(HistoryAnswer {
        vault: input.vault.clone(),
        note: input.note.clone(),
        revisions,
        path: None,
    })
}

/// `notes.tags`: the vault's tag vocabulary with counts.
pub(crate) fn tags(vaults: &dyn NotesVaults, input: &TagsInput) -> Result<TagsAnswer, OpError> {
    let index = vaults.index(&input.vault).map_err(vault_error)?;
    let tags = index
        .tag_vocabulary()
        .map(|(path, count)| TagCount {
            path: path.to_owned(),
            count,
        })
        .collect();
    Ok(TagsAnswer {
        vault: input.vault.clone(),
        tags,
    })
}

fn saturating_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn effective_list_limit(limit: Option<u32>) -> u32 {
    match limit {
        None | Some(0) => DEFAULT_LIST_ROWS,
        Some(n) => n.min(MAX_LIST_ROWS),
    }
}

fn effective_history_limit(limit: Option<u32>) -> u32 {
    match limit {
        None | Some(0) => DEFAULT_HISTORY,
        Some(n) => n.min(MAX_HISTORY),
    }
}

/// The view's order: pinned first, then most recently updated, then by path.
fn list_order(a: &IndexEntry, b: &IndexEntry) -> Ordering {
    b.has_flag("pinned")
        .cmp(&a.has_flag("pinned"))
        .then_with(|| b.updated_ms.cmp(&a.updated_ms))
        .then_with(|| a.path.cmp(&b.path))
}

fn note_row(entry: &IndexEntry) -> NoteRow {
    NoteRow {
        note: entry.id.clone(),
        path: entry.path.clone(),
        title: entry.title.clone(),
        snippet: entry.snippet.clone(),
        tags: entry.tags.clone(),
        updated_ms: entry.updated_ms,
        pinned: entry.has_flag("pinned"),
        archived: entry.has_flag("archived"),
    }
}

fn page_entries(
    vault: &str,
    entries: &[&IndexEntry],
    offset: Option<u32>,
    limit: Option<u32>,
) -> NotesPage {
    let offset = offset.unwrap_or(0);
    let limit = effective_list_limit(limit);
    let total = saturating_u32(entries.len());
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let take = usize::try_from(limit).unwrap_or(usize::MAX);
    let rows: Vec<NoteRow> = entries
        .iter()
        .skip(start)
        .take(take)
        .map(|entry| note_row(entry))
        .collect();
    let end = offset.saturating_add(saturating_u32(rows.len()));
    let next = (end < total).then_some(end);
    NotesPage {
        vault: vault.to_owned(),
        rows,
        total,
        next,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::BTreeMap;

    use keeper_notes::order::NoteOrder;

    use super::*;

    fn entry(id: &str, path: &str, updated_ms: i64, flags: &[&str]) -> IndexEntry {
        IndexEntry {
            id: id.to_owned(),
            path: path.to_owned(),
            title: id.to_owned(),
            size: 0,
            mtime_ns: 0,
            ino: 0,
            created_ms: updated_ms,
            updated_ms,
            tags: Vec::new(),
            fields: BTreeMap::new(),
            links: Vec::new(),
            link_predicates: BTreeMap::new(),
            flags: flags.iter().map(|f| (*f).to_owned()).collect(),
            snippet: String::new(),
            order: NoteOrder::default(),
        }
    }

    #[test]
    fn limits_default_and_cap() {
        assert_eq!(effective_list_limit(None), DEFAULT_LIST_ROWS);
        assert_eq!(effective_list_limit(Some(0)), DEFAULT_LIST_ROWS);
        assert_eq!(effective_list_limit(Some(12)), 12);
        assert_eq!(
            effective_list_limit(Some(MAX_LIST_ROWS + 99)),
            MAX_LIST_ROWS
        );

        assert_eq!(effective_history_limit(None), 50);
        assert_eq!(effective_history_limit(Some(0)), 50);
        assert_eq!(effective_history_limit(Some(7)), 7);
        assert_eq!(effective_history_limit(Some(MAX_HISTORY + 10)), MAX_HISTORY);
    }

    #[test]
    fn view_order_sorts_pinned_then_updated_desc_then_path_asc() {
        let a = entry("a", "b.md", 100, &["pinned"]);
        let b = entry("b", "a.md", 100, &["pinned"]);
        let c = entry("c", "z.md", 500, &[]);
        let d = entry("d", "a.md", 200, &[]);
        let e = entry("e", "b.md", 200, &[]);

        let mut rows = [&e, &a, &d, &c, &b];
        rows.sort_by(|x, y| list_order(x, y));
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["b", "a", "c", "d", "e"]);
    }

    #[test]
    fn paging_computes_windows_and_next_cursor() {
        let items: Vec<IndexEntry> = (0..5)
            .map(|i| entry(&format!("n{i}"), &format!("n{i}.md"), i64::from(i), &[]))
            .collect();
        let refs: Vec<&IndexEntry> = items.iter().collect();

        let p1 = page_entries("v", &refs, None, Some(2));
        assert_eq!(p1.total, 5);
        assert_eq!(p1.rows.len(), 2);
        assert_eq!(p1.rows[0].note, "n0");
        assert_eq!(p1.next, Some(2));

        let p2 = page_entries("v", &refs, p1.next, Some(2));
        assert_eq!(p2.rows.len(), 2);
        assert_eq!(p2.rows[0].note, "n2");
        assert_eq!(p2.next, Some(4));

        let p3 = page_entries("v", &refs, p2.next, Some(2));
        assert_eq!(p3.rows.len(), 1);
        assert_eq!(p3.rows[0].note, "n4");
        assert_eq!(p3.next, None);

        let past = page_entries("v", &refs, Some(10), Some(2));
        assert_eq!(past.total, 5);
        assert!(past.rows.is_empty());
        assert_eq!(past.next, None);

        let empty = page_entries("v", &[], None, Some(2));
        assert_eq!(empty.total, 0);
        assert!(empty.rows.is_empty());
        assert_eq!(empty.next, None);
    }
}
