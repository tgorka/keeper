//! `=~`: a pattern walked along a text, a letter at a time, at every place
//! of the pattern the letter could stand at once. So it takes time in
//! proportion to both and never more, whatever the pattern.
//!
//! The pattern is read by `regex-syntax` and laid out by `regex-automata`;
//! the walk is the crate's own, because a library's cannot be stopped once it
//! has begun and does not say what memory it takes. Here every place tried is
//! charged and the clock is read on the way. Groups are laid out as if they
//! were none: only whether the whole text fits is ever asked.

use regex_automata::nfa::thompson::{State, WhichCaptures, NFA};
use regex_automata::util::primitives::StateID;
use regex_syntax::ast::{self, Ast};
use regex_syntax::hir;

use crate::budget::{Meter, Weight};
use crate::problem::{Fallible, Problem, Span};

/// The longest pattern, in bytes.
const LONGEST: usize = 4 * 1024;
/// The most a pattern takes when it is laid out, in bytes: room is asked for
/// as much as nearly all need, and only for the others as much as may be.
const LARGEST: [usize; 2] = [256 * 1024, 4 * 1024 * 1024];
/// The most classes of many letters in one, and what reading one takes: all
/// the ranges of letters it stands for are written out, and under `(?i)`
/// every letter of them is looked up in its other cases.
const CLASSES: usize = 100;
const CLASSES_ANY_CASE: usize = 25;
const CLASS: usize = 64 * 1024;
const CLASS_STEPS: usize = 200;
const CLASS_STEPS_ANY_CASE: usize = 5_000;
/// More letters than these in a range make a class of many.
const MANY: u32 = 1_000;
/// What reading any other part of a pattern takes, for each of its bytes.
const READING: usize = 1024;
/// How many bytes are laid out for one step.
const LAID_OUT: usize = 32;
/// How many places are tried for one step.
const TRIED: usize = 32;
/// How many are tried between two charges.
const CHARGED: usize = 4 * 1024;

/// A pattern laid out, and room to walk it.
pub(crate) struct Pattern {
    nfa: NFA,
    now: Places,
    next: Places,
    /// Places reached and not yet looked at.
    ahead: Vec<StateID>,
    _weight: Weight,
}

/// The places of the pattern after some letters of the text.
struct Places {
    /// Those that wait for a letter.
    waiting: Vec<StateID>,
    /// The round each place was last reached in.
    reached: Vec<u32>,
    round: u32,
    /// The pattern can end here.
    whole: bool,
}

impl Places {
    fn new(size: usize) -> Self {
        Self {
            waiting: Vec::with_capacity(size),
            reached: vec![0; size],
            round: 0,
            whole: false,
        }
    }

    fn begin(&mut self) {
        self.waiting.clear();
        self.whole = false;
        self.round = self.round.checked_add(1).unwrap_or_else(|| {
            self.reached.fill(0);
            1
        });
    }

    fn is_new(&mut self, place: StateID) -> bool {
        let reached = &mut self.reached[place.as_usize()];
        std::mem::replace(reached, self.round) != self.round
    }
}

impl Pattern {
    /// `text` read as a pattern.
    pub fn new(text: &str, meter: &mut Meter<'_>, at: Span) -> Fallible<Self> {
        if text.len() > LONGEST {
            return Err(Problem::limit(
                at,
                format!(
                    "This pattern is too long: `=~` reads at most {} KiB. `CONTAINS` finds a text of any length.",
                    LONGEST / 1024
                ),
            ));
        }
        let wrong = || Problem::mistake(at, "This is not a pattern `=~` can read.");
        let too_large = || {
            Problem::limit(
                at,
                "This pattern is too large: let it repeat less, or find a text with `CONTAINS`.",
            )
        };
        meter.step(200 + text.len() * 2, at)?;
        let mut reading = meter.take(text.len() * READING, at)?;
        let ast = ast::parse::Parser::new().parse(text).map_err(|_| wrong())?;
        // Nothing can stop the reading of its classes, so they are counted
        // before.
        let classes = ast::visit(&ast, Classes::default()).unwrap_or_else(|never| match never {});
        let (most, each) = if classes.any_case {
            (CLASSES_ANY_CASE, CLASS_STEPS_ANY_CASE)
        } else {
            (CLASSES, CLASS_STEPS)
        };
        if classes.many > most {
            return Err(too_large());
        }
        meter.step(classes.many * each, at)?;
        meter.more(&mut reading, classes.many * CLASS, at)?;
        let read = hir::translate::Translator::new().translate(text, &ast);
        let read = read.map_err(|_| wrong())?;
        let mut laid_out = Err(too_large());
        for largest in LARGEST {
            // It is moved as it grows, and once more when it is whole.
            let _room = meter.take(3 * largest, at)?;
            let config = NFA::config()
                .which_captures(WhichCaptures::None)
                .nfa_size_limit(Some(largest));
            match NFA::compiler().configure(config).build_from_hir(&read) {
                Ok(nfa) => laid_out = Ok(nfa),
                Err(error) if error.size_limit().is_some() => {
                    meter.step(largest / LAID_OUT, at)?;
                    continue;
                }
                Err(_) => laid_out = Err(wrong()),
            }
            break;
        }
        let nfa = laid_out?;
        drop(reading);
        let size = nfa.states().len();
        meter.step(nfa.memory_usage() / LAID_OUT, at)?;
        let room = nfa.memory_usage() + size * 5 * size_of::<StateID>();
        let _weight = meter.take(room + room / 8, at)?;
        Ok(Self {
            now: Places::new(size),
            next: Places::new(size),
            ahead: Vec::with_capacity(size),
            nfa,
            _weight,
        })
    }

