//! Pure byte-preserving TOML editing for a person's own home documents
//! (`keeper/channels.toml` and `keeper/features.toml`, story home-2.1).
//!
//! Uses `toml_edit::Document::parse` to locate exact byte spans and splices
//! only the requested value, line, or table in the original text. Every other
//! byte — comments, blank lines, CRLF, spacing, key order, other tables — stays
//! literally untouched. Taking a choice back removes the key, and removes the
//! table when it is empty and ours.

use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Serialize};
use toml_edit::{Document, Item, Key, TableLike, Value as EditValue};

use crate::home::{
    parse_channels, parse_features, Channel, DeviceFacts, Feature, HomeFault, LayerKind, Stage,
};

/// Whether a choice applies to all of the person's devices or only this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HomeScope {
    /// Every device of this person (`use` at root, or `[features]`).
    All,
    /// This device alone (`[device.<id_or_name>]`).
    Device,
}

/// Why a personal home document could not be edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeEditError {
    /// The existing document does not parse or breaks a home bound.
    Fault(HomeFault),
    /// The feature cannot be changed (e.g. `settings`, which is always shown).
    Uneditable(Feature),
    /// Writing a per-device table when this device has neither an id nor a name.
    NoDeviceIdentity,
}

impl fmt::Display for HomeEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fault(fault) => write!(f, "{fault}"),
            Self::Uneditable(feature) => write!(
                f,
                "{} is always shown so you cannot lock yourself out.",
                feature.title()
            ),
            Self::NoDeviceIdentity => f.write_str(
                "This device has no identity yet, so a per-device choice cannot be saved.",
            ),
        }
    }
}

impl std::error::Error for HomeEditError {}

/// Edits a personal `keeper/channels.toml` document for `scope`, setting or
/// clearing `channel`. Returns `Ok(None)` when the document already has that
/// state.
///
/// # Errors
///
/// [`HomeEditError::Fault`] if `current` does not parse as a personal channels
/// document, or [`HomeEditError::NoDeviceIdentity`] if `scope` is
/// [`HomeScope::Device`] and no matching table exists while `device` has
/// neither id nor name.
pub fn edit_channels(
    current: Option<&str>,
    device: &DeviceFacts,
    scope: HomeScope,
    channel: Option<Channel>,
) -> Result<Option<String>, HomeEditError> {
    if let Some(text) = current {
        parse_channels(text, LayerKind::Person).map_err(HomeEditError::Fault)?;
    } else if channel.is_none() {
        return Ok(None);
    }

    let before = current.unwrap_or("version = 1\n");
    let doc = Document::parse(before).map_err(|_| HomeEditError::Fault(HomeFault::Toml(None)))?;
    let next = match scope {
        HomeScope::All => edit_root_key(before, &doc, "use", channel.map(Channel::as_str)),
        HomeScope::Device => {
            edit_device_key(before, &doc, device, "use", channel.map(Channel::as_str))?
        }
    };

    let Some(after) = next else {
        return Ok(None);
    };
    parse_channels(&after, LayerKind::Person).map_err(HomeEditError::Fault)?;
    Ok((current != Some(after.as_str())).then_some(after))
}

/// Edits a personal `keeper/features.toml` document for `scope`, setting or
/// clearing `feature`'s stage. Returns `Ok(None)` when the document already
/// has that state.
///
/// # Errors
///
/// [`HomeEditError::Uneditable`] for [`Feature::Settings`],
/// [`HomeEditError::Fault`] if `current` does not parse as a personal features
/// document, or [`HomeEditError::NoDeviceIdentity`] if `scope` is
/// [`HomeScope::Device`] and no matching table exists while `device` has
/// neither id nor name.
pub fn edit_features(
    current: Option<&str>,
    device: &DeviceFacts,
    scope: HomeScope,
    feature: Feature,
    stage: Option<Stage>,
) -> Result<Option<String>, HomeEditError> {
    if feature == Feature::Settings {
        return Err(HomeEditError::Uneditable(feature));
    }
    if let Some(text) = current {
        parse_features(text, LayerKind::Person).map_err(HomeEditError::Fault)?;
    } else if stage.is_none() {
        return Ok(None);
    }

    let before = current.unwrap_or("version = 1\n");
    let doc = Document::parse(before).map_err(|_| HomeEditError::Fault(HomeFault::Toml(None)))?;
    let next = match scope {
        HomeScope::All => edit_subtable_key(
            before,
            doc.get("features"),
            "features",
            feature.id(),
            stage.map(Stage::as_str),
        ),
        HomeScope::Device => {
            edit_device_key(before, &doc, device, feature.id(), stage.map(Stage::as_str))?
        }
    };

    let Some(after) = next else {
        return Ok(None);
    };
    parse_features(&after, LayerKind::Person).map_err(HomeEditError::Fault)?;
    Ok((current != Some(after.as_str())).then_some(after))
}

