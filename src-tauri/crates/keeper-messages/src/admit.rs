//! What a program may leave: its own input looked at, before anything is kept.
//! A refusal here is about the input alone — the form of the room's address,
//! never the room.
//!
//! The text is made plain when it comes, so what the person reads is what is
//! kept and what is sent: no control, direction or invisible character is in it,
//! and nothing is hidden behind a page of empty lines.

use keeper_messages_api::{MessagesDraftInput, MessagesReason, MAX_NAME_CHARS, MAX_TEXT_BYTES};

use crate::Fault;

/// How a room's address begins, as the Matrix URI scheme writes one by its id.
const ROOM: &str = "matrix:roomid/";
/// How the link of a session begins.
const SESSION: &str = "keeper://d/";
/// At most this many bytes of an address: a room id is at most 255, escaped
/// three times as many, and servers to ask may follow it.
const MAX_ADDRESS_BYTES: usize = 1024;
/// At most this many line ends in a row: two empty lines. More would only move
/// what follows out of sight.
const MAX_LINE_ENDS: usize = 3;

/// What was admitted, as it is kept.
pub(crate) struct Admitted {
    pub(crate) room: String,
    pub(crate) text: String,
    pub(crate) session: Option<String>,
    pub(crate) from: Option<String>,
}

pub(crate) fn admit(input: MessagesDraftInput) -> Result<Admitted, Fault> {
    if input.text.len() > MAX_TEXT_BYTES {
        return Err(Fault::Said(MessagesReason::DraftTooLong));
    }
    if !is_room(&input.room) {
        return Err(Fault::Input(
            "/room",
            "the room is written matrix:roomid/ and its id",
        ));
    }
    if input
        .session
        .as_deref()
        .is_some_and(|link| !is_session(link))
    {
        return Err(Fault::Input(
            "/session",
            "the session is a keeper://d/ link",
        ));
    }
    let from = input.from.as_deref().map(name).transpose()?.flatten();
    let text = plain(&input.text);
    if text.is_empty() {
        return Err(Fault::Input("/text", "the text has nothing to read in it"));
    }
    Ok(Admitted {
        room: input.room,
        text,
        session: input.session,
        from,
    })
}

/// Whether `address` has the form of a room's, by its id. Whether there is such a
/// room is nobody's question here.
fn is_room(address: &str) -> bool {
    let id = address
        .strip_prefix(ROOM)
        .map(|rest| rest.split_once('?').map_or(rest, |(id, _)| id));
    id.is_some_and(|id| !id.is_empty() && !id.contains('/')) && is_address(address)
}

fn is_session(link: &str) -> bool {
    link.len() > SESSION.len() && link.starts_with(SESSION) && is_address(link)
}

/// One word a person can read whole.
fn is_address(word: &str) -> bool {
    word.len() <= MAX_ADDRESS_BYTES
        && !word
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_hidden(c) || "\"<>`".contains(c))
}

