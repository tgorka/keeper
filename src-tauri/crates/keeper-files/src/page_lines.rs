//! What changed between two versions of a Keeperbook page (`*.page.html`, `docs/keeperbook.md`),
//! told in whole lines.
//!
//! A page has one element on one line. A comparison letter by letter finds likeness between two
//! strokes that have nothing to do with each other, and tells "this one removed, that one written
//! beside it" as an edit of the one into the other. Somebody else's removal of the first then
//! takes letters out of the second. Here a line is compared with nothing but itself, and letters
//! are compared only between two versions of the same text box.
//!
//! It is asked only where two texts are all there is. A late edit is brought up to date from its
//! own splices. The window's twin is `src/lib/keeperbook/page-diff.ts`.

use std::collections::{HashMap, HashSet};

use crate::live_editor::{common_affix, myers_diff_u32, push_op, TextOp, TokenEdit};

/// The end of a page's file name.
pub(crate) const PAGE_SUFFIX: &str = ".page.html";

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn insert(text: &str) -> TextOp {
    TextOp::Insert(text.encode_utf16().collect())
}

/// The value of `name` in the tag that opens `line`.
fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let tag = &line[..line.find('>')?];
    let mut from = 0;
    while let Some(at) = tag[from..].find(name) {
        let start = from + at;
        let rest = &tag[start + name.len()..];
        if tag[..start].ends_with(' ') {
            if let Some(value) = rest.strip_prefix("=\"") {
                return value.split('"').next();
            }
        }
        from = start + name.len();
    }
    None
}

/// The id of the text box a line consists of, if it is nothing else: a box, an older copy of
/// one, or what one that moved left behind.
fn box_of(line: &str) -> Option<&str> {
    let body = line.strip_suffix('\n').unwrap_or(line);
    if !body.starts_with("<div ") || !body.ends_with("</div>") || body.matches("<div").count() != 1
    {
        return None;
    }
    let kind = attribute(body, "class")?.split(' ').next()?;
    matches!(kind, "t" | "u" | "v")
        .then(|| attribute(body, "id"))
        .flatten()
}

/// A name for each line, no name twice: a closing line belongs to its band, a box is known by
/// its id, anything else by its text.
fn names(lines: &[&str]) -> Vec<(usize, String)> {
    let mut times: HashMap<String, usize> = HashMap::new();
    let mut band = "";
    lines
        .iter()
        .map(|line| {
            let name = if let Some(id) = box_of(line) {
                format!("box {id}")
            } else if line.trim_end() == "</section>" {
                format!("end of {band}")
            } else {
                if line.starts_with("<section ") {
                    band = attribute(line, "id").unwrap_or_default();
                }
                (*line).to_owned()
            };
            let time = times.entry(name.clone()).or_insert(0);
            *time += 1;
            (*time, name)
        })
        .collect()
}

/// The longest run of names that stand in both versions in the same order, as pairs of indices.
fn anchors(old: &[(usize, String)], next: &[(usize, String)]) -> Vec<(usize, usize)> {
    let places: HashMap<&(usize, String), usize> =
        next.iter().enumerate().map(|(i, name)| (name, i)).collect();
    // For each length the pair with which the best run of that length ends, and what comes
    // before it.
    let mut ends: Vec<((usize, usize), Option<usize>)> = Vec::new();
    let mut best: Vec<usize> = Vec::new();
    for (i, name) in old.iter().enumerate() {
        let Some(&place) = places.get(name) else {
            continue;
        };
        let low = best.partition_point(|&end| ends[end].0 .1 < place);
        ends.push(((i, place), low.checked_sub(1).map(|before| best[before])));
        let last = ends.len() - 1;
        if low == best.len() {
            best.push(last);
        } else {
            best[low] = last;
        }
    }
    let mut out = Vec::new();
    let mut at = best.last().copied();
    while let Some(end) = at {
        out.push(ends[end].0);
        at = ends[end].1;
    }
    out.reverse();
    out
}

