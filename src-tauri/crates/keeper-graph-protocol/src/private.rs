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
    // The whole block may stand further in; its first line says how far.
    let mut margin: Option<&str> = None;
    let mut under: Option<Value> = None;
    // The key a line further in would belong to: where it stands, and what follows it there.
    let mut above: Option<(usize, &str)> = None;
    let mut doubt = false;
    for line in block.lines() {
        let line = line.trim_end();
        let bare = line.trim_start();
        if bare.is_empty() || is_comment(bare) || (bare.starts_with('#') && under.is_none()) {
            continue;
        }
        let margin = *margin.get_or_insert(&line[..line.len() - bare.len()]);
        let own = line.strip_prefix(margin).unwrap_or_else(|| {
            doubt = true;
            bare
        });
        // A list that is open goes on where it likes, until another key begins.
        let is_open = under.as_ref().is_some_and(Value::is_torn);
        let goes_on = own.starts_with([' ', '\t', '-', '#']) || (is_open && key_of(own).is_none());
        let said = if goes_on {
            own
        } else {
            doubt |= is_open;
            under = None;
            let Some((key, value)) = key_of(own) else {
                doubt = true;
                continue;
            };
            // Nobody spells `tags` with an escape, but a reader of YAML would take it for one.
            doubt |= key == "<<" || (own.starts_with('"') && key.contains('\\'));
            if is_tags(&key) {
                under = Some(Value::default());
            }
            value
        };
        let Some(value) = &mut under else {
            // Text in a block of its own is no key, whatever it looks like.
            let column = column_of(own);
            let over = above.filter(|(at, _)| column > *at).map(|(_, value)| value);
            if over.is_some_and(|value| value.starts_with(['|', '>'])) {
                continue;
            }
            if let Some((key, value)) = key_of(&own[column..]) {
                // Below a key that has a value already there can be none: nobody can tell whose
                // tags these are.
                doubt |= is_tags(&key) && over.is_some_and(|value| !value.is_empty());
                let value = value.trim_start();
                above = Some((column, if is_comment(value) { "" } else { value }));
            }
            continue;
        };
        above = None;
        let read = value.read(said);
        let words =
            read.split(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '"' | '\''));
        if words.map(bare_tag).any(marks) {
            return Judged::Private;
        }
        doubt |= value.odd;
    }
    if doubt || under.as_ref().is_some_and(Value::is_torn) {
        Judged::Unknown
    } else {
        Judged::Open
    }
}

fn is_tags(key: &str) -> bool {
    matches!(key, "tags" | "tag")
}

/// Where the key of a line stands, behind the signs of the lists it is in.
fn column_of(line: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = line[at..].trim_start_matches([' ', '\t']);
        at = line.len() - rest.len();
        match rest.strip_prefix('-') {
            Some(after) if after.starts_with([' ', '\t']) => at += 1,
            _ => return at,
        }
    }
}

/// A tag's word without the signs a person may begin it with.
fn bare_tag(word: &str) -> &str {
    word.trim_start_matches(['#', '/'])
}

/// Whether a line is a comment and no tag somebody wrote with its sign: `# so`.
fn is_comment(line: &str) -> bool {
    line.strip_prefix('#')
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// The value of `tags`, over as many lines as it has.
#[derive(Default)]
struct Value {
    /// The quote that is open.
    quote: Option<char>,
    /// How many lists are.
    lists: usize,
    /// It has a form this does not know: a reference, a block of text, a map, an escape.
    odd: bool,
}

impl Value {
    /// The next line of it, without a comment behind it.
    fn read<'a>(&mut self, line: &'a str) -> &'a str {
        // Where a word may begin: only there a sign means something.
        let mut begins = true;
        let mut chars = line.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let next = chars.peek().map(|(_, c)| *c);
            if let Some(quote) = self.quote {
                self.odd |= c == '\\' && quote == '"';
                if c == quote {
                    if quote == '\'' && next == Some('\'') {
                        chars.next();
                    } else {
                        self.quote = None;
                    }
                }
                continue;
            }
            match c {
                '#' if begins && is_comment(&line[at..]) => return &line[..at],
                '"' | '\'' if begins => self.quote = Some(c),
                '[' if begins => self.lists += 1,
                ']' if self.lists > 0 => self.lists -= 1,
                ']' | '{' | '}' => self.odd = true,
                '&' | '*' | '!' | '|' | '>' | '%' | '@' | '`' if begins => self.odd = true,
                _ => {}
            }
            begins = c.is_whitespace()
                || matches!(c, ',' | '[')
                || (begins && c == '-' && next.is_none_or(char::is_whitespace));
        }
        line
    }

    /// Whether it ended before it was whole.
    fn is_torn(&self) -> bool {
        self.quote.is_some() || self.lists > 0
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
        if marks(bare_tag(word.trim_end_matches('_'))) {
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
