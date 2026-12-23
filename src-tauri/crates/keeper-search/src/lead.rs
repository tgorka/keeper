//! What stands before a passage's own words when it is embedded (AD-8 of the
//! graph's modules): where its file is, its tags, what it is called and what
//! it is, a line each. The encoder alone is given it: the words that are
//! shown, marked and matched are the text's own.
//!
//! An overview (the content a node's `okf:summary` names) is no part of it,
//! and nothing in this crate reads one.

use std::path::Path;

/// The characters of each part that are kept. A path keeps its end, where the
/// nearest folders are; the others keep their beginnings.
const PATH: usize = 120;
const TAGS: usize = 120;
const TITLE: usize = 120;
const L0: usize = 300;

/// What a lead is made of, as the index holds it. All of it is of rows of the
/// one domain the index is of (INV-1).
#[derive(Clone, Copy, Debug, Default)]
pub struct Parts<'a> {
    /// The folders down to the file, `/` between them.
    pub path: &'a str,
    /// Its node's tags, a line each.
    pub tags: &'a str,
    /// Its node's title, empty for a file with no node.
    pub title: &'a str,
    /// The file's own name, which stands for a title that is not there.
    pub name: &'a str,
    /// Its node's description.
    pub l0: &'a str,
}

impl Parts<'_> {
    /// A line for each part that says something.
    pub fn lead(self) -> String {
        let path = joined(self.path.split('/'), " › ");
        let tags = joined(self.tags.lines(), ", ");
        let title = match line(self.title) {
            title if title.is_empty() => line(stem(self.name)),
            title => title,
        };
        let l0 = line(self.l0);
        let lines = [
            end(&path, PATH),
            beginning(&tags, TAGS),
            beginning(&title, TITLE),
            beginning(&l0, L0),
        ];
        joined(lines.into_iter(), "\n")
    }
}

/// `text` on one line.
fn line(text: &str) -> String {
    joined(text.split_whitespace(), " ")
}

/// Those of `parts` that are not empty, `between` between them.
fn joined<'a>(parts: impl Iterator<Item = &'a str>, between: &str) -> String {
    let parts: Vec<&str> = parts
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(between)
}

/// A file's name without its extension.
fn stem(name: &str) -> &str {
    let stem = Path::new(name).file_stem();
    stem.and_then(|stem| stem.to_str()).unwrap_or(name)
}

fn beginning(text: &str, most: usize) -> &str {
    let cut = text.char_indices().nth(most);
    cut.map_or(text, |(at, _)| &text[..at])
}

fn end(text: &str, most: usize) -> &str {
    let from = most.checked_sub(1);
    let cut = from.and_then(|from| text.char_indices().rev().nth(from));
    cut.map_or(text, |(at, _)| &text[at..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_part_has_a_line_of_its_own() {
        let parts = Parts {
            path: "wiki/study",
            tags: "product/benchmarks\ncourses",
            title: "Piekarnia",
            name: "p-01.md",
            l0: "Najlepszy chleb\nw  mieście.",
        };
        assert_eq!(
            parts.lead(),
            "wiki › study\nproduct/benchmarks, courses\nPiekarnia\nNajlepszy chleb w mieście."
        );
    }

    #[test]
    fn what_is_missing_leaves_no_line() {
        let lead = |path, title, name| {
            let (tags, l0) = ("", " \n");
            Parts {
                path,
                tags,
                title,
                name,
                l0,
            }
            .lead()
        };
        assert_eq!(lead("wiki", "", "umowa najmu.md"), "wiki\numowa najmu");
        assert_eq!(lead("", "", "umowa.pl.md"), "umowa.pl");
        assert_eq!(lead("", " ", ".md"), ".md");
        assert_eq!(lead("", "Umowa", "u.md"), "Umowa");
        assert_eq!(Parts::default().lead(), "");
    }

    #[test]
    fn each_part_is_cut_to_its_bound_between_characters() {
        // Two and three bytes a letter.
        let long = "łó€".repeat(500);
        let path = format!("{long}/blisko");
        let parts = Parts {
            path: &path,
            tags: &long,
            title: &long,
            name: "a.md",
            l0: &long,
        };
        let lead = parts.lead();
        let lines: Vec<&str> = lead.lines().collect();
        let counts: Vec<usize> = lines.iter().map(|line| line.chars().count()).collect();
        assert_eq!(counts, [PATH, TAGS, TITLE, L0]);
        assert!(lines[0].ends_with("€ › blisko"), "a path keeps its end");
        assert!(lines[1..].iter().all(|line| long.starts_with(line)));
        // One as long as its bound is whole.
        let just = "ż".repeat(PATH);
        assert_eq!(end(&just, PATH), just);
        assert_eq!(beginning(&just, PATH), just);
    }
}
