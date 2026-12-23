//! What a card loses when it is too long, and in which order. What it says of
//! a link is tested through the program (`tests/atlas_facts.rs`).

#![allow(clippy::unwrap_used)]

use super::super::{LINKS, LINK_BYTES};
use super::*;

const WAVE: &str = "🌊";

/// Link `n` with an id of `bytes` bytes.
fn link(n: usize, bytes: usize) -> String {
    keeper_link_api::node_link("harbor", &format!("{n:02}{}", "a".repeat(bytes - 2)))
}

fn stone(n: usize, id_bytes: usize) -> Shown {
    Shown {
        link: link(n, id_bytes),
        kind: "Resource".to_owned(),
        title: "Tide tables".to_owned(),
        path: vec!["Harbor".to_owned(), "Boats".to_owned()],
        date: Some("2026-12-21".to_owned()),
        entries: None,
        collections: None,
        members: None,
        more: None,
    }
}

fn card(stones: Vec<Shown>) -> Card {
    Card {
        v: CARD_VERSION,
        as_of_ms: LATEST_MS,
        stones: stones.into_iter().map(Stone::Shown).collect(),
    }
}

/// The fitted card's stones, after the contract's own check of it.
fn fitted(stones: Vec<Shown>) -> Vec<Shown> {
    let asked = stones.len();
    let card = fit(card(stones));
    assert_eq!(card.check(), Ok(()));
    let stones: Vec<Shown> = card
        .stones
        .into_iter()
        .map(|stone| match stone {
            Stone::Shown(shown) => shown,
            Stone::Unavailable { .. } => panic!("a stone was lost"),
        })
        .collect();
    assert_eq!(stones.len(), asked);
    stones
}

/// The longest id a card's link has.
fn longest_id() -> usize {
    LINK_BYTES - keeper_link_api::node_link("harbor", "").len()
}

#[test]
fn a_card_that_fits_is_left_as_it_is() {
    let whole: Vec<Shown> = (0..LINKS).map(|n| stone(n, 26)).collect();
    assert_eq!(fitted(whole.clone()), whole);
}

#[test]
fn a_path_loses_its_far_steps_first_and_no_more_than_it_must() {
    let mut whole = stone(0, 26);
    whole.path = (0..64)
        .map(|n| format!("{n:02}{}", WAVE.repeat(58)))
        .collect();
    let [short] = fitted(vec![whole.clone()]).try_into().unwrap();
    let kept = short.path.len();
    assert!(kept > 0);
    assert_eq!(short.path, whole.path[64 - kept..]);
    let mut longer = short.clone();
    longer.path = whole.path[63 - kept..].to_vec();
    assert!(!fits(&card(vec![longer])));
    whole.path = short.path.clone();
    assert_eq!(short, whole, "nothing else was cut");
}

#[test]
fn members_go_after_the_path_and_are_counted() {
    let mut whole = stone(0, 26);
    (whole.entries, whole.collections) = (Some(27), Some(3));
    whole.more = Some(22);
    whole.members = Some(
        (0..MEMBERS)
            .map(|n| Member {
                link: link(n, longest_id()),
                kind: WAVE.repeat(LABEL_CHARS),
                title: WAVE.repeat(TITLE_CHARS),
            })
            .collect(),
    );
    let [short] = fitted(vec![whole.clone()]).try_into().unwrap();
    let members = short.members.clone().unwrap();
    assert!((1..MEMBERS).contains(&members.len()), "{}", members.len());
    assert_eq!(members, whole.members.unwrap()[..members.len()]);
    assert_eq!(short.more, Some(30 - count(members.len())));
    assert_eq!(short.path, [""; 0]);
    assert_eq!((short.title, short.date), (whole.title, whole.date));
}

#[test]
fn titles_go_after_the_paths_and_before_the_dates() {
    let whole: Vec<Shown> = (0..LINKS)
        .map(|n| Shown {
            title: WAVE.repeat(TITLE_CHARS),
            ..stone(n, 200)
        })
        .collect();
    for (short, whole) in fitted(whole.clone()).iter().zip(&whole) {
        let title = short.title.chars().count();
        assert!((LEAST_TITLE..TITLE_CHARS).contains(&title), "{title}");
        assert_eq!(short.path, [""; 0]);
        assert_eq!((&short.date, &short.kind), (&whole.date, &whole.kind));
    }
}

