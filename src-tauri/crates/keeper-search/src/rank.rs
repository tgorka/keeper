//! Ranking (JS/AD-3).
//!
//! **Words.** A thing has a word in its title, its file's name, its tags, its
//! description and properties, its text, or its folder's path. What it is
//! worth is the share of the question's words it has, each by the best place
//! it stands in, and more when they stand near one another. When a thing has
//! them all, those that lack one are left out. `best` takes a word's other
//! forms for it too, at half its worth.
//!
//! **Meaning.** The nearest of its passages to the question ([`Meaning`]).
//! What has none of the question's words, or lacks one that others have, is
//! there when it is among the nearest of all.
//!
//! **A name.** In `best` a thing whose title, or its file's name, is the
//! question and nothing else stands before all others: it was asked for by
//! name. A likeness brings much to a thing that has most of the words, more
//! than the last word brings to the one that has them all.
//!
//! [`Meaning`]: crate::meaning::Meaning
//!
//! **What is counted how.** FTS5 lists the rows of each word, which costs a
//! tenth of what `bm25()` over them does, and is all a share of words needs.
//! `bm25()` is asked of a word in few enough rows to say anything. It orders
//! things of one score, and nothing a score is made of asks it, the choice of
//! a passage included: it depends on every other document of the domain, and
//! hits of several domains are merged by score.
//!
//! **What is read.** A score needs a thing's names and its best passage, and
//! a common word has more of them than there is time to read. What the lists
//! say of a thing is the most it can score ([`Bounds`]), so things are read
//! from the best of those down, until as many as are asked for stand above
//! the most that any other could. The answer is the same as if all had been
//! read. A passage is cut and marked for those alone that are answered.
//!
//! **Source code** has a hundred times the words of a drive's notes, and changes
//! nothing of which of those are found, nor of how they are ranked. Its words
//! are in a table of their own; a file of it that has every word leaves out no
//! note that lacks one; and what is found by such words alone has the places the
//! others leave, stands after what has the same score, and is worth no more for
//! having them in several passages. Two common words may stand in most of these
//! files, and only reading one says how near: [`CODE_READ`] are read, the best by
//! the lists, and the answer goes by those.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::time::Instant;

use keeper_graph_api::{
    GraphSearchMode, GraphSearchPartVm, GraphSearchReason, GraphSearchState, SearchNear,
    SearchQuestion, SearchRanked, SearchRanking, Until,
};
use rusqlite::{CachedStatement, Connection, OptionalExtension, Row};

use crate::drive::{Drive, Known, Memory};
use crate::excerpt;
use crate::lists::{listed, Lists};
use crate::meaning::{millionths, Near};
use crate::question::{nearness, Has, How, Mark, Question, Unit, Words};
use crate::store::{names_row, thing_of, Trouble};

/// The things read at once before it is looked whether they are enough. In
/// the file's order, so its pages are read once.
const AT_ONCE: usize = 64;

/// The files of source code that are read at most, where no more are asked for.
const CODE_READ: usize = 1_000;

/// What a word is worth by where it stands.
const TITLE: f32 = 0.9;
/// Added as the title or the name is nothing but the question.
const TITLE_WHOLE: f32 = 0.1;
/// A title that is nothing but the question, short of what sums lose.
const TITLE_ALL: f32 = TITLE + TITLE_WHOLE - 1e-4;
const TAGS: f32 = 0.8;
const ABOUT: f32 = 0.7;
const HEADING: f32 = 0.7;
const TEXT: f32 = 0.55;
/// In another passage than the one shown.
const ELSEWHERE: f32 = 0.45;
const FOLDER: f32 = 0.3;
/// The beginning of a longer word, of a whole one; and another form of it.
const BEGINNING: f32 = 0.9;
const FORM: f32 = 0.5;

/// How much of what is missing the words' nearness makes up for, and their
/// standing in several passages.
const NEAR: f32 = 0.4;
const OFTEN: f32 = 0.15;

/// The most each side brings to `best`: neither alone is certain.
const BY_WORDS: f32 = 0.9;
const BY_MEANING: f32 = 0.8;
/// More than words and meaning come to together at their best (`both`): what is
/// asked for by its whole name stands above it, and those among themselves as
/// they would without.
const BY_NAME: f32 = 0.98;
/// A thing found by its words is said to be found by its meaning too when
/// that brings as much as this.
const SAYS: f32 = 0.05;

