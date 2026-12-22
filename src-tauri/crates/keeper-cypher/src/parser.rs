//! The text of a query to its parts.
//!
//! **Two looks at an unfinished query.** The first look stops where the text
//! ends too early and says so. The second is patient: at the end of the text
//! whatever is missing is taken as given, so the checks still see everything
//! that is there, and a mistake made earlier is found while the person is
//! still writing.
//!
//! **What was expected.** Every word the parser tries and does not find is
//! remembered with its place. When nothing fits there, a word one letter
//! away is what was meant, and a word that only begins one of them is a word
//! still being typed.

use crate::ast::{
    Ask, Call, Clause, Cmp, Dir, Expr, Item, Kind, Label, Length, Name, NodePattern, Op, Pattern,
    Projected, Projection, Quant, Query, RelPattern, Shortest, TextOp,
};
use crate::functions::functions;
use crate::lexer::{lex, Tok, Token};
use crate::names::closest;
use crate::problem::{Fallible, Problem, Span};

/// The deepest brackets, cases and subqueries stand in one another. Every
/// level takes some of the stack, here, in the checks and in the run.
const NESTING: usize = 50;

/// How close operators bind, the loosest first.
const OR: u8 = 0;
const XOR: u8 = 1;
const AND: u8 = 2;
const NOT: u8 = 3;
const COMPARE: u8 = 4;
const TEST: u8 = 5;
const SUM: u8 = 6;
const PRODUCT: u8 = 7;
const POWER: u8 = 8;

/// Words that are never a value's name, unless the query itself gives one.
const RESERVED: [&str; 33] = [
    "MATCH", "OPTIONAL", "WHERE", "WITH", "UNWIND", "RETURN", "ORDER", "SKIP", "OFFSET", "LIMIT",
    "UNION", "CALL", "YIELD", "AS", "AND", "OR", "XOR", "NOT", "IN", "STARTS", "ENDS", "CONTAINS",
    "IS", "CASE", "WHEN", "THEN", "ELSE", "END", "DISTINCT", "TRUE", "FALSE", "NULL", "BY",
];

/// Clauses that change the graph or run the database, by their first word
/// and, for some, their second.
const REFUSED: [(&str, Option<&str>); 13] = [
    ("CREATE", None),
    ("MERGE", None),
    ("SET", None),
    ("DELETE", None),
    ("DETACH", Some("DELETE")),
    ("NODETACH", Some("DELETE")),
    ("REMOVE", None),
    ("DROP", None),
    ("LOAD", Some("CSV")),
    ("FOREACH", None),
    ("INSERT", None),
    ("ALTER", None),
    ("RENAME", None),
];

/// Words of other languages and of a database's own administration, each
/// with what to do instead.
const FOREIGN: [(&str, &str); 19] = [
    (
        "SELECT",
        "Cypher asks with a pattern: `MATCH (n) RETURN n.title`.",
    ),
    (
        "FROM",
        "Cypher names what it reads in a pattern: `MATCH (n:Folder)`.",
    ),
    ("JOIN", "Cypher joins with an arrow: `(a)-->(b)`."),
    (
        "GROUP",
        "Cypher groups by itself: what stands beside `count(…)` in `RETURN` is the group.",
    ),
    (
        "HAVING",
        "Give the count a name first: `WITH n, count(*) AS many WHERE many > 1`.",
    ),
    (
        "LIKE",
        "Cypher compares parts of a text with `CONTAINS`, `STARTS WITH` or `=~`.",
    ),
    ("BETWEEN", "Cypher writes a range as `1 <= n.x <= 5`."),
    (
        "SHOW",
        "`CALL db.labels()` lists the kinds, `CALL db.relationshipTypes()` the relations.",
    ),
    ("USE", "A query runs in the drive it is asked in."),
    ("EXPLAIN", "keeper has no query plans to show."),
    ("PROFILE", "keeper has no query plans to show."),
    (
        "USING",
        "keeper needs no hints: it starts a pattern where the fewest nodes are.",
    ),
    ("GRANT", "A query here only reads."),
    ("DENY", "A query here only reads."),
    ("REVOKE", "A query here only reads."),
    ("START", "A query starts with `MATCH`."),
    ("STOP", "A query here only reads."),
    ("TERMINATE", "A query here only reads."),
    ("UPDATE", "A query here only reads."),
];

fn reserved(word: &str) -> bool {
    RESERVED.iter().any(|r| r.eq_ignore_ascii_case(word))
}

/// A query that cannot be read as it stands, and, when it is only
/// unfinished, what is there of it.
pub(crate) struct Unread {
    pub problem: Box<Problem>,
    pub so_far: Option<Query>,
}

/// `text` as a query, and whether its last word begins a word of the
/// language that fits there too: `RETURN di` may become `RETURN DISTINCT`.
pub(crate) fn parse(text: &str) -> Result<(Query, bool), Unread> {
    let (tokens, stopped) = lex(text);
    let mut first = Parser::new(text, tokens, stopped, false);
    let problem = match first.whole() {
        Ok(query) => return Ok((query, first.half)),
        Err(problem) => problem,
    };
    let so_far = (problem.cause == crate::problem::Cause::Unfinished)
        .then(|| {
            let mut tokens = first.tokens;
            let whole = tokens.len() - usize::from(first.half);
            tokens.truncate(first.at.min(whole));
            Parser::new(text, tokens, None, true).whole().ok()
        })
        .flatten();
    Err(Unread { problem, so_far })
}

/// A pattern inside an expression as the query it stands for: its matches,
/// or `taken` from each.
fn matches_of(pattern: Pattern, filter: Option<Expr>, taken: Option<Expr>) -> Query {
    let mut clauses = vec![Clause::Match {
        optional: false,
        span: pattern.span,
        patterns: vec![pattern],
        filter,
    }];
    clauses.extend(taken.map(|expr| {
        let (span, text) = (expr.span, "value".to_owned());
        Clause::Project(Box::new(Projection {
            last: true,
            distinct: false,
            star: None,
            items: vec![Item {
                expr,
                name: Name { text, span },
                named: true,
            }],
            order: Vec::new(),
            skip: None,
            limit: None,
            filter: None,
            span,
        }))
    }));
    Query {
        parts: vec![clauses],
        all: false,
    }
}

struct Parser<'t> {
    text: &'t str,
    tokens: Vec<Token>,
    /// What stopped the reading of the text after the last token.
    stopped: Option<Box<Problem>>,
    at: usize,
    /// The words tried at token `tried_at`.
    tried: Vec<&'static str>,
    tried_at: usize,
    /// The second look: at the end of the text everything missing is there.
    patient: bool,
    /// The last word, right at the end of the text, begins one that was
    /// tried there.
    half: bool,
    depth: usize,
    /// Inside `[x IN list WHERE … | …]`, where `|` ends the condition.
    bar_ends: bool,
    /// Clause words the query uses as names.
    taken: Vec<String>,
}