/// Cut by the character, `2026-12-21T14:30:00+02:00` is another instant and
/// `Organization` is no kind. Each is whole, or a time is its day, or there is
/// none.
#[test]
fn a_date_and_a_kind_are_whole_or_not_there() {
    const TIME: &str = "2026-12-21T14:30:00+02:00";
    const WORDS: &str = "the week after the harbor froze";
    let kind = format!("Organization{}", "n".repeat(LABEL_CHARS - 12));
    let of = |id: usize| -> Vec<Shown> {
        (0..LINKS)
            .map(|n| Shown {
                title: WAVE.repeat(TITLE_CHARS),
                kind: kind.clone(),
                date: Some([TIME, WORDS, "2026-12-21", "2026"][n % 4].to_owned()),
                entries: Some(u32::MAX),
                collections: Some(u32::MAX),
                ..stone(n, id)
            })
            .collect()
    };
    let mut seen = std::collections::BTreeSet::new();
    for id in (120..=longest_id()).rev().step_by(3) {
        let stones = fitted(of(id));
        let dates: Vec<&str> = stones[..4]
            .iter()
            .map(|stone| stone.date.as_deref().unwrap_or("-"))
            .collect();
        for (n, short) in stones.iter().enumerate() {
            assert!(!short.title.is_empty());
            assert!(
                short.kind == kind || short.kind.is_empty(),
                "{}",
                short.kind
            );
            assert_eq!(short.date.as_deref().unwrap_or("-"), dates[n % 4]);
        }
        seen.insert((dates.join(" "), stones[0].kind.is_empty()));
    }
    let step = |dates: &str, no_kind: bool| (dates.to_owned(), no_kind);
    assert_eq!(
        seen,
        std::collections::BTreeSet::from([
            step(&format!("{TIME} {WORDS} 2026-12-21 2026"), false),
            step("2026-12-21 - 2026-12-21 2026", false),
            step("- - - -", false),
            step("- - - -", true),
        ])
    );
}

/// What is longer than a card's date or kind is not cut either.
#[test]
fn a_date_or_a_kind_longer_than_a_label_is_not_cut() {
    let long = "x".repeat(LABEL_CHARS + 1);
    assert_eq!(kind_of(&long), "");
    assert_eq!(kind_of(&long[1..]), long[1..]);
    assert_eq!(date_of(&long), None);
    assert_eq!(date_of(&long[1..]).as_deref(), Some(&long[1..]));
    let exact = format!("2026-12-21T14:30:00.{}Z", "0".repeat(60));
    assert_eq!(date_of(&exact).as_deref(), Some("2026-12-21"));
}

#[test]
fn only_a_time_shortens_to_its_day() {
    for (date, short) in [
        ("2026-12-21T14:30:00+02:00", Some("2026-12-21")),
        ("2026-12-21t14:30Z", Some("2026-12-21")),
        ("2026-12-21T1430", Some("2026-12-21")),
        ("2026-12-21 14:30", Some("2026-12-21")),
        ("2026-12-21", Some("2026-12-21")),
        ("2026-12", Some("2026-12")),
        ("1890", Some("1890")),
        ("12 May", Some("12 May")),
        // Another day, a span of days, and words are no time of one day.
        ("2026-12-210", None),
        ("2026-12-21/2026-12-24", None),
        ("2026-12-21 to 2026-12-24", None),
        ("2026-12-21 24 boats", None),
        ("2026-12-21Tide", None),
        ("21-12-2026T14:30", None),
        ("some time in 1890", None),
        ("żółć żółć żółć", None),
    ] {
        assert_eq!(day(date).as_deref(), short, "{date}");
    }
}

#[test]
fn the_longest_card_there_can_be_fits_with_a_title_on_every_stone() {
    // A quote is two bytes of JSON, a wave four: nothing is longer.
    for c in ["\"", WAVE] {
        let whole = (0..LINKS)
            .map(|n| Shown {
                link: link(n, longest_id()),
                kind: c.repeat(LABEL_CHARS),
                title: c.repeat(TITLE_CHARS),
                path: vec![c.repeat(LABEL_CHARS); 64],
                date: Some(c.repeat(LABEL_CHARS)),
                entries: Some(u32::MAX),
                collections: Some(u32::MAX),
                members: None,
                more: None,
            })
            .collect();
        for short in fitted(whole) {
            assert!(short.title.chars().count() >= LEAST_TITLE);
        }
    }
}

#[test]
fn a_text_is_plain_before_it_is_cut() {
    assert_eq!(plain("\u{202E}\n\tab\u{2066}c", 2), "ab");
    assert_eq!(date_of("\u{202E}\n"), None);
    let marked = format!("\u{202E}{}", "x".repeat(LABEL_CHARS));
    assert_eq!(kind_of(&marked), marked[3..]);
}
