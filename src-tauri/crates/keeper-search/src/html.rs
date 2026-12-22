//! A page as text: its words without its markup, headings kept as Markdown
//! writes them so [`crate::cut`] finds them. A reader for a search index,
//! not a parser of HTML: what is broken is read as far as it can be.

use unicode_normalization::UnicodeNormalization;

use crate::fold::silent;
use crate::store::Trouble;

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

/// How many tags are read between two looks at whether to go on.
const TAGS: usize = 1_024;

/// The text of `html`. Its time grows with the page alone, whatever is in it:
/// nothing is read again because it led to nothing ([`Tags`]).
pub fn text(html: &str, go_on: &dyn Fn() -> Result<(), Trouble>) -> Result<String, Trouble> {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    let mut tags = Tags::of(html);
    // An element that is never closed is not looked for again.
    let mut never_closed: Vec<String> = Vec::new();
    let mut count = 0_usize;
    // A line broken inside a heading does not end it.
    let mut in_heading = false;
    while let Some(open) = rest.find('<') {
        count += 1;
        if count.is_multiple_of(TAGS) {
            go_on()?;
        }
        words(&rest[..open], &mut out);
        rest = &rest[open..];
        if let Some(after) = rest.strip_prefix("<!--") {
            // `<!-->` is a whole comment too.
            let short = ["->", ">"].iter().find_map(|end| after.strip_prefix(end));
            let long = || after.split_once("-->").map(|(_, rest)| rest);
            rest = short.or_else(long).unwrap_or_default();
            continue;
        }
        let Some((name, closing)) = tag(rest) else {
            // `a < b`, `I <3 you`: a sign, not a tag.
            out.push('<');
            rest = &rest[1..];
            continue;
        };
        let Some(end) = tags.end(html.len() - rest.len()) else {
            // It never ends, so it was none.
            out.push('<');
            rest = &rest[1..];
            continue;
        };
        let empty = rest[..end].ends_with("/>");
        rest = &rest[end..];
        if SILENT.contains(&name.as_str()) {
            // `<script src="a.js"/>` holds nothing; what is said after it is
            // the page's.
            if closing || empty || never_closed.contains(&name) {
                continue;
            }
            match closed(rest, &name) {
                Some(at) => {
                    rest = &rest[at..];
                    let end = tags.end(html.len() - rest.len());
                    rest = &rest[end.unwrap_or(rest.len())..];
                }
                // As a browser reads it: never closed, it holds the rest.
                None if matches!(name.as_str(), "script" | "style") => rest = "",
                None => never_closed.push(name),
            }
        } else if let Some(level) = heading(&name) {
            break_line(&mut out, 2);
            in_heading = !closing;
            if !closing {
                out.extend(std::iter::repeat_n('#', level));
                out.push(' ');
            }
        } else if BLOCKS.contains(&name.as_str()) {
            in_heading = false;
            break_line(&mut out, 2);
        } else if LINES.contains(&name.as_str()) {
            match in_heading {
                true => space(&mut out),
                false => break_line(&mut out, 1),
            }
        } else if matches!(name.as_str(), "td" | "th") {
            space(&mut out);
        }
    }
    words(rest, &mut out);
    Ok(out)
}

