//! Socket rung C's writes to a ticked vault, as the person: create, trash
//! and rename. The dispatcher has reached the vault (`Scope::Vault`) and
//! applied the write mode (MA/OQ-1) before any of these runs; each path it
//! hands the port is a plain path inside the vault, checked by keeper-paths
//! (AD-65): never `..`, never absolute, never keeper's, Obsidian's or git's
//! own folders.

use keeper_core::notes::naming::note_filename;
use keeper_notes_api::{
    CreateAnswer, CreateInput, NoteRef, RenameInput, TrashAnswer, TrashInput, MAX_BODY_BYTES,
    MAX_TAGS, MAX_TITLE_CHARS,
};
use keeper_paths::names::same_entry_folded;
use keeper_paths::plain_segments;
use keeper_runtime_api::OpError;

use crate::not_found;
use crate::notes::{vault_error, NotesVaults};

const FORBIDDEN_SEGMENTS: [&str; 3] = [".keeper", ".obsidian", ".git"];

/// `INVALID_ARGUMENT` at `pointer` unless `rel` is a plain vault-relative
/// path: keeper-paths' `plain_segments`, and none of its segments `.keeper`,
/// `.obsidian` or `.git`.
pub(crate) fn plain_vault_path(pointer: &str, rel: &str) -> Result<(), OpError> {
    let segments = plain_segments(rel)
        .map_err(|_| OpError::invalid_argument(pointer, "not a plain path inside the vault"))?;
    for segment in segments {
        let Some(name) = segment.to_str() else {
            return Err(OpError::invalid_argument(
                pointer,
                "not a plain path inside the vault",
            ));
        };
        if FORBIDDEN_SEGMENTS
            .iter()
            .any(|forbidden| same_entry_folded(name, forbidden))
        {
            return Err(OpError::invalid_argument(
                pointer,
                "keeper does not write there",
            ));
        }
    }
    Ok(())
}

fn check_title<'a>(pointer: &str, raw: &'a str) -> Result<&'a str, OpError> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_TITLE_CHARS {
        return Err(OpError::invalid_argument(
            pointer,
            "a title is 1 to 200 characters",
        ));
    }
    Ok(trimmed)
}

/// `notes.create`.
pub(crate) fn create(
    vaults: &dyn NotesVaults,
    input: &CreateInput,
) -> Result<CreateAnswer, OpError> {
    let trimmed_title = input
        .title
        .as_deref()
        .map(|raw| check_title("/title", raw))
        .transpose()?;
    if let Some(body) = input.body.as_deref() {
        if body.len() > MAX_BODY_BYTES {
            return Err(OpError::invalid_argument(
                "/body",
                "body is larger than 256 KiB",
            ));
        }
    }
    if input.tags.len() > MAX_TAGS {
        return Err(OpError::invalid_argument("/tags", "at most 64 tags"));
    }
    if let Some(dest) = input.dest.as_deref() {
        plain_vault_path("/dest", dest)?;
    }
    if let Some(template) = input.template.as_deref() {
        plain_vault_path("/template", template)?;
    }

    let checked;
    let note = match trimmed_title {
        Some(trimmed) if input.title.as_deref() != Some(trimmed) => {
            checked = CreateInput {
                title: Some(trimmed.to_owned()),
                ..input.clone()
            };
            &checked
        }
        _ => input,
    };
    vaults.create(&input.vault, note).map_err(vault_error)
}

/// `notes.trash`.
pub(crate) fn trash(vaults: &dyn NotesVaults, input: &TrashInput) -> Result<TrashAnswer, OpError> {
    let index = vaults.index(&input.vault).map_err(vault_error)?;
    let entry = index.by_id(&input.note).ok_or_else(not_found)?;
    plain_vault_path("/note", &entry.path)?;
    vaults
        .trash(&input.vault, &entry.path)
        .map_err(vault_error)?;
    Ok(TrashAnswer {
        vault: input.vault.clone(),
        note: entry.id.clone(),
        path: entry.path.clone(),
    })
}

