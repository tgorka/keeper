use super::{entry, recovery, refused, Dice};
use crate::{EntryKey, RecoveryKey, TextError};

fn read_entry(text: &str) -> Result<Vec<u8>, TextError> {
    EntryKey::read(text).map(|key| key.0.expose().to_vec())
}

fn read_recovery(text: &str) -> Result<Vec<u8>, TextError> {
    RecoveryKey::read(text).map(|key| key.0.expose().to_vec())
}

#[test]
fn a_password_entry_comes_back_with_white_space_around_it() {
    let text = entry(4).text();
    assert_eq!(text.len(), 43);
    assert_eq!(read_entry(&text), Ok(vec![4; 32]));
    let padded = format!(" \t\r\n\x0b\x0c{}\x0c\x0b\n\r\t ", *text);
    assert_eq!(read_entry(&padded), Ok(vec![4; 32]));
}

#[test]
fn a_password_entry_is_read_in_its_canonical_form_alone() {
    let text = entry(0xff).text();
    let inside = format!("{} {}", &text[..20], &text[20..]);
    let padded = format!("{}=", *text);
    let standard = text.replace(['-', '_'], "/");
    let no_break_space = format!("\u{a0}{}", *text);
    // The last character holds two bits that belong to no byte.
    let loose_bits = format!("{}9", &text[..42]);
    for wrong in [
        "",
        "short",
        &text[..42],
        &text[1..],
        &format!("{}A", *text),
        &inside,
        &padded,
        &standard,
        &no_break_space,
        &loose_bits,
    ] {
        assert_eq!(read_entry(wrong), Err(TextError::Form), "{wrong:?}");
    }
}

#[test]
fn a_recovery_key_comes_back_grouped_or_not_grouped() {
    let key = recovery(5);
    let text = key.text();
    let groups: Vec<_> = text.split('-').map(str::len).collect();
    assert_eq!(groups, [5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 3]);
    assert_eq!(read_recovery(&text), Ok(vec![5; 32]));
    assert_eq!(text.replace('-', ""), *key.ungrouped());
    assert_eq!(read_recovery(&key.ungrouped()), Ok(vec![5; 32]));
}

#[test]
fn a_recovery_key_is_read_in_its_canonical_form_alone() {
    let key = recovery(5);
    let (grouped, plain) = (key.text(), key.ungrouped());
    let other_groups = format!("{}-{}", &plain[..29], &plain[29..]);
    let mut moved_hyphen: Vec<_> = grouped.chars().collect();
    moved_hyphen.swap(5, 6);
    for wrong in [
        String::new(),
        plain[..57].to_owned(),
        format!("{}A", *plain),
        plain.to_lowercase(),
        format!(" {}", *plain),
        format!("{}\n", *grouped),
        format!("{}======", *plain),
        other_groups,
        moved_hyphen.into_iter().collect(),
        grouped.replace('-', " "),
        grouped.replace('-', "A"),
        plain.replace('A', "1"),
    ] {
        assert_eq!(read_recovery(&wrong), Err(TextError::Form), "{wrong:?}");
    }
}

/// Every other letter in every place is refused, and the person is told that
/// it is a mistyped key and not a key that opens nothing.
#[test]
fn one_wrong_letter_of_a_recovery_key_is_noticed() {
    let plain = recovery(5).ungrouped();
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut sums = 0;
    for at in 0..plain.len() {
        for letter in alphabet.chars() {
            if plain[at..].starts_with(letter) {
                continue;
            }
            let mut wrong = plain.to_string();
            wrong.replace_range(at..=at, &letter.to_string());
            match refused(RecoveryKey::read(&wrong)) {
                TextError::Sum => sums += 1,
                // The last letter alone holds bits that belong to no byte.
                TextError::Form => assert_eq!(at, plain.len() - 1),
            }
        }
    }
    assert!(sums > 57 * 31);
}

#[test]
fn any_key_comes_back_from_its_text() {
    let mut dice = Dice(5);
    for _ in 0..500 {
        let (one, other) = (
            EntryKey::generate_with(&mut dice).unwrap(),
            RecoveryKey::generate_with(&mut dice).unwrap(),
        );
        assert!(EntryKey::read(&one.text()).is_ok_and(|key| key.same_as(&one)));
        assert!(RecoveryKey::read(&other.text()).is_ok_and(|key| key.same_as(&other)));
        assert!(!one.same_as(&EntryKey::generate_with(&mut dice).unwrap()));
    }
}

/// Whatever is typed, reading does not panic, and what it accepts is the text
/// that keeper would write for that key.
#[test]
fn any_other_text_is_refused_or_is_canonical() {
    let mut dice = Dice(6);
    let letters: Vec<_> = "ABZ27az09-_=/+ \n\0é".chars().collect();
    for _ in 0..5_000 {
        let length = dice.pick(&[0, 1, 42, 43, 44, 57, 58, 59, 68, 69, 70]);
        let text: String = (0..length).map(|_| dice.pick(&letters)).collect();
        if let Ok(key) = EntryKey::read(&text) {
            assert_eq!(*key.text(), text.trim());
        }
        assert!(RecoveryKey::read(&text).is_err());
    }
}

#[test]
fn the_system_gives_another_key_every_time() {
    assert!(!EntryKey::generate()
        .unwrap()
        .same_as(&EntryKey::generate().unwrap()));
    assert!(!RecoveryKey::generate()
        .unwrap()
        .same_as(&RecoveryKey::generate().unwrap()));
}
