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
use std::hash::Hash;

use crate::live_editor::{common_affix, myers_diff_u32, push_op, TextOp, TokenEdit};

/// The end of a page's file name.
const PAGE_SUFFIX: &str = ".page.html";

/// Whether a file of this name is a page, whatever case its end is in, as the window and the
/// server say it (`src/lib/keeperbook/page-name.ts`). A conflict copy of a page is one too.
pub(crate) fn is_page_name(name: &str) -> bool {
    let ends = |name: &str| {
        name.len() > PAGE_SUFFIX.len()
            && name.is_char_boundary(name.len() - PAGE_SUFFIX.len())
            && name[name.len() - PAGE_SUFFIX.len()..].eq_ignore_ascii_case(PAGE_SUFFIX)
    };
    ends(name)
        || keeper_paths::conflict::originals_of(name)
            .iter()
            .any(|name| ends(name))
}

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A text box, an older copy of one, or what one that moved left behind.
    Box,
    /// A stroke, a picture, or the line that opens a band.
    Other,
    /// The line that closes a band.
    Close,
}

/// The one thing that stands on a line, whatever loose letters a merge left around it.
#[derive(Clone, Copy)]
struct Sole<'a> {
    kind: Kind,
    from: usize,
    to: usize,
    id: &'a str,
    /// Of a box: what stands in its opening tag behind the id.
    look: (usize, usize),
}

/// How a thing of a page begins and, if it is no single tag, ends.
const THINGS: [(&str, Option<&str>); 5] = [
    ("<div ", Some("</div>")),
    ("<svg ", Some("</svg>")),
    ("<img ", None),
    ("<section ", None),
    ("</section>", None),
];

fn sole(line: &str) -> Option<Sole<'_>> {
    let mut found = None;
    for (from, _) in line.match_indices('<') {
        let rest = &line[from..];
        let Some((begins, ends)) = THINGS
            .into_iter()
            .find(|(begins, _)| rest.starts_with(begins))
        else {
            continue;
        };
        if found.is_some() {
            return None;
        }
        found = Some((begins, ends, from));
    }
    let (begins, ends, from) = found?;
    let tag = from + line[from..].find('>')?;
    let to = match ends {
        Some(ends) => line
            .rfind(ends)
            .filter(|&at| at > tag)
            .map(|at| at + ends.len())?,
        None => tag + 1,
    };
    let thing = &line[from..to];
    if begins == "</section>" {
        return Some(Sole {
            kind: Kind::Close,
            from,
            to,
            id: "",
            look: (from, from),
        });
    }
    let id = attribute(thing, "id")?;
    let is_box = begins == "<div ";
    if is_box
        && !attribute(thing, "class")?
            .split_ascii_whitespace()
            .any(|kind| matches!(kind, "t" | "u" | "v"))
    {
        return None;
    }
    // keeper writes the id first; from somebody else's tag all of it is the look.
    let head = format!("<div id=\"{id}\"");
    let behind = if thing.starts_with(&head) {
        head.len()
    } else {
        begins.len() - 1
    };
    Some(Sole {
        kind: if is_box { Kind::Box } else { Kind::Other },
        from,
        to,
        id,
        look: ((from + behind).min(tag), tag),
    })
}

