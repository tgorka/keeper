//! The one reading of words: the index, a question and the marks in a
//! passage all take a text apart here, so what one finds the others see.
//!
//! A word is a run of letters and digits, in lower case, without its
//! diacritics; the letters Unicode does not decompose (`ł`, `ø`, `đ`, `æ`,
//! `ß`) are folded by hand, so `lodz` is `Łódź`.
//!
//! In source code a name is several words written as one, and each of them
//! begins with a capital: those are told too ([`each_part`]), beside the name.

use std::ops::Range;
use std::sync::LazyLock;

use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// The bytes of a word kept: what runs on past them (a hash, base64) is
/// told apart by its beginning.
const LONGEST: usize = 64;

/// The letters of Europe's languages past ASCII, each folded; empty for what
/// is no letter. Looked up, since folding one by Unicode's tables costs more
/// than the rest of a word.
static LATIN: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0x80..LATIN_END)
        .map(|code| match char::from_u32(code) {
            Some(c) if c.is_alphanumeric() => {
                let mut folded = String::new();
                fold(c, &mut folded);
                folded
            }
            _ => String::new(),
        })
        .collect()
});
const LATIN_END: u32 = 0x250;

/// Calls `each` with every word of `text`: where it stands, and itself
/// folded.
pub fn each_word(text: &str, mut each: impl FnMut(Range<usize>, &str)) {
    each_word_of(text, &[true; 256], |_, place, word| each(place, word));
}

/// Calls `each` with the words of `text` that begin with a byte of `begins`:
/// which word of the text it is, where it stands, and itself folded. How many
/// words there are in all.
///
/// A ranking reads megabytes for a question of three words, so what is ASCII
/// is told by its byte alone, and a word nobody looks for is passed over
/// without folding it.
pub fn each_word_of(
    text: &str,
    begins: &[bool],
    mut each: impl FnMut(usize, Range<usize>, &str),
) -> usize {
    let bytes = text.as_bytes();
    let latin = LATIN.as_slice();
    let mut word = String::with_capacity(LONGEST);
    let mut count = 0;
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        let start = at;
        word.clear();
        if byte.is_ascii() {
            at += 1;
            if !byte.is_ascii_alphanumeric() {
                continue;
            }
            let first = byte.to_ascii_lowercase();
            if !begins.get(usize::from(first)).is_some_and(|wanted| *wanted) {
                at = end_of_word(text, at, latin);
                count += 1;
                continue;
            }
            word.push(first as char);
        } else {
            let (letter, length) = past_ascii(text, at, latin);
            at += length;
            letter.fold_into(&mut word);
        }
        let Some(first) = word.as_bytes().first() else {
            // A sign past ASCII, or a mark with nothing under it.
            continue;
        };
        let wanted = begins
            .get(usize::from(*first))
            .is_some_and(|wanted| *wanted);
        if !wanted {
            at = end_of_word(text, at, latin);
            count += 1;
            continue;
        }
        while let Some(byte) = bytes.get(at) {
            let folding = word.len() < LONGEST;
            if byte.is_ascii() {
                if !byte.is_ascii_alphanumeric() {
                    break;
                }
                at += 1;
                if folding {
                    word.push(byte.to_ascii_lowercase() as char);
                }
                continue;
            }
            let (letter, length) = past_ascii(text, at, latin);
            if letter == Letter::No {
                break;
            }
            at += length;
            if folding {
                letter.fold_into(&mut word);
            }
        }
        each(count, start..at, &word);
        count += 1;
    }
    count
}

/// Where the word that goes on at `at` ends.
fn end_of_word(text: &str, mut at: usize, latin: &[String]) -> usize {
    while let Some(byte) = text.as_bytes().get(at) {
        if byte.is_ascii_alphanumeric() {
            at += 1;
            continue;
        }
        if byte.is_ascii() {
            break;
        }
        let (letter, length) = past_ascii(text, at, latin);
        if letter == Letter::No {
            break;
        }
        at += length;
    }
    at
}

