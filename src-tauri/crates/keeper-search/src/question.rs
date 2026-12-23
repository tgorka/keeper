//! A question taken apart: the words looked for, those that must not be
//! there, and what the encoder is asked.
//!
//! - `lodz umow` — both words, the last one a beginning (`umowa`).
//! - `"umowa najmu"` — the two side by side; `„…”`, `“…”` and `«…»` too.
//! - `-kaucja` — not where this stands.
//!
//! A word with a mark inside (`keeper-hq`, `2026-12-22`) is its parts side
//! by side; a path (`docs/umowa`) is a word for each of its steps, since a
//! folder's name and a file's stand apart.
//!
//! The words that only hold a question together (`gdzie`, `jest`, `where`)
//! and single letters are left out while there is another word: a thing that
//! has nothing else is no answer, and one that lacks them is.

use std::ops::{Range, RangeInclusive};

use crate::drive::Name;
use crate::fold::{each_name_of, each_part, each_word, each_word_of};

const QUOTES: [char; 6] = ['"', '„', '“', '”', '«', '»'];

/// The words looked for at most, and those shut out: a pasted page is asked
/// for its meaning, by its first words.
const MOST: usize = 24;
const MOST_WITHOUT: usize = 8;

/// The words of one phrase: past them it is told by its beginning. With all
/// the units there are at most 64, a bit each.
const PHRASE: usize = 16;
const WORDS: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct Question {
    pub units: Vec<Unit>,
    pub without: Vec<Unit>,
    /// The question in the person's own words, without what it shuts out.
    pub meant: String,
    /// Whether a word of the units begins with each byte.
    begins: Vec<bool>,
    /// What the other forms of each of the units' words begin with; empty
    /// for a word looked for as it is.
    forms: Vec<String>,
}

/// One word, or several side by side.
#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    words: Vec<String>,
    /// The words of the units before it.
    before: usize,
    /// The last word is a beginning.
    pub open: bool,
    /// What the word's other forms begin with ([`Question::with_forms`]).
    form: Option<String>,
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
    /// Which of the text's words it is, and where it stands. A name of source
    /// code that is made of several goes on to its `last`.
    word: usize,
    last: usize,
    /// The name it is a part of; 0 for a word that stands for itself.
    name: usize,
    place: Range<usize>,
    /// A bit for each word of the question it is, begins with, or may be
    /// another form of.
    exact: u64,
    begun: u64,
    formed: u64,
}

impl Words {
    pub fn read(&mut self, text: &str, question: &Question) {
        let Self { count, found } = self;
        found.clear();
        *count = each_word_of(text, &question.begins, |at, place, word| {
            found.extend(question.found(at..=at, 0, place, word));
        });
    }

    /// The same of source code, where a name is told whole and as each of the
    /// words it is made of. Those are counted: whole it stands for all of them.
    pub fn read_code(&mut self, text: &str, question: &Question) {
        let Self { count, found } = self;
        found.clear();
        *count = each_name_of(text, &question.begins, |words, place| {
            let name = text.get(place.clone()).unwrap_or_default();
            let (mut part, of) = (words.start, words.start + 1);
            // Before its parts, as it begins with the first of them.
            each_word(name, |_, word| {
                let whole = words.start..=words.end - 1;
                found.extend(question.found(whole, 0, place.clone(), word));
            });
            each_part(name, |at, word| {
                let at = place.start + at.start..place.start + at.end;
                found.extend(question.found(part..=part, of, at, word));
                part += 1;
            });
        });
    }

    pub fn len(&self) -> usize {
        self.count
    }
}

/// How a word of a text is the one looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Whole,
    /// It goes on where the question's is only begun.
    Begun,
    /// It is another form of it, or a word that begins as one would.
    Form,
}

