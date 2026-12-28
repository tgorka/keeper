# Messages beside the companion

People are talked to in keeper's own messenger (D-53). This says what each part of it does and where it is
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
  A file says whether more of the same send answers that
  message after it (`replyMore`): only the last uses it up. Any other event is refused and nothing is held.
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
| `messages.drafts`, `messages.next` | yes | yes | no | no | no |
| `messages.settle` | yes | no | no | no | no |
| `app.domains`, `files.ls`, `graph.cypher`, `graph.view_node` | yes | yes | yes | by the person's settings | by the person's settings |
| `messages_open`, `room_create`, `people_rooms`, `session_links_edit`, `drive_readers`, `drive_readers_agree`, `draft_mirror_subscribe` | yes | no | no | no | no |
| `messages_ready`, `messages_close_heard`, `messages_leaving`, `messages_close` | no | yes, of itself | no | no | no |
| `rooms_at`, `room_uris`, `conversation_room`, `room_drafts_subscribe`, `attachment_pick`, `thread_subscribe`, `room_people`, `room_person_remove`, `room_rename` | yes | yes | no | no | no |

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

A room keeps the person's unsent text in one row, whichever window it was written in: one text a room, the last one
written. The composer (`src/components/chat/composer.tsx`) minds what a second window does to it:

- **When it goes** and what was written in it was not sent, it puts that back if the row is empty: a message sent from
  the other window took the row away (`keep_draft`).
- **When it sends or is emptied** it takes away only its own text. A row that reads otherwise than it was read or saved
  here is the other window's, and stays (`delete_own_draft`). Rust decides both in one statement each, so nothing is read
  first and nobody waits.
- **What was sent does not come back.** A text that the other window read from the row and sent is known by the message
  that shows in the room, or waits there for Undo, with the same words and not before they were written here. Sent in
  other words, the text comes back: one too many is better than one lost.

What Undo gives back, a program's text that was sent from Approvals too, replaces nothing the person writes in that chat.
It comes first, then an empty line, then theirs: in the row (`cancel_held_send`), whichever window shows the chat or
none, and in the message field of the window Undo was pressed in, with the caret at the end.

## A room by its address

A session's README and a program's draft write a room as `matrix:roomid/abc:example.org`; the commands of an open room
take an account and a room id. `rooms_at {addresses}` goes from the one to the other and back
(`keeper-core/src/account/addresses.rs`, `src/lib/ipc/messenger/addresses.ts`): for each address the form keeper writes,
and each account that is in the room, with its name, network and how many are in it. A bare room id is an address too, so
the address of an open room is the `uri` of its id. It asks no server, and the page never reads or makes an address.
Whether two addresses are of one room `room_uris {addresses}` tells: the written form of each alone, with no room looked
up. A room is looked up for the row that shows it.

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
- **Unsent text** is the composer's, the same in both windows ([A text that was not sent](#a-text-that-was-not-sent)).
  Here each change of it goes to Rust as it is made, one write of a chat at a time and then the newest
  (`src/lib/draft-writes.ts`), so nothing waits in the page when the window closes, keeper quits or either crashes. The
  main window writes 200 ms after the last key, and at once when keeper quits (`src/lib/close-report.ts`): only what was typed in
  that time is lost to a crash. It reads the marks of its chats with a draft again when it comes to the front.
- **What the panes hold.** A thread stands beside the chat, or over it where the window is narrow; the people of the room
  are in its details, with what this account may do there; the sessions that list the room lead to the map, and are
  changed in the main window alone; a program's draft is named, and sent or discarded in the main window alone. A file goes to the
  thread it fell on (`src/lib/window-drops.ts`). What was written in a thread is no draft of the room's and is in this
  page alone, so a window that closes asks first (`waitsHere`), and a sign-out drops it.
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

A thread's messages stay in the room among the others: under the message a thread begins with the room says how many
answered, who last and when, and each answer is marked *In a thread*. Either opens the thread beside the room — over it
where the room is narrower than 640 px, as the whole level on a phone, where Back returns to the room. *Reply in thread*
on a message nobody answered begins one. A bridged Slack channel's threads are Matrix threads, so this is Slack's too.

- **A thread is one more view** (`Shows::Thread`), opened by `thread_subscribe {accountId, roomId, view, rootKey, channel}`
  and closed by `timeline_unsubscribe`. `rootKey` is the key, in the room's view, of any message of the thread: the first
  one, an answer whose first message is not loaded, or one nobody answered yet. It answers the view's id.
