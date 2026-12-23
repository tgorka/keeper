//! Cutting a text into passages (story 5.3): by its headings, then by its
//! paragraphs, about [`TARGET`] characters each and never over [`MOST`].
//! The passages follow one another with nothing but white space between them,
//! so the text is kept once, as they are.
//!
//! A passage costs the index more than its words: a row in every table, a
//! vector, its headings each time anew. A text of many small sections would
//! cost many times itself, so all that is counted, and where it comes to
//! [`BESIDE`] times the text the rest is cut as if it had no headings.

use unicode_normalization::char::is_combining_mark;

use crate::fold::silent;
use crate::kind::Kind;
use crate::store::Trouble;

pub const TARGET: usize = 1_200;
pub const MOST: usize = 4_000;

/// The same for source code, which is found by its words alone and has nothing
/// to give a model. A drive may have a hundred times as much of it as of notes:
/// so a common word is in a quarter as many passages, and the index is smaller.
const TARGET_OF_CODE: usize = 8_000;
const MOST_OF_CODE: usize = 9_000;

/// The white space that may stand between two blocks of one passage.
const BLANK: usize = 64;

/// A longer line is a paragraph that happens to begin like a heading.
const HEADING_MOST: usize = 300;

/// The characters of a heading that are kept above each of its passages.
const HEADING_KEPT: usize = 120;

/// The bytes a passage takes in the index beside its words, and those a byte
/// of its headings takes: it is in three tables, in two of them as words with
/// their places. Measured, by the files of `tests/sizes.rs`.
const PASSAGE: usize = 800;
const HEADING: usize = 3;

/// How many times its own bytes a text takes beside its words at most, and
/// what every text may take.
const BESIDE: usize = 4;
const ALLOWED: usize = 512 * 1024;

/// How many blocks are taken between two looks at whether to go on.
const BLOCKS: usize = 1_024;

/// A passage of a text: its bytes, and the nearest headings above it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub start: usize,
    pub end: usize,
    pub heading: String,
}

/// A heading or a paragraph, up to the next one.
struct Block {
    start: usize,
    heading: Option<(usize, String)>,
}

pub fn pieces(
    text: &str,
    kind: Kind,
    go_on: &dyn Fn() -> Result<(), Trouble>,
) -> Result<Vec<Piece>, Trouble> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let blocks = blocks(text, kind);
    let (target, most) = match kind {
        Kind::Code => (TARGET_OF_CODE, MOST_OF_CODE),
        _ => (TARGET, MOST),
    };
    let mut cutter = Cutter {
        text,
        target,
        most,
        headings: Vec::new(),
        start: 0,
        held: 0,
        body: false,
        left: text.len().saturating_mul(BESIDE) + ALLOWED,
        out: Vec::new(),
    };
    for (index, block) in blocks.iter().enumerate() {
        if index % BLOCKS == 0 {
            go_on()?;
        }
        let end = blocks.get(index + 1).map_or(text.len(), |next| next.start);
        cutter.add(block, end);
    }
    cutter.close(text.len());
    Ok(cutter.out)
}

struct Cutter<'a> {
    text: &'a str,
    target: usize,
    most: usize,
    /// The headings above, outermost first, with their levels.
    headings: Vec<(usize, String)>,
    /// Where the open passage begins, and its characters so far.
    start: usize,
    held: usize,
    /// It holds more than headings.
    body: bool,
    /// The bytes that may still be taken beside the words. With none left
    /// headings are paragraphs like any other, and none is kept.
    left: usize,
    out: Vec<Piece>,
}

impl Cutter<'_> {
    fn add(&mut self, block: &Block, end: usize) {
        let whole = &self.text[block.start..end];
        let held = whole.trim_end();
        let blank = whole.len() - held.len();
        let most = if self.left == 0 { self.target } else { BLANK };
        self.gather(block, end - blank, blank.min(most));
        if blank > most {
            // A page of nothing parts what is on either side of it.
            self.close(end);
        }
    }

    /// Takes in the block up to `end`, and `blank` characters after it.
    fn gather(&mut self, block: &Block, end: usize, blank: usize) {
        let length = self.text[block.start..end].chars().count() + blank;
        if let Some((level, title)) = block.heading.as_ref().filter(|_| self.left > 0) {
            // Headings with nothing between them stay together, so a passage
            // never holds a title alone.
            if self.body || self.held + length > self.target {
                self.close(block.start);
            }
            self.headings.retain(|(above, _)| above < level);
            self.headings.push((*level, title.clone()));
            self.held += length;
            return;
        }
        if self.body && self.held + length > self.target {
            self.close(block.start);
        }
        let mut from = block.start;
        let mut length = length;
        while self.held + length > self.most {
            let budget = self.target.saturating_sub(self.held).max(1);
            let cut = cut_at(self.text, from, budget);
            length -= self.text[from..cut].chars().count();
            self.close(cut);
            from = cut;
        }
        self.held += length;
        self.body |= !self.text[from..end].trim().is_empty();
    }

    fn close(&mut self, end: usize) {
        // White space is looked at once: a page of it is part of no passage.
        let open = &self.text[self.start..end];
        let held = open.trim();
        if !held.is_empty() {
            let start = self.start + (open.len() - open.trim_start().len());
            let heading = if self.left == 0 {
                String::new()
            } else {
                self.path()
            };
            let takes = PASSAGE + HEADING * heading.len();
            self.left = self.left.saturating_sub(takes);
            self.out.push(Piece {
                start,
                end: start + held.len(),
                heading,
            });
        }
        self.start = end;
        self.held = 0;
        self.body = false;
    }

    /// The three nearest headings, outermost first.
    fn path(&self) -> String {
        let nearest = self.headings.len().saturating_sub(3);
        let titles: Vec<&str> = self.headings[nearest..]
            .iter()
            .map(|(_, title)| beginning(title))
            .filter(|title| !title.is_empty())
            .collect();
        titles.join(" › ")
    }
}

