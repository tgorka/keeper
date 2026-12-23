# Messages beside the companion

People are talked to in keeper's own messenger (D-52). This says what each part of it does and where it is
built. A part that is not built yet answers, in one sentence, that it is not available.

## An act names its view

A room can be open in several views at once. A **view** is one timeline subscription, and its id is what
`timeline_subscribe` answers. Every command that acts in an open room takes that id as `view`:

| Commands | `view` |
| --- | --- |
| `send_text`, `send_emote`, `send_reply`, `send_reply_to_event`, `edit_message`, `toggle_reaction`, `delete_message`, `send_retry`, `cancel_send`, `send_attachment_path`, `paginate_backwards`, `load_earlier_messages`, `edit_history_get`, `resolve_timeline_event_key`, `release_receipt`, `room_drafts_subscribe` | the view the act was made in |
| `send_attachment_bytes` | the same, in the header `x-view` |
| `mark_room_read` | the open room's view, from the palette and the menu too; `null` from a chat row, and where no view is open |
| `cancel_held_send` | the view Undo was pressed in, or `null` while none is open there |

- A message's key is a key of one view only and begins with its id (`v12-…`). A picture's address is
  `keeper-media://media/<account>/<room>/<view>/<key>/<thumb|full>`.
- A key the view does not show, or a view that is closed, is refused: no request leaves, and nothing is held
  for Undo Send. The two reads, `edit_history_get` and `resolve_timeline_event_key`, answer nothing found.
- Undo is refused like any act, before anything changes: by a closed view, and by a row held for another room. The
  message then stays held and the draft as it was, and the person is told.
- A reply names a message by its event, `send_reply_to_event`, only for one the view shows or one an Undo gave back:
  Rust remembers each reply Undo gave back, by account and room (`account/restored_replies.rs`), and one send uses it up.
  Any other event is refused and nothing is held.
- In the page the view is `view` of the conversation's timeline store (`src/lib/stores/timeline.ts`), `null`
  until it is open. A component in a conversation reads it with `useConversationTimeline((s) => s.view)`, so
  what is drawn in a thread's conversation acts in the thread's view without being told.
- In Rust `account.rs` looks a view up with `view_of`. An act without one uses `whole_view_of`, which never
  answers a view that shows a thread (`timeline::Shows`), or builds a timeline of its own.

Tests of rooms stand on one loopback homeserver, `keeper-core/src/account/tests/homeserver.rs`: rooms, people,
bridge state, threads, pictures, uploads, creating, inviting, removing, and a refusal of any of it on demand:
`refuse` by a part of the path, `refuse_invite` for one person. Use it for whatever needs a server; no test reaches a
real one.

## Who reaches what

| | Main window | Messages window | A window of the map | Command line, MCP | Browser |
| --- | --- | --- | --- | --- | --- |
| `messages.draft` | no | no | no | yes | no |
| `messages.drafts`, `messages.next`, `messages.settle` | yes | yes | no | no | no |
| `app.domains`, `files.ls`, `graph.cypher`, `graph.view_node` | yes | yes | yes | by the person's settings | by the person's settings |
| `messages_open`, `room_create`, `people_rooms`, `session_links_edit`, `draft_mirror_subscribe` | yes | no | no | no | no |
| `rooms_at`, `conversation_room`, `room_drafts_subscribe`, `attachment_pick`, `thread_subscribe`, `room_people`, `room_person_remove`, `room_rename` | yes | yes | no | no | no |

What a door does not reach it answers as an unknown operation, and neither `describe`, `app.capabilities` nor
`app.modules` names it there. The messages window's whole list is `MESSAGES_COMMANDS` and `MESSAGES_OPERATIONS` in
`crates/keeper/src/window_gate.rs`. It calls one operation at a time (`core_call`) and follows no stream of the
Core API. In two things it gets less than the main window:

- **The person's drafts on other devices.** `draft_mirror_subscribe` sends every account's, to the main window alone.
  The messages window follows one room's with `room_drafts_subscribe` (`subscribeRoomDrafts`), which names an open view
  of that room and ends with it.
- **A file by its path.** `send_attachment_path` takes from the messages window only a file it was given: chosen in the
  dialog Rust opens (`attachment_pick`, which the composer uses in every window), dropped on that window, or handed back
  by an Undo there (`crates/keeper/src/attach_files.rs`). The window needs no `dialog` permission.

The list holds nothing that nothing uses: `src/test/window-commands.test.ts` fails on a command that neither the
window's code invokes nor an unbuilt part's fixture names under `window`.

## A room by its address