/// The units had, a bit each, those of them had as they were asked for, and
/// of these those that are not only begun.
#[derive(Clone, Copy, Debug, Default)]
pub struct Has {
    pub any: u32,
    pub sure: u32,
    pub whole: u32,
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
    pub how: How,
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
            if shut.is_some() {
                if question.without.len() < MOST_WITHOUT {
                    question.without.extend(Unit::of(part, quoted));
                }
                continue;
            }
            let steps: &[char] = if quoted { &[] } else { &['/', '\\'] };
            let units: Vec<Unit> = part
                .split(steps)
                .filter_map(|step| Unit::of(step, quoted))
                .collect();
            if let Some(unit) = units.last() {
                last = Some((unit.words.clone(), !closed && unit.words.len() < PHRASE));
                if !question.meant.is_empty() {
                    question.meant.push(' ');
                }
                question.meant.push_str(part.trim());
            }
            for unit in units {
                question.look_for(unit);
            }
        }
        // What is shut out after it does not end it: `umow -aneks`.
        if let Some((words, true)) = last {
            let last = question.units.iter_mut().find(|unit| unit.words == words);
            last.into_iter().for_each(|unit| unit.open = true);
        }
        // A letter alone (or a word just begun) stands in every text and in
        // few names; a word that holds a question together, in every one.
        for idle in [Unit::letter, Unit::little] {
            if question.units.iter().any(|unit| !idle(unit)) {
                question.units.retain(|unit| !idle(unit));
            }
        }
        question.settle();
        question
    }

    /// The question asked for its words' other forms too: `umowę` for
    /// `umowa`, `umowy` and `umowach`. A word of five letters or more is one
    /// of all that share it but its last two letters, at least four of them.
    /// Polish and English end their words so; what else begins the same
    /// (`kontrakt` for `konto`) is worth no more than a guess.
    pub fn with_forms(mut self) -> Self {
        for unit in &mut self.units {
            unit.form = match unit.words.as_slice() {
                [word] if !unit.quoted && word.chars().all(char::is_alphabetic) => {
                    let letters = word.chars().count();
                    let kept = letters.saturating_sub(2).max(4);
                    (letters >= 5).then(|| word.chars().take(kept).collect())
                }
                _ => None,
            };
        }
        self.settle();
        self
    }

    /// The question as source code is asked it: for its words as they are, and
    /// their beginnings where those say something ([`Unit::is_open_in_code`]).
    pub fn of_code(&self) -> Self {
        let mut question = self.clone();
        for unit in &mut question.units {
            unit.open = unit.is_open_in_code();
            unit.form = None;
        }
        question.settle();
        question
    }

    /// What the reader of a text needs at hand, from the units as they are.
    fn settle(&mut self) {
        let mut before = 0;
        self.forms.clear();
        self.begins = vec![false; 256];
        for unit in &mut self.units {
            unit.before = before;
            before += unit.words.len();
            for word in &unit.words {
                if let Some(first) = word.as_bytes().first() {
                    self.begins[usize::from(*first)] = true;
                }
                self.forms.push(unit.form.clone().unwrap_or_default());
            }
        }
    }

    fn look_for(&mut self, unit: Unit) {
        if let Some(same) = self.units.iter_mut().find(|u| u.words == unit.words) {
            same.quoted |= unit.quoted;
        } else if self.units.len() < MOST && self.words().count() + unit.words.len() <= WORDS {
            self.units.push(unit);
        }
    }

    /// The word `word` of a text, or the several it stands for, if the question
    /// has it; `name` is the one it is a part of.
    fn found(
        &self,
        at: RangeInclusive<usize>,
        name: usize,
        place: Range<usize>,
        word: &str,
    ) -> Option<Found> {
        let (mut exact, mut begun, mut formed) = (0, 0, 0);
        for (at, (asked, form)) in self.words().zip(&self.forms).enumerate() {
            exact |= u64::from(asked == word) << at;
            begun |= u64::from(word.starts_with(asked)) << at;
            formed |= u64::from(!form.is_empty() && word.starts_with(form.as_str())) << at;
        }
        (begun | formed != 0).then(|| Found {
            word: *at.start(),
            last: *at.end(),
            name,
            place,
            exact,
            begun,
            formed,
        })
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

    /// Where the units `had` stand in a title known by what its words begin
    /// with. `None` where that does not tell them from its other words.
    pub fn marks_of(&self, name: Name, had: Has) -> Option<Vec<Mark>> {
        let mut marks = Vec::new();
        for (unit, asked) in self.units.iter().enumerate() {
            let bit = 1 << unit;
            if had.any & bit == 0 {
                continue;
            }
            let at = match asked.words.as_slice() {
                [word] => name.place_of(word)?,
                _ => return None,
            };
            marks.push(Mark {
                unit,
                first: at,
                last: at,
                start: 0,
                end: 0,
                how: match (had.whole & bit, had.sure & bit) {
                    (0, 0) => How::Form,
                    (0, _) => How::Begun,
                    _ => How::Whole,
                },
            });
        }
        marks.sort_by_key(|mark| mark.first);
        Some(marks)
    }

    /// Where the units stand in `words`, in its order.
    pub fn marks(&self, words: &Words) -> Vec<Mark> {
        let mut marks = Vec::new();
        for (at, found) in words.found.iter().enumerate() {
            for (unit, asked) in self.units.iter().enumerate() {
                if let Some((last, how)) = asked.stands(&words.found[at..]) {
                    marks.push(Mark {
                        unit,
                        first: found.word,
                        last: last.last,
                        start: found.place.start,
                        end: last.place.end,
                        how,
                    });
                }
            }
        }
        marks
    }
}

