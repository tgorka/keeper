//! `files.text` (D-98): the text of a live file, in pages, for a caller that
//! cannot open the path `files.get` answers. Only in a drive that is its person's
//! own, and with whose text it is: outside content or not, by the contract's one
//! rule ([`keeper_files_api::outside`], D-59, and what a connection says of its
//! folder). What cannot be judged here is outside content.

use std::collections::HashMap;

use keeper_accounts_api::DomainKind;
use keeper_files_api::catalogue::{FileTextState, TextInput, READ_AS_OUTSIDE, TEXT_PAGE_MAX_CHARS};
use keeper_files_api::drive_file::{in_a_zone, is_an_inbox, is_untrusted};
use keeper_files_api::ids::drive_key;
use keeper_files_api::outside::{outside_for_an_agent, Domain, Facts, Node, Write};
use keeper_files_api::rows::{Entry, Operation};
use keeper_files_api::versions::TEXT_MAX_BYTES;
use keeper_files_api::MAX_DEPTH;
use keeper_graph_protocol::okf::WRITTEN;
use keeper_ports::outside::documents;
use keeper_runtime_api::{ErrorCode, OpError};
use keeper_settings_api::connections;
use serde_json::{json, Map, Value};

use super::{not_had, op_error, read_text, target, NoText, AWAY};
use crate::facts::{Untrusted, DRIVE_FILE};
use crate::graph::{absent_table, GRAPH_VARIABLE};
use crate::tree::Listed;
use crate::unsent::{Look, Waits};
use crate::{Files, FilesError, Target, DRIVE_VARIABLE};

/// The most bytes a drive's `_drive.toml` is read of.
const DRIVE_FILE_BYTES: u64 = 64 * 1024;
/// How the map marks a node of outside content.
const INTEGRITY: &str = "okf:integrity";
const UNTRUSTED: &str = "untrusted";

/// Said beside a text the person has written on in meanwhile.
const NEWER_WAITS: &str =
    "This device has a newer text of this file, which is not sent yet: this one is the drive's. \
     `files.get` has the newer one, where it is to be had.";

fn not_your_own() -> OpError {
    OpError::new(
        ErrorCode::Refused,
        "not_your_own",
        "a file's text is read here only in a drive that is its person's own, with nobody else in \
         it: other people's files are not handed out whole",
    )
}

fn not_ours() -> OpError {
    OpError::invalid_argument("/after", "the `next` of this file's page before")
}

/// Where a page starts: the revision the page before was of, and how many
/// characters stand before this one.
fn start(after: &str) -> Result<(&str, usize), OpError> {
    let digits = |of: &str| !of.is_empty() && of.bytes().all(|b| b.is_ascii_digit());
    after
        .split_once(':')
        .filter(|(revision, at)| digits(revision) && digits(at))
        .and_then(|(revision, at)| Some((revision, at.parse().ok()?)))
        .ok_or_else(not_ours)
}

/// Which files of a domain `files.text` may read (D-98, D-103).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAccess {
    /// None: not the person's own drive, and no exception was given.
    Refused,
    /// Any live file in the person's own drive (D-98).
    Own,
    /// Live files below a drive's inbox folder alone, always outside content (D-103).
    GroupInboxOnly,
}

/// Whether a drive-relative path derived from the synced tree lies below the
/// drive's inbox folder, using keeper's single inbox definition ([`is_an_inbox`]).
fn in_inbox(path: &str) -> bool {
    path.split_once('/')
        .is_some_and(|(top, rest)| !rest.is_empty() && is_an_inbox(top))
}

