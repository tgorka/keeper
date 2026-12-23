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

## A text that was not sent

A room keeps the person's unsent text in one row, whichever window it was typed in, so each window saves over the
other. The composer (`src/components/chat/composer.tsx`, `unsent-text.ts`) minds that:

- Before it saves, it sets aside a text it finds in the row and did not write. Once its own is sent or emptied, it puts
  that back, or leaves what another window wrote since. What was set aside waits for the next composer on the room too,
  as long as the window is open.
- When it goes, it puts back what was typed in it and not sent, unless another text stands in the row.
- What was sent does not come back. A text that the other window read from the row and sent is known by the message that
  then shows in the room, or waits there for Undo. Where that message reads otherwise the text stays: one too many is
  better than one lost. The text of an account that signed out does not come back either.
- What Undo gives back stands before what is being written in the field, and replaces nothing there.

One row holds one text. Of two that were typed in two windows, and neither sent, the one saved last is there after both
windows are closed. And Rust writes what Undo gives back into the row itself: a text that stood only there is lost.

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

A program on this computer may leave the text of a message; only the person sends it. How a program calls it, and
what it is told, is in [local-api.md](local-api.md#a-draft-of-a-message-messagesdraft).

- **Kept here.** `keeper-messages` holds the drafts over a table of `wire/state.db` (`keeper-daemon/src/messages.rs`),
  in the process that holds the socket: `keeperd` or the app. It knows no room, and has no way to a server, a drive or
  another device. At most 20 wait. One nobody decides on goes after a week; one that may have been sent stays until the
  person says what became of it.
- **Made plain when it comes** (`keeper-messages/src/admit.rs`). A line end is `\n`, and at most two lines in a row are
  empty. Control characters go, the tab apart, and so do characters that are drawn as nothing or turn the direction, but
  for a joiner inside a word or a picture that needs it. keeper's redactor looks at the text after that. So what the
  person reads is what is kept and what is sent.
- **In Approvals** (`src/components/approval/drafted-section.tsx`). Above Send stand the whole text, the room with its
  network, how many are in it and its address, the account it goes from, the door, the name the program gives itself, the
  session, where each link leads and whom the text calls (`src/lib/drafted-facts.tsx`, `drafted-text.ts`); a word that calls
  everybody in the room comes first and is never only counted. With several
  accounts in the room the person picks one. With none there is only Discard. What the person changes is kept while the
  window is open.
- **What was read is what is sent.** A card remembers the account and the room as the person read them, and puts no other
  in their place. When the account left the room or signed out, Send is off until the person picks one. When the room's
  name, its network or how many are in it changed, Send is off until the person says that they looked again. The room is
  looked up again at the press of Send, and Rust sends only while the draft's address leads to that room on that account
  (`send_drafted`): nothing is held for Undo otherwise.
- **Above the composer** (`src/components/chat/drafted/`). The same in short, while a draft waits for the open room. *Use
  it* types the text into the composer, where it is the person's, and works only while nothing of theirs is there: no
  text, no files, no message being edited or answered, no text offered from another device, and none kept for the room
  from another window. Else the button is off, stays in reach of a screen reader, and says why. The composer says what
  stands in it (`composer-field.ts`); the row is looked at every two seconds while the line shows. The text goes in with a
  second `/` when it would be a command.
- **Sent or taken once.** Send and *Use it* begin alike: the page tells keeper `sending`, and keeper lets one begin. Until
  it said yes nothing is sent and the message is as it was. Send then calls `approve_draft`, with Undo Send as for every
  approved draft, and tells `sent` or `failed`. *Use it* looks once more whether the message is empty and the room is the
  one shown, types the text there and has it saved as every keystroke is, and tells `taken` once it is saved. Otherwise it
  tells `failed`, the message is empty as it was, the draft waits again, and the person is told where.
- **A page or keeper that stopped in between** leaves a draft that nobody ended. After 30 seconds, or at keeper's next
  start, it is `maybe_sent`: the person is asked to look in the room, and in their message, before it goes again.
- A text that begins with `/` does not go from Approvals, because Undo would give it back to the composer as a command: it
  is used in its room.
- **Nothing falls on the next one.** For half a second after a row of Approvals came, went, grew or shrank no draft there is
  sent or discarded, the person's own among them, and none is used above the composer: a press meant for what stood there
  before would land on it. Nor does one count while a key or a button is held since before that. A click without a press,
  as a screen reader makes it, counts after the half second.
- Notifications has one row for all of them, which leads to Approvals and holds none of their words.

## People

Not built yet (Companion E05 S6). `keeper-core/src/account/people.rs`, `crates/keeper/src/people_ipc.rs`,
`src/lib/people/people.ts` and `store.ts`, `src/lib/places/people.tsx`, `src/lib/ipc/messenger/people.ts`.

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