- **`thread` is keeper's name for the thread** (`thread-3`), good while keeper runs. The first batch of its view says it. A message's `thread`, a held answer's
  and an undone one's carry the same name, so the page can tell they are one thread; no event id reaches it. A thread opens
  by its name as well.
- **What is written there lands there.** The composer's one gate sends it with the thread's root, which keeper writes itself,
  for words and files alike (`in_thread` in `send.rs`): left to the SDK, an answer after a deleted one can begin a thread of
  its own. What answers no message in particular says so (`is_falling_back`) and mentions nobody. The held row keeps the
  root (`thread_root`), so Undo Send and a restart change nothing.
- **What needs a thread is held apart**, in `thread_outbox`, with its files under `thread-files/`. A keeper from before
  threads reads `outbox` alone and would send it to the whole room: it does not see it, so after a step back it waits, and
  goes on once keeper is newer again. Signing out deletes both (`account::forget_held`).
- **A held send is in one hand at a time** (`account/in_hand.rs`): the scheduler takes the row before it sends and looks
  whether it is still there, and Undo takes it before it gives it back. Of an original that is gone the server is asked
  once; one it fails to give is asked for again.
- **In the room, Reply on a marked message goes to that message's thread**, and keeper says so before it is sent. Files sent
  under a reply answer the same message, each of them (`replyToKey`, `replyToEvent` of the two attachment commands). A held
  reply keeps where its original stood (`ReplyWithin`): deleted meanwhile, the reply still goes to the thread, and one whose
  place nobody can tell stays held rather than go to the room, and says why (`HeldSendVm.stuck`), with Undo as the way out. On a message that is in no thread, Reply is a plain reply; the
  Slack bridge makes a thread of that too, so no word in keeper promises otherwise.
- **An undone answer goes back to its thread's composer.** While the thread is closed its held answer shows in the room, and
  Undo there opens the thread. During an edit it waits for the edit's end, then stands before what was typed. Its row keeps
  it, taken back, until something is sent from the thread: after a restart the first batch of the thread's first view
  brings it (`givenBack`). An undone reply says whether it goes to a thread (`intoThread`), loaded or not.
- **Its unsent text is not the room's draft.** It is neither saved nor mirrored. When the thread closes, in whatever way, the
  page keeps text and files for its next opening (`keepUnsent` in `src/lib/stores/outbox.ts`); quitting keeper drops them, and so does
  signing the account out, for whatever comes back later too.
- **It loads to its first message.** The SDK streams no paging status for a thread, so the producer in `timeline.rs` says the
  start itself; a page that is refused reads "Couldn't load older messages" with Retry.
- **It marks nothing read**, and neither does the room while the thread lies over it or while its window is not in front (`read` in `conversation-body.tsx`, the one answer).
  Receipts are the room's, and so is who is typing: Matrix says that of a room, not of a thread.
  `ThreadingSupport` stays off, as it would change every room's unread counts.

matrix-sdk 0.19 leaves gaps that keeper closes, and some it does not. With two threads in memory it gives a deletion to
whichever it finds first; `timeline/deleted.rs` asks the room instead, so an open thread draws the message as deleted and the
room counts one answer less. Where the SDK does bring the deletion, it takes the message out of the thread: `timeline/kept.rs`
keeps its row, as deleted, while the thread is open. Opened later, the thread is without it: a deleted message says no
thread any more. Others' edits of a thread's first message, and reactions to it, come to the room's view alone;
the page draws them in the thread from there. What stays: the count is of the answers this device has read, and is made anew
only when a sync brings one, so it can lag after a gap in the sync or a deletion while the room was closed; and when the
server refuses the first message, the SDK drops the older answers that came with it, and Retry fails the same way.

Not there: a list of a room's threads, following one, notifications by thread, a link to one.

`keeper-core/src/account/threads.rs`, `crates/keeper/src/threads_ipc.rs`, `src/components/chat/thread/`,
`src/lib/ipc/messenger/threads.ts`; the page keeps the open thread in its room's timeline store (`beside`). The composer
takes `keepsDraft={false}` for text that is not the room's draft.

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
  by the one rule in `account/bridged.rs`, and that bridge is there, by a room it says it made or by its bot in one of
  the person's rooms. A name alone is somebody's name.