pub fn rank(drive: &Drive, question: &SearchQuestion) -> Result<SearchRanking, Trouble> {
    let silent = drive.silent();
    let mut index = drive.index(silent);
    let mut asked = Question::of(&question.text);
    if question.mode == GraphSearchMode::Best {
        asked = asked.with_forms();
    }
    if asked.units.is_empty() || question.most == 0 {
        return Ok(SearchRanking {
            ranked: Vec::new(),
            index,
            late: false,
        });
    }
    let mut late = false;
    let since = Instant::now();
    let until = question.until.as_ref();
    let in_time = || match until.is_some_and(Until::over) {
        true => Err(Trouble::TimeUp),
        false => Ok(()),
    };
    in_time()?;
    let encoder = drive
        .encoder
        .as_ref()
        .filter(|_| question.mode != GraphSearchMode::Words);
    if let Some(encoder) = encoder {
        encoder.ask(&asked.meant);
    }
    let ranked = drive.readers.with(|db, lists| {
        // One look at the file, whatever is written meanwhile.
        let snapshot = db.unchecked_transaction()?;
        lists.renew(&snapshot)?;
        let mut wanted = Wanted {
            shut: HashSet::new(),
            nodes: question.nodes,
            silent,
            in_time: &in_time,
        };
        wanted.shut = shut_out(drive, db, &asked, &wanted)?;
        // The words are looked for while the encoder works.
        let mut worded = match question.mode {
            GraphSearchMode::Meaning if encoder.is_some() => None,
            _ => Some(Worded::of(drive, db, lists, &asked, &wanted)?),
        };
        let near = match encoder {
            None => Near::default(),
            Some(encoder) => match encoder.answer(&asked.meant, since, until) {
                Some(vector) => near(drive, question, &vector, &wanted),
                None => {
                    // The vector is kept when it comes, so asking again finds
                    // more.
                    index.meaning = GraphSearchState::Building;
                    late = true;
                    if worded.is_none() {
                        worded = Some(Worded::of(drive, db, lists, &asked, &wanted)?);
                    }
                    Near::default()
                }
            },
        };
        let bounds = Bounds::new(&asked, question.mode);
        let candidates = candidates(drive, &bounds, worded.as_ref(), &near);
        let mut judge = Judge::new(db, &asked, question.mode)?;
        let (code, others) = candidates.into_iter().partition(Candidate::is_code);
        let mut best = judge.best(others, question.most, usize::MAX, &in_time)?;
        let left = question.most.saturating_sub(best.len());
        if left > 0 {
            best.extend(judge.best(code, left, left.max(CODE_READ), &in_time)?);
            best.sort_unstable_by(|a, b| b.cmp(a));
        }
        let mut ranked = Vec::with_capacity(best.len());
        for candidate in best {
            ranked.extend(judge.shown(candidate)?);
        }
        Ok(ranked)
    });
    let ranked = ranked?;
    if !drive.keep {
        // What the last question met is over, and no writer says so.
        drive.well();
        index.problem = None;
    }
    Ok(SearchRanking {
        ranked,
        index,
        late,
    })
}

/// Whether anybody still waits for the answer.
type InTime<'a> = &'a dyn Fn() -> Result<(), Trouble>;

/// How many rows of the lists are walked between two looks at the time.
const WALKED: usize = 8_192;

/// Which things are ranked at all, and until when they are looked for.
pub(crate) struct Wanted<'a> {
    pub shut: HashSet<i64>,
    pub nodes: bool,
    /// What the texts that are lent say is not told.
    pub silent: bool,
    pub in_time: InTime<'a>,
}

impl Wanted<'_> {
    fn has(&self, home: i64, known: Known) -> bool {
        (known.node || !self.nodes) && !self.shut.contains(&home)
    }

    /// Whether `row` is of a text that is not told. A name always is.
    fn hides(&self, memory: &Memory, row: i64) -> bool {
        self.silent && !names_row(row) && memory.known(thing_of(row)).lent
    }
}

/// The things that have what the question shuts out, in a folder's path too.
pub(crate) fn shut_out(
    drive: &Drive,
    db: &Connection,
    asked: &Question,
    wanted: &Wanted<'_>,
) -> Result<HashSet<i64>, Trouble> {
    let mut rows = Vec::new();
    for unit in &asked.without {
        (wanted.in_time)()?;
        listed(db, "words", &unit.expression(), |row| rows.push(row))?;
        if !unit.letter() {
            listed(db, "code", &unit.expression(), |row| rows.push(row))?;
        }
    }
    let folders: HashSet<i64> = folders(db, &asked.without)?.into_keys().collect();
    let memory = drive.memory();
    let mut shut: HashSet<i64> = rows
        .into_iter()
        .filter(|row| !wanted.hides(&memory, *row))
        .map(|row| memory.home(thing_of(row)))
        .collect();
    if !folders.is_empty() {
        shut.extend(memory.homes_in(&folders));
    }
    Ok(shut)
}

