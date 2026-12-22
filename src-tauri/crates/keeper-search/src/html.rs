//! A page as text: its words without its markup, headings kept as Markdown
//! writes them so [`crate::cut`] finds them. A reader for a search index,
//! not a parser of HTML: what is broken is read as far as it can be.

use unicode_normalization::UnicodeNormalization;

/// The elements nothing is read from.
const SILENT: [&str; 6] = ["script", "style", "svg", "template", "noscript", "iframe"];

/// The elements a new line begins at.
const LINES: [&str; 6] = ["br", "li", "tr", "dt", "dd", "option"];

/// The elements a new paragraph begins at, and ends with.
const BLOCKS: [&str; 22] = [
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "ul",
    "ol",
    "dl",
    "table",
    "blockquote",
    "pre",
    "figure",
    "figcaption",
    "form",
    "hr",
    "title",
    "body",
    "details",
];

pub fn text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        words(&rest[..open], &mut out);
        rest = &rest[open..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        }
        let closing = rest.starts_with("</");
        let name_at = if closing { 2 } else { 1 };
        let name: String = rest[name_at..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if name.is_empty() && !rest[name_at..].starts_with(['!', '?']) {
            // `a < b`: a sign, not a tag.
            out.push('<');
            rest = &rest[1..];
            continue;
        }
        rest = &rest[tag_end(rest)..];
        if SILENT.contains(&name.as_str()) && !closing {
            rest = after_element(rest, &name);
        } else if let Some(level) = heading(&name) {
            break_line(&mut out, 2);
            if !closing {
                out.extend(std::iter::repeat_n('#', level));
                out.push(' ');
            }
        } else if BLOCKS.contains(&name.as_str()) {
            break_line(&mut out, 2);
        } else if LINES.contains(&name.as_str()) {
            break_line(&mut out, 1);
        } else if matches!(name.as_str(), "td" | "th") {
            space(&mut out);
        }
    }
    words(rest, &mut out);
    out
}

fn heading(name: &str) -> Option<usize> {
    match name.as_bytes() {
        [b'h', level @ b'1'..=b'6'] => Some(usize::from(level - b'0')),
        _ => None,
    }
}

/// The bytes of the tag `text` begins with, a `>` inside quotes passed over.
fn tag_end(text: &str) -> usize {
    let mut quote = None;
    for (at, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return at + 1,
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), byte) if open == byte => quote = None,
            _ => {}
        }
    }
    text.len()
}

/// What follows the end of the element `name`, whose text `rest` begins with.
fn after_element<'a>(rest: &'a str, name: &str) -> &'a str {
    let mut from = 0;
    while let Some(at) = rest[from..].find("</") {
        let tag = from + at;
        let named = rest.as_bytes().get(tag + 2..tag + 2 + name.len());
        if named.is_some_and(|found| found.eq_ignore_ascii_case(name.as_bytes())) {
            return &rest[tag + tag_end(&rest[tag..])..];
        }
        from = tag + 2;
    }
    ""
}

fn break_line(out: &mut String, lines: usize) {
    out.truncate(out.trim_end_matches(' ').len());
    if out.is_empty() {
        return;
    }
    let have = out.bytes().rev().take_while(|b| *b == b'\n').count();
    out.extend(std::iter::repeat_n('\n', lines.saturating_sub(have)));
}

fn space(out: &mut String) {
    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
}

/// Appends `text`, its entities read and its white space one space.
fn words(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            space(out);
        } else if let Some((read, length)) = (c == '&').then(|| entity(rest)).flatten() {
            if read.is_whitespace() {
                space(out);
            } else {
                out.push(read);
            }
            rest = &rest[length..];
            continue;
        } else {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
}

/// The character the entity `text` begins with stands for, and its length.
fn entity(text: &str) -> Option<(char, usize)> {
    let end = text.bytes().take(12).position(|b| b == b';')?;
    let name = text.get(1..end)?;
    let read = if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        };
        char::from_u32(code.ok()?)?
    } else {
        named(name)?
    };
    Some((read, end + 1))
}

fn named(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" | "ldquo" | "rdquo" | "bdquo" => '"',
        "apos" | "lsquo" | "rsquo" => '\'',
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "ndash" | "mdash" => '–',
        "hellip" => '…',
        "euro" => '€',
        "szlig" => 'ß',
        "aelig" => 'æ',
        "AElig" => 'Æ',
        "oslash" => 'ø',
        "Oslash" => 'Ø',
        "lstrok" => 'ł',
        "Lstrok" => 'Ł',
        // `oacute`, `Zdot`: a letter and what stands on it.
        _ => {
            let mut letters = name.chars();
            let letter = letters.next().filter(char::is_ascii_alphabetic)?;
            let mark = match letters.as_str() {
                "acute" => '\u{301}',
                "grave" => '\u{300}',
                "circ" => '\u{302}',
                "tilde" => '\u{303}',
                "uml" => '\u{308}',
                "ring" => '\u{30a}',
                "cedil" => '\u{327}',
                "caron" => '\u{30c}',
                "ogon" => '\u{328}',
                "dot" => '\u{307}',
                _ => return None,
            };
            [letter, mark].into_iter().nfc().next()?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read_as_its_words() {
        let page = "<!doctype html><html><head><title>Umowa &amp; aneks</title>\
            <style>p { color: red }</style><script>if (a < b) { hidden() }</SCRIPT></head>\
            <body><h2 class='a > b'>Kaucja</h2><p>Zwrot   kaucji\n nast&#281;puje w\
            &nbsp;ci&aogon;gu <b>30</b> dni.</p><!-- nic --><ul><li>raz<li>dwa</ul>\
            <table><tr><td>K&oacute;d<td>1 &lt; 2</table></body>";
        assert_eq!(
            text(page).trim(),
            "Umowa & aneks\n\n## Kaucja\n\nZwrot kaucji następuje w ciągu 30 dni.\n\nraz\ndwa\
             \n\nKód 1 < 2"
        );
    }

    #[test]
    fn what_is_broken_is_read_as_far_as_it_can_be() {
        assert_eq!(text("a < b & c &unknown; <b"), "a < b & c &unknown; ");
        assert_eq!(text("<script>never closed"), "");
        assert_eq!(text("<!-- never closed"), "");
        assert_eq!(text("Łódź</scr"), "Łódź");
        assert_eq!(text("&#x110000; &#0"), "&#x110000; &#0");
        assert_eq!(text(""), "");
    }
}