- **Each act waits for the server a bounded time** (20 seconds, 45 for making a room, 90 for all its invitations): the
  SDK by itself asks a failing server again for a quarter of an hour.
- **The details of a room** show its name, its topic and its people: `room_people` answers the first 200 (admins,
  moderators, members, then the invited), how many there are, and what this account may do by the room's power
  levels, right by right: the name and the topic are two, `canRename` and `canSetTopic`. Only that is offered. It is no subscription: the page reads this device, and again when the timeline
  shows an item that is no message. With `ask` it asks the server, only for whom this device does not know: at first,
  after an act, and once somebody came or went. While the window is hidden it reads and asks nothing.
- **The log names nobody.** Of an act that failed keeper.log has the kind and the status (`kind_of`, `logCode`): no room,
  no address, nothing typed and nothing a server said. The page says all of it.
- **A bridge's room** shows the same people and offers no change; a removal or a new name is refused in
  Rust too, naming the network where it is done. Whose room it is has three answers, read from this device alone (`account/bridged.rs`): a
  network's, Matrix's own, or not known yet. What is not known is not changed: the details offer nothing, say why (`settled`) and can be read again. A group made here is known at once.
- **Writing into a room one is only invited to joins it.** The server's answer to the join decides, and the message waits for
  the sync that says so, ten seconds at most (`join_if_invited` in `send.rs`): a sync answered before the join says *invited*
  once more, and the SDK's queue would refuse the message for good.
- **Inviting and the topic** go the same way whether they are asked for in the details, by `/invite` and `/topic`, or by
  another try after a group was made (`room_invite`, `room_set_topic`): the same checks, the same bound, Rust's sentence.
- **A name is its owner's to choose.** `who.tsx` draws it cleaned by `plain`, kept to itself, and never without the
  address, which is spelled by `spelling` (both of `src/lib/people/people.ts`), stands from the left in a type of one width and is in each label.
- An address is copied as a note's `handles` writes it (`matrix:u/ana:example.org`), and `room_create` reads that form
  as well as the bare id.

## The key backup

*Set up backup* in Settings (`keeper-core/src/backup.rs`) keeps an account's keys on its homeserver, sealed with a recovery
key it shows once. An account nobody used in another client has no signing identity yet, and without one the backup stays
incomplete and asks for the very key it gave. So that identity is made here, with the backup and not at sign-in; an account
that has one keeps it. A server that wants the password again for it says so in the log, and the backup is made without.

Signing out gives the backup the keys it lacks before they are deleted here (`last_keys`, at most five seconds, and none of
it without a server): the key of what the person said last may be on that device alone.

*Restore* takes that key on another device. A message the device cannot read then has its key fetched from the backup when
it is met (`settings` in `backup.rs`), one after another; the SDK by itself fetches none.

## What the server can read

Whoever runs a homeserver reads everything keeper leaves there that is not end-to-end encrypted, in an encrypted room
too. The server is not trusted to say which rooms those are (`keeper-core/src/account/sealed.rs`):

- **A group made in keeper stays encrypted.** keeper remembers which it made, and by name which it asked for and the
  server never confirmed. If the SDK or the server does not call such a group encrypted, no message, reply, file, edit or
  approval goes there, and the person is told: whoever runs the server could read it, and what the others answer. What is
  held for Undo when that happens stays held, says so, and waits in a table that an earlier keeper does not read. **Only this
  device knows that**, and only while the person is signed in: another device of theirs, and this one after a sign-out,
  believe the server until the group's encryption came.
- **What waits in the queue goes out encrypted or not at all.** Before the queue is switched on, each such group with something
  waiting is made to be encrypted for the SDK. If keeper cannot do that, or not read what waits, the whole account sends
  nothing: that stands above the message field and is said to whoever sends, and it is tried again every quarter of a minute
  (`sealed::start_sending`, `keep_trying`).
- **What is not sent stays on this computer**, unless the room is known to be unencrypted (`drafts.rs`; next heading).
- **The recovery key verifies no identity but the person's own**: one whose private key the server left out, or replaced, is
  not taken for theirs.
- **An invitation shares no history.** keeper asks for it itself and sends nobody the keys of earlier messages; the details of
  a room say so under *Invite someone*. It takes the
  ones that somebody else's client sends along with an invitation to the person.

