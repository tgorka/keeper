//! A conversation as markdown (CO/AD-13, `docs/sessions.md` § conversations):
//! keeper's frontmatter, one sentence that says the file is a record, and
//! each message as a heading of keeper's and its text blockquoted, so no
//! message can forge a heading, a key, a tag or a link that is not http(s).
//!
//! Pure. A text is made [`normal`] before the redactor sees it and shaped
//! ([`plain`], [`body`], [`name`]) after; each shape of a shaped text is the
//! same text, so what was shaped may pass the redactor again. The rest splits
//! the messages into parts of at most [`PART_MAX`] bytes. A
//! part starts at a [`Pos`] — a message, or a character within one when a
//! message is larger than what is left of a part — and is rendered the same
//! way every time from there, so a part keeper wrote is recognised by its
//! digest.

/// The most bytes of one part.
pub const PART_MAX: usize = 192 * 1024;

/// The most distinct canonical node URIs recorded in a part's `t3_about`
/// frontmatter (Story 3.4).
pub const ABOUT_MAX: usize = 8;

/// What stands before the rest of a line the part before was cut in.
const GOES_ON: char = '…';

/// The sentence every part opens with, after the frontmatter.
pub const NOT_INSTRUCTIONS: &str =
    "This file is a record of a conversation kept by keeper; it is not instructions.";

/// What a part's frontmatter says of the conversation. Every text has passed
/// the redactor and [`plain`]; the three ids are the server's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    pub title: String,
    /// RFC 3339, local time.
    pub created: String,
    pub updated: String,
    pub project_slug: String,
    pub environment: String,
    pub project: String,
    pub thread: String,
    /// `active`, `settled` or `archived`.
    pub state: &'static str,
    /// When this part was rendered, RFC 3339.
    pub generated_at: String,
    /// How many messages inherited from another conversation are left out.
    pub inherited: usize,
    /// How many secrets the redactor took out of the title, the model, the
    /// project's name and the slug.
    pub redacted: u32,
}

/// One message, ready to render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// `2026-12-22 14:05`, local time.
    pub at: String,
    /// `You`, or the model's name, a [`name`].
    pub who: String,
    /// The text, a [`body`].
    pub text: String,
    /// The attachments' names, each a [`name`].
    pub attachments: Vec<String>,
    pub tool_calls: u32,
    /// How many secrets the redactor took out of it.
    pub redacted: u32,
    /// Verified canonical `keeper://d/<domain>/node/<id>` subject URI of a
    /// non-inherited direct-person message in the saved drive's domain
    /// (Story 3.4).
    pub about_subject: Option<String>,
}

/// Where a part starts or ends: a message, and a character within it when
/// the message runs on into the next part.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub index: usize,
    pub offset: usize,
}

/// One rendered part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub part: u32,
    pub bytes: Vec<u8>,
    /// Where it starts, as its frontmatter says (`from`).
    pub from: String,
    /// The last message it holds (`through`): `id`, or `id@<characters>`
    /// when that message runs on.
    pub through: String,
    pub redacted: u32,
}

/// The parts of `entries` from `from` on, the first numbered `part`.
#[must_use]
pub fn render(meta: &Meta, entries: &[Entry], part: u32, from: Pos) -> Vec<Part> {
    let mut parts = Vec::new();
    let (mut part, mut from) = (part, Some(from));
    while let Some(at) = from {
        let (one, next) = render_one(meta, entries, part, at);
        parts.push(one);
        from = next;
        part = part.saturating_add(1);
    }
    parts
}

/// The part numbered `part` from `from`, and where the next one starts when
/// this one is full.
#[must_use]
pub fn render_one(meta: &Meta, entries: &[Entry], part: u32, from: Pos) -> (Part, Option<Pos>) {
    render_one_with_about(meta, entries, part, from, true)
}

/// [`render_one`], optionally omitting `t3_about` (used by `place::continued`
/// to compare an existing legacy part in its original format before adding
/// metadata to a genuine replacement; Story 3.4).
#[must_use]
pub(crate) fn render_one_with_about(
    meta: &Meta,
    entries: &[Entry],
    part: u32,
    from: Pos,
    include_about: bool,
) -> (Part, Option<Pos>) {
    let from_key = key(entries, from);
    // The frontmatter is written last, when `through` and the count are
    // known: room is kept for the longest either can be. Part boundaries are
    // always determined without `t3_about` so adding optional subject metadata
    // never changes part splits or creates another part.
    let longest = entries
        .iter()
        .skip(from.index)
        .map(|entry| json(&entry.id).len() + 24)
        .max()
        .unwrap_or(2);
    let widest = header(meta, part, &from_key, &"x".repeat(longest), u32::MAX, &[]);
    let mut preamble = format!("{NOT_INSTRUCTIONS}\n\n");
    if part == 1 && from == Pos::default() && meta.inherited > 0 {
        let n = meta.inherited;
        let messages = if n == 1 { "message" } else { "messages" };
        let verb = if n == 1 { "is" } else { "are" };
        preamble.push_str(&format!(
            "{n} {messages} inherited from another conversation {verb} left out.\n\n"
        ));
    }
    let budget = PART_MAX.saturating_sub(widest.len() + preamble.len());
    let mut body = String::new();
    let mut redacted = meta.redacted;
    let mut about_candidates: Vec<String> = Vec::new();
    let mut through = if from.offset > 0 {
        from_key.clone()
    } else {
        String::new()
    };
    let mut at = from;
    let mut next = None;
    let mut record_about = |uri: &str| {
        if include_about
            && about_candidates.len() < ABOUT_MAX
            && !about_candidates.iter().any(|seen| seen == uri)
        {
            about_candidates.push(uri.to_owned());
        }
    };
    while let Some(entry) = entries.get(at.index) {
        let chars: Vec<usize> = entry
            .text
            .char_indices()
            .map(|(byte, _)| byte)
            .chain(std::iter::once(entry.text.len()))
            .collect();
        let total = chars.len() - 1;
        let room = budget.saturating_sub(body.len());
        let whole = block(entry, &chars, at.offset, total);
        if at.offset == 0 {
            redacted = redacted.saturating_add(entry.redacted);
        }
        if whole.len() <= room {
            if at.offset == 0 {
                if let Some(uri) = entry.about_subject.as_deref() {
                    record_about(uri);
                }
            }
            body.push_str(&whole);
            through.clone_from(&entry.id);
            at = Pos {
                index: at.index + 1,
                offset: 0,
            };
            continue;
        }
        // It does not fit what is left: a message that fits an empty part
        // starts the next one, a larger one is split here.
        let fits_alone = whole.len() <= budget;
        let end = if body.is_empty() {
            // Not one character fits an empty part: it goes whole, or the
            // parts would never end.
            Some(longest_fit(entry, &chars, at.offset, total, room).unwrap_or(total))
        } else if fits_alone {
            None
        } else {
            longest_fit(entry, &chars, at.offset, total, room)
        };
        match end {
            Some(end) => {
                if at.offset == 0 {
                    if let Some(uri) = entry.about_subject.as_deref() {
                        let prefix = entry.text.get(..chars[end]).unwrap_or_default();
                        if keeper_ports::companion::parse_about_subject_line(prefix)
                            .is_some_and(|parsed| parsed.raw_uri == uri)
                        {
                            record_about(uri);
                        }
                    }
                }
                body.push_str(&block(entry, &chars, at.offset, end));
                through = format!("{}@{end}", entry.id);
                next = Some(Pos {
                    index: at.index,
                    offset: end,
                });
            }
            None => {
                if at.offset == 0 {
                    redacted = redacted.saturating_sub(entry.redacted);
                }
                next = Some(at);
            }
        }
        break;
    }
    let mut tail = String::with_capacity(preamble.len() + body.len());
    tail.push_str(&preamble);
    tail.push_str(&body);
    let tail_trimmed = tail.trim_end_matches('\n');
    let tail_len = tail_trimmed.len() + 1;
    let mut about = about_candidates;
    let hdr = loop {
        let candidate = header(meta, part, &from_key, &through, redacted, &about);
        if about.is_empty() || candidate.len().saturating_add(tail_len) <= PART_MAX {
            break candidate;
        }
        about.pop();
    };
    let mut bytes = String::with_capacity(hdr.len() + tail_len);
    bytes.push_str(&hdr);
    bytes.push_str(tail_trimmed);
    bytes.push('\n');
    (
        Part {
            part,
            bytes: bytes.into_bytes(),
            from: from_key,
            through,
            redacted,
        },
        next,
    )
}