fn line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |pos| pos + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    let end = text[at..].find('\n').map_or(text.len(), |off| at + off);
    if end > at && text.as_bytes().get(end - 1) == Some(&b'\r') {
        end - 1
    } else {
        end
    }
}

fn line_end_with_eol(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |off| at + off + 1)
}

fn quoted(word: &str) -> String {
    EditValue::from(word).decorated("", "").to_string()
}

fn format_key(segment: &str) -> String {
    Key::new(segment).to_string()
}

fn splice(text: &str, range: Range<usize>, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len() - range.len() + replacement.len());
    out.push_str(&text[..range.start]);
    out.push_str(replacement);
    out.push_str(&text[range.end..]);
    out
}

/// Removes one full line (`start..end`) including its trailing newline, or its
/// preceding newline when it is the final line without one.
fn remove_line_range(text: &str, key_start: usize, value_end: usize) -> Range<usize> {
    let start = line_start(text, key_start);
    let end = line_end(text, value_end);
    if end < text.len() {
        let newline = if text[end..].starts_with("\r\n") {
            2
        } else {
            1
        };
        start..end + newline
    } else {
        let before = &text[..start];
        let ending = if before.ends_with("\r\n") {
            2
        } else {
            usize::from(before.ends_with('\n'))
        };
        start - ending..end
    }
}

/// Removes a `key = value` pair inside an inline table, along with one comma.
fn remove_inline_pair_range(text: &str, key: Range<usize>, value: Range<usize>) -> Range<usize> {
    let before = text[..key.start].trim_end();
    let after = &text[value.end..];
    if before.ends_with(',') {
        before.len() - 1..value.end
    } else if after.trim_start().starts_with(',') {
        let comma = value.end + (after.len() - after.trim_start().len()) + 1;
        let rest = &text[comma..];
        key.start..comma + (rest.len() - rest.trim_start().len())
    } else {
        key.start..value.end
    }
}

/// Removes a whole `[section]` table (from its header line through its last
/// key-value line, plus one preceding blank line if present).
fn remove_whole_table(text: &str, item: &Item) -> Option<String> {
    let span = item.span()?;
    let mut start = line_start(text, span.start);
    let last_end = item
        .as_table_like()
        .into_iter()
        .flat_map(|table| table.iter())
        .filter_map(|(_, child)| child.span().map(|s| s.end))
        .max()
        .map_or(span.end, |child_end| child_end.max(span.end));
    let end = line_end_with_eol(text, last_end.saturating_sub(1).max(span.start));

    // Also drop one blank separator line immediately before the table header
    // when removing it leaves the preceding content clean.
    if start > 0 {
        let before = &text[..start];
        if let Some(without) = before.strip_suffix("\r\n\r\n") {
            start = without.len() + 2;
        } else if let Some(without) = before.strip_suffix("\n\n") {
            start = without.len() + 1;
        }
    }
    Some(splice(text, start..end, ""))
}

/// Appends a brand-new `[header]` table containing `key = "value"` at the end
/// of `text`, matching `text`'s line endings.
fn append_table(text: &str, header: &str, key: &str, value: &str) -> String {
    let eol = line_ending(text);
    let prefix = if text.is_empty() {
        ""
    } else if text.ends_with("\r\n\r\n") || text.ends_with("\n\n") {
        ""
    } else if text.ends_with("\r\n") || text.ends_with('\n') {
        eol
    } else {
        // Text had no trailing newline: close the last line and add a blank line.
        return format!(
            "{text}{eol}{eol}[{header}]{eol}{key} = {}{eol}",
            quoted(value)
        );
    };
    format!(
        "{text}{prefix}[{header}]{eol}{key} = {}{eol}",
        quoted(value)
    )
}

