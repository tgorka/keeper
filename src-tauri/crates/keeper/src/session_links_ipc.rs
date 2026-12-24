//! A session's `rooms` and `people` in its README (D-53): one entry of one key
//! added or taken out of the text, every other byte as it was. The page reads
//! and saves the file; nothing here touches a drive.
//!
//! keeper-core's [`Frontmatter`] says where the key stands and what its entries
//! are; what is written there is changed in place, so the other entries keep
//! their quotes, their order and their comments. That reader knows the common
//! part of YAML, and the graph's knows more: a list this cannot change that way
//! (over several lines in brackets, a map, the key twice, letters written as
//! escapes) is left alone, and a new key goes in last, where every value above it
//! has ended.

use keeper_core::notes::frontmatter::Frontmatter;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_matrix::account::addresses;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A list in a session's README.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SessionLinkKey {
    /// Matrix URIs of rooms.
    Rooms,
    /// Paths of people's notes from the drive's root.
    People,
}

impl SessionLinkKey {
    fn name(self) -> &'static str {
        match self {
            Self::Rooms => "rooms",
            Self::People => "people",
        }
    }
}

/// Why a README stays as it is, as a person reads it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum NotEdited {
    #[error("This is no room's address, so keeper does not write it into a README.")]
    NoRoom,
    #[error(
        "This is no path inside the session's drive, so keeper does not write it into a README."
    )]
    NoPath,
    #[error("This note's path has a backslash or a sign that is not seen in it, so keeper does not write it into a README. Give the note another name first.")]
    Sign,
    #[error("keeper cannot change `{0}` in this README the way it is written there. Open the file and change it by hand.")]
    Shape(&'static str),
}

/// Add `value` to list `key` of the README `text`, or take it out when `remove`:
/// answers the whole new text, the same as `text` when nothing had to change.
#[tauri::command]
pub fn session_links_edit(
    text: String,
    key: SessionLinkKey,
    value: String,
    remove: bool,
) -> Result<String, IpcError> {
    edited(&text, key, &value, remove).map_err(|error| IpcError {
        code: IpcErrorCode::NotesInvalid,
        message: error.to_string(),
        account_id: None,
        retriable: false,
    })
}

fn edited(text: &str, key: SessionLinkKey, value: &str, remove: bool) -> Result<String, NotEdited> {
    let name = key.name();
    let shape = || NotEdited::Shape(name);
    if !remove {
        may_stand(key, value)?;
    }
    let (block, _) = Frontmatter::parse(text);
    if !keys_stand_apart(&block) {
        return Err(shape());
    }
    // `? rooms` or `!!tag rooms:`, which the reader skips: the key, or the key once more.
    let skipped = block.unclaimed_lines();
    if (skipped.iter()).any(|line| !line.starts_with([' ', '\t']) && line.contains(name)) {
        return Err(shape());
    }
    let held = match block.count(name) {
        0 => Vec::new(),
        1 => block.as_list(name).ok_or_else(shape)?,
        _ => return Err(shape()),
    };
    // The reader leaves `\u017b` as it stands: what the entry says is not known.
    if held.iter().any(|item| item.contains('\\')) || goes_on(text, &block, name) {
        return Err(shape());
    }
    if held.iter().any(|item| item == value) != remove {
        return Ok(text.to_owned());
    }
    let entry = serde_json::Value::from(value).to_string();
    let out = if block.count(name) == 1 {
        let lines = relined(&block, name, &held, value, &entry, remove).ok_or_else(shape)?;
        Frontmatter::replace_lines_in(text, name, &lines, &[])
    } else if block.has_block() {
        let line = format!("{name}: [{entry}]{}", line_end(block.raw_block()));
        Frontmatter::replace_lines_in(text, name, &line, &[])
    } else {
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        let (mark, end) = (&text[..text.len() - body.len()], line_end(text));
        format!("{mark}---{end}{name}: [{entry}]{end}---{end}{body}")
    };
    // What is read back is the list with this one entry more or less, or
    // nothing is said to be changed.
    let mut meant = held;
    if remove {
        meant.retain(|item| item != value);
    } else {
        meant.push(value.to_owned());
    }
    if Frontmatter::parse(&out).0.as_list(name) == Some(meant) {
        Ok(out)
    } else {
        Err(shape())
    }
}

