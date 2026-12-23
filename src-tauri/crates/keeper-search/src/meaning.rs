//! What two vectors say of two texts, and which things are found by it alone
//! (JS/AD-3).
//!
//! **Straightened.** A model's vectors all lean one way, and lean further
//! with the language of the text: compared as they are, an answer in the
//! other language stands behind thousands of passages about something else.
//! So what all texts share is taken off a vector, and then the direction that
//! only tells one language from the other. Both are constants of the
//! profile, made once from public texts: taken from the drive itself they
//! would make a score depend on what else is in it, and hits of several
//! domains are merged by score (JS/AD-1).
//!
//! **Slowly at first.** Nearness is the square of where the cosine stands
//! between nothing and all. A weak likeness is then a hint: alone it stands
//! below what has the question's words, and beside them it hardly counts.
//!
//! **The nearest.** Something is always a little like the question, so what
//! is found by its meaning alone is among the nearest of its domain, and in
//! `best` not far behind the first of them ([`near_enough`]). That only says
//! whether it is listed, never at what score.

use std::borrow::Cow;
use std::collections::HashMap;

use keeper_graph_api::{near_enough, GraphSearchMode};

use crate::vectors::{length, quantised};

mod e5_small;

/// The nearness of a passage that says as much as one can. The little that is
/// left keeps two such in order.
const ALL: f32 = 0.95;

/// How a profile's vectors are read.
///
/// `kce-e5-small-384-v1`, measured on 23 December 2026 with the installed
/// model over 40 invented documents among 700 public ones, each of these in
/// Polish and in English (`tests/across.rs` with `KEEPER_QUESTIONS`). Of 20
/// questions whose answer is known, those that had it first, among the first 5
/// and among the first 30, by meaning: as passages are embedded now, under the
/// lead of their file ([`crate::lead`]), and with their headings alone:
///
/// | the answer is | with a lead | without |
/// |---|---|---|
/// | Polish, asked in Polish | 11, 15, 16 | 10, 14, 17 |
/// | English, asked in English | 14, 19, 20 | 12, 19, 20 |
/// | in the other language | 8, 16, 18 | 7, 15, 18 |
/// | in the question's own words | 18, 18, 18 | 18, 19, 19 |
///
/// The other 30 questions, 10 a group: 5, 8, 9 (without 5, 9, 9); 4, 7, 9 (the
/// same); 6, 7, 7 (6, 6, 8). The lead moves a question or two either way here,
/// where a file's name says little and no file has a node; the numbers below
/// serve both alike, so they stay.
///
/// They were chosen on 22 December among the 4 914 texts of a real drive, 13 of
/// them in Polish, before there was a lead. When the cosine was taken as it is
/// and 0.82 was nothing, no answer in the other language was among the first 5
/// there; straightened, 12 of 20 were. In `best` the wrong things found by
/// meaning alone went from 22 to 1 for the middle one of the questions the
/// words answer, and from 317 to 30 at most. The cosines that follow are of
/// that drive too.
///
/// A passage and a question at random are at a cosine of 0.02, and one
/// pair in a hundred over 0.16. The nearest of all to a question the drive
/// does not answer is at 0.23 for half of them; the right answers are at 0.11
/// to 0.57, half of them over 0.27. No number tells the one from the other:
/// under 0.1 is nothing, 0.45 is all, and which are the nearest says the
/// rest.
pub struct Meaning {
    lean: Option<Lean>,
    /// The cosines from which it begins to say something, and at which it
    /// says all it can.
    nothing: f32,
    all: f32,
}

/// What is taken off a profile's vectors.
struct Lean {
    /// The middle of all passages, and of all questions.
    passages: Vec<f32>,
    questions: Vec<f32>,
    /// From one language to the other, of length 1.
    language: Vec<f32>,
}

impl Meaning {
    pub fn of(profile: &str) -> Self {
        match profile {
            "kce-e5-small-384-v1" => Self {
                lean: Some(Lean::of(
                    &e5_small::PASSAGES,
                    &e5_small::QUESTIONS,
                    &e5_small::LANGUAGE,
                )),
                nothing: 0.1,
                all: 0.45,
            },
            // Never measured: the middle of what cosines of sentences are.
            _ => Self {
                lean: None,
                nothing: 0.3,
                all: 0.9,
            },
        }
    }

    /// A passage's vector as it is compared; `None` when nothing is left.
    pub fn passage<'a>(&self, vector: &'a [i8]) -> Option<Cow<'a, [i8]>> {
        match &self.lean {
            Some(lean) => lean.taken_off(vector, &lean.passages).map(Cow::Owned),
            None => Some(Cow::Borrowed(vector)),
        }
    }

    /// A question's, which leans its own way.
    pub fn question<'a>(&self, vector: &'a [i8]) -> Option<Cow<'a, [i8]>> {
        match &self.lean {
            Some(lean) => lean.taken_off(vector, &lean.questions).map(Cow::Owned),
            None => Some(Cow::Borrowed(vector)),
        }
    }

    /// How near a passage at `cosine` is to the question: 0 to 1.
    pub fn nearness(&self, cosine: f32) -> f32 {
        let part = (cosine - self.nothing) / (self.all - self.nothing);
        if part < 1.0 {
            return ALL * part.max(0.0).powi(2);
        }
        let past = (cosine - self.all) / (1.0 - self.all);
        ALL + (1.0 - ALL) * past.min(1.0)
    }
}