/// Edits a top-level root key (used for `use` in `keeper/channels.toml`).
fn edit_root_key(
    text: &str,
    doc: &Document<&str>,
    key: &str,
    value: Option<&str>,
) -> Option<String> {
    let root = doc.as_table();
    let eol = line_ending(text);
    match (root.get_key_value(key), value) {
        (Some((_, item)), Some(next)) => {
            if item.as_str() == Some(next) {
                return None;
            }
            let span = item.span()?;
            Some(splice(text, span, &quoted(next)))
        }
        (None, Some(next)) => {
            // Insert right after the last root-level key-value pair (e.g. `version = 1`),
            // before any `[table]` header.
            let insert_at = root
                .iter()
                .filter_map(|(_, item)| (!item.is_table_like()).then(|| item.span()).flatten())
                .map(|span| span.end)
                .max()
                .map(|end| line_end(text, end));
            let line = format!("{key} = {}", quoted(next));
            match insert_at {
                Some(at) => {
                    let after = &text[at..];
                    if after.starts_with("\r\n") || after.starts_with('\n') {
                        let eol_len = if after.starts_with("\r\n") { 2 } else { 1 };
                        let pos = at + eol_len;
                        Some(splice(text, pos..pos, &format!("{line}{eol}")))
                    } else {
                        Some(splice(text, at..at, &format!("{eol}{line}{eol}")))
                    }
                }
                None => Some(format!("{text}{line}{eol}")),
            }
        }
        (Some((k, item)), None) => {
            let k_span = k.span()?;
            let v_span = item.span()?;
            Some(splice(
                text,
                remove_line_range(text, k_span.start, v_span.end),
                "",
            ))
        }
        (None, None) => None,
    }
}

/// Edits `key` inside a subtable item (`[features]` or `[device.<matched>]`),
/// creating `[header]` when missing on set, and removing the table when it
/// becomes empty on clear.
fn edit_subtable_key(
    text: &str,
    table_item: Option<&Item>,
    header: &str,
    key: &str,
    value: Option<&str>,
) -> Option<String> {
    let eol = line_ending(text);
    let Some(item) = table_item else {
        let next = value?;
        return Some(append_table(text, header, key, next));
    };
    let inline = matches!(item, Item::Value(EditValue::InlineTable(_)));
    let table = item.as_table_like()?;

    match (table.get_key_value(key), value) {
        (Some((_, existing)), Some(next)) => {
            if existing.as_str() == Some(next) {
                return None;
            }
            let span = existing.span()?;
            Some(splice(text, span, &quoted(next)))
        }
        (None, Some(next)) => {
            if inline {
                let span = item.span()?;
                let close = text[span.start..span.end].rfind('}')? + span.start;
                let before_close = text[span.start..close].trim_end();
                let sep = if before_close.ends_with('{') || before_close.ends_with(',') {
                    " "
                } else {
                    ", "
                };
                let inserted = format!("{sep}{key} = {} ", quoted(next));
                return Some(splice(text, before_close.len()..close, &inserted));
            }
            // Standard table: insert after the last key-value line in this table,
            // or right after the table header line if empty.
            let last_end = table
                .iter()
                .filter_map(|(_, child)| child.span().map(|span| span.end))
                .max()
                .or_else(|| item.span().map(|span| span.start))?;
            let at = line_end(text, last_end);
            let after = &text[at..];
            let line = format!("{key} = {}", quoted(next));
            if after.starts_with("\r\n") || after.starts_with('\n') {
                let eol_len = if after.starts_with("\r\n") { 2 } else { 1 };
                let pos = at + eol_len;
                Some(splice(text, pos..pos, &format!("{line}{eol}")))
            } else {
                Some(splice(text, at..at, &format!("{eol}{line}{eol}")))
            }
        }
        (Some((k, existing)), None) => {
            if table.len() == 1 {
                if inline {
                    let span = item.span()?;
                    let key_line = line_start(text, span.start);
                    return Some(splice(
                        text,
                        remove_line_range(text, key_line, span.end),
                        "",
                    ));
                }
                return remove_whole_table(text, item);
            }
            let k_span = k.span()?;
            let v_span = existing.span()?;
            let range = if inline {
                remove_inline_pair_range(text, k_span, v_span)
            } else {
                remove_line_range(text, k_span.start, v_span.end)
            };
            Some(splice(text, range, ""))
        }
        (None, None) => None,
    }
}

