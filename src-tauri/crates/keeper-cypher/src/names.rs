//! The names a graph uses and how a query's words find them (JS/AD-4): case
//! never matters, a name without its namespace finds the one that ends so,
//! and a word nothing answers to is offered the nearest that does.

use std::collections::HashMap;

use unicode_normalization::UnicodeNormalization;

use crate::budget::LONGEST;
use crate::lexer::name_literal;
use crate::plan::Naming;
use crate::value::Text;

/// `name` as names are compared: composed, in lower case.
pub(crate) fn fold(name: &str) -> String {
    if name.is_ascii() {
        name.to_ascii_lowercase()
    } else {
        name.nfc().flat_map(char::to_lowercase).collect()
    }
}

/// `name` without its namespace, which ends at the first `:`; the whole of it
/// when it has none.
fn end(name: &str) -> &str {
    match name.split_once(':') {
        Some((_, end)) if !end.is_empty() => end,
        _ => name,
    }
}

/// One sort of names: the kinds, the relations, or the property keys.
#[derive(Clone, Debug, Default)]
pub struct Names {
    /// Whose they are; the property keys are nobody's.
    naming: Option<Naming>,
    list: Vec<Text>,
    ids: HashMap<Text, u32>,
    /// Folded whole names.
    whole: HashMap<String, Vec<u32>>,
    /// Folded names without their namespace.
    short: HashMap<String, Vec<u32>>,
    /// Other words for a name (`Folder` for `Collection`), folded, with the
    /// word as it is written.
    other: HashMap<String, (u32, &'static str)>,
}

/// What a name is of. A query finds each sort by itself: a key two nodes
/// have and one a relation has may end alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameOf {
    Kind,
    Relation,
    NodeKey,
    RelationKey,
}

/// What a word of a query names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    One(u32),
    /// Names that all end so.
    Many(Vec<u32>),
    None,
}

impl Names {
    pub(crate) fn of(naming: Naming) -> Self {
        Self {
            naming: Some(naming),
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, name: &str) -> u32 {
        if let Some(id) = self.ids.get(name) {
            return *id;
        }
        let id = u32::try_from(self.list.len()).unwrap_or(u32::MAX);
        let name = Text::name(name, self.naming);
        self.list.push(name.clone());
        self.whole.entry(fold(&name)).or_default().push(id);
        let short = end(&name);
        if short.len() < name.len() {
            self.short.entry(fold(short)).or_default().push(id);
        }
        self.ids.insert(name, id);
        id
    }

    pub(crate) fn also(&mut self, word: &'static str, name: &str) {
        let id = self.add(name);
        self.other.insert(fold(word), (id, word));
    }

    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }

    pub(crate) fn get(&self, id: u32) -> Text {
        self.list
            .get(id as usize)
            .cloned()
            .unwrap_or_else(|| Text::from(""))
    }

    pub(crate) fn find(&self, word: &str) -> Found {
        // No query can write one longer, and a value may be of any length.
        if word.len() > LONGEST {
            return Found::None;
        }
        if let Some(id) = self.ids.get(word) {
            return Found::One(*id);
        }
        let folded = fold(word);
        if let Some(ids) = self.whole.get(&folded) {
            return self.one(ids, word, |name| name);
        }
        if let Some((id, _)) = self.other.get(&folded) {
            return Found::One(*id);
        }
        self.short
            .get(&folded)
            .map_or(Found::None, |ids| self.one(ids, word, end))
    }

    /// The one of `ids` that `word` means. Names that differ only in how
    /// their letters are put together are told apart by it.
    fn one(&self, ids: &[u32], word: &str, part: fn(&str) -> &str) -> Found {
        let word = word.to_lowercase();
        let same = |id: &u32| part(&self.get(*id)).to_lowercase() == word;
        let mine: Vec<u32> = ids.iter().copied().filter(same).collect();
        match (ids, mine.as_slice()) {
            ([id], _) | (_, [id]) => Found::One(*id),
            _ => Found::Many(ids.to_vec()),
        }
    }

