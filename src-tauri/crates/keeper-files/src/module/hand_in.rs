//! `files.hand_in` (D-80): what a program made for the person, as one
//! proposal. The proposal makes a new file in `inbox/review`, never over
//! another one. A file's proposal has no room for the place it is meant for
//! and for what it was made from, so the answer names both by their nodes, and
//! the host keeps them in its record of the proposal until the person decides.
//!
//! A link that names another domain, a node this device does not hold, or
//! nothing at all is refused alike, so a caller learns of none of them.

use std::collections::HashSet;

use keeper_files_api::catalogue::{HandInInput, HAND_IN_SOURCES_MAX};
use keeper_files_api::drive_file::is_an_inbox;
use keeper_files_api::hand_in::HandIn;
use keeper_files_api::names::{admit_name, fold};
use keeper_files_api::rows::{Entry, Kind, ProposalStatus};
use keeper_files_api::wire::{ProposedChange, WireOp};
use keeper_link_api::{Link, Resource};
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Value};

use super::{inline_bytes, now_ms, op_error, proposed_answer, reviewers, stage};
use crate::graph::absent_table;
use crate::organise::free_name;
use crate::{Change, Files, FilesError};

/// Where a result waits for the person's look, in its drive.
const REVIEW: &str = "inbox/review";
/// The relation from an item to the place it is meant for.
const TARGET: &str = "keeper:target";

/// Said to a caller that is no program on keeper's socket: only the keeper
/// that listens there keeps what the file is to be tied to.
pub(super) fn elsewhere() -> OpError {
    OpError::new(
        ErrorCode::Refused,
        "hand_in_elsewhere",
        "A result is handed in through keeper's own socket: start keeper and switch it on in \
         Settings.",
    )
}

/// The one refusal of a link, whatever is wrong with it.
fn unknown_link() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        "unknown_link",
        "a link names nothing this domain holds",
    )
}

/// A node a link names.
struct Named {
    id: String,
    kind: String,
    /// It is the domain's own collection.
    root: bool,
}

/// The active node of `files`' domain that `link` names.
fn named(files: &Files, link: &str) -> Result<Named, OpError> {
    let Ok(Link::Resource(Resource::Node { domain, node })) = keeper_link_api::parse(link) else {
        return Err(unknown_link());
    };
    if domain != files.at().domain {
        return Err(unknown_link());
    }
    let rows = files.source.replica.query(
        "SELECT id, kind, json_valid(properties) \
         AND json_type(properties, '$.\"okf:profile_version\"') IS NOT NULL AS root \
         FROM kg_nodes WHERE graph = ? AND id = ? AND lifecycle = 'active' \
         AND merged_into_id IS NULL",
        &[json!(domain), json!(node)],
    );
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) if absent_table(&error) => Vec::new(),
        Err(error) => return Err(op_error(&FilesError::from(error))),
    };
    let text = |key: &str| Some(rows.first()?.get(key)?.as_str()?.to_owned());
    match (text("id"), text("kind")) {
        (Some(id), Some(kind)) => Ok(Named {
            id,
            kind,
            root: rows[0].get("root") == Some(&json!(1)),
        }),
        _ => Err(unknown_link()),
    }
}

/// Whether the domain's graph declares the relation an item's place is tied
/// with: without it the place could never be kept.
fn knows_places(files: &Files) -> Result<bool, OpError> {
    let rows = files.source.replica.query(
        "SELECT 1 AS one FROM kg_nodes WHERE graph = ? AND kind = 'Vocabulary' \
         AND lifecycle = 'active' AND json_valid(properties) \
         AND json_extract(properties, '$.\"$definition\".defines') = ? LIMIT 1",
        &[json!(files.at().domain), json!(TARGET)],
    );
    rows.map(|rows| !rows.is_empty())
        .map_err(|error| op_error(&FilesError::from(error)))
}

/// Where the folder of collection `node` lies, its drive and its path there;
/// `None` for a collection that is no folder.
fn lies(files: &Files, node: &str) -> Result<Option<(String, String)>, OpError> {
    let rows = files
        .source
        .replica
        .query(
            "SELECT entry_id FROM kg_file_refs WHERE graph = ? AND node_id = ? \
             ORDER BY entry_id LIMIT 1",
            &[json!(files.at().domain), json!(node)],
        )
        .map_err(|error| op_error(&FilesError::from(error)))?;
    let Some(entry) = rows.first().and_then(|row| row.get("entry_id")?.as_str()) else {
        return Ok(None);
    };
    let entry = files.entry(entry).map_err(|e| op_error(&e))?;
    entry
        .map(|entry| files.path_of(&entry))
        .transpose()
        .map_err(|e| op_error(&e))
}

/// Whether an item can be meant for `place`, which lies at `at` when it is a
/// folder: not for a note, the domain's own collection, a drive's top or the
/// inbox itself, as on the map.
fn is_a_place(place: &Named, at: Option<&(String, String)>) -> bool {
    let of_a_drive = at.is_none_or(|(_, path)| {
        let top = path.split('/').next().unwrap_or_default();
        !top.is_empty() && !is_an_inbox(top)
    });
    place.kind == "Collection" && !place.root && of_a_drive
}

