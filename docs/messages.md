# Messages beside the companion

People are talked to in keeper's own messenger (D-52). This says what each part of it does and where it is
built. A part that is not built yet answers, in one sentence, that it is not available.

## An act names its view

A room can be open in several views at once. A **view** is one timeline subscription, and its id is what
`timeline_subscribe` answers. Every command that acts in an open room takes that id as `view`:

| Commands | `view` |
| --- | --- |
| `send_text`, `send_emote`, `send_reply`, `send_reply_to_event`, `edit_message`, `toggle_reaction`, `delete_message`, `send_retry`, `cancel_send`, `send_attachment_path`, `paginate_backwards`, `load_earlier_messages`, `edit_history_get`, `resolve_timeline_event_key` | the view the act was made in |
| `send_attachment_bytes` | the same, in the header `x-view` |
| `mark_room_read`, `release_receipt` | the open room's view, or `null` from a chat row |
| `cancel_held_send` | the view Undo was pressed in, or `null` |

- A message's key is a key of one view only and begins with its id (`v12-…`). A picture's address is
  `keeper-media://media/<account>/<room>/<view>/<key>/<thumb|full>`.
- A key the view does not show, or a view that is closed, is refused: no request leaves, and nothing is held
  for Undo Send. The two reads, `edit_history_get` and `resolve_timeline_event_key`, answer nothing found.
- In the page the view is `view` of the conversation's timeline store (`src/lib/stores/timeline.ts`), `null`
  until it is open. A component in a conversation reads it with `useConversationTimeline((s) => s.view)`, so
  what is drawn in a thread's conversation acts in the thread's view without being told.
- In Rust `account.rs` looks a view up with `view_of`. An act without one uses `whole_view_of`, which never
  answers a view that shows a thread (`timeline::Shows`), or builds a timeline of its own.

Tests of rooms stand on one loopback homeserver, `keeper-core/src/account/tests/homeserver.rs`: rooms, people,
bridge state, threads, pictures, creating, inviting, removing, and a refusal of any of it on demand. Use it for
whatever needs a server; no test reaches a real one.

## Who reaches what

| | Main window | Messages window | A window of the map | Command line, MCP | Browser |
| --- | --- | --- | --- | --- | --- |
| `messages.draft` | no | no | no | yes | no |
| `messages.drafts`, `messages.next`, `messages.settle` | yes | yes | no | no | no |
| `app.domains`, `files.ls`, `graph.cypher`, `graph.view_node` | yes | yes | yes | by the person's settings | by the person's settings |
| `messages_open`, `people_rooms`, `session_links_edit` | yes | no | no | no | no |
| `rooms_at`, `conversation_room`, `thread_subscribe`, `room_create`, `room_people`, `room_person_remove`, `room_rename` | yes | yes | no | no | no |

What a door does not reach it answers as an unknown operation, and neither `describe`, `app.capabilities` nor
`app.modules` names it there. The messages window's whole list is `MESSAGES_COMMANDS` and `MESSAGES_OPERATIONS` in
`crates/keeper/src/window_gate.rs`. It calls one operation at a time (`core_call`) and follows no stream.

## A room by its address

A session's README and a program's draft write a room as `matrix:roomid/abc:example.org`; the commands of an open room
take an account and a room id. `rooms_at {addresses}` goes from the one to the other and back
(`keeper-core/src/account/addresses.rs`, `src/lib/ipc/messenger/addresses.ts`): for each address the form keeper writes,
and each account that is in the room, with its name, network and how many are in it. A bare room id is an address too, so
the address of an open room is the `uri` of its id. It asks no server, and the page never reads or makes an address.

## The messages window

Not built yet (Companion E05 S2). `crates/keeper/src/messages_window.rs`, `keeper-core/src/account/one_room.rs`,
`src/lib/ipc/messenger/window.ts`. Whatever opens a room calls `openRoom` in `src/lib/open-room.ts`, which goes to
Chats until then.

## Threads

Not built yet (Companion E05 S3). `keeper-core/src/account/threads.rs`, `crates/keeper/src/threads_ipc.rs`,
`src/components/chat/thread/`, `src/lib/ipc/messenger/threads.ts`. The composer takes `keepsDraft={false}` for text that
is not the room's draft.

## Group rooms and their people

`keeper-core/src/account/rooms.rs` decides, `crates/keeper/src/rooms_ipc.rs` and `src/lib/ipc/messenger/rooms.ts`
call it, `src/components/chat/room-people/` draws it. All of it is the person's own act; the catalogue has no
operation for any of it.

- **A group** is a second mode of the New chat dialog. `room_create` reads every address first: no name, an address
  that is no Matrix id, or a bridge's stand-in makes no room and sends nothing. The room is asked for as
  `private_chat` with `m.room.encryption` in its first state and **without** its people. They are invited one by one
  after, so one refusal is one person's: `refused` names them, each with the server's words, and the dialog offers to
  try those again. The room stands and is open already.
- **A stand-in** is told by two things together: its name begins as a known bridge's do (`slack_…`, `sh-discord_…`),
  and that bridge is on the same server, seen in a room it made or by its bot in one of the person's rooms. A name
  alone is somebody's name.
- **Each act waits for the server a bounded time** (20 seconds, 45 for making a room, 90 for all its invitations): the
  SDK by itself asks a failing server again for a quarter of an hour.
- **The details of a room** show its name, its topic and its people: `room_people` answers the first 200 (admins,
  moderators, members, then the invited), how many there are, and what this account may do by the room's power
  levels. Only that is offered. It is no subscription: the page asks this device first and, with `ask`, the server
  once after, and again when the timeline shows an item that is no message.
- **A bridge's room** shows the same people and offers no change; the acts are refused in Rust too, naming the
  network where they are done. The sync asks for no bridge's state, so `rooms.rs` asks the server for it: once a run
  for the list, and before each act. Until it was asked, nothing is offered.
- An address is copied as a note's `handles` writes it (`matrix:u/ana:example.org`), and `room_create` reads that form
  as well as the bare id.

## Drafts from other programs

Not built yet (Companion E05 S5). `crates/keeper-messages-api` (the contract), `crates/keeper-messages`,
`keeper-daemon/src/messages.rs`, `src/components/chat/drafted/`, `src/lib/stores/proposed-drafts.ts`,
`src/lib/ipc/messenger/drafts.ts`.

## People

Not built yet (Companion E05 S6). `keeper-core/src/account/people.rs`, `crates/keeper/src/people_ipc.rs`,
`src/lib/people/people.ts` and `store.ts`, `src/lib/places/people.tsx`, `src/lib/ipc/messenger/people.ts`.

## A session's rooms and people

Not built yet (Companion E05 S7). `crates/keeper/src/session_links_ipc.rs`, `src/lib/people/sessions.ts`,
`src/components/chat/room-links/`, `src/lib/ipc/messenger/session-links.ts`.

## For whoever builds a part

The types the parts share are in `src/lib/people/contract.ts`. Each part has a fixture of its own in
`dev/messenger/`, which `bun run dev` answers with. While a part is not built its fixture lists it as `unbuilt`, and
`dev/messenger/messenger.test.ts` holds that to Rust's words; the story replaces the list with handlers of its own.