    /// Whether the whole of `text` fits.
    pub fn fits(&mut self, text: &str, meter: &mut Meter<'_>, span: Span) -> Fallible<bool> {
        let Self {
            nfa,
            now,
            next,
            ahead,
            ..
        } = self;
        let text = text.as_bytes();
        now.begin();
        let mut tried = 1 + reach(nfa, now, ahead, nfa.start_anchored(), text, 0);
        for (at, letter) in text.iter().enumerate() {
            if now.waiting.is_empty() {
                now.whole = false;
                break;
            }
            next.begin();
            for place in &now.waiting {
                let (to, looked) = match nfa.state(*place) {
                    State::ByteRange { trans } => {
                        (trans.matches_byte(*letter).then_some(trans.next), 1)
                    }
                    State::Sparse(all) => {
                        (all.matches_byte(*letter), 1 + all.transitions.len() / 4)
                    }
                    State::Dense(all) => (all.matches_byte(*letter), 1),
                    _ => (None, 1),
                };
                tried += looked;
                if let Some(to) = to {
                    tried += reach(nfa, next, ahead, to, text, at + 1);
                }
            }
            std::mem::swap(now, next);
            if tried >= CHARGED {
                meter.step(tried / TRIED, span)?;
                tried %= TRIED;
            }
        }
        meter.step(1 + tried / TRIED, span)?;
        Ok(now.whole)
    }
}

/// Counts the classes of many letters in a pattern, and sees whether letters
/// match in any case somewhere in it.
#[derive(Default)]
struct Classes {
    many: usize,
    any_case: bool,
}

impl Classes {
    fn flags(&mut self, flags: &ast::Flags) {
        self.any_case |= flags.flag_state(ast::Flag::CaseInsensitive) == Some(true);
    }
}

impl ast::Visitor for Classes {
    type Output = Self;
    type Err = std::convert::Infallible;

    fn finish(self) -> Result<Self, Self::Err> {
        Ok(self)
    }

    fn visit_pre(&mut self, part: &Ast) -> Result<(), Self::Err> {
        match part {
            Ast::Flags(set) => self.flags(&set.flags),
            Ast::Group(group) => {
                if let Some(flags) = group.flags() {
                    self.flags(flags);
                }
            }
            Ast::ClassUnicode(_) | Ast::ClassPerl(_) => self.many += 1,
            _ => {}
        }
        Ok(())
    }

    fn visit_class_set_item_pre(&mut self, item: &ast::ClassSetItem) -> Result<(), Self::Err> {
        self.many += usize::from(match item {
            ast::ClassSetItem::Unicode(_) | ast::ClassSetItem::Perl(_) => true,
            ast::ClassSetItem::Range(range) => {
                u32::from(range.end.c).saturating_sub(u32::from(range.start.c)) > MANY
            }
            _ => false,
        });
        Ok(())
    }

    fn visit_class_set_binary_op_pre(
        &mut self,
        _: &ast::ClassSetBinaryOp,
    ) -> Result<(), Self::Err> {
        // Two classes are put together to a third.
        self.many += 1;
        Ok(())
    }
}

/// Reach `first`, before byte `at` of `text`, and every place that needs no
/// letter from there. Answers how many were looked at.
fn reach(
    nfa: &NFA,
    places: &mut Places,
    ahead: &mut Vec<StateID>,
    first: StateID,
    text: &[u8],
    at: usize,
) -> usize {
    let mut looked = 0;
    if places.is_new(first) {
        ahead.push(first);
    }
    while let Some(place) = ahead.pop() {
        looked += 1;
        let mut go = |to: StateID| {
            if places.is_new(to) {
                ahead.push(to);
            }
        };
        match nfa.state(place) {
            State::Union { alternates } => {
                looked += alternates.len() / 4;
                alternates.iter().copied().for_each(go);
            }
            State::BinaryUnion { alt1, alt2 } => {
                go(*alt1);
                go(*alt2);
            }
            State::Capture { next, .. } => go(*next),
            State::Look { look, next } => {
                if nfa.look_matcher().matches(*look, text, at) {
                    go(*next);
                }
            }
            State::Match { .. } => places.whole = true,
            State::Fail => {}
            State::ByteRange { .. } | State::Sparse(_) | State::Dense(_) => {
                places.waiting.push(place);
            }
        }
    }
    looked
}