/// `files.text`: a page of the text of the live file `input` names. `access`:
/// which files of this domain may be read (D-98, D-103).
///
/// # Errors
/// The domain (or file under [`TextAccess::GroupInboxOnly`]) is not readable; a
/// bound or the cursor is wrong; the file changed since the page before; there
/// is no such file.
pub fn text(files: &Files, input: &TextInput, access: TextAccess) -> Result<Value, OpError> {
    if access == TextAccess::Refused {
        return Err(not_your_own());
    }
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    if !(1..=TEXT_PAGE_MAX_CHARS).contains(&input.chars) {
        let bounds = format!("1 to {TEXT_PAGE_MAX_CHARS}");
        return Err(OpError::invalid_argument("/chars", bounds));
    }
    let after = input.after.as_deref().map(start).transpose()?;
    let found = files.file_at(&at).map_err(|e| op_error(&e))?;
    if access == TextAccess::GroupInboxOnly {
        // Decide on the entry's real place in the synced tree before fetching
        // bytes or comparing page revisions (D-103).
        let place = files.listed(&found).map_err(|e| op_error(&e))?;
        if !in_inbox(&place.path) {
            return Err(not_your_own());
        }
    }
    let (file, read) = match read_text(files, &Target::Entry(found.id.clone()), TEXT_MAX_BYTES) {
        Ok((file, text)) => (file, Ok(text)),
        Err(why) => (files.listed(&found).map_err(|e| op_error(&e))?, Err(why)),
    };
    if access == TextAccess::GroupInboxOnly && !in_inbox(&file.path) {
        return Err(not_your_own());
    }
    // Two halves of two texts would read like one.
    if after.is_some_and(|(revision, _)| revision != file.entry.revision) {
        return Err(OpError::new(
            ErrorCode::Conflict,
            "file_changed",
            "the file has changed since the page before: read it from the start again, without \
             `after`",
        ));
    }
    // Judged once its text is read: a change that came meanwhile counts too.
    // Under D-103, a group's inbox text is always outside content whoever wrote it.
    let outside = match access {
        TextAccess::GroupInboxOnly => true,
        TextAccess::Own => is_outside(files, &file).unwrap_or_else(|error| {
            tracing::warn!(%error, "files: whose text a file holds is not known");
            true
        }),
        TextAccess::Refused => unreachable!("refused above"),
    };
    let mut answer = json!({
        "at": files.at(),
        "entry": file.entry.id,
        "drive": file.entry.drive,
        "path": file.path,
        "media_type": file.entry.media_type,
        "size": file.entry.size,
        "revision": file.entry.revision,
        "text": null,
        "next": null,
        "outside_content": outside,
    });
    if outside {
        answer["read_as"] = json!(READ_AS_OUTSIDE);
    }
    let (state, note) = match read {
        Ok(text) => {
            let from = after.map_or(0, |(_, at)| at);
            let whole = text.chars().count();
            if from > 0 && from >= whole {
                return Err(not_ours());
            }
            let most = usize::try_from(input.chars).unwrap_or(usize::MAX);
            let end = from.saturating_add(most);
            answer["text"] = json!(text.chars().skip(from).take(most).collect::<String>());
            if end < whole {
                answer["next"] = json!(format!("{}:{end}", file.entry.revision));
            }
            // The page is of the revision it names, whatever was saved here since.
            let waits = files
                .unsent(&found, Look::Quick)
                .map_err(|e| op_error(&e))?;
            let newer = !matches!(waits, Waits::Nothing);
            (FileTextState::Text, newer.then(|| NEWER_WAITS.to_owned()))
        }
        Err(NoText::NotText) => (
            FileTextState::NotText,
            Some("This file is no text, so there is none to read.".to_owned()),
        ),
        Err(NoText::TooLarge) => (
            FileTextState::TooLarge,
            Some(format!(
                "This file is larger than {} MiB, and no larger one is read as a text here.",
                TEXT_MAX_BYTES / (1024 * 1024)
            )),
        ),
        Err(NoText::Failed(error)) => (FileTextState::Unreadable, Some(unreadable(&error))),
    };
    answer["state"] = json!(state);
    if let Some(note) = note {
        answer["note"] = json!(note);
    }
    Ok(answer)
}

/// Why the text of a file is not to be had now. The words of the store, the server
/// and the disk may name an address or a path of this device: they are logged.
fn unreadable(error: &FilesError) -> String {
    let mut why = not_had(error);
    let theirs = matches!(
        error,
        FilesError::Replica(_) | FilesError::Storage(_) | FilesError::Row(_)
    );
    if theirs && why != AWAY {
        tracing::warn!(%error, "files: a file's text was not read");
        "it could not be fetched or read here".clone_into(&mut why);
    }
    let why = why.trim_end_matches('.');
    format!("Its text is not to be had here now: {why}.")
}

/// Whether `file` is outside content. Asked in a domain that is its person's own
/// alone.
fn is_outside(files: &Files, file: &Listed) -> Result<bool, FilesError> {
    let path = &file.path;
    if !rows_are_here(files, &file.entry.drive)? || of_a_connection(files, path)? {
        return Ok(true);
    }
    let above = above(files, &file.entry.parent_id)?;
    let zones = above.last().and_then(|root| zones(files, root));
    let marked = nodes(files, &file.entry.id, &above)?;
    let node = marked.get(&file.entry.id);
    // Where the path decides, a folder is marked for where it lies.
    let in_a_zone = in_a_zone(path) || zones.as_ref().is_some_and(|own| is_untrusted(own, path));
    if node.is_some_and(|node| node.untrusted)
        || (!in_a_zone && marked.values().any(|node| node.untrusted))
    {
        return Ok(true);
    }
    let mut facts = Facts {
        path: Some(path.clone()),
        untrusted: zones,
        domain: Some(Domain {
            kind: Some(DomainKind::Personal),
            person: Some(files.source.actor.clone()),
        }),
        media_type: file.entry.media_type.clone(),
        node: node.map(|node| node.facts.clone()),
        writes: None,
    };
    let outside = outside_for_an_agent(&facts);
    // The server is asked for the file's history only where that may clear it.
    if !outside || node.is_none_or(|node| node.facts.written != Some(true)) {
        return Ok(outside);
    }
    facts.writes = writes(files, &file.entry.id, &file.entry.revision);
    Ok(outside_for_an_agent(&facts))
}