/// The review folder of the drive `drive`, or without one of the first drive
/// that has one, and that drive's name.
fn review(files: &Files, drive: Option<String>) -> Result<(String, Entry), OpError> {
    let drives = match drive {
        Some(drive) => vec![drive],
        None => files
            .drives()
            .map_err(|e| op_error(&e))?
            .into_iter()
            .map(|drive| drive.name)
            .collect(),
    };
    for drive in drives {
        match files.resolve_path(&drive, REVIEW) {
            Ok(folder) if folder.kind == Kind::Dir => return Ok((drive, folder)),
            Ok(_) | Err(FilesError::NotFound(_)) => {}
            Err(error) => return Err(op_error(&error)),
        }
    }
    Err(OpError::new(
        ErrorCode::Refused,
        "no_review_folder",
        "there is no inbox/review folder to put it in",
    ))
}

/// The names nothing new may take in the folder `folder`: those of what lies
/// there, and those this person's open proposals would give.
fn taken(files: &Files, folder: &Entry) -> Result<HashSet<String>, FilesError> {
    let mut taken: HashSet<String> = files
        .children(&folder.id)?
        .into_iter()
        .map(|entry| entry.name_fold)
        .collect();
    let now = now_ms();
    for proposal in files.own_proposals()? {
        if proposal.status != ProposalStatus::Open
            || proposal.expires_at_ms.is_some_and(|at| at <= now)
        {
            continue;
        }
        let Ok(change) = serde_json::from_value::<ProposedChange>(proposal.change) else {
            continue;
        };
        taken.extend(change.operations.into_iter().filter_map(|op| match op {
            WireOp::Create {
                parent_id: Some(parent),
                name,
                ..
            } if parent == folder.id => Some(fold(&name)),
            _ => None,
        }));
    }
    Ok(taken)
}

/// `files.hand_in`, from a program on the socket.
///
/// # Errors
/// `INVALID_ARGUMENT` for a name, bytes or a place that cannot be one;
/// `NOT_FOUND` (`unknown_link`) for every link that names nothing here;
/// `REFUSED` where no drive has a review folder or the domain cannot say
/// where an item is meant to go; or the proposal fails.
pub(super) fn hand_in(files: &Files, input: &HandInInput) -> Result<Value, OpError> {
    let asked = input.name.as_str();
    if admit_name(asked).is_err() || asked.starts_with('.') {
        return Err(OpError::invalid_argument("name", "not a file's name"));
    }
    if input.sources.len() > HAND_IN_SOURCES_MAX {
        return Err(OpError::invalid_argument(
            "sources",
            format!("at most {HAND_IN_SOURCES_MAX} sources"),
        ));
    }
    let bytes = inline_bytes(&input.content)?;
    let place = input
        .place
        .as_deref()
        .map(|link| named(files, link))
        .transpose()?;
    let mut sources: Vec<String> = Vec::new();
    for link in &input.sources {
        let source = named(files, link)?.id;
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    // A place in one drive is no place for a file of another.
    let at = match &place {
        Some(place) => lies(files, &place.id)?,
        None => None,
    };
    if let Some(place) = &place {
        if !is_a_place(place, at.as_ref()) {
            return Err(OpError::invalid_argument(
                "place",
                "only a folder outside the inbox or another collection can be an item's place",
            ));
        }
        if !knows_places(files)? {
            return Err(OpError::new(
                ErrorCode::Refused,
                "no_places",
                "this domain does not know yet where an item is meant to go",
            ));
        }
    }
    let drive = at.map(|(drive, _)| drive).or_else(|| input.drive.clone());
    let (drive, folder) = review(files, drive)?;
    let taken = taken(files, &folder).map_err(|e| op_error(&e))?;
    let name = if taken.contains(&fold(asked)) {
        free_name(asked, &taken)
            .ok_or_else(|| OpError::invalid_argument("name", "no free name like this one"))?
    } else {
        asked.to_owned()
    };

    let reviewers = reviewers(false, &input.reviewers)?;
    let (_, at) = files.path_of(&folder).map_err(|e| op_error(&e))?;
    let change = Change::New {
        file: stage(files, &bytes)?,
        parent_id: folder.id,
        name: name.clone(),
    };
    let proposed = files
        .propose(&change, &reviewers, input.expires_at_ms, None)
        .map_err(|e| op_error(&e))?;
    let entry_id =
        proposed.operations.first().map(WireOp::id).ok_or_else(|| {
            OpError::new(ErrorCode::Internal, "row", "a proposal without its file")
        })?;
    let hand_in = HandIn {
        entry_id: entry_id.to_owned(),
        place: place.map(|place| place.id),
        sources,
    };
    let mut answer = proposed_answer(&proposed);
    answer["drive"] = json!(drive);
    answer["path"] = json!(format!("{at}/{name}"));
    answer["renamed"] = json!(name != asked);
    answer["name"] = json!(name);
    answer["hand_in"] = json!(hand_in);
    Ok(answer)
}

#[cfg(test)]
#[path = "hand_in_tests.rs"]
mod tests;