| What | Where it is at the server | Encrypted | Does the person know |
| --- | --- | --- | --- |
| Messages, captions, files and their names, edits | events of the room, the media store | in an encrypted room; the size of a file shows | yes |
| Which message is answered, edited, or begins a thread | beside the encrypted text (`m.relates_to`) | no, as Matrix has it | no |
| A reaction, its emoji | `m.reaction` | no, as Matrix has it | no |
| A deletion | `m.room.redaction`; keeper gives no reason | no; it holds no words | no |
| **A room's name and topic** | state of the room | **no, in an encrypted room too** | **no**: the dialog that makes a group says that the room is encrypted |
| Who is in a room, who invited or removed whom | state of the room | no | no |
| Pinned, archived, marked as unread | tags of the room, `m.marked_unread` | no | no |
| Whom the person writes to directly | `m.direct`: people and rooms by their ids, written when a direct invitation is accepted | no | no |
| What is muted | the account's push rules | no | no |
| What was read, that somebody types | receipts, typing notices | no | yes: Incognito holds them back, but for the private mark of what was read |
| Unsent text of a room known to be unencrypted | `dev.keeper.draft` in the room's account data | no; the room is not either | no |
| The keys of messages, and the account's own | key backup and secret storage | with the recovery key | yes |
| The name of the device | `keeper`, given at the sign-in | no | no |

keeper sends no presence, sets no name or picture of the person, registers no pusher at a homeserver and asks it for no
preview of a link. Held sends, a program's drafts, a thread's unsent text, the archive, the search and what is Incognito are
on this computer alone.

## What follows the person to their other devices

- **From the account:** the rooms, their messages, what is pinned, archived, muted, read or marked as unread.
- **Unsent text, only of a room known to be unencrypted.** Account data is the one place a homeserver keeps such a text for
  other devices, and it is never end-to-end encrypted. In an encrypted room, in one keeper does not know enough of yet and in
  a group it made encrypted, the text stays on this device. One function writes the event (`drafts::put`), for the composer,
  Approvals and Undo alike, and it asks the server first whether the room is unencrypted *now*: somebody may have changed that
  while the person was out of the room or keeper was closed.
- **What an older keeper put there is taken back** (`account/unsent.rs`). Until companion E05 keeper did not look at whether the
  room is encrypted. Whenever a sync tells of a room's draft or of its encryption, and once after the start, keeper reads what
  the server holds now, keeps it here whole, and only then empties the server's. It becomes the room's draft where this device
  has none; else, or longer than a draft may be, it is offered above the message field (*Edited on another device*). Where
  the reading or the keeping fails nothing is emptied, and it is tried again. A device with an older keeper goes on writing its
  text there until it is updated; keeper follows it, one look a second, and lets go of the text once that device sent it.
- **Nothing else:** the settings, the archive, held sends and drafts of programs are each device's own.

## What is deleted is gone

Every database keeper writes words into overwrites what is deleted from it (`overwrites_what_it_deletes` in `registry.rs`):
`keeper.db`, `archive.db` and `wire/state.db`. Deleting an account's archive also merges its search index and empties its
log, for the index alone only notes that an entry is gone. That takes 1.3 s of 120,000 messages and 12 s of a million; no
other deletion does it. The SDK's own store is deleted whole at a sign-out. A sync that will not stop does not hold that up: it is given up after
five seconds and its account's files are closed under it (`account/stopping.rs`, with the SDK's fault behind it).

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
  accounts in the room the person picks one. With none there is only Discard. What the person changes outlives a quit, a
  lock and a stop (`editDrafted`): Rust keeps it with the texts nobody saved, and it stands in the draft again.
- **On the map** the stone `Drafts` (`src/lib/places/drafts.tsx`, [river.md](river.md)) lists them and opens one whole: the same
  card with the same store behind it (`src/components/approval/drafts-stone-body.tsx`). The person's own unsent text is listed
  there too, and what a press does with it is Approvals' own code (`own-drafts.ts`): one list, one guard and one set of
  sends on their way for both, since Approvals may stand over that stone. A list, a flag and the notice hold no word of
  any of them. No agent's surface reaches this code (`src/test/a2ui-walls.test.ts`).
- **What was read is what is sent.** A card remembers the account and the room as the person read them, and puts no other
  in their place. When the account left the room or signed out, Send is off until the person picks one. When the room's
  name, its network or how many are in it changed, Send is off until the person says that they looked again. The room is
  looked up again at the press of Send, and Rust sends only while the draft's address leads to that room on that account
  (`send_drafted`): nothing is held for Undo otherwise.