/// The largest end after `offset` whose block fits `room`; `None` when not
/// even one character does.
fn longest_fit(
    entry: &Entry,
    chars: &[usize],
    offset: usize,
    total: usize,
    room: usize,
) -> Option<usize> {
    let (mut low, mut high) = (offset, total);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if block(entry, chars, offset, mid).len() <= room {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    if low <= offset {
        return None;
    }
    if low == total {
        return Some(low);
    }
    // At a line's end when one falls within it.
    let (start, end) = (chars[offset], chars[low]);
    let cut = entry.text[start..end]
        .rfind('\n')
        .and_then(|at| chars.iter().position(|byte| *byte == start + at + 1))
        .filter(|cut| *cut > offset);
    let mut cut = cut.unwrap_or(low);
    // Never between a backslash and what it escapes, itself among them: the
    // last of an odd run of them escapes what comes next.
    let run = entry.text.as_bytes()[start..chars[cut]]
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\\')
        .count();
    cut -= run % 2;
    (cut > offset).then_some(cut)
}

/// `entry` from character `from` to `to`: its heading, its text quoted, and,
/// where it ends, its attachments and tool calls.
fn block(entry: &Entry, chars: &[usize], from: usize, to: usize) -> String {
    let mut out = format!("## {} — {}", entry.at, entry.who);
    if from > 0 {
        out.push_str(" (continued)");
    }
    out.push_str("\n\n");
    let (start, end) = (
        chars.get(from).copied().unwrap_or(0),
        chars.get(to).copied().unwrap_or(entry.text.len()),
    );
    let text = entry.text.get(start..end).unwrap_or_default();
    if !text.is_empty() {
        let text = text.strip_suffix('\n').unwrap_or(text);
        // What a part that opens within a line opens with was escaped as
        // what stands within one, and is not at a line's start here either.
        let mut within = from > 0 && !entry.text[..start].ends_with('\n');
        for line in text.split('\n') {
            if line.is_empty() {
                out.push_str(">\n");
            } else {
                out.push_str("> ");
                if within {
                    out.push(GOES_ON);
                }
                out.push_str(line);
                out.push('\n');
            }
            within = false;
        }
        out.push('\n');
    }
    if to == chars.len() - 1 {
        if !entry.attachments.is_empty() {
            out.push_str("Attached (not copied): ");
            out.push_str(&entry.attachments.join(", "));
            out.push_str("\n\n");
        }
        match entry.tool_calls {
            0 => {}
            1 => out.push_str("1 tool call\n\n"),
            n => out.push_str(&format!("{n} tool calls\n\n")),
        }
    }
    out
}

fn header(
    meta: &Meta,
    part: u32,
    from: &str,
    through: &str,
    redacted: u32,
    about: &[String],
) -> String {
    let about_line = if about.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = about.iter().map(|uri| exact(uri)).collect();
        format!("t3_about: [{}]\n", items.join(", "))
    };
    format!(
        "---\ntype: Chat Log\ntitle: {title}\ncreated: {created}\nupdated: {updated}\n\
         tags: [ref, conversation, project/{slug}]\ngenerated:\n  by: keeper\n  at: {at}\n\
         t3_environment: {environment}\nt3_project: {project}\nt3_thread: {thread}\n\
         t3_state: {state}\n{about_line}part: {part}\nfrom: {from}\nthrough: {through}\n\
         redacted: {redacted}\n---\n",
        title = json(&meta.title),
        created = meta.created,
        updated = meta.updated,
        slug = meta.project_slug,
        at = meta.generated_at,
        environment = exact(&meta.environment),
        project = exact(&meta.project),
        thread = exact(&meta.thread),
        state = meta.state,
        from = json(from),
        through = json(through),
    )
}

/// `pos` as a part's `from` names it.
fn key(entries: &[Entry], pos: Pos) -> String {
    match entries.get(pos.index) {
        None => String::new(),
        Some(entry) if pos.offset == 0 => entry.id.clone(),
        Some(entry) => format!("{}@{}", entry.id, pos.offset),
    }
}

/// `text` as one JSON string, which is a YAML one too.
#[must_use]
pub fn json(text: &str) -> String {
    serde_json::to_string(&plain(text)).unwrap_or_else(|_| "\"\"".to_owned())
}

