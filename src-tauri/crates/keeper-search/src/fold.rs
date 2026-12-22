//! The one reading of words: the index, a question and the marks in a
//! passage all take a text apart here, so what one finds the others see.
//!
//! A word is a run of letters and digits, in lower case, without its
//! diacritics; the letters Unicode does not decompose (`ł`, `ø`, `đ`, `æ`,
//! `ß`) are folded by hand, so `lodz` is `Łódź`.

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
}