/// The name of the tag `text` begins with, and whether it closes one. A tag
/// begins with a letter; a declaration has no name.
fn tag(text: &str) -> Option<(String, bool)> {
    let after = text.strip_prefix('<')?;
    let (after, closing) = match after.strip_prefix('/') {
        Some(after) => (after, true),
        None => (after, false),
    };
    let name = |text: &str| {
        text.chars()
            .take_while(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    match after.bytes().next()? {
        b'a'..=b'z' | b'A'..=b'Z' => Some((name(after), closing)),
        b'!' | b'?' if !closing => Some((String::new(), false)),
        _ => None,
    }
}

fn heading(name: &str) -> Option<usize> {
    match name.as_bytes() {
        [b'h', level @ b'1'..=b'6'] => Some(usize::from(level - b'0')),
        _ => None,
    }
}

/// Where the tags of a page end. From a `<` whose tag never ends the page is
/// read to its last byte, and there may be as many as the page is long. But
/// two such readings that stand at one byte, both outside a quoted value, go
/// on alike: so the bytes that were read outside one are remembered, and who
/// comes to one of them knows that no end follows.
struct Tags<'a> {
    page: &'a [u8],
    /// Past the last `>`: no tag ends there.
    last: usize,
    /// A bit for each byte of the page. Those before a tag that did end are
    /// set too; nothing begins there any more.
    read: Vec<u64>,
}

impl<'a> Tags<'a> {
    fn of(page: &'a str) -> Self {
        Self {
            page: page.as_bytes(),
            last: page.rfind('>').map_or(0, |at| at + 1),
            read: vec![0; page.len() / 64 + 1],
        }
    }

    /// The bytes of the tag that begins at `from`, a `>` inside a quoted
    /// value passed over; `None` when it never ends. A quote opens a value
    /// only where one begins: `<p title=it's>` has none. Where a quote is
    /// never closed, or every `>` is in a value, the first `>` ends the tag:
    /// then something in it is broken, and what follows is read.
    fn end(&mut self, from: usize) -> Option<usize> {
        if from >= self.last {
            return None;
        }
        let mut quote = None;
        let mut value = false;
        for (at, byte) in (from..).zip(self.page.get(from..)?) {
            match quote {
                Some(open) if open == *byte => quote = None,
                Some(_) => {}
                None => {
                    if *byte == b'>' {
                        return Some(at + 1 - from);
                    }
                    let (word, bit) = (at / 64, 1_u64 << (at % 64));
                    let read = self.read.get_mut(word)?;
                    if *read & bit != 0 {
                        break;
                    }
                    *read |= bit;
                    if value && matches!(byte, b'"' | b'\'') {
                        quote = Some(*byte);
                    }
                }
            }
            value = *byte == b'=' || value && byte.is_ascii_whitespace();
        }
        let first = self.page.get(from..)?.iter().position(|b| *b == b'>');
        first.map(|at| at + 1)
    }
}

/// Where the tag that closes the element `name` is in `rest`, which its text
/// begins.
fn closed(rest: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = rest[from..].find("</") {
        let tag = from + at;
        let named = rest.as_bytes().get(tag + 2..tag + 2 + name.len());
        if named.is_some_and(|found| found.eq_ignore_ascii_case(name.as_bytes())) {
            return Some(tag);
        }
        from = tag + 2;
    }
    None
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
            } else if !silent(read) {
                out.push(read);
            }
            rest = &rest[length..];
            continue;
        } else if !silent(c) {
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
        "shy" | "zwnj" | "zwj" => '\u{ad}',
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
    use crate::tests::processor;

    fn text(page: &str) -> String {
        super::text(page, &|| Ok(())).expect("nobody stops it")
    }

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
        assert_eq!(text("a < b & c &unknown; <b"), "a < b & c &unknown; <b");
        assert_eq!(text("<script>never closed"), "");
        assert_eq!(text("<!-- never closed"), "");
        assert_eq!(text("Łódź</scr"), "Łódź</scr");
        assert_eq!(text("&#x110000; &#0"), "&#x110000; &#0");
        assert_eq!(text(""), "");
    }

    /// Each lost the text after it before.
    #[test]
    fn no_page_loses_its_text() {
        for (page, read) in [
            (
                "<?xml version=\"1.0\"?><html xmlns=\"http://www.w3.org/1999/xhtml\"><head>\
                 <title>Umowa</title><script src=\"a.js\"/></head><body><p>Kaucja</p></body></html>",
                "Umowa\n\nKaucja",
            ),
            ("<svg class=\"i\"/><p>Kaucja</p>", "Kaucja"),
            ("<svg><p>Kaucja</p>", "Kaucja"),
            (
                "<p>I <3 kaucja and it's fine</p><p>dalej</p>",
                "I <3 kaucja and it's fine\n\ndalej",
            ),
            (
                "<p>jeśli x <5 to kaucja</p><p>dalej</p>",
                "jeśli x <5 to kaucja\n\ndalej",
            ),
            ("<p title=it's>kaucja</p><p>dalej</p>", "kaucja\n\ndalej"),
            ("<p title=\"it>kaucja</p><p>dalej</p>", "kaucja\n\ndalej"),
            ("<p>umo&shy;wa i umo\u{ad}wa</p>", "umowa i umowa"),
            ("<!-->kaucja<!-- x --><p>dalej</p>", "kaucja\n\ndalej"),
            ("<h1>Cennik<br>usług</h1><p>treść</p>", "# Cennik usług\n\ntreść"),
        ] {
            assert_eq!(text(page).trim(), read, "{page}");
        }
    }

    /// Whatever is in a page, eight times as much of it takes some eight times
    /// as long, not sixty-four.
    #[test]
    fn nothing_in_a_page_makes_it_slow_to_read() {
        let pages: [fn(usize) -> String; 14] = [
            |n| "<".repeat(n),
            |n| "<a".repeat(n / 2),
            |n| "<a b=\"".repeat(n / 6),
            |n| "<script>".repeat(n / 8),
            |n| "</".repeat(n / 2),
            |n| "<!--".repeat(n / 4),
            |n| "&".repeat(n),
            |n| "<svg>".repeat(n / 5),
            |n| "<p x='>".repeat(n / 7),
            // Every `>` is in a value, and no tag before it ends.
            |n| format!("{}<a b=\">\"{}", "<a ".repeat(n / 6), "x ".repeat(n / 4)),
            |n| "<a b=\">\" ".repeat(n / 9),
            // Every reading begins in the value of the one before, and joins
            // it before the next begins.
            |n| format!("<a =\"{}", "<a \"=\"".repeat(n / 7)) + ">\"",
            |n| {
                format!(
                    "{}{}>",
                    "<a b='c\" ".repeat(n / 20),
                    "<a b=\"c' ".repeat(n / 20)
                )
            },
            |n| "<svg></svgx".repeat(n / 11),
        ];
        for (which, page) in pages.iter().enumerate() {
            let read = |size: usize| {
                let page = page(size);
                let began = processor();
                text(&page);
                processor() - began
            };
            let (little, much) = (read(64 << 10), read(512 << 10));
            // So little that the clock's own grain is most of it.
            let little = little.max(std::time::Duration::from_micros(500));
            assert!(much < little * 24, "{which}: {little:?}, then {much:?}");
        }
    }

    /// What is remembered of the readings before changes nothing.
    #[test]
    fn a_tag_ends_where_it_would_if_nothing_were_remembered() {
        let alone = |page: &str, from: usize| -> Option<usize> { Tags::of(page).end(from) };
        let mut chance = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..20_000 {
            let page: String = (0..40)
                .map(|_| {
                    chance ^= chance << 13;
                    chance ^= chance >> 7;
                    chance ^= chance << 17;
                    char::from(b"<<<==\"\"''> a"[(chance % 12) as usize])
                })
                .collect();
            let mut tags = Tags::of(&page);
            let mut from = 0;
            while let Some(at) = page[from..].find('<') {
                from += at;
                let end = tags.end(from);
                assert_eq!(end, alone(&page, from), "{page:?} from {from}");
                from += end.unwrap_or(1);
            }
        }
    }

    #[test]
    fn a_picture_inside_a_page_is_none_of_its_words() {
        let picture = "iVBORw0KGgo".repeat(20_000);
        let page = format!("<p>przed</p><img src=\"data:image/png;base64,{picture}\"><p>po</p>");
        assert_eq!(text(&page).trim(), "przed\n\npo");
    }

    #[test]
    fn a_reading_is_ended_where_it_is() {
        let page = "<b>x</b>".repeat(100_000);
        let asked = std::cell::Cell::new(0);
        let stopped = super::text(&page, &|| {
            asked.set(asked.get() + 1);
            match asked.get() < 3 {
                true => Ok(()),
                false => Err(Trouble::Stopped),
            }
        });
        assert!(matches!(stopped, Err(Trouble::Stopped)));
        assert_eq!(asked.get(), 3);
    }
}