/// The words a question is held together by, in the languages its writers
/// ask in: `where do secrets live` is about secrets.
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
    match word.chars().count() {
        1 | 2 => 0.4,
        3 => 0.7,
        _ => 1.0,
    }
}

impl Unit {
    /// The words of `text` side by side; none when it has none.
    fn of(text: &str, quoted: bool) -> Option<Self> {
        let mut words = Vec::new();
        each_word(text, |_, word| words.push(word.to_owned()));
        words.truncate(PHRASE);
        (!words.is_empty()).then(|| Self {
            weight: words.iter().map(|word| weight(word)).sum(),
            words,
            before: 0,
            open: false,
            form: None,
            quoted,
        })
    }

    /// A word that only holds a question together.
    fn little(&self) -> bool {
        let words = self.words.as_slice();
        !self.quoted && matches!(words, [word] if LITTLE.split(' ').any(|little| little == word))
    }

    /// A single letter: looked for in titles and file names alone.
    pub fn letter(&self) -> bool {
        let mut letters = self.words.iter().flat_map(|word| word.chars());
        let alone = letters.next().is_some_and(char::is_alphabetic) && letters.next().is_none();
        alone && !self.quoted
    }

    /// Whether the last word is a beginning in source code too. Of three letters
    /// it is one in nearly every passage: it says nothing, and measured, listing
    /// those took ten times as long as with a letter more.
    pub fn is_open_in_code(&self) -> bool {
        let last = self.words.last();
        self.open && last.is_some_and(|word| word.chars().count() > 3)
    }

    /// The unit as FTS5 is asked for it. Its words are letters and digits,
    /// so nothing in them reads as an operator.
    pub fn expression(&self) -> String {
        let open = if self.open { " *" } else { "" };
        self.whole_expression() + open
    }

    /// The same for the unit with nothing after it.
    pub fn whole_expression(&self) -> String {
        let columns = if self.letter() { "{title name} : " } else { "" };
        format!("{columns}\"{}\"", self.words.join(" "))
    }

    /// The most words of a title it can stand for, by what is known of the
    /// title: 0 when it is not there.
    pub fn most_of(&self, name: Name) -> usize {
        let times = self.words.iter().map(|word| name.most_of(word));
        times.min().unwrap_or_default() * self.words.len()
    }

    /// The unit as a folder's path or a passage's headings are asked for it;
    /// none for a letter.
    pub fn path_expression(&self) -> Option<String> {
        (!self.letter()).then(|| self.expression())
    }

    /// The word's other forms as FTS5 is asked for them. The word itself, and
    /// what it is a beginning of, are among them.
    pub fn form_expression(&self) -> Option<String> {
        self.form.as_ref().map(|form| format!("\"{form}\" *"))
    }