/// `notes.rename`.
pub(crate) fn rename(vaults: &dyn NotesVaults, input: &RenameInput) -> Result<NoteRef, OpError> {
    let title = check_title("/title", &input.title)?;
    let index = vaults.index(&input.vault).map_err(vault_error)?;
    let entry = index.by_id(&input.note).ok_or_else(not_found)?;
    plain_vault_path("/note", &entry.path)?;
    let dir = entry.path.rsplit_once('/').map_or("", |(parent, _)| parent);
    let taken = vaults.siblings(&input.vault, dir).map_err(vault_error)?;
    let filename = note_filename(title, &vaults.today(), &taken);
    let to = if dir.is_empty() {
        filename
    } else {
        format!("{dir}/{filename}")
    };
    plain_vault_path("/title", &to)?;
    vaults
        .rename(&input.vault, &entry.path, &to)
        .map_err(vault_error)?;
    Ok(NoteRef {
        vault: input.vault.clone(),
        note: entry.id.clone(),
        path: to,
        title: title.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_runtime_api::ErrorCode;

    use super::*;

    #[test]
    fn plain_vault_path_accepts_empty_and_plain_relative_paths() {
        for rel in [
            "",
            "note.md",
            "projects/keeper/note.md",
            ".keeper-notes/a.md",
            "git/note.md",
            "obsidian.md",
        ] {
            assert_eq!(plain_vault_path("/dest", rel), Ok(()), "rel={rel:?}");
        }
    }

    #[test]
    fn plain_vault_path_refuses_non_plain_paths() {
        for rel in [
            "..",
            "../note.md",
            "a/../b.md",
            ".",
            "./note.md",
            "a/./b.md",
            "/abs/note.md",
            "a//b.md",
            "a/",
            "bad\u{FFFD}name.md",
        ] {
            let err = plain_vault_path("/dest", rel).expect_err(rel);
            assert_eq!(err.code, ErrorCode::InvalidArgument, "rel={rel:?}");
            assert_eq!(err.reason, "/dest", "rel={rel:?}");
            assert_eq!(
                err.detail, "not a plain path inside the vault",
                "rel={rel:?}"
            );
        }
    }

    #[test]
    fn plain_vault_path_refuses_reserved_folders_case_folded() {
        for rel in [
            ".keeper",
            ".keeper/state.json",
            "a/.KEEPER/b.md",
            ".obsidian",
            "notes/.Obsidian/app.json",
            ".git",
            "sub/.GIT/config",
        ] {
            let err = plain_vault_path("/template", rel).expect_err(rel);
            assert_eq!(err.code, ErrorCode::InvalidArgument, "rel={rel:?}");
            assert_eq!(err.reason, "/template", "rel={rel:?}");
            assert_eq!(err.detail, "keeper does not write there", "rel={rel:?}");
        }
    }

    #[test]
    fn check_title_trims_and_enforces_character_bounds() {
        assert_eq!(check_title("/title", "  Hello world  "), Ok("Hello world"));
        assert_eq!(check_title("/title", "a"), Ok("a"));

        let max_ascii = "x".repeat(MAX_TITLE_CHARS);
        assert_eq!(check_title("/title", &max_ascii), Ok(max_ascii.as_str()));

        let max_multibyte = "ż".repeat(MAX_TITLE_CHARS);
        let padded = format!("  {max_multibyte}\n");
        assert_eq!(check_title("/title", &padded), Ok(max_multibyte.as_str()));

        for bad in [
            "",
            "   \t\n ",
            &"x".repeat(MAX_TITLE_CHARS + 1),
            &"ż".repeat(MAX_TITLE_CHARS + 1),
        ] {
            let err = check_title("/title", bad).expect_err("invalid title");
            assert_eq!(err.code, ErrorCode::InvalidArgument);
            assert_eq!(err.reason, "/title");
            assert_eq!(err.detail, "a title is 1 to 200 characters");
        }
    }
}
