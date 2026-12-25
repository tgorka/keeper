//! The slash command of a thing the person saved on the river map (MW/AD-3): how
//! one is made of a title, and what one may be. The window makes them the same
//! way for the moment an answer takes (`src/lib/places/command-name.ts`); both are
//! held to `journey-command-vectors.json`.

use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// The characters of a command, without its slash.
pub const COMMAND_MAX: usize = 40;

/// What a title without one usable letter is called.
const NAMELESS: &str = "saved";

/// Whether `name` can be a command: small letters from a to z, digits and dashes,
/// beginning with a letter or a digit.
#[must_use]
pub fn admits(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    name.len() <= COMMAND_MAX
        && name.bytes().next().is_some_and(plain)
        && name.bytes().all(|byte| plain(byte) || byte == b'-')
}

/// The command `title` makes: its letters without their accents, in small letters,
/// and one dash for all that stands between them.
#[must_use]
pub fn command_of(title: &str) -> String {
    let mut name = String::new();
    let mut gap = false;
    let mut put = |letter: char| {
        if letter.is_ascii_alphanumeric() {
            if gap && !name.is_empty() {
                name.push('-');
            }
            gap = false;
            name.push(letter.to_ascii_lowercase());
        } else {
            gap = true;
        }
    };
    for letter in title.nfd().filter(|letter| !is_combining_mark(*letter)) {
        match whole(letter) {
            Some(letters) => letters.chars().for_each(&mut put),
            None => put(letter),
        }
    }
    let name = cut(&name, COMMAND_MAX);
    if name.is_empty() {
        NAMELESS.to_owned()
    } else {
        name.to_owned()
    }
}

/// Letters that are no letter with an accent, as they are written without them.
fn whole(letter: char) -> Option<&'static str> {
    Some(match letter {
        'ł' | 'Ł' => "l",
        'ø' | 'Ø' => "o",
        'đ' | 'Đ' | 'ð' | 'Ð' => "d",
        'þ' | 'Þ' => "th",
        'ß' | 'ẞ' => "ss",
        'æ' | 'Æ' => "ae",
        'œ' | 'Œ' => "oe",
        'ı' => "i",
        '\'' | '’' => "",
        _ => return None,
    })
}

/// `name` in at most `most` letters, not ending with a dash. All of it is ASCII.
fn cut(name: &str, most: usize) -> &str {
    name[..name.len().min(most)].trim_end_matches('-')
}

/// `name`, or the first of `name-2`, `name-3`, … that is not `taken`.
#[must_use]
pub fn free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let mut n = 2_u32;
    loop {
        let ending = format!("-{n}");
        let one = format!("{}{ending}", cut(name, COMMAND_MAX - ending.len()));
        if !taken(&one) {
            return one;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Vectors {
        made: Vec<(String, String)>,
        refused: Vec<String>,
        admitted: Vec<String>,
    }

    fn vectors() -> Vectors {
        serde_json::from_str(include_str!("journey-command-vectors.json")).expect("vectors")
    }

    #[test]
    fn a_title_makes_the_command_the_vectors_say() {
        for (title, name) in vectors().made {
            assert_eq!(command_of(&title), name, "{title}");
            assert!(admits(&name), "{name}");
        }
    }

    #[test]
    fn what_a_command_may_be() {
        for name in vectors().admitted {
            assert!(admits(&name), "{name}");
        }
        for name in vectors().refused {
            assert!(!admits(&name), "{name}");
        }
    }

    #[test]
    fn a_taken_name_gets_a_number_and_stays_within_the_bound() {
        assert_eq!(free("plan", |_| false), "plan");
        assert_eq!(free("plan", |name| name == "plan"), "plan-2");
        assert_eq!(
            free("plan", |name| ["plan", "plan-2"].contains(&name)),
            "plan-3"
        );
        let long = "a".repeat(COMMAND_MAX);
        let next = free(&long, |name| name == long);
        assert_eq!(next, format!("{}-2", "a".repeat(COMMAND_MAX - 2)));
        assert!(admits(&next));
    }
}
