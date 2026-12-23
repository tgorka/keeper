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
| `messages_ready`, `messages_close_heard`, `messages_leaving`, `messages_close` | no | yes, of itself | no | no | no |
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

One window, labelled `messages`, on `messages.html`, that shows one room beside whatever else the person has open. A
row of the Messages place opens it, and so does *Open in its own window* in the menu of a chat's row. A second room
moves it there and brings it forward. Its size and place are not remembered.

- **Opening a room.** Whatever opens a room calls `openRoom` in `src/lib/open-room.ts`. It opens the window; where there
  is none, on a phone or when it could not open, it goes to Chats; inside the window it goes there in place; and where
  the device's home hides Chats it says so and opens nothing.
- **One life.** Whether the window is closed, opening, shown or leaving is one state machine without Tauri
  (`crates/keeper/src/messages_window/life.rs`, whose test is the table of every event in every state). Windows are
  numbered. The page reads its window's number from its address and says it with every command of its window; each
  callback and timer of the shell carries it too. What is said of a window that is gone does nothing to the next one.
- **Going there.** `messages_open` (`crates/keeper/src/messages_window.rs`) builds the window at the room, or tells its page.
  A page that is still loading is told once it listens. While the window is leaving, no room is sent to it: whoever asks
  waits until it is gone and gets the next one. Whoever asks right after the person closed it waits until its page said that
  it heard, or its window is gone. One that is not gone within five seconds is an error, and the room opens in Chats.
- **How the two speak.** The page gives keeper a channel (`messages_ready`) and hears on it: go to this room, nothing
  more is heard of the room, this account signed out, these files were dropped, the person closes the window
  (`MessagesPageVm`).
- **Closing.** The page takes a close on itself, to ask where something would be lost, and it is one act however often it is
  asked. While it waits for the person or for a message it says so (`messages_close_heard`). Else it asks at once whether it
  may leave (`messages_leaving`) and goes on keeper's yes alone: a no means that it was sent to a room since the person
  closed it, and with a no or an error it stays. No answer within 1.5 seconds is neither, and the next close asks again. It
  never holds the window: one that says neither within two seconds is closed without it, and so is one that is still there
  four seconds after it left. A page that crashed asks nothing. `messages_close` closes the window that asks and no other,
  and only after that yes.
- **It reaches no other window.** Its capability grants nothing of Tauri's core. The window commands there take the
  label of any window, the events reach every page and hear what is sent to another's, and the menu and the tray are the
  app's. So no code of this page may use `@tauri-apps/api/window`, `/webview` or `/event`: the calls are refused. It
  opens no window of its own either.
- **What it shows.** `ConversationPane` and `DetailPanel`, the panes Chats has, under a head of its own
  (`src/lib/contributions/messages-window.tsx`): the room, its network and the account, and the way to another room by
  its name (`src/components/command-palette/go-to-chat.tsx`), which Rust finds in the index the main window's inbox
  fills (`palette_query`). `roomsStore.selected` is the window's room.
- **What it does not start.** No inbox, no bridge health: Rust keeps one subscription of each, the main window's, so a
  bridge that dropped is said there alone. Whether the room's account is connected it follows itself. The room's row is
  `conversation_room` (`keeper-core/src/account/one_room.rs`), read again when the room's timeline moves, when the
  window comes to the front, and when keeper says that nothing more is heard of the room. `useSelectedRoomVm` answers
  that row.
- **Gone.** What `room_drafts_subscribe` streams ends when the room's view closes and when the person is out of the
  room; the window is then told and reads the row again. A sign-out is told from where the account ends
  (`ipc::sign_out`), whatever the window follows by then. With no row it says that the chat is gone, shows no composer
  and forgets the room's name, its account and what was written there. It asks again every few seconds, so a room the
  person is in again comes back. An account that is not there keeps no draft: Rust refuses the text a composer saves as
  it goes with its account.
- **Unsent text.** In this window each change of a draft goes to Rust as it is made, one write of a chat at a time and
  then the newest (`src/lib/draft-writes.ts`), so nothing waits here when the window closes or keeper quits. Both windows
  keep a room's draft in the same row, and neither writes into the other's composer. A message sent from one window empties
  the row. So when the messages window leaves a room or closes, what was typed there and stands unsent is put back where
  the row is empty (`keepDraft`; Rust decides it in one statement): one draft a room, the last one typed
  (`src/components/messages/unsent.ts`). The main window writes a draft 200 ms after the last key, and what was typed in
  that time is lost when keeper quits. It reads the marks of its chats with a draft again when it comes to the front.
- **A message being sent.** Until Rust answered, nobody knows whether its text is a draft. A closing window waits for it
  (`composerStore.submitting`): it closes when the message went, stays with the reason when it failed, and after three
  seconds asks the person.
- **Files.** They are kept nowhere, so with any in the tray or still being read the window asks before it closes or goes
  to another room. Files chosen or pasted for a room that was left meanwhile are attached to none, in every window.