- **Above the composer** (`src/components/chat/drafted/`). While a draft waits for the open room one line says so: whose it
  is, how it begins and that it may have gone, where that is so. Its one action, *Open the draft*, goes to that draft on
  the Drafts stone (`openDraft` in `src/lib/open-draft.ts`). Without a healthy desktop River it is *Open in Approvals*, which
  scrolls to the draft there and gives it the keyboard. The line does nothing with the draft, and never writes into the
  message field. The messages window has no Approvals: there the line says that the draft waits in keeper's main window.
- **Sent once.** The page tells keeper `sending` before it sends, and keeper lets one begin: until it said yes nothing is
  sent. Then it calls `approve_draft`, with Undo Send as for every approved draft, and tells `sent` or `failed`.
- **A page or keeper that stopped in between** leaves a draft that nobody ended. After 30 seconds, or at keeper's next
  start, it is `maybe_sent`: the person is asked to look in the room before it goes again.
- A text that begins with `/` does not go before the person changed how it begins, because Undo would give it back to the
  composer as a command.
- **Nothing falls on the next one.** For half a second after a row of Approvals came, went, grew or shrank no draft there is
  sent or discarded, the person's own among them: a press meant for what stood there before would land on it. Nor does
  one count while Enter, Space or a pointer is held since before that. A click without a press, as a screen reader makes
  it, counts after the half second.
- Notifications has one row for all of them, which leads to the draft, or to the list where several wait, and holds none of
  their words.
- **The person's own draft on the stone** wants a fresh look before Send when its text, room or account changed elsewhere
  while it stood there. One rule, at the top of `own-drafts.ts`, says when the list is true and who may write over what.
  An answer counts only when no write of a draft was under way as it was asked for. A text is written, sent or taken away
  only over the words the person had before them, in Approvals and by Undo too: what the chat holds is read as the write's
  turn comes (`replaceDraft` in `src/lib/draft-writes.ts`), and another text stays there. Unfinished words go into the
  draft as the person leaves it, however they do, in the chat's one line of writes, so that its composer reads them. Where
  they cannot, they are kept beside it; where the draft was sent or thrown away, they become the room's draft anew. Changed
  words are in the draft before they are sent. A room whose name is not known yet is said in words, and nothing is sent
  there.

## Bridged rooms and stand-ins

`keeper-core/src/account/bridged.rs` alone says whether a bridge made a room and who in it is a bridge's stand-in, from
what this device holds. It asks no server: that would say which room, and so whom, the person looks at.

- `bridged(room, me)` answers one of three: `No`; `By(bridge)` with its network; `NotKnown`, which is no "no". The room
  list asks for `m.bridge` and `uk.half-shot.bridge` of every room (`tools/matrix-sdk-ui`, D-39). Rooms an account had
  before that are not known until the room list, over a connection of a new name, was sent each of them once more: the
  arrival of a room's creation makes it one of the told, which are written once for each answer of the server. A store
  that refuses is tried again with every answer after it.
- `bridge.own` says that the bridge itself wrote that state. Anybody who may write state in a room can name a bridge
  there: such a room is `By` it all the same, and nobody in it is then known to be a stand-in, or a bridge's bot.
- `stand_in(user, me)` is the one rule of names: a bot of `known-bots.json`, or `<network>_<id>` by the network's id, one
  of its aliases (`slackgo`) or its bot's name, each with `sh-` before it or not, on the account's own server. Never
  `matrix`, and never the account itself. It is a rule of names alone: where no bridge is, `@slackbot` is somebody. So
  a bot is left out of who is in a chat only by `is_own_bot`: the room is known to be bridged, and it is the very bot
  that bridge calls its own. Whoever may not be invited is refused only where a room shows that bridge to be there.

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
- An account that signs out takes its rooms out of what the place read, and the session links are read again.
- What this device cannot tell it counts and never calls "none": `unread`, the rooms it does not know all people of, or
  whose bridge is not known; `unproven`, the rooms with somebody only called as the stand-in is.