/// Whether each key of the block begins a line of its own, so a line can be added:
/// the first line that says something is a key's. It is not where the whole block is
/// indented, a list or a text. Of a map in braces, a list in brackets and a text in
/// quotes the reader may take the beginning for a key: one that begins with that sign.
fn keys_stand_apart(block: &Frontmatter) -> bool {
    let first = (block.inner_text().lines())
        .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'));
    let key = block.keys().next();
    first.is_none()
        || block.unclaimed_lines().first().copied() != first
            && key.is_some_and(|key| !key.starts_with(['{', '[', '"', '\'']))
}

/// Whether the value of `name` goes on below the lines the reader took for it: the
/// next line that says something is indented.
fn goes_on(text: &str, block: &Frontmatter, name: &str) -> bool {
    let lines = block.lines_of(name);
    if lines.is_empty() {
        return false;
    }
    // Where those lines stand: the one place another text for them differs from.
    let other = Frontmatter::replace_lines_in(text, name, "\0\n", &[]);
    let at = (text.bytes().zip(other.bytes())).position(|(one, other)| one != other);
    at.and_then(|at| text.get(at + lines.len()..))
        .into_iter()
        .flat_map(str::lines)
        .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .is_some_and(|line| line.starts_with([' ', '\t']))
}

/// Whether keeper itself would follow `value`, and could take it out again: it writes
/// nothing else. A room's address has neither blanks nor a backslash in it; a path may,
/// and an entry with a backslash is one [`edited`] does not change.
fn may_stand(key: SessionLinkKey, value: &str) -> Result<(), NotEdited> {
    match key {
        SessionLinkKey::Rooms if addresses::is_as_written(value) => Ok(()),
        SessionLinkKey::Rooms => Err(NotEdited::NoRoom),
        SessionLinkKey::People => match keeper_paths::plain_segments(value) {
            Ok(_) if value.contains(|sign: char| sign == '\\' || sign.is_control()) => {
                Err(NotEdited::Sign)
            }
            Ok(names) if !names.is_empty() && !value.trim().is_empty() => Ok(()),
            _ => Err(NotEdited::NoPath),
        },
    }
}