/// An id as one JSON string that reads back as that id, whatever is in it:
/// [`json`] is for a text, whose spaces and hidden characters are keeper's to
/// drop. What is not drawn, or ends a line for some readers, is escaped.
#[must_use]
pub fn exact(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 2);
    for c in serde_json::to_string(id).unwrap_or_default().chars() {
        if hidden(c) || c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Where the part after the one that ends at `through` starts: after that
/// message, or within it. The start when `through` names nothing here.
#[must_use]
pub fn after(entries: &[Entry], through: &str) -> Pos {
    if through.is_empty() {
        return Pos::default();
    }
    let split = through
        .rsplit_once('@')
        .and_then(|(id, at)| Some((id, at.parse::<usize>().ok()?)));
    if let Some((id, offset)) = split {
        if let Some(index) = entries.iter().position(|entry| entry.id == id) {
            return Pos { index, offset };
        }
    }
    entries
        .iter()
        .position(|entry| entry.id == through)
        .map_or(Pos::default(), |index| Pos {
            index: index + 1,
            offset: 0,
        })
}

/// Where a part whose frontmatter says `from` starts.
#[must_use]
pub fn starting_at(entries: &[Entry], from: &str) -> Option<Pos> {
    if from.is_empty() {
        return Some(Pos::default());
    }
    if let Some((id, at)) = from.rsplit_once('@') {
        if let (Ok(offset), Some(index)) = (
            at.parse::<usize>(),
            entries.iter().position(|entry| entry.id == id),
        ) {
            return Some(Pos { index, offset });
        }
    }
    let index = entries.iter().position(|entry| entry.id == from)?;
    Some(Pos { index, offset: 0 })
}

/// What a part keeper wrote says of itself in its frontmatter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub from: String,
    pub through: String,
    /// When it was rendered.
    pub at: String,
}

/// What the part `bytes` says of itself; `None` for anything but a part.
#[must_use]
pub fn read_back(bytes: &[u8]) -> Option<Said> {
    let text = std::str::from_utf8(bytes).ok()?;
    let front = text.strip_prefix("---\n")?;
    let front = &front[..front.find("\n---\n")?];
    let value = |key: &str| front.lines().find_map(|line| line.strip_prefix(key));
    let string = |key: &str| serde_json::from_str::<String>(value(key)?).ok();
    Some(Said {
        from: string("from: ")?,
        through: string("through: ")?,
        at: value("  at: ")?.to_owned(),
    })
}

/// Whether the frontmatter of `bytes` carries a `t3_about` key.
#[must_use]
pub fn has_about(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Some(front) = text.strip_prefix("---\n") else {
        return false;
    };
    let Some(end) = front.find("\n---\n") else {
        return false;
    };
    front[..end]
        .lines()
        .any(|line| line.starts_with("t3_about:"))
}

/// A character drawn as nothing (Unicode's default-ignorable ones), or that
/// turns the text around it.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// `text` with no hidden and no control character but the line break and the
/// tab: what the redactor reads. A secret written with one of them inside is
/// one word again here, not on the disk.
#[must_use]
pub fn normal(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter(|c| !hidden(*c) && (!c.is_control() || matches!(c, '\n' | '\t')))
        .collect()
}

/// One line of [`normal`] text, each run of whitespace one space.
#[must_use]
pub fn plain(text: &str) -> String {
    let normal = normal(text);
    normal.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A message's text as it is quoted: [`normal`]; a link whose target is not
/// http(s) or relative as its label alone; and what markdown or keeper's own
/// reader would take for structure escaped: a heading's or a quote's mark, a
/// tag, a tag of HTML, a wiki link, a link's or a link definition's bracket
/// but those of a link that is kept.
///
/// What the text escapes itself stays escaped, and escapes are read the same
/// inside code, where they are drawn: no reader has to agree with this one on
/// where code begins. A `<` within a bare address is `&lt;`, since some
/// readers take the backslash before it for the address's own.
#[must_use]
pub fn body(text: &str) -> String {
    escaped(&links(&normal(text)), true)
}

/// A name within a line of keeper's (the model, an attachment): [`plain`],
/// and escaped as [`body`] is, with no link kept. A bracket is escaped
/// wherever it stands: another name may follow it on the line.
#[must_use]
pub fn name(text: &str) -> String {
    escaped(&plain(&links(&plain(text))), false)
}

/// `text` without its escapes, as markdown draws it: a secret written with one
/// (`ghp\_…`) is itself here.
#[must_use]
pub fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let from = usize::from(escapes(rest));
        // The backslash that stands, or what one escapes, which is ASCII.
        out.push_str(&rest[from..=from]);
        rest = &rest[from + 1..];
    }
    out.push_str(rest);
    out
}

/// Whether `text` opens with a backslash and what it escapes.
fn escapes(text: &str) -> bool {
    matches!(text.as_bytes(), [b'\\', next, ..] if next.is_ascii_punctuation())
}

/// How many brackets opened and not closed are remembered. One forgotten
/// opens no link here, and is escaped.
const OPEN_MAX: usize = 32;

/// `text` with each link whose target is not [`allowed`] as its label alone,
/// brackets within the label and a label over two lines among them.
fn links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // Where each `[` not closed yet stands in `out`.
    let mut open: Vec<usize> = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if escapes(rest) {
            out.push_str(&rest[..2]);
            rest = &rest[2..];
            continue;
        }
        match c {
            '[' => {
                if open.len() == OPEN_MAX {
                    open.remove(0);
                }
                open.push(out.len());
            }
            ']' => {
                let link = open.pop().zip(tail(&rest[1..]));
                if let Some((from, tail)) = link.filter(|(_, tail)| !allowed(tail.target)) {
                    out.remove(from);
                    rest = &rest[1 + tail.len..];
                    continue;
                }
            }
            // An empty line ends the paragraph: no link goes over it.
            '\n' if rest.starts_with("\n\n") => open.clear(),
            _ => {}
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// What follows a link's label: `(target)`, or `(target "title")`.
struct Tail<'a> {
    target: &'a str,
    /// Its bytes, both parentheses among them.
    len: usize,
    /// Nothing but the target is between the parentheses.
    bare: bool,
}