/// The pairs of [`anchors`], and between two of them the boxes that stand on both sides: letters
/// typed in the place a box left must find what it left there.
fn pairs(old: &[&str], next: &[&str]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut i, mut k) = (0, 0);
    let mut runs = anchors(&names(old), &names(next));
    runs.push((old.len(), next.len()));
    for (old_end, next_end) in runs {
        while i < old_end {
            if let Some(id) = box_of(old[i]) {
                if let Some(same) = (k..next_end).find(|&same| box_of(next[same]) == Some(id)) {
                    out.push((i, same));
                    k = same + 1;
                }
            }
            i += 1;
        }
        out.push((old_end, next_end));
        (i, k) = (old_end + 1, next_end + 1);
    }
    out
}

/// The script from `before` to `after`, in UTF-16 units.
pub(crate) fn page_ops(before: &str, after: &str) -> Vec<TextOp> {
    let old: Vec<&str> = before.split_inclusive('\n').collect();
    let next: Vec<&str> = after.split_inclusive('\n').collect();
    let mut ops = Vec::new();
    let (mut from, mut into) = (0, 0);
    for (i, k) in pairs(&old, &next) {
        for line in &old[from..i] {
            push_op(&mut ops, TextOp::Delete(units(line)));
        }
        for line in &next[into..k] {
            push_op(&mut ops, insert(line));
        }
        if i == old.len() {
            break;
        }
        if old[i] == next[k] {
            push_op(&mut ops, TextOp::Equal(units(old[i])));
        } else {
            letters(&mut ops, old[i], next[k]);
        }
        (from, into) = (i + 1, k + 1);
    }
    ops
}

/// `ancestor` with the lines `local` adds to it that already stand in `current` letter for letter:
/// they arrived by another way (an outbox, a put), so both sides have them in common. Only a line
/// with an id can be told from another one like it, and a band's closing line goes with its band.
pub(crate) fn with_arrived(ancestor: &str, local: &str, current: &str) -> String {
    let old: Vec<&str> = ancestor.split_inclusive('\n').collect();
    let next: Vec<&str> = local.split_inclusive('\n').collect();
    let before: HashSet<&str> = old.iter().copied().collect();
    let now: HashSet<&str> = current.split_inclusive('\n').collect();
    let mut arrived_band = false;
    let arrived: Vec<bool> = next
        .iter()
        .map(|line| {
            if line.trim_end() == "</section>" {
                return std::mem::take(&mut arrived_band);
            }
            let arrived =
                attribute(line, "id").is_some() && !before.contains(line) && now.contains(line);
            if line.starts_with("<section ") {
                arrived_band = arrived;
            }
            arrived
        })
        .collect();
    let mut out = String::with_capacity(ancestor.len());
    let (mut from, mut into) = (0, 0);
    for (i, k) in pairs(&old, &next) {
        out.extend(old[from..i].iter().copied());
        out.extend((into..k).filter(|&at| arrived[at]).map(|at| next[at]));
        if i < old.len() {
            out.push_str(old[i]);
        }
        (from, into) = (i + 1, k + 1);
    }
    out
}

/// `merged` without the lines of `ancestor` that `local` took out and that still stand in
/// `current`. Two devices may have the same lines in another order, where several people wrote at
/// one place; by its place such a line looks taken out here and put in there, and what the
/// person removed would come back.
pub(crate) fn without_removed(
    ancestor: &str,
    local: &str,
    current: &str,
    merged: &str,
) -> Option<String> {
    let lines = |text| -> HashSet<&str> { str::split_inclusive(text, '\n').collect() };
    let (kept, now) = (lines(local), lines(current));
    let removed: HashSet<&str> = ancestor
        .split_inclusive('\n')
        .filter(|line| {
            attribute(line, "id").is_some()
                && !line.starts_with("<section ")
                && !kept.contains(line)
                && now.contains(line)
        })
        .collect();
    let gone = |line: &&str| removed.contains(line);
    merged
        .split_inclusive('\n')
        .any(|line| gone(&line))
        .then(|| {
            merged
                .split_inclusive('\n')
                .filter(|line| !gone(line))
                .collect()
        })
}