    /// Where the unit ends when it begins with the first of `found`, and how
    /// it stands there. The words side by side are a text's own, or all of them
    /// parts of one name, as the index has them.
    fn stands<'a>(&self, found: &'a [Found]) -> Option<(&'a Found, How)> {
        let first = found.first()?;
        let mut stood = (first, self.how(first, 0)?);
        let mut left = &found[1..];
        for at in 1..self.words.len() {
            let next = stood.0.last + 1;
            // In source code a name and the first of its words begin alike.
            let here = left.iter().enumerate();
            let here = here.take_while(|(_, found)| found.word <= next);
            let mut here = here.filter(|(_, at)| at.word == next && at.name == first.name);
            let (place, found, how) =
                here.find_map(|(place, found)| Some((place, found, self.how(found, at)?)))?;
            stood = (found, how);
            left = &left[place + 1..];
        }
        Some(stood)
    }

    /// How `found` is the unit's word at `at`; `None` where it is another.
    fn how(&self, found: &Found, at: usize) -> Option<How> {
        let bit = 1_u64 << (self.before + at);
        if found.exact & bit != 0 {
            Some(How::Whole)
        } else if at + 1 == self.words.len() && self.open && found.begun & bit != 0 {
            Some(How::Begun)
        } else {
            (found.formed & bit != 0).then_some(How::Form)
        }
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
    fn what_only_holds_a_question_together_is_not_looked_for() {
        let words = |text: &str| expressions(&Question::of(text).units);
        assert_eq!(words("Gdzie są hasła"), ["\"hasla\" *"]);
        assert_eq!(
            words("where do secrets live"),
            ["\"secrets\"", "\"live\" *"]
        );
        assert_eq!(words("umowa do"), ["\"umowa\""]);
        // Until there is nothing else, or it is asked for in quotes.
        assert_eq!(words("do it"), ["\"do\"", "\"it\" *"]);
        assert_eq!(words("co w"), ["\"co\""]);
        assert_eq!(words("\"to\" umowa"), ["\"to\"", "\"umowa\" *"]);
        // The encoder is asked for all of it.
        assert_eq!(Question::of("gdzie są hasła").meant, "gdzie są hasła");
        // Every one of them is written as it is read.
        assert!(LITTLE
            .split_whitespace()
            .all(|word| crate::fold::folded(word) == word));
    }

    #[test]
    fn a_path_is_a_word_for_each_of_its_steps() {
        let words = |text: &str| expressions(&Question::of(text).units);
        assert_eq!(words("docs/umow"), ["\"docs\"", "\"umow\" *"]);
        assert_eq!(
            words("Projekty\\docs\\e2e.md x7"),
            ["\"projekty\"", "\"docs\"", "\"e2e md\"", "\"x7\" *"]
        );
        assert_eq!(words("/docs/"), ["\"docs\" *"]);
        assert_eq!(Question::of("docs/umowa").meant, "docs/umowa");
        assert_eq!(words("\"docs/umowa\""), ["\"docs umowa\""]);
        assert_eq!(
            expressions(&Question::of("x7 -a7/b7").without),
            ["\"a7 b7\""]
        );
    }

    #[test]
    fn a_word_s_other_forms_begin_as_it_does() {
        let forms = |text: &str| -> Vec<Option<String>> {
            let question = Question::of(text).with_forms();
            question.units.iter().map(Unit::form_expression).collect()
        };
        assert_eq!(forms("umowę"), [Some("\"umow\" *".to_owned())]);
        assert_eq!(forms("mieszkania"), [Some("\"mieszkan\" *".to_owned())]);
        // Too short, a number in it, more than a word, or in quotes.
        assert_eq!(
            forms("dom2026 auto keeper-hq \"umowa\""),
            [None, None, None, None]
        );
        assert_eq!(Question::of("umowę").units[0].form_expression(), None);

        let question = Question::of("umowę najmu").with_forms();
        let mut words = Words::default();
        words.read("umowa, umowach i umowe; umo, najmem", &question);
        let marks = question.marks(&words);
        let marks: Vec<_> = marks.iter().map(|m| (m.unit, m.first, m.how)).collect();
        assert_eq!(
            marks,
            [
                (0, 0, How::Form),
                (0, 1, How::Form),
                (0, 3, How::Whole),
                (1, 5, How::Form)
            ]
        );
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
        let marks: Vec<_> = marks.iter().map(|m| (m.unit, m.first, m.how)).collect();
        assert_eq!(marks, [(1, 0, How::Begun), (0, 1, How::Whole)]);
    }

    #[test]
    fn a_name_in_source_code_is_told_whole_and_by_its_words() {
        let marks = |asked: &str, text: &str| {
            let question = Question::of(asked);
            let mut words = Words::default();
            words.read_code(text, &question);
            let marks = question.marks(&words);
            let of = |m: &Mark| (text[m.start..m.end].to_owned(), m.first, m.last, m.how);
            (marks.iter().map(of).collect::<Vec<_>>(), words.len())
        };
        let text = "let theDay = parseDate(parse_date);";
        for (asked, found) in [
            ("\"date\"", vec![("Date", 4, 4), ("date", 6, 6)]),
            ("\"parsedate\"", vec![("parseDate", 3, 4)]),
            ("\"parseDate\"", vec![("parseDate", 3, 4)]),
            (
                "\"parse_date\"",
                vec![("parseDate", 3, 4), ("parse_date", 5, 6)],
            ),
            ("\"theDay parseDate\"", vec![("theDay = parseDate", 1, 4)]),
            ("\"theday parse date\"", vec![]),
            ("\"let day\"", vec![]),
        ] {
            let found: Vec<_> = found
                .into_iter()
                .map(|(text, first, last)| (text.to_owned(), first, last, How::Whole))
                .collect();
            assert_eq!(marks(asked, text), (found, 7), "{asked}");
        }
        // Begun, both the name and its first word are.
        let (begun, _) = marks("pars", "parseDate");
        let begun: Vec<_> = begun.iter().map(|m| (m.1, m.2, m.3)).collect();
        assert_eq!(begun, [(0, 1, How::Begun), (0, 0, How::Begun)]);
    }
}