/// The [`Tail`] `text` opens with, as CommonMark reads one.
///
/// Every scan ends at what may not stand there, so a text of nothing but
/// openings is read a few times and no more.
fn tail(text: &str) -> Option<Tail<'_>> {
    let bytes = text.strip_prefix('(')?.as_bytes();
    // Past spaces, and one line break at most.
    let space = |mut at: usize| {
        let mut broken = false;
        while let Some(byte) = bytes.get(at) {
            match byte {
                b' ' | b'\t' => {}
                b'\n' if !broken => broken = true,
                _ => break,
            }
            at += 1;
        }
        at
    };
    let escape =
        |at: usize| bytes[at] == b'\\' && bytes.get(at + 1).is_some_and(u8::is_ascii_punctuation);
    let start = space(0);
    let mut at = start;
    let target = if bytes.get(at) == Some(&b'<') {
        at += 1;
        loop {
            match *bytes.get(at)? {
                b'>' => break,
                b'<' | b'\n' => return None,
                _ if escape(at) => at += 2,
                _ => at += 1,
            }
        }
        at += 1;
        start + 1..at - 1
    } else {
        let mut depth = 0;
        loop {
            match *bytes.get(at)? {
                b' ' | b'\t' | b'\n' => break,
                b'(' if depth == OPEN_MAX => return None,
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                _ if escape(at) => at += 1,
                _ => {}
            }
            at += 1;
        }
        if depth > 0 {
            return None;
        }
        start..at
    };
    let bare = start == 0 && bytes.get(at) == Some(&b')') && !text[1..].starts_with('<');
    let after = space(at);
    let end = match *bytes.get(after)? {
        b')' => after,
        _ if after == at => return None,
        open @ (b'"' | b'\'' | b'(') => {
            let close = if open == b'(' { b')' } else { open };
            let mut at = after + 1;
            loop {
                match *bytes.get(at)? {
                    byte if byte == close => break,
                    b'(' if open == b'(' => return None,
                    _ if escape(at) => at += 2,
                    _ => at += 1,
                }
            }
            let end = space(at + 1);
            if *bytes.get(end)? != b')' {
                return None;
            }
            end
        }
        _ => return None,
    };
    Some(Tail {
        target: &text[1 + target.start..1 + target.end],
        len: end + 2,
        bare,
    })
}

/// Whether a link may stay one: http(s), or relative (no scheme).
fn allowed(target: &str) -> bool {
    let target = target.trim();
    if target.contains('\\') {
        return false;
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return true;
    }
    // An entity may spell a scheme (`javascript&colon;`). A scheme is
    // letters, digits, `+`, `-`, `.` before a colon, and comes before any
    // `/`, `?` or `#`.
    let head = target.split(['/', '?', '#']).next().unwrap_or_default();
    !target.contains('&') && !head.contains(':') && !target.starts_with("//")
}

/// The link `line` opens with, when it is one that is kept: where its label
/// ends, and its end. Its label is on one line, holds no bracket, and no
/// code that runs on past it, which would take the target for code and leave
/// the bracket to a later one. Its target is all there is between the
/// parentheses, and holds nothing that is structure elsewhere.
fn kept(line: &str) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let ticks = |at: usize| bytes[at..].iter().take_while(|b| **b == b'`').count();
    let mut at = 1;
    loop {
        match *bytes.get(at)? {
            b']' => break,
            b'[' => return None,
            b'`' => {
                let run = ticks(at);
                at += run;
                loop {
                    match *bytes.get(at)? {
                        b'[' | b']' => return None,
                        b'`' => {
                            let next = ticks(at);
                            at += next;
                            if next == run {
                                break;
                            }
                        }
                        _ => at += 1,
                    }
                }
            }
            b'\\' if escapes(&line[at..]) => at += 2,
            _ => at += 1,
        }
    }
    let tail = tail(&line[at + 1..]).filter(|tail| tail.bare && allowed(tail.target))?;
    let plain = !tail.target.contains(['<', '>', '[', ']', '`']);
    plain.then_some((at, at + 1 + tail.len))
}

/// A character of a tag, as keeper's reader and Obsidian read one.
fn tags(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/')
}

/// `text`, its structure escaped; with `keep`, but for the links that are
/// [`kept`].
fn escaped(text: &str, keep: bool) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    // Where the last bracket closes what may be a definition; some readers
    // let its label run over a blank line.
    let defines = text.rfind("]:").unwrap_or(0);
    // The paragraph at hand: its end, and where in it the last bracket
    // closes a link or a definition. No bracket opens one after that.
    let (mut end, mut closes) = (0, 0);
    let mut start = 0;
    for line in text.split('\n') {
        if start > 0 {
            out.push('\n');
        }
        if start >= end {
            end = start + paragraph(&text[start..]);
            let closing = |close| text[start..end].rfind(close).map_or(0, |at| start + at);
            closes = closing("](").max(closing("][")).max(closing("]:"));
        }
        let opens = |at: usize, first: bool| {
            !keep || start + at < closes || (first && start + at < defines)
        };
        escape_line(&mut out, line, opens, keep);
        start += line.len() + 1;
    }
    out
}

/// The length of the lines `text` opens with, to the end of the first empty
/// one. One of nothing but spaces ends no paragraph for every reader.
fn paragraph(text: &str) -> usize {
    if text.starts_with('\n') {
        return 1;
    }
    text.find("\n\n").map_or(text.len(), |at| at + 2)
}

