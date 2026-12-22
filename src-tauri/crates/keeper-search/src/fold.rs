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
/// Folding is most of what reading a word costs, so a word nobody looks for
/// is only passed over.
pub fn each_word_of(
    text: &str,
    begins: &[bool],
    mut each: impl FnMut(usize, Range<usize>, &str),
) -> usize {
    let latin = &*LATIN;
    let mut word = String::with_capacity(LONGEST);
    let mut count = 0;
    // Where the word begins, and whether it is one looked for.
    let mut open: Option<(usize, bool)> = None;
    for (at, c) in text.char_indices() {
        let code = c as u32;
        let folding = word.len() < LONGEST && open.is_none_or(|(_, wanted)| wanted);
        let letter = if c.is_ascii() {
            if folding && c.is_ascii_alphanumeric() {
                word.push(c.to_ascii_lowercase());
            }
            c.is_ascii_alphanumeric()
        } else if code < LATIN_END {
            let folded = latin.get(code as usize - 0x80).map_or("", String::as_str);
            if folding {
                word.push_str(folded);
            }
            !folded.is_empty()
        } else if is_combining_mark(c) {
            // Part of the word it follows; alone it is nothing.
            open.is_some()
        } else {
            if folding && c.is_alphanumeric() {
                fold(c, &mut word);
            }
            c.is_alphanumeric()
        };
        match open {
            None if letter => {
                let first = word.as_bytes().first();
                let wanted = first
                    .and_then(|first| begins.get(usize::from(*first)))
                    .is_some_and(|wanted| *wanted);
                open = Some((at, wanted));
            }
            Some((start, wanted)) if !letter => {
                if wanted {
                    each(count, start..at, &word);
                }
                word.clear();
                count += 1;
                open = None;
            }
            _ => {}
        }
    }
    if let Some((start, wanted)) = open {
        if wanted {
            each(count, start..text.len(), &word);
        }
        count += 1;
    }
    count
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
        assert_eq!(folded("  \u{301} … !"), "");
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