/// A thing that has some of the words. The words are bits, by their place in
/// the question.
#[derive(Clone, Copy, Default)]
struct Side {
    home: i64,
    /// It is a file of source code.
    code: bool,
    names: Has,
    /// Those of `names` that may stand in a title, not only among the tags
    /// or in a description, and the most a word of that title is worth.
    titled: u32,
    title: f32,
    text: Has,
    folder: u32,
    /// Those that stand in a text that is no source code.
    noted: u32,
    /// The passages with any of them; those of source code are one.
    passages: u32,
    /// `bm25()` over all its rows, the greater the better.
    order: f32,
    /// The passage with the most of them, then with the most in its
    /// headings, then the first; 0 for none.
    best: i64,
    best_weight: (f32, f32),
    /// It is of source code: of a node's files one may be, and no other.
    in_code: bool,
    /// The words it has, and those of them in its headings.
    in_best: Has,
    headings: u32,
}

impl Has {
    fn add(&mut self, other: Self) {
        self.any |= other.any;
        self.sure |= other.sure;
        self.whole |= other.whole;
    }

    fn but(self, others: u32) -> Self {
        Self {
            any: self.any & !others,
            sure: self.sure & !others,
            whole: self.whole & !others,
        }
    }

    /// The most that `bit`'s unit is worth for how it stands here.
    fn how(self, bit: u32) -> f32 {
        if self.whole & bit != 0 {
            1.0
        } else if self.sure & bit != 0 {
            BEGINNING
        } else if self.any & bit != 0 {
            FORM
        } else {
            0.0
        }
    }

    fn weight(self, asked: &Question) -> f32 {
        asked.weight(self.sure) + FORM * asked.weight(self.any & !self.sure)
    }
}

/// The place of a thing that is not wanted, where a side's is kept.
const PASSED: u32 = u32::MAX;

impl Side {
    fn all(&self) -> u32 {
        self.names.any | self.text.any | self.folder
    }

    /// Those it has without the text of any source code.
    fn apart_from_code(&self) -> u32 {
        match self.code {
            true => 0,
            false => self.names.any | self.noted | self.folder,
        }
    }

    /// A thing of this one has the units `bits` among its names: what its
    /// title makes of them at most.
    fn title_of(&mut self, known: Known, bits: u32, asked: &Question) {
        let (mut held, mut titled) = (0, 0);
        for (unit, asked) in asked.units.iter().enumerate() {
            let most = match bits & 1 << unit {
                0 => 0,
                _ => asked.most_of(known.name),
            };
            held += most;
            titled |= u32::from(most > 0) << unit;
        }
        // A file has no other names.
        self.titled |= if known.node { titled } else { bits };
        let whole = held as f32 / known.name.words().max(1) as f32;
        self.title = self.title.max(TITLE + TITLE_WHOLE * whole.min(1.0));
    }
}

/// The things that have some of the words, and none that is shut out.
struct Worded {
    sides: Vec<Side>,
    /// Some thing has every one of them, and some without any source code.
    whole: bool,
    whole_note: bool,
}

impl Worded {
    fn of(
        drive: &Drive,
        db: &Connection,
        lists: &mut Lists,
        asked: &Question,
        wanted: &Wanted<'_>,
    ) -> Result<Self, Trouble> {
        let mut found = Vec::with_capacity(asked.units.len());
        for unit in &asked.units {
            (wanted.in_time)()?;
            found.push((lists.list(db, unit)?, 0));
        }
        let folders = folders(db, &asked.units)?;
        let memory = drive.memory();
        // Where each thing's side is, by its number.
        let mut at = vec![0_u32; memory.things()];
        let mut sides: Vec<Side> = Vec::new();
        let mut walked = 0;
        // Every word's rows are in order: one walk along them all meets each
        // row once, with the words it has.
        while let Some(row) = found
            .iter()
            .filter_map(|(list, next)| list.get(*next).map(|found| found.row))
            .min()
        {
            walked += 1;
            if walked % WALKED == 0 {
                (wanted.in_time)()?;
            }
            let (mut has, mut headings, mut order) = (Has::default(), 0_u32, 0.0_f32);
            for (unit, (list, next)) in found.iter_mut().enumerate() {
                if let Some(found) = list.get(*next).filter(|found| found.row == row) {
                    has.any |= 1 << unit;
                    has.sure |= u32::from(found.sure) << unit;
                    has.whole |= u32::from(found.whole) << unit;
                    headings |= u32::from(found.heading) << unit;
                    order += found.order;
                    *next += 1;
                }
            }
            let thing = thing_of(row);
            if wanted.hides(&memory, row) {
                continue;
            }
            let home = memory.home(thing);
            // Written since the memory was: not counted yet.
            let Some(at) = usize::try_from(home).ok().and_then(|home| at.get_mut(home)) else {
                continue;
            };
            if *at == 0 {
                let known = memory.known(home);
                if !wanted.has(home, known) {
                    *at = PASSED;
                    continue;
                }
                sides.push(Side {
                    home,
                    code: known.code,
                    ..Side::default()
                });
                *at = sides.len() as u32;
            }
            let Some(side) = sides.get_mut(*at as usize - 1) else {
                continue;
            };
            side.order += order;
            side.folder |= folders
                .get(&memory.folder(thing))
                .copied()
                .unwrap_or_default();
            if names_row(row) {
                side.names.add(has);
                side.title_of(memory.known(thing), has.any, asked);
                continue;
            }
            let in_code = memory.known(thing).code;
            side.text.add(has);
            if !in_code {
                side.noted |= has.any;
            }
            side.passages += u32::from(!in_code || side.passages == 0);
            let weight = (has.weight(asked), has.but(!headings).weight(asked));
            if side.best == 0 || weight > side.best_weight {
                (side.best, side.best_weight) = (row, weight);
                side.in_code = in_code;
                (side.in_best, side.headings) = (has, headings);
            }
        }
        let all = asked.all();
        Ok(Self {
            whole: sides.iter().any(|side| side.all() == all),
            whole_note: sides.iter().any(|side| side.apart_from_code() == all),
            sides,
        })
    }
}