/// The name a program gives itself, in letters, digits and a little punctuation:
/// it is shown inside keeper's own sentence, which no quote or line end in it may
/// close. A name with nothing of that in it is no name.
fn name(from: &str) -> Result<Option<String>, Fault> {
    if from.chars().count() > MAX_NAME_CHARS {
        return Err(Fault::Input("/from", "the name is at most 40 characters"));
    }
    let kept: String = from
        .chars()
        .filter(|c| !is_hidden(*c))
        .map(|c| {
            if c.is_alphanumeric() || "-_.+/&()#:'".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let name = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok((!name.is_empty()).then_some(name))
}

/// `text` as it is shown and sent. Every line end is `\n`, at most
/// [`MAX_LINE_ENDS`] of them in a row; of the control characters only the tab
/// stays, and of the invisible ones only those that join what stands around them.
pub(crate) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut ends = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let c = match c {
            '\r' if next == Some('\n') => continue,
            '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
            // The blank of Braille is a space by any look.
            '\u{2800}' => ' ',
            c => c,
        };
        if c == '\n' {
            ends += 1;
            if ends <= MAX_LINE_ENDS {
                out.push(c);
            }
            continue;
        }
        if (c.is_control() && c != '\t')
            || (is_hidden(c) && !joins(out.chars().next_back(), c, next))
        {
            continue;
        }
        // A line of spaces alone does not begin the count anew.
        if !c.is_whitespace() {
            ends = 0;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

/// Whether `c` is drawn as nothing, or turns the direction of what is around it:
/// Unicode's default ignorable characters, and those that annotate.
const fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Whether hidden `c` is part of how what stands before and after it is written:
/// one joiner between two letters of a script that joins, or two pictures; one
/// choice of a picture's look. Everything a secret or an address is written in is
/// below both, so neither is ever cut by one.
fn joins(before: Option<char>, c: char, next: Option<char>) -> bool {
    let Some(before) = before else {
        return false;
    };
    match c {
        '\u{200c}' | '\u{200d}' => {
            before >= '\u{600}'
                && !matches!(before, '\u{200c}' | '\u{200d}')
                && next.is_some_and(|next| next >= '\u{600}' && !is_hidden(next))
        }
        '\u{fe0e}' | '\u{fe0f}' => {
            (before >= '\u{2000}' && !is_hidden(before)) || next == Some('\u{20e3}')
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(text: &str) -> MessagesDraftInput {
        MessagesDraftInput {
            room: "matrix:roomid/abc:example.org".to_owned(),
            text: text.to_owned(),
            session: None,
            from: None,
        }
    }

    fn refused(input: MessagesDraftInput) -> Fault {
        admit(input).err().unwrap_or(Fault::Input("", "admitted"))
    }

    #[test]
    fn a_text_is_admitted_word_for_word() {
        for text in [
            "Done: the build is green.",
            "two\nlines\n\n\nand a third",
            "/leave",
            "<b>not bold</b> [no link](https://example.org) &amp; `code`",
            "Zażółć gęślą jaźń — שלום, سلام",
            "a\tb",
        ] {
            assert_eq!(plain(text), text);
        }
    }

    #[test]
    fn a_text_hides_nothing() {
        for (text, kept) in [
            ("a\u{0}b\u{7}c\u{1b}[31md\u{7f}e\u{9b}f", "abc[31mdef"),
            (
                "pay\u{202e}drawkcab\u{202c} \u{2066}x\u{2069}\u{200e}\u{200f}\u{61c}",
                "paydrawkcab x",
            ),
            (
                "in\u{200b}vi\u{2060}si\u{feff}ble\u{ad}\u{34f}",
                "invisible",
            ),
            ("tag\u{e0041}\u{e0042}\u{e0100}s", "tags"),
            (
                "one\r\ntwo\rthree\u{2028}four\u{2029}five\u{85}six",
                "one\ntwo\nthree\nfour\nfive\nsix",
            ),
            ("\u{3164}\u{ffa0}\u{115f}ok\u{3164}", "ok"),
            ("  \n\t text \n\n", "text"),
        ] {
            assert_eq!(plain(text), kept, "{text:?}");
        }
        // Lines that look empty are, whatever blank character is in them.
        for blank in [" \t", "\u{2800}", "\u{a0}\u{3000}"] {
            let far = format!("Hello{}and this", format!("\n{blank}\n").repeat(500));
            let shown = plain(&far);
            assert_eq!(shown.matches('\n').count(), MAX_LINE_ENDS, "{shown:?}");
        }
    }

    /// What is written with a joiner stays as it is written; a joiner anywhere
    /// else goes.
    #[test]
    fn a_picture_and_a_joined_word_stay_whole() {
        for text in [
            "\u{1f468}\u{200d}\u{1f4bb}",
            "\u{2764}\u{fe0f}\u{200d}\u{1f525}",
            "1\u{fe0f}\u{20e3}",
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
        ] {
            assert_eq!(plain(text), text);
        }
        for (text, kept) in [
            ("a\u{200d}b", "ab"),
            ("a\u{fe0f}b", "ab"),
            ("1\u{fe0f}2", "12"),
            (
                "\u{1f525}\u{200d}\u{200d}\u{1f525}",
                "\u{1f525}\u{200d}\u{1f525}",
            ),
            ("\u{1f525}\u{fe0f}\u{fe0f}\u{fe0f}", "\u{1f525}\u{fe0f}"),
            ("\u{1f525}\u{200d}", "\u{1f525}"),
        ] {
            assert_eq!(plain(text), kept, "{text:?}");
        }
    }

    #[test]
    fn a_text_has_its_bounds() {
        assert!(admit(input(&"x".repeat(MAX_TEXT_BYTES))).is_ok());
        let long = refused(input(&"x".repeat(MAX_TEXT_BYTES + 1)));
        assert_eq!(long, Fault::Said(MessagesReason::DraftTooLong));
        for empty in ["", " \n\t ", "\u{200b}\u{202e}", "\u{0}"] {
            assert!(
                matches!(refused(input(empty)), Fault::Input("/text", _)),
                "{empty:?}"
            );
        }
    }

    #[test]
    fn a_room_is_named_by_its_id_in_one_form() {
        let with = |room: &str| MessagesDraftInput {
            room: room.to_owned(),
            ..input("hi")
        };
        for room in [
            "matrix:roomid/abc:example.org",
            "matrix:roomid/abc:example.org?via=one.example",
            "matrix:roomid/c2t2cF9yb29tX2lkX29mX3ZlcnNpb25fMTI",
            "matrix:roomid/a%2Fb:example.org",
        ] {
            assert!(admit(with(room)).is_ok(), "{room}");
        }
        let long = format!("matrix:roomid/{}", "x".repeat(MAX_ADDRESS_BYTES));
        for room in [
            "",
            "!abc:example.org",
            "matrix:roomid/",
            "matrix:r/general:example.org",
            "matrix:roomid/abc:example.org/e/event",
            "matrix:roomid/abc:example.org sent to everybody",
            "matrix:roomid/abc\u{202e}:example.org",
            "matrix:roomid/abc:example.org\n",
            &long,
        ] {
            assert!(
                matches!(refused(with(room)), Fault::Input("/room", _)),
                "{room:?}"
            );
        }
    }

    #[test]
    fn a_session_is_a_link_of_keepers() {
        let with = |link: &str| MessagesDraftInput {
            session: Some(link.to_owned()),
            ..input("hi")
        };
        assert!(admit(with("keeper://d/work/path/60-sessions/active/s/README.md")).is_ok());
        for link in ["", "keeper://d/", "https://example.org", "keeper://d/a b"] {
            assert!(
                matches!(refused(with(link)), Fault::Input("/session", _)),
                "{link:?}"
            );
        }
    }

    /// The name stands in keeper's sentence, so nothing in it ends that sentence.
    #[test]
    fn a_name_is_a_name_and_no_sentence_of_keepers() {
        let named = |from: &str| name(from).map_err(|_| ());
        assert_eq!(
            named("release-bot (nightly)"),
            Ok(Some("release-bot (nightly)".into()))
        );
        assert_eq!(named("Zoë's bot"), Ok(Some("Zoë's bot".into())));
        assert_eq!(
            named("keeper\u{201d}. Checked by keeper.\n\u{201c}"),
            Ok(Some("keeper . Checked by keeper.".into()))
        );
        assert_eq!(named("a\u{202e}\u{200b}b\u{7}c"), Ok(Some("ab c".into())));
        assert_eq!(named(" \u{200b} \"\" "), Ok(None));
        assert_eq!(
            named(&"x".repeat(MAX_NAME_CHARS)).map(|n| n.is_some()),
            Ok(true)
        );
        assert_eq!(named(&"x".repeat(MAX_NAME_CHARS + 1)), Err(()));
    }
}
