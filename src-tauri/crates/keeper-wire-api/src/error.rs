//! keeper's fixed sentences (MA/AD-3 *Errors*, m1). A wire caller's message is
//! chosen here from the code and the module's error kind, never copied from
//! the module's own text, which can carry an address or a path: that text is
//! logged, never sent.

use crate::{Code, WireError};

/// The fixed sentence for `code` and the module's error `kind`. An unknown
/// kind gets the code's own sentence; nothing of `kind` is ever returned.
#[must_use]
pub fn sentence(code: Code, kind: &str) -> &'static str {
    specific(code, kind).unwrap_or_else(|| general(code))
}

/// The sentence of a kind keeper names on the wire, or `None` for a kind it
/// does not (whose text stays the module's own and is never sent).
fn specific(code: Code, kind: &str) -> Option<&'static str> {
    Some(match (code, kind) {
        (Code::Refused, "writes_refused") => "this device's wire does not accept changes",
        (Code::Refused, "group_read_only") => {
            "a group's domain is only read through this device's wire, never changed"
        }
        (Code::Refused, "private") => {
            "this is marked private, or could not be read to tell: keeper gives it to no program"
        }
        (Code::Refused, "reads_private") => {
            "this operation cannot leave out what is marked private, so no program runs it"
        }
        (Code::Refused, "no_proposal_form") => "this change cannot be made as a proposal",
        // A result handed in (D-80). Every link that names nothing here is
        // refused alike, a node of another domain among them.
        (Code::NotFound, "unknown_link") => "a link names nothing this domain holds",
        (Code::Conflict, "waits_in_inbox") => {
            "a file waits there in the inbox by now: ask again in a moment, and it becomes a proposal"
        }
        // A put that would pass what somebody else wrote, on the drive or still on its way there.
        (Code::Conflict, "files.changed") => {
            "the file is not what these bytes were made from: another version is on the drive, or waits on this device to be sent. Read it again once it is sent, and put your change into that"
        }
        (Code::Conflict, "files.exists") => {
            "a file of that name is there, or waits on this device to be sent: take another name, or change that one once it is sent"
        }
        // A file's text, in pages (D-98).
        (Code::Refused, "not_your_own") => {
            "a file's text is read only in a drive that is its person's own, with nobody else in it"
        }
        (Code::Conflict, "file_changed") => {
            "the file has changed since the page before: read it from the start again, without `after`"
        }
        (Code::Refused, "no_review_folder") => "there is no inbox/review folder to put it in",
        (Code::Refused, "no_places") => {
            "this domain does not know yet where an item is meant to go: hand it in without a place"
        }
        (Code::Refused, "surfaces_refused") => {
            "this device does not let programs draw surfaces in keeper"
        }
        (Code::Refused, "serve_no_proposals") => {
            "keeper-cli serve makes no proposals: they are made where keeper itself listens."
        }
        (Code::Refused, "verify_assertion") => {
            "a verification is a person's decision; it is never made from the wire"
        }
        (Code::Refused, "not_reviewer") => {
            "the change is not valid here, or you are not a reviewer of this domain"
        }
        (Code::Refused, "widens_tools") => {
            "a tool is switched back on in keeper's window, never through the socket"
        }
        (Code::ResourceExhausted, "open_proposals") => {
            "too many open proposals: until you decide a proposal or one expires"
        }
        (Code::ResourceExhausted, "burst") => "too many changes this minute; try again shortly",
        (Code::ResourceExhausted, "present_rate") => {
            "too many surface changes this minute; try again shortly"
        }
        (Code::ResourceExhausted, "window_opens") => {
            "keeper's window was brought forward just now; try again in a moment"
        }
        (Code::ResourceExhausted, "searches_running") => {
            "Other searches are still running. Try again in a moment."
        }
        (Code::ResourceExhausted, "too_large") => "the answer is too large; ask for a page",
        (Code::ResourceExhausted, "fell_behind") => "you fell behind; open the stream again",
        (Code::ResourceExhausted, "line_too_long") => "the line is longer than the limit",
        (Code::ResourceExhausted, "connections") => "too many connections to keeper's socket",
        (Code::Unavailable, "switched_off") => "keeper's wire was switched off",
        (Code::Unavailable, "switched_on") => "keeper's wire was switched on; connect again",
        (Code::Refused, "wire_off") => "keeper's wire is off: switch it on in keeper's Settings",
        (Code::Refused, "web_off") => {
            "keeper's browser door is off: switch it on in keeper's Settings"
        }
        (Code::Unavailable, "window_closed") => "keeper's window is not open",
        // Never "nothing found": whoever asks must not take it for an answer.
        (Code::Unavailable, "still_fetching") => {
            "keeper is still fetching changes of this drive from the server, so it cannot tell yet \
             what is private in it. This is no answer about what the drive holds: ask again in a \
             moment."
        }
        (Code::Unavailable, "marks_moved") => {
            "What is private in this drive changed while this was answered. Ask again."
        }
        (Code::Unavailable, "window_unstarted") => {
            "keeper's background service cannot open keeper's window in this build"
        }
        (Code::Unavailable, "window_cooling_down") => {
            "keeper's window failed to start recently; keeper tries again within a minute"
        }
        (Code::Unavailable, "locked") => "keeper is locked: open keeper to unlock this device",
        (Code::Unavailable, "recovery") => {
            "keeper's data on this device needs recovery before it can open"
        }
        (Code::Unavailable, "stopping") => "keeper is stopping",
        (Code::Unavailable, "not_running") => "keeper is not running, or its wire is off",
        (Code::Unavailable, "connection_ended") => {
            "the connection ended before the answer; ask again with the same id"
        }
        // A program's draft (D-53): `keeper-messages-api`'s own sentences, word
        // for word (`keeper-daemon`'s tests hold them equal). None is about a
        // room, or about what became of a draft.
        (Code::Unavailable, "drafts_unavailable") => {
            "Drafts from other programs are not available in this build of keeper."
        }
        (Code::ResourceExhausted, "drafts_waiting") => {
            "20 drafts already wait in keeper; it takes another once one is sent or discarded."
        }
        (Code::Refused, "draft_too_long") => "The draft is longer than 16 KiB.",
        (Code::Refused, "draft_secret") => {
            "The draft holds what looks like a secret, so keeper did not keep it."
        }
        (Code::Unavailable, "projection_unavailable") => {
            "the graph's projection is not available here"
        }
        (Code::InvalidArgument, "version") => "no envelope version in common",
        (Code::InvalidArgument, "not_hello") => "the first line must be hello",
        (Code::InvalidArgument, "second_hello") => "hello was already said",
        (Code::InvalidArgument, "call_id_in_flight") => "that call_id is in flight",
        (Code::InvalidArgument, "framing") => "the line is not a frame of keeper.wire.v1",
        (Code::Cancelled, "not_started") => "cancelled; nothing was done",
        (Code::Cancelled, "started") => "cancelled; the command runs to its end",
        (Code::DeadlineExceeded, "not_started") => "the deadline passed; nothing was done",
        (Code::DeadlineExceeded, "started") => {
            "the deadline passed; the command runs to its end; ask again with its id"
        }
        _ => return None,
    })
}