/// The folders whose path has some of the words, and which.
fn folders(db: &Connection, units: &[Unit]) -> Result<HashMap<i64, u32>, Trouble> {
    let mut folders: HashMap<i64, u32> = HashMap::new();
    for (unit, asked) in units.iter().enumerate() {
        if let Some(expression) = asked.path_expression() {
            listed(db, "places", &expression, |folder| {
                *folders.entry(folder).or_default() |= 1 << unit;
            })?;
        }
    }
    Ok(folders)
}

/// How near the question each thing's nearest passage is. Only what is
/// wanted is counted among the nearest.
fn near(drive: &Drive, asked: &SearchQuestion, question: &[i8], wanted: &Wanted<'_>) -> Near {
    let memory = drive.memory();
    let Some(vectors) = &memory.vectors else {
        return Near::default();
    };
    let mut near: HashMap<i64, (f32, i64)> = HashMap::new();
    vectors.compare(question, |row, cosine| {
        let nearness = vectors.meaning.nearness(cosine);
        if nearness > 0.0 && !wanted.hides(&memory, row) {
            let nearest = near.entry(memory.home(thing_of(row))).or_insert((0.0, row));
            // The first of equals, whatever order they are held in.
            if nearness > nearest.0 || nearness == nearest.0 && row < nearest.1 {
                *nearest = (nearness, row);
            }
        }
    });
    near.retain(|home, _| wanted.has(*home, memory.known(*home)));
    Near::new(near, asked.nearest, asked.mode)
}

/// Where a thing stands among the others: by its score, source code last, then
/// by what `bm25()` makes of it, then the last changed first.
#[derive(Clone, Copy, Debug)]
struct Place {
    score: u32,
    code: bool,
    order: f32,
    changed: i64,
    home: i64,
}

impl Ord for Place {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.score.cmp(&other.score))
            .then_with(|| other.code.cmp(&self.code))
            .then_with(|| self.order.total_cmp(&other.order))
            .then_with(|| self.changed.cmp(&other.changed))
            .then_with(|| self.home.cmp(&other.home))
    }
}

impl PartialOrd for Place {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Place {}

/// A thing that may be answered.
struct Candidate<'a> {
    /// At first the best it can have, then its own.
    place: Place,
    known: Known,
    side: Option<&'a Side>,
    near: Option<(f32, i64)>,
    /// Its words are not enough: it is here because it is among the nearest.
    alone: bool,
    /// What reading it came to.
    read: Option<Box<Read<'a>>>,
}

impl Candidate<'_> {
    /// Whether it is found by the text of source code and by nothing else.
    fn is_code(&self) -> bool {
        let words = self
            .side
            .is_some_and(|side| side.names.any | side.noted == 0);
        words && self.near.is_none()
    }
}

impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.place.cmp(&other.place)
    }
}

impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Candidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.place == other.place
    }
}

impl Eq for Candidate<'_> {}

fn both(words: f32, meaning: f32) -> f32 {
    1.0 - (1.0 - BY_WORDS * words) * (1.0 - BY_MEANING * meaning)
}

/// What words and meaning come to: 0 to 1. `named` when it is the question by name.
fn score(mode: GraphSearchMode, words: Option<f32>, nearness: f32, named: bool) -> f32 {
    match (mode, words) {
        (GraphSearchMode::Best, Some(words)) if named => {
            BY_NAME + (1.0 - BY_NAME) * both(words, nearness)
        }
        (GraphSearchMode::Words, words) => words.unwrap_or_default(),
        (GraphSearchMode::Meaning, None) => nearness,
        (_, words) => both(words.unwrap_or_default(), nearness),
    }
}

/// What a share of the question comes to with how near its words stand and
/// how many passages have any. It grows with each of the three.
fn worth(share: f32, near: f32, passages: u32) -> f32 {
    let often = 1.0 - 1.0 / passages.max(1) as f32;
    share + (1.0 - share) * share * (NEAR * near + OFTEN * often)
}