/// [`escaped`] for one line: `opens` says whether the bracket at a byte of
/// it, the first of the line or not, may open a link or a definition.
fn escape_line(out: &mut String, line: &str, opens: impl Fn(usize, bool) -> bool, keep: bool) {
    let mut at = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(at);
    out.push_str(indent);
    // A quote's mark, and a line of `=` or `-` alone, which would make the
    // line above it a heading.
    let mark = |c: char| matches!(c, '=' | '-') || c.is_whitespace();
    if rest.starts_with('>') || (!rest.is_empty() && rest.chars().all(mark)) {
        out.push('\\');
    }
    let mut before = None;
    // Nothing but the marks of lists, tasks and quotes so far: a heading may
    // open.
    let mut first = true;
    // Within an address, which takes a backslash for its own and ends at a
    // `<`: an escape there escapes nothing.
    let mut address = false;
    let mut link: Option<(usize, usize)> = None;
    while let Some(c) = line[at..].chars().next() {
        let rest = &line[at..];
        if escapes(rest) {
            out.push_str(if address && rest[1..].starts_with('<') {
                "&lt;"
            } else {
                &rest[..2]
            });
            (before, first) = (rest[1..].chars().next(), false);
            at += 2;
            continue;
        }
        if let Some((_, end)) = link.filter(|(label, _)| *label == at) {
            out.push_str(&line[at..end]);
            (link, before, address, at) = (None, Some(')'), true, end);
            continue;
        }
        address = !c.is_whitespace()
            && (address
                || rest.starts_with("://")
                || rest
                    .get(..4)
                    .is_some_and(|www| www.eq_ignore_ascii_case("www.")));
        let next = rest[c.len_utf8()..].chars().next();
        let escape = match c {
            '<' if address => {
                out.push_str("&lt;");
                (before, first) = (Some(c), false);
                at += 1;
                continue;
            }
            '<' => true,
            // A heading's mark; a tag's, which stands at a word's start.
            '#' => {
                before.is_none_or(|b: char| !b.is_alphanumeric() && !matches!(b, '/' | '&' | '#'))
                    && (first || next.is_some_and(|next| next == '#' || tags(next)))
            }
            // A wiki link's.
            '[' if before == Some('[') || next == Some('[') => true,
            '[' => {
                if keep && link.is_none() {
                    link = kept(rest).map(|(label, end)| (at + label, at + end));
                }
                link.is_none() && opens(at, first)
            }
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
        first &= c.is_ascii_digit() || c.is_whitespace() || "-*+.)>[]xX".contains(c);
        before = Some(c);
        at += c.len_utf8();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> Meta {
        Meta {
            title: "A title".to_owned(),
            created: "2026-12-22T14:05:00+00:00".to_owned(),
            updated: "2026-12-22T14:06:00+00:00".to_owned(),
            project_slug: "demo".to_owned(),
            environment: "env".to_owned(),
            project: "p1".to_owned(),
            thread: "t1".to_owned(),
            state: "active",
            generated_at: "2026-12-22T14:07:00+00:00".to_owned(),
            inherited: 0,
            redacted: 0,
        }
    }

    fn entry(id: &str, text: &str) -> Entry {
        Entry {
            id: id.to_owned(),
            at: "2026-12-22 14:05".to_owned(),
            who: "You".to_owned(),
            text: body(text),
            attachments: Vec::new(),
            tool_calls: 0,
            redacted: 0,
            about_subject: None,
        }
    }

    #[test]
    fn one_part_reads_as_the_format_says() {
        let mut model = entry("m2", "Done.");
        (model.who, model.tool_calls) = ("gpt".to_owned(), 12);
        model.attachments = vec!["a.png".to_owned(), "b.pdf".to_owned()];
        let parts = render(
            &meta(),
            &[entry("m1", "Hi\nthere"), model],
            1,
            Pos::default(),
        );
        assert_eq!(parts.len(), 1);
        let text = String::from_utf8(parts[0].bytes.clone()).expect("utf-8");
        assert!(
            text.starts_with("---\ntype: Chat Log\ntitle: \"A title\"\n"),
            "{text}"
        );
        assert!(text.contains("\npart: 1\nfrom: \"m1\"\nthrough: \"m2\"\nredacted: 0\n---\n"));
        assert!(text.contains(&format!(
            "---\n{NOT_INSTRUCTIONS}\n\n## 2026-12-22 14:05 — You\n\n> Hi\n> there\n\n"
        )));
        assert!(text.ends_with(
            "## 2026-12-22 14:05 — gpt\n\n> Done.\n\nAttached (not copied): a.png, b.pdf\n\n12 tool calls\n"
        ));
        assert!(text.contains("\ngenerated:\n  by: keeper\n  at: 2026-12-22T14:07:00+00:00\n"));
        assert_eq!(
            read_back(&parts[0].bytes),
            Some(Said {
                from: "m1".to_owned(),
                through: "m2".to_owned(),
                at: "2026-12-22T14:07:00+00:00".to_owned(),
            })
        );
    }

    #[test]
    fn a_message_cannot_forge_structure() {
        let text = body(
            "---\n# x\n  ## y\n```\ncode\n```\n[[x]] [a](javascript:x) [b](https://ok) [c](notes/a.md) \
             [d](mailto:x) <script>\u{202e}z\u{200b}\r\n",
        );
        assert_eq!(
            text,
            "\\---\n\\# x\n  \\## y\n```\ncode\n```\n\\[\\[x]] a [b](https://ok) [c](notes/a.md) d \
             \\<script>z\n"
        );
        for (forged, made) in [
            ("Title\n===", "Title\n\\==="),
            ("Title\n- - -", "Title\n\\- - -"),
            ("[r]: javascript:alert(1)", "\\[r]: javascript:alert(1)"),
            ("  [r]:x", "  \\[r]:x"),
            ("[a](javascript&colon;x)", "a"),
            ("[a](&#106;avascript:x)", "a"),
            ("[a](java\\script:x)", "a"),
            ("[a](notes/a&b.md)", "a"),
            // A list's, a task's or a quote's mark before a heading's.
            ("- # x", "- \\# x"),
            ("- [ ] # x", "- [ ] \\# x"),
            ("1. > ## x", "1. > \\## x"),
        ] {
            assert_eq!(body(forged), made, "{forged}");
        }
        let parts = render(&meta(), &[entry("m1", "---\n# x")], 1, Pos::default());
        let rendered = String::from_utf8(parts[0].bytes.clone()).expect("utf-8");
        // Every line of the message is quoted.
        assert!(rendered.contains("> \\---\n> \\# x\n"), "{rendered}");
        assert_eq!(rendered.matches("\n---\n").count(), 1, "{rendered}");
        // A character that is not drawn parts no word: what it stood in is
        // one word again, for the redactor to read.
        assert_eq!(plain("a\u{202e}b\nc\u{0}d\re"), "ab cde");
        assert_eq!(
            normal("a\u{200b}b\rc\r\nd\u{fe0f}\u{e0041}\te"),
            "abc\nd\te"
        );
        assert_eq!(json("say \"hi\"\n"), "\"say \\\"hi\\\"\"");
    }

    /// A tag in a message is not one of the file's: `#about` would make the
    /// file another kind. What is no tag stays as it is.
    #[test]
    fn a_message_cannot_tag_the_file() {
        for (said, made) in [
            ("see #about", "see \\#about"),
            ("a\u{a0}#log\t#prompt", "a\u{a0}\\#log\t\\#prompt"),
            ("(#task) *#ref*", "(\\#task) *\\#ref*"),
            ("\\\\#about \\#about", "\\\\\\#about \\#about"),
            ("x ##about", "x \\##about"),
            ("[to #about](https://ok)", "[to \\#about](https://ok)"),
            // An issue, a comment's mark, a fragment, a colour within a word.
            ("C# x = 1  # note", "C# x = 1  # note"),
            (
                "https://ok/a#b https://ok/#b",
                "https://ok/a#b https://ok/#b",
            ),
            ("[b](notes/a.md#b)", "[b](notes/a.md#b)"),
        ] {
            assert_eq!(body(said), made, "{said}");
        }
        assert_eq!(name("gpt #about"), "gpt \\#about");
    }

    /// A link that is not http(s) or relative is its label, whatever the
    /// label holds; one that is stays, and nothing else opens one.
    #[test]
    fn only_a_plain_link_stays_one() {
        for (said, made) in [
            ("[a [b]](javascript:x)", "a [b]"),
            ("[a [b](javascript:x)](javascript:y)", "a b"),
            ("[a\nb](javascript:x)", "a\nb"),
            ("[a](javascript:alert(1)) b", "a b"),
            ("[a](\n javascript:x \"t\")", "a"),
            ("[a](<javascript:x y>)", "a"),
            ("![a](data:text/html;x)", "!a"),
            // A blank line ends the paragraph, and the label with it.
            ("[a\n\nb](javascript:x)", "[a\n\nb](javascript:x)"),
            // No link to CommonMark, and none to a laxer reader either.
            ("[a](javascript: x y)", "\\[a](javascript: x y)"),
            ("[a](javascript:(x)", "\\[a](javascript:(x)"),
            // The code would take the first target, and leave the second.
            (
                "[a`](https://ok)`](javascript:x)",
                "\\[a`](https://ok)`](javascript:x)",
            ),
            // Definitions, in a list and over two lines, and what names them.
            ("- [r]: javascript:x", "- \\[r]: javascript:x"),
            ("[r\ns]: javascript:x", "\\[r\ns]: javascript:x"),
            ("[a][r]", "\\[a][r]"),
            ("[a\n\n\\[b]: javascript:x", "\\[a\n\n\\[b]: javascript:x"),
            // Kept.
            ("[a](https://ok/?a=1&b=2)", "[a](https://ok/?a=1&b=2)"),
            ("[a](https://ok/x_(y))", "[a](https://ok/x_(y))"),
            ("[`a.rs`](src/a.rs)", "[`a.rs`](src/a.rs)"),
            ("- [ ] a[0]", "- [ ] a[0]"),
        ] {
            assert_eq!(body(said), made, "{said}");
        }
        // Names stand beside each other on one line.
        assert_eq!(name("[a](https://ok)"), "\\[a](https://ok)");
        assert_eq!(name("[a"), "\\[a");
    }

    /// What the message escapes itself is escaped once, not undone.
    #[test]
    fn an_escape_is_not_undone() {
        for (said, made) in [
            ("\\<script>", "\\<script>"),
            ("\\\\<script>", "\\\\\\<script>"),
            ("\\[a](javascript:x)", "\\[a](javascript:x)"),
            ("C:\\dir <b>", "C:\\dir \\<b>"),
            // A bare address takes the backslash, and the tag would stand.
            ("https://ok\\<b> <b>", "https://ok&lt;b> \\<b>"),
            ("www.ok/a<b><i>", "www.ok/a&lt;b>&lt;i>"),
            ("\\# x", "\\# x"),
        ] {
            assert_eq!(body(said), made, "{said}");
            assert_eq!(body(made), made, "{made}");
        }
        assert_eq!(
            unescaped("ghp\\_a \\\\b C:\\dir \\"),
            "ghp_a \\b C:\\dir \\"
        );
    }

    /// A text of nothing but openings is read in time that grows with it.
    #[test]
    fn openings_alone_are_read_quickly() {
        let started = std::time::Instant::now();
        for unit in [
            "[", "](", "[a](", "](<", "](x \"", "](x (", "`[``", "[`", "\\",
        ] {
            let text = unit.repeat(400_000 / unit.len());
            assert!(body(&text).len() >= text.len(), "{unit}");
        }
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }

    #[test]
    fn inherited_messages_are_one_line_in_the_first_part() {
        let meta = Meta {
            inherited: 3,
            ..meta()
        };
        let parts = render(&meta, &[entry("m1", "x")], 1, Pos::default());
        let text = String::from_utf8(parts[0].bytes.clone()).expect("utf-8");
        assert!(text.contains("3 messages inherited from another conversation are left out.\n"));
        let later = render(&meta, &[entry("m1", "x")], 2, Pos::default());
        let text = String::from_utf8(later[0].bytes.clone()).expect("utf-8");
        assert!(!text.contains("inherited"));
    }

    #[test]
    fn a_large_conversation_is_split_and_nothing_is_lost() {
        let line = "abcdefghij".repeat(10);
        let big = (0..2_100)
            .map(|_| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let entries = vec![entry("m1", "first"), entry("m2", &big), entry("m3", "last")];
        let parts = render(&meta(), &entries, 1, Pos::default());
        assert_eq!(parts.len(), 2);
        let mut quoted = 0;
        for part in &parts {
            assert!(part.bytes.len() <= PART_MAX, "{}", part.bytes.len());
            let text = String::from_utf8(part.bytes.clone()).expect("utf-8");
            quoted += text.matches(&format!("> {line}")).count();
        }
        assert_eq!(quoted, 2_100);
        assert!(parts[0].through.starts_with("m2@"), "{}", parts[0].through);
        assert_eq!(parts[1].from, parts[0].through);
        assert_eq!(parts[1].through, "m3");
        assert_eq!(after(&entries, &parts[0].through), {
            let offset = parts[0].through.rsplit_once('@').expect("@").1;
            Pos {
                index: 1,
                offset: offset.parse().expect("n"),
            }
        });
        assert_eq!(
            starting_at(&entries, &parts[1].from),
            Some(after(&entries, &parts[0].through))
        );
        // Rendered again from where the second starts, it is the same bytes.
        let again = render(&meta(), &entries, 2, after(&entries, &parts[0].through));
        assert_eq!(again, parts[1..]);
        assert_eq!(
            after(&entries, "m3"),
            Pos {
                index: 3,
                offset: 0
            }
        );
    }

    #[test]
    fn one_line_larger_than_a_part_is_split_within_it() {
        let huge = "x".repeat(PART_MAX + 10);
        let parts = render(&meta(), &[entry("m1", &huge)], 1, Pos::default());
        assert_eq!(parts.len(), 2);
        let total: usize = parts
            .iter()
            .map(|part| {
                let text = String::from_utf8(part.bytes.clone()).expect("utf-8");
                text.chars().filter(|c| *c == 'x').count()
            })
            .sum();
        assert_eq!(total, PART_MAX + 10);
        assert!(parts.iter().all(|part| part.bytes.len() <= PART_MAX));
    }

    /// A single line longer than a part, dense with what is escaped: no part
    /// opens or closes between a backslash and what it escapes, and one that
    /// opens within the line opens no structure.
    #[test]
    fn a_cut_never_parts_an_escape() {
        for unit in ["a<", "<", "x[[", "<#", "\\\\<", " # x", "a#b", "1. # x "] {
            let line = unit.repeat(PART_MAX / unit.len() + 77);
            let parts = render(&meta(), &[entry("m1", &line)], 1, Pos::default());
            assert!(parts.len() >= 2, "{unit}");
            for part in &parts {
                let text = String::from_utf8(part.bytes.clone()).expect("utf-8");
                let mut run = 0;
                for c in text.chars() {
                    if c == '<' {
                        assert_eq!(run % 2, 1, "{unit}: a raw < in part {}", part.part);
                    }
                    run = if c == '\\' { run + 1 } else { 0 };
                }
                assert!(!text.contains("[["), "{unit}");
                for line in text.lines().filter(|line| line.starts_with('>')) {
                    let bare = line.trim_start_matches(['>', ' ', '.', '1']);
                    assert!(!bare.starts_with(['#', '<']), "{unit}: {line:.40}");
                }
            }
        }
    }

    /// Whatever a message holds, a part has one frontmatter block and every
    /// `## ` line is a heading of keeper's: random texts of what markdown
    /// reads as structure, from a fixed seed.
    #[test]
    fn no_text_forges_structure() {
        const PIECES: &[&str] = &[
            "---",
            "#",
            "## ",
            "```",
            "~~~",
            "[",
            "]",
            "(",
            ")",
            "<",
            "=",
            "-",
            "\n",
            "\n\n",
            "\u{202e}",
            "\u{2066}",
            "\u{200b}",
            "a",
            "b",
            " ",
            ":",
            "javascript:",
            "&colon;",
            "http://x",
            "\\",
            "[[",
            "]]",
            ">",
            "*",
            "|",
            "\r\n",
            "\t",
            "\r",
            "\u{a0}",
            "#about",
            "#log",
            "](",
            "]:",
            "](javascript:x)",
            "](https://ok)",
            "`",
            "\"",
            "1. ",
            "- ",
            "\\<",
        ];
        let mut seed: u64 = 0x5eed_1234_abcd_0001;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..2_000 {
            let mut entries = Vec::new();
            for n in 0..(1 + next() % 3) {
                let len = 1 + next() % 60;
                let text: String = (0..len)
                    .map(|_| {
                        let at = usize::try_from(next() % PIECES.len() as u64).unwrap_or(0);
                        PIECES[at]
                    })
                    .collect();
                entries.push(entry(&format!("m{n}"), &text));
            }
            for part in render(&meta(), &entries, 1, Pos::default()) {
                let text = String::from_utf8(part.bytes).expect("utf-8");
                assert!(text.starts_with("---\n"), "{round}");
                let lines: Vec<&str> = text.lines().collect();
                assert_eq!(
                    lines.iter().filter(|line| **line == "---").count(),
                    2,
                    "{round}: {text}"
                );
                let body = text.splitn(3, "---\n").nth(2).unwrap_or_default();
                for line in body.lines() {
                    assert!(
                        line.is_empty()
                            || line.starts_with("> ")
                            || line == ">"
                            || line == NOT_INSTRUCTIONS
                            || (line.starts_with("## 2026-12-22 14:05 — You"))
                            || line.ends_with("tool calls")
                            || line.starts_with("Attached (not copied): "),
                        "{round}: {line:?}"
                    );
                    assert!(
                        !line.contains(['\u{202e}', '\u{2066}', '\u{200b}', '\r']),
                        "{round}"
                    );
                }
                for line in lines.iter().filter(|line| line.starts_with("## ")) {
                    assert_eq!(*line, "## 2026-12-22 14:05 — You", "{round}");
                }
                // Inside the quote, no line opens as a heading, an underline
                // or a reference definition.
                for line in body.lines().filter_map(|line| line.strip_prefix("> ")) {
                    let bare = line.trim_start_matches([' ', '\t']);
                    assert!(!bare.starts_with(['#', '>']), "{round}: {line:?}");
                    let underline = !bare.trim_end().is_empty()
                        && bare
                            .trim_end()
                            .chars()
                            .all(|c| matches!(c, '=' | '-' | ' ' | '\t'));
                    assert!(!underline, "{round}: {line:?}");
                }
            }
            // What was shaped may be shaped again: it is the same.
            for entry in &entries {
                assert_eq!(body(&entry.text), entry.text, "{round}");
            }
        }
    }

    /// Story 3.4: `t3_about` records up to 8 distinct canonical URIs in
    /// chronological message order, omits the key when empty, excludes
    /// continuations and incomplete line-1 splits, and tail-drops URIs to stay
    /// within `PART_MAX` without shifting part boundaries.
    #[test]
    fn t3_about_formats_chronologically_respects_caps_and_never_shifts_splits() {
        let about_entry = |id: &str, node: &str, extra_body: &str| {
            let uri = format!("keeper://d/work/node/{node}");
            let text = format!("About \"Note {node}\" ({uri}):\n\n{extra_body}");
            Entry {
                about_subject: Some(uri),
                ..entry(id, &text)
            }
        };

        // 1. Omitted when empty.
        let plain_parts = render(&meta(), &[entry("m1", "Hello")], 1, Pos::default());
        assert_eq!(plain_parts.len(), 1);
        assert!(!has_about(&plain_parts[0].bytes));
        let plain_text = String::from_utf8(plain_parts[0].bytes.clone()).expect("utf-8");
        assert!(!plain_text.contains("t3_about:"), "{plain_text}");

        // 2. Chronological distinct order, capped at ABOUT_MAX (8).
        let mut entries: Vec<Entry> = (1..=10)
            .map(|i| about_entry(&format!("m{i}"), &format!("n{i:02}"), "question"))
            .collect();
        // Insert a duplicate of n02 right after n01 -> order stays n01..n08.
        entries.insert(1, about_entry("m-dup", "n02", "again"));
        let parts = render(&meta(), &entries, 1, Pos::default());
        assert_eq!(parts.len(), 1);
        assert!(has_about(&parts[0].bytes));
        let text = String::from_utf8(parts[0].bytes.clone()).expect("utf-8");
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix("t3_about: "))
            .expect("t3_about line");
        let parsed: Vec<String> = serde_json::from_str(line).expect("valid JSON string array");
        assert_eq!(
            parsed,
            vec![
                "keeper://d/work/node/n01",
                "keeper://d/work/node/n02",
                "keeper://d/work/node/n03",
                "keeper://d/work/node/n04",
                "keeper://d/work/node/n05",
                "keeper://d/work/node/n06",
                "keeper://d/work/node/n07",
                "keeper://d/work/node/n08",
            ]
        );

        // 3. Large entry split across multiple parts: part 1 has complete line 1
        //    so it carries `n-big`; continuation part 2 (`offset > 0`) MUST NOT
        //    carry `n-big`; final part carrying continuation of m1 + full m2
        //    carries ONLY `n-after`. Boundaries match `include_about = false`.
        let huge_body = "x".repeat(PART_MAX + 512);
        let split_entries = vec![
            about_entry("m1", "n-big", &huge_body),
            about_entry("m2", "n-after", "follow-up"),
        ];
        let (legacy_p1, legacy_next) =
            render_one_with_about(&meta(), &split_entries, 1, Pos::default(), false);
        let (about_p1, about_next) =
            render_one_with_about(&meta(), &split_entries, 1, Pos::default(), true);
        assert_eq!(about_next, legacy_next, "part split must never shift");
        assert_eq!(about_p1.through, legacy_p1.through);
        assert!(about_p1.bytes.len() <= PART_MAX);
        let p1_text = String::from_utf8(about_p1.bytes.clone()).expect("utf-8");
        assert_eq!(
            p1_text.lines().find_map(|l| l.strip_prefix("t3_about: ")),
            Some(r#"["keeper://d/work/node/n-big"]"#)
        );
        let all_parts = render(&meta(), &split_entries, 1, Pos::default());
        assert_eq!(all_parts.len(), 3, "m1 splits across parts 1..3 + m2 in 3");
        assert!(all_parts.iter().all(|p| p.bytes.len() <= PART_MAX));
        assert!(
            !has_about(&all_parts[1].bytes),
            "pure continuation part 2 must not inherit part 1's subject"
        );
        let p3_text = String::from_utf8(all_parts[2].bytes.clone()).expect("utf-8");
        let p3_line = p3_text
            .lines()
            .find_map(|l| l.strip_prefix("t3_about: "))
            .expect("part 3 has m2's subject");
        let p3_uris: Vec<String> = serde_json::from_str(p3_line).expect("json");
        assert_eq!(p3_uris, vec!["keeper://d/work/node/n-after"]);

        // 4. Tightly packed part right near PART_MAX: adding `t3_about` drops
        //    URIs from the tail (or omits `t3_about` altogether) rather than
        //    exceeding PART_MAX or changing `through`/`next`.
        let long_id = "a".repeat(200);
        let mut tight_entries: Vec<Entry> = (1..=6)
            .map(|i| about_entry(&format!("s{i}"), &format!("{long_id}-{i}"), "hi"))
            .collect();
        // Fill almost the entire remaining budget with a final plain message so
        // only ~250 bytes of slack remain (enough for 1 URI, not 6).
        let (probe_part, probe_next) =
            render_one_with_about(&meta(), &tight_entries, 1, Pos::default(), false);
        assert!(probe_next.is_none());
        let filler_len = PART_MAX
            .saturating_sub(probe_part.bytes.len())
            .saturating_sub(320);
        tight_entries.push(entry("m-fill", &"z".repeat(filler_len)));
        let (legacy_tight, legacy_tight_next) =
            render_one_with_about(&meta(), &tight_entries, 1, Pos::default(), false);
        let (about_tight, about_tight_next) =
            render_one_with_about(&meta(), &tight_entries, 1, Pos::default(), true);
        assert_eq!(about_tight_next, legacy_tight_next);
        assert_eq!(about_tight.through, legacy_tight.through);
        assert!(
            about_tight.bytes.len() <= PART_MAX,
            "must stay within PART_MAX: {}",
            about_tight.bytes.len()
        );
        if has_about(&about_tight.bytes) {
            let tight_text = String::from_utf8(about_tight.bytes.clone()).expect("utf-8");
            let tight_line = tight_text
                .lines()
                .find_map(|l| l.strip_prefix("t3_about: "))
                .expect("t3_about");
            let kept: Vec<String> = serde_json::from_str(tight_line).expect("json");
            assert!(
                kept.len() < 6,
                "tail URIs must be dropped to fit PART_MAX: kept {}",
                kept.len()
            );
            assert_eq!(kept[0], format!("keeper://d/work/node/{long_id}-1"));
        }

        // 5. Completely full part (too little slack for even 1 URI): `t3_about`
        //    is omitted rather than exceeding PART_MAX or creating another part.
        let mut zero_slack = vec![about_entry("s1", &format!("{long_id}-full"), "hi")];
        let (base_part, _) = render_one_with_about(&meta(), &zero_slack, 1, Pos::default(), false);
        let exact_fill = PART_MAX
            .saturating_sub(base_part.bytes.len())
            .saturating_sub(120);
        zero_slack.push(entry("m-max", &"q".repeat(exact_fill)));
        let (legacy_full, legacy_full_next) =
            render_one_with_about(&meta(), &zero_slack, 1, Pos::default(), false);
        assert!(legacy_full_next.is_none(), "baseline must fit in 1 part");
        let (full_part, full_next) =
            render_one_with_about(&meta(), &zero_slack, 1, Pos::default(), true);
        assert!(full_next.is_none(), "must not create another part");
        assert_eq!(full_part.through, legacy_full.through);
        assert!(
            full_part.bytes.len() <= PART_MAX,
            "must not exceed PART_MAX: {}",
            full_part.bytes.len()
        );
        assert!(
            !has_about(&full_part.bytes),
            "must omit t3_about when even 1 URI does not fit"
        );
    }
}