impl<'t> Parser<'t> {
    fn new(
        text: &'t str,
        tokens: Vec<Token>,
        stopped: Option<Box<Problem>>,
        patient: bool,
    ) -> Self {
        Self {
            text,
            tokens,
            stopped,
            at: 0,
            tried: Vec::new(),
            tried_at: 0,
            patient,
            half: false,
            depth: 0,
            bar_ends: false,
            taken: Vec::new(),
        }
    }

    // ── tokens ─────────────────────────────────────────────────────────

    fn tok(&self, ahead: usize) -> Option<&Tok> {
        self.tokens.get(self.at + ahead).map(|t| &t.tok)
    }

    fn ended(&self) -> bool {
        self.at >= self.tokens.len()
    }

    /// The end of the text, where everything missing is taken as given.
    fn given(&self) -> bool {
        self.patient && self.ended()
    }

    /// The range of the current token, or the empty one at the text's end.
    fn here(&self) -> Span {
        self.tokens
            .get(self.at)
            .map_or(Span::new(self.text.len(), self.text.len()), |t| t.span)
    }

    /// The range of the token just read.
    fn before(&self) -> Span {
        self.at
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map_or(Span::default(), |t| t.span)
    }

    /// From `start` to the token just read; to the end of the text for what
    /// is not finished there.
    fn since(&self, start: Span) -> Span {
        start.to(if self.given() {
            self.here()
        } else {
            self.before()
        })
    }

    fn is_sign(&self, ahead: usize, sign: &str) -> bool {
        matches!(self.tok(ahead), Some(Tok::Sign(s)) if *s == sign)
    }