/// The most a thing can score by what the lists say of it: every word where
/// it is worth the most, and all that stand in one text side by side.
struct Bounds<'a> {
    asked: &'a Question,
    mode: GraphSearchMode,
    total: f32,
    /// The single letters. They are listed for titles alone, and are found in
    /// a node's tags and description too once these are read.
    letters: u32,
}

impl<'a> Bounds<'a> {
    fn new(asked: &'a Question, mode: GraphSearchMode) -> Self {
        let letters = asked.units.iter().enumerate();
        Self {
            asked,
            mode,
            total: asked.weight(u32::MAX).max(f32::MIN_POSITIVE),
            letters: letters.fold(0, |bits, (unit, asked)| {
                bits | u32::from(asked.letter()) << unit
            }),
        }
    }

    fn words(&self, side: &Side, node: bool) -> f32 {
        let letters = if node { self.letters } else { 0 };
        let mut held = 0.0;
        for (unit, asked) in self.asked.units.iter().enumerate() {
            let bit = 1 << unit;
            let named = match side.titled & bit {
                0 => TAGS,
                _ => side.title,
            };
            let told = if side.headings & bit == 0 {
                TEXT
            } else {
                HEADING
            };
            let elsewhere = match (side.text.any & bit, side.text.sure & bit) {
                (0, _) => 0.0,
                (_, 0) => FORM,
                _ => 1.0,
            };
            let most = (named * side.names.how(bit))
                .max(told * side.in_best.how(bit))
                .max(ELSEWHERE * elsewhere)
                .max(if side.folder & bit == 0 { 0.0 } else { FOLDER })
                .max(if letters & bit == 0 { 0.0 } else { TAGS });
            held += asked.weight * most;
        }
        let together = |bits: u32| match bits.count_ones() {
            0 | 1 => 0.0,
            units => units as f32 / self.asked.units.len() as f32,
        };
        let near = together(side.names.any | letters).max(together(side.in_best.any));
        worth(held / self.total, near, side.passages)
    }

    /// The best place `side` and `near` can have.
    fn place(&self, home: i64, known: Known, side: Option<&Side>, near: f32) -> Place {
        let words = side.map(|side| self.words(side, known.node));
        let named = side.is_some_and(|side| {
            let all = self.asked.all();
            !known.code && side.titled & side.names.whole & all == all && side.title >= TITLE_ALL
        });
        // A hair above what the same sums come to in another order.
        let most = score(self.mode, words, near, named) + 1e-5;
        Place {
            score: thousandths(most),
            code: known.code,
            order: side.map_or(0.0, |side| side.order),
            // Its files may have changed since the node did.
            changed: if known.node { i64::MAX } else { known.changed },
            home,
        }
    }
}

fn thousandths(score: f32) -> u32 {
    (score * 1000.0).round().clamp(1.0, 1000.0) as u32
}

/// The things that have enough of what is asked for to be answered.
fn candidates<'a>(
    drive: &Drive,
    bounds: &Bounds<'_>,
    worded: Option<&'a Worded>,
    near: &Near,
) -> Vec<Candidate<'a>> {
    let memory = drive.memory();
    let candidate = |home: i64, side: Option<&'a Side>, near: Option<(f32, i64)>| {
        let known = memory.known(home);
        let nearness = near.map_or(0.0, |(nearness, _)| nearness);
        Candidate {
            place: bounds.place(home, known, side, nearness),
            known,
            side,
            near,
            alone: side.is_none(),
            read: None,
        }
    };
    let Some(worded) = worded else {
        return near
            .found()
            .map(|(home, near)| candidate(home, None, Some(near)))
            .collect();
    };
    let asked = bounds.asked;
    let quoted = asked.quoted();
    let mut candidates = Vec::with_capacity(worded.sides.len());
    let mut known: HashSet<i64> = HashSet::new();
    for side in &worded.sides {
        let (near, found) = (near.get(side.home), near.finds(side.home));
        // Even without every word, a thing that means the question is one.
        let whole = if side.code {
            worded.whole
        } else {
            worded.whole_note
        };
        let enough = !whole || side.all() == asked.all();
        if (enough || found) && side.all() & quoted == quoted {
            candidates.push(Candidate {
                alone: !enough,
                ..candidate(side.home, Some(side), near)
            });
        }
        if found {
            known.insert(side.home);
        }
    }
    if quoted == 0 {
        let near = near.found().filter(|(home, _)| !known.contains(home));
        candidates.extend(near.map(|(home, near)| candidate(home, None, Some(near))));
    }
    candidates
}

/// A thing's row, or one of its files'.
struct Thing {
    id: i64,
    node: Option<String>,
    entry: Option<String>,
    title: String,
    tags: String,
    about: String,
    changed: i64,
}

