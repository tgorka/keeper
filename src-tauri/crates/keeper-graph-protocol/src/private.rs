//! Whether a note is marked `private`: the one rule, for every producer.
//!
//! The mark is the tag `private`, or one below it (`private/client`): in the
//! note's properties, in its text, or on its node. A window that shows the mark
//! asks for [`Judged::Private`]; whoever hands a text on may do so for
//! [`Judged::Open`] alone. A text the rule cannot read far enough is
//! [`Judged::Unknown`], and unsure readings fall on the side of private: a mark
//! that is missed cannot be taken back, one too many is seen and removed.
//!
//! `syncular/private.vectors.json` pins the answers.

/// What a text says of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judged {
    /// It carries the mark.
    Private,
    /// It was read whole and carries none.
    Open,
    /// Its properties cannot be read as far as its tags go.
    Unknown,
}

/// Whether a tag, however it is written, is the mark or lies below it.
pub fn is_private(tag: &str) -> bool {
    crate::tag::normalise(tag).is_some_and(|tag| marks(&tag))
}

fn marks(tag: &str) -> bool {
    let mut parts = tag.trim_end_matches('/').splitn(2, '/');
    parts
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case("private"))
}

/// Judge a text: its properties, then the words below them.
pub fn judge(text: &str) -> Judged {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (properties, below) = split(text);
    let said = properties.map_or(Judged::Open, judge_properties);
    if said == Judged::Private || in_words(below) {
        Judged::Private
    } else {
        said
    }
}

/// The block of properties a text begins with, and what is below it. A block
/// that never ends is all of the text, and is read as words as well.
fn split(text: &str) -> (Option<Option<&str>>, &str) {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|line| line.trim_end() == "---") else {
        return (None, text);
    };
    let mut at = first.len();
    for line in lines {
        if matches!(line.trim_end(), "---" | "...") {
            return (Some(Some(&text[first.len()..at])), &text[at + line.len()..]);
        }
        at += line.len();
    }
    (Some(None), text)
}

/// The properties, read as lines: whatever stands under `tags` or `tag` is taken
/// apart into words. A form this does not know leaves the answer open to doubt.
fn judge_properties(block: Option<&str>) -> Judged {
    let Some(block) = block else {
        return Judged::Unknown;
    };
    let mut in_tags = false;
    let mut doubt = false;
    for line in block.lines() {
        let line = line.trim_end();
        if line.trim_start().is_empty() || (line.starts_with('#') && !in_tags) {
            continue;
        }
        let value = if line.starts_with([' ', '\t', '-']) || (in_tags && line.starts_with('#')) {
            line
        } else if let Some((key, value)) = key_of(line) {
            in_tags = matches!(key.as_str(), "tags" | "tag");
            doubt |= key == "<<";
            value
        } else {
            in_tags = false;
            doubt = true;
            continue;
        };
        if !in_tags {
            continue;
        }
        doubt |= value.contains(['\\', '&', '*', '!', '|', '>', '{', '}', '%', '@', '`']);
        let words =
            value.split(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '"' | '\''));
        if words.map(|word| word.trim_start_matches('#')).any(marks) {
            return Judged::Private;
        }
    }
    if doubt {
        Judged::Unknown
    } else {
        Judged::Open
    }
}

/// A line's key, bare and in small letters, and what follows it.
fn key_of(line: &str) -> Option<(String, &str)> {
    let (key, value) = line.split_once(':')?;
    if !(value.is_empty() || value.starts_with([' ', '\t']))
        || key.starts_with(['{', '[', '?', '!', '&', '*'])
    {
        return None;
    }
    let key = key.trim().trim_matches(['"', '\'']).trim();
    Some((key.to_lowercase(), value))
}

/// Whether the words of a text carry the mark: `#private` where a tag may
/// begin, outside of code.
fn in_words(text: &str) -> bool {
    let mut fence: Option<(char, usize)> = None;
    // A mark inside a block of code counts only if the block never closes.
    let mut hidden = false;
    for line in text.split_inclusive('\n') {
        let mark = fence_of(line);
        match (fence, mark) {
            (Some((of, long)), Some((kind, run, bare))) if kind == of && run >= long && bare => {
                fence = None;
                hidden = false;
            }
            (Some(_), _) => hidden |= in_line(line),
            (None, Some((kind, run, _))) => {
                fence = Some((kind, run));
            }
            (None, None) => {
                if in_line(line) {
                    return true;
                }
            }
        }
    }
    fence.is_some() && hidden
}

/// A line that opens or closes a block of code: its sign, how many, and whether
/// nothing else stands on it.
fn fence_of(line: &str) -> Option<(char, usize, bool)> {
    let body = line.trim_start_matches(' ');
    if line.len() - body.len() > 3 {
        return None;
    }
    let kind = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = body.chars().take_while(|c| *c == kind).count();
    let rest = &body[run..];
    if run < 3 || (kind == '`' && rest.contains('`')) {
        return None;
    }
    Some((kind, run, rest.trim().is_empty()))
}

fn in_line(line: &str) -> bool {
    let mut at = 0;
    while let Some(found) = line[at..].find(['#', '`']) {
        let here = at + found;
        if line[here..].starts_with('`') {
            let run = line[here..].chars().take_while(|c| *c == '`').count();
            let after = here + run;
            at = closing(&line[after..], run).map_or(after, |end| after + end);
            continue;
        }
        at = here + 1;
        if !may_begin(&line[..here]) {
            continue;
        }
        let word: String = line[at..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
            .collect();
        // The sign that ends slanted or bold words is no part of the tag.
        if marks(word.trim_end_matches('_')) {
            return true;
        }
    }
    false
}

/// Where a run of exactly `run` backticks ends in `text`.
fn closing(text: &str, run: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(found) = text[at..].find('`') {
        let here = at + found;
        let long = text[here..].chars().take_while(|c| *c == '`').count();
        if long == run {
            return Some(here + long);
        }
        at = here + long;
    }
    None
}

/// Whether a `#` after `before` begins a tag, and not a piece of an address, of
/// a word or of markup.
fn may_begin(before: &str) -> bool {
    let mut back = before.chars().rev();
    let Some(last) = back.next() else {
        return true;
    };
    match last {
        '/' | '&' | '#' | '\\' => false,
        // Alone a piece of an address, doubled a marked passage.
        '=' | '%' | '+' => back.next() == Some(last),
        // Inside a word a piece of it, otherwise slanted or bold words.
        '_' => !before
            .trim_end_matches('_')
            .ends_with(char::is_alphanumeric),
        '(' => back.next() != Some(']'),
        '"' | '\'' => back.next() != Some('='),
        _ => !last.is_alphanumeric(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../../../../syncular/private.vectors.json");

    #[test]
    fn every_vector_is_answered_as_written() {
        let vectors: serde_json::Value = serde_json::from_str(VECTORS).expect("vectors");
        let tags = vectors["tags"].as_array().expect("tags");
        for case in tags {
            let tag = case["tag"].as_str().expect("tag");
            assert_eq!(is_private(tag), case["private"], "{tag:?}");
        }
        let texts = vectors["texts"].as_array().expect("texts");
        assert!(tags.len() > 10 && texts.len() > 40);
        for case in texts {
            let said = match judge(case["text"].as_str().expect("text")) {
                Judged::Private => "private",
                Judged::Open => "open",
                Judged::Unknown => "unknown",
            };
            assert_eq!(said, case["judged"], "{}", case["name"]);
        }
    }
}