/// The part of a heading that is kept, cut between two words where it can be.
fn beginning(title: &str) -> &str {
    let Some((end, _)) = title.char_indices().nth(HEADING_KEPT) else {
        return title;
    };
    let kept = &title[..end];
    let word = kept.rfind(char::is_whitespace);
    kept[..word.filter(|at| *at > end / 2).unwrap_or(end)].trim_end()
}

/// Where to cut `text` at most `budget` characters past `from`: after a
/// line, else a sentence, else white space, in the budget's second half, else
/// after the last sign that is part of no word (a table on one line has no
/// other), and inside a word only when it is longer than the budget.
fn cut_at(text: &str, from: usize, budget: usize) -> usize {
    let rest = &text[from..];
    let end = rest
        .char_indices()
        .nth(budget)
        .map_or(rest.len(), |(at, _)| at);
    let part = &rest[..end];
    let half = part.len() / 2;
    let line = part.rfind('\n').map(|at| at + 1);
    let sentence = part.rfind(". ").map(|at| at + 2);
    let word = part
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map(|(at, c)| at + c.len_utf8());
    let good = [line, sentence, word].into_iter().flatten();
    let cut = good.clone().find(|at| *at > half).or_else(|| {
        let signs = part.char_indices().rev();
        let mut signs = signs.filter(|(_, c)| !in_words(*c));
        signs.next().map(|(at, c)| at + c.len_utf8())
    });
    from + cut.unwrap_or(end)
}

/// Whether `c` is part of the word it stands in, as [`crate::fold`] reads it.
fn in_words(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c) || silent(c)
}

fn blocks(text: &str, kind: Kind) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    // The next line begins a block of its own.
    let mut fresh = true;
    // The open block is one line so far: an underline makes it a heading.
    let mut single: Option<&str> = None;
    let mut fence: Option<(char, usize)> = None;
    // reStructuredText's levels are its underlines, in the order they appear.
    let mut underlines: Vec<char> = Vec::new();
    let markdown = matches!(kind, Kind::Markdown | Kind::Html);
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let line = line.trim_end();
        if markdown {
            if let Some((mark, run)) = fence_of(line) {
                match fence {
                    None => fence = Some((mark, run)),
                    Some((open, least)) if mark == open && run >= least => fence = None,
                    Some(_) => {}
                }
            }
        }
        if fence.is_none() {
            if line.is_empty() {
                fresh = true;
                single = None;
                if out.is_empty() {
                    out.push(Block {
                        start: at,
                        heading: None,
                    });
                }
                continue;
            }
            if let Some(heading) = heading_of(line, kind) {
                out.push(Block {
                    start: at,
                    heading: Some(heading),
                });
                fresh = true;
                single = None;
                continue;
            }
            if let (Some(title), Some(mark)) = (single, underline_of(line, kind)) {
                let level = match (markdown, mark) {
                    (true, '=') => 1,
                    (true, _) => 2,
                    (false, _) => underlines.iter().position(|m| *m == mark).map_or_else(
                        || {
                            underlines.push(mark);
                            underlines.len()
                        },
                        |level| level + 1,
                    ),
                };
                if let Some(block) = out.last_mut() {
                    block.heading = Some((level, title.trim().to_owned()));
                }
                fresh = true;
                single = None;
                continue;
            }
        }
        if fresh || out.is_empty() {
            out.push(Block {
                start: at,
                heading: None,
            });
            single = (fence.is_none() && line.len() <= HEADING_MOST).then_some(line);
            fresh = false;
        } else {
            single = None;
        }
    }
    out
}