impl Thing {
    fn of(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            node: row.get(1)?,
            entry: row.get(2)?,
            title: row.get(3)?,
            tags: row.get(4)?,
            about: row.get(5)?,
            changed: row.get(6)?,
        })
    }

    /// The tags as they are read and shown.
    fn tags(&self) -> String {
        self.tags.replace('\n', ", ")
    }
}

/// What a thing is worth, and its best passage for when it is shown: one of
/// an ordinary length with not too many marks is not read a second time.
struct Read<'a> {
    worth: Worth<'a>,
    passage: Option<(String, Vec<Mark>)>,
}

const ORDINARY: usize = 10 << 10;
const FEW_MARKS: usize = 32;

struct Judge<'a> {
    asked: &'a Question,
    /// As source code is asked it.
    of_code: Question,
    /// How the two sides make one score.
    mode: GraphSearchMode,
    words: Words,
    /// Held ready: each is asked for thousands of things in a row.
    thing: CachedStatement<'a>,
    files: CachedStatement<'a>,
    passage: CachedStatement<'a>,
}

/// Where a word counts as what: in a name, in words, in a folder's path.
const NAME: usize = 0;
const WORDS: usize = 1;
const PATH: usize = 2;

/// What a thing's words are worth, gathered place by place.
struct Worth<'a> {
    asked: &'a Question,
    /// The best each unit is worth as a name, as words and by its folder.
    units: Vec<[f32; 3]>,
    near: f32,
    /// One of its names is the question and nothing else.
    named: bool,
}

impl<'a> Worth<'a> {
    fn new(asked: &'a Question) -> Self {
        Self {
            asked,
            units: vec![[0.0; 3]; asked.units.len()],
            near: 0.0,
            named: false,
        }
    }

    fn add(&mut self, marks: &[Mark], worth: f32, as_what: usize) {
        for mark in marks {
            let how = match mark.how {
                How::Whole => 1.0,
                How::Begun => BEGINNING,
                How::Form => FORM,
            };
            self.unit(mark.unit, worth * how, as_what);
        }
        self.near = self.near.max(nearness(marks, self.asked.units.len()));
    }

    /// A title of `words` words: the more of it is the question, the better.
    fn title(&mut self, marks: &[Mark], words: usize) {
        let covered: usize = marks.iter().map(|mark| mark.last + 1 - mark.first).sum();
        let whole = (covered as f32 / words.max(1) as f32).min(1.0);
        let whole_words = marks.iter().filter(|mark| mark.how == How::Whole);
        let held = whole_words.fold(0, |bits, mark| bits | 1 << mark.unit);
        self.named |= covered >= words && held == self.asked.all();
        self.add(marks, TITLE + TITLE_WHOLE * whole, NAME);
    }

    fn bits(&mut self, bits: u32, worth: f32, as_what: usize) {
        for unit in (0..self.units.len()).filter(|unit| bits & 1 << unit != 0) {
            self.unit(unit, worth, as_what);
        }
    }

    fn unit(&mut self, unit: usize, worth: f32, as_what: usize) {
        if let Some(held) = self.units.get_mut(unit).map(|held| &mut held[as_what]) {
            *held = held.max(worth);
        }
    }

    /// The share of the question held, each unit by its weight and by what
    /// `of` says it is worth.
    fn share(&self, of: impl Fn(&[f32; 3]) -> f32) -> f32 {
        let total = self.asked.weight(u32::MAX);
        let units = self.asked.units.iter().zip(&self.units);
        let held: f32 = units.map(|(unit, worth)| unit.weight * of(worth)).sum();
        if total > 0.0 {
            held / total
        } else {
            0.0
        }
    }

    /// All of it, 0 to 1. What a thing has near together or many times is
    /// worth more, in proportion to how much it has.
    fn all(&self, passages: u32) -> f32 {
        let share = self.share(|worth| worth.iter().copied().fold(0.0, f32::max));
        worth(share, self.near, passages)
    }
}

/// Where what is `asked` stands in `text`, which is of source `code` or not.
fn marks_in(words: &mut Words, text: &str, asked: &Question, code: bool) -> Vec<Mark> {
    match code {
        true => words.read_code(text, asked),
        false => words.read(text, asked),
    }
    asked.marks(words)
}