A session's README and a program's draft write a room as `matrix:roomid/abc:example.org`; the commands of an open room
take an account and a room id. `rooms_at {addresses}` goes from the one to the other and back
(`keeper-core/src/account/addresses.rs`, `src/lib/ipc/messenger/addresses.ts`): for each address the form keeper writes,
and each account that is in the room, with its name, network and how many are in it. A bare room id is an address too, so
the address of an open room is the `uri` of its id. It asks no server, and the page never reads or makes an address.

## The messages window

Not built yet (Companion E05 S2). `crates/keeper/src/messages_window.rs`, `keeper-core/src/account/one_room.rs`,
`src/lib/ipc/messenger/window.ts`. Its head needs no list of accounts: `conversation_room` answers the room's row and
the Matrix id of the account it is on. Whatever opens a room calls `openRoom` in `src/lib/open-room.ts`, which goes to
Chats until then.

## Threads

Not built yet (Companion E05 S3). `keeper-core/src/account/threads.rs`, `crates/keeper/src/threads_ipc.rs`,
`src/components/chat/thread/`, `src/lib/ipc/messenger/threads.ts`. The composer takes `keepsDraft={false}` for text that
is not the room's draft.

## Group rooms and their people

Not built yet (Companion E05 S4). `keeper-core/src/account/rooms.rs`, `crates/keeper/src/rooms_ipc.rs`,
`src/components/chat/room-people/`, `src/lib/ipc/messenger/rooms.ts`. What this account may do is said right by right:
the name and the topic are two, `canRename` and `canSetTopic`.

## Drafts from other programs

Not built yet (Companion E05 S5). `crates/keeper-messages-api` (the contract), `crates/keeper-messages`,
`keeper-daemon/src/messages.rs`, `src/components/chat/drafted/`, `src/lib/stores/proposed-drafts.ts`,
`src/lib/ipc/messenger/drafts.ts`.

## Bridged rooms and stand-ins

`keeper-core/src/account/bridged.rs` alone says whether a bridge made a room and who in it is a bridge's stand-in, from
what this device holds. It asks no server: that would say which room, and so whom, the person looks at.

- `bridged(room, me)` answers one of three: `No`; `By(bridge)` with its network; `NotKnown`, which is no "no". The room
  list asks for `m.bridge` and `uk.half-shot.bridge` of every room (`tools/matrix-sdk-ui`, D-39). Rooms an account had
  before that are not known until the room list, over a connection of a new name, was sent each of them once more: the
  arrival of a room's creation makes it one of the told, which are written once for each answer of the server.
- `bridge.own` says that the bridge itself wrote that state. Anybody who may write state in a room can name a bridge
  there: such a room is `By` it all the same, and nobody in it is then known to be a stand-in.
- `stand_in(user, me)` is the one rule of names: a bot of `known-bots.json`, or `<network>_<id>` by the network's id, one
  of its aliases (`slackgo`) or its bot's name, each with `sh-` before it or not, on the account's own server. Never
  `matrix`, and never the account itself.

## People

A person is a note of `type: person` in a drive, and the People place of the map (`docs/river.md`) shows where they are
met. Its `handles`, one or a list, are read in Rust alone (`keeper-core/src/account/people.rs`):

| Written | Leads to |
| --- | --- |
| `matrix:u/ana:example.org`, or `@ana:example.org` | the direct chats with that id and the rooms it is in |
| `slack:<team>/<user>`, `discord:<user>` | the same for the stand-in of exactly that id, in a room its own bridge made |
| `mailto:ana@example.org`, or the bare address | nothing: it is shown and can be copied |
| anything else | nothing: it is shown as written, and the place says that keeper does not read it |

- `people_rooms {handles}` answers for each handle its kind, its address and its rooms, in the order given. **It asks no
  server.** Any room of more than 20 people is left out by its count, a direct chat too, before a member of it is read.
  A direct chat (`m.direct`) others are in and they are not is no longer theirs; `direct` says that nobody else is in it.
- What this device cannot tell it counts and never calls "none": `unread`, the rooms it does not know all people of, or
  whose bridge is not known; `unproven`, the rooms with somebody only called as the stand-in is. A sync names the first
  five others of a room, so one of seven to twenty people is known in full once keeper has read its people, as it does
  when something is sent in an encrypted one.
- The answer is refused only while no account is up. One that is not up is not looked through; the page names it.
- A note may lie, so its name never stands without the address (`src/lib/places/people.tsx`). An address is drawn letter
  by letter: any but a plain one by its number, so no two look alike, and the whole of a long one stands under the row
  that copies it. At most 1,000 people of a drive and 20 handles of a note are read, and the place says so.
