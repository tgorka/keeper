//! What keeper gives to nobody who calls over its socket: the notes their owner
//! marked `private`, and what belongs to them.
//!
//! A program on the socket and the owner's own command line cannot be told
//! apart, so both are answered the same. [`Door`] stands between them and a
//! domain:
//!
//! - [`Door::source`] is the domain's replica without what is left out
//!   ([`hidden`]): a list, a search, a count or a walk over it has nothing to
//!   leave out by itself, and none can forget to;
//! - [`Door::names`] says whether an operation is asked about something private,
//!   for the one sentence ([`SENTENCE`]) a reader then hears and for the
//!   proposal a write becomes;
//! - [`Door::without`] looks an answer through once more before it goes out.
//!
//! Whether a text has the mark is the contract's one rule
//! ([`keeper_graph_protocol::private`]). A text that was not read counts as
//! private; what each said is kept by its content id in this device's own state.

mod cancel;
mod door;
mod hidden;
mod judged;
mod rows;
mod sql;
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests;
mod told;

pub use cancel::{deadline_over, under_deadline, with_deadline};
pub use door::{At, Door, LeftOut, NoteVault, Texts, Warmed};
pub use hidden::{can_hold_a_tag, is_json_document, is_saved_panel, max_bytes_for};
pub use judged::{judge_bytes, MOST, PANEL_MAX_BYTES, RULE};

/// The stable reason of a refusal for being private.
pub const CODE: &str = "private";

/// All a caller hears of one note it asked for by its path or id.
pub const SENTENCE: &str =
    "This is marked private, or could not be read to tell: keeper gives it to no program.";
/// The code of an answer that could not be looked at to its end. Nobody said that it is private, and
/// the same question may be answered later.
pub const UNREAD: &str = "history_unread";

/// The code of a refusal while more is known to come from the server than is here, a mark perhaps
/// among it.
pub const BEHIND: &str = "still_fetching";

/// The sentence of that refusal: never "nothing found", so a caller knows to ask again.
pub const BEHIND_SENTENCE: &str =
    "keeper is still fetching changes of this drive from the server, so it cannot tell yet \
     what is private in it. This is no answer about what the drive holds: ask again in a \
     moment.";

/// Whether a person may let one note into one conversation. Off: nothing
/// anywhere makes an [`Agreement`], and none would count.
pub const ONE_NOTE_FOR_ONE_CONVERSATION: bool = false;

/// A person's yes to one note in one conversation, and to nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agreement {
    /// The file's entry, or the node of a note without a file.
    pub note: String,
    pub conversation: String,
}

/// Whether one of `agreed` lets `note` into `conversation`.
#[must_use]
pub fn let_in(agreed: &[Agreement], note: &str, conversation: Option<&str>) -> bool {
    ONE_NOTE_FOR_ONE_CONVERSATION
        && agreed
            .iter()
            .any(|yes| yes.note == note && Some(yes.conversation.as_str()) == conversation)
}

#[cfg(test)]
mod exception {
    use super::*;

    #[test]
    fn the_exception_is_off() {
        const { assert!(!ONE_NOTE_FOR_ONE_CONVERSATION) };
        let yes = Agreement {
            note: "note".to_owned(),
            conversation: "conversation".to_owned(),
        };
        assert!(!let_in(&[yes], "note", Some("conversation")));
        assert!(!let_in(&[], "note", None));
    }
}