fn general(code: Code) -> &'static str {
    match code {
        Code::NotFound => "no such operation, domain or entity",
        Code::InvalidArgument => "the input or the frame is not valid",
        Code::Refused => "this device's settings refuse it",
        Code::Unavailable => "not available now",
        Code::Conflict => "a precondition moved",
        Code::DeadlineExceeded => "the deadline passed",
        Code::Cancelled => "cancelled",
        Code::ResourceExhausted => "too many calls in flight",
        Code::Internal => "keeper failed",
    }
}

impl WireError {
    /// An error with keeper's fixed sentence for `code` and `kind`; `reason`
    /// carries `kind` only when it is one of keeper's named kinds.
    #[must_use]
    pub fn fixed(code: Code, kind: &str) -> Self {
        Self {
            code,
            message: sentence(code, kind).to_owned(),
            retryable: matches!(
                code,
                Code::Unavailable | Code::DeadlineExceeded | Code::ResourceExhausted
            ),
            field: None,
            request_id: None,
            reason: specific(code, kind).map(|_| kind.to_owned()),
        }
    }

    #[must_use]
    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    #[must_use]
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    #[must_use]
    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// What a client reports for a call whose connection ended before its
    /// answer, whatever a `close` frame said (MA/AD-3 *Errors*).
    #[must_use]
    pub fn connection_ended(call_id: &str) -> Self {
        Self::fixed(Code::Unavailable, "connection_ended")
            .retryable(true)
            .with_request_id(call_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who asks on the socket is told that others are searching, and that the
    /// same call may do later: not that it has too many of its own.
    #[test]
    fn a_search_that_found_no_place_says_so() {
        let error = WireError::fixed(Code::ResourceExhausted, "searches_running");
        assert_eq!(
            error.message,
            "Other searches are still running. Try again in a moment."
        );
        assert_eq!(error.reason.as_deref(), Some("searches_running"));
        assert!(error.retryable);
    }

    /// A program whose put is refused hears which refusal it is and what to do,
    /// and nothing of the file.
    #[test]
    fn a_put_that_is_refused_says_what_to_do_next() {
        for (kind, next) in [
            ("files.changed", "Read it again"),
            ("files.exists", "take another name"),
        ] {
            let error = WireError::fixed(Code::Conflict, kind);
            assert_eq!(error.reason.as_deref(), Some(kind));
            assert!(error.message.contains(next), "{}", error.message);
            assert!(!error.retryable);
        }
    }

    #[test]
    fn locked_and_recovery_have_named_reasons_and_fixed_sentences() {
        let locked = WireError::fixed(Code::Unavailable, "locked");
        assert_eq!(locked.reason.as_deref(), Some("locked"));
        assert_eq!(
            locked.message,
            "keeper is locked: open keeper to unlock this device"
        );
        assert!(locked.retryable);

        let recovery = WireError::fixed(Code::Unavailable, "recovery").retryable(false);
        assert_eq!(recovery.reason.as_deref(), Some("recovery"));
        assert_eq!(
            recovery.message,
            "keeper's data on this device needs recovery before it can open"
        );
        assert!(!recovery.retryable);
    }
}
