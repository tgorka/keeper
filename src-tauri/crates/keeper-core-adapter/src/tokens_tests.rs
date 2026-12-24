//! What a level says of tokens, over every state of the reading. That it is the reading of
//! `sessions.usage` is held over a real `Hq` in `tests/usage.rs`.

use keeper_hq_client::usage::{Span, Sum, Tokens};

use super::*;

const fn tokens(prompt: u64, completion: u64) -> Tokens {
    Tokens { prompt, completion }
}

fn read() -> Usage {
    let sum = |name: &str, model: Option<&str>, today, days| Sum {
        agent: name.to_lowercase(),
        agent_name: name.to_owned(),
        model: model.map(str::to_owned),
        today,
        days,
        unrecorded_today: false,
    };
    let span = |tokens| Span {
        tokens,
        ..Span::default()
    };
    Usage {
        date: "2026-12-23".to_owned(),
        from: "2026-12-17".to_owned(),
        today: span(tokens(12_300, 4_500)),
        days: span(tokens(1_112_300, 224_500)),
        sums: vec![
            sum(
                "Wren",
                Some("glm"),
                Tokens::default(),
                tokens(1_000_000, 200_000),
            ),
            sum("Nixi", None, tokens(12_300, 4_500), tokens(112_300, 24_500)),
        ],
        held_from: Some("2026-12".to_owned()),
        connected: true,
    }
}

#[test]
fn the_sums_are_told_with_their_days() {
    let told = said(&read(), false);
    assert_eq!(told.brief, "16.8k tokens today");
    assert_eq!(
        told.sentence,
        "Tokens recorded with the agents' answers: 12.3k in, 4.5k out on 2026-12-23; 1.1M in, 225k out \
         in the 7 days from 2026-12-17."
    );
    assert_eq!(
        told.lines,
        [
            "Wren, glm: none on 2026-12-23; 1M in, 200k out in 7 days",
            "Nixi, a model not named: 12.3k in, 4.5k out on 2026-12-23; 112k in, 24.5k out in 7 days",
            "0 answers recorded no tokens",
            "this device follows conversations from 2026-12 on",
        ]
    );
}

/// E05-REQ-13 and E05-REQ-14: what is not in the sums stands under them.
#[test]
fn what_is_left_out_is_told_and_nothing_is_a_zero_that_is_not_known() {
    let mut short = read();
    (short.days.unrecorded, short.days.missing) = (3, 1);
    short.connected = false;
    assert_eq!(
        said(&short, true).lines[2..],
        [
            "3 answers recorded no tokens",
            "1 conversation not wholly on this device: answers may be missing",
            "this device follows conversations from 2026-12 on",
            "not connected to the server: newer answers may be missing",
            "T3 Code's tokens are not read",
        ]
    );
    short.today = Span::default();
    short.sums.clear();
    let told = said(&short, false);
    assert_eq!(told.brief, "not known today");
    assert!(
        told.sentence.contains("not known on 2026-12-23"),
        "{}",
        told.sentence
    );
}

#[test]
fn more_sums_than_a_text_holds_are_counted() {
    let mut many = read();
    let one = many.sums[0].clone();
    many.sums = vec![one; MOST + 2];
    let lines = said(&many, false).lines;
    assert_eq!(lines[MOST], "2 more sums: sessions.usage lists them all");
    assert_eq!(lines.len(), MOST + 3, "with what is left out under them");
}