/// Whether `c` is not seen and parts no word: a soft hyphen, a joiner.
pub fn silent(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}'
    )
}

/// What a character past ASCII is to a word.
#[derive(PartialEq)]
enum Letter<'a> {
    No,
    Folded(&'a str),
    /// It stands on the letter before it, or is not seen.
    Mark,
    Other(char),
}

impl Letter<'_> {
    fn fold_into(self, word: &mut String) {
        match self {
            Self::Folded(folded) => word.push_str(folded),
            Self::Other(c) => fold(c, word),
            Self::No | Self::Mark => {}
        }
    }
}

/// The character at `at`, which is past ASCII, and its bytes.
fn past_ascii<'a>(text: &str, at: usize, latin: &'a [String]) -> (Letter<'a>, usize) {
    // Two bytes, and one of Europe's letters: nearly all there are.
    if let Some([first @ 0xc3..=0xc9, second]) = text.as_bytes().get(at..at + 2) {
        let place = usize::from(first & 0x1f) << 6 | usize::from(second & 0x3f);
        if let Some(folded) = place.checked_sub(0x80).and_then(|place| latin.get(place)) {
            return match folded.is_empty() {
                true => (Letter::No, 2),
                false => (Letter::Folded(folded), 2),
            };
        }
    }
    let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) else {
        return (Letter::No, 1);
    };
    let letter = match latin.get((c as usize).wrapping_sub(0x80)) {
        _ if silent(c) => Letter::Mark,
        Some(folded) if folded.is_empty() => Letter::No,
        Some(folded) => Letter::Folded(folded),
        None if is_combining_mark(c) => Letter::Mark,
        None if c.is_alphanumeric() => Letter::Other(c),
        None => Letter::No,
    };
    (letter, c.len_utf8())
}

/// Appends `c`, no ASCII letter, folded.
fn fold(c: char, word: &mut String) {
    for c in c.to_lowercase().nfd().filter(|c| !is_combining_mark(*c)) {
        match c {
            'ł' => word.push('l'),
            'ø' => word.push('o'),
            'đ' | 'ð' => word.push('d'),
            'ı' => word.push('i'),
            'ſ' => word.push('s'),
            'ς' => word.push('σ'),
            'æ' => word.push_str("ae"),
            'œ' => word.push_str("oe"),
            'ß' => word.push_str("ss"),
            'þ' => word.push_str("th"),
            c => word.push(c),
        }
    }
}

/// The words of `text`, folded, a space between: what FTS5 is given, so its
/// own tokenizer has only spaces left to find.
pub fn folded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    each_word(text, |_, word| {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    });
    out
}

/// What stands between two names in [`folded_parts`]: a word of its own to
/// FTS5, so the words of two names never stand side by side.
const APART: &str = " \u{e000} ";

/// The words the names of `text` are made of, folded: what source code is found
/// by beside the names themselves.
pub fn folded_parts(text: &str) -> String {
    let mut out = String::new();
    each_name_of(text, &[true; 256], |words, place| {
        if words.len() < 2 {
            return;
        }
        let mut between = APART;
        each_part(text.get(place).unwrap_or_default(), |_, word| {
            if !out.is_empty() {
                out.push_str(between);
            }
            between = " ";
            out.push_str(word);
        });
    });
    out
}

