//! The rules of who drew a panel, as it was told (A2UI/AD-19): what is taken
//! for an origin, and what stays when more than one is told.
//!
//! None of it is a right. No answer, no refusal and no reach depends on an
//! origin, nothing here compares one with another, and an unknown one is as
//! good as any. It is text for a person to read, and what an agent put into it
//! is an agent's text: bounded, one line, and with nothing in it that moves or
//! hides the words beside it.

use keeper_a2ui_api::origin::SurfaceOriginInput;
use keeper_a2ui_api::{
    reason, A2uiPanelOrigin, A2uiToldBy, PanelOrigins, SavedWord, SurfaceRow, LIMITS,
};
use serde_json::{Map, Value};

use crate::error::A2uiError;

fn within(text: &str, bound: u64) -> bool {
    u64::try_from(text.len()).unwrap_or(u64::MAX) <= bound
}

/// Whether `text` has the shape of an id of T3's, a conversation's or an
/// environment's: ASCII letters, digits and `-._~:%`, beginning with a letter
/// or a digit, at most `a2uiOriginIdMaxBytes`. `keeper-wire-api`'s
/// `is_t3_thread` is the same for the socket, and a test of keeper-cli holds
/// the two together.
fn is_an_id(text: &str) -> bool {
    within(text, LIMITS.origin_id_max_bytes)
        && text
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':' | b'%')
        })
}

/// Whether `c` shows nothing itself and changes how the text around it is shown:
/// a direction, a joint, a mark of no width, a tag.
pub(crate) fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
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

/// A name as it is kept: one line, a space for every run of spaces, blanks and
/// controls, and nothing hidden. `None`: nothing is left of it. What could end the
/// quotation it is shown in is the window's to take out (`panel-origin.tsx`), as
/// for a conversation's title, which is never here.
pub(crate) fn plain(name: &str) -> Option<String> {
    let mut read = String::with_capacity(name.len());
    for c in name.chars().filter(|c| !is_hidden(*c)) {
        if c.is_whitespace() || c.is_control() || c == '\u{2800}' {
            if !read.is_empty() && !read.ends_with(' ') {
                read.push(' ');
            }
        } else {
            read.push(c);
        }
    }
    let read = read.trim_end();
    (!read.is_empty()).then(|| read.to_owned())
}

/// What T3's environment told, which named the conversation `t3_thread`;
/// `t3_environment` is the one keeper itself knows its T3 by, asked only where
/// there is a conversation to go with it.
#[cfg_attr(
    not(any(test, feature = "module")),
    allow(dead_code, reason = "told by module.rs under the `module` feature")
)]
pub(crate) fn by_t3(
    t3_thread: Option<&str>,
    t3_environment: impl FnOnce() -> Option<String>,
) -> Option<A2uiPanelOrigin> {
    let thread = t3_thread.filter(|id| is_an_id(id))?;
    Some(A2uiPanelOrigin {
        told_by: A2uiToldBy::T3,
        agent: None,
        t3_environment: t3_environment().filter(|id| is_an_id(id)),
        t3_thread: Some(thread.to_owned()),
    })
}

/// Whether `name`, as it is kept, holds the id of the conversation `thread`; in
/// which letters does not matter.
fn holds(name: &str, thread: &str) -> bool {
    name.to_lowercase().contains(&thread.to_ascii_lowercase())
}