    /// The one of these that `text` names; itself when it names none.
    pub(crate) fn full(&self, text: &Text) -> Text {
        match self.find(text) {
            Found::One(id) => self.get(id),
            _ => text.clone(),
        }
    }

    /// Name `id` as a query writes it: without its namespace where that is
    /// enough, in backticks where it needs them.
    #[must_use]
    pub(crate) fn written(&self, id: u32) -> String {
        let name = self.get(id);
        let short = end(&name);
        if self.find(short) == Found::One(id) {
            name_literal(short)
        } else {
            name_literal(&name)
        }
    }

    /// [`Self::written`] of the name itself, one of these or not.
    pub(crate) fn literal(&self, name: &str) -> String {
        (self.ids.get(name)).map_or_else(|| name_literal(name), |id| self.written(*id))
    }

    /// Every word that finds one name.
    fn words(&self) -> impl Iterator<Item = String> + '_ {
        let names =
            (0..self.list.len()).filter_map(|id| Some(self.written(u32::try_from(id).ok()?)));
        names.chain(self.other.values().map(|(_, word)| (*word).to_owned()))
    }

    /// The word nearest to `word` that names something.
    pub(crate) fn nearest(&self, word: &str) -> Option<String> {
        let mut words: Vec<String> = self.words().collect();
        words.sort_unstable();
        closest(word, words)
    }

    /// Whether `word` begins a name, or is one.
    pub(crate) fn begins(&self, word: &str) -> bool {
        let word = fold(word);
        !word.is_empty()
            && self
                .whole
                .keys()
                .chain(self.short.keys())
                .chain(self.other.keys())
                .any(|name| name.starts_with(&word))
    }
}

/// The one of `words` that `word` most likely stands for: at most a third of
/// its letters differ, and one letter alone only when a single word is as
/// near.
pub(crate) fn closest<W: AsRef<str>>(word: &str, words: impl IntoIterator<Item = W>) -> Option<W> {
    let typed: Vec<char> = fold(word).chars().collect();
    let most = (typed.len() / 3).clamp(1, 3);
    let mut best: Option<(usize, usize, W)> = None;
    let mut ties = 0;
    for candidate in words {
        let name: Vec<char> = fold(candidate.as_ref())
            .chars()
            .filter(|c| *c != '`')
            .collect();
        if typed.is_empty() || name.is_empty() || (typed.len() < 3) != (name.len() < 3) {
            continue;
        }
        let away = distance(&typed, &name);
        if away == 0 || away > most {
            continue;
        }
        let apart = typed.len() - typed.iter().zip(&name).take_while(|(a, b)| a == b).count();
        match &best {
            Some((d, p, _)) if (*d, *p) < (away, apart) => {}
            Some((d, p, _)) if (*d, *p) == (away, apart) => ties += 1,
            _ => {
                best = Some((away, apart, candidate));
                ties = 0;
            }
        }
    }
    best.filter(|_| ties == 0 || typed.len() > 2)
        .map(|(_, _, word)| word)
}

