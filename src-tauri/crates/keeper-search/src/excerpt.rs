//! What a hit shows of a text (E05-REQ-06): the title with its words marked,
//! and the part of a passage where most of the question stands: about 240
//! characters on word boundaries, and of source code its lines.

use std::ops::Range;

use keeper_graph_api::GraphSearchPartVm;

use crate::question::{Mark, Question};

/// The characters of an excerpt.
pub const LENGTH: usize = 240;

/// The characters an end may move to fall between two words. Past them the
/// text has no words to fall between.
const NUDGE: usize = 40;

/// The whole of `text` as it is, its words marked.
pub fn whole(text: &str, marks: &[Mark]) -> Vec<GraphSearchPartVm> {
    let parts = apart(0..text.len(), marks).into_iter();
    let shown = parts.map(|(piece, hit)| GraphSearchPartVm {
        text: text.get(piece).unwrap_or_default().to_owned(),
        hit,
    });
    shown.collect()
}

/// The beginning of `text`.
pub fn opening(text: &str) -> Vec<GraphSearchPartVm> {
    let start = text.len() - text.trim_start().len();
    parts(text, start..end_near(text, start, start), &[], true)
}

/// The part of `text` where the most of the question stands together.
pub fn around(text: &str, marks: &[Mark], question: &Question) -> Vec<GraphSearchPartVm> {
    match together(text, marks, question) {
        Some(window) => parts(text, about(text, window), marks, true),
        None => opening(text),
    }
}