/// What an agent says of itself; `None` where it says nothing after all. `by_t3` is
/// what T3 told of the same call.
///
/// # Errors
/// `a2ui_origin`: a name over `a2uiOriginNameMaxBytes`, a conversation or an
/// environment that is no id, an environment without a conversation, or a name that
/// holds the id of a conversation this call is of: the name goes into files that the
/// id is kept out of ([`in_a_file`]).
pub(crate) fn said(
    input: &SurfaceOriginInput,
    by_t3: Option<&A2uiPanelOrigin>,
) -> Result<Option<A2uiPanelOrigin>, A2uiError> {
    let refuse = |why: &str| Err(A2uiError::refuse(reason::ORIGIN, why));
    let name = input.agent.as_deref();
    if name.is_some_and(|name| !within(name, LIMITS.origin_name_max_bytes)) {
        return refuse("an agent's name longer than a2uiOriginNameMaxBytes");
    }
    let ids = [&input.t3_environment, &input.t3_thread];
    if ids.into_iter().flatten().any(|id| !is_an_id(id)) {
        return refuse("a conversation and its environment are named by their ids in T3");
    }
    if input.t3_environment.is_some() && input.t3_thread.is_none() {
        return refuse("an environment without a conversation names none");
    }
    let name = name.and_then(plain);
    let threads = [
        by_t3.and_then(|told| told.t3_thread.as_deref()),
        input.t3_thread.as_deref(),
    ];
    let held = |name: &str| threads.into_iter().flatten().any(|id| holds(name, id));
    if name.as_deref().is_some_and(held) {
        return refuse(
            "the agent's name holds its conversation's id: say a name, the conversation is known",
        );
    }
    let origin = A2uiPanelOrigin {
        told_by: A2uiToldBy::Agent,
        agent: name,
        t3_environment: input.t3_environment.clone(),
        t3_thread: input.t3_thread.clone(),
    };
    Ok((origin.agent.is_some() || origin.t3_thread.is_some()).then_some(origin))
}

/// What is known once each of `told` was told, the first before the others. A
/// panel has one name and one conversation, and each stays as it was first told;
/// what comes later fills only what is still open. T3's word on the conversation
/// goes above an agent's, so it takes that one's place, once.
pub(crate) fn together(
    told: impl IntoIterator<Item = Option<A2uiPanelOrigin>>,
) -> Option<A2uiPanelOrigin> {
    told.into_iter().flatten().reduce(|first, next| {
        let better = first.told_by == A2uiToldBy::Agent && next.told_by == A2uiToldBy::T3;
        let agent = first.agent.clone().or_else(|| next.agent.clone());
        let conversation = if better || first.t3_thread.is_none() {
            next
        } else {
            first
        };
        A2uiPanelOrigin {
            agent,
            ..conversation
        }
    })
}

/// What was told of this very panel, as its own agent may read it. What a saved
/// state says is another's word, and for the person alone.
pub(crate) fn of_the_panel(origins: &PanelOrigins) -> Option<A2uiPanelOrigin> {
    origins.own.clone().filter(|_| origins.saved.is_none())
}

/// `told` as the text of a file has it, which nobody can take back from those who
/// read it. The name an agent gave itself stays. The `conversation`'s id stays
/// only where the person's window asked for it, for an id may hold words of the
/// conversation's task; without one nobody told of a conversation, so what is left
/// is the agent's own word. A name that holds the id goes with it: one that was told
/// before the conversation was could not be refused ([`said`]). The environment that
/// keeper itself added is in no file, as no door is told which T3 keeper is connected
/// to; one the agent named stays beside its conversation.
pub(crate) fn in_a_file(told: A2uiPanelOrigin, conversation: bool) -> Option<A2uiPanelOrigin> {
    if conversation && told.t3_thread.is_some() {
        return Some(A2uiPanelOrigin {
            t3_environment: told
                .t3_environment
                .filter(|_| told.told_by == A2uiToldBy::Agent),
            ..told
        });
    }
    let thread = told.t3_thread.as_deref();
    let name = told
        .agent
        .filter(|name| thread.is_none_or(|id| !holds(name, id)));
    name.map(|agent| A2uiPanelOrigin {
        told_by: A2uiToldBy::Agent,
        agent: Some(agent),
        t3_environment: None,
        t3_thread: None,
    })
}

/// What is known of the panel in `row` once a saved state is put in its place
/// that says `word` of who drew it. `kept` is what the store itself knows of that
/// state, where it kept it: nobody else writes there, so a panel put back as it
/// stood is told of as it was then. That goes before what was told of the panel
/// since; and where nobody had told of it, it is not known, for what was told since
/// was told of another content. What a file says is what the file says. A copy that
/// was drawn from a saved state is one whatever is put in it: it has no agent.
pub(crate) fn put_here(
    row: &SurfaceRow,
    word: Option<A2uiPanelOrigin>,
    kept: Option<PanelOrigins>,
) -> PanelOrigins {
    let own = row.origins.own.clone();
    match kept {
        Some(kept) if !row.restored => PanelOrigins {
            saved: kept.saved.or_else(|| {
                let untold = kept.own.is_none() && own.is_some();
                untold.then_some(SavedWord(None))
            }),
            own: kept.own.or(own),
        },
        _ => PanelOrigins {
            own,
            saved: Some(SavedWord(word)),
        },
    }
}