/// How many letters to add, drop, change or swap with their neighbour to
/// make `b` of `a`.
fn distance(a: &[char], b: &[char]) -> usize {
    if a.len().abs_diff(b.len()) > 3 {
        return usize::MAX;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, y) in b.iter().enumerate() {
            let mut least = (last[j + 1] + 1)
                .min(row[j] + 1)
                .min(last[j] + usize::from(x != y));
            if i > 0 && j > 0 && *x == b[j - 1] && a[i - 1] == *y {
                least = least.min(before[j - 1] + 1);
            }
            row.push(least);
        }
        before = std::mem::replace(&mut last, row);
    }
    last[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_too_many_too_few_or_swapped_is_one_away() {
        let away = |a: &str, b: &str| {
            distance(
                &a.chars().collect::<Vec<_>>(),
                &b.chars().collect::<Vec<_>>(),
            )
        };
        assert_eq!(away("titel", "title"), 1);
        assert_eq!(away("colection", "collection"), 1);
        assert_eq!(away("folderr", "folder"), 1);
        assert_eq!(away("kitten", "sitting"), 3);
        assert_eq!(away("", "abc"), 3);
    }

    #[test]
    fn a_name_is_found_in_any_case_and_without_its_namespace() {
        let mut names = Names::default();
        let links = names.add("okf:links_to");
        let status = names.add("okf:status");
        let other = names.add("keeper:Status");
        let contains = names.add("contains");
        names.also("Folder", "Collection");
        assert_eq!(names.find("links_to"), Found::One(links));
        assert_eq!(names.find("LINKS_TO"), Found::One(links));
        assert_eq!(names.find("OKF:Links_To"), Found::One(links));
        assert_eq!(names.find("Contains"), Found::One(contains));
        assert_eq!(names.find("status"), Found::Many(vec![status, other]));
        assert_eq!(names.find("folder"), names.find("Collection"));
        assert_eq!(names.find("nothing"), Found::None);
        assert_eq!(names.written(links), "links_to");
        assert_eq!(names.written(status), "`okf:status`");
        assert_eq!(names.nearest("folderr").as_deref(), Some("Folder"));
        assert_eq!(names.nearest("linksto").as_deref(), Some("links_to"));
        assert_eq!(names.nearest("elephant"), None);
        assert!(names.begins("link") && names.begins("fold") && !names.begins("x"));
    }

    /// What a list of a graph's names prints, and a correction offers.
    #[test]
    fn a_name_is_written_short_only_when_no_other_ends_so() {
        let mut names = Names::default();
        let table = [
            ("Collection", "Collection"),
            ("okf:links_to", "links_to"),
            ("okf:status", "`okf:status`"),
            ("my:Status", "`my:Status`"),
            ("order_key", "order_key"),
            ("my:order_key", "`my:order_key`"),
            // The namespace ends at the first `:`.
            ("a:b:c", "`b:c`"),
            // What follows it is another name, whole.
            ("q:d:e", "`q:d:e`"),
            ("d:e", "e"),
            ("okf:near to", "`near to`"),
            ("my:Zażółć", "`Zażółć`"),
            ("my:2nd", "`2nd`"),
            ("my:a`b", "`a``b`"),
            ("my:end:", "`end:`"),
            // Nothing follows the namespace: there is no shorter name.
            ("my:", "`my:`"),
        ];
        for (name, _) in table {
            names.add(name);
        }
        for (name, expected) in table {
            assert_eq!(names.literal(name), expected, "{name}");
        }
        assert_eq!(names.literal("my:none"), "`my:none`");
    }

    /// `é` as one letter and as two is one name to a person, and yet two
    /// names can differ by it: the way a word is written decides.
    #[test]
    fn letters_put_together_otherwise_are_the_same_unless_both_are_there() {
        let mut names = Names::default();
        let one = names.add("my:Caf\u{e9}");
        assert_eq!(names.find("cafe\u{301}"), Found::One(one));
        let two = names.add("yr:Cafe\u{301}");
        assert_eq!(names.find("caf\u{e9}"), Found::One(one));
        assert_eq!(names.find("cafe\u{301}"), Found::One(two));
        assert_eq!(names.written(two), "`Cafe\u{301}`");
        assert_eq!(names.find("my:"), Found::None);
        let bare = names.add("my:");
        assert_eq!(names.find("MY:"), Found::One(bare));
    }

    #[test]
    fn a_single_letter_is_offered_only_the_one_other() {
        assert_eq!(closest("m", ["n"]), Some("n"));
        assert_eq!(closest("m", ["a", "b"]), None);
        assert_eq!(closest("m", ["note"]), None);
    }
}
