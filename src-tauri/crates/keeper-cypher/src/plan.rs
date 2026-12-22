//! A checked query: every name found in the graph, every variable a place in
//! one row of slots, every clause an operator that hands rows on.

use std::sync::Arc;

use crate::ast::{Ask, Cmp, Dir, Op as Sign, Quant, TextOp};
use crate::functions::{Agg, Func};
use crate::problem::Span;
use crate::value::{Text, Value};

/// A place in the row.
pub(crate) type Slot = usize;

/// Which kinds, or which relation types, pass: one answer for each.
pub(crate) type Mask = Arc<[bool]>;

pub(crate) fn passes(mask: &Option<Mask>, id: u32) -> bool {
    mask.as_ref()
        .is_none_or(|mask| mask.get(id as usize).copied().unwrap_or(false))
}

/// Whose names a text is one of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Naming {
    Kind,
    Relation,
}

/// An expression with its range. Two are equal when they say the same,
/// wherever they stand.
#[derive(Clone, Debug)]
pub(crate) struct Ex {
    pub op: E,
    pub span: Span,
}

impl PartialEq for Ex {
    fn eq(&self, other: &Self) -> bool {
        self.op == other.op
    }
}

/// Something held once. Two are equal when they are one: every plan has
/// slots of its own, so no two say the same.
#[derive(Debug)]
pub(crate) struct Same<T>(pub Arc<T>);