- **What a server is asked, and why.** A sync names a few of a room's people only where the room has no name, for it to
  be called after them; of a named room, as every channel of Slack or Discord is, it names nobody. So keeper reads who is
  in small rooms by itself (`keeper-core/src/account/members.rs`, `GET /rooms/{room}/members` by the SDK's own call into
  its own store): rooms of at most 20 people whose people this device does not hold, the one something happened in last
  first, once the sync has settled and again when a room came or its people may have changed. One at a time, a second
  apart, at most 300 a day for an account, a room at most once a minute, and not while the server cannot be reached; a
  keeper that starts again goes on where it stopped. The server learns that keeper reads small rooms, which it sees of
  any client, and nothing of whom the person looks up: no note, search or place has a part in which rooms are read, in
  what order or when. Until a room was read, the note says that it is not known yet.
- The answer is refused only while no account is up. One that is not up is not looked through; the page names it.
- A note may lie, so its name never stands without the address (`src/lib/places/people.tsx`). An address is drawn letter
  by letter: any but a plain one by its number, so no two look alike, and the whole of a long one stands under the row
  that copies it. At most 1,000 people of a drive and 20 handles of a note are read, and the place says so.
- People are read from the graph on this device (`src/lib/people/people.ts`), each drive on its own; a person's sessions
  and conversations are of their note's drive. Before each further question the page asks whether the person still
  stands there, the place is seen and the companion is on. Failures are logged by their code alone (`logCode`).
- The map's Back leaves a chosen person first, then the place.

## A session's rooms and people

A session's `README.md` lists its `rooms` and its `people` beside `t3_projects`; `docs/sessions.md`, Conversations, says
what they are and that they grant nothing. `src/lib/people/sessions.ts` reads and follows them, for every place that shows
one:

| Asked | Answers |
| --- | --- |
| `sessionsOf(room or person)` | the sessions that list it, the newest active one first; a person's, of their note's drive alone |
| `projectLinks(projects)` | by a project's key, its sessions and where their lists lead: each room as `rooms_at` finds it, each note as its drive has it |
| `activeSessions`, `sessionAt` | the sessions something can be added to, for a picker; the main window's alone |
| `pathOfNote(person)` | a note's path, as `people` writes it |
| `linkToSession(session, key, value, remove?)` | writes one entry or takes it out: `null`, or the sentence that says why it is not in the README, or not yet |

- One `graph.cypher` a drive finds the documents with the key that is asked about. The graph knows no file names: the
  listing of the folder a document stands in says whether it is the `README.md` of a session, `<zone>/active/<name>` or
  `<zone>/archive/<year>/<name>`. In the main window the zone is the folder the drive's `sessions` role names. The shape is
  the whole test where no role says more: in the messages window, which may not ask for one, and in the main window for a
  drive that names no such folder or did not answer for its roles.
- What was read of a drive's lists is kept by the revision of its graph, which each question asks for first (a
  `graph.cypher` that is only checked): however many chats are opened, a drive is read again when its graph moved and not
  before. It goes with the drive, and whenever this device's domains or the person's accounts change.
- Rooms are compared by `room_uris`, so two ways of writing one address are one room. A path in `people` is
  asked for only when it is a plain one, by the rule of `keeper://` links.
- `session_links_edit` changes the text and nothing else (`crates/keeper/src/session_links_ipc.rs`). It writes a room as
  `rooms_at` writes its `uri`, and no path with a backslash or a control character: it could not take that one out again.
- `linkToSession` reads the README and its `revision`, has it changed, reads both again right before `files.put`, and tells
  the graph with `sync_document`. `files.put` takes no revision to write over: a change that comes between that last look
  and the put is written over, unless this device has not heard of it, and then the drive keeps both (`conflict_copy`).
- **Everyone with the drive reads what is added**, agents too, and a room's address names its server. So before
  `linkToSession` adds a room or a person the person is told who reads that drive and says yes
  (`src/lib/people/readers.ts`; `readers-question.tsx` shows it over whatever asked). The readers are the companion's, from
  the domain's directory (`keeper-daemon/src/drive_readers.rs`), of the server and as the person this device is paired
  with now. A yes is kept in `wire/state.db` for that drive and exactly those readers, by digests that name nobody: with
  anyone more or fewer it is asked again, and also when they changed under the question. In daemon mode the window asks
  keeperd for both (`drive_readers`, `drive_readers_agree`); whichever process hosts the core opens that one store, so a
  yes said in one mode holds in the other. When keeper does not know who reads
  it, it says so and asks each time. Where nobody can be asked nothing is written. Taking out asks nothing.