/// Changes inside the line of one box: its attributes as one piece, its words letter by letter.
fn letters(ops: &mut Vec<TextOp>, before: &str, after: &str) {
    let split = |line: &str| {
        let to = line.find('>').unwrap_or(0);
        let id = box_of(line).unwrap_or_default();
        let head = format!("<div id=\"{id}\"");
        let from = if line.starts_with(&head) {
            head.len()
        } else {
            "<div".len()
        };
        (from.min(to), to)
    };
    let ((old_from, old_to), (next_from, next_to)) = (split(before), split(after));
    if before[..old_from] == after[..next_from] {
        push_op(ops, TextOp::Equal(units(&before[..old_from])));
        let (old, next) = (&before[old_from..old_to], &after[next_from..next_to]);
        if old == next {
            push_op(ops, TextOp::Equal(units(old)));
        } else {
            push_op(ops, TextOp::Delete(units(old)));
            push_op(ops, insert(next));
        }
    } else {
        push_op(ops, TextOp::Delete(units(&before[..old_to])));
        push_op(ops, insert(&after[..next_to]));
    }
    words(ops, &before[old_to..], &after[next_to..]);
}

/// What stays together when words are changed letter by letter: a tag, an entity, one character.
fn tokens(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(first) = rest.chars().next() {
        let len = match first {
            '<' => rest[1..]
                .find(['<', '>'])
                .filter(|&at| rest[1 + at..].starts_with('>'))
                .map_or(1, |at| at + 2),
            '&' => rest[1..]
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '#')
                .filter(|&at| (1..=33).contains(&at) && rest[1 + at..].starts_with(';'))
                .map_or(1, |at| at + 2),
            other => other.len_utf8(),
        };
        let (token, after) = rest.split_at(len);
        out.push(token);
        rest = after;
    }
    out
}

fn words<'a>(ops: &mut Vec<TextOp>, before: &'a str, after: &'a str) {
    let (old, next) = (tokens(before), tokens(after));
    let (head, tail) = common_affix(&old, &next);
    for token in &old[..head] {
        push_op(ops, TextOp::Equal(units(token)));
    }
    let (old_mid, next_mid) = (&old[head..old.len() - tail], &next[head..next.len() - tail]);
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let mut texts: Vec<&str> = Vec::new();
    let mut numbered = |tokens: &[&'a str]| -> Vec<u32> {
        tokens
            .iter()
            .map(|&token| {
                let next = u32::try_from(ids.len()).unwrap_or(u32::MAX);
                *ids.entry(token).or_insert_with(|| {
                    texts.push(token);
                    next
                })
            })
            .collect()
    };
    let (a, b) = (numbered(old_mid), numbered(next_mid));
    let edits = if a.is_empty() || b.is_empty() {
        None
    } else {
        myers_diff_u32(&a, &b)
    };
    match edits {
        Some(edits) => {
            for edit in edits {
                match edit {
                    TokenEdit::Equal(id) => {
                        push_op(ops, TextOp::Equal(units(texts[id as usize])));
                    }
                    TokenEdit::Delete(id) => {
                        push_op(ops, TextOp::Delete(units(texts[id as usize])));
                    }
                    TokenEdit::Insert(id) => push_op(ops, insert(texts[id as usize])),
                }
            }
        }
        None => {
            for token in old_mid {
                push_op(ops, TextOp::Delete(units(token)));
            }
            for token in next_mid {
                push_op(ops, insert(token));
            }
        }
    }
    for token in &old[old.len() - tail..] {
        push_op(ops, TextOp::Equal(units(token)));
    }
}