impl<T> Clone for Same<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A property's name, and its key where nodes and relations have one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PropKey {
    pub name: Text,
    pub node: Option<u32>,
    pub relation: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Taken {
    Key(PropKey),
    All,
    Value(Text, Ex),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum E {
    Const(Value),
    Slot(Slot),
    /// An aggregate of the clause being checked, until it has its slot.
    Agg(usize),
    List(Vec<Ex>),
    Map(Vec<(Text, Ex)>),
    Prop(Box<Ex>, PropKey),
    Index(Box<Ex>, Box<Ex>),
    Slice(Box<Ex>, Option<Box<Ex>>, Option<Box<Ex>>),
    IsKind(Box<Ex>, Mask),
    IsSort(Box<Ex>, Mask),
    /// A text, or the texts of a list, read as such names: `Folder` as
    /// `Collection`.
    Named(Naming, Box<Ex>),
    Not(Box<Ex>),
    Neg(Box<Ex>),
    And(Vec<Ex>),
    Or(Vec<Ex>),
    Xor(Vec<Ex>),
    Compare(Box<Ex>, Vec<(Cmp, Ex)>),
    TextOp(TextOp, Box<Ex>, Box<Ex>),
    In(Box<Ex>, Box<Ex>),
    IsNull(Box<Ex>, bool),
    Arith(Box<Ex>, Vec<(Sign, Ex)>),
    Case {
        of: Option<Box<Ex>>,
        arms: Vec<(Ex, Ex)>,
        other: Option<Box<Ex>>,
    },
    Call(Func, Vec<Ex>),
    ListOf {
        slot: Slot,
        list: Box<Ex>,
        filter: Option<Box<Ex>>,
        map: Option<Box<Ex>>,
    },
    Quant {
        quant: Quant,
        slot: Slot,
        list: Box<Ex>,
        filter: Box<Ex>,
    },
    Reduce {
        sum: Slot,
        init: Box<Ex>,
        slot: Slot,
        list: Box<Ex>,
        step: Box<Ex>,
    },
    /// A query of its own for each row.
    Sub(Same<Sub>),
    Projected(Box<Ex>, Vec<Taken>),
}

/// The parts of an expression, given to `$see` in order: once for looking,
/// once for changing. The inside of a subquery is a plan of its own and is
/// no part.
macro_rules! parts {
    ($op:expr, $see:expr, $iter:ident, $deref:ident) => {
        match $op {
            E::Const(_) | E::Slot(_) | E::Agg(_) | E::Sub(..) => {}
            E::List(all) | E::And(all) | E::Or(all) | E::Xor(all) | E::Call(_, all) => {
                all.$iter().for_each($see);
            }
            E::Map(all) => all.$iter().for_each(|(_, e)| $see(e)),
            E::Prop(of, _)
            | E::IsKind(of, _)
            | E::IsSort(of, _)
            | E::Named(_, of)
            | E::Not(of)
            | E::Neg(of)
            | E::IsNull(of, _) => $see(of),
            E::Index(a, b) | E::TextOp(_, a, b) | E::In(a, b) => {
                $see(a);
                $see(b);
            }
            E::Slice(of, from, to) => {
                $see(of);
                from.$deref().into_iter().for_each(&mut *$see);
                to.$deref().into_iter().for_each($see);
            }
            E::Compare(first, rest) => {
                $see(first);
                rest.$iter().for_each(|(_, e)| $see(e));
            }
            E::Arith(first, rest) => {
                $see(first);
                rest.$iter().for_each(|(_, e)| $see(e));
            }
            E::Case { of, arms, other } => {
                of.$deref().into_iter().for_each(&mut *$see);
                for (when, then) in arms.$iter() {
                    $see(when);
                    $see(then);
                }
                other.$deref().into_iter().for_each($see);
            }
            E::ListOf {
                list, filter, map, ..
            } => {
                $see(list);
                filter.$deref().into_iter().for_each(&mut *$see);
                map.$deref().into_iter().for_each($see);
            }
            E::Quant { list, filter, .. } => {
                $see(list);
                $see(filter);
            }
            E::Reduce {
                init, list, step, ..
            } => {
                $see(init);
                $see(list);
                $see(step);
            }
            E::Projected(of, items) => {
                $see(of);
                for item in items.$iter() {
                    if let Taken::Value(_, e) = item {
                        $see(e);
                    }
                }
            }
        }
    };
}

impl Ex {
    pub fn new(op: E, span: Span) -> Self {
        Self { op, span }
    }

    /// Look at this expression and, while `see` answers `true`, at what it
    /// is made of.
    pub fn look(&self, see: &mut dyn FnMut(&Ex) -> bool) {
        if see(self) {
            let mut next = |e: &Ex| e.look(see);
            parts!(&self.op, &mut next, iter, as_deref);
        }
    }

    /// [`Self::look`], changing what is seen.
    pub fn change(&mut self, see: &mut dyn FnMut(&mut Ex) -> bool) {
        if see(self) {
            let mut next = |e: &mut Ex| e.change(see);
            parts!(&mut self.op, &mut next, iter_mut, as_deref_mut);
        }
    }

    /// The slots it reads.
    pub fn slots(&self) -> Vec<Slot> {
        let mut slots = Vec::new();
        self.look(&mut |e| {
            match &e.op {
                E::Slot(slot) => slots.push(*slot),
                E::Sub(sub) => slots.extend(&sub.0.reads),
                _ => {}
            }
            true
        });
        slots
    }
}

/// A query inside an expression. It is held once and shared: an expression
/// is copied freely, and a copy of every plan inside every copy would double
/// at each depth.
#[derive(Debug)]
pub(crate) struct Sub {
    pub ask: Ask,
    pub plan: Plan,
    /// The slots of the outer row it reads.
    pub reads: Vec<Slot>,
}

/// An aggregate: what each row of a group adds to it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sum {
    pub agg: Agg,
    pub distinct: bool,
    /// `None` counts rows.
    pub value: Option<Ex>,
    pub share: Option<Ex>,
    pub span: NoSpan,
}

/// A range that is no part of what a thing says.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NoSpan(pub Span);

