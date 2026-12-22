//! A question taken apart: the words looked for, those that must not be
//! there, and what the encoder is asked.
//!
//! - `lodz umow` — both words, the last one a beginning (`umowa`).
//! - `"umowa najmu"` — the two side by side; `„…”`, `“…”` and `«…»` too.
//! - `-kaucja` — not where this stands.
//!
//! A word with a mark inside (`keeper-hq`, `2026-12-22`) is its parts side
//! by side.

use std::ops::Range;

use crate::fold::{each_word, each_word_of};

const QUOTES: [char; 6] = ['"', '„', '“', '”', '«', '»'];

/// The words looked for at most, and those shut out: a pasted page is asked
/// for its meaning, by its first words.
const MOST: usize = 24;
const MOST_WITHOUT: usize = 8;

/// The words of one phrase: past them it is told by its beginning. With all
/// the units there are at most 64, a bit each.
const PHRASE: usize = 16;
const WORDS: usize = 64;

#[derive(Debug, Default)]
pub struct Question {
    pub units: Vec<Unit>,
    pub without: Vec<Unit>,
    /// The question in the person's own words, without what it shuts out.
    pub meant: String,
    /// Whether a word of the units begins with each byte.
    begins: Vec<bool>,
}

/// One word, or several side by side.
#[derive(Debug, PartialEq)]
pub struct Unit {
    words: Vec<String>,
    /// The words of the units before it.
    before: usize,
    /// The last word is a beginning.
    open: bool,
    /// In quotes: always looked for as it stands.
    pub quoted: bool,
    /// How much it says of what is asked.
    pub weight: f32,
}

/// A text's words as a question looks at them. One is reused from text to
/// text: a ranking reads thousands, and nearly every word in them is none of
/// the question's.
#[derive(Default)]
pub struct Words {
    count: usize,
    /// The words that are of the question, in order.
    found: Vec<Found>,
}

struct Found {
    /// Which of the text's words it is, and where it stands.
    word: usize,
    place: Range<usize>,
    /// A bit for each word of the question it is, or begins with.
    exact: u64,
    begun: u64,
}

impl Words {
    pub fn read(&mut self, text: &str, question: &Question) {
        self.found.clear();
        self.count = each_word_of(text, &question.begins, |count, place, word| {
            let (mut exact, mut begun) = (0, 0);
            for (at, asked) in question.words().enumerate() {
                exact |= u64::from(asked == word) << at;
                begun |= u64::from(word.starts_with(asked)) << at;
            }
            if begun != 0 {
                self.found.push(Found {
                    word: count,
                    place,
                    exact,
                    begun,
                });
            }
        });
    }

    pub fn len(&self) -> usize {
        self.count
    }
}

/// Where a unit stands in a text: its first and last word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub unit: usize,
    pub first: usize,
    pub last: usize,
    /// Where its first word begins and its last one ends.
    pub start: usize,
    pub end: usize,
    /// Whole words, not a beginning of a longer one.
    pub exact: bool,
}