/// Names for the lines of text boxes, the same number for the same box in both texts. Where one
/// id stands on several lines, a line is first itself, then the one with the same look and
/// revision, and only then the next in order: the first of two may be gone, and the second is not
/// the first because of that.
fn box_names(
    (old, old_found): (&[&str], &[Option<Sole<'_>>]),
    (next, next_found): (&[&str], &[Option<Sole<'_>>]),
) -> (HashMap<usize, usize>, HashMap<usize, usize>) {
    fn places<'a>(lines: &[Option<Sole<'a>>]) -> (Vec<&'a str>, HashMap<&'a str, Vec<usize>>) {
        let mut order = Vec::new();
        let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, found) in lines.iter().enumerate() {
            if let Some(found) = found.filter(|found| found.kind == Kind::Box) {
                let known = places.entry(found.id).or_insert_with(|| {
                    order.push(found.id);
                    Vec::new()
                });
                known.push(i);
            }
        }
        (order, places)
    }
    fn whole(line: &str) -> &str {
        line
    }
    fn look(line: &str) -> &str {
        sole(line).map_or("", |found| &line[found.look.0..found.look.1])
    }
    fn any(_: &str) -> &str {
        ""
    }
    let ((order, old_places), (_, mut next_places)) = (places(old_found), places(next_found));
    let (mut old_names, mut next_names) = (HashMap::new(), HashMap::new());
    for id in order {
        let mut left = old_places[id].clone();
        let mut there = next_places.remove(id).unwrap_or_default();
        let several = left.len() > 1 || there.len() > 1;
        let keys: &[fn(&str) -> &str] = if several { &[whole, look, any] } else { &[any] };
        for key in keys {
            let mut waiting: HashMap<&str, Vec<usize>> = HashMap::new();
            for &k in there.iter().rev() {
                waiting.entry(key(next[k])).or_default().push(k);
            }
            let mut taken = HashSet::new();
            left.retain(|&i| {
                let Some(k) = waiting.get_mut(key(old[i])).and_then(Vec::pop) else {
                    return true;
                };
                taken.insert(k);
                old_names.insert(i, i);
                next_names.insert(k, i);
                false
            });
            there.retain(|k| !taken.contains(k));
        }
    }
    (old_names, next_names)
}

/// What a line is known by.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Name<'a> {
    /// A box in both texts, by its place in the old one.
    Box(usize),
    /// A box, a stroke, a band or anything else that is known by what it says, and which of
    /// several equal ones it is.
    Says(&'a str, usize),
    /// A closing or an empty line says nothing of its own: it belongs to the line that opened
    /// the band before it.
    Ends {
        closes: bool,
        opened: Option<usize>,
        time: usize,
    },
}

impl Name<'_> {
    /// How strongly a line is held on to: a box holds letters of others.
    fn rank(&self) -> usize {
        match self {
            Name::Box(_) => 0,
            Name::Says(..) => 1,
            Name::Ends { .. } => 2,
        }
    }
}

fn names<'a>(
    lines: &[&'a str],
    found: &[Option<Sole<'a>>],
    boxes: &HashMap<usize, usize>,
) -> Vec<Name<'a>> {
    let mut said: HashMap<&str, usize> = HashMap::new();
    let mut ended: HashMap<(bool, Option<usize>), usize> = HashMap::new();
    let mut opened = None;
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let found = found[i];
            let closes = found.is_some_and(|found| found.kind == Kind::Close);
            let name = if let Some(&name) = boxes.get(&i) {
                Name::Box(name)
            } else if closes || line.trim().is_empty() {
                let time = ended.entry((closes, opened)).or_insert(0);
                *time += 1;
                Name::Ends {
                    closes,
                    opened,
                    time: *time,
                }
            } else {
                let says = found.map_or(*line, |found| &line[found.from..found.to]);
                let time = said.entry(says).or_insert(0);
                *time += 1;
                Name::Says(says, *time)
            };
            // Only a line that is torn has to be looked through.
            let opens = match found {
                Some(found) => line[found.from..].starts_with("<section "),
                None => line.contains("<section "),
            };
            if opens {
                opened = Some(i);
            }
            name
        })
        .collect()
}