/// Finds the existing key inside `[device]` matching `device`, in the exact
/// precedence order of [`crate::home::resolve`] (`Choices::for_device`):
/// exact id, then exact name, then lexicographically first case-insensitive
/// name match.
fn matching_device_key(devices: &dyn TableLike, device: &DeviceFacts) -> Option<String> {
    if !device.id.is_empty() && devices.contains_key(&device.id) {
        return Some(device.id.clone());
    }
    if !device.name.is_empty() && devices.contains_key(&device.name) {
        return Some(device.name.clone());
    }
    if !device.name.is_empty() {
        let lower = device.name.to_lowercase();
        let mut matches: Vec<&str> = devices
            .iter()
            .filter_map(|(k, _)| (k.to_lowercase() == lower).then_some(k))
            .collect();
        matches.sort_unstable();
        if let Some(first) = matches.first() {
            return Some((*first).to_owned());
        }
    }
    None
}

/// The key used when creating a brand-new `[device.<key>]` table: the device's
/// id, falling back to its name when the id is unavailable.
fn new_device_key(device: &DeviceFacts) -> Result<&str, HomeEditError> {
    if !device.id.is_empty() {
        Ok(&device.id)
    } else if !device.name.is_empty() {
        Ok(&device.name)
    } else {
        Err(HomeEditError::NoDeviceIdentity)
    }
}