impl<'a> Judge<'a> {
    fn new(
        db: &'a Connection,
        asked: &'a Question,
        mode: GraphSearchMode,
    ) -> Result<Self, Trouble> {
        const COLUMNS: &str = "id, node, entry, title, tags, about, changed";
        Ok(Self {
            asked,
            of_code: asked.of_code(),
            mode,
            words: Words::default(),
            thing: db.prepare_cached(&format!("SELECT {COLUMNS} FROM things WHERE id = ?1"))?,
            files: db.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM things WHERE home = ?1 AND home <> 0"
            ))?,
            passage: db.prepare_cached("SELECT heading, text FROM passages WHERE id = ?1")?,
        })
    }

    fn marks(&mut self, text: &str) -> Vec<Mark> {
        marks_in(&mut self.words, text, self.asked, false)
    }

    /// The `most` best of `left`, best first, each read and at its own place. No
    /// more than `read` of them are, those that may be the best.
    fn best(
        &mut self,
        mut left: BinaryHeap<Candidate<'a>>,
        most: usize,
        mut read: usize,
        in_time: InTime<'_>,
    ) -> Result<Vec<Candidate<'a>>, Trouble> {
        let mut best: Vec<Candidate<'a>> = Vec::new();
        let mut many = most.max(AT_ONCE);
        loop {
            in_time()?;
            let enough = best.len() >= most && {
                let (_, last, _) = best.select_nth_unstable_by(most - 1, |a, b| b.cmp(a));
                // None of the others can stand before the last of them.
                left.peek().is_none_or(|next| next < last)
            };
            best.truncate(most);
            if enough || left.is_empty() || read == 0 {
                best.sort_unstable_by(|a, b| b.cmp(a));
                return Ok(best);
            }
            let next = std::iter::from_fn(|| left.pop()).take(many.min(read));
            let mut next: Vec<Candidate<'a>> = next.collect();
            next.sort_unstable_by_key(|candidate| candidate.place.home);
            for mut candidate in next {
                // No better than it was held to be, unless it was written at this
                // very moment: then it stands where it is now.
                if self.read(&mut candidate)? {
                    best.push(candidate);
                }
            }
            read = read.saturating_sub(many);
            many = (many / 4).max(AT_ONCE);
        }
    }

    /// The rows of what is ranked as `home`: a node's own first, then its
    /// files'.
    fn things(&mut self, home: i64) -> Result<Vec<Thing>, Trouble> {
        let mut things: Vec<Thing> = Vec::with_capacity(1);
        things.extend(self.thing.query_row([home], Thing::of).optional()?);
        // Only a node has files, and one that has just gone may still.
        if things.first().is_none_or(|thing| thing.node.is_some()) {
            for file in self.files.query_map([home], Thing::of)? {
                things.push(file?);
            }
        }
        Ok(things)
    }

    /// Reads `candidate` and gives it the place it has. `false` when it went
    /// away since it was listed.
    fn read(&mut self, candidate: &mut Candidate<'a>) -> Result<bool, Trouble> {
        let mut worth = Worth::new(self.asked);
        let mut passage = None;
        if candidate.known.node {
            let things = self.things(candidate.place.home)?;
            if things.is_empty() {
                return Ok(false);
            }
            candidate.place.changed = things.iter().map(|t| t.changed).max().unwrap_or_default();
            if candidate.side.is_some() {
                self.names(&things, &mut worth);
            }
        } else if let Some(side) = candidate.side.filter(|side| side.names.any != 0) {
            // What is known of a file's name tells where it has the words, as
            // far as that goes.
            let name = candidate.known.name;
            match self.asked.marks_of(name, side.names) {
                Some(marks) => worth.title(&marks, name.words()),
                None => {
                    let things = self.things(candidate.place.home)?;
                    self.names(&things, &mut worth);
                }
            }
        }
        if let Some(side) = candidate.side {
            if side.best != 0 {
                passage = self.passage(side, &mut worth)?;
            }
            worth.bits(side.folder, FOLDER, PATH);
        }
        let nearness = candidate.near.map_or(0.0, |(nearness, _)| nearness);
        let words = candidate.side.map(|side| worth.all(side.passages));
        // Read again meanwhile, and what was listed is not in it.
        if words.unwrap_or_default() + nearness <= 0.0 {
            return Ok(false);
        }
        let named = worth.named && !candidate.known.code;
        candidate.place.score = thousandths(score(self.mode, words, nearness, named));
        candidate.read = Some(Box::new(Read { worth, passage }));
        Ok(true)
    }

    /// What the titles of `things` are worth, and the tags and description of
    /// the node among them.
    fn names(&mut self, things: &[Thing], worth: &mut Worth<'_>) {
        for thing in things {
            let marks = self.marks(&thing.title);
            worth.title(&marks, self.words.len());
            if thing.node.is_some() {
                worth.add(&self.marks(&thing.about), ABOUT, WORDS);
                worth.add(&self.marks(&thing.tags()), TAGS, WORDS);
            }
        }
    }

    /// What `side`'s best passage is worth, and it with its marks.
    fn passage(
        &mut self,
        side: &Side,
        worth: &mut Worth<'_>,
    ) -> Result<Option<(String, Vec<Mark>)>, Trouble> {
        worth.bits(side.text.any, ELSEWHERE * FORM, WORDS);
        worth.bits(side.text.sure, ELSEWHERE, WORDS);
        let mut rows = self.passage.query([side.best])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        // Read where it lies: copying each costs as much as its words.
        let heading = row.get_ref(0)?.as_str().unwrap_or_default();
        let text = row.get_ref(1)?.as_str().unwrap_or_default();
        self.words.read(heading, self.asked);
        worth.add(&self.asked.marks(&self.words), HEADING, WORDS);
        let asked = if side.in_code {
            &self.of_code
        } else {
            self.asked
        };
        let marks = marks_in(&mut self.words, text, asked, side.in_code);
        worth.add(&marks, TEXT, WORDS);
        let ordinary = text.len() <= ORDINARY && marks.len() <= FEW_MARKS;
        Ok(ordinary.then(|| (text.to_owned(), marks)))
    }

    /// `candidate` as it is answered: why it was found, and its title and
    /// passage cut and marked. `None` when it went away since it was listed.
    fn shown(&mut self, candidate: Candidate<'a>) -> Result<Option<SearchRanked>, Trouble> {
        let things = self.things(candidate.place.home)?;
        // The node where there is one; of its files, the one that was found.
        let node = things.iter().find(|thing| thing.node.is_some());
        let (Some(shown), Some(read)) = (node.or(things.first()), candidate.read) else {
            return Ok(None);
        };
        let side = candidate.side;
        let mut title = None;
        let mut name = None;
        for thing in things.iter().filter(|_| side.is_some()) {
            let marks = self.marks(&thing.title);
            if thing.id == shown.id {
                title = Some(excerpt::whole(&thing.title, &marks));
            } else if name.is_none() && !marks.is_empty() {
                name = Some(excerpt::whole(&thing.title, &marks));
            }
        }
        let row = match (side, candidate.near) {
            (Some(side), _) if side.best != 0 => side.best,
            (_, near) => near.map_or(0, |(_, row)| row),
        };
        let in_code = side.is_some_and(|side| side.in_code);
        let excerpt = match in_code {
            true => excerpt::lines,
            false => excerpt::around,
        };
        let mut passage = match (side, read.passage) {
            (_, Some((text, marks))) => excerpt(&text, &marks, self.asked),
            (Some(side), None) if side.best != 0 => {
                let text: Option<String> = self
                    .passage
                    .query_row([side.best], |row| row.get(1))
                    .optional()?;
                let text = text.unwrap_or_default();
                let asked = if in_code { &self.of_code } else { self.asked };
                let marks = marks_in(&mut self.words, &text, asked, in_code);
                excerpt(&text, &marks, self.asked)
            }
            _ => Vec::new(),
        };
        if side.is_some() && node.is_some() {
            for text in [&shown.about, &shown.tags()] {
                if passage.is_empty() {
                    let marks = self.marks(text);
                    if !marks.is_empty() {
                        passage = excerpt::around(text, &marks, self.asked);
                    }
                }
            }
        }
        if let Some((_, row)) = candidate.near.filter(|_| passage.is_empty()) {
            passage = self.meant(row, shown)?;
        }
        // Found by the name of a node's file, which the node's title is not.
        if passage.is_empty() && title.iter().flatten().all(|part| !part.hit) {
            passage = name.unwrap_or_default();
        }
        let worth = &read.worth;
        let nearness = candidate.near.map_or(0.0, |(nearness, _)| nearness);
        let named = worth.share(|worth| worth[NAME]);
        let worded = worth.share(|worth| worth[WORDS]);
        let meant = match BY_MEANING * nearness {
            meant if meant < SAYS && named + worded > 0.0 => 0.0,
            meant => meant,
        };
        let mut reasons = [
            (GraphSearchReason::Name, named),
            (GraphSearchReason::Words, worded),
            (GraphSearchReason::Meaning, meant),
        ];
        reasons.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut files = things.iter().filter(|thing| thing.entry.is_some());
        let file = files
            .clone()
            .find(|file| file.id == thing_of(row))
            .or_else(|| files.next());
        Ok(Some(SearchRanked {
            node: shown.node.clone(),
            entry: file.and_then(|file| file.entry.clone()),
            score: candidate.place.score,
            reasons: reasons
                .into_iter()
                .filter(|(_, strength)| *strength > 0.0)
                .map(|(reason, _)| reason)
                .collect(),
            title: title.unwrap_or_else(|| {
                vec![GraphSearchPartVm {
                    text: shown.title.clone(),
                    hit: false,
                }]
            }),
            passage,
            near: candidate.near.map(|(nearness, _)| SearchNear {
                millionths: millionths(nearness),
                alone: candidate.alone,
            }),
        }))
    }

    /// The beginning of what `row` means.
    fn meant(&mut self, row: i64, shown: &Thing) -> Result<Vec<GraphSearchPartVm>, Trouble> {
        if names_row(row) {
            return Ok(excerpt::opening(&shown.about));
        }
        let text: Option<String> = self
            .passage
            .query_row([row], |row| row.get("text"))
            .optional()?;
        Ok(excerpt::opening(text.as_deref().unwrap_or_default()))
    }
}
