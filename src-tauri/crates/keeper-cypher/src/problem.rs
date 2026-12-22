//! What is wrong with a query: one sentence, the exact words, and what was
//! probably meant.

use std::fmt;

/// A range of the query's text, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    #[must_use]
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// From the start of this one to the end of `other`.
    #[must_use]
    pub fn to(self, other: Self) -> Self {
        Self::new(self.start, other.end.max(self.start))
    }
}

/// What kind of trouble a [`Problem`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The text so far is right and only goes on.
    Unfinished,
    /// The query is wrong, or meets a value it cannot work with.
    Mistake,
    /// The query was stopped: one of its limits, or the caller.
    Limit,
}

/// Why a query has no answer.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct Problem {
    /// One sentence for the person who wrote the query.
    pub message: String,
    /// The words at fault; an empty range at the end when something is
    /// missing there.
    pub span: Span,
    pub cause: Cause,
    /// What to put in place of those words.
    pub replacement: Option<String>,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// A result whose error is boxed: values are small and problems are rare.
pub type Fallible<T> = Result<T, Box<Problem>>;

impl Problem {
    pub(crate) fn mistake(span: Span, message: impl Into<String>) -> Box<Self> {
        Box::new(Self {
            message: message.into(),
            span,
            cause: Cause::Mistake,
            replacement: None,
        })
    }

    pub(crate) fn unfinished(end: usize, message: impl Into<String>) -> Box<Self> {
        Box::new(Self {
            message: message.into(),
            span: Span::new(end, end),
            cause: Cause::Unfinished,
            replacement: None,
        })
    }

    pub(crate) fn limit(span: Span, message: impl Into<String>) -> Box<Self> {
        Box::new(Self {
            message: message.into(),
            span,
            cause: Cause::Limit,
            replacement: None,
        })
    }

    /// A limit met by nobody's words in particular belongs to the clause
    /// that brings the rows.
    pub(crate) fn met_at(mut self: Box<Self>, span: Span) -> Box<Self> {
        if self.cause == Cause::Limit && self.span == Span::default() {
            self.span = span;
        }
        self
    }

    pub(crate) fn instead(mut self: Box<Self>, replacement: impl Into<String>) -> Box<Self> {
        self.replacement = Some(replacement.into());
        self
    }

    /// The range in UTF-16 units of `text`, as an editor counts.
    #[must_use]
    pub fn utf16(&self, text: &str) -> (u32, u32) {
        (utf16(text, self.span.start), utf16(text, self.span.end))
    }
}

/// How many UTF-16 units of `text` stand before `byte`.
#[must_use]
pub fn utf16(text: &str, byte: usize) -> u32 {
    let units = text
        .char_indices()
        .take_while(|(at, _)| *at < byte)
        .map(|(_, c)| c.len_utf16())
        .sum::<usize>();
    u32::try_from(units).unwrap_or(u32::MAX)
}