- People are read from the graph on this device (`src/lib/people/people.ts`), each drive on its own; a person's sessions
  and conversations are of their note's drive. Before each further question the page asks whether the person still
  stands there, the place is seen and the companion is on. Failures are logged by their code alone (`logCode`).
- The map's Back leaves a chosen person first, then the place.

## A session's rooms and people

Not built yet (Companion E05 S7). `crates/keeper/src/session_links_ipc.rs`, `src/lib/people/sessions.ts`,
`src/components/chat/room-links/`, `src/lib/ipc/messenger/session-links.ts`.

A conversation of the companion is one of a session's when the conversation's `project.key` is among the session's
`t3_projects`: both are `<environment>/<project>`. `companion.threads`, `companion.next` and `companion.settings` answer
the key, to the person's windows alone. The project's `id` is not enough: another environment may have the same one.

## For whoever builds a part

The types the parts share are in `src/lib/people/contract.ts`. Each part has a fixture of its own in
`dev/messenger/`, which `bun run dev` answers with. While a part is not built its fixture lists it as `unbuilt`, and
`dev/messenger/messenger.test.ts` holds that to Rust's words; the story replaces the list with handlers of its own.

Six parts are built side by side, each in files of its own. Rust paths are under `src-tauri/crates/`:

| Story | Owns |
| --- | --- |
| S2, the window | `keeper/src/messages_window.rs`, `window_gate.rs`, `window_gate_tests.rs`, `attach_files.rs`, `keeper_windows.rs`, `keeper/capabilities/messages.json`, `keeper-core/src/account/one_room.rs`; `messages.html`, `src/messages-main.tsx`, `vite.config.ts`, `scripts/check-journey-chunks.ts`, `src/test/window-commands.test.ts`, `src/lib/open-room.ts`, `src/lib/ipc/messenger/window.ts`, `dev/messenger/window.ts`, `src/components/layout/conversation-pane.tsx`, `src/hooks/use-selected-room-vm.ts`, `src/lib/places/messages.tsx`, `windows.tsx` |
| S3, threads | `keeper-core/src/account.rs`, `account/threads.rs`, `account/restored_replies.rs`, `timeline.rs`, `timeline/`, `send.rs`, `registry.rs` (the outbox), `vm.rs` (the timeline item), `keeper/src/threads_ipc.rs`; `src/components/chat/thread/`, `conversation-body.tsx`, `message-bubble.tsx`, `message-actions.tsx`, `src/lib/stores/` `timeline.ts`, `outbox.ts` and `conversation-stores.ts`, `src/lib/ipc/messenger/threads.ts`, `dev/messenger/threads.ts` |
| S4, group rooms | `keeper-core/src/account/rooms.rs`, `keeper/src/rooms_ipc.rs`; `src/components/chat/room-people/`, `new-chat-dialog.tsx`, `src/lib/stores/new-chat.ts`, `src/components/layout/detail-panel.tsx`, `src/lib/ipc/messenger/rooms.ts`, `dev/messenger/rooms.ts` |
| S5, drafts | `keeper-messages/`, `keeper-daemon/src/messages.rs`, `keeper-daemon/src/tests_messages.rs`; `src/components/approval/`, `src/components/chat/drafted/`, `composer.tsx`, `src/lib/stores/proposed-drafts.ts`, `src/components/layout/sidebar-pane.tsx`, `src/components/settings/local-api-section.tsx`, `src/lib/places/` `notices`, `notifications` and `signals`, `src/lib/ipc/messenger/drafts.ts`, `dev/messenger/drafts.ts`, `docs/local-api.md` |
| S6, people | `keeper-core/src/account/people.rs`, `keeper/src/people_ipc.rs`; `src/lib/people/people.ts` and `store.ts`, `src/lib/places/people.tsx`, `src/lib/ipc/messenger/people.ts`, `dev/messenger/people.ts` and `people-place.ts`, `docs/river.md` |
| S7, session links | `keeper/src/session_links_ipc.rs`; `src/lib/people/sessions.ts`, `src/lib/places/companion.tsx`, `src/components/chat/room-links/`, `src/lib/ipc/messenger/session-links.ts`, `dev/messenger/session-links.ts`, `docs/sessions.md` |

- Each story writes under its own heading of this page. `keeper-core/src/account/tests/homeserver.rs` is shared: a story
  adds an answer it lacks and changes none; its tests go into a file of their own beside it.
- `keeper-daemon/src/tests_messages.rs` demands today that a program's draft is refused as not built. S5 changes one
  function of it, `the_modules_own`, to what the built module answers; who reaches what stays as it is asked there.