/// Whether all of `drive` and of the map has come to this device. Some rows are
/// here before that, and one that is missing would look like none.
fn rows_are_here(files: &Files, drive: &str) -> Result<bool, FilesError> {
    let domain = &files.at().domain;
    let here = |table: &str, variable: &str, value: &str| {
        let granted = files.source.replica.granted(table, variable)?;
        Ok::<_, FilesError>(granted.iter().any(|one| one == value))
    };
    Ok(
        here("files_entries", DRIVE_VARIABLE, &drive_key(domain, drive))?
            && here("kg_nodes", GRAPH_VARIABLE, domain)?,
    )
}

/// Whether a connection that is not trusted brings what lies at `path`. One whose
/// document cannot be read here may bring any folder.
fn of_a_connection(files: &Files, path: &str) -> Result<bool, FilesError> {
    let mut read = Vec::new();
    for (key, text) in documents(files.source.replica.as_ref())? {
        let Some(name) = connections::name_of(&key) else {
            continue;
        };
        match text.and_then(|text| connections::parse(name, &text).ok()) {
            Some(document) => read.push(document),
            None => return Ok(true),
        }
    }
    Ok(connections::untrusted(&read, path))
}

/// The folders from `folder` up to the drive's root, which is the last.
fn above(files: &Files, folder: &str) -> Result<Vec<Entry>, FilesError> {
    let mut found: Vec<Entry> = Vec::new();
    let mut at = folder.to_owned();
    while found.len() <= MAX_DEPTH {
        let entry = files
            .entry(&at)?
            .ok_or_else(|| FilesError::Row(format!("folder {at} is not here")))?;
        at.clone_from(&entry.parent_id);
        let root = entry.is_root();
        found.push(entry);
        if root {
            return Ok(found);
        }
    }
    Err(FilesError::Row(format!(
        "{folder} is deeper than {MAX_DEPTH}"
    )))
}

/// The globs of outside content of the drive with this `root`; `None` where its
/// `_drive.toml` cannot be read. It is fetched where it never was.
fn zones(files: &Files, root: &Entry) -> Option<Vec<String>> {
    let known = |files: &Files| match files.untrusted(root) {
        Untrusted::Globs(globs) => Some(globs),
        Untrusted::All => None,
    };
    known(files).or_else(|| {
        let fold = keeper_paths::names::name_fold(DRIVE_FILE);
        let own = files.child_by_fold(&root.id, &fold).ok()??;
        read_text(files, &Target::Entry(own.id), DRIVE_FILE_BYTES).ok()?;
        known(files)
    })
}

/// What the map says of a file or a folder.
struct OnTheMap {
    facts: Node,
    /// It is marked as outside content, also where it was taken off the map.
    untrusted: bool,
}

/// The nodes of the file `entry` and of the folders `above` it, by entry.
/// None where this device holds no map.
fn nodes(
    files: &Files,
    entry: &str,
    above: &[Entry],
) -> Result<HashMap<String, OnTheMap>, FilesError> {
    let mut ids: Vec<&str> = above.iter().map(|folder| folder.id.as_str()).collect();
    ids.push(entry);
    let rows = files.source.replica.query(
        "SELECT r.entry_id AS entry, n.lifecycle AS lifecycle, n.properties AS properties \
         FROM kg_file_refs r JOIN kg_nodes n ON n.id = r.node_id \
         WHERE r.graph = ?1 AND r.entry_id IN (SELECT value FROM json_each(?2))",
        &[json!(files.at().domain), json!(json!(ids).to_string())],
    );
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) if absent_table(&error) => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let text = |row: &Map<String, Value>, key: &str| {
        let text = row.get(key).and_then(Value::as_str);
        text.unwrap_or_default().to_owned()
    };
    Ok(rows
        .iter()
        .map(|row| {
            let properties = match row.get("properties") {
                Some(Value::String(raw)) => serde_json::from_str(raw).unwrap_or_default(),
                properties => properties.cloned().unwrap_or_default(),
            };
            let node = OnTheMap {
                facts: Node {
                    lifecycle: Some(text(row, "lifecycle")),
                    written: properties.get(WRITTEN).and_then(Value::as_bool),
                },
                untrusted: properties.get(INTEGRITY) == Some(&json!(UNTRUSTED)),
            };
            (text(row, "entry"), node)
        })
        .collect())
}

/// Who gave the file `entry` each of its bytes, by its history on the server;
/// `None` unless that is known from its first change up to `revision`.
fn writes(files: &Files, entry: &str, revision: &str) -> Option<Vec<Write>> {
    let (mut first, mut reached) = (None, false);
    let mut writes = Vec::new();
    let read = files.each_change(entry, &mut |event, op| {
        first.get_or_insert(op.operation);
        reached |= op.after_revision.as_deref() == Some(revision);
        if matches!(op.operation, Operation::Create | Operation::Replace) {
            let basis = json!(event.approval_basis);
            writes.push(Write {
                origin_class: Some(event.origin_class),
                basis: basis["basis"].as_str().map(str::to_owned),
                actor_id: Some(event.actor_id.clone()),
            });
        }
    });
    if let Err(error) = &read {
        tracing::info!(%error, "files: a file's history is not read");
    }
    (read.is_ok() && reached && first == Some(Operation::Create)).then_some(writes)
}
