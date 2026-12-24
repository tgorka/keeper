//! The files of a bundle as OKF 0.3 wants them (graph-modules E06 S6): a page,
//! an `index.md` and a `log.md`, each from plain facts. Nothing here touches a
//! disk, and whoever calls it decides what the facts are.
//!
//! Written from the specification's text (`UPSTREAM.md`), sections 3, 4, 6, 8
//! and 9. Everything between the `---` lines comes from one writer here and is
//! never a line of somebody's file: a block that this crate's reader takes may
//! be no YAML for another one (`description: Note: this`), and a bundle is
//! conformant only when each block parses. What a value says stays, a number
//! with the very digits it was written with.

use chrono::{DateTime, SecondsFormat, Utc};

use super::yaml::{plain_scalar, Schema, Value};

/// The version a bundle written here declares.
pub const VERSION: &str = "0.3";

/// One key of a page's frontmatter.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub name: String,
    pub value: Value,
    /// The same value read with [`Schema::Text`], where it stood in a file: it
    /// has the digits of a number (`1.10`), which the value lost.
    pub as_written: Option<Value>,
}

impl Key {
    #[must_use]
    pub fn new(name: impl Into<String>, value: Value) -> Self {
        Self {
            name: name.into(),
            value,
            as_written: None,
        }
    }

    /// A key whose value is `text`.
    #[must_use]
    pub fn text(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self::new(name, Value::Str(text.into()))
    }
}

/// Whether a value says nothing: a null, a blank text, an empty list or map.
/// The format reads each as an absent key.
#[must_use]
pub fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Str(text) => text.trim().is_empty(),
        Value::List(items) => items.is_empty(),
        Value::Map(entries) => entries.is_empty(),
        _ => false,
    }
}

/// A page: its frontmatter, and `body` byte for byte below it. Of two keys of
/// one name the first is written, since a block has no key twice.
#[must_use]
pub fn page(keys: &[Key], body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 256);
    block(&mut out, keys);
    out.push_str(body);
    out
}

fn block(out: &mut String, keys: &[Key]) {
    out.push_str("---\n");
    for (at, key) in keys.iter().enumerate() {
        if keys[..at].iter().any(|before| before.name == key.name) {
            continue;
        }
        out.push_str(&scalar(&key.name));
        out.push(':');
        value(out, &key.value, key.as_written.as_ref(), 1);
    }
    out.push_str("---\n");
}

/// `held` after its key's colon or its item's dash, whose children stand
/// `depth` levels deep, up to the line's end.
fn value(out: &mut String, held: &Value, as_written: Option<&Value>, depth: usize) {
    let indent = "  ".repeat(depth);
    match held {
        Value::List(items) if !items.is_empty() => {
            out.push('\n');
            for (at, item) in items.iter().enumerate() {
                let twin = as_written.and_then(Value::as_list).and_then(|l| l.get(at));
                match item {
                    // Its first key stands beside the dash, the others under it.
                    Value::Map(entries) if !entries.is_empty() => {
                        for (nth, entry) in entries.iter().enumerate() {
                            out.push_str(&indent);
                            out.push_str(if nth == 0 { "- " } else { "  " });
                            pair(out, entry, twin, depth + 2);
                        }
                    }
                    item => {
                        out.push_str(&indent);
                        out.push('-');
                        value(out, item, twin, depth + 1);
                    }
                }
            }
        }
        Value::Map(entries) if !entries.is_empty() => {
            out.push('\n');
            for entry in entries {
                out.push_str(&indent);
                pair(out, entry, as_written, depth + 1);
            }
        }
        Value::List(_) => out.push_str(" []\n"),
        Value::Map(_) => out.push_str(" {}\n"),
        Value::Null => out.push_str(" null\n"),
        Value::Bool(b) => out.push_str(if *b { " true\n" } else { " false\n" }),
        Value::Str(text) => {
            out.push(' ');
            out.push_str(&scalar(text));
            out.push('\n');
        }
        Value::Int(_) | Value::Float(_) => {
            out.push(' ');
            out.push_str(&number(held, as_written));
            out.push('\n');
        }
    }
}

/// One key of a mapping with its value.
fn pair(out: &mut String, (key, held): &(String, Value), map: Option<&Value>, depth: usize) {
    out.push_str(&scalar(key));
    out.push(':');
    value(out, held, map.and_then(|map| map.get(key)), depth);
}

