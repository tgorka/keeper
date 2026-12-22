//! A query as it is written, every part with its range.

use crate::problem::Span;

#[derive(Clone, Debug)]
pub(crate) struct Name {
    /// Empty where an unfinished query has none yet.
    pub text: String,
    pub span: Span,
}

/// Parts joined by `UNION`.
#[derive(Clone, Debug)]
pub(crate) struct Query {
    pub parts: Vec<Vec<Clause>>,
    /// `UNION ALL`: rows that repeat stay.
    pub all: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Clause {
    Match {
        optional: bool,
        patterns: Vec<Pattern>,
        filter: Option<Expr>,
        span: Span,
    },
    Unwind {
        list: Expr,
        name: Name,
    },
    /// `WITH` and `RETURN`.
    Project(Box<Projection>),
    Call(Call),
    /// `CALL { … }`, with the names it takes in when it lists them itself.
    Sub {
        imports: Option<Vec<Name>>,
        query: Query,
        span: Span,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct Projection {
    pub last: bool,
    pub distinct: bool,
    pub star: Option<Span>,
    pub items: Vec<Item>,
    pub order: Vec<(Expr, bool)>,
    pub skip: Option<Expr>,
    pub limit: Option<Expr>,
    pub filter: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub expr: Expr,
    /// As the query names it, or the words of the expression itself.
    pub name: Name,
    pub named: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Call {
    pub name: Name,
    /// `None` when written without parentheses.
    pub args: Option<Vec<Expr>>,
    pub yields: Option<Vec<(Name, Name)>>,
    pub filter: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shortest {
    One,
    All,
}

#[derive(Clone, Debug)]
pub(crate) struct Pattern {
    pub name: Option<Name>,
    pub shortest: Option<Shortest>,
    pub first: NodePattern,
    pub rest: Vec<(RelPattern, NodePattern)>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(crate) struct NodePattern {
    pub name: Option<Name>,
    pub label: Option<Label>,
    pub props: Vec<(Name, Expr)>,
    pub filter: Option<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dir {
    Out,
    In,
    Both,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Length {
    pub min: u32,
    /// `None`: as far as it goes.
    pub max: Option<u32>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(crate) struct RelPattern {
    pub name: Option<Name>,
    pub types: Option<Label>,
    pub length: Option<Length>,
    pub props: Vec<(Name, Expr)>,
    pub filter: Option<Expr>,
    pub dir: Dir,
    pub span: Span,
}

/// Which kinds, or which relation types: `A|B`, `A&B`, `!A`, `%`.
#[derive(Clone, Debug)]
pub(crate) enum Label {
    Name(Name),
    Any,
    Not(Box<Label>),
    And(Vec<Label>),
    Or(Vec<Label>),
}

#[derive(Clone, Debug)]
pub(crate) struct Expr {
    pub kind: Kind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Join,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextOp {
    StartsWith,
    EndsWith,
    Contains,
    Matches,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quant {
    All,
    Any,
    None,
    Single,
}

/// What a `{ … }` of matches is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Exists,
    Count,
    Collect,
}

#[derive(Clone, Debug)]
pub(crate) enum Projected {
    /// `.title`.
    Key(Name),
    /// `.*`.
    All,
    /// `key: value`, or a variable by its own name.
    Value(Name, Expr),
}

#[derive(Clone, Debug)]
pub(crate) enum Kind {
    /// Not written yet: only the second look at an unfinished query has one.
    Missing,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Param(String),
    /// Its own range: the expression's may hold brackets around it.
    Var(Name),
    List(Vec<Expr>),
    Map(Vec<(Name, Expr)>),
    Prop(Box<Expr>, Name),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    Is(Box<Expr>, Label),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Xor(Vec<Expr>),
    Compare(Box<Expr>, Vec<(Cmp, Expr)>),
    TextOp(TextOp, Box<Expr>, Box<Expr>),
    In(Box<Expr>, Box<Expr>),
    IsNull(Box<Expr>, bool),
    Arith(Box<Expr>, Vec<(Op, Expr)>),
    Case {
        of: Option<Box<Expr>>,
        arms: Vec<(Expr, Expr)>,
        other: Option<Box<Expr>>,
    },
    Call {
        name: Name,
        distinct: bool,
        args: Vec<Expr>,
    },
    CountStar,
    ListOf {
        name: Name,
        list: Box<Expr>,
        filter: Option<Box<Expr>>,
        map: Option<Box<Expr>>,
    },
    Quant {
        quant: Quant,
        name: Name,
        list: Box<Expr>,
        filter: Box<Expr>,
    },
    Reduce {
        sum: Name,
        init: Box<Expr>,
        name: Name,
        list: Box<Expr>,
        step: Box<Expr>,
    },
    /// A pattern as a yes or no, as the query of its matches.
    Pattern(Box<Query>),
    /// `EXISTS { … }`, `COUNT { … }`, `COLLECT { … }`, and `[(a)-->(b) | b.x]`,
    /// which is one of the last.
    Sub(Ask, Box<Query>),
    Projected {
        of: Name,
        items: Vec<Projected>,
    },
}