- `linkToSession` changes no text that is not the last one: none while a file of that folder waits in this device's queue, and none while
  the drive still answers the revision that was last written over from here. It waits five seconds for a later one, then says
  so and writes nothing, however often it is asked. One that had waited in the queue holds the README back once: the drive may
  have refused it since.
- `useSessionsRead` (`src/lib/people/use-sessions.ts`) reads again when a list was changed here, when the person comes back
  to keeper, and ever more rarely while a drive could not be read. While the window is hidden it tries nothing again.
- Under an open room's head (`src/components/chat/room-links/`) each session leads to its stone: on the map of the main
  window, or from the messages window in a window of the map. Adding and taking out are the main window's.

A conversation of the companion is one of a session's when the conversation's `project.key` is among the session's
`t3_projects`: both are `<environment>/<project>`. `companion.threads`, `companion.next` and `companion.settings` answer
the key, to the person's windows alone. The project's `id` is not enough: another environment may have the same one.

## Proved on a real homeserver

`scripts/messages-e2e.sh --synapse <folder>` runs the real `keeper-core`, with three people signed in, against a real
Synapse in keeper-t3's sandbox (bubblewrap): its own loopback and process tree, no real home, an account, a secret and a
database made for the run and gone with it. It refuses a server under `/home` and any place but that sandbox. The folder is
the package's: `nix build --no-link --print-out-paths nixpkgs#matrix-synapse`. What the server holds is read as its
administrator reads it, and who asked it what from its own log. The driver is `keeperd/examples/messages_e2e/`; the log and
the timings (`report.json`) stay in `src-tauri/target/messages-e2e/`. It is no part of CI.

With `--older <driver>`, the same driver built from another version of keeper, two people's data is then opened by the two
builds in turns, the older first: each has to find what the other left (its keys and backup, the rooms, a message that came
while keeper was closed, one waiting in the queue, one held for Undo, a draft), and leaves the same again. That is how a
change of matrix-sdk is proved, forward and back. A draft the older one left readable at the server is gone with the next.

| Step | What it holds to |
| --- | --- |
| 1 | Sign-in by password, a wrong one leaving nothing; the first sync; the backup set up on a new account, whose own key then signs for its device |
| 2 | A private group, encrypted from its first event; one invitation Synapse itself refuses, said in its words, tried again, and no second room; messages each way, a cipher on the server and in none of its files as text |
| 3 | A thread by the events the server holds: an answer, a reply to one from the room, a file under a reply, an edit, a deletion of the newest answer. Each carries `m.thread` with its root and the fallback a bridge reads, and nothing goes to the room |
| 4 | Undo Send; a held reply over keeper's sudden end; held replies whose original was deleted meanwhile |
| 5 | A new name, a topic and a removal seen by the others; an act without the right to it refused with no request; the next message sealed with a key the removed one never had |
| 6 | A bridge's room, made up by its bot's own state: *not known yet* while only invited, then the network, by a sync and no other request; every act on it refused; a thread of it as a bridge reads one. A person's note opened again and again asks the server nothing. A room synced before keeper asked for bridges, known once a sync came; and keeper closed ten times while a sync keeps starting anew |
| 7 | No receipt in the whole run before one is asked for: not for an open room, not for its thread. Then one, of the newest message, and a private one in Incognito. That only a window in front asks is the page's part, and its tests' |
| 8 | A draft by `keeper-cli` over the real `keeperd`: refused while the socket is off or writes are refused; kept over a restart of keeperd, read by no program, and nothing at the server until the person sends it. Then it goes word for word as they read it, held for Undo like any message; a discarded one never goes |
| 9 | What is typed in the encrypted group and not sent: not at the server, in none of its files, and it is not even told; the same in a channel that is not encrypted follows the person |
| 10 | After signing out: no secret, no store, no draft, no held message, not even as bytes `keeper.db` forgot. A late Undo or Send writes nothing back. Signed in again, the recovery key opens all that was said |
| Logs | `keeper.log` as a person has it, and at `keeper_core=trace`: no message, no name or topic of a room, no person's or file's name, no password, token or recovery key. Ids of accounts, rooms and events are there |

The first thing that is not so ends the run, with what was there instead. `--answers 100` only answers invitations, a
hundred times two: a sync that crosses the join shows itself once in a while.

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