fn fence_of(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start();
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = line.chars().take_while(|c| *c == mark).count();
    (run >= 3).then_some((mark, run))
}

/// The level and the title of a heading written on one line.
fn heading_of(line: &str, kind: Kind) -> Option<(usize, String)> {
    let mark = match kind {
        Kind::Markdown | Kind::Html => '#',
        Kind::Org => '*',
        _ => return None,
    };
    let level = line.chars().take_while(|c| *c == mark).count();
    let title = line.get(level..)?;
    if level == 0
        || (mark == '#' && level > 6)
        || line.len() > HEADING_MOST
        || !(title.is_empty() || title.starts_with(char::is_whitespace))
    {
        return None;
    }
    Some((level, title.trim().trim_end_matches(mark).trim().to_owned()))
}

/// The mark of a line that underlines the one above it.
fn underline_of(line: &str, kind: Kind) -> Option<char> {
    let marks = match kind {
        Kind::Markdown | Kind::Html => "=-",
        Kind::Rst => "=-~^\"'`*+#:._",
        _ => return None,
    };
    let mark = line.chars().next().filter(|c| marks.contains(*c))?;
    (line.len() >= 3 && line.chars().all(|c| c == mark)).then_some(mark)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::tests::processor;

    pub fn pieces(text: &str, kind: Kind) -> Vec<Piece> {
        super::pieces(text, kind, &|| Ok(())).expect("nobody stops it")
    }

    /// Every word of `text` is in one piece, and none is over the most.
    pub fn whole(text: &str, pieces: &[Piece]) {
        whole_of(text, pieces, MOST);
    }

    fn whole_of(text: &str, pieces: &[Piece], most: usize) {
        let mut at = 0;
        for piece in pieces {
            assert!(text[at..piece.start].trim().is_empty(), "{text:.80}");
            let part = &text[piece.start..piece.end];
            assert!(!part.is_empty() && part == part.trim());
            assert!(part.chars().count() <= most, "{}", part.len());
            at = piece.end;
        }
        assert!(text[at..].trim().is_empty());
    }

    fn headings(pieces: &[Piece]) -> Vec<&str> {
        pieces.iter().map(|p| p.heading.as_str()).collect()
    }

    #[test]
    fn a_section_is_a_passage_with_its_headings() {
        let text = "\n# Umowa\n\n## Kaucja\nZwrot kaucji.\n\n## Czynsz\n\nPłatny z góry.\n\n\
                    # Aneks\nNic.\n";
        let cut = pieces(text, Kind::Markdown);
        whole(text, &cut);
        assert_eq!(
            headings(&cut),
            ["Umowa › Kaucja", "Umowa › Czynsz", "Aneks"]
        );
        assert!(text[cut[0].start..cut[0].end].contains("# Umowa\n\n## Kaucja\nZwrot"));
    }

    #[test]
    fn paragraphs_gather_to_the_target_and_a_long_one_is_cut_between_words() {
        let paragraph = "słowo ".repeat(80);
        let text = [paragraph.as_str(); 9].join("\n\n");
        let cut = pieces(&text, Kind::Plain);
        whole(&text, &cut);
        assert_eq!(cut.len(), 5);
        assert!(cut
            .iter()
            .all(|p| text[p.start..p.end].trim().chars().count() <= TARGET));

        let text = "długie zdanie bez końca ".repeat(500);
        let cut = pieces(&text, Kind::Plain);
        whole(&text, &cut);
        assert!(cut.len() > 5);
        assert!(cut
            .iter()
            .all(|p| text[..p.start].ends_with(' ') || p.start == 0));

        let text = "ł".repeat(10_000);
        whole(&text, &pieces(&text, Kind::Plain));
    }

    #[test]
    fn source_code_has_longer_passages_and_no_headings() {
        let part = "# comment\nfn a() {\n    call(b);\n}\n\n".repeat(900);
        let cut = pieces(&part, Kind::Code);
        whole_of(&part, &cut, TARGET_OF_CODE);
        assert_eq!(cut.len(), part.len() / TARGET_OF_CODE + 1);
        assert!(cut.iter().all(|p| p.heading.is_empty()));
        // One with no empty line is cut after a line.
        let text = "    call(the, same, again);\n".repeat(1_000);
        let cut = pieces(&text, Kind::Code);
        whole_of(&text, &cut, MOST_OF_CODE);
        assert_eq!(cut.len(), text.len() / TARGET_OF_CODE + 1);
        assert!(cut.iter().all(|p| text[p.start..p.end].ends_with(';')));
    }

    #[test]
    fn a_line_without_spaces_is_cut_between_its_words() {
        for between in [";", "\",\"", "\u{301};"] {
            let names: Vec<String> = (0..5_000).map(|n| format!("nazwisko{n:05}")).collect();
            let text = names.join(between);
            let cut = pieces(&text, Kind::Other);
            whole(&text, &cut);
            assert!(cut.len() > 40);
            for piece in &cut {
                let part = &text[piece.start..piece.end];
                let mut words = part.split(|c: char| !c.is_alphanumeric());
                assert!(words.all(|w| w.is_empty() || w.len() == 13), "{part:.40}");
            }
        }
    }

    /// Before, every cut looked at all of them again, and they were one passage.
    #[test]
    fn a_page_of_white_space_is_no_passage_and_takes_no_time() {
        let cut_all = |size: usize| {
            let began = processor();
            for blank in [" ", "\n", "\t \n"] {
                let blank = blank.repeat(size / blank.len());
                let text = format!("{blank}umowa\n\n# Kaucja{blank}zwrot{blank}");
                for kind in [Kind::Plain, Kind::Markdown, Kind::Other] {
                    let cut = pieces(&text, kind);
                    whole(&text, &cut);
                    assert!(cut.len() <= 5, "{}", cut.len());
                    assert!(cut.iter().all(|p| p.end - p.start < 30));
                }
            }
            processor() - began
        };
        // Eight times the text takes some eight times as long, not sixty-four.
        let (little, much) = (cut_all(64 * 1024), cut_all(512 * 1024));
        assert!(much < little * 24, "{little:?}, then {much:?}");
    }

    #[test]
    fn a_fence_hides_what_looks_like_a_heading() {
        let text = "# Real\n\n```sh\n# not one\n\n# nor this\n```\n\nafter\n";
        let cut = pieces(text, Kind::Markdown);
        whole(text, &cut);
        assert_eq!(headings(&cut), ["Real"]);
    }

    #[test]
    fn every_format_writes_its_own_headings() {
        let org = "* Dom\n** Remont\nMalowanie.\n* Auto\nPrzegląd.\n";
        assert_eq!(headings(&pieces(org, Kind::Org)), ["Dom › Remont", "Auto"]);
        let rst = "Guide\n=====\n\nIntro.\n\nInstall\n-------\n\nRun it.\n\nOther\n=====\n\nEnd.\n";
        assert_eq!(
            headings(&pieces(rst, Kind::Rst)),
            ["Guide", "Guide › Install", "Other"]
        );
        let setext = "Title\n===\ntext\n\nPart\n---\nmore\n";
        assert_eq!(
            headings(&pieces(setext, Kind::Markdown)),
            ["Title", "Title › Part"]
        );
        // Front matter's closing line underlines nothing.
        let front = "---\ntitle: x\ntags: y\n---\n\nbody\n";
        assert_eq!(headings(&pieces(front, Kind::Markdown)), [""]);
        assert_eq!(headings(&pieces("# comment\nx = 1\n", Kind::Other)), [""]);
    }

    /// A small section costs more than it says, so there are not without end
    /// of them, and what is left is there all the same.
    #[test]
    fn a_text_of_nothing_but_sections_ends_as_plain_paragraphs() {
        let long = "bardzo długi tytuł ".repeat(14);
        let text = format!("# {long}\n## {long}\n{}", "### a\nb\n".repeat(65_000));
        let cut = pieces(&text, Kind::Markdown);
        whole(&text, &cut);
        let beside: usize = cut
            .iter()
            .map(|p| PASSAGE + HEADING * p.heading.len())
            .sum();
        assert!(beside < text.len() * (BESIDE + 1) + ALLOWED, "{beside}");
        let (first, last) = (&cut[1], &cut[cut.len() - 1]);
        assert!(first.heading.ends_with("tytuł › a"), "{first:?}");
        assert!(first.heading.chars().count() < 2 * HEADING_KEPT + 10);
        assert_eq!(last.heading, "");
        assert!(cut[cut.len() / 2..]
            .iter()
            .any(|p| p.end - p.start > TARGET / 2));
        // Nor does a page of nothing between them part them then.
        let text = format!("a b c d{}", "\n".repeat(66)).repeat(20_000);
        let cut = pieces(&text, Kind::Plain);
        whole(&text, &cut);
        assert!(
            cut.len() * PASSAGE < text.len() * (BESIDE + 1) + ALLOWED,
            "{}",
            cut.len()
        );
    }

    #[test]
    fn nothing_is_cut_from_nothing_and_headings_alone_stay_within_bounds() {
        assert!(pieces(" \n\n\t\r\n", Kind::Markdown).is_empty());
        let text = "# only a heading\n".repeat(1_000);
        let cut = pieces(&text, Kind::Markdown);
        whole(&text, &cut);
        let text = format!("# {}\n\nbody\n", "x".repeat(9_000));
        let cut = pieces(&text, Kind::Markdown);
        whole(&text, &cut);
        assert!(cut.iter().all(|p| p.heading.is_empty()));
    }
}
