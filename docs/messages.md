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

A thread's messages stay in the room among the others: under the message a thread begins with the room says how many
answered, who last and when, and each answer is marked *In a thread*. Either opens the thread beside the room — over it
where the room is narrower than 640 px, as the whole level on a phone, where Back returns to the room. *Reply in thread*
on a message nobody answered begins one. A bridged Slack channel's threads are Matrix threads, so this is Slack's too.

- **A thread is one more view** (`Shows::Thread`), opened by `thread_subscribe {accountId, roomId, view, rootKey, channel}`
  and closed by `timeline_unsubscribe`. `rootKey` is the key, in the room's view, of any message of the thread: the first
  one, an answer whose first message is not loaded, or one nobody answered yet. It answers `{view, thread}`.
- **`thread` is keeper's name for the thread** (`thread-3`), good while keeper runs. A message's `thread`, a held answer's
  and an undone one's carry the same name, so the page can tell they are one thread; no event id reaches it. A thread opens
  by its name as well.
- **What is written there lands there.** The composer's one gate sends it through the thread's timeline, and the SDK adds
  the relation. The outbox row keeps the root (`thread_root`), so Undo Send and a restart change nothing. In the room, Reply
  on a marked message also goes to that message's thread, and keeper says so before it is sent. On a message that is not in a
  thread, Reply is a plain reply; the Slack bridge makes a thread of that too, so no word in keeper promises otherwise.
- **An undone answer goes back to its thread's composer.** While the thread is closed its held answer shows in the room, and
  Undo there opens the thread.
- **Its unsent text is not the room's draft.** It is neither saved nor mirrored: it lives as long as the thread is open, and
  opening another thread or closing this one drops it.
- **It loads to its first message.** The SDK streams no paging status for a thread, so the producer in `timeline.rs` says the
  start itself; a page that is refused reads "Couldn't load older messages" with Retry.
- **It marks nothing read** and says nobody is typing: receipts and typing are the room's. `ThreadingSupport` stays off, as it
  would change every room's unread counts.

Not there: a list of a room's threads, following one, notifications by thread, a link to one. A message that was deleted is
not counted, and is gone from the open thread. On a phone a swipe from the edge does nothing in a thread; Back does.

`keeper-core/src/account/threads.rs`, `crates/keeper/src/threads_ipc.rs`, `src/components/chat/thread/`,
`src/lib/ipc/messenger/threads.ts`; the page keeps the open thread in its room's timeline store (`beside`). The composer
takes `keepsDraft={false}` for text that is not the room's draft.

## Group rooms and their people

Not built yet (Companion E05 S4). `keeper-core/src/account/rooms.rs`, `crates/keeper/src/rooms_ipc.rs`,
`src/components/chat/room-people/`, `src/lib/ipc/messenger/rooms.ts`.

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