- **Read receipts.** What arrives in a window that is minimised, hidden or not the one in use is not marked read; it is
  when the person comes back. `isInFront` (`src/hooks/use-in-front.ts`) is the one answer, asked again as the receipt
  goes out; it goes by the window's own events, for `document.hasFocus()` lags behind them in WebKit, and any press or key
  of the person in the window proves that it is in front. The main window
  does the same: until now an open chat there marked what arrived as read also while keeper was behind another program.
  A phone goes by what is on screen.
- **Narrow, and still a desktop window.** Every other window under 768 px is the phone's stack. This one opts out
  (`OnePaneWindow` in `src/hooks/use-shell-layout.ts`), so Enter sends there.
- **Links.** The window stays on its own document. A web link drawn there opens in the browser after the person
  confirmed its address. No message draws one yet: a message is plain text in every window.

`bun run dev` opens it at `/messages.html?account=01J8ACCOUNTMOCKAAAAAAAAAAA&room=!harbor:example.org`; `&gone=5` takes the
room away after five seconds, and `keeperTells({ kind: "closeAsked" })` in the console is what keeper tells the page.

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
| S2, the window | `keeper/src/messages_window.rs` and `messages_window/`, `window_gate.rs`, `window_gate_tests.rs`, `attach_files.rs`, `keeper_windows.rs`, `keeper/capabilities/messages.json`, `keeper-core/src/account/one_room.rs`; `messages.html`, `src/messages-main.tsx`, `vite.config.ts`, `scripts/check-journey-chunks.ts`, `src/test/window-commands.test.ts`, `src/lib/open-room.ts`, `src/lib/ipc/messenger/window.ts`, `dev/messenger/window.ts`, `src/components/layout/conversation-pane.tsx`, `src/hooks/use-selected-room-vm.ts`, `src/lib/places/messages.tsx`, `windows.tsx`, `src/lib/contributions/messages-window.tsx`, `src/components/messages/`, `src/components/command-palette/go-to-chat.tsx`, `src/components/chat/chat-row.tsx`, `src/components/layout/chat-list-pane.tsx`, `src/lib/stores/one-room.ts`, `src/lib/draft-writes.ts`, `src/hooks/` `use-shell-layout.ts`, `use-followed-room.ts` and `use-in-front.ts` |
| S3, threads | `keeper-core/src/account.rs`, `account/threads.rs`, `account/restored_replies.rs`, `timeline.rs`, `timeline/`, `send.rs`, `registry.rs` (the outbox), `vm.rs` (the timeline item), `keeper/src/threads_ipc.rs`; `src/components/chat/thread/`, `conversation-body.tsx`, `message-bubble.tsx`, `message-actions.tsx`, `src/lib/stores/` `timeline.ts`, `outbox.ts` and `conversation-stores.ts`, `src/lib/ipc/messenger/threads.ts`, `dev/messenger/threads.ts` |
| S4, group rooms | `keeper-core/src/account/rooms.rs`, `keeper/src/rooms_ipc.rs`; `src/components/chat/room-people/`, `new-chat-dialog.tsx`, `src/lib/stores/new-chat.ts`, `src/components/layout/detail-panel.tsx`, `src/lib/ipc/messenger/rooms.ts`, `dev/messenger/rooms.ts` |
| S5, drafts | `keeper-messages/`, `keeper-daemon/src/messages.rs`, `keeper-daemon/src/tests_messages.rs`; `src/components/approval/`, `src/components/chat/drafted/`, `composer.tsx`, `src/lib/stores/proposed-drafts.ts`, `src/components/layout/sidebar-pane.tsx`, `src/components/settings/local-api-section.tsx`, `src/lib/places/` `notices`, `notifications` and `signals`, `src/lib/ipc/messenger/drafts.ts`, `dev/messenger/drafts.ts`, `docs/local-api.md` |
| S6, people | `keeper-core/src/account/people.rs`, `keeper/src/people_ipc.rs`; `src/lib/people/people.ts` and `store.ts`, `src/lib/places/people.tsx`, `src/lib/ipc/messenger/people.ts`, `dev/messenger/people.ts` and `people-place.ts`, `docs/river.md` |
| S7, session links | `keeper/src/session_links_ipc.rs`; `src/lib/people/sessions.ts`, `src/lib/places/companion.tsx`, `src/components/chat/room-links/`, `src/lib/ipc/messenger/session-links.ts`, `dev/messenger/session-links.ts`, `docs/sessions.md` |

- Each story writes under its own heading of this page. `keeper-core/src/account/tests/homeserver.rs` is shared: a story
  adds an answer it lacks and changes none; its tests go into a file of their own beside it.
- `keeper-daemon/src/tests_messages.rs` demands today that a program's draft is refused as not built. S5 changes one
  function of it, `the_modules_own`, to what the built module answers; who reaches what stays as it is asked there.