fn edit_device_key(
    text: &str,
    doc: &Document<&str>,
    device: &DeviceFacts,
    key: &str,
    value: Option<&str>,
) -> Result<Option<String>, HomeEditError> {
    let devices_item = doc.get("device");
    let devices_table = devices_item.and_then(Item::as_table_like);
    let matched = devices_table.and_then(|devices| matching_device_key(devices, device));

    match (matched, value) {
        (Some(target_key), value) => {
            let entry = devices_table.and_then(|devices| devices.get(&target_key));
            let header = format!("device.{}", format_key(&target_key));
            // If `[device]` is an inline table (`device = { alpha = { use = "nightly" } }`)
            // and removing the last key of our device table empties `[device]` too,
            // remove the whole `device = ...` line.
            if value.is_none()
                && matches!(devices_item, Some(Item::Value(EditValue::InlineTable(_))))
                && devices_table.is_some_and(|d| d.len() == 1)
                && entry
                    .and_then(Item::as_table_like)
                    .is_some_and(|e| e.len() == 1 && e.contains_key(key))
            {
                if let Some(span) = devices_item.and_then(Item::span) {
                    let line = line_start(text, span.start);
                    return Ok(Some(splice(
                        text,
                        remove_line_range(text, line, span.end),
                        "",
                    )));
                }
            }
            let Some(mut after) = edit_subtable_key(text, entry, &header, key, value) else {
                return Ok(None);
            };
            // If an explicit empty `[device]` header remains after removing our
            // last device subtable, remove that empty `[device]` header too.
            if value.is_none() {
                if let Ok(reparsed) = Document::parse(after.as_str()) {
                    if let Some(rem) = reparsed.get("device") {
                        let empty = rem.as_table_like().is_some_and(TableLike::is_empty);
                        let explicit = rem.as_table().is_some_and(|t| !t.is_implicit());
                        if empty && explicit {
                            if let Some(cleaned) = remove_whole_table(&after, rem) {
                                after = cleaned;
                            }
                        }
                    }
                }
            }
            Ok(Some(after))
        }
        (None, Some(next)) => {
            let target_key = new_device_key(device)?;
            let header = format!("device.{}", format_key(target_key));
            Ok(Some(append_table(text, &header, key, next)))
        }
        (None, None) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::{parse_channels, parse_features, LayerKind};

    fn laptop() -> DeviceFacts {
        DeviceFacts {
            id: "01LAPTOP".to_owned(),
            name: "alpha-laptop".to_owned(),
            class: "desktop".to_owned(),
        }
    }

    #[test]
    fn creates_channels_document_when_missing() {
        let out = edit_channels(None, &laptop(), HomeScope::All, Some(Channel::Nightly))
            .expect("edits")
            .expect("changed");
        assert_eq!(out, "version = 1\nuse = \"nightly\"\n");
        let parsed = parse_channels(&out, LayerKind::Person).expect("parses");
        assert_eq!(parsed.own_all(), Some(Channel::Nightly));
    }

    #[test]
    fn revert_on_missing_document_is_noop() {
        assert_eq!(
            edit_channels(None, &laptop(), HomeScope::All, None).expect("ok"),
            None
        );
        assert_eq!(
            edit_channels(None, &laptop(), HomeScope::Device, None).expect("ok"),
            None
        );
        assert_eq!(
            edit_features(None, &laptop(), HomeScope::All, Feature::Notes, None).expect("ok"),
            None
        );
    }

    #[test]
    fn channels_preserves_comments_crlf_and_other_tables() {
        let before = "# My channels\r\nversion = 1\r\nuse = \"latest\" # keep comment\r\n\r\n# Mobile class\r\n[class.mobile]\r\nuse = \"latest\"\r\n\r\n[device.other]\r\nuse = \"nightly\"\r\n";
        let after = edit_channels(
            Some(before),
            &laptop(),
            HomeScope::All,
            Some(Channel::Nightly),
        )
        .expect("edits")
        .expect("changed");
        let expected = "# My channels\r\nversion = 1\r\nuse = \"nightly\" # keep comment\r\n\r\n# Mobile class\r\n[class.mobile]\r\nuse = \"latest\"\r\n\r\n[device.other]\r\nuse = \"nightly\"\r\n";
        assert_eq!(after, expected);
    }

    #[test]
    fn features_preserves_comments_and_untouched_keys_and_roundtrips_device_table() {
        let before = "# Personal feature choices\nversion = 1\n\n[features]\n# Keep notes off everywhere\nnotes = \"off\" # inline\ngraph = \"nightly\"\n\n[device.other]\nnotes = \"latest\"\n";
        let set_device = edit_features(
            Some(before),
            &laptop(),
            HomeScope::Device,
            Feature::Notes,
            Some(Stage::Latest),
        )
        .expect("edits")
        .expect("changed");
        assert!(
            set_device.contains("[device.01LAPTOP]\nnotes = \"latest\"\n"),
            "{set_device}"
        );
        assert!(set_device.contains("# Keep notes off everywhere\nnotes = \"off\" # inline\n"));
        assert!(set_device.contains("[device.other]\nnotes = \"latest\"\n"));
        let parsed = parse_features(&set_device, LayerKind::Person).expect("parses");
        assert_eq!(parsed.own_all(Feature::Notes), Some(Stage::Off));
        assert_eq!(
            parsed.own_device(&laptop(), Feature::Notes),
            Some(Stage::Latest)
        );

        // Taking the device choice back removes the key and the empty table, restoring exact bytes!
        let reverted = edit_features(
            Some(&set_device),
            &laptop(),
            HomeScope::Device,
            Feature::Notes,
            None,
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(reverted, before);
    }

    #[test]
    fn matches_existing_device_table_by_id_then_exact_name_then_case_insensitive() {
        // Case-insensitive name match: never creates a second table for the same device!
        let before = "version = 1\n\n[device.ALPHA-LAPTOP]\nuse = \"latest\"\n";
        let after = edit_channels(
            Some(before),
            &laptop(),
            HomeScope::Device,
            Some(Channel::Nightly),
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(
            after,
            "version = 1\n\n[device.ALPHA-LAPTOP]\nuse = \"nightly\"\n"
        );
        assert!(!after.contains("01LAPTOP"));

        // Exact name beats case-insensitive when both exist.
        let both = "version = 1\n\n[device.ALPHA-LAPTOP]\nuse = \"latest\"\n\n[device.alpha-laptop]\nuse = \"latest\"\n";
        let after = edit_channels(
            Some(both),
            &laptop(),
            HomeScope::Device,
            Some(Channel::Nightly),
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(
            after,
            "version = 1\n\n[device.ALPHA-LAPTOP]\nuse = \"latest\"\n\n[device.alpha-laptop]\nuse = \"nightly\"\n"
        );

        // Device id beats exact name when both exist.
        let with_id = "version = 1\n\n[device.alpha-laptop]\nuse = \"latest\"\n\n[device.01LAPTOP]\nuse = \"latest\"\n";
        let after = edit_channels(
            Some(with_id),
            &laptop(),
            HomeScope::Device,
            Some(Channel::Nightly),
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(
            after,
            "version = 1\n\n[device.alpha-laptop]\nuse = \"latest\"\n\n[device.01LAPTOP]\nuse = \"nightly\"\n"
        );
    }

    #[test]
    fn taking_back_keeps_device_table_when_another_key_remains() {
        let before = "version = 1\n\n[device.01LAPTOP]\nnotes = \"off\"\ngraph = \"nightly\"\n";
        let after = edit_features(
            Some(before),
            &laptop(),
            HomeScope::Device,
            Feature::Notes,
            None,
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(
            after,
            "version = 1\n\n[device.01LAPTOP]\ngraph = \"nightly\"\n"
        );

        // Taking back the last key removes the table too.
        let gone = edit_features(
            Some(&after),
            &laptop(),
            HomeScope::Device,
            Feature::Graph,
            None,
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(gone, "version = 1\n");
    }

    #[test]
    fn refuses_broken_document_and_uneditable_settings() {
        let err = edit_features(
            Some("version = 1\n[features]\nnotes = \n"),
            &laptop(),
            HomeScope::All,
            Feature::Notes,
            Some(Stage::Off),
        )
        .expect_err("broken TOML");
        assert!(matches!(
            err,
            HomeEditError::Fault(HomeFault::Toml(Some(3)))
        ));

        let err = edit_channels(
            Some("version = 2\nuse = \"latest\"\n"),
            &laptop(),
            HomeScope::All,
            Some(Channel::Nightly),
        )
        .expect_err("wrong version");
        assert!(matches!(err, HomeEditError::Fault(HomeFault::Version)));

        let err = edit_features(
            None,
            &laptop(),
            HomeScope::All,
            Feature::Settings,
            Some(Stage::Off),
        )
        .expect_err("settings uneditable");
        assert_eq!(err, HomeEditError::Uneditable(Feature::Settings));
    }

    #[test]
    fn setting_same_value_is_noop() {
        let doc = "version = 1\n\n[features]\nnotes = \"off\"\n";
        assert_eq!(
            edit_features(
                Some(doc),
                &laptop(),
                HomeScope::All,
                Feature::Notes,
                Some(Stage::Off),
            )
            .expect("ok"),
            None
        );
    }

    #[test]
    fn removes_empty_features_table_on_revert() {
        let doc = "version = 1\n";
        let added = edit_features(
            Some(doc),
            &laptop(),
            HomeScope::All,
            Feature::Notes,
            Some(Stage::Off),
        )
        .expect("edits")
        .expect("changed");
        assert!(added.contains("[features]\nnotes = \"off\"\n"), "{added}");
        let reverted = edit_features(
            Some(&added),
            &laptop(),
            HomeScope::All,
            Feature::Notes,
            None,
        )
        .expect("edits")
        .expect("changed");
        assert_eq!(reverted, doc);
    }

    #[test]
    fn handles_missing_trailing_newline_and_inline_table() {
        let no_newline = "version = 1\nuse = \"latest\"";
        let added = edit_channels(
            Some(no_newline),
            &laptop(),
            HomeScope::Device,
            Some(Channel::Nightly),
        )
        .expect("edits")
        .expect("changed");
        let parsed = parse_channels(&added, LayerKind::Person).expect("parses");
        assert_eq!(parsed.own_all(), Some(Channel::Latest));
        assert_eq!(parsed.own_device(&laptop()), Some(Channel::Nightly));

        let inline = "version = 1\nfeatures = { notes = \"off\", graph = \"nightly\" }\n";
        let changed = edit_features(
            Some(inline),
            &laptop(),
            HomeScope::All,
            Feature::Notes,
            Some(Stage::Latest),
        )
        .expect("edits")
        .expect("changed");
        let parsed = parse_features(&changed, LayerKind::Person).expect("parses");
        assert_eq!(parsed.own_all(Feature::Notes), Some(Stage::Latest));
        assert_eq!(parsed.own_all(Feature::Graph), Some(Stage::Nightly));
    }

    #[test]
    fn quotes_device_name_with_spaces_when_id_missing() {
        let dev = DeviceFacts {
            id: String::new(),
            name: "Alpha Laptop".to_owned(),
            class: "desktop".to_owned(),
        };
        let added = edit_channels(None, &dev, HomeScope::Device, Some(Channel::Nightly))
            .expect("edits")
            .expect("changed");
        assert!(
            added.contains("[device.\"Alpha Laptop\"]\nuse = \"nightly\"\n"),
            "{added}"
        );
        let parsed = parse_channels(&added, LayerKind::Person).expect("parses");
        assert_eq!(parsed.own_device(&dev), Some(Channel::Nightly));
    }
}