impl Lean {
    /// Of numbers in ten-thousandths.
    fn of(passages: &[i16], questions: &[i16], language: &[i16]) -> Self {
        let read =
            |held: &[i16]| -> Vec<f32> { held.iter().map(|v| f32::from(*v) / 10_000.0).collect() };
        let mut language = read(language);
        let long = dot(&language, &language).sqrt();
        language.iter_mut().for_each(|v| *v /= long);
        Self {
            passages: read(passages),
            questions: read(questions),
            language,
        }
    }

    fn taken_off(&self, vector: &[i8], middle: &[f32]) -> Option<Vec<i8>> {
        let long = length(vector);
        let mut left: Vec<f32> = vector
            .iter()
            .zip(middle)
            .map(|(v, middle)| f32::from(*v) / long - middle)
            .collect();
        let along = dot(&left, &self.language);
        for (v, language) in left.iter_mut().zip(&self.language) {
            *v -= along * language;
        }
        quantised(&left)
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// A nearness as it is told apart from another.
pub fn millionths(nearness: f32) -> u32 {
    (nearness * 1_000_000.0).round() as u32
}

/// How near the question each thing is by its nearest passage, and that
/// passage's row. One that is not near at all is not here.
#[derive(Default)]
pub struct Near {
    of: HashMap<i64, (f32, i64)>,
    /// As near as this, in millionths, a thing is found by its meaning alone.
    enough: u32,
}

impl Near {
    /// Of these, the `nearest` are found by their meaning; all of them when
    /// who asks is to tell.
    pub fn new(
        of: HashMap<i64, (f32, i64)>,
        nearest: Option<usize>,
        mode: GraphSearchMode,
    ) -> Self {
        let near = of.values().map(|(nearness, _)| millionths(*nearness));
        let enough = nearest.map_or(0, |most| near_enough(near.collect(), most, mode));
        Self { of, enough }
    }

    pub fn get(&self, thing: i64) -> Option<(f32, i64)> {
        self.of.get(&thing).copied()
    }

    /// `thing` is found by its meaning, whatever words it has.
    pub fn finds(&self, thing: i64) -> bool {
        self.get(thing).is_some_and(|near| self.is_enough(near))
    }

    /// Every thing found by its meaning.
    pub fn found(&self) -> impl Iterator<Item = (i64, (f32, i64))> + '_ {
        let things = self.of.iter().map(|(thing, near)| (*thing, *near));
        things.filter(|(_, near)| self.is_enough(*near))
    }

    fn is_enough(&self, (nearness, _): (f32, i64)) -> bool {
        millionths(nearness) >= self.enough
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cosine(a: &[i8], b: &[i8]) -> f32 {
        let dot: i32 = a
            .iter()
            .zip(b)
            .map(|(a, b)| i32::from(*a) * i32::from(*b))
            .sum();
        dot as f32 / (length(a) * length(b))
    }

    /// Two subjects, two languages, and what every text has.
    fn text(subject: [f32; 2], polish: bool) -> Vec<i8> {
        let language = if polish { 0.4 } else { -0.4 };
        quantised(&[subject[0], subject[1], language, 1.0]).expect("a direction")
    }

    #[test]
    fn the_subject_counts_and_the_language_does_not() {
        let meaning = Meaning {
            lean: Some(Lean::of(
                &[0, 0, 0, 9_000],
                &[0, 0, 0, 9_000],
                &[0, 0, 7_000, 0],
            )),
            nothing: 0.1,
            all: 0.45,
        };
        let (bread, ship) = ([0.3, 0.0], [0.0, 0.3]);
        let asked = text(bread, true);
        let (same, other) = (text(bread, false), text(ship, true));
        assert!(
            cosine(&asked, &same) < cosine(&asked, &other),
            "as they are"
        );
        let asked = meaning.question(&asked).expect("a direction");
        let [same, other] = [same, other].map(|v| meaning.passage(&v).expect("one").into_owned());
        assert!(cosine(&asked, &same) > 0.99);
        assert!(cosine(&asked, &other) < 0.2);
    }

    #[test]
    fn a_measured_profile_is_read_with_its_own_numbers() {
        let meaning = Meaning::of("kce-e5-small-384-v1");
        let lean = meaning.lean.as_ref().expect("it leans");
        for middle in [&lean.passages, &lean.questions] {
            // Vectors of length 1 that all lean one way.
            assert!((0.8..0.95).contains(&dot(middle, middle).sqrt()));
        }
        assert!((dot(&lean.language, &lean.language) - 1.0).abs() < 1e-3);
        // Only its language is left of it, and then nothing that tells.
        let polish: Vec<f32> = lean
            .passages
            .iter()
            .zip(&lean.language)
            .map(|(m, l)| m + 0.3 * l)
            .collect();
        let polish = quantised(&polish).expect("a direction");
        let left = meaning.passage(&polish).expect("a direction");
        let left: Vec<f32> = left.iter().map(|v| f32::from(*v)).collect();
        assert!(dot(&left, &lean.language).abs() / dot(&left, &left).sqrt() < 0.01);
        // Another is compared as it is.
        let plain = Meaning::of("another");
        assert_eq!(plain.passage(&[3, 4]).as_deref(), Some(&[3, 4][..]));
        assert_eq!(plain.question(&[3, 4]).as_deref(), Some(&[3, 4][..]));
    }

    #[test]
    fn nearness_grows_slowly_at_first() {
        let meaning = Meaning::of("another");
        let near = |cosine| (meaning.nearness(cosine) * 100.0).round();
        assert_eq!(
            [-1.0, 0.3, 0.45, 0.6, 0.75, 0.9, 1.0].map(near),
            [0.0, 0.0, 6.0, 24.0, 53.0, 95.0, 100.0]
        );
    }
}