/// The longest run of names that stand in both parts in the same order, as pairs of their places.
fn longest_run<K: Eq + Hash>(
    old: impl IntoIterator<Item = (K, usize)>,
    next: &HashMap<K, usize>,
) -> Vec<(usize, usize)> {
    // For each length the pair with which the best run of that length ends, and what comes
    // before it.
    let mut ends: Vec<((usize, usize), Option<usize>)> = Vec::new();
    let mut best: Vec<usize> = Vec::new();
    for (name, i) in old {
        let Some(&place) = next.get(&name) else {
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

/// Which line became which, and the two ends of the texts as the last pair. Boxes are found
/// first: their lines never change places, while a band that was closed and brought back may
/// stand on the other side of one. Then everything with a name in between. At last closing lines,
/// each only with that of the same band: who takes a band out takes its end out, or a new band
/// would be left without one.
fn pairs<'a>(old: &[&'a str], next: &[&'a str]) -> Vec<(usize, usize)> {
    let found = |lines: &[&'a str]| -> Vec<_> { lines.iter().map(|line| sole(line)).collect() };
    let (old_found, next_found) = (found(old), found(next));
    let (old_boxes, next_boxes) = box_names((old, &old_found), (next, &next_found));
    let old_names = names(old, &old_found, &old_boxes);
    let next_names = names(next, &next_found, &next_boxes);
    let ends = (old.len(), next.len());
    let mut known: Vec<(usize, usize)> = Vec::new();
    for rank in 0..3 {
        let became: HashMap<usize, usize> = known.iter().copied().collect();
        let mut out = Vec::new();
        let (mut i, mut k) = (0, 0);
        for end in known.into_iter().chain([ends]) {
            let mine = (i..end.0).filter_map(|i| match old_names[i] {
                name if name.rank() != rank => None,
                // As the other text says it: by where the band's own line went.
                Name::Ends {
                    closes,
                    opened: Some(opened),
                    time,
                } => became.get(&opened).map(|&opened| {
                    let opened = Some(opened);
                    let name = Name::Ends {
                        closes,
                        opened,
                        time,
                    };
                    (name, i)
                }),
                name => Some((name, i)),
            });
            let theirs: HashMap<Name<'_>, usize> = (k..end.1)
                .filter(|&k| next_names[k].rank() == rank)
                .map(|k| (next_names[k], k))
                .collect();
            out.extend(longest_run(mine, &theirs));
            if end != ends {
                out.push(end);
            }
            (i, k) = (end.0 + 1, end.1 + 1);
        }
        known = out;
    }
    known.push(ends);
    known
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
            within_line(&mut ops, old[i], next[k]);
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
    let old: Vec<&str> = ancestor.split_inclusive('\n').collect();
    let next: Vec<&str> = local.split_inclusive('\n').collect();
    // A box whose words changed is another line, and was not taken out.
    let stays: HashSet<usize> = pairs(&old, &next).into_iter().map(|(i, _)| i).collect();
    let removed: HashSet<&str> = old
        .iter()
        .enumerate()
        .filter(|(i, line)| {
            !stays.contains(i)
                && attribute(line, "id").is_some()
                && !line.starts_with("<section ")
                && !kept.contains(*line)
                && now.contains(*line)
        })
        .map(|(_, line)| *line)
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

/// Changes inside one line: the loose letters around the element, a box's look as one piece, its
/// words.
fn within_line(ops: &mut Vec<TextOp>, before: &str, after: &str) {
    let (Some(old), Some(next)) = (sole(before), sole(after)) else {
        words(ops, before, after);
        return;
    };
    words(ops, &before[..old.from], &after[..next.from]);
    if old.kind == Kind::Box && next.kind == Kind::Box {
        words(
            ops,
            &before[old.from..old.look.0],
            &after[next.from..next.look.0],
        );
        let (was, is) = (
            &before[old.look.0..old.look.1],
            &after[next.look.0..next.look.1],
        );
        if was == is {
            push_op(ops, TextOp::Equal(units(was)));
        } else {
            push_op(ops, TextOp::Delete(units(was)));
            push_op(ops, insert(is));
        }
        words(
            ops,
            &before[old.look.1..old.to],
            &after[next.look.1..next.to],
        );
    } else {
        words(ops, &before[old.from..old.to], &after[next.from..next.to]);
    }
    words(ops, &before[old.to..], &after[next.to..]);
}

/// The length of an attribute at the beginning of `text` that keeper itself writes, blanks before
/// it included, 0 for none: one that lost its tag is taken out and put in as a whole.
fn lost_attribute(text: &str) -> usize {
    let rest = text.trim_start();
    for (name, fits) in [
        (
            "class=\"",
            (|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' || c == '-')
                as fn(char) -> bool,
        ),
        ("data-r=\"", |c| c.is_ascii_digit()),
        ("id=\"", |c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
        }),
        ("style=\"", |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ':' | ';' | '.' | '-')
        }),
    ] {
        let Some(value) = rest.strip_prefix(name) else {
            continue;
        };
        if let Some(end) = value.find(|c| !fits(c)) {
            if value[end..].starts_with('"') {
                return text.len() - value.len() + end + 1;
            }
        }
        return 0;
    }
    0
}

/// What stays together when words are changed letter by letter: a tag, an attribute that lost its
/// tag, an entity, one character.
fn tokens(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = html;
    let mut blank = false;
    while let Some(first) = rest.chars().next() {
        // Asked once for a run of blanks, not again at each of them.
        let lost = if (first.is_whitespace() && !blank) || matches!(first, 'c' | 'd' | 'i' | 's') {
            lost_attribute(rest)
        } else {
            0
        };
        blank = first.is_whitespace() && lost == 0;
        let len = match first {
            _ if lost > 0 => lost,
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
    if before == after {
        push_op(ops, TextOp::Equal(units(before)));
        return;
    }
    let (old, next) = (tokens(before), tokens(after));
    let mut ids: HashMap<&'a str, u32> = HashMap::new();
    let mut numbered = |tokens: &[&'a str]| -> Vec<u32> {
        tokens
            .iter()
            .map(|&token| {
                let next = u32::try_from(ids.len()).unwrap_or(u32::MAX);
                *ids.entry(token).or_insert(next)
            })
            .collect()
    };
    let (a, b) = (numbered(&old), numbered(&next));
    let mut kept = Vec::new();
    in_common(&a, &b, (0, 0), 0, &mut kept);
    kept.push((old.len(), next.len()));
    let (mut at, mut into) = (0, 0);
    for (i, k) in kept {
        for token in &old[at..i] {
            push_op(ops, TextOp::Delete(units(token)));
        }
        for token in &next[into..k] {
            push_op(ops, insert(token));
        }
        if i < old.len() {
            push_op(ops, TextOp::Equal(units(old[i])));
        }
        (at, into) = (i + 1, k + 1);
    }
}

/// The largest table for two texts that are far apart: one byte for each pair of tokens.
const MAX_TABLE: usize = 1_000_000;
/// One token more in common counts more than any number of neighbours.
const KEPT: i32 = 1_024;
/// Lengths of the runs by which two long texts are laid beside each other.
const RUNS: [usize; 4] = [16, 6, 3, 1];

/// The tokens `a` and `b` have in common, as pairs of places counted from `start`: by the smallest
/// change while it is small. Beyond that bound to replace the whole would take out what others
/// deleted meanwhile and put it in anew, so what both have in common is kept there as well: by a
/// table when one of them is short, else by the runs that stand once in each.
fn in_common(
    a: &[u32],
    b: &[u32],
    start: (usize, usize),
    run: usize,
    out: &mut Vec<(usize, usize)>,
) {
    let (head, tail) = common_affix(a, b);
    out.extend((0..head).map(|i| (start.0 + i, start.1 + i)));
    let (mid_a, mid_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mid = (start.0 + head, start.1 + head);
    if !mid_a.is_empty() && !mid_b.is_empty() {
        if let Some(edits) = myers_diff_u32(mid_a, mid_b) {
            let (mut i, mut k) = mid;
            for edit in edits {
                match edit {
                    TokenEdit::Equal(_) => {
                        out.push((i, k));
                        (i, k) = (i + 1, k + 1);
                    }
                    TokenEdit::Delete(_) => i += 1,
                    TokenEdit::Insert(_) => k += 1,
                }
            }
        } else if mid_a.len().saturating_mul(mid_b.len()) <= MAX_TABLE {
            let found = by_table(mid_a, mid_b);
            out.extend(found.into_iter().map(|(i, k)| (mid.0 + i, mid.1 + k)));
        } else {
            by_runs(mid_a, mid_b, mid, run, out);
        }
    }
    let ends = (start.0 + a.len() - tail, start.1 + b.len() - tail);
    out.extend((0..tail).map(|i| (ends.0 + i, ends.1 + i)));
}

fn by_runs(a: &[u32], b: &[u32], start: (usize, usize), run: usize, out: &mut Vec<(usize, usize)>) {
    /// Runs of `length` tokens that stand in the text exactly once, with their place, in order.
    fn only_once(tokens: &[u32], length: usize) -> Vec<(&[u32], usize)> {
        let mut times: HashMap<&[u32], usize> = HashMap::new();
        for run in tokens.windows(length) {
            *times.entry(run).or_insert(0) += 1;
        }
        tokens
            .windows(length)
            .enumerate()
            .filter(|(_, run)| times[run] == 1)
            .map(|(i, run)| (run, i))
            .collect()
    }
    for (deeper, &length) in RUNS.iter().enumerate().skip(run) {
        let theirs: HashMap<&[u32], usize> = only_once(b, length).into_iter().collect();
        let kept = longest_run(only_once(a, length), &theirs);
        if kept.is_empty() {
            continue;
        }
        let (mut i, mut k) = (0, 0);
        for (to_i, to_k) in kept {
            let at = (start.0 + i, start.1 + k);
            in_common(&a[i..to_i], &b[k..to_k], at, deeper + 1, out);
            out.push((start.0 + to_i, start.1 + to_k));
            (i, k) = (to_i + 1, to_k + 1);
        }
        in_common(
            &a[i..],
            &b[k..],
            (start.0 + i, start.1 + k),
            deeper + 1,
            out,
        );
        return;
    }
}

/// As many common tokens as there are, and of those choices the one that keeps most of them side
/// by side.
fn by_table(a: &[u32], b: &[u32]) -> Vec<(usize, usize)> {
    const TAKEN: u8 = 1;
    const BESIDE: u8 = 2;
    const SKIP_A: u8 = 4;
    let width = b.len() + 1;
    let mut steps = vec![0u8; (a.len() + 1) * width];
    let mut best = vec![0i32; width];
    // The best that ends with this very pair, -1 for none.
    let mut kept = vec![-1i32; width];
    for (i, mine) in a.iter().enumerate() {
        let (mut best_now, mut kept_now) = (vec![0i32; width], vec![-1i32; width]);
        for (k, theirs) in b.iter().enumerate() {
            let k = k + 1;
            let mut score = best[k].max(best_now[k - 1]);
            let mut step = if best[k] >= best_now[k - 1] {
                SKIP_A
            } else {
                0
            };
            if mine == theirs {
                let alone = best[k - 1] + KEPT;
                let beside = if kept[k - 1] < 0 {
                    -1
                } else {
                    kept[k - 1] + KEPT + 1
                };
                let value = alone.max(beside);
                kept_now[k] = value;
                if beside >= alone {
                    step |= BESIDE;
                }
                if value >= score {
                    score = value;
                    step |= TAKEN;
                }
            }
            best_now[k] = score;
            steps[(i + 1) * width + k] = step;
        }
        (best, kept) = (best_now, kept_now);
    }
    let mut out = Vec::new();
    let (mut i, mut k) = (a.len(), b.len());
    let mut beside = false;
    while i > 0 && k > 0 {
        let step = steps[i * width + k];
        if beside || step & TAKEN != 0 {
            out.push((i - 1, k - 1));
            beside = step & BESIDE != 0;
            (i, k) = (i - 1, k - 1);
        } else if step & SKIP_A != 0 {
            i -= 1;
        } else {
            k -= 1;
        }
    }
    out.reverse();
    out
}

/// More changes at once than any page of keeper's can need: one of 512 KiB has fewer bands and
/// elements.
const MAX_CHANGES: usize = 10_000;

/// `ops` over `text`, in at most [`MAX_CHANGES`] pieces: of a text that is made to have more,
/// neighbours are told as one. Only for what is applied: a merge needs the changes as they are.
pub(crate) fn bounded(text: &str, ops: Vec<TextOp>) -> Vec<TextOp> {
    let changes = ops
        .iter()
        .enumerate()
        .filter(|(i, op)| {
            let after_change = *i > 0 && !matches!(ops[i - 1], TextOp::Equal(_));
            !matches!(op, TextOp::Equal(_)) && !after_change
        })
        .count();
    if changes <= MAX_CHANGES {
        return ops;
    }
    let together = changes.div_ceil(MAX_CHANGES);
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut out = Vec::new();
    // The piece that is open: what it takes out, what it puts in, how many changes it holds, and
    // the unchanged text since the last of them.
    let (mut taken, mut put, mut held, mut since) = (0, Vec::new(), 0, 0);
    let mut at = 0;
    for op in ops {
        if let TextOp::Equal(n) = op {
            since += n;
            at += n;
            continue;
        }
        if held > 0 && since > 0 {
            if held == together {
                push_op(&mut out, TextOp::Delete(taken));
                push_op(&mut out, TextOp::Insert(std::mem::take(&mut put)));
                (taken, held) = (0, 0);
            } else {
                put.extend_from_slice(&text[at - since..at]);
                taken += since;
                since = 0;
                held += 1;
            }
        }
        if held == 0 {
            push_op(&mut out, TextOp::Equal(since));
            (since, held) = (0, 1);
        }
        match op {
            TextOp::Delete(n) => {
                taken += n;
                at += n;
            }
            TextOp::Insert(mut units) => put.append(&mut units),
            TextOp::Equal(_) => {}
        }
    }
    push_op(&mut out, TextOp::Delete(taken));
    push_op(&mut out, TextOp::Insert(put));
    push_op(&mut out, TextOp::Equal(since));
    out
}
