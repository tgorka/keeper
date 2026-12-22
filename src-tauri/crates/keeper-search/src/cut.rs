//! Cutting a text into passages (story 5.3): by its headings, then by its
//! paragraphs, about [`TARGET`] characters each and never over [`MOST`].
//! The passages follow one another without a gap, so the text is kept once,
//! as they are.

use crate::kind::Kind;

pub const TARGET: usize = 1_200;
pub const MOST: usize = 4_000;

/// A longer line is a paragraph that happens to begin like a heading.
const HEADING_MOST: usize = 300;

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

pub fn pieces(text: &str, kind: Kind) -> Vec<Piece> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let blocks = blocks(text, kind);
    let mut cutter = Cutter {
        text,
        headings: Vec::new(),
        start: 0,
        held: 0,
        body: false,
        out: Vec::new(),
    };
    for (index, block) in blocks.iter().enumerate() {
        let end = blocks.get(index + 1).map_or(text.len(), |next| next.start);
        cutter.add(block, end);
    }
    cutter.close(text.len());
    cutter.out
}

struct Cutter<'a> {
    text: &'a str,
    /// The headings above, outermost first, with their levels.
    headings: Vec<(usize, String)>,
    /// Where the open passage begins, and its characters so far.
    start: usize,
    held: usize,
    /// It holds more than headings.
    body: bool,
    out: Vec<Piece>,
}

impl Cutter<'_> {
    fn add(&mut self, block: &Block, end: usize) {
        let length = self.text[block.start..end].chars().count();
        if let Some((level, title)) = &block.heading {
            // Headings with nothing between them stay together, so a passage
            // never holds a title alone.
            if self.body || self.held + length > TARGET {
                self.close(block.start);
            }
            self.headings.retain(|(above, _)| above < level);
            self.headings.push((*level, title.clone()));
            self.held += length;
            return;
        }
        if self.body && self.held + length > TARGET {
            self.close(block.start);
        }
        let mut from = block.start;
        let mut length = length;
        while self.held + length > MOST {
            let cut = cut_at(self.text, from, TARGET.saturating_sub(self.held).max(1));
            length -= self.text[from..cut].chars().count();
            self.close(cut);
            from = cut;
        }
        self.held += length;
        self.body |= !self.text[from..end].trim().is_empty();
    }

    fn close(&mut self, end: usize) {
        let blank = self.text[self.start..end].trim().is_empty();
        match self.out.last_mut() {
            _ if self.start == end => {}
            // White space alone goes with what stands before it.
            Some(last) if blank => last.end = end,
            _ if blank => return,
            _ => self.out.push(Piece {
                start: self.start,
                end,
                heading: self.path(),
            }),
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
            .map(|(_, title)| title.as_str())
            .filter(|title| !title.is_empty())
            .collect();
        titles.join(" › ")
    }
}

/// Where to cut `text` at most `budget` characters past `from`: after a
/// line, else a sentence, else a word, in the budget's second half, else
/// wherever the budget ends.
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
    let cut = [line, sentence, word]
        .into_iter()
        .flatten()
        .find(|at| *at > half)
        .unwrap_or(end);
    from + cut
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
mod tests {
    use super::*;

    /// Every byte of `text` is in one piece, and none is over the most.
    fn whole(text: &str, pieces: &[Piece]) {
        let mut at = pieces.first().map_or(0, |piece| piece.start);
        assert!(text[..at].trim().is_empty());
        for piece in pieces {
            assert_eq!(piece.start, at);
            let part = &text[piece.start..piece.end];
            assert!(!part.trim().is_empty());
            assert!(part.trim().chars().count() <= MOST, "{}", part.len());
            at = piece.end;
        }
        assert_eq!(at, text.len());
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