/// Calls `each` with the names of `text`, its words as [`each_word`] tells them,
/// of which a word begins with a byte of `begins`, and with some others: which
/// words of the text those of it are, and where it stands. How many words there
/// are in all.
///
/// Source code is read a megabyte at a time for a question, and nearly no name
/// in it has a word of the question's.
pub fn each_name_of(
    text: &str,
    begins: &[bool],
    mut each: impl FnMut(Range<usize>, Range<usize>),
) -> usize {
    let bytes = text.as_bytes();
    let latin = LATIN.as_slice();
    let wants = |byte: u8| {
        let begins = begins.get(usize::from(byte.to_ascii_lowercase()));
        begins.is_some_and(|wanted| *wanted)
    };
    let (mut count, mut at) = (0, 0);
    while let Some(first) = bytes.get(at) {
        let start = at;
        let mut ascii = first.is_ascii();
        if ascii {
            at += 1;
            if !first.is_ascii_alphanumeric() {
                continue;
            }
        } else {
            let (letter, length) = past_ascii(text, at, latin);
            at += length;
            if matches!(letter, Letter::No | Letter::Mark) {
                continue;
            }
        }
        let (mut words, mut wanted, mut capital) = (1, wants(*first), first.is_ascii_uppercase());
        while let Some(byte) = bytes.get(at) {
            if byte.is_ascii_alphanumeric() {
                let before = std::mem::replace(&mut capital, byte.is_ascii_uppercase());
                if capital && (!before || small_after(bytes, at)) {
                    words += 1;
                    wanted |= wants(*byte);
                }
                at += 1;
                continue;
            }
            if byte.is_ascii() {
                break;
            }
            let (letter, length) = past_ascii(text, at, latin);
            if letter == Letter::No {
                break;
            }
            ascii = false;
            at += length;
        }
        if !ascii {
            // Its capitals are not told by their bytes.
            words = 0;
            each_part(text.get(start..at).unwrap_or_default(), |_, _| words += 1);
            (words, wanted) = (words.max(1), true);
        }
        if wanted {
            each(count..count + words, start..at);
        }
        count += words;
    }
    count
}

/// Whether a small letter follows the capital at `at` and is not alone, as
/// [`plural`] has it.
fn small_after(bytes: &[u8], at: usize) -> bool {
    let small = |at| bytes.get(at).is_some_and(u8::is_ascii_lowercase);
    small(at + 1) && (bytes.get(at + 1) != Some(&b's') || small(at + 2))
}

/// Calls `each` with the words the name `name` is made of, one after another:
/// where each stands in it, and itself folded. With none where it is one word.
///
/// A word begins with a capital after a small letter or a digit, and with the
/// last capital of several: `HTTPServer` is `http` and `server`. An `s` alone
/// after them is theirs: `userIDs` is `user` and `ids`.
pub fn each_part(name: &str, mut each: impl FnMut(Range<usize>, &str)) {
    let capital = |b: u8| b.is_ascii_uppercase() || !b.is_ascii();
    if !name.bytes().skip(1).any(capital) {
        return;
    }
    let letters = name.char_indices();
    let letters = letters.filter(|(_, c)| !is_combining_mark(*c) && !silent(*c));
    let mut letters = letters.peekable();
    let mut word = String::new();
    let mut tell = |place: Range<usize>| {
        let part = &name[place.clone()];
        word.clear();
        match part.is_ascii() {
            true => word.extend(part.chars().take(LONGEST).map(|c| c.to_ascii_lowercase())),
            false => word.push_str(&folded(part)),
        }
        each(place, &word);
    };
    let (mut start, mut before) = (0, None::<char>);
    while let Some((at, letter)) = letters.next() {
        let next = letters.peek().map_or("", |(next, _)| &name[*next..]);
        let begins = before.is_some_and(|before| {
            letter.is_uppercase()
                && (!before.is_uppercase() || next.starts_with(char::is_lowercase) && !plural(next))
        });
        if begins {
            tell(start..at);
            start = at;
        }
        before = Some(letter);
    }
    if start > 0 {
        tell(start..name.len());
    }
}