    fn is_word(&self, ahead: usize, word: &str) -> bool {
        matches!(self.tok(ahead), Some(Tok::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn sign(&mut self, sign: &str) -> bool {
        let found = self.is_sign(0, sign);
        self.at += usize::from(found);
        found
    }

    /// Whether the clause word `word` stands here, which is then read.
    fn word(&mut self, word: &'static str) -> bool {
        let found = self.stands(word);
        self.at += usize::from(found);
        found
    }

    /// Whether the clause word `word` stands here.
    fn stands(&mut self, word: &'static str) -> bool {
        if self.is_word(0, word) {
            return true;
        }
        if self.tried_at != self.at {
            self.tried.clear();
            self.tried_at = self.at;
        }
        self.tried.push(word);
        self.half |= self.begins(word);
        false
    }

    /// Whether the word being typed at the very end of the text begins
    /// `word`.
    fn begins(&self, word: &str) -> bool {
        let Some(Token {
            tok: Tok::Word(typed),
            span,
        }) = self.tokens.get(self.at)
        else {
            return false;
        };
        self.stopped.is_none()
            && span.end == self.text.len()
            && typed.len() < word.len()
            && word
                .get(..typed.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(typed))
    }

    fn expect_sign(&mut self, sign: &str, after: &str) -> Fallible<()> {
        if self.sign(sign) || self.given() {
            return Ok(());
        }
        Err(self.unexpected(&format!("`{sign}` {after}")))
    }

    fn expect_word(&mut self, word: &'static str, after: &str) -> Fallible<()> {
        if self.word(word) || self.given() {
            return Ok(());
        }
        Err(self.unexpected(&format!("`{word}` {after}")))
    }

    // ── mistakes ───────────────────────────────────────────────────────

    /// The word being typed at the very end begins one that fits here.
    fn typing(&self) -> bool {
        self.tried_at == self.at && self.tried.iter().any(|tried| self.begins(tried))
    }

    /// Nothing more is written, or only the beginning of what fits.
    fn open(&self) -> bool {
        self.ended() || self.typing()
    }

    /// What stands here does not fit; `wanted` does.
    fn unexpected(&self, wanted: &str) -> Box<Problem> {
        if self.ended() {
            if let Some(stopped) = &self.stopped {
                return stopped.clone();
            }
            return Problem::unfinished(
                self.text.len(),
                format!("The query is not finished: {wanted} is missing."),
            );
        }
        if self.typing() {
            return Problem::unfinished(self.text.len(), "The query is not finished.");
        }
        let span = self.here();
        let written = &self.text[span.start..span.end];
        if let Some(Tok::Word(word)) = self.tok(0) {
            if let Some(problem) = self.refused(word, span) {
                return problem;
            }
            // A word of two letters is near to too many.
            if self.tried_at == self.at && word.chars().count() > 2 {
                if let Some(meant) = closest(word, self.tried.iter().copied()) {
                    return Problem::mistake(
                        span,
                        format!("`{written}` is not a word of Cypher; did you mean `{meant}`?"),
                    )
                    .instead(meant);
                }
            }
        }
        for (sign, meant, says) in [
            ("==", "=", "“Equal” is written with one `=`."),
            ("!=", "<>", "“Not equal” is written `<>`."),
            ("&&", "AND", "“And” is written `AND`."),
            ("!", "NOT", "“Not” is written `NOT`."),
        ] {
            if self.is_sign(0, sign) {
                return Problem::mistake(span, says).instead(meant);
            }
        }
        Problem::mistake(
            span,
            format!("`{written}` cannot stand here: {wanted} was expected."),
        )
    }

    /// The refusal of a clause that writes, or the hint for a word of
    /// another language.
    fn refused(&self, word: &str, span: Span) -> Option<Box<Problem>> {
        for (first, second) in REFUSED {
            if !first.eq_ignore_ascii_case(word) {
                continue;
            }
            let (name, span) = match second {
                Some(second) if self.is_word(1, second) => (
                    format!("{first} {second}"),
                    span.to(self.tokens[self.at + 1].span),
                ),
                _ => (first.to_owned(), span),
            };
            return Some(Problem::mistake(
                span,
                format!("A query here only reads the graph: `{name}` would change something."),
            ));
        }
        FOREIGN
            .iter()
            .find(|(foreign, _)| foreign.eq_ignore_ascii_case(word))
            .map(|(_, says)| Problem::mistake(span, *says))
    }

    /// One level deeper; whoever enters takes it back from `depth`.
    fn enter(&mut self) -> Fallible<()> {
        if self.depth >= NESTING {
            return Err(Problem::mistake(
                self.here(),
                format!("This goes more than {NESTING} brackets deep."),
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn deeper<T>(&mut self, read: impl FnOnce(&mut Self) -> Fallible<T>) -> Fallible<T> {
        self.enter()?;
        let out = read(self);
        self.depth -= 1;
        out
    }

    // ── names ──────────────────────────────────────────────────────────

    /// Any word, or a name in backticks: after `.`, `:` and `AS` the words
    /// of the language are names too.
    fn any_name(&mut self, wanted: &str) -> Fallible<Name> {
        let span = self.here();
        let text = match self.tok(0) {
            Some(Tok::Word(word) | Tok::Quoted(word)) => word.clone(),
            None if self.patient => String::new(),
            _ => return Err(self.unexpected(wanted)),
        };
        self.at += usize::from(!self.ended());
        Ok(Name { text, span })
    }

    /// A new name the query gives something.
    fn new_name(&mut self, wanted: &str) -> Fallible<Name> {
        let name = self.any_name(wanted)?;
        if reserved(&name.text) {
            self.taken.push(name.text.clone());
        }
        Ok(name)
    }

    /// The name of a node, a relation or a value where it may be left out.
    fn maybe_name(&mut self) -> Option<Name> {
        match self.tok(0) {
            Some(Tok::Quoted(_)) => {}
            Some(Tok::Word(word)) if !word.eq_ignore_ascii_case("WHERE") => {}
            _ => return None,
        }
        self.new_name("").ok()
    }

    // ── clauses ────────────────────────────────────────────────────────

    fn whole(&mut self) -> Fallible<Query> {
        if self.ended() && self.stopped.is_none() && !self.patient {
            return Err(Problem::unfinished(
                self.text.len(),
                "The query is empty: start with `MATCH (n)`.",
            ));
        }
        let query = self.query(None)?;
        if self.sign(";") && !self.ended() {
            return Err(Problem::mistake(self.here(), "One query at a time."));
        }
        if !self.ended() {
            return Err(self.trailing());
        }
        match &self.stopped {
            Some(stopped) => Err(stopped.clone()),
            None => Ok(query),
        }
    }

    /// Something stands after a finished query.
    fn trailing(&self) -> Box<Problem> {
        let problem = self.unexpected("the end of the query");
        let value = matches!(self.tok(0), Some(Tok::Word(w)) if !reserved(w))
            || matches!(
                self.tok(0),
                Some(Tok::Text(_) | Tok::Int(_) | Tok::Float(_) | Tok::Param(_) | Tok::Quoted(_))
            );
        if value && problem.replacement.is_none() && problem.message.ends_with("was expected.") {
            let span = self.here();
            let written = &self.text[span.start..span.end];
            return Problem::mistake(
                span,
                format!("`{written}` cannot stand here: is a comma missing before it?"),
            );
        }
        problem
    }

    /// Parts joined by `UNION`; `inside` is what a `{ … }` is asked for.
    fn query(&mut self, inside: Option<Ask>) -> Fallible<Query> {
        let mut parts = vec![self.single(inside)?];
        let mut all = None;
        loop {
            let start = self.here();
            if !self.word("UNION") {
                break;
            }
            let this = self.word("ALL");
            if !this {
                self.word("DISTINCT");
            }
            // `UNION` at the end may still become `UNION ALL`.
            if *all.get_or_insert(this) != this && !self.open() {
                return Err(Problem::mistake(
                    self.since(start),
                    "`UNION` and `UNION ALL` cannot be mixed in one query.",
                ));
            }
            parts.push(self.single(inside)?);
        }
        Ok(Query {
            parts,
            all: all.unwrap_or(false),
        })
    }

    fn single(&mut self, inside: Option<Ask>) -> Fallible<Vec<Clause>> {
        let mut clauses = Vec::new();
        loop {
            let start = self.here();
            if self.word("MATCH") {
                clauses.push(self.matching(false, start)?);
            } else if self.word("OPTIONAL") {
                self.expect_word("MATCH", "after `OPTIONAL`")?;
                clauses.push(self.matching(true, start)?);
            } else if self.word("UNWIND") {
                let list = self.expr()?;
                self.expect_word("AS", "and a name for each of the list's things")?;
                let name = self.new_name("a name")?;
                clauses.push(Clause::Unwind { list, name });
            } else if self.word("WITH") {
                clauses.push(Clause::Project(Box::new(self.projection(false, start)?)));
            } else if self.word("CALL") {
                clauses.push(self.call(start)?);
            } else if self.word("RETURN") {
                clauses.push(Clause::Project(Box::new(self.projection(true, start)?)));
                return Ok(clauses);
            } else {
                break;
            }
        }
        if self.given() {
            return Ok(clauses);
        }
        let done = match (inside, clauses.as_slice()) {
            (_, []) => false,
            (Some(Ask::Exists | Ask::Count), _) => true,
            // `CALL db.labels()` alone answers its own columns.
            (None, [Clause::Call(_)]) => true,
            _ => false,
        };
        if done && (self.ended() || self.is_sign(0, "}") || self.is_sign(0, ";")) {
            return Ok(clauses);
        }
        if self.is_word(0, "WHERE") {
            return Err(Problem::mistake(
                self.here(),
                "`WHERE` follows `MATCH`, `WITH` or `YIELD`.",
            )
            .instead("WITH * WHERE"));
        }
        let wanted = if clauses.is_empty() {
            "`MATCH`, or another way to begin,"
        } else {
            "`RETURN` and what to answer"
        };
        Err(self.unexpected(wanted))
    }

    fn matching(&mut self, optional: bool, start: Span) -> Fallible<Clause> {
        let mut patterns = vec![self.pattern()?];
        while self.sign(",") {
            patterns.push(self.pattern()?);
        }
        let span = self.since(start);
        let filter = self.filter()?;
        Ok(Clause::Match {
            optional,
            patterns,
            filter,
            span,
        })
    }

    fn filter(&mut self) -> Fallible<Option<Expr>> {
        if self.word("WHERE") {
            self.expr().map(Some)
        } else {
            Ok(None)
        }
    }

    fn projection(&mut self, last: bool, start: Span) -> Fallible<Projection> {
        let distinct = self.word("DISTINCT");
        let star = self.sign("*").then(|| self.before());
        let mut items = Vec::new();
        if star.is_none() || self.sign(",") {
            loop {
                items.push(self.item(last)?);
                if !self.sign(",") {
                    break;
                }
            }
        }
        let span = self.since(start);
        let mut order = Vec::new();
        if self.word("ORDER") {
            self.expect_word("BY", "after `ORDER`")?;
            loop {
                let by = self.expr()?;
                let down = self.word("DESC") || self.word("DESCENDING");
                if !down && !self.word("ASC") {
                    self.word("ASCENDING");
                }
                order.push((by, down));
                if !self.sign(",") {
                    break;
                }
            }
        }
        let skip = if self.word("SKIP") || self.word("OFFSET") {
            Some(self.expr()?)
        } else {
            None
        };
        let limit = if self.word("LIMIT") {
            Some(self.expr()?)
        } else {
            None
        };
        let filter = if last { None } else { self.filter()? };
        Ok(Projection {
            last,
            distinct,
            star,
            items,
            order,
            skip,
            limit,
            filter,
            span,
        })
    }

    fn item(&mut self, last: bool) -> Fallible<Item> {
        let expr = self.expr()?;
        if self.word("AS") {
            return Ok(Item {
                expr,
                name: self.new_name("a name")?,
                named: true,
            });
        }
        let words = self.text[expr.span.start..expr.span.end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let name = match &expr.kind {
            Kind::Var(name) => name.text.clone(),
            _ if last || self.given() => words,
            _ => {
                if self.open() {
                    return Err(self.unexpected("`AS` and a name"));
                }
                return Err(Problem::mistake(
                    expr.span,
                    "In `WITH` a value needs a name: write `AS` and one after it.",
                ));
            }
        };
        Ok(Item {
            name: Name {
                text: name,
                span: expr.span,
            },
            expr,
            named: false,
        })
    }

    fn call(&mut self, start: Span) -> Fallible<Clause> {
        let mut imports = None;
        if self.sign("(") {
            let mut names = Vec::new();
            while !self.sign(")") {
                names.push(self.any_name("a name")?);
                if !self.sign(",") {
                    self.expect_sign(")", "after the names")?;
                    break;
                }
            }
            imports = Some(names);
        }
        if imports.is_some() || self.is_sign(0, "{") {
            self.expect_sign("{", "and a query")?;
            let query = self.deeper(|p| p.query(Some(Ask::Collect)))?;
            self.expect_sign("}", "at the end of the query inside")?;
            return Ok(Clause::Sub {
                imports,
                query,
                span: self.since(start),
            });
        }
        let name = self.dotted("a procedure's name, such as `db.labels`,")?;
        let args = if self.sign("(") {
            Some(self.args()?)
        } else {
            None
        };
        let mut span = self.since(start);
        let mut yields = None;
        let mut filter = None;
        if self.word("YIELD") && !self.sign("*") {
            let mut taken = Vec::new();
            loop {
                let column = self.any_name("the name of a column")?;
                let name = if self.word("AS") {
                    self.new_name("a name")?
                } else {
                    column.clone()
                };
                taken.push((column, name));
                if !self.sign(",") {
                    break;
                }
            }
            yields = Some(taken);
            span = self.since(start);
        }
        if yields.is_some() {
            filter = self.filter()?;
        }
        Ok(Clause::Call(Call {
            name,
            args,
            yields,
            filter,
            span,
        }))
    }

    /// `db.labels`: words joined by dots.
    fn dotted(&mut self, wanted: &str) -> Fallible<Name> {
        let mut name = self.any_name(wanted)?;
        while self.sign(".") {
            let next = self.any_name("the rest of the name")?;
            name.text.push('.');
            name.text.push_str(&next.text);
            name.span = name.span.to(next.span);
        }
        Ok(name)
    }

    /// The values between parentheses, the first of which is read.
    fn args(&mut self) -> Fallible<Vec<Expr>> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let mut args = Vec::new();
        if !self.sign(")") {
            loop {
                args.push(self.expr()?);
                if !self.sign(",") {
                    break;
                }
            }
            self.expect_sign(")", "after the values")?;
        }
        self.bar_ends = bar;
        Ok(args)
    }

    // ── patterns ───────────────────────────────────────────────────────

    fn pattern(&mut self) -> Fallible<Pattern> {
        let start = self.here();
        let name =
            if self.is_sign(1, "=") && matches!(self.tok(0), Some(Tok::Word(_) | Tok::Quoted(_))) {
                let name = self.new_name("a name")?;
                self.at += 1;
                Some(name)
            } else {
                None
            };
        let shortest = if !self.is_sign(1, "(") {
            None
        } else if self.is_word(0, "shortestPath") {
            Some(Shortest::One)
        } else if self.is_word(0, "allShortestPaths") {
            Some(Shortest::All)
        } else {
            None
        };
        if shortest.is_some() {
            self.at += 2;
        }
        let (first, rest) = self.chain()?;
        if shortest.is_some() {
            self.expect_sign(")", "after the pattern")?;
            let span = self.since(start);
            if rest.len() != 1 && !self.patient {
                return Err(Problem::mistake(
                    span,
                    "A shortest path runs between two nodes over one relation: `shortestPath((a)-[*]-(b))`.",
                ));
            }
        }
        Ok(Pattern {
            name,
            shortest,
            first,
            rest,
            span: self.since(start),
        })
    }

    fn chain(&mut self) -> Fallible<(NodePattern, Vec<(RelPattern, NodePattern)>)> {
        let first = self.node()?;
        let mut rest = Vec::new();
        while self.relation_ahead(0) {
            let relation = self.relation()?;
            rest.push((relation, self.node()?));
        }
        Ok((first, rest))
    }

    /// Whether a relation begins `ahead`: `-[`, `--`, `<-`.
    fn relation_ahead(&self, ahead: usize) -> bool {
        let sign = |i: usize| match self.tok(ahead + i) {
            Some(Tok::Sign(sign)) => *sign,
            _ => "",
        };
        matches!((sign(0), sign(1)), ("-", _) | ("<", "-" | ""))
    }

    fn node(&mut self) -> Fallible<NodePattern> {
        let start = self.here();
        if !self.sign("(") && !self.given() {
            // `MATCH p` may still become `MATCH p = (a)`.
            let ends = self.tok(1).is_none();
            if ends && self.stopped.is_none() && matches!(self.tok(0), Some(Tok::Word(_))) {
                return Err(Problem::unfinished(
                    self.text.len(),
                    "The query is not finished: a node, such as `(n)`, is missing.",
                ));
            }
            if let Some(Tok::Word(word)) = self.tok(0) {
                if !reserved(word) && self.refused(word, start).is_none() {
                    return Err(Problem::mistake(start, "A node stands in round brackets.")
                        .instead(format!("({word})")));
                }
            }
            return Err(self.unexpected("a node, such as `(n)`,"));
        }
        if self.is_sign(0, "(") {
            return Err(Problem::mistake(
                self.here(),
                "A path that repeats is written on its relation here: `-[:contains*1..3]->`.",
            ));
        }
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let name = self.maybe_name();
        let label = if self.sign(":") {
            Some(self.label(false)?)
        } else {
            None
        };
        let props = self.props()?;
        let filter = self.filter()?;
        self.expect_sign(")", "after the node")?;
        self.bar_ends = bar;
        Ok(NodePattern {
            name,
            label,
            props,
            filter,
        })
    }

    fn props(&mut self) -> Fallible<Vec<(Name, Expr)>> {
        if let Some(Tok::Param(name)) = self.tok(0) {
            return Err(Problem::mistake(
                self.here(),
                format!("Write the properties out: `{{title: ${name}}}`."),
            ));
        }
        if !self.is_sign(0, "{") {
            return Ok(Vec::new());
        }
        self.at += 1;
        self.members()
    }

    /// `key: value` pairs up to the closing `}`.
    fn members(&mut self) -> Fallible<Vec<(Name, Expr)>> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let mut members = Vec::new();
        if !self.sign("}") {
            loop {
                let key = self.any_name("the name of a property")?;
                self.expect_sign(":", "and a value after the name")?;
                members.push((key, self.expr()?));
                if !self.sign(",") {
                    break;
                }
            }
            self.expect_sign("}", "after the values")?;
        }
        self.bar_ends = bar;
        Ok(members)
    }

    fn relation(&mut self) -> Fallible<RelPattern> {
        let start = self.here();
        let left = self.sign("<");
        self.expect_sign("-", "of the arrow")?;
        let mut relation = RelPattern {
            name: None,
            types: None,
            length: None,
            props: Vec::new(),
            filter: None,
            dir: Dir::Both,
            span: start,
        };
        if self.sign("[") {
            let bar = std::mem::replace(&mut self.bar_ends, false);
            relation.name = self.maybe_name();
            if self.sign(":") {
                relation.types = Some(self.label(true)?);
            }
            if self.is_sign(0, "*") {
                relation.length = Some(self.length()?);
            }
            relation.props = self.props()?;
            relation.filter = self.filter()?;
            self.expect_sign("]", "after the relation")?;
            self.bar_ends = bar;
        } else if self.is_sign(0, ">") {
            return Err(Problem::mistake(
                self.since(start).to(self.here()),
                "An arrow is written `-->`.",
            )
            .instead("-->"));
        } else if self.is_sign(0, "(") && left {
            return Err(
                Problem::mistake(self.since(start), "An arrow is written `<--`.").instead("<--"),
            );
        }
        self.expect_sign("-", "or `->` after the relation")?;
        let right = self.sign(">");
        relation.dir = match (left, right) {
            (false, true) => Dir::Out,
            (true, false) => Dir::In,
            _ => Dir::Both,
        };
        relation.span = self.since(start);
        if let Some(length) = self.repeated()? {
            if relation.length.is_some() {
                return Err(Problem::mistake(
                    length.span,
                    "The relation says already how far it goes.",
                ));
            }
            relation.length = Some(length);
        }
        Ok(relation)
    }

    /// `*`, `*2`, `*1..3`, `*..3`, `*2..`.
    fn length(&mut self) -> Fallible<Length> {
        let start = self.here();
        self.at += 1;
        let from = self.hops()?;
        let (min, max) = if self.sign("..") {
            (from, self.hops()?)
        } else if from.is_some() {
            (from, from)
        } else {
            (None, None)
        };
        self.ordered(min.unwrap_or(1), max, self.since(start))
    }

    /// A repeated relation as newer Cypher writes it: `-->+`, `-[:x]->{1,3}`.
    fn repeated(&mut self) -> Fallible<Option<Length>> {
        let start = self.here();
        if self.sign("+") {
            return self.ordered(1, None, start).map(Some);
        }
        if self.sign("*") {
            return self.ordered(0, None, start).map(Some);
        }
        if !self.sign("{") {
            return Ok(None);
        }
        let from = self.hops()?;
        let (min, max) = if self.sign(",") {
            (from, self.hops()?)
        } else {
            (from, from)
        };
        self.expect_sign("}", "after the numbers")?;
        self.ordered(min.unwrap_or(0), max, self.since(start))
            .map(Some)
    }

    fn ordered(&self, min: u32, max: Option<u32>, span: Span) -> Fallible<Length> {
        if max.is_some_and(|max| max < min) {
            // `*2..1` may still become `*2..15`.
            if self.ended() {
                return Err(self.unexpected("the rest of the relation"));
            }
            return Err(Problem::mistake(
                span,
                format!(
                    "The shortest length, {min}, is more than the longest, {}.",
                    max.unwrap_or(0)
                ),
            ));
        }
        Ok(Length { min, max, span })
    }

    fn hops(&mut self) -> Fallible<Option<u32>> {
        let Some(Tok::Int(n)) = self.tok(0) else {
            return Ok(None);
        };
        let hops = u32::try_from(*n)
            .map_err(|_| Problem::mistake(self.here(), "A path cannot be that long."))?;
        self.at += 1;
        Ok(Some(hops))
    }

    /// Kinds or relation types: `A`, `A|B`, `A:B`, `A&B`, `!A`, `%`.
    fn label(&mut self, relation: bool) -> Fallible<Label> {
        let mut any = vec![self.label_all(relation)?];
        while (self.is_sign(0, "|") && !self.bar_ends) || self.is_sign(0, "|:") {
            self.at += 1;
            self.sign(":");
            any.push(self.label_all(relation)?);
        }
        Ok(match any.len() {
            1 => any.remove(0),
            _ => Label::Or(any),
        })
    }

    fn label_all(&mut self, relation: bool) -> Fallible<Label> {
        let mut all = vec![self.label_one(relation)?];
        while self.is_sign(0, "&") || (!relation && self.is_sign(0, ":")) {
            self.at += 1;
            all.push(self.label_one(relation)?);
        }
        Ok(match all.len() {
            1 => all.remove(0),
            _ => Label::And(all),
        })
    }

    fn label_one(&mut self, relation: bool) -> Fallible<Label> {
        if self.sign("!") {
            return self
                .deeper(|p| p.label_one(relation))
                .map(|not| Label::Not(Box::new(not)));
        }
        if self.sign("%") {
            return Ok(Label::Any);
        }
        if self.sign("(") {
            let bar = std::mem::replace(&mut self.bar_ends, false);
            let inside = self.deeper(|p| p.label(relation))?;
            self.expect_sign(")", "after the names")?;
            self.bar_ends = bar;
            return Ok(inside);
        }
        let mut name = self.any_name(if relation {
            "a relation's name"
        } else {
            "a kind's name"
        })?;
        // `[:okf:links_to]`: a relation has one type, so this is one name.
        if relation && self.is_sign(0, ":") {
            self.at += 1;
            let rest = self.any_name("the rest of the name")?;
            name.text = format!("{}:{}", name.text, rest.text);
            name.span = name.span.to(rest.span);
        }
        Ok(Label::Name(name))
    }

    // ── expressions ────────────────────────────────────────────────────

    fn expr(&mut self) -> Fallible<Expr> {
        self.enter()?;
        let out = self.climb(OR)?;
        self.depth -= 1;
        Ok(out)
    }

    /// An expression whose operators bind at least as close as `loosest`.
    /// One function for all of them, so brackets in brackets take little of
    /// the stack. Operators that bind alike are one list from the left, so
    /// a long chain goes no deeper than a short one.
    fn climb(&mut self, loosest: u8) -> Fallible<Expr> {
        let start = self.here();
        let mut left = if loosest <= NOT && self.word("NOT") {
            self.enter()?;
            let inner = self.climb(NOT)?;
            self.depth -= 1;
            Expr {
                kind: Kind::Not(Box::new(inner)),
                span: self.since(start),
            }
        } else {
            self.unary()?
        };
        while let Some(level) = self.operator()?.filter(|level| *level >= loosest) {
            let start = left.span;
            let kind = match level {
                OR | XOR | AND => match self.joined(level, left)? {
                    Ok(kind) => kind,
                    Err(alone) => return Ok(alone),
                },
                COMPARE => {
                    let mut rest = Vec::new();
                    while let Some(cmp) = self.comparison() {
                        self.at += 1;
                        rest.push((cmp, self.climb(TEST)?));
                    }
                    Kind::Compare(Box::new(left), rest)
                }
                TEST => self.test(left)?,
                _ => {
                    let mut rest = Vec::new();
                    while let Some((_, op)) = self.arithmetic().filter(|(at, _)| *at == level) {
                        self.at += 1;
                        rest.push((op, self.climb(level + 1)?));
                    }
                    Kind::Arith(Box::new(left), rest)
                }
            };
            left = Expr {
                kind,
                span: self.since(start),
            };
        }
        Ok(left)
    }

    /// How close the operator that stands here binds.
    fn operator(&mut self) -> Fallible<Option<u8>> {
        if let Some((level, _)) = self.arithmetic() {
            return Ok(Some(level));
        }
        if self.comparison().is_some() {
            return Ok(Some(COMPARE));
        }
        if ["==", "!=", "&&"].iter().any(|sign| self.is_sign(0, sign)) {
            return Err(self.unexpected("a comparison"));
        }
        let not = self.is_word(0, "NOT")
            && (["IN", "CONTAINS", "STARTS", "ENDS"].iter()).any(|word| self.is_word(1, word));
        if self.is_sign(0, "=~") || not {
            return Ok(Some(TEST));
        }
        for (word, level) in [
            ("OR", OR),
            ("XOR", XOR),
            ("AND", AND),
            ("IN", TEST),
            ("STARTS", TEST),
            ("ENDS", TEST),
            ("CONTAINS", TEST),
            ("IS", TEST),
        ] {
            if self.stands(word) {
                return Ok(Some(level));
            }
        }
        Ok(None)
    }

    fn comparison(&self) -> Option<Cmp> {
        Some(match self.tok(0)? {
            Tok::Sign("=") => Cmp::Eq,
            Tok::Sign("<>") => Cmp::Ne,
            Tok::Sign("<") => Cmp::Lt,
            Tok::Sign("<=") => Cmp::Le,
            Tok::Sign(">") => Cmp::Gt,
            Tok::Sign(">=") => Cmp::Ge,
            _ => return None,
        })
    }

    fn arithmetic(&self) -> Option<(u8, Op)> {
        Some(match self.tok(0)? {
            Tok::Sign("+") => (SUM, Op::Add),
            Tok::Sign("-") => (SUM, Op::Sub),
            Tok::Sign("||") => (SUM, Op::Join),
            Tok::Sign("*") => (PRODUCT, Op::Mul),
            Tok::Sign("/") => (PRODUCT, Op::Div),
            Tok::Sign("%") => (PRODUCT, Op::Mod),
            Tok::Sign("^") => (POWER, Op::Pow),
            _ => return None,
        })
    }

    /// Conditions joined by one word, `left` the first; `left` itself again
    /// when that word is still being written.
    fn joined(&mut self, level: u8, left: Expr) -> Fallible<Result<Kind, Expr>> {
        let (word, make): (_, fn(Vec<Expr>) -> Kind) = match level {
            OR => ("OR", Kind::Or),
            XOR => ("XOR", Kind::Xor),
            _ => ("AND", Kind::And),
        };
        self.at += 1;
        // `OR` at the very end may still become `ORDER`.
        if self.given() && self.text.ends_with(|c: char| !c.is_whitespace()) {
            return Ok(Err(left));
        }
        let mut all = vec![left, self.climb(level + 1)?];
        while self.word(word) {
            all.push(self.climb(level + 1)?);
        }
        Ok(Ok(make(all)))
    }

    /// `IN`, `CONTAINS`, `IS NULL` and the like, which bind closer than a
    /// comparison and looser than `+`.
    fn test(&mut self, left: Expr) -> Fallible<Kind> {
        let start = left.span;
        if self.is_word(0, "NOT") {
            let word = self.tokens[self.at + 1].span;
            let (left, name) = (
                &self.text[start.start..start.end],
                &self.text[word.start..word.end],
            );
            let says = "`NOT` stands before the whole condition.";
            return Err(
                Problem::mistake(start.to(word), says).instead(format!("NOT {left} {name}"))
            );
        }
        if self.word("IS") {
            let not = self.word("NOT");
            self.expect_word("NULL", "after `IS`")?;
            return Ok(Kind::IsNull(Box::new(left), not));
        }
        let op = if self.word("IN") {
            None
        } else if self.word("STARTS") {
            self.expect_word("WITH", "after `STARTS`")?;
            Some(TextOp::StartsWith)
        } else if self.word("ENDS") {
            self.expect_word("WITH", "after `ENDS`")?;
            Some(TextOp::EndsWith)
        } else if self.word("CONTAINS") {
            Some(TextOp::Contains)
        } else {
            self.at += 1;
            Some(TextOp::Matches)
        };
        let right = Box::new(self.climb(SUM)?);
        Ok(match op {
            Some(op) => Kind::TextOp(op, Box::new(left), right),
            None => Kind::In(Box::new(left), right),
        })
    }

    fn unary(&mut self) -> Fallible<Expr> {
        let start = self.here();
        if self.sign("+") {
            return self.deeper(Self::unary);
        }
        if !self.sign("-") {
            return self.postfix();
        }
        if self.tok(0) == Some(&Tok::Int(i64::MIN)) {
            return Ok(Expr {
                kind: self.read(Kind::Int(i64::MIN)),
                span: self.since(start),
            });
        }
        let inner = self.deeper(Self::unary)?;
        let kind = match inner.kind {
            Kind::Int(n) if n != i64::MIN => Kind::Int(-n),
            // There is one zero, as in the graph.
            Kind::Float(n) => Kind::Float(0.0 - n),
            _ => Kind::Neg(Box::new(inner)),
        };
        Ok(Expr {
            kind,
            span: self.since(start),
        })
    }

    fn postfix(&mut self) -> Fallible<Expr> {
        let mut inner = self.atom()?;
        let start = inner.span;
        let depth = self.depth;
        loop {
            let kind = if self.sign(".") {
                let name = self.any_name("the name of a property")?;
                Kind::Prop(Box::new(inner), name)
            } else if self.sign("[") {
                self.subscript(inner)?
            } else if self.is_sign(0, ":")
                && (matches!(self.tok(1), None | Some(Tok::Word(_) | Tok::Quoted(_)))
                    || ["(", "!", "%"].iter().any(|s| self.is_sign(1, s)))
            {
                self.at += 1;
                Kind::Is(Box::new(inner), self.label(false)?)
            } else if self.is_sign(0, "{") && matches!(inner.kind, Kind::Var(_)) {
                self.at += 1;
                let Kind::Var(of) = inner.kind else {
                    break;
                };
                Kind::Projected {
                    of,
                    items: self.projected()?,
                }
            } else {
                break;
            };
            self.depth += 1;
            if self.depth > NESTING {
                return Err(Problem::mistake(self.here(), "This goes too deep."));
            }
            inner = Expr {
                kind,
                span: self.since(start),
            };
        }
        self.depth = depth;
        Ok(inner)
    }

    fn subscript(&mut self, of: Expr) -> Fallible<Kind> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let of = Box::new(of);
        let from = if self.is_sign(0, "..") {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        let kind = match (self.sign(".."), from) {
            (false, Some(at)) => Kind::Index(of, at),
            (_, from) => {
                let to = if self.is_sign(0, "]") {
                    None
                } else {
                    Some(Box::new(self.expr()?))
                };
                Kind::Slice(of, from, to)
            }
        };
        self.expect_sign("]", "after the place in the list")?;
        self.bar_ends = bar;
        Ok(kind)
    }

    /// `n {.title, .*, folder: f.title, other}`, its `{` read.
    fn projected(&mut self) -> Fallible<Vec<Projected>> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let mut items = Vec::new();
        if !self.sign("}") {
            loop {
                if self.sign(".") {
                    items.push(if self.sign("*") {
                        Projected::All
                    } else {
                        Projected::Key(self.any_name("the name of a property")?)
                    });
                } else {
                    let name = self.any_name("a property, such as `.title`,")?;
                    let value = if self.sign(":") || self.given() {
                        self.expr()?
                    } else {
                        Expr {
                            kind: Kind::Var(name.clone()),
                            span: name.span,
                        }
                    };
                    items.push(Projected::Value(name, value));
                }
                if !self.sign(",") {
                    break;
                }
            }
            self.expect_sign("}", "after the properties")?;
        }
        self.bar_ends = bar;
        Ok(items)
    }

    fn atom(&mut self) -> Fallible<Expr> {
        let start = self.here();
        if self.given() {
            return Ok(Expr {
                kind: Kind::Missing,
                span: start,
            });
        }
        let kind = match self.tok(0).cloned() {
            Some(Tok::Int(i64::MIN)) => {
                return Err(Problem::mistake(start, "This number is too large."))
            }
            Some(Tok::Int(n)) => self.read(Kind::Int(n)),
            Some(Tok::Float(n)) => self.read(Kind::Float(n)),
            Some(Tok::Text(text)) => self.read(Kind::Text(text)),
            Some(Tok::Param(name)) => self.read(Kind::Param(name)),
            Some(Tok::Quoted(text)) => self.read(Kind::Var(Name { text, span: start })),
            Some(Tok::Sign("(")) if self.pattern_ahead(0) => {
                let (first, rest) = self.chain()?;
                if rest.is_empty() && !self.given() {
                    return Err(self.unexpected("a relation, such as `-->`,"));
                }
                let span = self.since(start);
                let pattern = Pattern {
                    name: None,
                    shortest: None,
                    first,
                    rest,
                    span,
                };
                Kind::Pattern(Box::new(matches_of(pattern, None, None)))
            }
            Some(Tok::Sign("(")) => {
                self.at += 1;
                let bar = std::mem::replace(&mut self.bar_ends, false);
                let inner = self.expr()?;
                self.expect_sign(")", "after the value")?;
                self.bar_ends = bar;
                return Ok(Expr {
                    kind: inner.kind,
                    span: self.since(start),
                });
            }
            Some(Tok::Sign("[")) => {
                self.at += 1;
                self.bracket()?
            }
            Some(Tok::Sign("{")) => {
                self.at += 1;
                Kind::Map(self.members()?)
            }
            Some(Tok::Word(word)) => self.named(&word, start)?,
            _ => return Err(self.unexpected("a value")),
        };
        Ok(Expr {
            kind,
            span: self.since(start),
        })
    }

    fn read(&mut self, kind: Kind) -> Kind {
        self.at += 1;
        kind
    }

    /// What stands behind the names of kinds that begin `ahead`, as in
    /// `File`, `!(File|Folder)` and `File:Draft`.
    fn past_label(&self, ahead: usize) -> usize {
        let (mut at, mut open) = (ahead, 0usize);
        loop {
            while self.is_sign(at, "!") || self.is_sign(at, "(") {
                open += usize::from(self.is_sign(at, "("));
                at += 1;
            }
            at += 1; // A name, or `%`.
            while open > 0 && self.is_sign(at, ")") {
                open -= 1;
                at += 1;
            }
            if !["|", "&", ":", "|:"]
                .iter()
                .any(|sign| self.is_sign(at, sign))
            {
                return at;
            }
            at += 1;
        }
    }

    /// Whether the bracket `ahead` opens a node of a pattern: what follows
    /// its closing bracket is a relation, or nothing else can be read so.
    fn pattern_ahead(&self, ahead: usize) -> bool {
        if !self.is_sign(ahead, "(") {
            return false;
        }
        let opens = match self.tok(ahead + 1) {
            Some(Tok::Word(_) | Tok::Quoted(_)) => true,
            Some(Tok::Sign(sign)) => matches!(*sign, ")" | ":" | "{"),
            _ => false,
        };
        if !opens {
            return false;
        }
        if self.is_sign(ahead + 1, ")") || self.is_sign(ahead + 1, ":") {
            return true;
        }
        // `(n:File {`: a condition on a kind has no properties.
        if self.is_sign(ahead + 2, ":") && self.is_sign(self.past_label(ahead + 3), "{") {
            return true;
        }
        let mut open = 0usize;
        let mut at = ahead;
        while let Some(tok) = self.tok(at) {
            match tok {
                Tok::Sign("(" | "[" | "{") => open += 1,
                Tok::Sign(")" | "]" | "}") => {
                    open = open.saturating_sub(1);
                    if open == 0 {
                        break;
                    }
                }
                _ => {}
            }
            at += 1;
        }
        let glued = |i: usize| {
            matches!(
                (self.tokens.get(self.at + i), self.tokens.get(self.at + i + 1)),
                (Some(a), Some(b)) if a.span.end == b.span.start
            )
        };
        let after = at + 1;
        // `(a)-[`, `(a)--(` and `(a)-->`; `(a) - -1` counts.
        (self.is_sign(after, "-")
            && (self.is_sign(after + 1, "[")
                || (self.is_sign(after + 1, "-")
                    && glued(after)
                    && (self.tok(after + 2).is_none()
                        || self.is_sign(after + 2, "(")
                        || self.is_sign(after + 2, ">")))))
            || (self.is_sign(after, "<")
                && self.is_sign(after + 1, "-")
                && (self.is_sign(after + 2, "[") || self.is_sign(after + 2, "-")))
    }

    /// `[`: a list, a list made from another, or one made from a pattern.
    fn bracket(&mut self) -> Fallible<Kind> {
        let outer = std::mem::replace(&mut self.bar_ends, false);
        let named = matches!(self.tok(0), Some(Tok::Word(_) | Tok::Quoted(_)));
        if self.patient && named && (self.tok(1).is_none() || self.is_sign(1, "=")) {
            // `[x` may become `[x IN …]`, and `[p = (` a pattern's list.
            self.at = self.tokens.len();
            return Ok(Kind::Missing);
        }
        let kind = if named && self.is_word(1, "IN") {
            let name = self.new_name("a name")?;
            self.at += 1;
            self.bar_ends = true;
            let list = Box::new(self.expr()?);
            let filter = self.filter()?.map(Box::new);
            self.bar_ends = false;
            let map = if self.sign("|") {
                Some(Box::new(self.expr()?))
            } else {
                None
            };
            Kind::ListOf {
                name,
                list,
                filter,
                map,
            }
        } else if self.pattern_ahead(0) || (named && self.is_sign(1, "=") && self.pattern_ahead(2))
        {
            let pattern = self.pattern()?;
            self.bar_ends = true;
            let filter = self.filter()?;
            self.bar_ends = false;
            self.expect_sign("|", "and what to take from each match")?;
            let taken = self.expr()?;
            Kind::Sub(
                Ask::Collect,
                Box::new(matches_of(pattern, filter, Some(taken))),
            )
        } else {
            let mut items = Vec::new();
            if !self.is_sign(0, "]") {
                loop {
                    items.push(self.expr()?);
                    if !self.sign(",") {
                        break;
                    }
                }
            }
            Kind::List(items)
        };
        self.expect_sign("]", "at the end of the list")?;
        self.bar_ends = outer;
        Ok(kind)
    }

    /// A word where a value stands: a constant, `CASE`, a function, a
    /// subquery or a variable.
    fn named(&mut self, word: &str, start: Span) -> Fallible<Kind> {
        let is = |other: &str| word.eq_ignore_ascii_case(other);
        for word in ["CASE", "TRUE", "FALSE", "NULL", "EXISTS", "COLLECT"] {
            self.half |= self.begins(word);
        }
        if self.is_sign(1, "{") {
            for (name, ask) in [
                ("EXISTS", Ask::Exists),
                ("COUNT", Ask::Count),
                ("COLLECT", Ask::Collect),
            ] {
                if is(name) {
                    self.at += 2;
                    return self.inside(ask);
                }
            }
        }
        if self.is_sign(1, "(") {
            for (name, quant) in [
                ("ALL", Quant::All),
                ("ANY", Quant::Any),
                ("NONE", Quant::None),
                ("SINGLE", Quant::Single),
            ] {
                if is(name) {
                    self.at += 2;
                    return self.quantified(quant);
                }
            }
            if is("REDUCE") {
                self.at += 2;
                return self.reduce();
            }
            if is("COUNT") && self.is_sign(2, "*") {
                self.at += 3;
                self.expect_sign(")", "after `count(*`")?;
                return Ok(Kind::CountStar);
            }
            if is("shortestPath") || is("allShortestPaths") {
                return Err(Problem::mistake(
                    start,
                    format!("`{word}` is part of a pattern: `MATCH p = {word}((a)-[*]-(b))`."),
                ));
            }
        }
        if !self.taken.iter().any(|t| t == word) {
            if is("CASE") {
                self.at += 1;
                return self.case();
            }
            for (name, kind) in [
                ("TRUE", Kind::Bool(true)),
                ("FALSE", Kind::Bool(false)),
                ("NULL", Kind::Null),
            ] {
                if is(name) {
                    return Ok(self.read(kind));
                }
            }
            if reserved(word) {
                // `is` may still become `isEmpty(…)`, and `in` a name the
                // query has given, such as `inside`.
                let begins = |name: &str| {
                    name.len() > word.len()
                        && name
                            .get(..word.len())
                            .is_some_and(|start| start.eq_ignore_ascii_case(word))
                };
                let named = |token: &Token| match &token.tok {
                    Tok::Word(name) => begins(name),
                    _ => false,
                };
                if self.tok(1).is_none()
                    && start.end == self.text.len()
                    && (functions().any(|f| begins(f.name)) || self.tokens.iter().any(named))
                {
                    return Err(Problem::unfinished(start.end, "The query is not finished."));
                }
                return Err(self.unexpected("a value"));
            }
        }
        // `duration.between(…)`: words joined by dots before a bracket.
        let mut parts = 0;
        while self.is_sign(parts + 1, ".") && matches!(self.tok(parts + 2), Some(Tok::Word(_))) {
            parts += 2;
        }
        if !self.is_sign(parts + 1, "(") {
            return Ok(self.read(Kind::Var(Name {
                text: word.to_owned(),
                span: start,
            })));
        }
        let name = self.dotted("a function's name")?;
        self.at += 1;
        let distinct = self.word("DISTINCT");
        Ok(Kind::Call {
            name,
            distinct,
            args: self.args()?,
        })
    }

    /// The body of `EXISTS { … }`: a pattern, or a query.
    fn inside(&mut self, ask: Ask) -> Fallible<Kind> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let start = self.here();
        let bare = self.is_sign(0, "(")
            || (self.is_sign(1, "=") && matches!(self.tok(0), Some(Tok::Word(_))));
        let query = if bare && ask != Ask::Collect {
            Query {
                parts: vec![vec![self.deeper(|p| p.matching(false, start))?]],
                all: false,
            }
        } else {
            self.deeper(|p| p.query(Some(ask)))?
        };
        self.expect_sign("}", "at the end of the query inside")?;
        self.bar_ends = bar;
        Ok(Kind::Sub(ask, Box::new(query)))
    }

    fn quantified(&mut self, quant: Quant) -> Fallible<Kind> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let name = self.new_name("a name for each of the list's things")?;
        self.expect_word("IN", "and a list")?;
        let list = Box::new(self.expr()?);
        self.expect_word("WHERE", "and a condition")?;
        let filter = Box::new(self.expr()?);
        self.expect_sign(")", "after the condition")?;
        self.bar_ends = bar;
        Ok(Kind::Quant {
            quant,
            name,
            list,
            filter,
        })
    }

    fn reduce(&mut self) -> Fallible<Kind> {
        let bar = std::mem::replace(&mut self.bar_ends, false);
        let sum = self.new_name("a name for the running value")?;
        self.expect_sign("=", "and the value to begin with")?;
        let init = Box::new(self.expr()?);
        self.expect_sign(",", "after the first value")?;
        let name = self.new_name("a name for each of the list's things")?;
        self.expect_word("IN", "and a list")?;
        self.bar_ends = true;
        let list = Box::new(self.expr()?);
        self.bar_ends = false;
        self.expect_sign("|", "and what each step makes")?;
        let step = Box::new(self.expr()?);
        self.expect_sign(")", "at the end of `reduce`")?;
        self.bar_ends = bar;
        Ok(Kind::Reduce {
            sum,
            init,
            name,
            list,
            step,
        })
    }

    fn case(&mut self) -> Fallible<Kind> {
        self.half |= self.begins("WHEN");
        let of = if self.is_word(0, "WHEN") || self.given() {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        let mut arms = Vec::new();
        while self.word("WHEN") {
            let when = self.expr()?;
            self.expect_word("THEN", "after the condition")?;
            arms.push((when, self.expr()?));
        }
        if arms.is_empty() && !self.given() {
            return Err(self.unexpected("`WHEN`"));
        }
        let other = if self.word("ELSE") {
            Some(Box::new(self.expr()?))
        } else {
            None
        };
        self.expect_word("END", "at the end of `CASE`")?;
        Ok(Kind::Case { of, arms, other })
    }
}