impl Question {
    pub fn of(text: &str) -> Self {
        let mut question = Self::default();
        // The last word looked for, and whether it may be only begun.
        let mut last: Option<(Vec<String>, bool)> = None;
        let mut rest = text.trim();
        while !rest.is_empty() {
            let shut = rest
                .strip_prefix('-')
                .filter(|after| after.starts_with(|c: char| c != '-' && !c.is_whitespace()));
            rest = shut.unwrap_or(rest);
            let (part, quoted, closed, after) = match rest.strip_prefix(QUOTES) {
                Some(inside) => match inside.split_once(QUOTES) {
                    Some((part, after)) => (part, true, true, after),
                    // Still being typed.
                    None => (inside, true, false, ""),
                },
                None => {
                    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    (&rest[..end], false, false, &rest[end..])
                }
            };
            rest = after.trim_start();
            let mut words = Vec::new();
            each_word(part, |_, word| words.push(word.to_owned()));
            if words.is_empty() {
                continue;
            }
            let whole = words.len() <= PHRASE;
            words.truncate(PHRASE);
            let unit = Unit {
                weight: words.iter().map(|word| weight(word)).sum(),
                open: false,
                quoted,
                before: 0,
                words,
            };
            if shut.is_some() {
                if question.without.len() < MOST_WITHOUT {
                    question.without.push(unit);
                }
                continue;
            }
            if !question.meant.is_empty() {
                question.meant.push(' ');
            }
            question.meant.push_str(part.trim());
            last = Some((unit.words.clone(), !closed && whole));
            if let Some(same) = question.units.iter_mut().find(|u| u.words == unit.words) {
                same.quoted |= unit.quoted;
            } else if question.units.len() < MOST
                && question.words().count() + unit.words.len() <= WORDS
            {
                question.units.push(unit);
            }
        }
        // What is shut out after it does not end it: `umow -aneks`.
        if let Some((words, true)) = last {
            let last = question.units.iter_mut().find(|unit| unit.words == words);
            last.into_iter().for_each(|unit| unit.open = true);
        }
        // A letter beside other words (`w`, `z`, `a`, or a word just begun)
        // stands in every text and in few names: it finds nothing and would
        // leave out what the others found.
        if question.units.iter().any(|unit| !unit.letter()) {
            question.units.retain(|unit| !unit.letter());
        }
        let mut before = 0;
        for unit in &mut question.units {
            unit.before = before;
            before += unit.words.len();
        }
        let mut begins = vec![false; 256];
        for first in question.words().filter_map(|word| word.as_bytes().first()) {
            begins[usize::from(*first)] = true;
        }
        question.begins = begins;
        question
    }

    /// The words of every unit, one after another.
    fn words(&self) -> impl Iterator<Item = &str> {
        self.units
            .iter()
            .flat_map(|unit| &unit.words)
            .map(String::as_str)
    }

    /// Every unit, a bit each.
    pub fn all(&self) -> u32 {
        self.bits(|_| true)
    }

    pub fn quoted(&self) -> u32 {
        self.bits(|unit| unit.quoted)
    }

    fn bits(&self, which: impl Fn(&Unit) -> bool) -> u32 {
        let units = self.units.iter().enumerate();
        units
            .filter(|(_, unit)| which(unit))
            .fold(0, |bits, (index, _)| bits | 1 << index)
    }

    /// The weight of every unit whose bit is in `bits`.
    pub fn weight(&self, bits: u32) -> f32 {
        let units = self.units.iter().enumerate();
        units
            .filter(|(index, _)| bits & 1 << index != 0)
            .map(|(_, unit)| unit.weight)
            .sum()
    }

    /// Where the units stand in `words`, in its order.
    pub fn marks(&self, words: &Words) -> Vec<Mark> {
        let mut marks = Vec::new();
        for (at, found) in words.found.iter().enumerate() {
            for (unit, asked) in self.units.iter().enumerate() {
                if let Some((last, exact)) = asked.stands(&words.found[at..]) {
                    marks.push(Mark {
                        unit,
                        first: found.word,
                        last: last.word,
                        start: found.place.start,
                        end: last.place.end,
                        exact,
                    });
                }
            }
        }
        marks
    }
}

/// The words a question is held together by, in the languages its writers
/// ask in. They are looked for as any other and say little of what is asked:
/// `where do secrets live` is about secrets.
const LITTLE: &str =
    " a about an and any are as at be but by can could did do does for from had has \
    have how if in into is it its may my not of on or our should that the their there these they \
    this to was we were what when where which who why will with would you your \
    albo ale bez bo by byl byla bylo byly co czy dla do gdy gdzie go i ich ile im ja jak jaka jaki \
    jakie jako je jego jej jest jesli juz kiedy kto ktora ktore ktory lub ma mam mi moj moja moje \
    moze my na nad nie niz o od on ona oraz po pod przed przez przy sa sie ta tak tam te tego tej \
    ten to tu tylko tym u w we wiec z za ze zeby ";

fn weight(word: &str) -> f32 {
    if word.contains(|c: char| c.is_numeric()) {
        return 1.0;
    }
    if LITTLE.split(' ').any(|little| little == word) {
        return 0.15;
    }
    match word.chars().count() {
        1 | 2 => 0.4,
        3 => 0.7,
        _ => 1.0,
    }
}

impl Unit {
    /// A single letter: looked for in titles and file names alone.
    fn letter(&self) -> bool {
        let mut letters = self.words.iter().flat_map(|word| word.chars());
        let alone = letters.next().is_some_and(char::is_alphabetic) && letters.next().is_none();
        alone && !self.quoted
    }