impl PartialEq for NoSpan {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Debug)]
pub(crate) enum Op {
    Match {
        steps: Vec<Step>,
        /// Every condition in the order it is written, for the rare match
        /// where one could not be judged as early as it was tried.
        all: Vec<Arc<Ex>>,
        optional: bool,
        /// What an optional match without one leaves empty.
        empties: Vec<Slot>,
        span: Span,
    },
    Unwind {
        list: Ex,
        slot: Slot,
    },
    Filter(Ex),
    Project(Vec<(Slot, Ex)>),
    Group {
        keys: Vec<(Slot, Ex)>,
        sums: Vec<(Slot, Sum)>,
        span: Span,
    },
    Distinct(Vec<Slot>, Span),
    Sort {
        by: Vec<(Ex, bool)>,
        keep: Vec<Slot>,
        /// The `SKIP` and `LIMIT` that follow, so no more is kept than they
        /// leave.
        most: Option<(Option<Ex>, Ex)>,
        /// Nothing follows: no more rows are needed than the caller takes.
        last: bool,
        span: Span,
    },
    Skip(Ex),
    Limit(Ex),
    Call {
        name: Arc<str>,
        values: Vec<Ex>,
        /// The column of the procedure and where it goes.
        yields: Vec<(usize, Slot)>,
        /// Where its name is written, and all of the call.
        named: Span,
        span: Span,
    },
    Sub {
        plan: Box<Plan>,
        into: Vec<Slot>,
        span: Span,
    },
}

/// One thing done to find a match, and the conditions that can be judged
/// right after it.
#[derive(Debug)]
pub(crate) struct Step {
    pub act: Act,
    pub checks: Vec<Arc<Ex>>,
}

/// A condition on one node or relation of a path, and the answer it needs.
#[derive(Clone, Debug)]
pub(crate) struct Each {
    pub slot: Slot,
    pub check: Ex,
    pub wants: bool,
}

/// Relations followed from one node to another, any number of them.
#[derive(Clone, Debug)]
pub(crate) struct Way {
    pub from: Slot,
    pub to: Slot,
    pub to_known: bool,
    pub to_kinds: Option<Mask>,
    /// Holds the relations, in the order the query writes them.
    pub relations: Slot,
    pub dir: Dir,
    pub sorts: Option<Mask>,
    pub min: u32,
    pub max: Option<u32>,
    pub each: Vec<Each>,
    /// Followed from the right end of what is written.
    pub backward: bool,
    /// Somebody reads `relations`.
    pub wanted: bool,
    /// Where the length is written.
    pub length: Span,
}

#[derive(Debug)]
pub(crate) enum Act {
    /// Take every node that can stand here.
    Scan {
        node: Slot,
        kinds: Option<Mask>,
        by: By,
    },
    /// The node is known from before.
    Known { node: Slot, kinds: Option<Mask> },
    Hop {
        from: Slot,
        to: Slot,
        to_known: bool,
        to_kinds: Option<Mask>,
        relation: Slot,
        relation_known: bool,
        dir: Dir,
        sorts: Option<Mask>,
    },
    /// Every way there is.
    Far(Way),
    /// Every node there is a way to, once: no one asks how.
    Reach(Way),
    /// The shortest way, or all of that length.
    Shortest {
        way: Way,
        all: bool,
        path: Slot,
        /// Conditions on every node of the way.
        nodes: Vec<Each>,
        /// Conditions only a whole path can meet.
        judged: Vec<Arc<Ex>>,
        /// Which search of the query this is.
        id: usize,
    },
    Path {
        path: Slot,
        first: Slot,
        /// The relation's slot, whether it holds a list, and the next node.
        links: Vec<(Slot, bool, Slot)>,
    },
}

#[derive(Debug)]
pub(crate) enum By {
    All,
    Kinds(Vec<u32>),
    /// Property `key` is this.
    Value(u32, Ex),
}

#[derive(Debug)]
pub(crate) struct Branch {
    pub ops: Vec<Op>,
    pub out: Vec<Slot>,
}

#[derive(Debug)]
pub(crate) struct Plan {
    /// Joined by `UNION`.
    pub branches: Vec<Branch>,
    /// Rows that repeat among the branches are dropped.
    pub distinct: bool,
    pub columns: Vec<String>,
}

/// Whether two values written in a plan say the same. A long one says what
/// another does only when it is that one: every expression is held against
/// every column, and a parameter may be of any length.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        if self.size().min(other.size()) > 4 * 1024 {
            self.is(other)
        } else {
            crate::value::same(self, other)
        }
    }
}