/// Whether what follows a capital is an `s` with no word of its own.
fn plural(rest: &str) -> bool {
    let mut letters = rest.chars();
    letters.next() == Some('s') && !letters.next().is_some_and(char::is_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_lose_case_diacritics_and_the_letters_unicode_keeps_whole() {
        assert_eq!(folded("Łódź — UMOWA_najmu.md"), "lodz umowa najmu md");
        assert_eq!(
            folded("Straße, Ærø & Đakovo; œuvre"),
            "strasse aero dakovo oeuvre"
        );
        // Written decomposed, it is the same word.
        assert_eq!(folded("Ło\u{301}dz\u{301}"), "lodz");
        assert_eq!(folded("İstanbul ΟΔΟΣ"), "istanbul οδοσ");
        assert_eq!(folded("umo\u{ad}wa na\u{200b}jmu"), "umowa najmu");
        assert_eq!(folded("  \u{301} … ! \u{ad} "), "");
    }

    #[test]
    fn a_word_knows_where_it_stands() {
        let text = "w Ło\u{301}dzi, 3 maja";
        let mut found = Vec::new();
        each_word(text, |place, word| {
            found.push((text[place].to_owned(), word.to_owned()));
        });
        let words = [
            ("w", "w"),
            ("Ło\u{301}dzi", "lodzi"),
            ("3", "3"),
            ("maja", "maja"),
        ];
        assert_eq!(found, words.map(|(a, b)| (a.to_owned(), b.to_owned())));
    }

    #[test]
    fn an_endless_word_is_told_by_its_beginning() {
        let mut found = Vec::new();
        each_word(&"a".repeat(10_000), |place, word| {
            found.push((place, word.len()));
        });
        assert_eq!(found, [(0..10_000, LONGEST)]);
    }

    #[test]
    fn a_name_is_cut_where_a_capital_begins_a_word() {
        let parts = |name: &str| {
            let mut parts = Vec::new();
            each_part(name, |place, word| {
                parts.push(format!("{}:{word}", &name[place]));
            });
            parts.join(" ")
        };
        for (name, cut) in [
            ("parseDate", "parse:parse Date:date"),
            ("ParseDate", "Parse:parse Date:date"),
            ("HTTPServer2Go", "HTTP:http Server2:server2 Go:go"),
            ("sha256Sum", "sha256:sha256 Sum:sum"),
            ("userIDs", "user:user IDs:ids"),
            ("imageURLsOf", "image:image URLs:urls Of:of"),
            ("pobierzŁódź", "pobierz:pobierz Łódź:lodz"),
            ("aO\u{301}k", "a:a O\u{301}k:ok"),
            ("parsedate", ""),
            ("Parsedate", ""),
            ("PARSE", ""),
            ("łódź", ""),
            ("", ""),
        ] {
            assert_eq!(parts(name), cut, "{name}");
        }
    }

    /// The quick look at source code counts the words as those who read them do.
    #[test]
    fn a_quick_look_tells_the_same_names() {
        let text = "let userIDs = HTTPServer.parseDate(sha256Sum, theÉtat) — ŁódźDom; IDs_x IDsOf \
                    ab\u{ad}C É \u{301} aBC x IDst pobierzŁ";
        let mut told = Vec::new();
        let count = each_name_of(text, &[true; 256], |words, place| told.push((words, place)));
        let (mut names, mut next) = (Vec::new(), 0);
        each_word(text, |place, _| {
            let mut words = 0;
            each_part(&text[place.clone()], |_, _| words += 1);
            let first = next;
            next += words.max(1);
            names.push((first..next, place));
        });
        assert_eq!(told, names);
        assert_eq!(count, next);

        let mut begins = [false; 256];
        begins[usize::from(b'd')] = true;
        let mut told = Vec::new();
        let text = "a parseDate; dog DOG nod";
        each_name_of(text, &begins, |_, place| told.push(&text[place]));
        assert_eq!(told, ["parseDate", "dog", "DOG"]);
    }

    #[test]
    fn the_words_of_two_names_never_stand_side_by_side() {
        assert_eq!(
            folded_parts("let parseDate = get_theText(a);"),
            "parse date \u{e000} the text"
        );
        assert_eq!(folded_parts("let parse_date = 1;"), "");
    }
}