    /// The unit as FTS5 is asked for it. Its words are letters and digits,
    /// so nothing in them reads as an operator.
    pub fn expression(&self) -> String {
        let columns = if self.letter() { "{title name} : " } else { "" };
        let open = if self.open { " *" } else { "" };
        format!("{columns}\"{}\"{open}", self.words.join(" "))
    }

    /// The unit as a folder's path or a passage's headings are asked for it;
    /// none for a letter.
    pub fn path_expression(&self) -> Option<String> {
        (!self.letter()).then(|| self.expression())
    }

    /// Where the unit ends when it begins with the first of `found`, and
    /// whether it stands there as whole words.
    fn stands<'a>(&self, found: &'a [Found]) -> Option<(&'a Found, bool)> {
        let first = found.first()?.word;
        let last = self.words.len() - 1;
        for at in 0..=last {
            let found = found.get(at).filter(|found| found.word == first + at)?;
            let bit = 1_u64 << (self.before + at);
            let whole = found.exact & bit != 0;
            if at == last && (whole || self.open && found.begun & bit != 0) {
                return Some((found, whole));
            }
            if !whole {
                return None;
            }
        }
        None
    }
}

/// How near one another the units of `marks` stand, 0 to 1: 1 when every
/// unit of the question is there and none stands between them.
pub fn nearness(marks: &[Mark], units: usize) -> f32 {
    let mut seen = [0_u32; MOST];
    let mut distinct = 0;
    for mark in marks {
        if seen[mark.unit % MOST] == 0 {
            distinct += 1;
        }
        seen[mark.unit % MOST] += 1;
    }
    if distinct < 2 {
        return 0.0;
    }
    // The shortest run of marks that has each of them.
    let mut inside = [0_u32; MOST];
    let (mut have, mut from, mut least) = (0, 0, usize::MAX);
    for to in 0..marks.len() {
        let unit = marks[to].unit % MOST;
        inside[unit] += 1;
        have += usize::from(inside[unit] == 1);
        while have == distinct {
            let run: Range<usize> = marks[from].first..marks[to].last + 1;
            let filled = marks[from..=to]
                .iter()
                .map(|mark| mark.last + 1 - mark.first)
                .sum::<usize>();
            least = least.min(run.len().saturating_sub(filled));
            let unit = marks[from].unit % MOST;
            inside[unit] -= 1;
            have -= usize::from(inside[unit] == 0);
            from += 1;
        }
    }
    let between = least as f32;
    distinct as f32 / units.max(1) as f32 * (4.0 / (4.0 + between))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expressions(units: &[Unit]) -> Vec<String> {
        units.iter().map(Unit::expression).collect()
    }

    #[test]
    fn a_question_is_words_phrases_and_what_it_shuts_out() {
        let question = Question::of("  Łódź \"Umowa  najmu\" -kaucja -\"z góry\" keeper-hq czyn");
        assert_eq!(
            expressions(&question.units),
            ["\"lodz\"", "\"umowa najmu\"", "\"keeper hq\"", "\"czyn\" *"]
        );
        assert_eq!(expressions(&question.without), ["\"kaucja\"", "\"z gory\""]);
        assert_eq!(question.meant, "Łódź Umowa  najmu keeper-hq czyn");
        assert_eq!(question.quoted(), 0b10);
        assert_eq!(question.all(), 0b1111);
    }

    #[test]
    fn a_phrase_being_typed_ends_in_a_beginning() {
        let typed = Question::of("„umowa naj");
        assert_eq!(expressions(&typed.units), ["\"umowa naj\" *"]);
        let done = Question::of("„umowa najmu”");
        assert_eq!(expressions(&done.units), ["\"umowa najmu\""]);
    }

    #[test]
    fn a_letter_beside_words_is_left_out_and_alone_is_looked_for_in_names() {
        let question = Question::of("umowa z bankiem k");
        assert_eq!(expressions(&question.units), ["\"umowa\"", "\"bankiem\""]);
        assert_eq!(question.meant, "umowa z bankiem k");
        let question = Question::of("k");
        assert_eq!(expressions(&question.units), ["{title name} : \"k\" *"]);
        // A number of one digit says something.
        assert_eq!(Question::of("umowa 5").units.len(), 2);
    }

    #[test]
    fn what_holds_a_question_together_says_little_of_it() {
        let question = Question::of("Gdzie są hasła");
        let weights: Vec<f32> = question.units.iter().map(|unit| unit.weight).collect();
        assert_eq!(weights, [0.15, 0.15, 1.0]);
        assert_eq!(Question::of("AI").units[0].weight, 0.4);
        assert_eq!(Question::of("v2").units[0].weight, 1.0);
        // Every one of them is written as it is read.
        assert!(LITTLE
            .split_whitespace()
            .all(|word| crate::fold::folded(word) == word));
    }

    #[test]
    fn what_says_nothing_asks_nothing() {
        for text in ["", " — … ", "-", "--", "\"\"", "- -"] {
            let question = Question::of(text);
            assert!(question.units.is_empty(), "{text:?}");
            assert!(question.without.is_empty(), "{text:?}");
        }
        let question = Question::of("-kaucja");
        assert!(question.units.is_empty() && question.without.len() == 1);
        // As FTS5 operators they would be another question.
        let question = Question::of("AND NOT (a* NEAR/2 ^b) title:x");
        assert!(expressions(&question.units).iter().all(|e| e.contains('"')));
        assert_eq!(Question::of(&"słowo1 ".repeat(200)).units.len(), 1);
        let many: Vec<String> = (0..200).map(|i| format!("słowo{i}")).collect();
        assert_eq!(Question::of(&many.join(" ")).units.len(), MOST);
        // A page in quotes is told by its beginning.
        let question = Question::of(&format!("\"{}", many.join(" ")));
        assert_eq!(question.words().count(), PHRASE);
        assert!(!question.units[0].open);
    }

    #[test]
    fn a_mark_knows_where_it_stands() {
        let text = "w Ło\u{301}dzi, 3 maja";
        let question = Question::of("lodz \"3 maja\"");
        let mut words = Words::default();
        words.read(text, &question);
        assert_eq!(words.len(), 4);
        let places = |asked: &str| {
            let question = Question::of(asked);
            let mut words = Words::default();
            words.read(text, &question);
            let marks = question.marks(&words);
            marks
                .iter()
                .map(|m| &text[m.start..m.end])
                .collect::<Vec<_>>()
        };
        assert_eq!(places("lodz"), ["Ło\u{301}dzi"]);
        assert_eq!(places("\"3 maja\" lodzi"), ["Ło\u{301}dzi", "3 maja"]);
    }

    #[test]
    fn a_phrase_stands_only_where_every_word_of_it_does() {
        let marks = |asked: &str, text: &str| {
            let question = Question::of(asked);
            let mut words = Words::default();
            words.read(text, &question);
            let marks = question.marks(&words);
            marks
                .iter()
                .map(|m| (m.unit, m.first, m.last))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            marks("\"a b a\"", "a b x a b a b a"),
            [(0, 3, 5), (0, 5, 7)]
        );
        assert_eq!(
            marks("\"umowa naj", "umowa, najmu; umowa najem umowa"),
            [(0, 0, 1), (0, 2, 3)]
        );
        assert!(marks("\"umowa naj\"", "umowa najmu").is_empty());
        assert!(marks("keeper-hq", "keeper and hq").is_empty());
        assert_eq!(
            marks("x1 keeper-hq y1", "y1 keeper hq x1"),
            [(2, 0, 0), (1, 1, 2), (0, 3, 3)]
        );
    }

    #[test]
    fn marks_stand_where_the_words_do_and_near_is_near() {
        let question = Question::of("umowa najm");
        let mut words = Words::default();
        let mut near = |text: &str| {
            words.read(text, &question);
            nearness(&question.marks(&words), 2)
        };
        assert_eq!(near("Umowa najmu mieszkania"), 1.0);
        assert!(near("umowa o którą chodzi, to najem, nie: najm") < 0.5);
        assert!(near("umowa. a dalej najmu") > near("umowa, a dużo dalej jest o najmu"));
        assert_eq!(near("umowa, umowa"), 0.0);
        words.read("Najmu umowa", &question);
        let marks = question.marks(&words);
        let marks: Vec<_> = marks.iter().map(|m| (m.unit, m.first, m.exact)).collect();
        assert_eq!(marks, [(1, 0, false), (0, 1, true)]);
    }
}
