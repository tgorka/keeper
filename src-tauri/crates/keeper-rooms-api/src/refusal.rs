//! Plain-English sentences for every refusal code a rooms client can meet
//! (`syncular/README.md` *Rooms* § Refusal codes and `syncular/rooms.vectors.json`).

/// Return a dedicated sentence for a known refusal `code`, or `None` for an
/// unrecognised code.
#[must_use]
pub fn known_refusal_sentence(code: &str) -> Option<&'static str> {
    Some(match code {
        "rooms.forged_author" => {
            "The server refused this change because the sender identity did not match your device."
        }
        "rooms.invalid_id" => {
            "The server refused this change because the room or message identifier was not valid."
        }
        "rooms.agent_cannot_create" => {
            "Only a person can create a room; agents cannot create rooms."
        }
        "rooms.missing_owner_member" => {
            "A new room must include you as its owner when it is created."
        }
        "rooms.invalid_title" => {
            "Choose a room title with visible text, no control characters, and at most 200 bytes."
        }
        "rooms.invalid_entry" => {
            "That file is not available in this domain, or you do not have access to read it."
        }
        "rooms.owner_only" => "Only the room's owner can change the room's settings or invitations.",
        "rooms.field_immutable" => {
            "That part of the room or membership cannot be changed after it is created."
        }
        "rooms.delete_refused" => "Rooms cannot be deleted. Archive the room instead.",
        "rooms.archived" => {
            "This room is archived, so new messages and invitations cannot be sent until it is restored."
        }
        "rooms.invalid_invite" => {
            "The invitation list is not valid or would exceed the 64-member room limit."
        }
        "rooms.unknown_actor" => {
            "One of the invited people or agents does not belong to this domain."
        }
        "rooms.remove_via_command" => {
            "To remove a current member, use the Remove action instead of editing the invitation list."
        }
        "rooms.member_write_refused" => {
            "You cannot modify another member's membership row directly."
        }
        "rooms.owner_cannot_leave" => {
            "You own this room, so you cannot leave it. Archive the room if it is finished."
        }
        "rooms.remove_member.not_owner" => "Only the room's owner can remove members.",
        "rooms.remove_member.self" => {
            "You cannot remove yourself with Remove. Leave the room instead."
        }
        "rooms.remove_member.owner" => "The room's owner cannot be removed.",
        "rooms.remove_member.not_member" => "That person or agent is no longer in this room.",
        "rooms.member_changed" => {
            "That member's membership changed since you loaded the room. Refresh and try again."
        }
        "rooms.not_member" => "You are no longer a member of this room.",
        "rooms.invalid_page_key" => {
            "This message's timestamp did not match the room's date window. Check your device clock and try again."
        }
        "rooms.invalid_addressees" => {
            "The list of addressed members was not valid or exceeded the room limit."
        }
        "rooms.self_addressed" => "A message cannot be addressed to its own sender.",
        "rooms.addressee_not_member" => {
            "Someone addressed in this message is no longer a member of the room. Your text was kept."
        }
        "rooms.addressees_changed" => {
            "Who this message will address changed while you were writing. Review the updated recipients and send again — your text was kept."
        }
        "rooms.agent_cannot_address_agent" => "An agent cannot address another agent in a room.",
        "rooms.invalid_reply_target" => {
            "The message you replied to could not be found in this room."
        }
        "rooms.message_empty" => "Write a message before sending.",
        "rooms.message_too_large" => {
            "This message is longer than the 64 KiB limit. Shorten it and try again."
        }
        "rooms.metadata_invalid" => "The message's extra details could not be accepted by the server.",
        "rooms.metadata_too_large" => {
            "The message's extra details exceed the 8 KiB limit."
        }
        "rooms.message_immutable" => "Messages in a room cannot be edited or deleted once sent.",
        // Syncular & keeper transport/conflict codes a client can meet.
        "keeper.conflict" => {
            "Someone else changed this room first. Review the latest state and try again."
        }
        "sync.commit_expired" => {
            "This device was offline too long to confirm that change. Check whether it landed and try again."
        }
        "sync.forbidden" | "sync.scope_revoked" => {
            "You no longer have access to this room in this domain."
        }
        "sync.auth_required" | "sync.credential_refused" => {
            "Your device's sign-in for this domain was refused. Sign in again to continue."
        }
        "operation.forbidden" => "The server refused this action for your account.",
        "operation.invalid_request" => "The server could not read this request.",
        "operation.unknown" => {
            "This domain's server does not support this room action yet."
        }
        _ => return None,
    })
}

/// Convert any server refusal `(code, message)` into a plain-English sentence
/// a person understands. For `operation.forbidden`, the server often puts the
/// exact `rooms.*` refusal code in `message`, so we check `message` first when
/// `code` is generic.
#[must_use]
pub fn refusal_sentence(code: &str, message: Option<&str>) -> String {
    if let Some(msg) = message.map(str::trim).filter(|m| !m.is_empty()) {
        if let Some(sentence) = known_refusal_sentence(msg) {
            return sentence.to_owned();
        }
    }
    if let Some(sentence) = known_refusal_sentence(code) {
        return sentence.to_owned();
    }
    format!("The server refused this change ({code}).")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const VECTORS_JSON: &str = include_str!("../../../../syncular/rooms.vectors.json");

    #[derive(Deserialize)]
    struct Vectors {
        refusals: Vec<String>,
    }

    #[test]
    fn every_contract_refusal_code_has_a_human_sentence() {
        let vectors: Vectors =
            serde_json::from_str(VECTORS_JSON).expect("parse rooms.vectors.json");
        assert!(
            !vectors.refusals.is_empty(),
            "rooms.vectors.json must list refusals"
        );
        for code in &vectors.refusals {
            let sentence = known_refusal_sentence(code)
                .unwrap_or_else(|| panic!("missing human sentence for refusal code: {code}"));
            assert!(!sentence.trim().is_empty(), "empty sentence for {code}");
            assert!(
                !sentence.contains(code),
                "sentence for {code} should be plain language, not raw code: {sentence}"
            );
        }
    }

    #[test]
    fn operation_forbidden_unwraps_specific_rooms_code_in_message() {
        assert_eq!(
            refusal_sentence("operation.forbidden", Some("rooms.remove_member.not_owner")),
            known_refusal_sentence("rooms.remove_member.not_owner").expect("known")
        );
        assert_eq!(
            refusal_sentence("operation.forbidden", Some("rooms.member_changed")),
            known_refusal_sentence("rooms.member_changed").expect("known")
        );
    }
}