/// The same of source code: the line where it stands, or the lines, whole and
/// with nothing around them, unless they are longer than an excerpt.
pub fn lines(text: &str, marks: &[Mark], question: &Question) -> Vec<GraphSearchPartVm> {
    let Some(window) = together(text, marks, question) else {
        return opening(text);
    };
    let start = text[..window.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[window.end..].find('\n');
    let end = end.map_or(text.len(), |at| window.end + at);
    let shown = match text[start..end].trim().chars().count() <= LENGTH {
        true => start..end,
        false => about(text, window),
    };
    parts(text, shown, marks, false)
}

/// From the first to the last of the marks that have the most of the question
/// near one another.
fn together(text: &str, marks: &[Mark], question: &Question) -> Option<Range<usize>> {
    // The characters before each mark, to measure windows by.
    let mut counted = (0, 0);
    let mut before = Vec::with_capacity(marks.len());
    for mark in marks {
        counted.1 += text[counted.0..mark.start].chars().count();
        counted.0 = mark.start;
        before.push(counted.1);
    }
    let mut best: Option<(f32, usize, Range<usize>)> = None;
    for from in 0..marks.len() {
        let (mut bits, mut to) = (0_u32, from);
        for at in from..marks.len() {
            if before[at] - before[from] > LENGTH * 3 / 4 {
                break;
            }
            // A mark that brings nothing new does not stretch the window.
            if bits & 1 << marks[at].unit == 0 {
                bits |= 1 << marks[at].unit;
                to = at;
            }
        }
        let weight = question.weight(bits);
        let span = before[to] - before[from];
        let better = best
            .as_ref()
            .is_none_or(|(most, least, _)| weight > *most || weight == *most && span < *least);
        if better {
            best = Some((weight, span, marks[from].start..marks[to].end));
        }
    }
    best.map(|(_, _, window)| window)
}

/// An excerpt of `text` that has `window` in it.
fn about(text: &str, window: Range<usize>) -> Range<usize> {
    let held = text[window.clone()].chars().count();
    let lead = LENGTH.saturating_sub(held) / 3;
    let mut start = back(text, window.start, lead);
    // Near the end, what is left of the length goes before.
    let after = text[start..].chars().take(LENGTH).count();
    start = back(text, start, LENGTH - after);
    start = start_near(text, start, window.start);
    start..end_near(text, start, window.end)
}

/// `count` characters before `at`.
fn back(text: &str, at: usize, count: usize) -> usize {
    text[..at]
        .char_indices()
        .rev()
        .take(count)
        .last()
        .map_or(at, |(at, _)| at)
}

/// The first word that begins at `start` or after it, and not past `most`.
fn start_near(text: &str, start: usize, most: usize) -> usize {
    if text[..start].ends_with(char::is_whitespace) || start == 0 {
        return start;
    }
    text[start..most]
        .char_indices()
        .take(NUDGE)
        .find(|(_, c)| c.is_whitespace())
        .map_or(start, |(at, c)| start + at + c.len_utf8())
}

/// The end of the last word that ends within [`LENGTH`] of `start`, and not
/// before `least` unless that is far beyond it (a word may run on for a page).
fn end_near(text: &str, start: usize, least: usize) -> usize {
    let after = |count| {
        let mut rest = text[start..].char_indices();
        rest.nth(count).map_or(text.len(), |(at, _)| start + at)
    };
    let mut end = after(LENGTH);
    let least = if least > end {
        end = least.min(after(LENGTH + NUDGE));
        end
    } else {
        least
    };
    if end == text.len() || text[end..].starts_with(char::is_whitespace) {
        return end;
    }
    text[least..end]
        .char_indices()
        .rev()
        .take(NUDGE)
        .find(|(_, c)| c.is_whitespace())
        .map_or(end, |(at, _)| least + at)
}

/// `range` cut where a mark begins and ends, none of the pieces empty, and
/// which of them are marked.
fn apart(range: Range<usize>, marks: &[Mark]) -> Vec<(Range<usize>, bool)> {
    let mut pieces: Vec<(Range<usize>, bool)> = Vec::new();
    let mut at = range.start;
    for mark in marks {
        let hit = mark.start.max(range.start)..mark.end.min(range.end);
        match pieces.last_mut() {
            _ if hit.is_empty() => continue,
            // A phrase and one of its words are one mark.
            Some((last, true)) if hit.start < last.end => last.end = last.end.max(hit.end),
            _ => {
                if at < hit.start {
                    pieces.push((at..hit.start, false));
                }
                pieces.push((hit.clone(), true));
            }
        }
        at = at.max(hit.end);
    }
    if at < range.end {
        pieces.push((at..range.end, false));
    }
    pieces
}

/// `text` in `range` as it is shown: its white space one space, the marks of
/// a heading left out where it has `headings`, and what matched apart from what
/// did not.
fn parts(
    text: &str,
    range: Range<usize>,
    marks: &[Mark],
    headings: bool,
) -> Vec<GraphSearchPartVm> {
    let pieces = apart(range, marks);
    let mut parts: Vec<GraphSearchPartVm> = Vec::with_capacity(pieces.len());
    let mut line_start = true;
    for (piece, hit) in pieces {
        let piece = text.get(piece).unwrap_or_default();
        let mut shown = String::with_capacity(piece.len());
        for word in piece.split_inclusive(char::is_whitespace) {
            let bare = word.trim_end();
            // `## Title`, never `#include` or `#tag`.
            let heading = headings
                && line_start
                && !hit
                && bare.len() <= 6
                && bare.bytes().all(|b| b == b'#');
            if !heading {
                shown.push_str(bare);
            }
            line_start &= bare.is_empty();
            if bare.len() < word.len() {
                line_start |= word.ends_with('\n');
                if !shown.ends_with(' ') && !(shown.is_empty() && parts.is_empty()) {
                    shown.push(' ');
                }
            }
        }
        if !shown.is_empty() {
            parts.push(GraphSearchPartVm { text: shown, hit });
        }
    }
    if let Some(last) = parts.last_mut() {
        last.text.truncate(last.text.trim_end().len());
        if last.text.is_empty() {
            parts.pop();
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::Words;

    /// Parts as a line, what matched in brackets.
    fn line(parts: &[GraphSearchPartVm]) -> String {
        parts
            .iter()
            .map(|part| match part.hit {
                true => format!("[{}]", part.text),
                false => part.text.clone(),
            })
            .collect()
    }

    fn read(text: &str, asked: &str) -> (Vec<Mark>, Question) {
        let question = Question::of(asked);
        let mut words = Words::default();
        words.read(text, &question);
        let marks = question.marks(&words);
        (marks, question)
    }

    fn title(text: &str, asked: &str) -> String {
        line(&whole(text, &read(text, asked).0))
    }

    fn passage(text: &str, asked: &str) -> String {
        let (marks, question) = read(text, asked);
        line(&around(text, &marks, &question))
    }

    #[test]
    fn a_title_marks_its_words_as_they_are_written() {
        assert_eq!(
            title("Łódź — umowa najmu.md", "lodz umow"),
            "[Łódź] — [umowa] najmu.md"
        );
        assert_eq!(title("umowa najmu", "umowa najmu"), "[umowa] [najmu]");
        assert_eq!(
            title("umowa  najmu x", "\"umowa najmu\""),
            "[umowa  najmu] x"
        );
        assert_eq!(title("umowa-najmu", "umowa najmu"), "[umowa]-[najmu]");
        assert_eq!(title("# 7  umowa ", "umowa"), "# 7  [umowa] ");
        assert_eq!(title("nic", "umowa"), "nic");

        assert_eq!(title("", "umowa"), "");
    }

    #[test]
    fn a_passage_is_the_part_where_the_words_stand_together() {
        let filler = "Zwykłe zdanie, które nic nie mówi. ".repeat(30);
        let text = format!(
            "Kaucja jest wspomniana.\n\n{filler}\n\n## Zwrot\n\nZwrot kaucji następuje w ciągu \
             miesiąca.\n\n{filler}"
        );
        let shown = passage(&text, "zwrot kaucj");
        assert!(
            shown.contains("[Zwrot] [kaucji] następuje w ciągu"),
            "{shown}"
        );
        assert!(!shown.contains('#') && !shown.contains('\n'), "{shown}");
        let bare = shown.replace(['[', ']'], "");
        let length = bare.chars().count();
        assert!((180..=LENGTH).contains(&length), "{length}: {shown}");
        // It begins and ends with whole words.
        let flat = text
            .replace("## ", "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let at = flat.find(&bare).expect("a part of the text");
        assert!(at == 0 || flat[..at].ends_with(' '));
        assert!(flat[at + bare.len()..].starts_with(' '));
    }

    #[test]
    fn source_code_shows_the_line_a_word_stands_in() {
        let read = |text: &str, asked: &str| {
            let question = Question::of(asked);
            let mut words = Words::default();
            words.read_code(text, &question);
            line(&lines(text, &question.marks(&words), &question))
        };
        let text = "fn main() {\n    # the next line\n    let day = parseDate(\"now\");\n\
                    \n    print(day);\n}\n";
        assert_eq!(read(text, "\"date\""), "let day = parse[Date](\"now\");");
        assert_eq!(read(text, "parse_date"), "let day = [parseDate](\"now\");");
        assert_eq!(
            read(text, "\"next\" \"now\""),
            "# the [next] line let day = parseDate(\"[now]\");"
        );
        assert_eq!(read(text, "main"), "fn [main]() {");
        // One line for a whole program is shown like any other text.
        let long = format!("{}needle {}", "a(b); ".repeat(200), "c(d); ".repeat(200));
        let shown = read(&long, "needle");
        assert!(shown.contains("; [needle] c(d);"), "{shown}");
        assert!(shown.chars().count() <= LENGTH + 2, "{shown}");
    }

    /// A table of numbers has hundreds of marks, of which a few are shown.
    #[test]
    fn no_room_is_taken_for_marks_that_are_not_shown() {
        let text = "0,".repeat(2_000);
        let (marks, question) = read(&text, "0");
        assert_eq!(marks.len(), 2_000);
        let parts = around(&text, &marks, &question);
        assert!(parts.len() > 200 && parts.capacity() <= LENGTH + 1);
    }

    #[test]
    fn the_ends_of_a_text_are_its_ends() {
        assert_eq!(passage("kaucja", "kaucja"), "[kaucja]");
        assert_eq!(
            passage("## Dom\n#include <kaucja>\n####### x\n#tag", "kaucja"),
            "Dom #include <[kaucja]> ####### x #tag"
        );
        // A word that runs on for a page is shown as far as an excerpt goes.
        let shown = passage(&format!("kod: ab{}", "f0".repeat(1_500)), "ab");
        assert!(
            (LENGTH..=LENGTH + 60).contains(&shown.chars().count()),
            "{shown}"
        );
        let text = format!("{}na końcu kaucja", "słowo ".repeat(100));
        let shown = passage(&text, "kaucja");
        assert!(shown.ends_with("na końcu [kaucja]"), "{shown}");
        assert!(shown.chars().count() > LENGTH - 20, "{shown}");
        let text = "ł".repeat(1_000);
        assert_eq!(line(&opening(&text)).chars().count(), LENGTH);
        let text = format!("\n\n# Tytuł\n\n{}", "dalej ".repeat(100));
        let shown = line(&opening(&text));
        assert!(shown.starts_with("Tytuł dalej"), "{shown}");
        assert!(shown.ends_with("dalej"), "{shown}");
    }
}