/// A number with the digits it was written with, where YAML 1.2 reads those as
/// the same number.
fn number(value: &Value, as_written: Option<&Value>) -> String {
    let digits = as_written.and_then(Value::as_str);
    if let Some(digits) = digits.filter(|d| plain_scalar(d, Schema::Core) == *value) {
        return digits.to_owned();
    }
    match value {
        Value::Float(f) if f.is_nan() => ".nan".to_owned(),
        Value::Float(f) if f.is_infinite() => if *f > 0.0 { ".inf" } else { "-.inf" }.to_owned(),
        value => value.scalar_text().unwrap_or_default(),
    }
}

/// The words YAML 1.1 or 1.2 reads as something other than text.
const NO_TEXT: [&str; 9] = ["null", "true", "false", "yes", "no", "on", "off", "y", "n"];

/// `text` as a scalar both versions of YAML read as that very text: plain where
/// it starts with a letter and holds nothing with a meaning, else in double
/// quotes on one line.
fn scalar(text: &str) -> String {
    let plain = text.chars().next().is_some_and(char::is_alphabetic)
        && !text.ends_with(' ')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '/' | '+'))
        && !NO_TEXT.iter().any(|word| text.eq_ignore_ascii_case(word));
    if plain {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Control characters, the line breaks of YAML 1.1 beyond them, and
            // what may not stand in a YAML stream as it is.
            c if c.is_control()
                || matches!(
                    c,
                    '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                ) =>
            {
                out.push_str(&format!("\\u{:04X}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `path`, its segments parted by `/`, as the URI reference section 6 asks for:
/// all but the letters, digits and signs no reader takes for more is encoded.
#[must_use]
pub fn reference(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// What a bundle says of itself, in the `index.md` at its root (section 8.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Head {
    pub title: String,
    pub description: Option<String>,
    /// What it does not hold, in a few words, under a key of keeper's own.
    pub left_out: Option<String>,
}

/// One line of a listing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub title: String,
    /// A [`reference`] from the listing's own folder.
    pub link: String,
    pub description: Option<String>,
}

/// The `index.md` of a folder: `sections` of a heading and its entries, those
/// without any left out. Only the one at the bundle's root has a `head`.
#[must_use]
pub fn index(head: Option<&Head>, sections: &[(&str, Vec<Entry>)]) -> String {
    let mut out = String::new();
    if let Some(head) = head {
        let mut keys = vec![Key::text("okf_version", VERSION)];
        keys.push(Key::text("title", line(&head.title)));
        let said = head.description.as_deref().map(line);
        keys.extend(
            said.filter(|said| !said.is_empty())
                .map(|said| Key::text("description", said)),
        );
        let left = head.left_out.as_deref().map(line);
        keys.extend(left.map(|left| Key::text("x-keeper-left-out", left)));
        block(&mut out, &keys);
        out.push('\n');
    }
    let mut first = true;
    for (heading, entries) in sections.iter().filter(|(_, entries)| !entries.is_empty()) {
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(&format!("# {heading}\n\n"));
        for entry in entries {
            out.push_str(&format!("* {}", link(&entry.title, &entry.link)));
            let said = entry.description.as_deref().map(words).unwrap_or_default();
            if !said.is_empty() {
                out.push_str(" - ");
                out.push_str(&said);
            }
            out.push('\n');
        }
    }
    if first {
        // A body has a section, also where nothing is in it.
        out.push_str("# Contents\n");
    }
    out
}

/// One change of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The page was made then, not only changed.
    pub made: bool,
    pub title: String,
    pub link: String,
}

/// The `log.md` of a bundle: each day with what changed on it, the newest first.
/// `None` where there is no day.
#[must_use]
pub fn log(days: &[(String, Vec<Change>)]) -> Option<String> {
    let mut days: Vec<_> = days.iter().filter(|(_, all)| !all.is_empty()).collect();
    days.sort_by(|a, b| b.0.cmp(&a.0));
    if days.is_empty() {
        return None;
    }
    let mut out = "# Log\n".to_owned();
    for (day, changes) in days {
        out.push_str(&format!("\n## {day}\n"));
        for change in changes {
            let word = if change.made { "Creation" } else { "Update" };
            out.push_str(&format!(
                "* **{word}**: {}\n",
                link(&change.title, &change.link)
            ));
        }
    }
    Some(out)
}

/// The day of a time in milliseconds since 1970, in UTC, as a log heads it.
#[must_use]
pub fn day(ms: i64) -> Option<String> {
    Some(at(ms)?.format("%Y-%m-%d").to_string()).filter(|day| day.len() == 10)
}

/// A time in milliseconds since 1970 as the timestamps of section 5 are.
#[must_use]
pub fn time(ms: i64) -> Option<String> {
    Some(at(ms)?.to_rfc3339_opts(SecondsFormat::Secs, true)).filter(|time| time.len() == 20)
}

fn at(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// `text` on one line.
fn line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` on one line as Markdown that shows it and does nothing else.
fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in line(text).chars().filter(|c| !c.is_control()) {
        if matches!(c, '\\' | '[' | ']' | '<' | '>' | '`' | '*' | '_' | '&') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn link(title: &str, to: &str) -> String {
    let title = words(title);
    let title = if title.is_empty() { to } else { &title };
    format!("[{title}]({to})")
}

#[cfg(test)]
mod tests {
    use super::super::doc::{split_frontmatter, Doc};
    use super::super::yaml::parse_as;
    use super::*;

    fn s(text: &str) -> Value {
        Value::Str(text.to_owned())
    }

    fn map(entries: &[(&str, Value)]) -> Value {
        let own = |(key, value): &(&str, Value)| ((*key).to_owned(), value.clone());
        Value::Map(entries.iter().map(own).collect())
    }

    /// E06-REQ-20: whatever a body holds stands below the block as it was, and
    /// the reader ends the block where the writer did.
    #[test]
    fn a_body_is_the_bytes_it_was() {
        let keys = [Key::text("type", "Note"), Key::text("title", "Sea")];
        for body in [
            "",
            "One line without an end",
            "\r\nWindows\r\nlines\r\n",
            "\u{feff}# After a byte order mark\n",
            "\u{feff}---\ntitle: no block\n---\n",
            "---\nnot: a block\n---\nmore\n",
            "---\n",
            "text\n---\nmore\n---",
            "\n\n\n",
            "tab\there\u{0}null",
        ] {
            let page = page(&keys, body);
            assert!(page.ends_with(body), "{body:?}");
            let (_, read) = split_frontmatter(&page).expect("closed").expect("a block");
            assert_eq!(read.as_bytes(), body.as_bytes());
            let doc = Doc::read_in("a.md", &page, Some(VERSION));
            assert_eq!((doc.kind(), doc.title().as_str()), (Some("Note"), "Sea"));
            assert_eq!((doc.error, doc.body.as_str()), (None, body));
        }
    }

    /// Any value read back is the value: by YAML 1.2, which the format names, and
    /// a text by 1.1 too, in which `no` is none.
    #[test]
    fn a_value_reads_back_as_itself() {
        let odd = [
            "",
            " ",
            "a",
            "yes",
            "No",
            "ON",
            "y",
            "null",
            "~",
            "true",
            "12",
            "1.10",
            "0x1F",
            "1e3",
            "2026-09-03",
            "12:30:45",
            "Note: this",
            "a #comment",
            "#tag",
            "- item",
            "? key",
            "key:",
            "[x]",
            "{x}",
            "&a",
            "*a",
            "!t",
            "|",
            ">",
            "%a",
            "@a",
            "`a`",
            "'",
            "\"",
            "\\",
            "a\nb",
            "a\r\nb\t",
            "---",
            "...",
            "źródło",
            "\u{85}\u{2028}\u{feff}\u{7}",
            "ends with ",
            " starts",
            "a, b",
            "human:ana",
            "https://example.org/?a=1#b",
            "=",
            "<<",
        ];
        for text in odd {
            let keys = [
                Key::text("text", text),
                Key::new(
                    "list",
                    Value::List(vec![s(text), map(&[(text, s(text)), ("b", s("c"))])]),
                ),
            ];
            let page = page(&keys, "");
            let (block, _) = split_frontmatter(&page).expect("closed").expect("a block");
            for schema in [Schema::Core, Schema::Yaml11] {
                let read = parse_as(block, schema).unwrap_or_else(|e| panic!("{text:?}: {e}"));
                for key in &keys {
                    assert_eq!(read.get(&key.name), Some(&key.value), "{text:?}\n{block}");
                }
            }
        }
        let nested = map(&[
            ("none", Value::Null),
            ("on", Value::Bool(true)),
            ("n", Value::Int(-7)),
            ("f", Value::Float(1.5)),
            ("empty", Value::List(Vec::new())),
            ("bare", Value::Map(Vec::new())),
            (
                "deep",
                Value::List(vec![Value::List(vec![s("a"), Value::Null]), Value::Null]),
            ),
        ]);
        let page = page(&[Key::new("x", nested.clone())], "");
        let (block, _) = split_frontmatter(&page).expect("closed").expect("a block");
        let read = parse_as(block, Schema::Core).expect("yaml");
        assert_eq!(read.get("x"), Some(&nested), "{block}");
    }

    /// A number keeps its digits, but for those YAML 1.2 reads as something else.
    #[test]
    fn a_number_keeps_the_digits_it_was_written_with() {
        let written = "v: 1.10\nn: 007\nolder: 1_000\nin:\n  - 2.50\n";
        let value = parse_as(written, Schema::Yaml11).expect("yaml");
        let text = parse_as(written, Schema::Text).expect("yaml");
        let Value::Map(entries) = value else {
            panic!("a mapping");
        };
        let keys: Vec<Key> = entries
            .into_iter()
            .map(|(name, value)| Key {
                as_written: text.get(&name).cloned(),
                name,
                value,
            })
            .collect();
        let page = page(&keys, "");
        assert!(
            page.contains("v: 1.10\n") && page.contains("- 2.50\n"),
            "{page}"
        );
        let (block, _) = split_frontmatter(&page).expect("closed").expect("a block");
        let read = parse_as(block, Schema::Core).expect("yaml");
        for key in &keys {
            assert_eq!(read.get(&key.name), Some(&key.value), "{page}");
        }
    }

    #[test]
    fn a_list_of_mappings_stands_as_people_write_it() {
        let sources = Value::List(vec![
            map(&[("resource", s("/a.md")), ("deep", map(&[("x", s("z"))]))]),
            map(&[("resource", s("b"))]),
        ]);
        let page = page(&[Key::new("sources", sources.clone())], "");
        assert_eq!(
            page,
            "---\nsources:\n  - resource: \"/a.md\"\n    deep:\n      x: z\n  - resource: b\n---\n"
        );
        let (block, _) = split_frontmatter(&page).expect("closed").expect("a block");
        let read = parse_as(block, Schema::Core).expect("yaml");
        assert_eq!(read.get("sources"), Some(&sources));
    }

    /// A block has no key twice.
    #[test]
    fn the_first_of_two_keys_is_written() {
        let page = page(&[Key::text("a", "one"), Key::text("a", "two")], "");
        assert_eq!(page, "---\na: one\n---\n");
    }

    /// A path leads back to the file it names, whatever its name holds.
    #[test]
    fn a_reference_leads_to_its_file() {
        use super::super::links::{lead, Link};
        for name in [
            "a b.md", "ż.md", "why?.md", "50%.md", "a#b.md", "(x).md", "a:b.md",
        ] {
            let path = format!("in/{name}");
            let to = reference(&path);
            assert!(!to.contains([' ', '(', ')', '?', '#', ':']), "{to}");
            for (from, to) in [("x/y.md", format!("/{to}")), ("top.md", to)] {
                let lead = lead(from, &to, false);
                assert_eq!(lead.link, Link::Path(path.clone()), "{to}");
            }
        }
    }

    #[test]
    fn a_listing_is_sections_of_links() {
        let entry = |title: &str, link: &str, said: Option<&str>| Entry {
            title: title.to_owned(),
            link: link.to_owned(),
            description: said.map(str::to_owned),
        };
        let head = Head {
            title: "Harbour".to_owned(),
            description: Some("All  of\nit.".to_owned()),
            left_out: Some("2 pages".to_owned()),
        };
        let listing = index(
            Some(&head),
            &[
                ("Folders", vec![entry("Old", "old/", None)]),
                ("Pages", Vec::new()),
                (
                    "Files",
                    vec![entry(
                        "A [b]\n<i>",
                        "a.pdf",
                        Some("Say *no*.\n# Not a heading"),
                    )],
                ),
            ],
        );
        assert_eq!(
            listing,
            "---\nokf_version: \"0.3\"\ntitle: Harbour\ndescription: All of it.\n\
             x-keeper-left-out: \"2 pages\"\n---\n\n\
             # Folders\n\n* [Old](old/)\n\n# Files\n\n\
             * [A \\[b\\] \\<i\\>](a.pdf) - Say \\*no\\*. # Not a heading\n"
        );
        assert_eq!(index(None, &[("Pages", Vec::new())]), "# Contents\n");
    }

    #[test]
    fn a_log_has_the_newest_day_first() {
        let change = |made, title: &str| Change {
            made,
            title: title.to_owned(),
            link: "a.md".to_owned(),
        };
        let days = [
            ("2026-01-02".to_owned(), vec![change(true, "A")]),
            ("2026-03-04".to_owned(), vec![change(false, "A")]),
            ("2026-04-04".to_owned(), Vec::new()),
        ];
        assert_eq!(
            log(&days).as_deref(),
            Some(
                "# Log\n\n## 2026-03-04\n* **Update**: [A](a.md)\n\
                 \n## 2026-01-02\n* **Creation**: [A](a.md)\n"
            )
        );
        assert_eq!(log(&days[2..]), None);
        assert_eq!(day(1_764_547_200_000).as_deref(), Some("2025-12-01"));
        assert_eq!(
            time(1_764_547_200_999).as_deref(),
            Some("2025-12-01T00:00:00Z")
        );
        assert_eq!((day(i64::MAX), time(i64::MAX)), (None, None));
    }
}