/// How the lines of `text` end.
fn line_end(text: &str) -> &'static str {
    match text.find('\n') {
        Some(at) if text[..at].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// The lines of the one entry `name` holds, with `value` (written `entry`) in or
/// out of its `items`. `None` for a list written in a way that is not changed.
fn relined(
    block: &Frontmatter,
    name: &str,
    items: &[String],
    value: &str,
    entry: &str,
    remove: bool,
) -> Option<String> {
    let lines = block.lines_of(name);
    let raw = block.raw_value(name)?;
    if raw.contains('\n') {
        let head = lines.strip_suffix(raw)?;
        return block_list(raw, items, value, entry, remove).map(|list| format!("{head}{list}"));
    }
    let colon = lines.find(':')? + 1;
    let at = colon + lines[colon..].find(raw)?;
    let (head, tail) = (&lines[..at], &lines[at + raw.len()..]);
    let list = match raw.trim() {
        // The value's one space is part of `raw`; a comment keeps one of its own.
        "" if tail.starts_with('#') => format!(" [{entry}] "),
        "" => format!(" [{entry}]"),
        list if list.starts_with('[') => flow_list(list, items, value, entry, remove)?,
        open if open.starts_with(['"', '\'']) && !is_closed(open) => return None,
        _ => match items {
            [] => format!("[{entry}]"),
            [_] if remove => "[]".to_owned(),
            [one] => format!("[{}, {entry}]", serde_json::Value::from(one.as_str())),
            _ => return None,
        },
    };
    Some(format!("{head}{list}{tail}"))
}

/// Whether a text in quotes ends with the quote it begins with.
fn is_closed(text: &str) -> bool {
    text.len() > 1 && text.chars().next() == text.chars().next_back()
}

/// A list of `- item` lines: one line more, indented as the last, or without
/// the lines that hold `value`.
fn block_list(
    raw: &str,
    items: &[String],
    value: &str,
    entry: &str,
    remove: bool,
) -> Option<String> {
    let is_item = |line: &&str| {
        let line = line.trim_start();
        line.starts_with("- ") || line.trim_end() == "-"
    };
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let written: Vec<&str> = lines.iter().copied().filter(|line| is_item(line)).collect();
    if written.len() != items.len() {
        return None;
    }
    if remove {
        let mut items = items.iter();
        let stays = |line: &&&str| !is_item(line) || items.next().is_some_and(|item| item != value);
        return Some(lines.iter().filter(stays).copied().collect());
    }
    let last = written.last()?;
    let indent = &last[..last.len() - last.trim_start().len()];
    Some(format!("{raw}{indent}- {entry}{}", line_end(last)))
}

/// A list in brackets on one line: `entry` after its last item, or without the
/// items that are `value`, each with the comma that parted it.
fn flow_list(
    list: &str,
    items: &[String],
    value: &str,
    entry: &str,
    remove: bool,
) -> Option<String> {
    let mut inner = list.strip_prefix('[')?.strip_suffix(']')?.to_owned();
    let mut items = items.to_vec();
    if spans(&inner).len() != items.len() {
        return None;
    }
    if !remove {
        let (at, comma) = spans(&inner)
            .last()
            .map_or((0, ""), |span| (span.end, ", "));
        inner.insert_str(at, &format!("{comma}{entry}"));
        return Some(format!("[{inner}]"));
    }
    while let Some(at) = items.iter().position(|item| item == value) {
        let written = spans(&inner);
        let cut = match (written.get(at + 1), at.checked_sub(1)) {
            (Some(next), _) => written[at].start..next.start,
            (None, Some(last)) => written[last].end..written[at].end,
            (None, None) => 0..inner.len(),
        };
        inner.replace_range(cut, "");
        items.remove(at);
    }
    Some(format!("[{inner}]"))
}

/// Where each item of a list's inside stands, the blanks around it apart, by the
/// rules [`Frontmatter`] splits it with. One whose quote does not end is none.
fn spans(inner: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut quote, mut escaped) = (0, None, false);
    let mut item = |start: usize, end: usize| {
        let written = &inner[start..end];
        if !written.trim().is_empty() {
            let lead = written.len() - written.trim_start().len();
            out.push(start + lead..start + written.trim_end().len());
        }
    };
    for (at, sign) in inner.char_indices() {
        match (quote, sign) {
            _ if escaped => escaped = false,
            (Some('"'), '\\') => escaped = true,
            (Some(open), _) if open == sign => quote = None,
            (None, '"' | '\'') => quote = Some(sign),
            (None, ',') => {
                item(start, at);
                start = at + 1;
            }
            _ => {}
        }
    }
    if quote.is_none() {
        item(start, inner.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: &str = "matrix:roomid/new:h";
    const A: &str = "matrix:roomid/a:h";
    const B: &str = "matrix:roomid/b:h";

    fn list(text: &str, key: &str) -> Option<Vec<String>> {
        Frontmatter::parse(text).0.as_list(key)
    }

    /// `(before, after)` of `NEW` added to `rooms`: exactly this, and once more
    /// changes nothing.
    #[test]
    fn a_room_goes_in_and_no_other_byte_moves() {
        for (before, after) in [
            // No frontmatter, with either line ending, with a byte order mark.
            ("# Plan\n", "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n# Plan\n"),
            (
                "# Plan\r\n\r\ntext\r\n",
                "---\r\nrooms: [\"matrix:roomid/new:h\"]\r\n---\r\n# Plan\r\n\r\ntext\r\n",
            ),
            (
                "\u{feff}# Plan\n",
                "\u{feff}---\nrooms: [\"matrix:roomid/new:h\"]\n---\n# Plan\n",
            ),
            ("", "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n"),
            // A first line that opens no block is the body's.
            (
                "---\nno block\n",
                "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n---\nno block\n",
            ),
            (
                "---\ntags: [about]\nt3_projects: [\"env/p\"]\nmood: calm # mine\n---\n# x\n",
                "---\ntags: [about]\nt3_projects: [\"env/p\"]\nmood: calm # mine\nrooms: [\"matrix:roomid/new:h\"]\n---\n# x\n",
            ),
            // Below values that go on over several lines, one of them with the key's name in it.
            (
                "---\nt3_projects: [\n  \"env/p\"\n]\ntitle: a text about\n  rooms: and people\n---\n",
                "---\nt3_projects: [\n  \"env/p\"\n]\ntitle: a text about\n  rooms: and people\nrooms: [\"matrix:roomid/new:h\"]\n---\n",
            ),
            // An unknown key, a comment, an odd line, CRLF.
            (
                "---\r\n# mine\r\nodd: |\r\n  two\r\n  lines\r\n---\r\nrooms: [no]\r\n",
                "---\r\n# mine\r\nodd: |\r\n  two\r\n  lines\r\nrooms: [\"matrix:roomid/new:h\"]\r\n---\r\nrooms: [no]\r\n",
            ),
            // The key with nothing in it.
            ("---\nrooms:\n---\n", "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n"),
            (
                "---\nrooms:  # none yet\nx: 1\n---\n",
                "---\nrooms: [\"matrix:roomid/new:h\"] # none yet\nx: 1\n---\n",
            ),
            (
                "---\nrooms: # none yet\n---\n",
                "---\nrooms: [\"matrix:roomid/new:h\"] # none yet\n---\n",
            ),
            ("---\nrooms: []\n---\n", "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n"),
            ("---\nrooms: [ ]\n---\n", "---\nrooms: [\"matrix:roomid/new:h\" ]\n---\n"),
            ("---\nrooms: null\n---\n", "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n"),
            ("---\nrooms: \"\"\n---\n", "---\nrooms: [\"matrix:roomid/new:h\"]\n---\n"),
            // One room with no brackets.
            (
                "---\nrooms: matrix:roomid/a:h\n---\n",
                "---\nrooms: [\"matrix:roomid/a:h\", \"matrix:roomid/new:h\"]\n---\n",
            ),
            // Every entry as it was written, the comment too.
            (
                "---\nrooms: ['matrix:roomid/a:h',  \"a, b\", matrix:roomid/b:h ]  # ours\n---\n",
                "---\nrooms: ['matrix:roomid/a:h',  \"a, b\", matrix:roomid/b:h, \"matrix:roomid/new:h\" ]  # ours\n---\n",
            ),
            (
                "---\n\"rooms\": [\"a\\\"]\",]\r\n---\n",
                "---\n\"rooms\": [\"a\\\"]\", \"matrix:roomid/new:h\",]\r\n---\n",
            ),
            // A block list stays one, indented as it is.
            (
                "---\nrooms:   # ours\n    - 'matrix:roomid/a:h' # first\n    # a note\n    - matrix:roomid/b:h\n# after\nx: 1\n---\n",
                "---\nrooms:   # ours\n    - 'matrix:roomid/a:h' # first\n    # a note\n    - matrix:roomid/b:h\n    - \"matrix:roomid/new:h\"\n# after\nx: 1\n---\n",
            ),
            (
                "---\r\nrooms:\r\n- a\r\n---\r\n",
                "---\r\nrooms:\r\n- a\r\n- \"matrix:roomid/new:h\"\r\n---\r\n",
            ),
        ] {
            let out = edited(before, SessionLinkKey::Rooms, NEW, false);
            assert_eq!(out.as_deref(), Ok(after), "{before:?}");
            assert_eq!(
                edited(after, SessionLinkKey::Rooms, NEW, false).as_deref(),
                Ok(after),
                "twice is once: {before:?}"
            );
        }
    }

    /// `(before, after)` of `A` taken out of `rooms`.
    #[test]
    fn a_room_goes_out_alone() {
        for (before, after) in [
            // Not there: nothing changes, whatever the list is.
            ("# x\n", "# x\n"),
            ("---\nx: 1\n---\n", "---\nx: 1\n---\n"),
            ("---\nrooms: [b]\n---\n", "---\nrooms: [b]\n---\n"),
            // First, middle, last, alone, twice.
            (
                "---\nrooms: ['matrix:roomid/a:h',  b, \"c\"] # x\n---\n",
                "---\nrooms: [b, \"c\"] # x\n---\n",
            ),
            (
                "---\nrooms: [b, matrix:roomid/a:h, \"c\"]\n---\n",
                "---\nrooms: [b, \"c\"]\n---\n",
            ),
            (
                "---\nrooms: [ b, \"matrix:roomid/a:h\" ]\n---\n",
                "---\nrooms: [ b ]\n---\n",
            ),
            (
                "---\nrooms: [\"matrix:roomid/a:h\",]\n---\n",
                "---\nrooms: []\n---\n",
            ),
            (
                "---\nrooms: [matrix:roomid/a:h, b, matrix:roomid/a:h]\n---\n",
                "---\nrooms: [b]\n---\n",
            ),
            (
                "---\nrooms: matrix:roomid/a:h # one\n---\n# x\n",
                "---\nrooms: [] # one\n---\n# x\n",
            ),
            (
                "---\r\nrooms:\r\n  - b # why\r\n  # note\r\n  - \"matrix:roomid/a:h\" # gone\r\npeople: [x]\r\n---\r\n",
                "---\r\nrooms:\r\n  - b # why\r\n  # note\r\npeople: [x]\r\n---\r\n",
            ),
            (
                "---\nrooms:\n  - matrix:roomid/a:h\n---\nbody\n",
                "---\nrooms:\n---\nbody\n",
            ),
        ] {
            let out = edited(before, SessionLinkKey::Rooms, A, true);
            assert_eq!(out.as_deref(), Ok(after), "{before:?}");
        }
    }

    #[test]
    fn what_goes_in_and_out_again_leaves_the_list_as_it_was() {
        for readme in [
            "---\nrooms: ['matrix:roomid/a:h',b]  # x\npeople: []\n---\nbody",
            "---\r\nrooms:\r\n  - 'matrix:roomid/a:h'\r\n---\r\nbody",
        ] {
            let with = edited(readme, SessionLinkKey::Rooms, NEW, false).expect("added");
            assert_ne!(with, readme);
            assert_eq!(
                edited(&with, SessionLinkKey::Rooms, NEW, true).as_deref(),
                Ok(readme)
            );
        }
    }

    /// The other key is another list, and a path keeps every letter it has.
    #[test]
    fn people_are_paths_of_the_drive() {
        let readme = "---\nrooms: [\"matrix:roomid/a:h\"]\n---\n";
        for path in [
            "20-people/ana.md",
            "20-people/Żaneta \"Ż\" O'Hara, 2.md",
            "a#b: c.md",
        ] {
            let with = edited(readme, SessionLinkKey::People, path, false).expect(path);
            assert_eq!(list(&with, "people"), Some(vec![path.to_owned()]), "{with}");
            assert_eq!(list(&with, "rooms"), Some(vec![A.to_owned()]));
        }
        for path in [
            "",
            " ",
            "../other/ana.md",
            "/home/ana.md",
            "a//b.md",
            "keeper://d/x/node/n",
            ".",
        ] {
            assert_eq!(
                edited(readme, SessionLinkKey::People, path, false),
                Err(NotEdited::NoPath),
                "{path:?}"
            );
        }
        for path in [
            "20-people/a\\b.md",
            "20-people/a\nb.md",
            "20-people/a\u{7f}.md",
        ] {
            assert_eq!(
                edited(readme, SessionLinkKey::People, path, false),
                Err(NotEdited::Sign),
                "{path:?}"
            );
        }
        for room in [
            "",
            "matrix:roomid/",
            "matrix:roomid/ ",
            "matrix:roomid/a:h ",
            "matrix:roomid/a b:h",
            "matrix:roomid/a\\b:h",
            "matrix:roomid/a\u{1}:h",
            "matrix:roomid/a:h?via=one",
            "#general:h",
            "https://matrix.to/#/!a:h",
            "matrix:u/ana:h",
            "a",
        ] {
            assert_eq!(
                edited(readme, SessionLinkKey::Rooms, room, false),
                Err(NotEdited::NoRoom),
                "{room:?}"
            );
        }
        // What somebody else wrote there goes out, whatever it is.
        let wrong = "---\npeople: [../other/ana.md, 7]\n---\n";
        assert_eq!(
            edited(wrong, SessionLinkKey::People, "../other/ana.md", true).as_deref(),
            Ok("---\npeople: [7]\n---\n")
        );
        assert_eq!(
            edited(wrong, SessionLinkKey::People, "7", true).as_deref(),
            Ok("---\npeople: [../other/ana.md]\n---\n")
        );
    }

    /// Nothing is written over what is not understood.
    #[test]
    fn a_list_written_another_way_is_left_alone() {
        for readme in [
            "---\nrooms: [\n  \"matrix:roomid/a:h\",\n  \"matrix:roomid/b:h\"\n]\n---\n",
            "---\nrooms:\n  a: matrix:roomid/a:h\n---\n",
            "---\nrooms: {a: 1}\n---\n",
            "---\nrooms: |\n  matrix:roomid/a:h\n---\n",
            "---\nrooms:\n  - name: matrix:roomid/a:h\n    of: b\n---\n",
            "---\nrooms: [a]\nrooms: [matrix:roomid/a:h]\n---\n",
            "---\n? rooms\n: [matrix:roomid/a:h]\n---\n",
            "---\n!!str rooms: [matrix:roomid/a:h]\n---\n",
            "---\n!!str rooms: [matrix:roomid/a:h]\nrooms: [matrix:roomid/a:h]\n---\n",
            "---\nrooms: [matrix:roomid/a:h]\n? rooms\n: [b]\n---\n",
            // No map: a list, a list in brackets, a text, a text in quotes.
            "---\n- a\n- b\n---\n",
            "---\n# x\n- a: matrix:roomid/a:h\n---\n",
            "---\n-\n  a\n---\n",
            "---\n[a]\n---\n",
            "---\n[a: 1]\n---\n",
            "---\na text\n---\n",
            "---\n\"a: text\"\n---\n",
            "---\n|\n  a text\n---\n",
            // The whole block indented, or in braces.
            "---\n  rooms: [matrix:roomid/a:h]\n---\n",
            "---\n# x\n  t3_projects: [a]\n---\n",
            "---\n{t3_projects: [a]}\n---\n",
            // A value that goes on in the next line.
            "---\nrooms: matrix:roomid/a:h\n  more\n---\n",
            "---\nrooms: [matrix:roomid/a:h]\n\n  # x\n  more\nx: 1\n---\n",
            // Letters written as escapes: what they say, only the graph's reader knows.
            "---\nrooms: [\"matrix:roomid/\\u0061:h\"]\n---\n",
        ] {
            for (value, remove) in [(NEW, false), (A, true)] {
                let out = edited(readme, SessionLinkKey::Rooms, value, remove);
                assert_eq!(out, Err(NotEdited::Shape("rooms")), "{readme:?} {value}");
            }
        }
        // A quote that does not end in its line: what the list holds is not known.
        for open in [
            "---\nrooms: ['matrix:roomid/a:h, matrix:roomid/b:h]\n---\n",
            "---\nrooms: \"matrix:roomid/a:h\n# more\"\n---\n",
        ] {
            assert_eq!(
                edited(open, SessionLinkKey::Rooms, NEW, false),
                Err(NotEdited::Shape("rooms"))
            );
        }
        let refused = session_links_edit(
            "---\nrooms: {a: 1}\n---\n".to_owned(),
            SessionLinkKey::Rooms,
            B.to_owned(),
            false,
        )
        .expect_err("refused");
        assert_eq!(refused.code, IpcErrorCode::NotesInvalid);
        assert!(refused.message.contains("`rooms`"), "{}", refused.message);
    }
}