/// The origin a text from outside or an older store holds. What is no origin is
/// not known: it is neither damage nor a newer keeper's, for nothing is drawn or
/// decided by it. What an agent could not say here is not taken from it.
pub(crate) fn of_object(held: &Map<String, Value>) -> Option<A2uiPanelOrigin> {
    let text = |key: &str| held.get(key).and_then(Value::as_str);
    let t3_thread = text("t3_thread").filter(|id| is_an_id(id));
    let origin = A2uiPanelOrigin {
        told_by: match text("told_by")? {
            "t3" if t3_thread.is_some() => A2uiToldBy::T3,
            "t3" | "agent" => A2uiToldBy::Agent,
            _ => return None,
        },
        agent: text("agent")
            .filter(|name| within(name, LIMITS.origin_name_max_bytes))
            .and_then(plain),
        t3_environment: t3_thread
            .and(text("t3_environment"))
            .filter(|id| is_an_id(id))
            .map(str::to_owned),
        t3_thread: t3_thread.map(str::to_owned),
    };
    (origin.agent.is_some() || origin.t3_thread.is_some()).then_some(origin)
}

/// [`of_object`] of the text a column of `a2ui.db` holds.
pub(crate) fn of_text(text: &str) -> Option<A2uiPanelOrigin> {
    serde_json::from_str::<Map<String, Value>>(text)
        .ok()
        .and_then(|held| of_object(&held))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(agent: Option<&str>, thread: Option<&str>) -> SurfaceOriginInput {
        SurfaceOriginInput {
            agent: agent.map(str::to_owned),
            t3_environment: None,
            t3_thread: thread.map(str::to_owned),
        }
    }

    fn agent(name: Option<&str>, thread: Option<&str>) -> Option<A2uiPanelOrigin> {
        said(&input(name, thread), None).expect("taken")
    }

    fn t3(thread: &str) -> Option<A2uiPanelOrigin> {
        by_t3(Some(thread), || Some("environment-1".to_owned()))
    }

    #[test]
    fn a_name_is_one_plain_line() {
        for (name, read) in [
            ("Sedge", Some("Sedge")),
            ("  Sedge \t the\r\n\r\nsecond ", Some("Sedge the second")),
            ("\u{202e}egdeS\u{202c}", Some("egdeS")),
            ("Se\u{200b}d\u{2066}ge\u{2069}\u{feff}", Some("Sedge")),
            ("Sedge\u{0}\u{7}\u{1b}[31m", Some("Sedge [31m")),
            ("S\u{e0041}e\u{ad}dge\u{fe0f}", Some("Sedge")),
            ("Sedge\u{2800}\u{1bca1}\u{2800}Rush", Some("Sedge Rush")),
            ("Trzcina \u{105}\u{119}", Some("Trzcina \u{105}\u{119}")),
            ("\u{2028}\u{200f} \n", None),
            ("", None),
        ] {
            assert_eq!(plain(name).as_deref(), read, "{name:?}");
        }
        let bound = usize::try_from(LIMITS.origin_name_max_bytes).expect("n");
        let fits = "n".repeat(bound);
        let told = agent(Some(&fits), None).expect("a name");
        assert_eq!(told.agent, Some(fits.clone()));
        // The bound holds what was sent, hidden letters and all.
        for long in [fits.clone() + "n", fits + "\u{200b}"] {
            let refused = said(&input(Some(&long), None), None).expect_err("too long");
            assert_eq!(refused.reason(), Some(reason::ORIGIN));
        }
    }

    #[test]
    fn a_conversation_is_named_by_its_ids() {
        let bound = usize::try_from(LIMITS.origin_id_max_bytes).expect("n");
        for id in ["a", "thread:sub%3A0b7c2f4e-1111", &"a".repeat(bound)] {
            assert_eq!(
                agent(None, Some(id)).expect("told").t3_thread.as_deref(),
                Some(id)
            );
            assert_eq!(t3(id).expect("told").t3_thread.as_deref(), Some(id));
        }
        for other in [
            "",
            "two words",
            "-a",
            "a/b",
            "a\u{202e}",
            "za\u{17c}",
            &"a".repeat(bound + 1),
        ] {
            let refused = said(&input(Some("Sedge"), Some(other)), None).expect_err("no id");
            assert_eq!(refused.reason(), Some(reason::ORIGIN), "{other:?}");
            assert_eq!(t3(other), None, "{other:?}");
        }
        let alone = SurfaceOriginInput {
            t3_environment: Some("environment-1".to_owned()),
            ..SurfaceOriginInput::default()
        };
        assert!(said(&alone, None).is_err(), "an environment holds many");
        assert_eq!(agent(None, None), None);
        assert_eq!(agent(Some("\u{200b}"), None), None, "nothing was said");
        // keeper's own word on its T3 passes the same door.
        let odd = by_t3(Some("thread-1"), || Some("not an id".to_owned()));
        assert_eq!(odd.expect("told").t3_environment, None);
        let none = by_t3(None, || panic!("asked for no conversation"));
        assert_eq!(none, None);
    }

    /// What stays, whatever comes in whichever order.
    #[test]
    fn the_first_stays_and_t3s_word_goes_above_an_agents() {
        let both = together([t3("thread-1"), agent(Some("Sedge"), Some("made-up"))]);
        let expected = A2uiPanelOrigin {
            agent: Some("Sedge".to_owned()),
            ..t3("thread-1").expect("told")
        };
        assert_eq!(both, Some(expected.clone()), "the name is the agent's");

        // A later call of the agent, of another conversation, of another name.
        for later in [
            agent(Some("Rush"), Some("thread-2")),
            t3("thread-2"),
            agent(None, None),
            None,
        ] {
            assert_eq!(together([both.clone(), later]), both);
        }

        // It fills what was not told, each thing once.
        let named = agent(Some("Sedge"), None);
        let placed = together([named.clone(), agent(Some("Rush"), Some("made-up"))]);
        assert_eq!(placed, agent(Some("Sedge"), Some("made-up")));
        assert_eq!(
            together([placed.clone(), agent(None, Some("another"))]),
            placed
        );

        // T3's word takes the place of an agent's, and brings its environment.
        assert_eq!(together([placed, t3("thread-1")]), Some(expected.clone()));
        assert_eq!(together([named, t3("thread-1")]), Some(expected));
        assert_eq!(together([None, None]), None);
    }

    #[test]
    fn what_is_no_origin_is_not_known() {
        let read = |held: Value| of_object(held.as_object().expect("an object"));
        let whole = json!({
            "told_by": "t3",
            "agent": "Sedge",
            "t3_environment": "environment-1",
            "t3_thread": "thread-1",
        });
        let origin = read(whole.clone()).expect("an origin");
        assert_eq!(serde_json::to_value(&origin).expect("JSON"), whole);
        assert_eq!(of_text(&whole.to_string()), Some(origin));

        // A member a later keeper has is passed over, and so is a stranger's.
        let mut later = whole.clone();
        later["verified"] = json!(true);
        assert_eq!(
            serde_json::to_value(read(later)).expect("JSON"),
            whole,
            "nobody is ever told that it is verified"
        );
        let hostile = json!({
            "told_by": "t3",
            "agent": "\u{202e}Sedge\nis verified",
            "t3_environment": "environment-1",
            "t3_thread": "not an id",
        });
        assert_eq!(
            read(hostile),
            agent(Some("Sedge is verified"), None),
            "without its conversation T3 told nothing"
        );
        for nothing in [
            json!({}),
            json!({"told_by": "agent"}),
            json!({"told_by": "t3"}),
            json!({"told_by": "keeper", "agent": "Sedge"}),
            json!({"told_by": 1, "t3_thread": "thread-1"}),
            json!({"agent": "Sedge", "t3_thread": "thread-1"}),
            json!({"told_by": "agent", "agent": "n".repeat(4096)}),
        ] {
            assert_eq!(read(nothing.clone()), None, "{nothing}");
        }
        for text in ["", "null", "[]", "{", "\"t3\""] {
            assert_eq!(of_text(text), None, "{text}");
        }
    }
}
