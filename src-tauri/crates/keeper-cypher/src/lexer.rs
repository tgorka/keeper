//! Words, numbers, texts and signs of a query, each with its range.

use crate::problem::{Problem, Span};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok {
    /// A bare word: a clause word, a name, a function.
    Word(String),
    /// A name in backticks.
    Quoted(String),
    Text(String),
    Int(i64),
    Float(f64),
    /// `$name`.
    Param(String),
    Sign(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Span,
}

/// Longest first, so `<=` is never `<` and `=`. The arrows of a pattern are
/// put together by the parser: `a<-1` is a comparison.
const SIGNS: [&str; 32] = [
    "..", "<=", ">=", "<>", "=~", "||", "|:", "!=", "==", "&&", "(", ")", "[", "]", "{", "}", ",",
    ".", ":", ";", "|", "+", "-", "*", "/", "%", "^", "=", "<", ">", "!", "&",
];

pub(crate) fn starts_name(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

pub(crate) fn goes_on_name(c: char) -> bool {
    c.is_alphanumeric()
        || c == '_'
        || unicode_normalization::char::canonical_combining_class(c) != 0
}

struct Lexer<'t> {
    text: &'t str,
    at: usize,
}

/// The tokens of `text`, and what stopped the reading before its end.
pub(crate) fn lex(text: &str) -> (Vec<Token>, Option<Box<Problem>>) {
    let mut lexer = Lexer { text, at: 0 };
    let mut tokens = Vec::new();
    loop {
        match lexer.next() {
            Ok(Some(token)) => tokens.push(token),
            Ok(None) => return (tokens, None),
            Err(problem) => return (tokens, Some(problem)),
        }
    }
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn take_while(&mut self, want: impl Fn(char) -> bool) -> String {
        let taken: String = self.rest().chars().take_while(|c| want(*c)).collect();
        self.at += taken.len();
        taken
    }

    fn unfinished(&self, message: &str) -> Box<Problem> {
        Problem::unfinished(self.text.len(), message)
    }

    fn blanks(&mut self) -> Result<(), Box<Problem>> {
        loop {
            self.take_while(|c| c.is_whitespace() || c == '\u{feff}');
            if self.rest().starts_with("//") {
                self.take_while(|c| c != '\n');
            } else if self.rest().starts_with("/*") {
                match self.rest().find("*/") {
                    // `/*/` does not close itself.
                    Some(end) if end >= 2 => self.at += end + 2,
                    _ => match self.rest()[2..].find("*/") {
                        Some(end) => self.at += end + 4,
                        None => {
                            return Err(
                                self.unfinished("This comment is not closed: end it with `*/`.")
                            )
                        }
                    },
                }
            } else {
                return Ok(());
            }
        }
    }

    fn next(&mut self) -> Result<Option<Token>, Box<Problem>> {
        self.blanks()?;
        let start = self.at;
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        let tok = if starts_name(c) {
            Tok::Word(self.take_while(goes_on_name))
        } else if c.is_ascii_digit()
            || (c == '.' && self.rest()[1..].starts_with(|c: char| c.is_ascii_digit()))
        {
            self.number(start)?
        } else if c == '\'' || c == '"' {
            self.quoted_text(c)?
        } else if c == '`' {
            Tok::Quoted(self.quoted_name()?)
        } else if c == '$' {
            self.at += 1;
            match self.peek() {
                None => return Err(self.unfinished("A parameter needs a name after `$`.")),
                Some('`') => Tok::Param(self.quoted_name()?),
                Some(c) if goes_on_name(c) => Tok::Param(self.take_while(goes_on_name)),
                Some(_) => {
                    return Err(Problem::mistake(
                        Span::new(start, self.at),
                        "A parameter needs a name after `$`.",
                    ))
                }
            }
        } else if let Some(sign) = SIGNS.iter().find(|sign| self.rest().starts_with(**sign)) {
            self.at += sign.len();
            Tok::Sign(sign)
        } else {
            return Err(self.stranger(c));
        };
        Ok(Some(Token {
            tok,
            span: Span::new(start, self.at),
        }))
    }

    /// A sign Cypher does not know: most often what a phone or a word
    /// processor made of a plain one.
    fn stranger(&self, c: char) -> Box<Problem> {
        let start = self.at;
        let end = start + c.len_utf8();
        match c {
            '“' | '”' | '„' | '‘' | '’' | '‚' | '«' | '»' => {
                let closing = |c: char| matches!(c, '”' | '“' | '’' | '‘' | '»' | '«');
                match self.text[end..].char_indices().find(|(_, c)| closing(*c)) {
                    Some((length, close)) => {
                        let words = &self.text[end..end + length];
                        Problem::mistake(
                            Span::new(start, end + length + close.len_utf8()),
                            "Text is written between straight quotes.",
                        )
                        .instead(text_literal(words))
                    }
                    None => Problem::mistake(
                        Span::new(start, end),
                        "Text is written between straight quotes.",
                    )
                    .instead("'"),
                }
            }
            '–' | '—' | '−' => {
                Problem::mistake(Span::new(start, end), format!("`{c}` is not a minus."))
                    .instead("-")
            }
            '≠' => Problem::mistake(Span::new(start, end), "“Not equal” is written `<>`.")
                .instead("<>"),
            '≤' => {
                Problem::mistake(Span::new(start, end), "“At most” is written `<=`.").instead("<=")
            }
            '≥' => {
                Problem::mistake(Span::new(start, end), "“At least” is written `>=`.").instead(">=")
            }
            '→' => {
                Problem::mistake(Span::new(start, end), "An arrow is written `-->`.").instead("-->")
            }
            '←' => {
                Problem::mistake(Span::new(start, end), "An arrow is written `<--`.").instead("<--")
            }
            _ => Problem::mistake(
                Span::new(start, end),
                format!("`{c}` means nothing in Cypher."),
            ),
        }
    }

    fn number(&mut self, start: usize) -> Result<Tok, Box<Problem>> {
        for (prefix, radix, name) in [("0x", 16, "0x"), ("0X", 16, "0x"), ("0o", 8, "0o")] {
            if self.rest().starts_with(prefix) {
                self.at += 2;
                let digits = self.take_while(|c| c.is_ascii_alphanumeric() || c == '_');
                let span = Span::new(start, self.at);
                if digits.is_empty() && self.at == self.text.len() {
                    return Err(self.unfinished(&format!("A number goes on after `{name}`.")));
                }
                return u64::from_str_radix(&digits.replace('_', ""), radix)
                    .ok()
                    .and_then(whole)
                    .ok_or_else(|| {
                        Problem::mistake(span, format!("`{}` is not a number.", self.slice(span)))
                    });
            }
        }
        self.take_while(|c| c.is_ascii_digit() || c == '_');
        let mut real = false;
        // `1..3` is a range, not `1.` and `.3`.
        if self.rest().starts_with('.')
            && self.rest()[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            real = true;
            self.at += 1;
            self.take_while(|c| c.is_ascii_digit() || c == '_');
        }
        if self.rest().starts_with(['e', 'E']) {
            let after = &self.rest()[1..];
            let digits = after.strip_prefix(['+', '-']).unwrap_or(after);
            if digits.starts_with(|c: char| c.is_ascii_digit()) {
                real = true;
                self.at += 1 + after.len() - digits.len();
                self.take_while(|c| c.is_ascii_digit());
            }
        }
        let span = Span::new(start, self.at);
        let written = self.slice(span).replace('_', "");
        if real {
            written
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .map(Tok::Float)
        } else {
            written.parse().ok().and_then(whole)
        }
        .ok_or_else(|| {
            let says = format!("`{written}` is too large for a number.");
            // With a point after it, it is a number that has room.
            if span.end == self.text.len() && !real {
                self.unfinished(&says)
            } else {
                Problem::mistake(span, says)
            }
        })
    }

    fn slice(&self, span: Span) -> &str {
        &self.text[span.start..span.end]
    }

    fn quoted_text(&mut self, quote: char) -> Result<Tok, Box<Problem>> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let at = self.at;
            let Some(c) = self.peek() else {
                return Err(
                    self.unfinished(&format!("This text is not closed: end it with `{quote}`."))
                );
            };
            self.at += c.len_utf8();
            if c == quote {
                return Ok(Tok::Text(out));
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(escaped) = self.peek() else {
                return Err(self.unfinished("This text is not closed."));
            };
            self.at += escaped.len_utf8();
            out.push(match escaped {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                '\\' | '\'' | '"' | '`' => escaped,
                'u' => self.unicode(at, 4)?,
                'U' => self.unicode(at, 8)?,
                other => {
                    return Err(Problem::mistake(
                        Span::new(at, self.at),
                        format!(
                            "`\\{other}` stands for nothing: a backslash itself is written `\\\\`."
                        ),
                    )
                    .instead(format!("\\\\{other}")))
                }
            });
        }
    }

    /// `\u` and `\U`, with the second half of a pair where one is needed.
    fn unicode(&mut self, start: usize, digits: usize) -> Result<char, Box<Problem>> {
        let first = self.hex(start, digits)?;
        if let Some(c) = char::from_u32(first) {
            return Ok(c);
        }
        if (0xd800..0xdc00).contains(&first) && self.rest().starts_with("\\u") {
            self.at += 2;
            let second = self.hex(start, 4)?;
            if (0xdc00..0xe000).contains(&second) {
                let code = 0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                if let Some(c) = char::from_u32(code) {
                    return Ok(c);
                }
            }
        }
        Err(Problem::mistake(
            Span::new(start, self.at),
            "This is not a character's number.",
        ))
    }

    fn hex(&mut self, start: usize, digits: usize) -> Result<u32, Box<Problem>> {
        let found: String = self
            .rest()
            .chars()
            .take(digits)
            .take_while(char::is_ascii_hexdigit)
            .collect();
        self.at += found.len();
        if found.len() == digits {
            return Ok(u32::from_str_radix(&found, 16).unwrap_or(u32::MAX));
        }
        if self.at == self.text.len() {
            return Err(self.unfinished("This text is not closed."));
        }
        Err(Problem::mistake(
            Span::new(start, self.at),
            format!("A character's number has {digits} digits, 0 to 9 and a to f."),
        ))
    }

    /// The name between backticks; two together stand for one inside it.
    fn quoted_name(&mut self) -> Result<String, Box<Problem>> {
        let start = self.at;
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.unfinished("This name is not closed: end it with a backtick."));
            };
            self.at += c.len_utf8();
            if c != '`' {
                out.push(c);
            } else if self.peek() == Some('`') {
                self.at += 1;
                out.push('`');
            } else if out.is_empty() {
                return Err(Problem::mistake(
                    Span::new(start, self.at),
                    "There is no name between these backticks.",
                ));
            } else {
                return Ok(out);
            }
        }
    }
}

/// A whole number. The one that is only there with a minus is given with it:
/// the parser takes it no other way.
fn whole(n: u64) -> Option<Tok> {
    match i64::try_from(n) {
        Ok(n) => Some(Tok::Int(n)),
        Err(_) if n == i64::MIN.unsigned_abs() => Some(Tok::Int(i64::MIN)),
        Err(_) => None,
    }
}

/// `words` as a query writes a text.
#[must_use]
pub fn text_literal(words: &str) -> String {
    let mut out = String::with_capacity(words.len() + 2);
    out.push('\'');
    for c in words.chars() {
        match c {
            '\'' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// `name` as a query writes it: in backticks when it is anything but a plain
/// ASCII word. After `:` and `.` a clause word is a name too.
#[must_use]
pub fn name_literal(name: &str) -> String {
    let letter = |c: char| c.is_ascii_alphabetic() || c == '_';
    if name.starts_with(letter) && name.chars().all(|c| letter(c) || c.is_ascii_digit()) {
        name.to_owned()
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}
