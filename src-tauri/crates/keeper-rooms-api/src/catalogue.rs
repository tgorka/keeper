//! The `rooms` module's catalogue (epic-rooms story 6.3, CV/AD-10).
//!
//! Every operation is scoped to one domain at `/target` (INV-1: rooms of one
//! domain never show in another), with no proposal form and no wire rule of its
//! own — reaching keeper's doors the same way `sessions.*` does.

use keeper_runtime_api::{
    CliHint, Effect, Kind, OperationSpec, Private, ProposalForm, Schema, Scope,
};

use crate::vm::{
    RoomArchiveInput, RoomChangedAnswer, RoomCreateAnswer, RoomCreateInput, RoomFollowEvent,
    RoomFollowInput, RoomInviteInput, RoomLeaveInput, RoomMarkReadInput, RoomPageAnswer,
    RoomPageInput, RoomPresenceInput, RoomPreviewAddresseesAnswer, RoomPreviewAddresseesInput,
    RoomReadInput, RoomRemoveMemberInput, RoomRenameInput, RoomSendAnswer, RoomSendInput,
    RoomViewVm, RoomsListAnswer, RoomsListInput,
};

fn schema<T: schemars::JsonSchema>() -> Schema {
    schemars::schema_for!(T)
}

type Schemas = (fn() -> Schema, fn() -> Schema);

const fn domain_op(
    id: &'static str,
    (kind, effect): (Kind, Effect),
    summary: &'static str,
    (input, output): Schemas,
    cli: CliHint,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::Domain("/target"),
        private: Private::of(effect),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &[],
        page: None,
        cli,
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// The `rooms` module's operations.
pub static OPERATIONS: &[OperationSpec] = &[
    domain_op(
        "rooms.list",
        (Kind::Query, Effect::Read),
        "the rooms this person belongs to in one domain, most recently active first, \
         with directory actors and standing refusals",
        (schema::<RoomsListInput>, schema::<RoomsListAnswer>),
        CliHint {
            words: &["rooms", "list"],
            positional: &[],
        },
    )
    .treats(Private::LeavesOut),
    domain_op(
        "rooms.read",
        (Kind::Query, Effect::Read),
        "one room in a domain: title, file link, members and presence, live messages, \
         waiting/refused writes, CV/AD-10 default addressees, and plaintext notice",
        (schema::<RoomReadInput>, schema::<RoomViewVm>),
        CliHint {
            words: &["rooms", "read"],
            positional: &["/room_id"],
        },
    )
    .treats(Private::LeavesOut),
    domain_op(
        "rooms.page",
        (Kind::Query, Effect::Read),
        "older messages of one room fetched through the server's roomPage query, oldest first",
        (schema::<RoomPageInput>, schema::<RoomPageAnswer>),
        CliHint {
            words: &["rooms", "page"],
            positional: &["/room_id"],
        },
    )
    .treats(Private::LeavesOut),
    domain_op(
        "rooms.follow",
        (Kind::Stream, Effect::Read),
        "follow live room, message, membership, and presence changes for a domain or one room",
        (schema::<RoomFollowInput>, schema::<RoomFollowEvent>),
        CliHint {
            words: &["rooms", "follow"],
            positional: &[],
        },
    )
    .treats(Private::LeavesOut),
    domain_op(
        "rooms.preview_addressees",
        (Kind::Query, Effect::Read),
        "resolve who a room message would address under CV/AD-10 before sending",
        (
            schema::<RoomPreviewAddresseesInput>,
            schema::<RoomPreviewAddresseesAnswer>,
        ),
        CliHint {
            words: &["rooms", "preview-addressees"],
            positional: &["/room_id"],
        },
    )
    .treats(Private::CarriesNone),
    domain_op(
        "rooms.create",
        (Kind::Command, Effect::Write),
        "create a room in a domain with a title, optional file entry, invites, and opening \
         message; works offline using pre-granted room ids",
        (schema::<RoomCreateInput>, schema::<RoomCreateAnswer>),
        CliHint {
            words: &["rooms", "create"],
            positional: &["/title"],
        },
    ),
    domain_op(
        "rooms.send",
        (Kind::Command, Effect::Write),
        "send a message to a room as the person with CV/AD-10 addressees; works offline",
        (schema::<RoomSendInput>, schema::<RoomSendAnswer>),
        CliHint {
            words: &["rooms", "send"],
            positional: &["/room_id", "/body"],
        },
    ),
    domain_op(
        "rooms.rename",
        (Kind::Command, Effect::Write),
        "rename a room as its owner",
        (schema::<RoomRenameInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "rename"],
            positional: &["/room_id", "/title"],
        },
    ),
    domain_op(
        "rooms.archive",
        (Kind::Command, Effect::Write),
        "archive or restore a room as its owner",
        (schema::<RoomArchiveInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "archive"],
            positional: &["/room_id"],
        },
    ),
    domain_op(
        "rooms.invite",
        (Kind::Command, Effect::Write),
        "invite people or agents of the same domain into a room as its owner",
        (schema::<RoomInviteInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "invite"],
            positional: &["/room_id"],
        },
    ),
    domain_op(
        "rooms.leave",
        (Kind::Command, Effect::Write),
        "leave a room by deleting your own membership row (non-owners only)",
        (schema::<RoomLeaveInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "leave"],
            positional: &["/room_id"],
        },
    ),
    domain_op(
        "rooms.remove_member",
        (Kind::Command, Effect::Write),
        "remove a non-owner person or agent from a room as its owner through rooms.remove_member",
        (schema::<RoomRemoveMemberInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "remove-member"],
            positional: &["/room_id", "/actor_id"],
        },
    ),
    domain_op(
        "rooms.mark_read",
        (Kind::Command, Effect::Write),
        "update this person's read mark in a room",
        (schema::<RoomMarkReadInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "mark-read"],
            positional: &["/room_id"],
        },
    ),
    domain_op(
        "rooms.set_presence",
        (Kind::Command, Effect::Write),
        "publish or clear this device's live presence in a room",
        (schema::<RoomPresenceInput>, schema::<RoomChangedAnswer>),
        CliHint {
            words: &["rooms", "set-presence"],
            positional: &["/room_id"],
        },
    ),
];
